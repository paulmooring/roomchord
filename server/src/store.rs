use sqlx::PgPool;
use uuid::Uuid;

#[cfg(test)]
const COMMUNITY: &str = "local";
#[cfg(test)]
const CHANNEL: &str = "general";

#[derive(sqlx::FromRow)]
pub struct Access {
    pub account_id: Uuid,
    pub channel_id: Uuid,
    pub author: String,
}

#[cfg(test)]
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
         JOIN public_channel_members m ON m.account_id = a.id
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

#[derive(Default, PartialEq, Eq)]
pub struct PolicyAccess {
    pub community_permissions: std::collections::HashMap<Uuid, crate::rbac::Permissions>,
    pub channel_permissions: std::collections::HashMap<Uuid, crate::rbac::Permissions>,
    pub peers: std::collections::HashSet<Uuid>,
}

impl PolicyAccess {
    pub fn visible(&self, target: Uuid) -> bool {
        self.channel_permissions
            .get(&target)
            .is_some_and(|mask| mask & crate::rbac::VIEW_CHANNEL != 0)
    }
}

// One statement gives every evaluator input the same PostgreSQL visibility window.
pub async fn policy_access<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    account: Uuid,
) -> sqlx::Result<PolicyAccess> {
    use crate::rbac;
    use sqlx::types::Json;
    #[derive(sqlx::FromRow)]
    struct Input {
        community: Uuid,
        owner: Uuid,
        roles: Json<Vec<(Uuid, Option<String>, i64)>>,
        channels: Json<Vec<(Uuid, String)>>,
        grants: Json<Vec<(Uuid, Uuid, i64)>>,
        peers: Vec<Uuid>,
    }
    let rows: Vec<Input> = sqlx::query_as(
        "SELECT g.id AS community, g.owner_account_id AS owner,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(r.id,r.system_kind,r.permissions)), '[]')
          FROM member_roles mr JOIN roles r ON r.id = mr.role_id AND r.community_id = mr.community_id
          WHERE mr.community_id = g.id AND mr.account_id = $1 AND r.deleted_at IS NULL) AS roles,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(c.id,c.access_mode)), '[]')
          FROM channels c WHERE c.community_id = g.id AND c.deleted_at IS NULL) AS channels,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(s.role_id,s.scope_id,s.permissions)), '[]')
          FROM role_scopes s JOIN channels c ON c.id = s.scope_id AND c.community_id = s.community_id
          JOIN roles r ON r.id = s.role_id AND r.community_id = s.community_id
          WHERE s.community_id = g.id AND s.scope_type = 'channel' AND s.deleted_at IS NULL
          AND c.deleted_at IS NULL AND r.deleted_at IS NULL) AS grants,
         ARRAY(SELECT p.account_id FROM community_members p JOIN accounts a ON a.id = p.account_id
          WHERE p.community_id = g.id AND p.deleted_at IS NULL AND a.deleted_at IS NULL) AS peers
         FROM community_members m JOIN communities g ON g.id = m.community_id
         JOIN accounts a ON a.id = m.account_id
         WHERE m.account_id = $1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL AND g.deleted_at IS NULL"
    ).bind(account).fetch_all(executor).await?;
    let mut access = PolicyAccess::default();
    for row in rows {
        let community = rbac::Community {
            id: row.community,
            owner: row.owner,
            active: true,
        };
        let member = rbac::Member {
            account,
            community: row.community,
            active: true,
        };
        let roles: Vec<_> = row
            .roles
            .0
            .into_iter()
            .map(|(id, kind, permissions)| rbac::Role {
                id,
                community: row.community,
                kind: match kind.as_deref() {
                    Some("owner") => rbac::SystemKind::Owner,
                    Some("mod") => rbac::SystemKind::Mod,
                    _ => rbac::SystemKind::User,
                },
                permissions,
                active: true,
            })
            .collect();
        let grants: Vec<_> = row
            .grants
            .0
            .into_iter()
            .map(|(role, target, permissions)| rbac::Grant {
                community: row.community,
                role,
                scope: rbac::Scope::Channel(target),
                permissions,
                active: true,
            })
            .collect();
        access
            .community_permissions
            .insert(row.community, community.permissions(member, &roles));
        access.peers.extend(row.peers);
        for (id, mode) in row.channels.0 {
            let channel = rbac::Channel {
                id,
                community: row.community,
                category: None,
                scoped: mode == "scoped",
                active: true,
            };
            access.channel_permissions.insert(
                id,
                community.channel_permissions(member, &roles, &channel, &grants),
            );
        }
    }
    Ok(access)
}

pub async fn audience(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    channel: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT m.account_id FROM community_members m
         JOIN channels c ON c.community_id = m.community_id
         JOIN accounts a ON a.id = m.account_id
         WHERE c.id = $1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL",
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
        "DELETE FROM community_members WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM role_scopes WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM join_requests WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM roles r WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM member_roles m WHERE m.role_id = r.id)
         AND NOT EXISTS (SELECT 1 FROM role_scopes s WHERE s.role_id = r.id)",
        "DELETE FROM channels c WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM role_scopes s WHERE s.scope_type = 'channel' AND s.scope_id = c.id)",
        "DELETE FROM communities g WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM channels c WHERE c.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM roles r WHERE r.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM community_members m WHERE m.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM invitations i WHERE i.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM join_requests j WHERE j.community_id = g.id)",
        "DELETE FROM accounts a WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM community_members m WHERE m.account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM communities g WHERE g.owner_account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM invitations i WHERE i.created_by_account_id = a.id OR i.target_account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM join_requests j WHERE j.account_id = a.id OR j.reviewed_by_account_id = a.id)",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    tx.commit().await
}

#[cfg(test)]
pub async fn fixture_community(pool: &PgPool, community: Uuid, slug: &str) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let owner = Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1,'Fixture owner')")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO communities (id, slug, name, owner_account_id) VALUES ($1,$2,'Home',$3)",
    )
    .bind(community)
    .bind(slug)
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    crate::cli::seed_roles(&mut tx, community).await?;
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
        crate::store::fixture_community(&pool, community, "local").await?;
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        let first: i64 = sqlx::query_scalar(
            "INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM channels WHERE id = $1),$2) RETURNING version",
        )
        .bind(channel)
        .bind(account)
        .fetch_one(&pool)
        .await?;
        let removed: i64 = sqlx::query_scalar("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM channels WHERE id = $1) AND account_id = $2 RETURNING version")
            .bind(channel).bind(account).fetch_one(&pool).await?;
        assert!(removed > first);
        assert!(access_for_account(&pool, account).await?.is_none());
        purge_deleted(&pool).await?;
        let readded: i64 = sqlx::query_scalar("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM channels WHERE id = $1),$2) ON CONFLICT (community_id, account_id) DO UPDATE SET deleted_at = NULL RETURNING version")
            .bind(channel).bind(account).fetch_one(&pool).await?;
        assert!(readded > removed);
        assert!(access_for_account(&pool, account).await?.is_some());
        sqlx::query("UPDATE community_members SET deleted_at = now() - interval '31 days' WHERE community_id = (SELECT community_id FROM channels WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&pool).await?;
        purge_deleted(&pool).await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM community_members")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 0);
        Ok(())
    }
}
