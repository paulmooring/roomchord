use sqlx::PgPool;
use uuid::Uuid;

const COMMUNITY: &str = "local";
const CHANNEL: &str = "general";

#[derive(sqlx::FromRow)]
pub struct Access {
    pub account_id: Uuid,
    pub channel_id: Uuid,
    pub author: String,
    pub channel: String,
}

pub async fn access_for_account<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    account_id: Uuid,
) -> sqlx::Result<Option<Access>> {
    sqlx::query_as(
        "SELECT a.id AS account_id,
                a.display_name AS author,
                c.id AS channel_id,
                c.name AS channel
         FROM accounts a
         JOIN channel_members m ON m.account_id = a.id
         JOIN channels c ON c.id = m.channel_id
         JOIN communities g ON g.id = c.community_id
         WHERE a.id = $1 AND g.slug = $2 AND c.name = $3
           AND a.deleted_at IS NULL AND m.deleted_at IS NULL
           AND c.deleted_at IS NULL AND g.deleted_at IS NULL",
    )
    .bind(account_id)
    .bind(COMMUNITY)
    .bind(CHANNEL)
    .fetch_optional(pool)
    .await
}

pub async fn audience(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    channel: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT m.account_id FROM channel_members m
         JOIN accounts a ON a.id = m.account_id
         WHERE m.channel_id = $1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL",
    )
    .bind(channel)
    .fetch_all(&mut **tx)
    .await
}

/// Purge old tombstones in dependency order. A parent with retained
/// memberships or channels is kept until its dependents are eligible.
pub async fn purge_deleted(pool: &PgPool) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    for statement in [
        "DELETE FROM channel_members WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM channels c WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM channel_members m WHERE m.channel_id = c.id)",
        "DELETE FROM communities g WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM channels c WHERE c.community_id = g.id)",
        "DELETE FROM accounts a WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM channel_members m WHERE m.account_id = a.id)",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn membership_versions_and_purge(pool: PgPool) -> sqlx::Result<()> {
        let account = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Ada')")
            .bind(account)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO communities (id, slug) VALUES ($1, 'local')")
            .bind(community)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        let first: i64 = sqlx::query_scalar(
            "INSERT INTO channel_members (channel_id, account_id) VALUES ($1,$2) RETURNING version",
        )
        .bind(channel)
        .bind(account)
        .fetch_one(&pool)
        .await?;
        let removed: i64 = sqlx::query_scalar("UPDATE channel_members SET deleted_at = now() WHERE channel_id = $1 AND account_id = $2 RETURNING version")
            .bind(channel).bind(account).fetch_one(&pool).await?;
        assert!(removed > first);
        assert!(access_for_account(&pool, account).await?.is_none());
        purge_deleted(&pool).await?;
        let readded: i64 = sqlx::query_scalar("INSERT INTO channel_members (channel_id, account_id) VALUES ($1,$2) ON CONFLICT (channel_id, account_id) DO UPDATE SET deleted_at = NULL RETURNING version")
            .bind(channel).bind(account).fetch_one(&pool).await?;
        assert!(readded > removed);
        assert!(access_for_account(&pool, account).await?.is_some());
        sqlx::query("UPDATE channel_members SET deleted_at = now() - interval '31 days' WHERE channel_id = $1 AND account_id = $2")
            .bind(channel).bind(account).execute(&pool).await?;
        purge_deleted(&pool).await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM channel_members")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 0);
        Ok(())
    }
}
