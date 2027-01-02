//! Offline migration handoff for application-generated IDs.
use anyhow::Result;
use sqlx::{
    PgPool,
    migrate::{Migrate, Migrator},
};
use uuid::Uuid;

pub async fn migrate(pool: &PgPool) -> Result<()> {
    let mut conn = pool.acquire().await?.detach();
    // Apply the immutable baseline before constructing the legacy handoff.
    crate::MIGRATOR.run_to(5, &mut conn).await?;
    conn.lock().await?;
    let applied: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version = 6)")
            .fetch_one(&mut conn)
            .await?;
    let mut recovery = None;
    if !applied {
        let populated: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accounts) OR EXISTS (SELECT 1 FROM communities)",
        )
        .fetch_one(&mut conn)
        .await?;
        if populated {
            let owner: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM accounts WHERE is_instance_owner AND deleted_at IS NULL",
            )
            .fetch_optional(&mut conn)
            .await?;
            let owner_id = owner.unwrap_or_else(Uuid::now_v7);
            let recovery_username = owner
                .is_none()
                .then(|| format!("recovery-{}", &owner_id.simple().to_string()[12..]));
            let mut communities: Vec<(Uuid, String)> =
                sqlx::query_as("SELECT id, slug FROM communities")
                    .fetch_all(&mut conn)
                    .await?;
            if !communities.iter().any(|(_, slug)| slug == "local") {
                communities.push((Uuid::now_v7(), "local".into()));
            }
            sqlx::query(
                "CREATE TEMP TABLE community_upgrade (
                community_id uuid PRIMARY KEY, owner_id uuid NOT NULL, general_id uuid NOT NULL,
                owner_role uuid NOT NULL, mod_role uuid NOT NULL, user_role uuid NOT NULL,
                recovery_username text)",
            )
            .execute(&mut conn)
            .await?;
            for (id, _) in communities {
                sqlx::query("INSERT INTO community_upgrade VALUES ($1,$2,$3,$4,$5,$6,$7)")
                    .bind(id)
                    .bind(owner_id)
                    .bind(Uuid::now_v7())
                    .bind(Uuid::now_v7())
                    .bind(Uuid::now_v7())
                    .bind(Uuid::now_v7())
                    .bind(&recovery_username)
                    .execute(&mut conn)
                    .await?;
            }
            recovery = recovery_username;
        }
    }
    let migrator = Migrator {
        migrations: crate::MIGRATOR.migrations.clone(),
        locking: false,
        ..Migrator::DEFAULT
    };
    migrator.run(&mut conn).await?;
    conn.unlock().await?;
    if let Some(username) = recovery {
        tracing::warn!(%username, "legacy recovery owner requires operator password reset");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{messages, store};

    async fn seed_legacy_message(pool: &PgPool, channel: Uuid, account: Uuid) -> Result<Uuid> {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO message_sequences (channel_id,last_sequence) VALUES ($1,1)")
            .bind(channel)
            .execute(pool)
            .await?;
        sqlx::query("INSERT INTO messages (id,channel_id,sequence,account_id,request_id,author,body) VALUES ($1,$2,1,$3,$4,'Legacy','original')")
            .bind(id).bind(channel).bind(account).bind(Uuid::now_v7()).execute(pool).await?;
        Ok(id)
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn populated_upgrade(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(5, &pool).await?;
        let owner = Uuid::now_v7();
        let member = Uuid::now_v7();
        let removed = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        for id in [owner, member, removed, outsider] {
            sqlx::query("INSERT INTO accounts (id, display_name, is_instance_owner) VALUES ($1,'Legacy',$2)")
                .bind(id).bind(id == owner).execute(&pool).await?;
        }
        sqlx::query("INSERT INTO communities (id,slug) VALUES ($1,'local')")
            .bind(community)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1,$2,'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        for id in [member, removed] {
            sqlx::query("INSERT INTO channel_members (channel_id, account_id, deleted_at) VALUES ($1,$2, CASE WHEN $3 THEN now() ELSE NULL END)")
                .bind(channel).bind(id).bind(id == removed).execute(&pool).await?;
        }
        let before = seed_legacy_message(&pool, channel, member).await?;
        sqlx::query("UPDATE messages SET created_at = '2026-01-02 03:04:05.123456+02' WHERE id=$1")
            .bind(before)
            .execute(&pool)
            .await?;
        // Running SQL without the handoff must fail atomically.
        let mut conn = pool.acquire().await?.detach();
        assert!(crate::MIGRATOR.run(&mut conn).await.is_err());
        drop(conn);
        let version: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
            .fetch_one(&pool)
            .await?;
        assert_eq!(version, 5);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM channel_members")
                .fetch_one(&pool)
                .await?,
            2
        );
        migrate(&pool).await?;
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM communities WHERE slug = 'local'")
                .fetch_one(&pool)
                .await?,
            community
        );
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT owner_account_id FROM communities")
                .fetch_one(&pool)
                .await?,
            owner
        );
        assert_eq!(
            sqlx::query_scalar::<_, Vec<i64>>(
                "SELECT array_agg(permissions ORDER BY permissions) FROM roles"
            )
            .fetch_one(&pool)
            .await?,
            vec![392, 508, 511]
        );
        for id in [owner, member] {
            assert_eq!(
                store::access_for_account(&pool, id)
                    .await?
                    .unwrap()
                    .channel_id,
                channel
            );
        }
        for id in [removed, outsider] {
            assert!(store::access_for_account(&pool, id).await?.is_none());
        }
        let after = messages::history_v2(&pool, channel, None, None, 10).await?;
        assert_eq!(before, after[0].message_id);
        assert_eq!(after[0].body, "original");
        assert_eq!(after[0].seq, 1);
        assert_eq!(after[0].created_at, "2026-01-02T01:04:05.123456Z");
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT last_sequence FROM message_sequences WHERE conversation_id = $1"
            )
            .bind(channel)
            .fetch_one(&pool)
            .await?,
            1
        );
        let mut tx = pool.begin().await?;
        messages::append_v2(&mut tx, channel, owner, "new").await?;
        tx.commit().await?;
        assert_eq!(
            messages::history_v2(&pool, channel, None, None, 10).await?[0].seq,
            2
        );
        migrate(&pool).await?;
        Ok(())
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn version_six_upgrade_preserves_scopes(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(6, &pool).await?;
        let community = Uuid::now_v7();
        store::fixture_community(&pool, community, "local").await?;
        let channel = Uuid::now_v7();
        let scope = Uuid::now_v7();
        let version: i64 = sqlx::query_scalar("INSERT INTO channels (id,community_id,name,access_mode) VALUES ($1,$2,'general','scoped') RETURNING version")
            .bind(channel).bind(community).fetch_one(&pool).await?;
        sqlx::query("INSERT INTO role_scopes (id,community_id,role_id,scope_type,scope_id,permissions) SELECT $1,community_id,id,'channel',$2,128 FROM roles WHERE community_id=$3 AND system_kind='user'")
            .bind(scope).bind(channel).bind(community).execute(&pool).await?;
        migrate(&pool).await?;
        let preserved: (i64, String) = sqlx::query_as(
            "SELECT version,access_mode FROM conversations WHERE id=$1 AND kind='channel'",
        )
        .bind(channel)
        .fetch_one(&pool)
        .await?;
        assert_eq!(preserved, (version, "scoped".into()));
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT scope_id FROM role_scopes WHERE id=$1")
                .bind(scope)
                .fetch_one(&pool)
                .await?,
            channel
        );
        Ok(())
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn ownerless_upgrade(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(5, &pool).await?;
        let account = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id,display_name) VALUES ($1,'Legacy')")
            .bind(account)
            .execute(&pool)
            .await?;
        migrate(&pool).await?;
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE name = 'Home'")
                .fetch_one(&pool)
                .await?;
        assert_ne!(account, owner);
        assert!(store::access_for_account(&pool, owner).await?.is_some());
        assert!(store::access_for_account(&pool, account).await?.is_none());
        Ok(())
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn owner_only_upgrade(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(5, &pool).await?;
        let owner = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO accounts (id,display_name,is_instance_owner) VALUES ($1,'Legacy',true)",
        )
        .bind(owner)
        .execute(&pool)
        .await?;
        migrate(&pool).await?;
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT owner_account_id FROM communities")
                .fetch_one(&pool)
                .await?,
            owner
        );
        assert!(store::access_for_account(&pool, owner).await?.is_some());
        Ok(())
    }
    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn deleted_owner_and_unexpected_layout(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(5, &pool).await?;
        let old_owner = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id,display_name,is_instance_owner,deleted_at) VALUES ($1,'Deleted',true,now())").bind(old_owner).execute(&pool).await?;
        sqlx::query("INSERT INTO communities (id,slug,deleted_at) VALUES ($1,'local',now())")
            .bind(community)
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO channels (id,community_id,name,deleted_at) VALUES ($1,$2,'general',now())",
        )
        .bind(channel)
        .bind(community)
        .execute(&pool)
        .await?;
        migrate(&pool).await?;
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id = $1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        assert_ne!(old_owner, owner);
        // The tombstoned #general channel stays inaccessible: its deleted
        // history is not resurrected by the upgrade.
        let still_tombstoned: bool =
            sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM conversations WHERE id = $1")
                .bind(channel)
                .fetch_one(&pool)
                .await?;
        assert!(still_tombstoned);
        assert!(store::access_for_account(&pool, owner).await?.is_none());
        assert!(store::access_for_account(&pool, old_owner).await?.is_none());
        Ok(())
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn tombstoned_history_stays_inaccessible(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(5, &pool).await?;
        let owner = Uuid::now_v7();
        let member = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO accounts (id, display_name, is_instance_owner) VALUES ($1,'Owner',true)",
        )
        .bind(owner)
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1,'Member')")
            .bind(member)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO communities (id,slug,deleted_at) VALUES ($1,'local',now())")
            .bind(community)
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO channels (id,community_id,name,deleted_at) VALUES ($1,$2,'general',now())",
        )
        .bind(channel)
        .bind(community)
        .execute(&pool)
        .await?;
        seed_legacy_message(&pool, channel, owner).await?;
        migrate(&pool).await?;
        // The #general channel stays tombstoned: its deleted history is inaccessible.
        let still_tombstoned: bool =
            sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM conversations WHERE id = $1")
                .bind(channel)
                .fetch_one(&pool)
                .await?;
        assert!(still_tombstoned);
        // A member admitted after the upgrade cannot see the tombstoned history.
        assert!(store::access_for_account(&pool, member).await?.is_none());
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn constraints(pool: PgPool) -> Result<()> {
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_constraint WHERE contype = 'f' AND conrelid IN ('messages'::regclass, 'message_sequences'::regclass)").fetch_one(&pool).await?, 0);
        let community = Uuid::now_v7();
        let other = Uuid::now_v7();
        store::fixture_community(&pool, community, "local").await?;
        store::fixture_community(&pool, other, "other").await?;
        let account: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id = $1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let role: Uuid = sqlx::query_scalar(
            "SELECT id FROM roles WHERE community_id = $1 AND system_kind = 'user'",
        )
        .bind(other)
        .fetch_one(&pool)
        .await?;
        sqlx::query("INSERT INTO community_members (community_id,account_id) VALUES ($1,$2)")
            .bind(community)
            .bind(account)
            .execute(&pool)
            .await?;
        assert!(
            sqlx::query("INSERT INTO member_roles VALUES ($1,$2,$3)")
                .bind(community)
                .bind(account)
                .bind(role)
                .execute(&pool)
                .await
                .is_err()
        );
        let invitation = Uuid::now_v7();
        assert!(sqlx::query("INSERT INTO invitations (id,community_id,created_by_account_id,kind,target_account_id) VALUES ($1,$2,$3,'direct',$3)").bind(invitation).bind(community).bind(account).execute(&pool).await.is_err());
        sqlx::query("INSERT INTO invitations (id,community_id,created_by_account_id,kind,token_hash) VALUES ($1,$2,$3,'link',$4)").bind(invitation).bind(community).bind(account).bind(vec![1u8;32]).execute(&pool).await?;
        let insert = "INSERT INTO join_requests (id,community_id,account_id,invitation_id,status) VALUES ($1,$2,$3,$4,'pending')";
        sqlx::query(insert)
            .bind(Uuid::now_v7())
            .bind(community)
            .bind(account)
            .bind(invitation)
            .execute(&pool)
            .await?;
        assert!(
            sqlx::query(insert)
                .bind(Uuid::now_v7())
                .bind(community)
                .bind(account)
                .bind(invitation)
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query(insert)
                .bind(Uuid::now_v7())
                .bind(other)
                .bind(account)
                .bind(invitation)
                .execute(&pool)
                .await
                .is_err()
        );
        Ok(())
    }
    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn failed_handoff_upgrade_is_atomic(pool: PgPool) -> Result<()> {
        crate::MIGRATOR.run_to(5, &pool).await?;
        let account = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id,display_name) VALUES ($1,'Legacy')")
            .bind(account)
            .execute(&pool)
            .await?;
        sqlx::query(
            "ALTER TABLE communities ADD CONSTRAINT injected_failure CHECK (slug <> 'local')",
        )
        .execute(&pool)
        .await?;
        assert!(migrate(&pool).await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT max(version) FROM _sqlx_migrations")
                .fetch_one(&pool)
                .await?,
            5
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM accounts")
                .fetch_one(&pool)
                .await?,
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM accounts")
                .fetch_one(&pool)
                .await?,
            account
        );
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass('channel_members') IS NOT NULL")
                .fetch_one(&pool)
                .await?
        );
        sqlx::query("ALTER TABLE communities DROP CONSTRAINT injected_failure")
            .execute(&pool)
            .await?;
        migrate(&pool).await?;
        Ok(())
    }
}
