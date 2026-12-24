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
            } else if store::access_for_account(&mut *tx, account)
                .await?
                .is_some_and(|a| a.channel_id == target)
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
        let Some(access) = store::access_for_account(&mut *tx, account)
            .await?
            .filter(|a| a.channel_id == target)
        else {
            tx.rollback().await?;
            return Ok(RequestOutcome::Forbidden);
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
            self.cache.clear(target);
            // Slice 5 consumes this recovery signal by rebuilding the snapshot.
            let _ = self.events.send(BusEvent {
                xid,
                audience,
                message: json!({"type":"event","kind":"resync_required"}),
            });
            return Err(error.into());
        }
        if self.cache.is_cached(target) {
            self.cache.insert_messages(target, vec![message]);
        } else {
            self.cache.update_last_seq(target, message.seq);
        }
        let _ = self.events.send(BusEvent {
            xid,
            audience,
            message: event,
        });
        Ok(RequestOutcome::Inserted {
            request_id,
            response,
        })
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
        let access = store::access_for_account(&self.pool, account).await?;
        let mut results = Vec::with_capacity(ids.len());
        for &request_id in ids {
            let (status, response, target) = match rows.iter().find(|(id, _)| *id == request_id) {
                None => (RequestStatus::NotFound, None, None),
                Some((_, stored)) => {
                    let target: Uuid = serde_json::from_value(stored["conversation_id"].clone())?;
                    if access.as_ref().is_some_and(|a| a.channel_id == target) {
                        (
                            RequestStatus::Completed,
                            Some(Box::new(serde_json::from_value(
                                stored["response"].clone(),
                            )?)),
                            Some(target),
                        )
                    } else {
                        (RequestStatus::Forbidden, None, Some(target))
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
        sqlx::query("INSERT INTO channel_members (channel_id, account_id) VALUES ($1, $2)")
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
        sqlx::query("INSERT INTO communities (id, slug) VALUES ($1, 'local')")
            .bind(community)
            .execute(&pool)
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
        assert!(matches!(
            send(&layer, account, Uuid::now_v7(), id).await,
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
        sqlx::query("UPDATE channel_members SET deleted_at = now() WHERE account_id = $1")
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
