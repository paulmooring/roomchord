use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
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

pub async fn provision(pool: &PgPool, display_name: &str) -> Result<String> {
    let name = display_name.trim();
    ensure!(
        (1..=64).contains(&name.chars().count()),
        "display name must have 1 to 64 characters"
    );
    let token = hex::encode(rand::random::<[u8; 32]>());
    let account = Uuid::now_v7();
    let mut tx = pool.begin().await?;

    // Both upserts return the existing IDs if another invocation provisioned the channel first.
    let community: Uuid = sqlx::query_scalar(
        "INSERT INTO communities (id, slug) VALUES ($1, $2)
         ON CONFLICT (slug) DO UPDATE SET slug = EXCLUDED.slug RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(COMMUNITY)
    .fetch_one(&mut *tx)
    .await?;
    let channel: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (id, community_id, name) VALUES ($1, $2, $3)
         ON CONFLICT (community_id, name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(community)
    .bind(CHANNEL)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, $2)")
        .bind(account)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO channel_members (channel_id, account_id) VALUES ($1, $2)")
        .bind(channel)
        .bind(account)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO device_sessions (id, account_id, token_hash, expires_at)
         VALUES ($1, $2, $3, now() + interval '1 day')",
    )
    .bind(Uuid::now_v7())
    .bind(account)
    .bind(token_hash(&token))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(token)
}

pub fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub async fn access(pool: &PgPool, hash: &[u8]) -> sqlx::Result<Option<Access>> {
    sqlx::query_as(
        "SELECT a.id AS account_id, a.display_name AS author, c.id AS channel_id, c.name AS channel
         FROM device_sessions s
         JOIN accounts a ON a.id = s.account_id
         JOIN channel_members m ON m.account_id = a.id
         JOIN channels c ON c.id = m.channel_id
         JOIN communities g ON g.id = c.community_id
         WHERE s.token_hash = $1 AND s.expires_at > now() AND g.slug = $2 AND c.name = $3",
    )
    .bind(hash)
    .bind(COMMUNITY)
    .bind(CHANNEL)
    .fetch_optional(pool)
    .await
}
