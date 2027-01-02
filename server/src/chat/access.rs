use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, ensure};
use chat_core::v2::ErrorCode;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock, watch};
use uuid::Uuid;

use crate::store;

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ScopeKey {
    Community(Uuid),
    Conversation(Uuid),
    Accounts(Vec<Uuid>),
}

impl From<Uuid> for ScopeKey {
    fn from(id: Uuid) -> Self {
        Self::Community(id)
    }
}

impl From<&ScopeKey> for ScopeKey {
    fn from(scope: &ScopeKey) -> Self {
        scope.clone()
    }
}

#[derive(Default)]
pub(super) struct AccessState {
    pub community_permissions: HashMap<Uuid, crate::rbac::Permissions>,
    pub visible_conversation_ids: HashSet<Uuid>,
    conversation_permissions: HashMap<Uuid, crate::rbac::Permissions>,
    pub peers: HashSet<Uuid>,
    pub epoch: u64,
    initialized: bool,
    generation: u64,
    stale_scope: Option<ScopeKey>,
}

pub(super) struct AccessEntry {
    state: Arc<RwLock<AccessState>>,
    pub changes: watch::Sender<()>,
    writers: Mutex<HashMap<Uuid, watch::Sender<ErrorCode>>>,
}

impl AccessEntry {
    pub async fn read(&self) -> Result<tokio::sync::RwLockReadGuard<'_, AccessState>> {
        let mut changes = self.changes.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state = self.state.read().await;
                if state.stale_scope.is_none() {
                    return Ok(state);
                }
                drop(state);
                changes.changed().await?;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("access refresh timed out"))?
    }

    async fn write(&self) -> Result<OwnedRwLockWriteGuard<AccessState>> {
        let lock = self.state.clone().write_owned();
        tokio::pin!(lock);
        if let Ok(guard) = tokio::time::timeout(Duration::from_secs(3), &mut lock).await {
            return Ok(guard);
        }
        for writer in self.writers.lock().unwrap().values() {
            writer.send_replace(ErrorCode::SlowConsumer);
        }
        Ok(tokio::time::timeout(Duration::from_secs(1), lock).await?)
    }

    pub fn track(self: &Arc<Self>, handle: watch::Sender<ErrorCode>) -> WriterRegistration {
        let id = Uuid::now_v7();
        self.writers.lock().unwrap().insert(id, handle);
        WriterRegistration {
            entry: self.clone(),
            id,
        }
    }

    #[cfg(test)]
    pub async fn force_failed_reconciliation(self: &Arc<Self>, pool: &PgPool, account: Uuid) {
        let mut state = self.write().await.unwrap();
        mark_stale(pool, Uuid::now_v7(), account, self, &mut state);
    }

    fn refresh(&self, state: &mut AccessState, policy: store::PolicyAccess) {
        let mut visible = policy.dm_conversation_ids;
        visible.extend(
            policy
                .channel_permissions
                .iter()
                .filter_map(|(&id, &mask)| (mask & crate::rbac::VIEW_CHANNEL != 0).then_some(id)),
        );
        if state.community_permissions != policy.community_permissions
            || state.conversation_permissions != policy.channel_permissions
            || state.visible_conversation_ids != visible
            || state.peers != policy.peers
        {
            state.community_permissions = policy.community_permissions;
            state.visible_conversation_ids = visible;
            state.conversation_permissions = policy.channel_permissions;
            state.peers = policy.peers;
            state.epoch += 1;
        }
        state.initialized = true;
        state.stale_scope = None;
        self.changes.send_replace(());
    }
}

pub(super) struct WriterRegistration {
    entry: Arc<AccessEntry>,
    id: Uuid,
}

impl Drop for WriterRegistration {
    fn drop(&mut self) {
        self.entry.writers.lock().unwrap().remove(&self.id);
    }
}

#[derive(Clone, Default)]
pub(super) struct AccessRegistry(Arc<Mutex<HashMap<Uuid, Arc<AccessEntry>>>>);

impl AccessRegistry {
    pub fn connected(&self, account: Uuid) -> bool {
        self.0
            .lock()
            .unwrap()
            .get(&account)
            .is_some_and(|entry| !entry.writers.lock().unwrap().is_empty())
    }

    pub fn get_or_create(&self, account: Uuid) -> Arc<AccessEntry> {
        Self::entry(&mut self.0.lock().unwrap(), account)
    }

    fn entry(entries: &mut HashMap<Uuid, Arc<AccessEntry>>, account: Uuid) -> Arc<AccessEntry> {
        entries
            .entry(account)
            .or_insert_with(|| {
                Arc::new(AccessEntry {
                    state: Default::default(),
                    changes: watch::channel(()).0,
                    writers: Default::default(),
                })
            })
            .clone()
    }

    pub async fn initialize(&self, pool: &PgPool, account: Uuid) -> Result<Arc<AccessEntry>> {
        let entry = self.get_or_create(account);
        loop {
            let mut connection = pool.acquire().await?;
            let mut state = entry.write().await?;
            if let Some(scope) = state.stale_scope.clone() {
                let generation = state.generation;
                drop(state);
                drop(connection);
                reconcile(pool, scope, account, &entry, generation).await?;
                continue;
            }
            if !state.initialized {
                let policy = store::policy_access(&mut *connection, account).await?;
                entry.refresh(&mut state, policy);
            }
            return Ok(entry.clone());
        }
    }

    pub async fn lock_affected(&self, mut accounts: Vec<Uuid>) -> Result<AccessBarrier> {
        accounts.sort_unstable();
        accounts.dedup();
        let entries: Vec<_> = {
            let mut registry = self.0.lock().unwrap();
            accounts
                .into_iter()
                .map(|account| (account, Self::entry(&mut registry, account)))
                .collect()
        };
        let mut locked = Vec::with_capacity(entries.len());
        for (account, entry) in entries {
            let state = entry.write().await?;
            if state.stale_scope.is_some() {
                return Ok(AccessBarrier::Stale(entry));
            }
            locked.push((account, entry, state));
        }
        Ok(AccessBarrier::Ready(locked))
    }

    #[cfg(test)]
    pub async fn commit_policy_change(
        &self,
        pool: &PgPool,
        scope: Uuid,
        account: Uuid,
        tx: Transaction<'static, Postgres>,
    ) -> Result<()> {
        let entry = self.get_or_create(account);
        let mut state = entry.write().await?;
        ensure!(state.stale_scope.is_none(), "access already stale");
        mark_stale(pool, scope, account, &entry, &mut state);
        tx.commit().await?;
        drop(state);
        drop(entry.read().await?);
        Ok(())
    }

    // Membership writers are currently only exercised by same-process tests.
    #[cfg(test)]
    pub async fn change_membership(
        &self,
        pool: &PgPool,
        scope: Uuid,
        channel: Uuid,
        mut accounts: Vec<Uuid>,
        gain: bool,
    ) -> Result<()> {
        accounts.sort_unstable();
        accounts.dedup();
        for _ in 0..3 {
            let mut tx = scope_transaction(pool, scope).await?;
            for account in &accounts {
                if gain {
                    sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM conversations WHERE id = $1),$2) ON CONFLICT (community_id, account_id) DO UPDATE SET deleted_at = NULL")
                        .bind(channel).bind(account).execute(&mut *tx).await?;
                } else {
                    sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
                        .bind(channel).bind(account).execute(&mut *tx).await?;
                }
            }
            let mut affected = accounts.clone();
            affected.extend(members(&mut *tx, Some(channel)).await?);
            affected.sort_unstable();
            affected.dedup();
            let entries: Vec<_> = affected.iter().map(|id| self.get_or_create(*id)).collect();
            let mut guards = Vec::new();
            let mut stale = None;
            for entry in &entries {
                let guard = entry.write().await?;
                if guard.stale_scope.is_some() {
                    stale = Some(entry.clone());
                    break;
                }
                guards.push(guard);
            }
            if let Some(entry) = stale {
                tx.rollback().await?;
                drop(guards);
                drop(entry.read().await?);
                continue;
            }
            // Launch recovery before COMMIT can be cancelled. Its separate
            // transaction waits on the scope row until the outcome is final.
            for ((entry, state), account) in entries.iter().zip(&mut guards).zip(&affected) {
                mark_stale(pool, scope, *account, entry, state);
            }
            tx.commit().await?;
            drop(guards);
            for entry in entries {
                drop(entry.read().await?);
            }
            return Ok(());
        }
        anyhow::bail!("access change retry limit exceeded")
    }
}

type LockedEntry = (Uuid, Arc<AccessEntry>, OwnedRwLockWriteGuard<AccessState>);

pub(super) enum AccessBarrier {
    Stale(Arc<AccessEntry>),
    Ready(Vec<LockedEntry>),
}

pub(super) struct Completion {
    pool: PgPool,
    scope: ScopeKey,
    pending: Vec<(Uuid, Arc<AccessEntry>, u64)>,
    recovery: Option<(
        tokio::sync::broadcast::Sender<super::snapshot::BusEvent>,
        Vec<Uuid>,
        u64,
    )>,
}

impl Completion {
    pub fn mark(
        pool: &PgPool,
        scope: impl Into<ScopeKey>,
        entries: &mut [LockedEntry],
        events: tokio::sync::broadcast::Sender<super::snapshot::BusEvent>,
        audience: Vec<Uuid>,
        xid: u64,
    ) -> Self {
        let scope = scope.into();
        let mut pending = Vec::new();
        for (account, entry, state) in entries {
            state.generation += 1;
            state.stale_scope = Some(scope.clone());
            pending.push((*account, entry.clone(), state.generation));
        }
        Self {
            pool: pool.clone(),
            scope,
            pending,
            recovery: Some((events, audience, xid)),
        }
    }

    pub async fn refresh(
        &mut self,
        connection: &mut sqlx::PgConnection,
        entries: &mut [LockedEntry],
    ) -> Result<()> {
        for (account, entry, state) in entries {
            if state.initialized {
                let policy = store::policy_access(&mut *connection, *account).await?;
                entry.refresh(state, policy);
            } else {
                state.stale_scope = None;
                entry.changes.send_replace(());
            }
            self.pending.retain(|(pending, _, _)| pending != account);
        }
        self.recovery = None;
        Ok(())
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        let Some((events, audience, xid)) = self.recovery.take() else {
            return;
        };
        let scope = self.scope.clone();
        let pool = self.pool.clone();
        let pending = std::mem::take(&mut self.pending);
        tokio::spawn(async move {
            // Scope acquisition confirms the original outcome before a
            // fresh statement can safely reconcile the entries.
            let recover = async {
                loop {
                    if let Ok(tx) = scope_transaction(&pool, scope.clone()).await
                        && tx.commit().await.is_ok()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                for (account, entry, generation) in &pending {
                    reconcile(&pool, scope.clone(), *account, entry, *generation).await?;
                }
                Ok::<(), anyhow::Error>(())
            };
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), recover).await,
                Ok(Ok(()))
            ) {
                for (_, entry, _) in &pending {
                    for writer in entry.writers.lock().unwrap().values() {
                        writer.send_replace(ErrorCode::Internal);
                    }
                }
                // Never clear stale on timeout. Continue recovery even if all
                // the original connections have gone away.
                loop {
                    let mut recovered = true;
                    for (account, entry, generation) in &pending {
                        recovered &= reconcile(&pool, scope.clone(), *account, entry, *generation)
                            .await
                            .is_ok();
                    }
                    if recovered
                        && let Ok(tx) = scope_transaction(&pool, scope.clone()).await
                        && tx.commit().await.is_ok()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            for account in audience {
                let _ = events.send(super::snapshot::BusEvent {
                    xid,
                    routing: super::snapshot::Audience::Account(account),
                    audience: vec![account],
                    message: serde_json::json!({"type":"event","kind":"resync_required"}),
                });
            }
        });
    }
}

#[cfg(test)]
fn mark_stale(
    pool: &PgPool,
    scope: impl Into<ScopeKey>,
    account: Uuid,
    entry: &Arc<AccessEntry>,
    state: &mut AccessState,
) {
    let scope = scope.into();
    state.generation += 1;
    state.stale_scope = Some(scope.clone());
    entry.changes.send_replace(());
    let (pool, entry, generation) = (pool.clone(), entry.clone(), state.generation);
    tokio::spawn(async move {
        if let Err(error) = reconcile(&pool, scope.clone(), account, &entry, generation).await {
            tracing::warn!(%error, "access reconciliation failed");
        }
    });
}

#[cfg(test)]
async fn members<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    channel: Option<Uuid>,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT m.account_id FROM community_members m JOIN conversations c ON c.community_id = m.community_id JOIN accounts a ON a.id = m.account_id WHERE c.id = $1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL ORDER BY m.account_id")
        .bind(channel).fetch_all(executor).await
}

pub(super) async fn scope_transaction(
    pool: &PgPool,
    scope: impl Into<ScopeKey>,
) -> Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = '10s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL lock_timeout = '4s'")
        .execute(&mut *tx)
        .await?;
    lock_scope(&mut tx, scope.into()).await?;
    Ok(tx)
}

pub(super) async fn lock_scope(tx: &mut Transaction<'_, Postgres>, scope: ScopeKey) -> Result<()> {
    let (query, ids) = match scope {
        ScopeKey::Community(id) => (
            "SELECT id FROM communities WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
            vec![id],
        ),
        ScopeKey::Conversation(id) => (
            "SELECT id FROM conversations WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
            vec![id],
        ),
        ScopeKey::Accounts(mut ids) => {
            ids.sort_unstable();
            ids.dedup();
            (
                "SELECT id FROM accounts WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
                ids,
            )
        }
    };
    let found: Vec<Uuid> = sqlx::query_scalar(query)
        .bind(&ids)
        .fetch_all(&mut **tx)
        .await?;
    ensure!(found.len() == ids.len(), "access scope missing");
    Ok(())
}

async fn reconcile(
    pool: &PgPool,
    scope: impl Into<ScopeKey>,
    account: Uuid,
    entry: &AccessEntry,
    generation: u64,
) -> Result<()> {
    let scope = scope.into();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result: Result<()> = async {
                let mut tx = scope_transaction(pool, scope.clone()).await?;
                let mut state = entry.write().await?;
                if state.generation == generation && state.stale_scope == Some(scope.clone()) {
                    if state.initialized {
                        let policy = store::policy_access(&mut *tx, account).await?;
                        tx.commit().await?;
                        entry.refresh(&mut state, policy);
                    } else {
                        tx.commit().await?;
                        state.stale_scope = None;
                        entry.changes.send_replace(());
                    }
                }
                Ok(())
            }
            .await;
            if result.is_ok() {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("access reconciliation timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn account_and_conversation_scopes_reconcile_dm_access(pool: PgPool) -> Result<()> {
        let (_, _, accounts) = fixture(&pool).await;
        let actor = accounts[0];
        let peer = accounts[1];
        let registry = AccessRegistry::default();
        let entry = registry.initialize(&pool, actor).await?;
        let scope = ScopeKey::Accounts(vec![peer, actor]);
        let mut tx = scope_transaction(&pool, &scope).await?;
        let dm = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind) VALUES ($1,'group_dm')")
            .bind(dm)
            .execute(&mut *tx)
            .await?;
        for account in &accounts {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES ($1,$2)",
            )
            .bind(dm)
            .bind(account)
            .execute(&mut *tx)
            .await?;
        }
        let mut state = entry.write().await?;
        mark_stale(&pool, &scope, actor, &entry, &mut state);
        tx.commit().await?;
        drop(state);
        assert!(entry.read().await?.visible_conversation_ids.contains(&dm));
        assert!(entry.read().await?.peers.contains(&peer));
        let scope = ScopeKey::Conversation(dm);
        let mut tx = scope_transaction(&pool, &scope).await?;
        sqlx::query("UPDATE conversation_participants SET deleted_at=now() WHERE conversation_id=$1 AND account_id=$2").bind(dm).bind(actor).execute(&mut *tx).await?;
        let mut state = entry.write().await?;
        mark_stale(&pool, &scope, actor, &entry, &mut state);
        tx.commit().await?;
        drop(state);
        assert!(!entry.read().await?.visible_conversation_ids.contains(&dm));
        assert!(!entry.read().await?.peers.contains(&peer));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn stable_entry_and_stale_read_fail_closed() {
        let registry = AccessRegistry::default();
        let account = Uuid::now_v7();
        let entry = registry.get_or_create(account);
        assert!(Arc::ptr_eq(&entry, &registry.get_or_create(account)));
        let mut state = entry.write().await.unwrap();
        entry.refresh(&mut state, store::PolicyAccess::default());
        state.stale_scope = Some(ScopeKey::Community(Uuid::now_v7()));
        state.generation += 1;
        drop(state);
        assert!(entry.read().await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_writer_is_cancelled_before_permission_lock() {
        let entry = AccessRegistry::default().get_or_create(Uuid::now_v7());
        let (abort, mut cancelled) = watch::channel(ErrorCode::SlowConsumer);
        let _registration = entry.track(abort);
        let reader = entry.clone();
        let (ready, started) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _guard = reader.read().await.unwrap();
            ready.send(()).unwrap();
            cancelled.changed().await.unwrap();
        });
        started.await.unwrap();
        let start = tokio::time::Instant::now();
        let _guard = entry.write().await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(3));
        task.await.unwrap();
    }

    async fn fixture(pool: &PgPool) -> (Uuid, Uuid, Vec<Uuid>) {
        let scope = Uuid::now_v7();
        let channel = Uuid::now_v7();
        crate::store::fixture_community(pool, scope, "local")
            .await
            .unwrap();
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1,$2,'general')")
            .bind(channel)
            .bind(scope)
            .execute(pool)
            .await
            .unwrap();
        let accounts = vec![Uuid::now_v7(), Uuid::now_v7()];
        for account in &accounts {
            sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1,'Test')")
                .bind(account)
                .execute(pool)
                .await
                .unwrap();
        }
        (scope, channel, accounts)
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn first_connect_and_reconnect_wait_for_permission_outcome(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let account = accounts[0];
        let registry = AccessRegistry::default();
        registry
            .change_membership(&pool, scope, channel, vec![account], true)
            .await
            .unwrap();
        let entry = registry.get_or_create(account);
        assert!(!entry.state.read().await.initialized);
        for gain in [false, true] {
            let mut tx = scope_transaction(&pool, scope).await.unwrap();
            sqlx::query("UPDATE community_members SET deleted_at = CASE WHEN $3 THEN NULL ELSE now() END WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
                .bind(channel).bind(account).bind(gain).execute(&mut *tx).await.unwrap();
            let mut state = entry.write().await.unwrap();
            mark_stale(&pool, scope, account, &entry, &mut state);
            drop(state);
            let mut connecting = tokio::spawn({
                let registry = registry.clone();
                let pool = pool.clone();
                async move { registry.initialize(&pool, account).await.unwrap() }
            });
            assert!(
                tokio::time::timeout(Duration::from_millis(100), &mut connecting)
                    .await
                    .is_err()
            );
            tx.commit().await.unwrap();
            let connected = tokio::time::timeout(Duration::from_secs(5), connecting)
                .await
                .unwrap()
                .unwrap();
            assert!(Arc::ptr_eq(&entry, &connected));
            assert_eq!(
                connected
                    .read()
                    .await
                    .unwrap()
                    .visible_conversation_ids
                    .contains(&channel),
                gain
            );
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_cancellation_mid_commit(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let account = accounts[0];
        let registry = AccessRegistry::default();
        registry
            .change_membership(&pool, scope, channel, vec![account], true)
            .await
            .unwrap();
        let entry = registry.initialize(&pool, account).await.unwrap();
        sqlx::query("CREATE FUNCTION delay_membership_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(8675309); RETURN NEW; END $$")
            .execute(&pool).await.unwrap();
        sqlx::query("CREATE CONSTRAINT TRIGGER delay_membership_commit AFTER UPDATE ON community_members DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION delay_membership_commit()")
            .execute(&pool).await.unwrap();
        let mut blocker = pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock(8675309)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let mut tx = scope_transaction(&pool, scope).await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&mut *tx).await.unwrap();
        let mut guard = entry.write().await.unwrap();
        mark_stale(&pool, scope, account, &entry, &mut guard);
        let commit = tokio::spawn(async move {
            tx.commit().await.unwrap();
            drop(guard);
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1 AND locktype = 'advisory' AND NOT granted)")
                    .bind(pid).fetch_one(&pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        commit.abort();
        assert!(commit.await.unwrap_err().is_cancelled());
        assert!(entry.state.read().await.stale_scope.is_some());
        sqlx::query("SELECT pg_advisory_unlock(8675309)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        drop(blocker);
        let state = entry.read().await.unwrap();
        let actual = store::policy_access(&pool, account).await.unwrap();
        assert_eq!(
            state.visible_conversation_ids.contains(&channel),
            actual.visible(channel)
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_cancellation_after_marking_stale(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let account = accounts[0];
        let registry = AccessRegistry::default();
        registry
            .change_membership(&pool, scope, channel, vec![account], true)
            .await
            .unwrap();
        let entry = registry.initialize(&pool, account).await.unwrap();
        let mut tx = scope_transaction(&pool, scope).await.unwrap();
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&mut *tx).await.unwrap();
        let mut guard = entry.write().await.unwrap();
        mark_stale(&pool, scope, account, &entry, &mut guard);
        drop(guard);
        // The original transaction remains unresolved, so recovery must wait.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), entry.read())
                .await
                .is_err()
        );
        drop(tx);
        assert!(
            entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_cancellation_before_step4(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let registry = AccessRegistry::default();
        let account = accounts[0];
        registry
            .change_membership(&pool, scope, channel, vec![account], true)
            .await
            .unwrap();
        let entry = registry.initialize(&pool, account).await.unwrap();
        let reader = entry.read().await.unwrap();
        {
            let change = registry.change_membership(&pool, scope, channel, vec![account], false);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), change)
                    .await
                    .is_err()
            );
        }
        drop(reader);
        assert!(
            entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        assert!(entry.state.read().await.stale_scope.is_none());
        assert!(
            store::access_for_account(&pool, account)
                .await
                .unwrap()
                .is_some()
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_recompute_delayed_fail_closed(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let account = accounts[0];
        let registry = AccessRegistry::default();
        registry
            .change_membership(&pool, scope, channel, vec![account], true)
            .await
            .unwrap();
        let entry = registry.initialize(&pool, account).await.unwrap();
        let mut tx = scope_transaction(&pool, scope).await.unwrap();
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&mut *tx).await.unwrap();
        let mut state = entry.write().await.unwrap();
        mark_stale(&pool, scope, account, &entry, &mut state);
        // Keep the entry locked past commit to hold reconciliation back.
        tx.commit().await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), entry.read())
                .await
                .is_err()
        );
        drop(state);
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_no_deadlock_opposite_orders(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let other_scope = Uuid::now_v7();
        let other_channel = Uuid::now_v7();
        crate::store::fixture_community(&pool, other_scope, "other")
            .await
            .unwrap();
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1,$2,'general')")
            .bind(other_channel)
            .bind(other_scope)
            .execute(&pool)
            .await
            .unwrap();
        let registry = AccessRegistry::default();
        let mut reverse = accounts.clone();
        reverse.reverse();
        let (a, b) = tokio::join!(
            registry.change_membership(&pool, scope, channel, accounts, true),
            registry.change_membership(&pool, other_scope, other_channel, reverse, true)
        );
        a.unwrap();
        b.unwrap();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_older_reconciliation_clears_newer(pool: PgPool) {
        let (scope, channel, accounts) = fixture(&pool).await;
        let account = accounts[0];
        let other_scope = Uuid::now_v7();
        let other_channel = Uuid::now_v7();
        crate::store::fixture_community(&pool, other_scope, "other")
            .await
            .unwrap();
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1,$2,'general')")
            .bind(other_channel)
            .bind(other_scope)
            .execute(&pool)
            .await
            .unwrap();
        let registry = AccessRegistry::default();
        registry
            .change_membership(&pool, scope, channel, vec![account], true)
            .await
            .unwrap();
        let entry = registry.initialize(&pool, account).await.unwrap();
        let mut tx = scope_transaction(&pool, scope).await.unwrap();
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&mut *tx).await.unwrap();
        let mut state = entry.write().await.unwrap();
        mark_stale(&pool, scope, account, &entry, &mut state);
        let older = state.generation;
        drop(state);
        let other_registry = registry.clone();
        let other_pool = pool.clone();
        let change = tokio::spawn(async move {
            other_registry
                .change_membership(&other_pool, other_scope, other_channel, vec![account], true)
                .await
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), entry.read())
                .await
                .is_err()
        );
        assert!(!change.is_finished());
        tx.commit().await.unwrap();
        change.await.unwrap().unwrap();
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        let mut state = entry.write().await.unwrap();
        state.generation += 1;
        state.stale_scope = Some(ScopeKey::Community(other_scope));
        let newer = state.generation;
        drop(state);
        reconcile(&pool, scope, account, &entry, older)
            .await
            .unwrap();
        let state = entry.state.read().await;
        assert_eq!(state.generation, newer);
        assert_eq!(state.stale_scope, Some(ScopeKey::Community(other_scope)));
    }
}
