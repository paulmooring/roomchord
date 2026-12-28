use anyhow::{Result, ensure};
use chat_core::v2::{Account, ServerMessage, SnapshotLists, TARGET_CHUNK_BYTES};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug)]
pub(super) struct Visibility {
    xmin: u64,
    xmax: u64,
    in_progress: Vec<u64>,
}

impl Visibility {
    fn parse(value: &str) -> Result<Self> {
        let parts: Vec<_> = value.split(':').collect();
        ensure!(parts.len() == 3, "invalid PostgreSQL snapshot");
        let xmin = parts[0].parse()?;
        let xmax = parts[1].parse()?;
        let in_progress = parts[2]
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::parse)
            .collect::<Result<Vec<u64>, _>>()?;
        ensure!(xmin <= xmax, "invalid snapshot bounds");
        Ok(Self {
            xmin,
            xmax,
            in_progress,
        })
    }

    pub(super) fn visible(&self, xid: u64) -> bool {
        xid < self.xmin || (xid < self.xmax && !self.in_progress.contains(&xid))
    }
}

pub(super) async fn begin(pool: &PgPool) -> Result<(Transaction<'_, Postgres>, Visibility)> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let value: String = sqlx::query_scalar("SELECT pg_current_snapshot()::text")
        .fetch_one(&mut *tx)
        .await?;
    Ok((tx, Visibility::parse(&value)?))
}

pub(super) async fn build(
    tx: &mut Transaction<'_, Postgres>,
    account_id: Uuid,
) -> Result<Vec<ServerMessage>> {
    let (username, display_name, is_instance_owner): (Option<String>, String, bool) =
        sqlx::query_as("SELECT username, display_name, is_instance_owner FROM accounts WHERE id = $1 AND deleted_at IS NULL")
        .bind(account_id).fetch_one(&mut **tx).await?;
    // Migration 0002 permits legacy accounts without a username.
    let account = Account {
        account_id,
        username: username.unwrap_or_default(),
        display_name,
        is_instance_owner,
    };
    let channel: Option<(Uuid, Uuid, String, String, i64, i64, i64)> = sqlx::query_as(
        "SELECT c.id, g.id, c.name, g.slug, c.version, g.version, coalesce(s.last_sequence, 0)
         FROM public_channel_members m JOIN channels c ON c.id = m.channel_id
         JOIN communities g ON g.id = c.community_id
         LEFT JOIN message_sequences s ON s.channel_id = c.id
         WHERE m.account_id = $1 AND g.slug = 'local' AND c.name = 'general'
         AND m.deleted_at IS NULL AND c.deleted_at IS NULL AND g.deleted_at IS NULL",
    )
    .bind(account_id)
    .fetch_optional(&mut **tx)
    .await?;
    let mut lists = SnapshotLists::default();
    if let Some((id, community_id, name, slug, version, community_version, last_seq)) = channel {
        lists.communities.push(chat_core::v2::Community {
            id: community_id,
            name: slug,
            settings: serde_json::json!({}),
            version: community_version,
        });
        lists.conversations.push(chat_core::v2::Conversation {
            id,
            kind: "channel".into(),
            community_id: Some(community_id),
            parent_id: None,
            name: Some(name),
            version,
            last_seq,
        });
        let members: Vec<(Uuid, String, i64, i64)> = sqlx::query_as(
            "SELECT a.id, a.display_name, a.version, m.version FROM public_channel_members m
             JOIN accounts a ON a.id = m.account_id
             WHERE m.channel_id = $1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL ORDER BY a.id"
        ).bind(id).fetch_all(&mut **tx).await?;
        for (account_id, display_name, version, membership_version) in members {
            lists.users.push(chat_core::v2::User {
                account_id,
                display_name,
                version,
            });
            lists.memberships.push(chat_core::v2::Membership {
                community_id,
                account_id,
                role_ids: vec![],
                version: membership_version,
            });
        }
    } else {
        let version = sqlx::query_scalar("SELECT version FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(&mut **tx)
            .await?;
        lists.users.push(chat_core::v2::User {
            account_id,
            display_name: account.display_name.clone(),
            version,
        });
    }
    chunk(account, lists)
}

fn chunk(account: Account, lists: SnapshotLists) -> Result<Vec<ServerMessage>> {
    let snapshot_id = Uuid::now_v7();
    let mut frames = vec![ServerMessage::SnapshotBegin {
        snapshot_id,
        account,
    }];
    // Pack each list using encoded entity sizes, including the enclosing frame.
    // Reserve the largest possible index width so chunk indices cannot overflow
    // the budget as the number of chunks grows.
    macro_rules! append {
        ($field:ident) => {
            let mut batch = Vec::new();
            let empty = ServerMessage::SnapshotChunk {
                snapshot_id,
                index: usize::MAX,
                lists: SnapshotLists::default(),
            };
            let overhead = serde_json::to_vec(&empty)?.len() + stringify!($field).len() + 6;
            let mut size = overhead;
            for entity in lists.$field {
                let bytes = serde_json::to_vec(&entity)?.len() + 1;
                ensure!(
                    overhead + bytes <= TARGET_CHUNK_BYTES,
                    "oversized snapshot entity"
                );
                if size + bytes > TARGET_CHUNK_BYTES {
                    frames.push(ServerMessage::SnapshotChunk {
                        snapshot_id,
                        index: frames.len() - 1,
                        lists: SnapshotLists {
                            $field: std::mem::take(&mut batch),
                            ..Default::default()
                        },
                    });
                    size = overhead;
                }
                batch.push(entity);
                size += bytes;
            }
            if !batch.is_empty() {
                frames.push(ServerMessage::SnapshotChunk {
                    snapshot_id,
                    index: frames.len() - 1,
                    lists: SnapshotLists {
                        $field: batch,
                        ..Default::default()
                    },
                });
            }
        };
    }
    append!(communities);
    append!(conversations);
    append!(participants);
    append!(memberships);
    append!(roles);
    append!(read_states);
    append!(users);
    frames.push(ServerMessage::SnapshotEnd {
        snapshot_id,
        chunk_count: frames.len() - 1,
    });
    Ok(frames)
}

#[derive(Clone, Debug)]
pub(super) struct BusEvent {
    pub xid: u64,
    // Explicit recipient list for the existing local projection.
    pub audience: Vec<Uuid>,
    pub message: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_boundaries() {
        let visibility = Visibility::parse("10:20:10,13,19").unwrap();
        for (xid, visible) in [
            (9, true),
            (10, false),
            (11, true),
            (13, false),
            (19, false),
            (20, false),
            (21, false),
        ] {
            assert_eq!(visibility.visible(xid), visible);
        }
    }

    #[test]
    fn chunks_respect_encoded_size_and_indices() {
        let account_id = Uuid::from_u128(1);
        let account = Account {
            account_id,
            username: "ada".into(),
            display_name: "Ada".into(),
            is_instance_owner: false,
        };
        let lists = SnapshotLists {
            users: (1..=2000)
                .map(|id| chat_core::v2::User {
                    account_id: Uuid::from_u128(id),
                    display_name: char::from(34).to_string().repeat(64),
                    version: id as i64,
                })
                .collect(),
            ..Default::default()
        };
        let frames = chunk(account, lists).unwrap();
        assert!(frames.len() > 3);
        let mut count = 0;
        for (index, frame) in frames[1..frames.len() - 1].iter().enumerate() {
            assert!(serde_json::to_vec(frame).unwrap().len() <= TARGET_CHUNK_BYTES);
            let ServerMessage::SnapshotChunk {
                index: actual,
                lists,
                ..
            } = frame
            else {
                panic!("expected chunk")
            };
            assert_eq!(*actual, index);
            count += lists.users.len();
        }
        assert_eq!(count, 2000);
        assert!(
            matches!(frames.last(), Some(ServerMessage::SnapshotEnd { chunk_count, .. }) if *chunk_count == frames.len()-2)
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn postgres_visibility(pool: PgPool) -> Result<()> {
        let (mut tx, _) = begin(&pool).await?;
        let isolation: String = sqlx::query_scalar("SHOW transaction_isolation")
            .fetch_one(&mut *tx)
            .await?;
        let readonly: String = sqlx::query_scalar("SHOW transaction_read_only")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(isolation, "repeatable read");
        assert_eq!(readonly, "on");
        let visibility = Visibility::parse("10:20:10,13,19")?;
        for xid in 8..23u64 {
            let actual: bool = sqlx::query_scalar(
                "SELECT pg_visible_in_snapshot($1::text::xid8, '10:20:10,13,19'::pg_snapshot)",
            )
            .bind(xid.to_string())
            .fetch_one(&mut *tx)
            .await?;
            assert_eq!(actual, visibility.visible(xid));
        }
        Ok(())
    }
}
