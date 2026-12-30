#[cfg(test)]
use chat_core::Message;
use sqlx::PgPool;
use uuid::Uuid;

#[cfg(test)]
pub const PAGE_SIZE: usize = 32;

#[cfg(test)]
pub async fn history(pool: &PgPool, channel: Uuid, after: i64) -> sqlx::Result<Vec<Message>> {
    let rows: Vec<(Uuid, i64, String, String)> = sqlx::query_as(
        "SELECT id, sequence, author, body FROM messages
         WHERE conversation_id = $1 AND sequence > $2 ORDER BY sequence LIMIT $3",
    )
    .bind(channel)
    .bind(after)
    .bind(PAGE_SIZE as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, sequence, author, body)| Message {
            id,
            sequence,
            author,
            body,
        })
        .collect())
}

/// Read messages in the requested traversal direction with one lookahead row.
pub async fn history_v2(
    pool: &PgPool,
    channel: Uuid,
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
) -> sqlx::Result<Vec<chat_core::v2::Message>> {
    let (query, cursor) = if let Some(after) = after {
        (
            r#"SELECT id, conversation_id, sequence, account_id, body,
                 to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
          FROM messages WHERE conversation_id = $1 AND sequence > $2 ORDER BY sequence LIMIT $3"#,
            Some(after),
        )
    } else {
        (
            r#"SELECT id, conversation_id, sequence, account_id, body,
                 to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
          FROM messages WHERE conversation_id = $1 AND ($2::bigint IS NULL OR sequence < $2)
          ORDER BY sequence DESC LIMIT $3"#,
            before,
        )
    };
    let rows: Vec<(Uuid, Uuid, i64, Uuid, String, String)> = sqlx::query_as(query)
        .bind(channel)
        .bind(cursor)
        .bind((limit + 1) as i64)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(
            |(message_id, conversation_id, seq, author_account_id, body, created_at)| {
                chat_core::v2::Message {
                    message_id,
                    conversation_id,
                    seq,
                    author_account_id,
                    body,
                    created_at,
                    edited_at: None,
                    deleted_at: None,
                    version: 0,
                    author_display_name: None,
                }
            },
        )
        .collect())
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub enum SendOutcome {
    Inserted,
    Duplicate,
    Conflict,
}

#[cfg(test)]
pub async fn send(
    pool: &PgPool,
    channel: Uuid,
    account: Uuid,
    author: &str,
    request_id: Uuid,
    body: &str,
) -> sqlx::Result<SendOutcome> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO message_sequences (conversation_id, last_sequence) VALUES ($1, 0)
         ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .execute(&mut *tx)
    .await?;
    // Hold the channel lock until the message commits, so cursor order follows commit order.
    let _: i64 = sqlx::query_scalar(
        "SELECT last_sequence FROM message_sequences WHERE conversation_id = $1 FOR UPDATE",
    )
    .bind(channel)
    .fetch_one(&mut *tx)
    .await?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT body FROM messages WHERE conversation_id = $1 AND account_id = $2 AND request_id = $3",
    )
    .bind(channel)
    .bind(account)
    .bind(request_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(existing) = existing {
        tx.commit().await?;
        return Ok(if existing == body {
            SendOutcome::Duplicate
        } else {
            SendOutcome::Conflict
        });
    }
    let sequence: i64 = sqlx::query_scalar(
        "UPDATE message_sequences SET last_sequence = last_sequence + 1
         WHERE conversation_id = $1 RETURNING last_sequence",
    )
    .bind(channel)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, sequence, account_id, request_id, author, body)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::now_v7())
    .bind(channel)
    .bind(sequence)
    .bind(account)
    .bind(request_id)
    .bind(author)
    .bind(body)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(SendOutcome::Inserted)
}

/// Append within the request layer's transaction. The legacy request_id
/// column receives an internal ID until v1 is removed.
pub async fn append_v2(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    access: &crate::store::Access,
    body: &str,
) -> sqlx::Result<chat_core::v2::Message> {
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO message_sequences (conversation_id, last_sequence) VALUES ($1, 1)
         ON CONFLICT (conversation_id) DO UPDATE SET last_sequence = message_sequences.last_sequence + 1
         RETURNING last_sequence",
    )
    .bind(access.channel_id)
    .fetch_one(&mut **tx)
    .await?;
    let message_id = Uuid::now_v7();
    let created_at = sqlx::query_scalar(
        r#"INSERT INTO messages (id, conversation_id, sequence, account_id, request_id, author, body)
           VALUES ($1, $2, $3, $4, $5, $6, $7)
           RETURNING to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#,
    )
    .bind(message_id)
    .bind(access.channel_id)
    .bind(seq)
    .bind(access.account_id)
    .bind(Uuid::now_v7())
    .bind(&access.author)
    .bind(body)
    .fetch_one(&mut **tx)
    .await?;
    Ok(chat_core::v2::Message {
        message_id,
        conversation_id: access.channel_id,
        seq,
        author_account_id: access.account_id,
        body: body.into(),
        created_at,
        edited_at: None,
        deleted_at: None,
        version: 0,
        author_display_name: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MIGRATOR, store};
    use anyhow::{Context, Result};

    async fn setup(pool: &PgPool) -> Result<store::Access> {
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        let account = Uuid::now_v7();
        crate::store::fixture_community(pool, community, "local").await?;
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(pool)
            .await?;
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Ada')")
            .bind(account)
            .execute(pool)
            .await?;
        sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM channels WHERE id = $1), $2)")
            .bind(channel)
            .bind(account)
            .execute(pool)
            .await?;
        store::access_for_account(pool, account)
            .await?
            .context("missing channel access")
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn legacy_message_timestamp_upgrade(pool: PgPool) -> Result<()> {
        sqlx::raw_sql(include_str!("../migrations/0001_messaging.sql"))
            .execute(&pool)
            .await?;
        let channel = Uuid::now_v7();
        let account = Uuid::now_v7();
        let message = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO messages (id, channel_id, sequence, account_id, request_id, author, body)
                     VALUES ($1, $2, 1, $3, $4, 'Ada', 'Legacy')",
        )
        .bind(message)
        .bind(channel)
        .bind(account)
        .bind(Uuid::now_v7())
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!("../migrations/0002_accounts_auth.sql"))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(include_str!("../migrations/0003_entity_versions.sql"))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(include_str!("../migrations/0004_message_created_at.sql"))
            .execute(&pool)
            .await?;

        let created: bool = sqlx::query_scalar(
            "SELECT created_at IS NOT NULL AND created_at <= now() FROM messages WHERE id = $1",
        )
        .bind(message)
        .fetch_one(&pool)
        .await?;
        assert!(created);
        let legacy = history_v2(&pool, channel, None, None, 1).await?;
        assert_eq!(legacy[0].message_id, message);
        assert_eq!(legacy[0].seq, 1);
        assert_eq!(legacy[0].body, "Legacy");

        sqlx::query("INSERT INTO message_sequences (channel_id, last_sequence) VALUES ($1, 1)")
            .bind(channel)
            .execute(&pool)
            .await?;
        super::send(&pool, channel, account, "Ada", Uuid::now_v7(), "New").await?;
        // Use a non-UTC offset to verify the serialized timestamp comes from
        // the stored instant, independent of the sequence and session timezone.
        sqlx::query(
            "UPDATE messages SET created_at = '2026-01-02 03:04:05.123456+02' WHERE body = 'New'",
        )
        .execute(&pool)
        .await?;
        let rows = history_v2(&pool, channel, None, Some(0), 2).await?;
        let new = rows.iter().find(|row| row.body == "New").unwrap();
        assert_eq!(new.created_at, "2026-01-02T01:04:05.123456Z");
        assert_eq!(new.author_account_id, account);
        Ok(())
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn concurrent_retries_commit_one_message_and_preserve_cursor(pool: PgPool) -> Result<()> {
        let access = setup(&pool).await?;
        let send = |request, body| {
            super::send(
                &pool,
                access.channel_id,
                access.account_id,
                &access.author,
                request,
                body,
            )
        };
        let original = Uuid::now_v7();
        let (first, retry) = tokio::try_join!(send(original, "first"), send(original, "first"),)?;
        assert!(matches!(
            (first, retry),
            (SendOutcome::Inserted, SendOutcome::Duplicate)
                | (SendOutcome::Duplicate, SendOutcome::Inserted)
        ));
        assert_eq!(send(original, "changed").await?, SendOutcome::Conflict);

        send(Uuid::now_v7(), "second").await?;
        let history = history(&pool, access.channel_id, 0).await?;
        assert_eq!(
            history
                .iter()
                .map(|message| message.sequence)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            super::history(&pool, access.channel_id, 1).await?,
            history[1..]
        );
        Ok(())
    }
}
