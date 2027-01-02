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
    use crate::{rbac, store};
    use chat_core::v2;
    let policy = store::policy_access(&mut **tx, account_id).await?;
    let communities: Vec<_> = policy.community_permissions.keys().copied().collect();
    let categories: Vec<_> = policy.category_permissions.keys().copied().collect();
    let channels: Vec<_> = policy.visible_conversation_ids.iter().copied().collect();
    let reviewers: Vec<_> = policy
        .community_permissions
        .iter()
        .filter_map(|(&id, &mask)| (mask & rbac::APPROVE_MEMBERS != 0).then_some(id))
        .collect();
    let mut lists = SnapshotLists::default();
    let rows: Vec<(Uuid, String, bool, i64)> = sqlx::query_as(
        "SELECT id,name,approval_required,version FROM communities WHERE id = ANY($1) ORDER BY id",
    )
    .bind(&communities)
    .fetch_all(&mut **tx)
    .await?;
    for (id, name, approval_required, version) in rows {
        lists.communities.push(v2::Community {
            id,
            name,
            settings: serde_json::json!({"approval_required":approval_required}),
            version,
        });
    }
    let rows: Vec<(Uuid, Uuid, String, i64, String, i64)> = sqlx::query_as(
        "SELECT id, community_id, name, position::bigint, access_mode, version FROM categories
         WHERE id = ANY($1) AND deleted_at IS NULL ORDER BY position, id",
    )
    .bind(&categories)
    .fetch_all(&mut **tx)
    .await?;
    for (id, community_id, name, position, access_mode, version) in rows {
        lists.categories.push(v2::Category {
            id,
            community_id,
            name,
            position,
            access_mode,
            version,
        });
    }
    #[allow(clippy::type_complexity)]
    let rows: Vec<(Uuid, String, Option<Uuid>, Option<Uuid>, Option<String>, Option<Uuid>, Option<Uuid>, i64, String, Option<String>, i64, i64, Option<Uuid>, String)> =
        sqlx::query_as(
            "SELECT c.id, c.kind, c.community_id, c.parent_id, c.name, c.category_id, c.parent_message_id, c.position::bigint, CASE WHEN c.kind = 'channel' THEN c.access_mode ELSE '' END, to_char(c.archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), c.version, coalesce(s.last_sequence, 0), CASE WHEN c.kind = 'thread' THEN c.created_by_account_id END,c.description
             FROM conversations c LEFT JOIN message_sequences s ON s.conversation_id = c.id
             WHERE c.deleted_at IS NULL AND (c.id = ANY($1) OR (c.kind = 'thread' AND c.parent_id = ANY($1)))
             ORDER BY c.id",
        )
        .bind(&channels)
        .fetch_all(&mut **tx)
        .await?;
    let mut conversation_ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    for (
        id,
        kind,
        community_id,
        parent_id,
        name,
        category_id,
        parent_message_id,
        position,
        access_mode,
        archived_at,
        version,
        last_seq,
        created_by_account_id,
        description,
    ) in rows
    {
        conversation_ids.push(id);
        lists.conversations.push(v2::Conversation {
            id,
            kind,
            community_id,
            parent_id,
            name,
            description,
            category_id,
            parent_message_id,
            created_by_account_id,
            position,
            access_mode,
            archived_at,
            version,
            last_seq,
        });
    }
    let rows: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT conversation_id, read_seq, version FROM read_states
         WHERE account_id = $1 AND conversation_id = ANY($2) ORDER BY conversation_id",
    )
    .bind(account_id)
    .bind(&conversation_ids)
    .fetch_all(&mut **tx)
    .await?;
    for (conversation_id, read_seq, version) in rows {
        lists.read_states.push(v2::ReadState {
            conversation_id,
            read_seq,
            version,
        });
    }
    let rows: Vec<(Uuid, Uuid, i64)> = sqlx::query_as(
        "SELECT cp.conversation_id, cp.account_id, cp.version
         FROM conversation_participants cp JOIN conversations c ON c.id = cp.conversation_id JOIN accounts a ON a.id = cp.account_id
         WHERE cp.conversation_id = ANY($1) AND cp.deleted_at IS NULL AND c.deleted_at IS NULL AND a.deleted_at IS NULL AND c.kind IN ('dm', 'group_dm')
         ORDER BY cp.conversation_id, cp.account_id",
    )
    .bind(&conversation_ids)
    .fetch_all(&mut **tx)
    .await?;
    for (conversation_id, account_id, version) in rows {
        lists.participants.push(v2::Participant {
            conversation_id,
            account_id,
            version,
        });
    }
    let rows: Vec<(Uuid, Uuid, Vec<Uuid>, i64)> = sqlx::query_as(
        "SELECT m.community_id, m.account_id, ARRAY(
             SELECT r.id FROM member_roles mr
             JOIN roles r ON r.id = mr.role_id AND r.community_id = mr.community_id
             WHERE mr.community_id = m.community_id AND mr.account_id = m.account_id
             AND r.deleted_at IS NULL ORDER BY r.id
         ), m.version FROM community_members m JOIN accounts a ON a.id = m.account_id
         WHERE m.community_id = ANY($1) AND m.deleted_at IS NULL AND a.deleted_at IS NULL
         ORDER BY m.community_id, m.account_id",
    )
    .bind(&communities)
    .fetch_all(&mut **tx)
    .await?;
    for (community_id, account_id, role_ids, version) in rows {
        lists.memberships.push(v2::Membership {
            community_id,
            account_id,
            role_ids,
            version,
        });
    }
    let rows: Vec<(Uuid, Uuid, Option<String>, String, i64, i64)> = sqlx::query_as(
        "SELECT id, community_id, system_kind, name, permissions, version FROM roles
         WHERE community_id = ANY($1) AND deleted_at IS NULL ORDER BY id",
    )
    .bind(&communities)
    .fetch_all(&mut **tx)
    .await?;
    for (id, community_id, system_kind, name, permissions, version) in rows {
        lists.roles.push(v2::Role {
            id,
            community_id,
            system_kind,
            name,
            permissions: serde_json::json!(rbac::names(permissions)),
            version,
        });
    }
    let rows: Vec<(Uuid, Uuid, Uuid, String, Uuid, i64, i64)> = sqlx::query_as(
        "SELECT s.id, s.community_id, s.role_id, s.scope_type, s.scope_id, s.permissions, s.version
         FROM role_scopes s JOIN roles r ON r.id = s.role_id AND r.community_id = s.community_id
         WHERE s.community_id = ANY($1) AND s.deleted_at IS NULL AND r.deleted_at IS NULL
         AND ((s.scope_type = 'category' AND EXISTS (SELECT 1 FROM categories cat
             WHERE cat.id = s.scope_id AND cat.community_id = s.community_id AND cat.deleted_at IS NULL))
           OR (s.scope_type = 'channel' AND EXISTS (SELECT 1 FROM conversations c
             WHERE c.id = s.scope_id AND c.community_id = s.community_id AND c.kind = 'channel' AND c.deleted_at IS NULL)))
         ORDER BY s.id",
    )
    .bind(&communities)
    .fetch_all(&mut **tx)
    .await?;
    for (id, community_id, role_id, scope_type, scope_id, permissions, version) in rows {
        lists.role_scopes.push(v2::RoleScope {
            id,
            community_id,
            role_id,
            scope_type,
            scope_id,
            permissions: rbac::names(permissions)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            version,
        });
    }
    let mut peers: Vec<_> = policy.peers.into_iter().collect();
    peers.push(account_id);
    let rows: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT id, display_name, version FROM accounts
         WHERE id = ANY($1) AND deleted_at IS NULL ORDER BY id",
    )
    .bind(&peers)
    .fetch_all(&mut **tx)
    .await?;
    for (account_id, display_name, version) in rows {
        lists.users.push(v2::User {
            account_id,
            display_name,
            version,
        });
    }
    type RequestRow = (
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        String,
        String,
        Option<String>,
        i64,
    );
    let rows: Vec<RequestRow> = sqlx::query_as(r#"SELECT j.id, j.community_id, j.account_id, coalesce(a.username,''), a.display_name, j.status,
         to_char(j.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
         to_char(j.reviewed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), j.version
         FROM join_requests j JOIN accounts a ON a.id = j.account_id
         JOIN communities g ON g.id = j.community_id
         WHERE j.deleted_at IS NULL AND a.deleted_at IS NULL AND g.deleted_at IS NULL
         AND ((j.community_id = ANY($1) AND j.status = 'pending') OR
              (j.account_id = $2 AND (j.status = 'pending' OR
                 (j.status = 'rejected' AND j.reviewed_at >= now() - interval '30 days'))))
         ORDER BY j.id"#)
        .bind(&reviewers).bind(account_id).fetch_all(&mut **tx).await?;
    for (
        id,
        community_id,
        account_id,
        username,
        display_name,
        status,
        created_at,
        reviewed_at,
        version,
    ) in rows
    {
        lists.join_requests.push(v2::JoinRequest {
            id,
            community_id,
            account_id,
            username,
            display_name,
            status,
            created_at,
            reviewed_at,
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
    append!(categories);
    append!(conversations);
    append!(participants);
    append!(memberships);
    append!(roles);
    append!(role_scopes);
    append!(join_requests);
    append!(read_states);
    append!(users);
    frames.push(ServerMessage::SnapshotEnd {
        snapshot_id,
        chunk_count: frames.len() - 1,
    });
    Ok(frames)
}

// Additional routing variants are used by fixture publishers and future mutation handlers.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(super) enum Audience {
    Conversation {
        entity: Uuid,
        access: Uuid,
    },
    Category {
        community: Uuid,
        entity: Uuid,
    },
    Account(Uuid),
    Community(Uuid),
    Role {
        community: Uuid,
        entity: Uuid,
    },
    RoleScope {
        community: Uuid,
        entity: Uuid,
    },
    User(Uuid),
    JoinRequest {
        community: Uuid,
        applicant: Uuid,
        entity: Uuid,
    },
    ReadState {
        conversation: Uuid,
        access: Uuid,
        owner: Uuid,
    },
    Missing,
}

#[derive(Clone, Debug)]
pub(super) struct BusEvent {
    pub xid: u64,
    // Optional candidate set. Empty means every subscriber; routing is authoritative.
    pub audience: Vec<Uuid>,
    pub routing: Audience,
    pub message: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn dm_threads_and_peers_are_projected(pool: PgPool) -> Result<()> {
        let actor = Uuid::now_v7();
        let peer = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        for id in [actor, peer, outsider] {
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES ($1,'Test')")
                .bind(id)
                .execute(&pool)
                .await?;
        }
        let dm = Uuid::now_v7();
        let thread = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind) VALUES ($1,'group_dm')")
            .bind(dm)
            .execute(&pool)
            .await?;
        for id in [actor, peer] {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES ($1,$2)",
            )
            .bind(dm)
            .bind(id)
            .execute(&pool)
            .await?;
        }
        sqlx::query("INSERT INTO conversations(id,kind,parent_id,parent_message_id,name,created_by_account_id) VALUES ($1,'thread',$2,$3,'Thread',$4)").bind(thread).bind(dm).bind(Uuid::now_v7()).bind(actor).execute(&pool).await?;
        let (mut tx, _) = begin(&pool).await?;
        let frames = build(&mut tx, actor).await?;
        let mut conversations = Vec::new();
        let mut users = Vec::new();
        let mut participants = Vec::new();
        for frame in frames {
            if let ServerMessage::SnapshotChunk { lists, .. } = frame {
                conversations.extend(lists.conversations);
                users.extend(lists.users);
                participants.extend(lists.participants);
            }
        }
        assert_eq!(conversations.len(), 2);
        assert!(conversations.iter().any(|c| c.id == thread
            && c.parent_id == Some(dm)
            && c.created_by_account_id == Some(actor)));
        assert!(conversations.iter().all(|c| c.access_mode.is_empty()));
        assert_eq!(participants.len(), 2);
        assert_eq!(users.len(), 2);
        assert!(users.iter().any(|u| u.account_id == peer));
        assert!(!users.iter().any(|u| u.account_id == outsider));
        tx.commit().await?;
        let (mut tx, _) = begin(&pool).await?;
        for frame in build(&mut tx, outsider).await? {
            if let ServerMessage::SnapshotChunk { lists, .. } = frame {
                assert!(lists.conversations.is_empty());
                assert!(lists.participants.is_empty());
            }
        }
        Ok(())
    }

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
            role_scopes: (1..=2000)
                .map(|id| chat_core::v2::RoleScope {
                    id: Uuid::from_u128(id),
                    community_id: account_id,
                    role_id: account_id,
                    scope_type: "channel".into(),
                    scope_id: account_id,
                    permissions: vec!["view_channel".into()],
                    version: id as i64,
                })
                .collect(),
            join_requests: (1..=2000)
                .map(|id| chat_core::v2::JoinRequest {
                    id: Uuid::from_u128(id),
                    community_id: account_id,
                    account_id,
                    username: "ada".into(),
                    display_name: "\"".repeat(64),
                    status: "pending".into(),
                    created_at: "2026-12-28T00:00:00Z".into(),
                    reviewed_at: None,
                    version: id as i64,
                })
                .collect(),
            ..Default::default()
        };
        let frames = chunk(account, lists).unwrap();
        assert!(frames.len() > 3);
        let (mut count, mut scopes, mut requests) = (0, 0, 0);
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
            scopes += lists.role_scopes.len();
            requests += lists.join_requests.len();
        }
        assert_eq!((count, scopes, requests), (2000, 2000, 2000));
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
