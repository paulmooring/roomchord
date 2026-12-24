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

pub async fn access_for_account(pool: &PgPool, account_id: Uuid) -> sqlx::Result<Option<Access>> {
    sqlx::query_as(
        "SELECT a.id AS account_id,
                a.display_name AS author,
                c.id AS channel_id,
                c.name AS channel
         FROM accounts a
         JOIN channel_members m ON m.account_id = a.id
         JOIN channels c ON c.id = m.channel_id
         JOIN communities g ON g.id = c.community_id
         WHERE a.id = $1 AND g.slug = $2 AND c.name = $3",
    )
    .bind(account_id)
    .bind(COMMUNITY)
    .bind(CHANNEL)
    .fetch_optional(pool)
    .await
}
