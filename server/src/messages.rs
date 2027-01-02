use chat_core::v2::Message;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

const COLUMNS: &str = r#"id AS message_id, conversation_id, sequence AS seq,
    account_id AS author_account_id, body,
    to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_at,
    to_char(edited_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS edited_at,
    to_char(deleted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS deleted_at,
    version, reactions, pinned"#;

#[derive(sqlx::FromRow)]
struct MessageRow {
    message_id: Uuid,
    conversation_id: Uuid,
    seq: i64,
    author_account_id: Uuid,
    body: Option<String>,
    created_at: String,
    edited_at: Option<String>,
    deleted_at: Option<String>,
    version: i64,
    reactions: sqlx::types::Json<std::collections::BTreeMap<String, Vec<Uuid>>>,
    pinned: bool,
}

impl From<MessageRow> for Message {
    fn from(row: MessageRow) -> Self {
        Self {
            message_id: row.message_id,
            conversation_id: row.conversation_id,
            seq: row.seq,
            author_account_id: row.author_account_id,
            body: row.body.unwrap_or_default(),
            created_at: row.created_at,
            edited_at: row.edited_at,
            deleted_at: row.deleted_at,
            version: row.version,
            author_display_name: None,
            reactions: row.reactions.0,
            pinned: row.pinned,
        }
    }
}

/// Read messages in the requested traversal direction with one lookahead row.
pub async fn history_v2(
    pool: &PgPool,
    conversation_id: Uuid,
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
) -> sqlx::Result<Vec<Message>> {
    let (predicate, cursor) = if let Some(after) = after {
        ("sequence > $2 ORDER BY sequence", Some(after))
    } else {
        (
            "($2::bigint IS NULL OR sequence < $2) ORDER BY sequence DESC",
            before,
        )
    };
    let query = format!(
        "SELECT {COLUMNS} FROM messages WHERE conversation_id = $1 AND {predicate} LIMIT $3"
    );
    let rows: Vec<MessageRow> = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(conversation_id)
        .bind(cursor)
        .bind((limit + 1) as i64)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// Read the durable sequence watermark, including empty conversations.
pub async fn last_seq(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT coalesce((SELECT last_sequence FROM message_sequences WHERE conversation_id=$1), 0)",
    )
    .bind(conversation_id)
    .fetch_one(&mut **tx)
    .await
}

/// Append within the request layer's transaction.
pub async fn append_v2(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
    account_id: Uuid,
    body: &str,
) -> sqlx::Result<Message> {
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO message_sequences (conversation_id, last_sequence) VALUES ($1, 1)
         ON CONFLICT (conversation_id) DO UPDATE SET last_sequence = message_sequences.last_sequence + 1
         RETURNING last_sequence",
    )
    .bind(conversation_id)
    .fetch_one(&mut **tx)
    .await?;
    let query = format!(
        "INSERT INTO messages (id, conversation_id, sequence, account_id, body)
        VALUES ($1, $2, $3, $4, $5) RETURNING {COLUMNS}"
    );
    let row: MessageRow = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(Uuid::now_v7())
        .bind(conversation_id)
        .bind(seq)
        .bind(account_id)
        .bind(body)
        .fetch_one(&mut **tx)
        .await?;
    Ok(row.into())
}

// Consumed by the thread and message mutation handlers in the next task.
#[allow(dead_code)]
pub async fn message_active_in_conversation(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM messages WHERE id = $1 AND conversation_id = $2 AND deleted_at IS NULL)")
        .bind(message_id).bind(conversation_id).fetch_one(&mut **tx).await
}

#[allow(dead_code)]
pub enum EditOutcome {
    NotFound,
    Forbidden,
    Unchanged(Message),
    Updated(Message),
}

#[allow(dead_code)]
async fn lock_message(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<Option<Message>> {
    let query =
        format!("SELECT {COLUMNS} FROM messages WHERE conversation_id = $1 AND id = $2 FOR UPDATE");
    let row: Option<MessageRow> = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(conversation_id)
        .bind(message_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.map(Into::into))
}

#[allow(dead_code)]
pub async fn edit_v2(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
    message_id: Uuid,
    actor: Uuid,
    new_body: &str,
) -> sqlx::Result<EditOutcome> {
    let Some(message) = lock_message(tx, conversation_id, message_id).await? else {
        return Ok(EditOutcome::NotFound);
    };
    if message.deleted_at.is_some() {
        return Ok(EditOutcome::NotFound);
    }
    if message.author_account_id != actor {
        return Ok(EditOutcome::Forbidden);
    }
    if message.body == new_body {
        return Ok(EditOutcome::Unchanged(message));
    }
    let query = format!(
        "UPDATE messages SET body = $2, edited_at = now() WHERE id = $1 RETURNING {COLUMNS}"
    );
    let row: MessageRow = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(message_id)
        .bind(new_body)
        .fetch_one(&mut **tx)
        .await?;
    Ok(EditOutcome::Updated(row.into()))
}

#[allow(dead_code)]
pub enum DeleteOutcome {
    NotFound,
    Forbidden,
    AlreadyDeleted {
        seq: i64,
        deleted_at: String,
        version: i64,
    },
    Deleted(Message),
}

#[allow(dead_code)]
pub async fn delete_v2(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
    message_id: Uuid,
    actor: Uuid,
    can_moderate: bool,
) -> sqlx::Result<DeleteOutcome> {
    let Some(message) = lock_message(tx, conversation_id, message_id).await? else {
        return Ok(DeleteOutcome::NotFound);
    };
    if message.author_account_id != actor && !can_moderate {
        return Ok(DeleteOutcome::Forbidden);
    }
    if let Some(deleted_at) = message.deleted_at {
        return Ok(DeleteOutcome::AlreadyDeleted {
            seq: message.seq,
            deleted_at,
            version: message.version,
        });
    }
    let query = format!(
        "UPDATE messages SET body = NULL, deleted_at = now(), reactions='{{}}'::jsonb, pinned=false WHERE id = $1 RETURNING {COLUMNS}"
    );
    let row: MessageRow = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(message_id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(DeleteOutcome::Deleted(row.into()))
}

pub async fn update_rich(
    tx: &mut Transaction<'_, Postgres>,
    conversation: Uuid,
    id: Uuid,
    actor: Uuid,
    reaction: Option<(&str, bool)>,
    pin: Option<bool>,
) -> sqlx::Result<Option<(Message, bool)>> {
    let Some(mut message) = lock_message(tx, conversation, id).await? else {
        return Ok(None);
    };
    if message.deleted_at.is_some() {
        return Ok(None);
    }
    let original = message.reactions.clone();
    let old_pin = message.pinned;
    if let Some((emoji, enabled)) = reaction {
        let total: usize = message.reactions.values().map(Vec::len).sum();
        let accounts = message.reactions.entry(emoji.to_owned()).or_default();
        if enabled && !accounts.contains(&actor) {
            if total >= 100 {
                return Ok(None);
            }
            accounts.push(actor);
            accounts.sort_unstable();
        } else if !enabled {
            accounts.retain(|id| *id != actor);
        }
        if accounts.is_empty() {
            message.reactions.remove(emoji);
        }
    }
    if let Some(pin) = pin {
        if pin && !old_pin {
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE conversation_id=$1 AND pinned AND deleted_at IS NULL").bind(conversation).fetch_one(&mut **tx).await?;
            if count >= 50 {
                return Ok(None);
            }
        }
        message.pinned = pin;
    }
    if message.reactions == original && message.pinned == old_pin {
        return Ok(Some((message, false)));
    }
    let query =
        format!("UPDATE messages SET reactions=$2,pinned=$3 WHERE id=$1 RETURNING {COLUMNS}");
    let row: MessageRow = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(id)
        .bind(sqlx::types::Json(&message.reactions))
        .bind(message.pinned)
        .fetch_one(&mut **tx)
        .await?;
    Ok(Some((row.into(), true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn message_boundary(pool: PgPool) -> anyhow::Result<()> {
        let conversation = Uuid::now_v7();
        let author = Uuid::now_v7();
        let other = Uuid::now_v7();
        let mut tx = pool.begin().await?;
        let original = append_v2(&mut tx, conversation, author, "original").await?;
        let id = original.message_id;
        assert!(message_active_in_conversation(&mut tx, conversation, id).await?);
        assert!(matches!(
            edit_v2(&mut tx, conversation, id, other, "changed").await?,
            EditOutcome::Forbidden
        ));
        assert!(
            matches!(edit_v2(&mut tx, conversation, id, author, "original").await?, EditOutcome::Unchanged(message) if message.version == original.version && message.edited_at.is_none())
        );
        let EditOutcome::Updated(edited) =
            edit_v2(&mut tx, conversation, id, author, "changed").await?
        else {
            panic!("expected edit");
        };
        assert!(edited.version > original.version);
        assert!(edited.edited_at.is_some());
        assert!(matches!(
            delete_v2(&mut tx, conversation, id, other, false).await?,
            DeleteOutcome::Forbidden
        ));
        let DeleteOutcome::Deleted(tombstone) =
            delete_v2(&mut tx, conversation, id, other, true).await?
        else {
            panic!("expected deletion");
        };
        let seq = tombstone.seq;
        let version = tombstone.version;
        let deleted_at = tombstone.deleted_at.unwrap();
        assert_eq!(seq, original.seq);
        assert!(version > edited.version);
        assert!(
            matches!(delete_v2(&mut tx, conversation, id, author, false).await?, DeleteOutcome::AlreadyDeleted { seq: same_seq, deleted_at: same_time, version: same_version } if same_seq == seq && same_time == deleted_at && same_version == version)
        );
        assert!(!message_active_in_conversation(&mut tx, conversation, id).await?);
        assert!(matches!(
            edit_v2(&mut tx, conversation, id, author, "resurrect").await?,
            EditOutcome::NotFound
        ));
        let next = append_v2(&mut tx, conversation, author, "next").await?;
        assert_eq!(next.seq, seq + 1);
        tx.commit().await?;
        let history = history_v2(&pool, conversation, None, Some(0), 10).await?;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].body, "");
        assert_eq!(history[0].version, version);
        assert_eq!(history[1].body, "next");
        sqlx::query("UPDATE messages SET deleted_at = now() - interval '31 days' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await?;
        crate::store::purge_deleted(&pool).await?;
        assert_eq!(
            history_v2(&pool, conversation, None, Some(0), 10)
                .await?
                .len(),
            2
        );
        Ok(())
    }
}
