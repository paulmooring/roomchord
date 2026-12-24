use chat_core::Message;
use sqlx::PgPool;
use uuid::Uuid;

pub const PAGE_SIZE: usize = 32;

pub async fn history(pool: &PgPool, channel: Uuid, after: i64) -> sqlx::Result<Vec<Message>> {
    let rows: Vec<(Uuid, i64, String, String)> = sqlx::query_as(
        "SELECT id, sequence, author, body FROM messages
         WHERE channel_id = $1 AND sequence > $2 ORDER BY sequence LIMIT $3",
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

#[derive(Debug, PartialEq, Eq)]
pub enum SendOutcome {
    Inserted,
    Duplicate,
    Conflict,
}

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
        "INSERT INTO message_sequences (channel_id, last_sequence) VALUES ($1, 0)
         ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .execute(&mut *tx)
    .await?;
    // Hold the channel lock until the message commits, so cursor order follows commit order.
    let _: i64 = sqlx::query_scalar(
        "SELECT last_sequence FROM message_sequences WHERE channel_id = $1 FOR UPDATE",
    )
    .bind(channel)
    .fetch_one(&mut *tx)
    .await?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT body FROM messages WHERE channel_id = $1 AND account_id = $2 AND request_id = $3",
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
         WHERE channel_id = $1 RETURNING last_sequence",
    )
    .bind(channel)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messages (id, channel_id, sequence, account_id, request_id, author, body)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MIGRATOR, store};
    use anyhow::{Context, Result};

    async fn setup(pool: &PgPool) -> Result<store::Access> {
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        let account = Uuid::now_v7();
        sqlx::query("INSERT INTO communities (id, slug) VALUES ($1, 'local')")
            .bind(community)
            .execute(pool)
            .await?;
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(pool)
            .await?;
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Ada')")
            .bind(account)
            .execute(pool)
            .await?;
        sqlx::query("INSERT INTO channel_members (channel_id, account_id) VALUES ($1, $2)")
            .bind(channel)
            .bind(account)
            .execute(pool)
            .await?;
        store::access_for_account(pool, account)
            .await?
            .context("missing channel access")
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
