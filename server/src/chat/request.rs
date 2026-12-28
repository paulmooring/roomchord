use super::{history_cache::HistoryCache, snapshot::BusEvent};
use crate::{messages, store};
use anyhow::Result;
use chat_core::v2::{RequestStatus, ServerMessage, StatusResult};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::{future::Future, pin::Pin};
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct RequestLayer {
    pool: PgPool,
    events: broadcast::Sender<BusEvent>,
    cache: HistoryCache,
    #[cfg(test)]
    after_commit: Option<std::sync::Arc<tokio::sync::Semaphore>>,
}

#[derive(Debug)]
pub(super) enum RequestOutcome {
    Inserted { request_id: Uuid, response: Value },
    Duplicate { request_id: Uuid, response: Value },
    Conflict { request_id: Uuid },
    Forbidden,
}

type AppendOperation = for<'a> fn(
    &'a mut Transaction<'_, Postgres>,
    &'a store::Access,
    &'a str,
) -> Pin<
    Box<dyn Future<Output = sqlx::Result<chat_core::v2::Message>> + Send + 'a>,
>;

impl RequestLayer {
    pub fn new(pool: PgPool, events: broadcast::Sender<BusEvent>, cache: HistoryCache) -> Self {
        Self {
            pool,
            events,
            cache,
            #[cfg(test)]
            after_commit: None,
        }
    }

    pub async fn send_message(
        &self,
        account: Uuid,
        request_id: Uuid,
        target: Uuid,
        body: String,
    ) -> Result<RequestOutcome> {
        self.submit(
            account,
            request_id,
            "send_message",
            target,
            body,
            |tx, access, body| Box::pin(messages::append_v2(tx, access, body)),
        )
        .await
    }

    async fn submit(
        &self,
        account: Uuid,
        request_id: Uuid,
        message_type: &'static str,
        target: Uuid,
        body: String,
        op: AppendOperation,
    ) -> Result<RequestOutcome> {
        let layer = self.clone();
        // Dropping the connection's future must not cancel commit or publication.
        tokio::spawn(async move {
            layer
                .execute(account, request_id, message_type, target, body, op)
                .await
        })
        .await?
    }

    async fn execute(
        &self,
        account: Uuid,
        request_id: Uuid,
        message_type: &str,
        target: Uuid,
        body: String,
        op: AppendOperation,
    ) -> Result<RequestOutcome> {
        #[derive(Serialize)]
        struct Payload<'a> {
            #[serde(rename = "type")]
            message_type: &'a str,
            conversation_id: Uuid,
            body: &'a str,
        }
        let hash = Sha256::digest(serde_json::to_vec(&Payload {
            message_type,
            conversation_id: target,
            body: &body,
        })?);
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SET LOCAL statement_timeout = '30s'")
            .execute(&mut *tx)
            .await?;
        let version: String = sqlx::query_scalar("SHOW server_version_num")
            .fetch_one(&mut *tx)
            .await?;
        if version.parse::<u32>()? >= 170000 {
            sqlx::query("SET LOCAL transaction_timeout = '30s'")
                .execute(&mut *tx)
                .await?;
        }
        // Serialize with membership changes using their community scope lock.
        let scope: Option<Uuid> = sqlx::query_scalar(
            "SELECT g.id FROM communities g JOIN channels c ON c.community_id = g.id WHERE c.id = $1 FOR NO KEY UPDATE OF g",
        ).bind(target).fetch_optional(&mut *tx).await?;
        let Some(scope) = scope else {
            return Ok(RequestOutcome::Forbidden);
        };
        let inserted = sqlx::query(
            "INSERT INTO request_dedup (account_id, request_id, payload_hash, response)
             VALUES ($1, $2, $3, 'null') ON CONFLICT DO NOTHING",
        )
        .bind(account)
        .bind(request_id)
        .bind(hash.as_slice())
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if !inserted {
            let (stored_hash, response): (Vec<u8>, Value) = sqlx::query_as(
                "SELECT payload_hash, response FROM request_dedup WHERE account_id = $1 AND request_id = $2 FOR UPDATE",
            ).bind(account).bind(request_id).fetch_one(&mut *tx).await?;
            let result = if stored_hash != hash.as_slice() {
                RequestOutcome::Conflict { request_id }
            } else if serde_json::from_value::<Uuid>(response["conversation_id"].clone()).ok()
                == Some(target)
                && store::policy_access(&mut *tx, account)
                    .await?
                    .visible(target)
            {
                RequestOutcome::Duplicate {
                    request_id,
                    response: response["response"].clone(),
                }
            } else {
                RequestOutcome::Forbidden
            };
            tx.rollback().await?;
            return Ok(result);
        }
        let policy = store::policy_access(&mut *tx, account).await?;
        if !policy
            .channel_permissions
            .get(&target)
            .copied()
            .is_some_and(crate::rbac::can_send)
        {
            tx.rollback().await?;
            return Ok(RequestOutcome::Forbidden);
        }
        let author = sqlx::query_scalar(
            "SELECT display_name FROM accounts WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(account)
        .fetch_one(&mut *tx)
        .await?;
        let access = store::Access {
            account_id: account,
            channel_id: target,
            author,
        };
        let message = op(&mut tx, &access, &body).await?;
        let response = serde_json::to_value(ServerMessage::Ack {
            request_id,
            message_id: message.message_id,
            seq: message.seq,
        })?;
        // Keep routing metadata alongside the original wire response.
        let stored = json!({"conversation_id": target, "response": response});
        sqlx::query(
            "UPDATE request_dedup SET response = $3 WHERE account_id = $1 AND request_id = $2",
        )
        .bind(account)
        .bind(request_id)
        .bind(stored)
        .execute(&mut *tx)
        .await?;
        let audience = store::audience(&mut tx, target).await?;
        let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *tx)
            .await?;
        let xid = xid.parse()?;
        let event = json!({"type":"event","kind":"message_created","entity":{"type":"conversation","key":target},"data":message});
        if let Err(error) = tx.commit().await {
            self.recover_unknown(scope, target, xid, audience).await;
            return Err(error.into());
        }
        #[cfg(test)]
        if let Some(gate) = &self.after_commit {
            let _permit = gate.acquire().await?;
        }
        if self.cache.is_cached(target) {
            self.cache.insert_messages(target, vec![message]);
        } else {
            self.cache.update_last_seq(target, message.seq);
        }
        let _ = self.events.send(BusEvent {
            xid,
            routing: super::snapshot::Audience::Conversation(target),
            audience,
            message: event,
        });
        Ok(RequestOutcome::Inserted {
            request_id,
            response,
        })
    }

    async fn recover_unknown(&self, scope: Uuid, target: Uuid, xid: u64, audience: Vec<Uuid>) {
        // The original transaction holds the scope lock through its final
        // outcome. Do not publish recovery until a new transaction can
        // acquire that lock, even when the original COMMIT reply was lost.
        loop {
            match sqlx::query("SELECT id FROM communities WHERE id = $1 FOR NO KEY UPDATE")
                .bind(scope)
                .execute(&self.pool)
                .await
            {
                Ok(_) => break,
                Err(error) => {
                    tracing::warn!(%error, "waiting for uncertain commit");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
        self.cache.clear(target);
        let _ = self.events.send(BusEvent {
            xid,
            routing: super::snapshot::Audience::Conversation(target),
            audience,
            message: json!({"type":"event","kind":"resync_required"}),
        });
    }

    #[cfg(test)]
    pub async fn status(&self, account: Uuid, ids: &[Uuid]) -> Result<Vec<StatusResult>> {
        Ok(self
            .status_with_targets(account, ids)
            .await?
            .into_iter()
            .map(|(result, _)| result)
            .collect())
    }

    pub async fn status_with_targets(
        &self,
        account: Uuid,
        ids: &[Uuid],
    ) -> Result<Vec<(StatusResult, Option<Uuid>)>> {
        let rows: Vec<(Uuid, Value)> = sqlx::query_as(
            "SELECT request_id, response FROM request_dedup WHERE account_id = $1 AND request_id = ANY($2)",
        ).bind(account).bind(ids).fetch_all(&self.pool).await?;
        let access = store::policy_access(&self.pool, account).await?;
        let mut results = Vec::with_capacity(ids.len());
        for &request_id in ids {
            let (status, response, target) = match rows.iter().find(|(id, _)| *id == request_id) {
                None => (RequestStatus::NotFound, None, None),
                Some((_, stored)) => {
                    let target =
                        serde_json::from_value::<Uuid>(stored["conversation_id"].clone()).ok();
                    if target.is_some_and(|target| access.visible(target)) {
                        (
                            RequestStatus::Completed,
                            Some(Box::new(serde_json::from_value(
                                stored["response"].clone(),
                            )?)),
                            target,
                        )
                    } else {
                        (RequestStatus::Forbidden, None, target)
                    }
                }
            };
            results.push((
                StatusResult {
                    request_id,
                    status,
                    response,
                },
                target,
            ));
        }
        Ok(results)
    }
}

pub(crate) async fn purge(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM request_dedup WHERE created_at < now() - interval '24 hours'")
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MIGRATOR;

    async fn member(pool: &PgPool, channel: Uuid) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Ada')")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM channels WHERE id = $1), $2)")
            .bind(channel)
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn setup(pool: PgPool) -> (RequestLayer, Uuid, Uuid) {
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        crate::store::fixture_community(&pool, community, "local")
            .await
            .unwrap();
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await
            .unwrap();
        let account = member(&pool, channel).await;
        (
            RequestLayer::new(pool, broadcast::channel(16).0, HistoryCache::new()),
            account,
            channel,
        )
    }

    async fn send(layer: &RequestLayer, account: Uuid, channel: Uuid, id: Uuid) -> RequestOutcome {
        layer
            .send_message(account, id, channel, "hello".into())
            .await
            .unwrap()
    }

    async fn count(layer: &RequestLayer) -> (i64, i64) {
        let messages = sqlx::query_scalar("SELECT count(*) FROM messages")
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let dedup = sqlx::query_scalar("SELECT count(*) FROM request_dedup")
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        (messages, dedup)
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn connection_cancelled_after_commit_still_publishes(pool: PgPool) {
        let (mut layer, account, channel) = setup(pool).await;
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        layer.after_commit = Some(gate.clone());
        let id = Uuid::now_v7();
        let mut bus = layer.events.subscribe();
        let caller = tokio::spawn({
            let layer = layer.clone();
            async move { send(&layer, account, channel, id).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if matches!(
                    layer.status(account, &[id]).await.unwrap()[0].status,
                    RequestStatus::Completed
                ) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        gate.add_permits(1);
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.message["kind"], "message_created");
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Duplicate { .. }
        ));
        assert_eq!(count(&layer).await, (1, 1));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn cancelled_commit_recovery_waits_for_actual_outcome(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM channels WHERE id = $1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        // A deferred trigger holds COMMIT inside PostgreSQL until released.
        sqlx::query("CREATE FUNCTION delay_append_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(8675310); RETURN NEW; END $$")
            .execute(&layer.pool).await.unwrap();
        sqlx::query("CREATE CONSTRAINT TRIGGER delay_append_commit AFTER INSERT ON messages DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION delay_append_commit()")
            .execute(&layer.pool).await.unwrap();
        let mut blocker = layer.pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock(8675310)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let mut tx = layer.pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM communities WHERE id = $1 FOR NO KEY UPDATE")
            .bind(scope)
            .execute(&mut *tx)
            .await
            .unwrap();
        let access = store::access_for_account(&mut *tx, account)
            .await
            .unwrap()
            .unwrap();
        messages::append_v2(&mut tx, &access, "uncertain")
            .await
            .unwrap();
        let (pid, xid): (i32, String) =
            sqlx::query_as("SELECT pg_backend_pid(), pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let commit = tokio::spawn(tx.commit());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1 AND locktype = 'advisory' AND NOT granted)")
                    .bind(pid).fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        commit.abort();
        assert!(commit.await.unwrap_err().is_cancelled());
        let mut bus = layer.events.subscribe();
        let recovery = tokio::spawn({
            let layer = layer.clone();
            let xid = xid.parse().unwrap();
            async move {
                layer
                    .recover_unknown(scope, channel, xid, vec![account])
                    .await
            }
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), bus.recv())
                .await
                .is_err()
        );
        sqlx::query("SELECT pg_advisory_unlock(8675310)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.message["kind"], "resync_required");
        recovery.await.unwrap();
        let status: String = sqlx::query_scalar("SELECT pg_xact_status($1::text::xid8)")
            .bind(xid)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let history = messages::history_v2(&layer.pool, channel, None, Some(0), 100)
            .await
            .unwrap();
        assert!(matches!(status.as_str(), "committed" | "aborted"));
        assert_eq!(history.len(), usize::from(status == "committed"));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn mutation_waits_for_permission_change(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let mut tx = layer.pool.begin().await.unwrap();
        sqlx::query("SELECT g.id FROM communities g JOIN channels c ON c.community_id = g.id WHERE c.id = $1 FOR NO KEY UPDATE OF g")
            .bind(channel).execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM channels WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&mut *tx).await.unwrap();
        let worker = tokio::spawn({
            let layer = layer.clone();
            async move { send(&layer, account, channel, Uuid::now_v7()).await }
        });
        // Wait until the send is blocked on the permission transaction.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE 'SELECT g.id FROM communities%')")
                    .fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(worker.await.unwrap(), RequestOutcome::Forbidden));
        assert_eq!(count(&layer).await, (0, 0));
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_dedup_identical_replay_returns_original(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let mut bus = layer.events.subscribe();
        let id = Uuid::now_v7();
        let RequestOutcome::Inserted { response, .. } = send(&layer, account, channel, id).await
        else {
            panic!()
        };
        let RequestOutcome::Duplicate {
            response: replay, ..
        } = send(&layer, account, channel, id).await
        else {
            panic!()
        };
        assert_eq!(response, replay);
        assert_eq!(count(&layer).await, (1, 1));
        let event = bus.try_recv().unwrap();
        assert_eq!(event.message["data"]["message_id"], response["message_id"]);
        assert_eq!(event.message["data"]["seq"], response["seq"]);
        assert!(bus.try_recv().is_err());
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_dedup_concurrent_retries_commit_one(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let mut bus = layer.events.subscribe();
        let id = Uuid::now_v7();
        let (a, b) = tokio::join!(
            send(&layer, account, channel, id),
            send(&layer, account, channel, id)
        );
        assert!(matches!(
            (a, b),
            (
                RequestOutcome::Inserted { .. },
                RequestOutcome::Duplicate { .. }
            ) | (
                RequestOutcome::Duplicate { .. },
                RequestOutcome::Inserted { .. }
            )
        ));
        assert_eq!(count(&layer).await, (1, 1));
        assert!(bus.try_recv().is_ok());
        assert!(bus.try_recv().is_err());
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_dedup_same_id_diff_body_conflicts(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let id = Uuid::now_v7();
        send(&layer, account, channel, id).await;
        assert!(matches!(
            layer
                .send_message(account, id, channel, "other".into())
                .await
                .unwrap(),
            RequestOutcome::Conflict { .. }
        ));
        let other = Uuid::now_v7();
        sqlx::query("INSERT INTO channels (id, community_id, name, access_mode) SELECT $1, community_id, 'other', 'scoped' FROM channels WHERE id = $2")
            .bind(other).bind(channel).execute(&layer.pool).await.unwrap();
        assert!(matches!(
            send(&layer, account, other, id).await,
            RequestOutcome::Conflict { .. }
        ));
        assert!(matches!(
            layer
                .submit(
                    account,
                    id,
                    "different_type",
                    channel,
                    "hello".into(),
                    |tx, access, body| Box::pin(messages::append_v2(tx, access, body))
                )
                .await
                .unwrap(),
            RequestOutcome::Conflict { .. }
        ));
        assert_eq!(count(&layer).await, (1, 1));
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_dedup_cross_account_no_alias(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let other = member(&layer.pool, channel).await;
        let id = Uuid::now_v7();
        send(&layer, account, channel, id).await;
        assert!(matches!(
            layer.status(other, &[id]).await.unwrap()[0].status,
            RequestStatus::NotFound
        ));
        assert!(matches!(
            send(&layer, other, channel, id).await,
            RequestOutcome::Inserted { .. }
        ));
        assert_eq!(count(&layer).await, (2, 2));
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_status_completed(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let id = Uuid::now_v7();
        let RequestOutcome::Inserted { response, .. } = send(&layer, account, channel, id).await
        else {
            panic!()
        };
        let results = layer.status(account, &[id]).await.unwrap();
        assert!(matches!(results[0].status, RequestStatus::Completed));
        assert_eq!(
            serde_json::to_value(&results[0].response).unwrap(),
            response
        );
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_status_not_found(pool: PgPool) {
        let (layer, account, _) = setup(pool).await;
        let results = layer.status(account, &[Uuid::now_v7()]).await.unwrap();
        assert!(matches!(results[0].status, RequestStatus::NotFound));
        assert!(results[0].response.is_none());
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_status_forbidden(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let id = Uuid::now_v7();
        send(&layer, account, channel, id).await;
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE account_id = $1")
            .bind(account)
            .execute(&layer.pool)
            .await
            .unwrap();
        let results = layer.status(account, &[id]).await.unwrap();
        assert!(matches!(results[0].status, RequestStatus::Forbidden));
        assert!(results[0].response.is_none());
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Forbidden
        ));
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn request_status_batch_100(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let ids: Vec<_> = (0..100).map(|_| Uuid::now_v7()).collect();
        send(&layer, account, channel, ids[50]).await;
        let results = layer.status(account, &ids).await.unwrap();
        assert_eq!(
            results.iter().map(|r| r.request_id).collect::<Vec<_>>(),
            ids
        );
        assert!(matches!(results[50].status, RequestStatus::Completed));
        assert!(matches!(results[99].status, RequestStatus::NotFound));
    }
}
