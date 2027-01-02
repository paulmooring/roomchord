mod channels;
mod dms;
mod mentions;
mod read_state;
mod threads_messages;
use super::{history_cache::HistoryCache, snapshot::BusEvent};
use crate::{messages, store, throttle::DirectLookupLimiter};
use anyhow::Result;
use chat_core::v2::{ClientMessage, RequestStatus, ServerMessage, StatusResult};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgPool, Postgres, Transaction};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct RequestLayer {
    pool: PgPool,
    events: broadcast::Sender<BusEvent>,
    cache: HistoryCache,
    direct_lookup: Arc<DirectLookupLimiter>,
    pub(super) group_dm_max_participants: usize,
    pub(super) registry: super::access::AccessRegistry,
    #[cfg(test)]
    pub(super) after_commit: Option<std::sync::Arc<tokio::sync::Semaphore>>,
}

#[derive(Debug)]
pub(super) enum RequestOutcome {
    Inserted {
        request_id: Uuid,
        response: Value,
    },
    Duplicate {
        request_id: Uuid,
        response: Value,
    },
    Conflict {
        request_id: Uuid,
    },
    Rejected {
        request_id: Uuid,
        code: chat_core::v2::ErrorCode,
    },
    Forbidden,
    RateLimited {
        request_id: Uuid,
        retry_after_ms: u64,
    },
    NotImplemented {
        request_id: Uuid,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Conversation(Uuid),
    Thread { conversation: Uuid, parent: Uuid },
    Community(Uuid),
}

impl Target {
    pub fn visible(self, access: &store::PolicyAccess) -> bool {
        match self {
            Self::Conversation(id) | Self::Thread { parent: id, .. } => access.visible(id),
            Self::Community(id) => access.community_permissions.contains_key(&id),
        }
    }

    pub fn allowed(self, state: &super::access::AccessState) -> bool {
        match self {
            Self::Conversation(id) | Self::Thread { parent: id, .. } => {
                state.visible_conversation_ids.contains(&id)
            }
            Self::Community(id) => state.community_permissions.contains_key(&id),
        }
    }

    pub async fn resolve(pool: &PgPool, id: Uuid) -> Result<Option<Self>> {
        Ok(store::access_conversation(pool, id)
            .await?
            .map(|parent| Self::conversation(id, parent)))
    }

    fn conversation(id: Uuid, parent: Uuid) -> Self {
        if id == parent {
            Self::Conversation(id)
        } else {
            Self::Thread {
                conversation: id,
                parent,
            }
        }
    }

    fn stored(value: &Value, request_id: Uuid) -> Option<Self> {
        let envelope = value.as_object()?;
        if envelope.contains_key("conversation_id") == envelope.contains_key("community_id") {
            return None;
        }
        let response: ServerMessage = serde_json::from_value(value["response"].clone()).ok()?;
        let conversation = serde_json::from_value::<Uuid>(value["conversation_id"].clone()).ok();
        let community = serde_json::from_value::<Uuid>(value["community_id"].clone()).ok();
        let access_id = if let Some(raw) = envelope.get("access_conversation_id") {
            conversation?;
            Some(serde_json::from_value::<Uuid>(raw.clone()).ok()?)
        } else {
            conversation
        };
        let conversation_target = |id| access_id.map(|parent| Self::conversation(id, parent));
        match (conversation, community, response) {
            (
                Some(id),
                None,
                ServerMessage::Ack {
                    request_id: rid, ..
                },
            ) if rid == request_id => conversation_target(id),
            (
                None,
                Some(id),
                ServerMessage::CommunityUpdated {
                    request_id: rid,
                    community,
                },
            ) if rid == request_id && community.id == id => Some(Self::Community(id)),
            (
                None,
                Some(id),
                ServerMessage::MemberRolesUpdated {
                    request_id: rid,
                    membership,
                },
            ) if rid == request_id && membership.community_id == id => Some(Self::Community(id)),
            (
                None,
                Some(id),
                ServerMessage::MemberRemoved {
                    request_id: rid,
                    community_id,
                    ..
                }
                | ServerMessage::CommunityLeft {
                    request_id: rid,
                    community_id,
                }
                | ServerMessage::OwnershipTransferred {
                    request_id: rid,
                    community_id,
                    ..
                },
            ) if rid == request_id && community_id == id => Some(Self::Community(id)),
            (
                None,
                Some(id),
                ServerMessage::CategoryCreated {
                    request_id: rid,
                    category,
                }
                | ServerMessage::CategoryUpdated {
                    request_id: rid,
                    category,
                },
            ) if rid == request_id && category.community_id == id => Some(Self::Community(id)),
            (
                None,
                Some(id),
                ServerMessage::CategoryDeleted {
                    request_id: rid, ..
                },
            ) if rid == request_id => Some(Self::Community(id)),
            (
                Some(conversation),
                None,
                ServerMessage::ChannelUpdated {
                    request_id: rid,
                    conversation: updated,
                }
                | ServerMessage::ChannelCreated {
                    request_id: rid,
                    conversation: updated,
                },
            ) if rid == request_id
                && updated.id == conversation
                && access_id == Some(conversation) =>
            {
                Some(Self::Conversation(conversation))
            }
            (
                Some(id),
                None,
                ServerMessage::ChannelDeleted {
                    request_id: rid,
                    conversation_id,
                },
            ) if rid == request_id && conversation_id == id && access_id == Some(id) => {
                Some(Self::Conversation(id))
            }
            (
                None,
                Some(id),
                ServerMessage::RoleScopeUpdated {
                    request_id: rid,
                    role_scope,
                },
            ) if rid == request_id && role_scope.community_id == id => Some(Self::Community(id)),
            (
                Some(id),
                None,
                ServerMessage::DmReady {
                    request_id: rid,
                    conversation,
                }
                | ServerMessage::GroupDmCreated {
                    request_id: rid,
                    conversation,
                }
                | ServerMessage::GroupDmUpdated {
                    request_id: rid,
                    conversation,
                }
                | ServerMessage::GroupDmMemberAdded {
                    request_id: rid,
                    conversation,
                }
                | ServerMessage::ThreadCreated {
                    request_id: rid,
                    conversation,
                }
                | ServerMessage::ThreadUpdated {
                    request_id: rid,
                    conversation,
                },
            ) if rid == request_id
                && conversation.id == id
                && conversation.parent_id.unwrap_or(id) == access_id.unwrap_or(id) =>
            {
                conversation_target(id)
            }
            (
                Some(id),
                None,
                ServerMessage::GroupDmLeft {
                    request_id: rid,
                    conversation_id,
                },
            ) if rid == request_id && conversation_id == id && access_id == Some(id) => {
                conversation_target(id)
            }
            (
                Some(id),
                None,
                ServerMessage::MessageRichUpdated {
                    request_id: rid,
                    message,
                },
            ) if rid == request_id && message.conversation_id == id => conversation_target(id),
            (
                Some(id),
                None,
                ServerMessage::MessageUpdated {
                    request_id: rid,
                    conversation_id,
                    ..
                }
                | ServerMessage::MessageDeleted {
                    request_id: rid,
                    conversation_id,
                    ..
                },
            ) if rid == request_id && conversation_id == id => conversation_target(id),
            _ => None,
        }
    }
}

fn mutation_request_id(request: &ClientMessage) -> Result<Uuid> {
    let value = serde_json::to_value(request)?;
    super::v2::request_id(&value).ok_or_else(|| anyhow::anyhow!("mutation request ID missing"))
}

type AppendOperation = for<'a> fn(
    &'a mut Transaction<'_, Postgres>,
    &'a store::Access,
    &'a str,
) -> Pin<
    Box<dyn Future<Output = sqlx::Result<chat_core::v2::Message>> + Send + 'a>,
>;

impl RequestLayer {
    pub fn new(
        pool: PgPool,
        events: broadcast::Sender<BusEvent>,
        cache: HistoryCache,
        direct_lookup: Arc<DirectLookupLimiter>,
    ) -> Self {
        Self {
            pool,
            events,
            cache,
            direct_lookup,
            group_dm_max_participants: 16,
            registry: Default::default(),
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
            |tx, access, body| {
                Box::pin(messages::append_v2(
                    tx,
                    access.channel_id,
                    access.account_id,
                    body,
                ))
            },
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
        configure_transaction(&mut tx).await?;
        let stored = reserve(&mut tx, account, request_id, hash.as_slice()).await?;
        // Reject conflicting reuse of the caller's own request key before
        // resolving the target, so this error reveals no conversation existence.
        if stored
            .as_ref()
            .is_some_and(|(stored_hash, _)| stored_hash != hash.as_slice())
        {
            tx.rollback().await?;
            return Ok(RequestOutcome::Conflict { request_id });
        }
        // Reserve/read the dedup key before the first domain lock.
        let parent = store::access_conversation(&mut *tx, target).await?;
        let Some(parent) = parent else {
            tx.rollback().await?;
            return Ok(RequestOutcome::Forbidden);
        };
        let community: Option<Uuid> =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
                .bind(parent)
                .fetch_one(&mut *tx)
                .await?;
        let scope = community.map_or(
            super::access::ScopeKey::Conversation(parent),
            super::access::ScopeKey::Community,
        );
        super::access::lock_scope(&mut tx, scope.clone()).await?;
        // Lock the parent before a child thread, after the scope lock.
        let parent_active = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM conversations WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(parent)
        .fetch_optional(&mut *tx)
        .await?;
        let target_active = if target == parent {
            parent_active
        } else {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM conversations WHERE id=$1 AND parent_id=$2 AND deleted_at IS NULL FOR SHARE",
            )
            .bind(target)
            .bind(parent)
            .fetch_optional(&mut *tx)
            .await?
        };
        if parent_active.is_none() || target_active.is_none() {
            tx.rollback().await?;
            return Ok(RequestOutcome::Forbidden);
        }
        let policy = store::policy_access(&mut *tx, account).await?;
        if !policy.visible(parent) {
            tx.rollback().await?;
            return Ok(RequestOutcome::Forbidden);
        }
        if let Some((_, response)) = stored {
            let result = if Target::stored(&response, request_id)
                == Some(Target::conversation(target, parent))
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
        let archived: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM conversations WHERE id IN ($1,$2) AND archived_at IS NOT NULL)")
            .bind(target).bind(parent).fetch_one(&mut *tx).await?;
        if archived || !policy.can_send(parent) {
            tx.rollback().await?;
            return Ok(RequestOutcome::Forbidden);
        }
        let access = store::Access {
            account_id: account,
            channel_id: target,
        };
        let message = op(&mut tx, &access, &body).await?;
        let mentions = mentions::resolve(&mut tx, &self.registry, parent, &message).await?;
        let updated = read_state::advance(&mut tx, account, target, message.seq).await?;
        let response = serde_json::to_value(ServerMessage::Ack {
            request_id,
            message_id: message.message_id,
            seq: message.seq,
        })?;
        // Keep routing metadata alongside the original wire response.
        let stored = json!({"conversation_id": target, "access_conversation_id": parent, "response": response});
        sqlx::query(
            "UPDATE request_dedup SET response = $3 WHERE account_id = $1 AND request_id = $2",
        )
        .bind(account)
        .bind(request_id)
        .bind(stored)
        .execute(&mut *tx)
        .await?;
        let audience = store::audience(&mut tx, parent).await?;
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
        let mention_message = (message.message_id, message.seq);
        if self.cache.is_cached(target) {
            self.cache.insert_messages(target, vec![message]);
        } else {
            self.cache.update_last_seq(target, message.seq);
        }
        // Publish the private marker before advancing the watermark on other devices.
        if let Some((read_seq, version)) = updated {
            let _ = self.events.send(read_state::event(
                xid, account, target, parent, read_seq, version,
            ));
        }
        let _ = self.events.send(BusEvent {
            xid,
            routing: super::snapshot::Audience::Conversation {
                entity: target,
                access: parent,
            },
            audience,
            message: event,
        });
        mentions::publish(
            &self.events,
            xid,
            target,
            parent,
            mention_message.0,
            mention_message.1,
            mentions,
        );
        Ok(RequestOutcome::Inserted {
            request_id,
            response,
        })
    }

    pub async fn community(
        &self,
        registry: super::access::AccessRegistry,
        account: Uuid,
        request_id: Uuid,
        scope: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let layer = self.clone();
        tokio::spawn(async move {
            layer
                .execute_community(registry, account, request_id, scope, request)
                .await
        })
        .await?
    }

    async fn execute_community(
        &self,
        registry: super::access::AccessRegistry,
        account: Uuid,
        request_id: Uuid,
        scope: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let mut payload = serde_json::to_value(&request)?;
        payload.as_object_mut().unwrap().remove("request_id");
        let hash = Sha256::digest(serde_json::to_vec(&payload)?);
        for _ in 0..3 {
            // Retain this connection across commit and refresh, so refresh
            // never waits behind another transaction holding pool capacity.
            let mut connection = self.pool.acquire().await?;
            let mut tx = connection.begin().await?;
            configure_transaction(&mut tx).await?;
            if let Some((stored_hash, stored)) =
                reserve(&mut tx, account, request_id, hash.as_slice()).await?
            {
                let outcome = if stored_hash != hash.as_slice() {
                    RequestOutcome::Conflict { request_id }
                } else if Target::stored(&stored, request_id) == Some(Target::Community(scope))
                    && Target::Community(scope)
                        .visible(&store::policy_access(&mut *tx, account).await?)
                {
                    RequestOutcome::Duplicate {
                        request_id,
                        response: stored["response"].clone(),
                    }
                } else {
                    RequestOutcome::Forbidden
                };
                tx.rollback().await?;
                return Ok(outcome);
            }
            sqlx::query("SET LOCAL lock_timeout = '4s'")
                .execute(&mut *tx)
                .await?;
            let Some(mutation) =
                store::mutate_community(&mut tx, account, &request, scope, request_id).await?
            else {
                tx.rollback().await?;
                return Ok(RequestOutcome::Forbidden);
            };
            let response = serde_json::to_value(mutation.response)?;
            sqlx::query(
                "UPDATE request_dedup SET response=$3 WHERE account_id=$1 AND request_id=$2",
            )
            .bind(account)
            .bind(request_id)
            .bind(json!({"community_id":scope,"response":response}))
            .execute(&mut *tx)
            .await?;
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let xid = xid.parse()?;
            let mut entries = match registry.lock_affected(mutation.affected).await? {
                super::access::AccessBarrier::Stale(entry) => {
                    tx.rollback().await?;
                    drop(connection);
                    drop(entry.read().await?);
                    continue;
                }
                super::access::AccessBarrier::Ready(entries) => entries,
            };
            let mut completion = super::access::Completion::mark(
                &self.pool,
                scope,
                &mut entries,
                self.events.clone(),
                mutation.audience.clone(),
                xid,
            );
            tx.commit().await?;
            #[cfg(test)]
            if let Some(gate) = &self.after_commit {
                gate.acquire().await?.forget();
            }
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                completion.refresh(&mut connection, &mut entries),
            )
            .await??;
            drop(entries);
            drop(connection);
            for message in mutation.events {
                let _ = self.events.send(BusEvent {
                    xid,
                    routing: super::snapshot::Audience::Community(scope),
                    audience: mutation.audience.clone(),
                    message,
                });
            }
            return Ok(RequestOutcome::Inserted {
                request_id,
                response,
            });
        }
        anyhow::bail!("access change retry limit exceeded")
    }

    async fn recover_unknown(
        &self,
        scope: impl Into<super::access::ScopeKey>,
        target: Uuid,
        xid: u64,
        audience: Vec<Uuid>,
    ) {
        // The original transaction holds the scope lock through its final
        // outcome. Do not publish recovery until a new transaction can
        // acquire that lock, even when the original COMMIT reply was lost.
        let scope = scope.into();
        loop {
            if let Ok(tx) = super::access::scope_transaction(&self.pool, scope.clone()).await
                && tx.commit().await.is_ok()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let parent = store::access_conversation(&self.pool, target)
            .await
            .ok()
            .flatten()
            .unwrap_or(target);
        self.cache.clear(target);
        let _ = self.events.send(BusEvent {
            xid,
            routing: super::snapshot::Audience::Conversation {
                entity: target,
                access: parent,
            },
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
    ) -> Result<Vec<(StatusResult, Option<Target>)>> {
        let rows: Vec<(Uuid, Value)> = sqlx::query_as(
            "SELECT request_id, response FROM request_dedup WHERE account_id = $1 AND request_id = ANY($2)",
        ).bind(account).bind(ids).fetch_all(&self.pool).await?;
        let access = store::policy_access(&self.pool, account).await?;
        let mut results = Vec::with_capacity(ids.len());
        for &request_id in ids {
            let (status, response, target) = match rows.iter().find(|(id, _)| *id == request_id) {
                None => (RequestStatus::NotFound, None, None),
                Some((_, stored)) => {
                    let target = Target::stored(stored, request_id);
                    let live = match target {
                        Some(Target::Thread {
                            conversation,
                            parent,
                        }) => {
                            store::access_conversation(&self.pool, conversation).await?
                                == Some(parent)
                        }
                        _ => true,
                    };
                    if live
                        && stored["response"]["type"] != "group_dm_left"
                        && target.is_some_and(|target| target.visible(&access))
                    {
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

async fn configure_transaction(tx: &mut Transaction<'_, Postgres>) -> Result<()> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '30s'")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = '30s'")
        .execute(&mut **tx)
        .await?;
    let version: String = sqlx::query_scalar("SHOW server_version_num")
        .fetch_one(&mut **tx)
        .await?;
    if version.parse::<u32>()? >= 170000 {
        sqlx::query("SET LOCAL transaction_timeout = '30s'")
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

// None means the reservation belongs to this transaction. The unique index
// waits for conflicting transactions before returning their completed result.
async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    account: Uuid,
    request_id: Uuid,
    hash: &[u8],
) -> sqlx::Result<Option<(Vec<u8>, Value)>> {
    let inserted = sqlx::query(
        "INSERT INTO request_dedup (account_id, request_id, payload_hash, response)
         VALUES ($1, $2, $3, 'null') ON CONFLICT DO NOTHING",
    )
    .bind(account)
    .bind(request_id)
    .bind(hash)
    .execute(&mut **tx)
    .await?
    .rows_affected()
        == 1;
    if inserted {
        Ok(None)
    } else {
        Ok(Some(sqlx::query_as(
            "SELECT payload_hash, response FROM request_dedup WHERE account_id = $1 AND request_id = $2 FOR UPDATE",
        ).bind(account).bind(request_id).fetch_one(&mut **tx).await?))
    }
}

pub(crate) async fn purge(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM request_dedup WHERE created_at < now() - interval '24 hours'")
        .execute(pool)
        .await?;
    Ok(())
}

impl super::Chat {
    pub(crate) async fn invitation(
        &self,
        scope: Uuid,
        account: Uuid,
        operation: store::InviteOperation,
    ) -> Result<store::InviteMutation, crate::auth::AuthError> {
        let chat = self.clone();
        tokio::spawn(async move { chat.execute_invitation(scope, account, operation).await })
            .await
            .map_err(crate::auth::AuthError::internal)?
    }

    async fn execute_invitation(
        &self,
        scope: Uuid,
        account: Uuid,
        operation: store::InviteOperation,
    ) -> Result<store::InviteMutation, crate::auth::AuthError> {
        use super::{
            access::{AccessBarrier, Completion},
            snapshot::Audience,
        };
        use crate::auth::AuthError;
        for _ in 0..3 {
            let mut connection = self.pool.acquire().await?;
            let mut tx = connection.begin().await?;
            configure_transaction(&mut tx)
                .await
                .map_err(AuthError::internal)?;
            sqlx::query("SET LOCAL lock_timeout = '4s'")
                .execute(&mut *tx)
                .await?;
            let mut mutation = store::mutate_invite(&mut tx, scope, account, &operation).await?;
            if mutation.events.is_empty() {
                tx.commit().await?;
                return Ok(mutation);
            }
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let xid = xid.parse().map_err(AuthError::internal)?;
            let mut entries = match self
                .access
                .lock_affected(std::mem::take(&mut mutation.affected))
                .await
                .map_err(AuthError::internal)?
            {
                AccessBarrier::Stale(entry) => {
                    tx.rollback().await?;
                    drop(connection);
                    drop(entry.read().await.map_err(AuthError::internal)?);
                    continue;
                }
                AccessBarrier::Ready(entries) => entries,
            };
            let mut completion = Completion::mark(
                &self.pool,
                scope,
                &mut entries,
                self.events.clone(),
                mutation.audience.clone(),
                xid,
            );
            tx.commit().await?;
            #[cfg(test)]
            if let Some(gate) = &self.requests.after_commit {
                gate.acquire().await.map_err(AuthError::internal)?.forget();
            }
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                completion.refresh(&mut connection, &mut entries),
            )
            .await
            .map_err(AuthError::internal)?
            .map_err(AuthError::internal)?;
            drop(entries);
            drop(connection);
            for event in std::mem::take(&mut mutation.events) {
                let (routing, message) = match event {
                    store::InviteEvent::Join(row) => (
                        Audience::JoinRequest {
                            community: scope,
                            applicant: row.account_id,
                            entity: row.id,
                        },
                        json!({"type":"event","kind":"join_request_upserted","entity":{"type":"join_request","key":row.id},"version":row.version,"data":row}),
                    ),
                    store::InviteEvent::Membership(row) => (
                        Audience::Community(scope),
                        json!({"type":"event","kind":"membership_upserted","entity":{"type":"membership","key":{"community_id":scope,"account_id":row.account_id}},"version":row.version,"data":row}),
                    ),
                    store::InviteEvent::User(row) => (
                        Audience::User(row.account_id),
                        json!({"type":"event","kind":"user_upserted","entity":{"type":"user","key":row.account_id},"version":row.version,"data":row}),
                    ),
                };
                let _ = self.events.send(BusEvent {
                    xid,
                    routing,
                    audience: mutation.audience.clone(),
                    message,
                });
            }
            return Ok(mutation);
        }
        Err(AuthError::Busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MIGRATOR;
    use crate::chat::Chat;
    use futures_util::{SinkExt, StreamExt};

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn dm_thread_send_and_dedup_use_parent_access(pool: PgPool) -> Result<()> {
        let actor = Uuid::now_v7();
        let peer = Uuid::now_v7();
        for account in [actor, peer] {
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES ($1,'Test')")
                .bind(account)
                .execute(&pool)
                .await?;
        }
        let parent = Uuid::now_v7();
        let thread = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind) VALUES ($1,'group_dm')")
            .bind(parent)
            .execute(&pool)
            .await?;
        for account in [actor, peer] {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES ($1,$2)",
            )
            .bind(parent)
            .bind(account)
            .execute(&pool)
            .await?;
        }
        let (events, mut bus) = broadcast::channel(16);
        let layer = RequestLayer::new(
            pool.clone(),
            events,
            HistoryCache::new(),
            Arc::new(DirectLookupLimiter::new()),
        );
        let parent_result = layer
            .send_message(actor, Uuid::now_v7(), parent, "parent".into())
            .await?;
        let RequestOutcome::Inserted { response, .. } = parent_result else {
            panic!("parent send failed")
        };
        let parent_message: Uuid = serde_json::from_value(response["message_id"].clone())?;
        sqlx::query("INSERT INTO conversations(id,kind,parent_id,parent_message_id,name) VALUES ($1,'thread',$2,$3,'Thread')").bind(thread).bind(parent).bind(parent_message).execute(&pool).await?;
        let id = Uuid::now_v7();
        assert!(matches!(
            layer
                .send_message(actor, id, thread, "reply".into())
                .await?,
            RequestOutcome::Inserted { .. }
        ));
        assert_eq!(bus.recv().await?.message["kind"], "read_state_upserted");
        assert_eq!(bus.recv().await?.message["kind"], "message_created");
        let marker = bus.recv().await?;
        let event = bus.recv().await?;
        assert!(
            matches!(event.routing, super::super::snapshot::Audience::Conversation { entity, access } if entity == thread && access == parent)
        );
        assert_eq!(event.audience.len(), 2);
        assert_eq!(marker.xid, event.xid);
        assert_eq!(marker.audience, vec![actor]);
        assert!(
            matches!(marker.routing, super::super::snapshot::Audience::ReadState { conversation, access, owner } if conversation == thread && access == parent && owner == actor)
        );
        assert_eq!(marker.message["data"]["read_seq"], 1);

        assert!(matches!(
            layer
                .send_message(actor, id, thread, "reply".into())
                .await?,
            RequestOutcome::Duplicate { .. }
        ));
        assert!(matches!(
            layer.status(actor, &[id]).await?[0].status,
            RequestStatus::Completed
        ));
        sqlx::query("UPDATE conversation_participants SET deleted_at=now() WHERE conversation_id=$1 AND account_id=$2").bind(parent).bind(actor).execute(&pool).await?;
        assert!(matches!(
            layer
                .send_message(actor, id, thread, "reply".into())
                .await?,
            RequestOutcome::Forbidden
        ));
        assert!(matches!(
            layer.status(actor, &[id]).await?[0].status,
            RequestStatus::Forbidden
        ));
        Ok(())
    }

    #[test]
    fn conversation_mutation_envelopes_validate_access_metadata() {
        let request_id = Uuid::now_v7();
        let id = Uuid::now_v7();
        let parent = Uuid::now_v7();
        for (kind, response_type) in [
            ("dm", "dm_ready"),
            ("group_dm", "group_dm_created"),
            ("group_dm", "group_dm_updated"),
            ("group_dm", "group_dm_member_added"),
            ("thread", "thread_created"),
            ("thread", "thread_updated"),
        ] {
            let parent_id = (kind == "thread").then_some(parent);
            let response = json!({"type":response_type,"request_id":request_id,"conversation":{
                "id":id,"kind":kind,"name":null,"community_id":null,"parent_id":parent_id,"version":1,"last_seq":0
            }});
            let access = parent_id.unwrap_or(id);
            assert_eq!(
                Target::stored(
                    &json!({"conversation_id":id,"access_conversation_id":access,"response":response}),
                    request_id
                ),
                Some(Target::conversation(id, access))
            );
            assert!(Target::stored(&json!({"conversation_id":id,"access_conversation_id":Uuid::now_v7(),"response":response}),request_id).is_none());
        }
        let response = json!({"type":"group_dm_left","request_id":request_id,"conversation_id":id});
        assert_eq!(
            Target::stored(
                &json!({"conversation_id":id,"access_conversation_id":id,"response":response}),
                request_id
            ),
            Some(Target::Conversation(id))
        );
        assert!(
            Target::stored(
                &json!({"conversation_id":id,"access_conversation_id":parent,"response":response}),
                request_id
            )
            .is_none()
        );
    }

    #[test]
    fn thread_dedup_routes_through_parent() {
        let request_id = Uuid::now_v7();
        let parent = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let response = json!({"type":"message_deleted","request_id":request_id,"conversation_id":thread,"message_id":Uuid::now_v7(),"seq":1,"version":3,"deleted_at":"2026-12-30T00:00:00Z"});
        let target = Target::stored(
            &json!({"conversation_id":thread,"access_conversation_id":parent,"response":response}),
            request_id,
        )
        .unwrap();
        assert_eq!(
            target,
            Target::Thread {
                conversation: thread,
                parent
            }
        );
        let mut state = super::super::access::AccessState::default();
        state.visible_conversation_ids.insert(parent);
        assert!(target.allowed(&state));
        state.visible_conversation_ids.clear();
        assert!(!target.allowed(&state));
    }

    #[test]
    fn routing_envelopes_fail_closed_on_inconsistent_targets() {
        let request_id = Uuid::now_v7();
        let target = Uuid::now_v7();
        let ack = json!({"type":"ack","request_id":request_id,"message_id":Uuid::now_v7(),"seq":1});
        assert_eq!(
            Target::stored(
                &json!({"conversation_id":target,"response":ack}),
                request_id
            ),
            Some(Target::Conversation(target))
        );
        assert_eq!(
            Target::stored(
                &json!({"conversation_id":target,"community_id":null,"response":ack}),
                request_id
            ),
            None
        );
        assert_eq!(Target::stored(&json!({"response":ack}), request_id), None);
        let left = json!({"type":"community_left","request_id":request_id,"community_id":target});
        assert_eq!(
            Target::stored(&json!({"community_id":target,"response":left}), request_id),
            Some(Target::Community(target))
        );
        assert_eq!(
            Target::stored(
                &json!({"community_id":Uuid::now_v7(),"response":left}),
                request_id
            ),
            None
        );
        assert_eq!(
            Target::stored(
                &json!({"community_id":target,"response":left}),
                Uuid::now_v7()
            ),
            None
        );
    }

    async fn member(pool: &PgPool, channel: Uuid) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Ada')")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM conversations WHERE id = $1), $2)")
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
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await
            .unwrap();
        let account = member(&pool, channel).await;
        (
            RequestLayer::new(
                pool,
                broadcast::channel(16).0,
                HistoryCache::new(),
                Arc::new(DirectLookupLimiter::new()),
            ),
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
    async fn mark_read_clamps_and_publishes_only_private_advances(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let peer = member(&layer.pool, channel).await;
        let mut events = layer.events.subscribe();
        let request_id = Uuid::now_v7();
        let empty = layer
            .mark_read(account, request_id, channel, i64::MAX)
            .await
            .unwrap();
        let ServerMessage::ReadStateUpdated {
            request_id: echoed,
            read_seq: 0,
            version: initial_version,
            ..
        } = empty
        else {
            panic!("unexpected empty marker: {empty:?}");
        };
        assert_eq!(echoed, request_id);
        let event = events.try_recv().unwrap();
        assert_eq!(event.audience, vec![account]);
        assert_eq!(event.message["kind"], "read_state_upserted");
        assert_eq!(event.message["version"], initial_version);

        send(&layer, peer, channel, Uuid::now_v7()).await;
        let event = events.try_recv().unwrap();
        assert_eq!(event.audience, vec![peer]);
        assert_eq!(event.message["kind"], "read_state_upserted");
        assert_eq!(event.message["data"]["read_seq"], 1);
        assert_eq!(
            events.try_recv().unwrap().message["kind"],
            "message_created"
        );
        let previous_sequence: i64 =
            sqlx::query_scalar("SELECT last_value FROM entity_version_seq")
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        let advanced = layer
            .mark_read(account, request_id, channel, i64::MAX)
            .await
            .unwrap();
        let ServerMessage::ReadStateUpdated {
            read_seq: 1,
            version,
            ..
        } = advanced
        else {
            panic!("unexpected advanced marker: {advanced:?}");
        };
        assert!(version > initial_version);
        // PostgreSQL evaluates the INSERT default before checking for conflict,
        // then the conditional UPDATE allocates the persisted version once.
        assert_eq!(version, previous_sequence + 2);
        let event = events.try_recv().unwrap();
        assert_eq!(event.audience, vec![account]);
        assert!(
            matches!(event.routing, super::super::snapshot::Audience::ReadState { conversation, access, owner } if conversation == channel && access == channel && owner == account)
        );
        assert_eq!(
            event.message["data"],
            json!({"conversation_id":channel,"read_seq":1,"version":version})
        );
        for seq in [1, 0, i64::MIN] {
            let reply = layer
                .mark_read(account, Uuid::now_v7(), channel, seq)
                .await
                .unwrap();
            assert!(
                matches!(reply, ServerMessage::ReadStateUpdated { read_seq: 1, version: current, .. } if current == version)
            );
        }
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let forbidden = layer
            .mark_read(Uuid::now_v7(), Uuid::now_v7(), channel, 1)
            .await
            .unwrap();
        assert!(
            matches!(forbidden, ServerMessage::Error { error, .. } if error.code == chat_core::v2::ErrorCode::Forbidden)
        );
        assert_eq!(count(&layer).await, (1, 1));
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM read_states")
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn read_state_migration_fresh_schema(pool: PgPool) {
        let columns: Vec<(String, String, String)> = sqlx::query_as("SELECT column_name::text,data_type::text,is_nullable::text FROM information_schema.columns WHERE table_schema='public' AND table_name='read_states' ORDER BY ordinal_position")
            .fetch_all(&pool).await.unwrap();
        assert_eq!(
            columns,
            vec![
                ("account_id".into(), "uuid".into(), "NO".into()),
                ("conversation_id".into(), "uuid".into(), "NO".into()),
                ("read_seq".into(), "bigint".into(), "NO".into()),
                ("version".into(), "bigint".into(), "NO".into()),
            ]
        );
        let primary_key: Vec<String> = sqlx::query_scalar("SELECT a.attname::text FROM pg_constraint c CROSS JOIN LATERAL unnest(c.conkey) WITH ORDINALITY AS k(attnum,position) JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.attnum WHERE c.conrelid='read_states'::regclass AND c.contype='p' ORDER BY k.position")
            .fetch_all(&pool).await.unwrap();
        assert_eq!(primary_key, ["account_id", "conversation_id"]);
        let index: String = sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE schemaname='public' AND tablename='read_states' AND indexname='read_states_conversation_idx'")
            .fetch_one(&pool).await.unwrap();
        assert!(index.ends_with("USING btree (conversation_id)"), "{index}");
        let trigger: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid='read_states'::regclass AND tgname='read_states_version')")
            .fetch_one(&pool).await.unwrap();
        assert!(!trigger);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn read_state_migration_rerun_preserves_populated_rows(pool: PgPool) {
        let (_, account, conversation) = setup(pool.clone()).await;
        let version: i64 = sqlx::query_scalar("INSERT INTO read_states(account_id,conversation_id,read_seq) VALUES ($1,$2,7) RETURNING version")
            .bind(account).bind(conversation).fetch_one(&pool).await.unwrap();
        // SQLx tracks applied migrations; rerunning the migrator must not replay
        // CREATE TABLE or alter existing markers and their allocated versions.
        MIGRATOR.run(&pool).await.unwrap();
        let row: (Uuid, Uuid, i64, i64) =
            sqlx::query_as("SELECT account_id,conversation_id,read_seq,version FROM read_states")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row, (account, conversation, 7, version));
        let applied: i64 =
            sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE version=8 AND success")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(applied, 1);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn mark_read_authorization_covers_conversation_kinds_and_lifecycle(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let peer = member(&layer.pool, channel).await;
        let dm = Uuid::now_v7();
        let group = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let archived = Uuid::now_v7();
        let deleted = Uuid::now_v7();
        let hidden = Uuid::now_v7();
        let (a, b) = if account < peer {
            (account, peer)
        } else {
            (peer, account)
        };
        sqlx::query(
            "INSERT INTO conversations(id,kind,dm_pair_a,dm_pair_b) VALUES ($1,'dm',$2,$3)",
        )
        .bind(dm)
        .bind(a)
        .bind(b)
        .execute(&layer.pool)
        .await
        .unwrap();
        for id in [group, hidden] {
            sqlx::query("INSERT INTO conversations(id,kind) VALUES ($1,'group_dm')")
                .bind(id)
                .execute(&layer.pool)
                .await
                .unwrap();
        }
        for id in [dm, group] {
            for participant in [account, peer] {
                sqlx::query("INSERT INTO conversation_participants(conversation_id,account_id) VALUES ($1,$2)")
                    .bind(id).bind(participant).execute(&layer.pool).await.unwrap();
            }
        }
        // The channel is the visible parent; the child has no independent membership.
        sqlx::query("INSERT INTO conversations(id,kind,community_id,parent_id,parent_message_id,name) SELECT $1,'thread',community_id,id,$3,'Thread' FROM conversations WHERE id=$2")
            .bind(thread).bind(channel).bind(Uuid::now_v7()).execute(&layer.pool).await.unwrap();
        for (id, name, is_deleted) in [(archived, "archived", false), (deleted, "deleted", true)] {
            sqlx::query("INSERT INTO conversations(id,kind,community_id,name,archived_at,deleted_at) SELECT $1,'channel',community_id,$3,now(),CASE WHEN $4 THEN now() END FROM conversations WHERE id=$2")
                .bind(id).bind(channel).bind(name).bind(is_deleted).execute(&layer.pool).await.unwrap();
        }
        for conversation in [channel, dm, group, thread, archived] {
            let reply = layer
                .mark_read(account, Uuid::now_v7(), conversation, 0)
                .await
                .unwrap();
            assert!(
                matches!(reply, ServerMessage::ReadStateUpdated { conversation_id, .. } if conversation_id == conversation),
                "expected access to {conversation}: {reply:?}"
            );
        }
        for conversation in [hidden, deleted] {
            let reply = layer
                .mark_read(account, Uuid::now_v7(), conversation, 0)
                .await
                .unwrap();
            assert!(
                matches!(reply, ServerMessage::Error { ref error, .. } if error.code == chat_core::v2::ErrorCode::Forbidden),
                "expected forbidden for {conversation}: {reply:?}"
            );
        }
        for conversation in [hidden, deleted] {
            sqlx::query(
                "INSERT INTO read_states(account_id,conversation_id,read_seq) VALUES ($1,$2,0)",
            )
            .bind(account)
            .bind(conversation)
            .execute(&layer.pool)
            .await
            .unwrap();
        }
        layer
            .mark_read(peer, Uuid::now_v7(), channel, 0)
            .await
            .unwrap();
        let snapshot_ids = async |account| {
            let (mut tx, _) = super::super::snapshot::begin(&layer.pool).await.unwrap();
            let frames = super::super::snapshot::build(&mut tx, account)
                .await
                .unwrap();
            frames
                .into_iter()
                .filter_map(|frame| match frame {
                    ServerMessage::SnapshotChunk { lists, .. } => Some(lists.read_states),
                    _ => None,
                })
                .flatten()
                .map(|state| state.conversation_id)
                .collect::<std::collections::HashSet<_>>()
        };
        assert_eq!(
            snapshot_ids(account).await,
            [channel, dm, group, thread, archived].into_iter().collect()
        );
        assert_eq!(snapshot_ids(peer).await, [channel].into_iter().collect());
        // Revoking the parent hides the thread without deleting either marker.
        sqlx::query("UPDATE conversations SET access_mode='scoped' WHERE id=$1")
            .bind(channel)
            .execute(&layer.pool)
            .await
            .unwrap();
        assert_eq!(
            snapshot_ids(account).await,
            [dm, group, archived].into_iter().collect()
        );
        let retained: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM read_states WHERE account_id=$1 AND conversation_id IN ($2,$3)",
        )
        .bind(account)
        .bind(channel)
        .bind(thread)
        .fetch_one(&layer.pool)
        .await
        .unwrap();
        assert_eq!(retained, 2);
        sqlx::query("UPDATE conversations SET access_mode='community' WHERE id=$1")
            .bind(channel)
            .execute(&layer.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE conversation_participants SET deleted_at=now() WHERE conversation_id=$1 AND account_id=$2")
            .bind(group).bind(account).execute(&layer.pool).await.unwrap();
        sqlx::query("UPDATE conversations SET deleted_at=now() WHERE id=$1")
            .bind(thread)
            .execute(&layer.pool)
            .await
            .unwrap();
        assert_eq!(
            snapshot_ids(account).await,
            [channel, dm, archived].into_iter().collect()
        );
        sqlx::query("UPDATE conversations SET deleted_at=now()-interval '31 days' WHERE id=$1")
            .bind(thread)
            .execute(&layer.pool)
            .await
            .unwrap();
        let retained: i64 =
            sqlx::query_scalar("SELECT count(*) FROM read_states WHERE conversation_id=$1")
                .bind(thread)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        assert_eq!(retained, 1);
        store::purge_deleted(&layer.pool).await.unwrap();
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1)"
            )
            .bind(thread)
            .fetch_one(&layer.pool)
            .await
            .unwrap()
        );
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM read_states WHERE conversation_id=$1)"
            )
            .bind(thread)
            .fetch_one(&layer.pool)
            .await
            .unwrap()
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn cross_type_dedup_reserves_before_scope_lock(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let mut blocker = super::super::access::scope_transaction(&layer.pool, scope)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let sender = tokio::spawn({
            let layer = layer.clone();
            async move { send(&layer, account, channel, id).await }
        });
        // Observe send blocked at its first domain lock with the key reserved.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT id FROM communities WHERE id = ANY%')")
                    .fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let competing = tokio::spawn({
            let layer = layer.clone();
            async move {
                layer
                    .community(
                        Default::default(),
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
                    .unwrap()
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO request_dedup (%')")
                    .fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        sqlx::query("SELECT 1")
            .execute(&mut *blocker)
            .await
            .unwrap();
        blocker.commit().await.unwrap();
        assert!(matches!(
            sender.await.unwrap(),
            RequestOutcome::Inserted { .. }
        ));
        assert!(matches!(
            competing.await.unwrap(),
            RequestOutcome::Conflict { .. }
        ));
        assert_eq!(count(&layer).await, (1, 1));
        // Reverse the winner: community mutation reserves, send waits.
        let blocker = super::super::access::scope_transaction(&layer.pool, scope)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let leaving = tokio::spawn({
            let layer = layer.clone();
            async move {
                layer
                    .community(
                        Default::default(),
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
                    .unwrap()
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT owner_account_id,name,approval_required,version FROM communities%')")
                    .fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let sender = tokio::spawn({
            let layer = layer.clone();
            async move { send(&layer, account, channel, id).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5),async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO request_dedup (%')")
                    .fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        blocker.commit().await.unwrap();
        assert!(matches!(
            leaving.await.unwrap(),
            RequestOutcome::Inserted { .. }
        ));
        assert!(matches!(
            sender.await.unwrap(),
            RequestOutcome::Conflict { .. }
        ));
        assert_eq!(count(&layer).await, (1, 2));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn concurrent_leave_and_commit_rollback_reconcile(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        let id = Uuid::now_v7();
        let leave = || ClientMessage::LeaveCommunity {
            request_id: id,
            community_id: scope,
        };
        let mut bus = layer.events.subscribe();
        sqlx::query("CREATE FUNCTION reject_leave() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected commit failure'; END $$")
            .execute(&layer.pool).await.unwrap();
        sqlx::query("CREATE CONSTRAINT TRIGGER reject_leave AFTER UPDATE ON community_members DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_leave()")
            .execute(&layer.pool).await.unwrap();
        assert!(
            layer
                .community(registry.clone(), account, id, scope, leave())
                .await
                .is_err()
        );
        assert!(
            entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        assert_eq!(count(&layer).await, (0, 0));
        let recovery = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recovery.message["kind"], "resync_required");
        sqlx::query("DROP TRIGGER reject_leave ON community_members")
            .execute(&layer.pool)
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            layer.community(registry.clone(), account, id, scope, leave()),
            layer.community(registry.clone(), account, id, scope, leave())
        );
        assert!(matches!(
            (a.unwrap(), b.unwrap()),
            (RequestOutcome::Inserted { .. }, RequestOutcome::Forbidden)
                | (RequestOutcome::Forbidden, RequestOutcome::Inserted { .. })
        ));
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        assert_eq!(count(&layer).await, (0, 1));
        let event = bus.recv().await.unwrap();
        assert_eq!(event.message["kind"], "membership_removed");
        assert!(bus.try_recv().is_err());
        let version: i64 = sqlx::query_scalar("SELECT version FROM community_members WHERE community_id=$1 AND account_id=$2 AND deleted_at IS NOT NULL")
            .bind(scope).bind(account).fetch_one(&layer.pool).await.unwrap();
        assert_eq!(event.message["version"], version);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn cancelled_after_commit_recovers_with_one_connection(pool: PgPool) {
        let (mut layer, account, channel) = setup(pool.clone()).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&pool)
            .await
            .unwrap();
        layer.pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        let (abort, mut closed) =
            tokio::sync::watch::channel(chat_core::v2::ErrorCode::SlowConsumer);
        let _registration = entry.track(abort);
        let id = Uuid::now_v7();
        layer.after_commit = Some(std::sync::Arc::new(tokio::sync::Semaphore::new(0)));
        let mut bus = layer.events.subscribe();
        // Abort the detached transaction worker itself, rather than only its
        // connection-owned caller, after observing the persisted result.
        let task = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .execute_community(
                        registry,
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let committed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
                if committed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), entry.read())
                .await
                .is_err()
        );
        assert!(bus.try_recv().is_err());
        // Hold the next scope transaction independently of the original
        // commit, whose lock_timeout also bounds deferred trigger waits.
        let blocker = super::super::access::scope_transaction(&pool, scope)
            .await
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let reconnect = tokio::spawn({
            let registry = registry.clone();
            let pool = pool.clone();
            async move { registry.initialize(&pool, account).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(7), closed.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*closed.borrow(), chat_core::v2::ErrorCode::Internal);
        assert!(reconnect.await.unwrap().is_err());
        assert!(bus.try_recv().is_err());
        blocker.commit().await.unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.message["kind"], "resync_required");
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        assert!(bus.try_recv().is_err());
        assert_eq!(count(&layer).await, (0, 1));
        assert!(matches!(
            layer.status(account, &[id]).await.unwrap()[0].status,
            RequestStatus::Forbidden
        ));
        layer.pool.close().await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn community_caller_disconnect_still_refreshes_and_publishes(pool: PgPool) {
        let (mut layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        layer.after_commit = Some(gate.clone());
        let id = Uuid::now_v7();
        let mut bus = layer.events.subscribe();
        let caller = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .community(
                        registry,
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let committed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)",
                )
                .bind(id)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
                if committed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert!(bus.try_recv().is_err());
        gate.add_permits(1);
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.message["kind"], "membership_removed");
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        assert_eq!(count(&layer).await, (0, 1));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn post_commit_policy_query_failure_recovers_without_entity_events(pool: PgPool) {
        let (mut layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        layer.after_commit = Some(gate.clone());
        let id = Uuid::now_v7();
        let mut bus = layer.events.subscribe();
        let worker = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .community(
                        registry,
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let committed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)",
                )
                .bind(id)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
                if committed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        sqlx::query("ALTER TABLE role_scopes RENAME TO withheld_role_scopes")
            .execute(&layer.pool)
            .await
            .unwrap();
        gate.add_permits(1);
        assert!(worker.await.unwrap().is_err());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), entry.read())
                .await
                .is_err()
        );
        assert!(bus.try_recv().is_err());
        sqlx::query("ALTER TABLE withheld_role_scopes RENAME TO role_scopes")
            .execute(&layer.pool)
            .await
            .unwrap();
        let recovery = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recovery.message["kind"], "resync_required");
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        assert!(bus.try_recv().is_err());
        assert_eq!(count(&layer).await, (0, 1));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn uncertain_metadata_commit_resnapshots_unchanged_audience(pool: PgPool) {
        let (layer, member, channel) = setup(pool).await;
        let (scope,owner):(Uuid,Uuid)=sqlx::query_as("SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1")
            .bind(channel).fetch_one(&layer.pool).await.unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(owner)
            .execute(&layer.pool)
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let owner_entry = registry.initialize(&layer.pool, owner).await.unwrap();
        let member_entry = registry.initialize(&layer.pool, member).await.unwrap();
        let epochs = (
            owner_entry.read().await.unwrap().epoch,
            member_entry.read().await.unwrap().epoch,
        );
        sqlx::query("CREATE FUNCTION delay_metadata() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(8675902); RETURN NEW; END $$").execute(&layer.pool).await.unwrap();
        sqlx::query("CREATE CONSTRAINT TRIGGER delay_metadata AFTER UPDATE ON communities DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION delay_metadata()").execute(&layer.pool).await.unwrap();
        let mut blocker = layer.pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock(8675902)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let mut bus = layer.events.subscribe();
        let worker = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .execute_community(
                        registry,
                        owner,
                        id,
                        scope,
                        ClientMessage::UpdateCommunity {
                            request_id: id,
                            community_id: scope,
                            name: Some("Changed".into()),
                            settings: None,
                        },
                    )
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5),async {
            loop {
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks l JOIN pg_stat_activity a USING(pid) WHERE a.datname=current_database() AND l.locktype='advisory' AND NOT l.granted)").fetch_one(&layer.pool).await.unwrap();
                if waiting {break}
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), bus.recv())
                .await
                .is_err()
        );
        sqlx::query("SELECT pg_advisory_unlock(8675902)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        drop(blocker);
        let mut audiences = Vec::new();
        for _ in 0..2 {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(event.message["kind"], "resync_required");
            audiences.extend(event.audience);
        }
        audiences.sort_unstable();
        let mut expected = vec![owner, member];
        expected.sort_unstable();
        assert_eq!(audiences, expected);
        assert_eq!(
            (
                owner_entry.read().await.unwrap().epoch,
                member_entry.read().await.unwrap().epoch
            ),
            epochs
        );
        let persisted: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)")
                .bind(id)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        let name: String = sqlx::query_scalar("SELECT name FROM communities WHERE id=$1")
            .bind(scope)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        assert_eq!(name == "Changed", persisted);
        assert!(bus.try_recv().is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn contended_access_barrier_rolls_back_before_retry(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        let guard = entry.read().await.unwrap();
        let (abort, mut aborted) =
            tokio::sync::watch::channel(chat_core::v2::ErrorCode::SlowConsumer);
        let _registration = entry.track(abort);
        let id = Uuid::now_v7();
        let request = move || ClientMessage::LeaveCommunity {
            request_id: id,
            community_id: scope,
        };
        let mut bus = layer.events.subscribe();
        let worker = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .community(registry, account, id, scope, request())
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), aborted.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*aborted.borrow(), chat_core::v2::ErrorCode::SlowConsumer);
        // A writer abort signal is not proof of lock release. Holding the
        // read guard through the final wait must prevent commit.
        assert!(worker.await.unwrap().is_err());
        assert!(guard.visible_conversation_ids.contains(&channel));
        assert_eq!(count(&layer).await, (0, 0));
        assert!(bus.try_recv().is_err());
        drop(guard);
        assert!(matches!(
            layer
                .community(registry, account, id, scope, request())
                .await
                .unwrap(),
            RequestOutcome::Inserted { .. }
        ));
        assert_eq!(
            bus.recv().await.unwrap().message["kind"],
            "membership_removed"
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn cancelled_community_commit_reconciles_final_outcome(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        sqlx::query("CREATE FUNCTION delay_leave() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(8675901); RETURN NEW; END $$")
            .execute(&layer.pool).await.unwrap();
        sqlx::query("CREATE CONSTRAINT TRIGGER delay_leave AFTER UPDATE ON community_members DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION delay_leave()")
            .execute(&layer.pool).await.unwrap();
        let mut blocker = layer.pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock(8675901)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let mut bus = layer.events.subscribe();
        let worker = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .execute_community(
                        registry,
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5),async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a USING(pid) WHERE a.datname=current_database() AND l.locktype='advisory' AND NOT l.granted)")
                    .fetch_one(&layer.pool).await.unwrap();
                if waiting { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), entry.read())
                .await
                .is_err()
        );
        assert!(bus.try_recv().is_err());
        sqlx::query("SELECT pg_advisory_unlock(8675901)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        drop(blocker);
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.message["kind"], "resync_required");
        let committed: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)")
                .bind(id)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        let actual = store::policy_access(&layer.pool, account).await.unwrap();
        assert_eq!(actual.visible(channel), !committed);
        assert_eq!(
            entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel),
            !committed
        );
        assert!(bus.try_recv().is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn stale_entry_releases_transaction_and_retries_from_reservation(pool: PgPool) {
        use super::super::access;
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let registry = access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, account).await.unwrap();
        sqlx::query("CREATE SEQUENCE leave_attempts")
            .execute(&layer.pool)
            .await
            .unwrap();
        sqlx::query("CREATE FUNCTION count_leave() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM nextval('leave_attempts'); RETURN NEW; END $$")
            .execute(&layer.pool).await.unwrap();
        sqlx::query("CREATE TRIGGER count_leave BEFORE UPDATE ON community_members FOR EACH ROW EXECUTE FUNCTION count_leave()")
            .execute(&layer.pool).await.unwrap();
        let mut prior = access::scope_transaction(&layer.pool, scope).await.unwrap();
        let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *prior)
            .await
            .unwrap();
        let access::AccessBarrier::Ready(mut guards) =
            registry.lock_affected(vec![account]).await.unwrap()
        else {
            panic!("expected clean lock")
        };
        let completion = access::Completion::mark(
            &layer.pool,
            scope,
            &mut guards,
            layer.events.clone(),
            vec![account],
            xid.parse().unwrap(),
        );
        prior.rollback().await.unwrap();
        drop(guards);
        let id = Uuid::now_v7();
        let worker = tokio::spawn({
            let layer = layer.clone();
            let registry = registry.clone();
            async move {
                layer
                    .community(
                        registry,
                        account,
                        id,
                        scope,
                        ClientMessage::LeaveCommunity {
                            request_id: id,
                            community_id: scope,
                        },
                    )
                    .await
                    .unwrap()
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let attempted: bool = sqlx::query_scalar("SELECT is_called FROM leave_attempts")
                    .fetch_one(&layer.pool)
                    .await
                    .unwrap();
                if attempted {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // The retry must roll back the first reservation and release the
        // community lock before it waits for the stale entry to reconcile.
        let fence = access::scope_transaction(&layer.pool, scope).await.unwrap();
        assert_eq!(count(&layer).await, (0, 0));
        fence.commit().await.unwrap();
        drop(completion);
        assert!(matches!(
            worker.await.unwrap(),
            RequestOutcome::Inserted { .. }
        ));
        assert_eq!(count(&layer).await, (0, 1));
        assert!(
            !entry
                .read()
                .await
                .unwrap()
                .visible_conversation_ids
                .contains(&channel)
        );
        let attempts: i64 = sqlx::query_scalar("SELECT last_value FROM leave_attempts")
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        assert!(attempts >= 2);
    }

    // Start both transactions behind a third scope lock and observe their
    // PostgreSQL lock waits before releasing it. The scope observer uses
    // another pool so the workers can contend with just two connections.
    async fn overlap_scope_requests<A, B>(
        observer: &PgPool,
        scope: Uuid,
        a: impl Future<Output = A>,
        b: impl Future<Output = B>,
    ) -> (A, B) {
        let blocker = super::super::access::scope_transaction(observer, scope)
            .await
            .unwrap();
        let release = async {
            tokio::time::timeout(std::time::Duration::from_secs(3),async {
                loop {
                    let waiting:i64=sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND (query LIKE 'SELECT owner_account_id,name,approval_required,version FROM communities%' OR query LIKE 'SELECT approval_required FROM communities%' OR query LIKE 'INSERT INTO request_dedup (%')")
                        .fetch_one(observer).await.unwrap();
                    if waiting==2 {break}
                    tokio::task::yield_now().await;
                }
            }).await.unwrap();
            blocker.commit().await.unwrap();
        };
        let (a, b, ()) = tokio::join!(a, b, release);
        (a, b)
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn invite_claim_and_review_contention(pool: PgPool) {
        use crate::{
            auth::{Auth, AuthError},
            store::{InviteIdentity, InviteOperation},
        };
        let scope = Uuid::now_v7();
        store::fixture_community(&pool, scope, "local")
            .await
            .unwrap();
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(scope)
                .fetch_one(&pool)
                .await
                .unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        let first = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'First','First','first')").bind(first).execute(&pool).await.unwrap();
        let work_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let chat = super::super::Chat::new(
            work_pool.clone(),
            axum::http::HeaderValue::from_static("https://localhost"),
            Auth::new(work_pool.clone(), 1, 1, 100),
            crate::revocation::Revocation::new(work_pool),
            Arc::new(DirectLookupLimiter::new()),
        );
        let mut bus = chat.events.subscribe();
        let make_link = |digest: Vec<u8>| InviteOperation::Create {
            kind: "link".into(),
            username: None,
            digest: Some(digest),
            expires: None,
            max_uses: Some(1),
        };
        let digest = vec![8; 32];
        let row = chat
            .invitation(scope, owner, make_link(digest.clone()))
            .await
            .unwrap()
            .response;
        let id = serde_json::from_value(row["id"].clone()).unwrap();
        let identity = InviteIdentity::Link(digest);
        let registration = Uuid::now_v7();
        let (a, b) = overlap_scope_requests(
            &pool,
            scope,
            chat.invitation(
                scope,
                first,
                InviteOperation::Accept {
                    id,
                    identity: identity.clone(),
                },
            ),
            chat.invitation(
                scope,
                registration,
                InviteOperation::Register {
                    id,
                    identity: identity.clone(),
                    original: "Second".into(),
                    normalized: "second".into(),
                    hash: "test hash".into(),
                    device: "test".into(),
                },
            ),
        )
        .await;
        let applicant = match (a, b) {
            (Ok(_), Err(AuthError::InvalidInvite)) => first,
            (Err(AuthError::InvalidInvite), Ok(_)) => registration,
            _ => panic!("expected one last-use winner"),
        };
        let event = bus.recv().await.unwrap();
        assert_eq!(event.message["kind"], "join_request_upserted");
        assert_eq!(event.message["data"]["account_id"], json!(applicant));
        assert!(bus.try_recv().is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM accounts WHERE id=$1")
                .bind(registration)
                .fetch_one(&pool)
                .await
                .unwrap(),
            i64::from(applicant == registration)
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sessions WHERE account_id=$1")
                .bind(registration)
                .fetch_one(&pool)
                .await
                .unwrap(),
            i64::from(applicant == registration)
        );
        let accept = || InviteOperation::Accept {
            id,
            identity: identity.clone(),
        };
        let (a, b) = overlap_scope_requests(
            &pool,
            scope,
            chat.invitation(scope, applicant, accept()),
            chat.invitation(scope, applicant, accept()),
        )
        .await;
        assert_eq!(a.unwrap().response, json!({"status":"pending"}));
        assert_eq!(b.unwrap().response, json!({"status":"pending"}));
        assert!(bus.try_recv().is_err());
        let request: Uuid = sqlx::query_scalar("SELECT id FROM join_requests WHERE account_id=$1")
            .bind(applicant)
            .fetch_one(&pool)
            .await
            .unwrap();
        let (a, b) = overlap_scope_requests(
            &pool,
            scope,
            chat.invitation(
                scope,
                owner,
                InviteOperation::Review {
                    id: request,
                    approve: true,
                },
            ),
            chat.invitation(
                scope,
                owner,
                InviteOperation::Review {
                    id: request,
                    approve: false,
                },
            ),
        )
        .await;
        let approved = match (a, b) {
            (Ok(_), Err(AuthError::Conflict)) => true,
            (Err(AuthError::Conflict), Ok(_)) => false,
            _ => panic!("expected one reviewer winner"),
        };
        let event = bus.recv().await.unwrap();
        assert_eq!(
            event.message["data"]["status"],
            if approved { "approved" } else { "rejected" }
        );
        if approved {
            assert_eq!(
                bus.recv().await.unwrap().message["kind"],
                "membership_upserted"
            );
            assert_eq!(bus.recv().await.unwrap().message["kind"], "user_upserted");
        }
        assert!(bus.try_recv().is_err());
        let (status, reviewer): (String, Uuid) =
            sqlx::query_as("SELECT status,reviewed_by_account_id FROM join_requests WHERE id=$1")
                .bind(request)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, if approved { "approved" } else { "rejected" });
        assert_eq!(reviewer, owner);
        assert_eq!(
            store::policy_access(&pool, applicant)
                .await
                .unwrap()
                .community_permissions
                .contains_key(&scope),
            approved
        );
        let digest = vec![9; 32];
        let row = chat
            .invitation(scope, owner, make_link(digest.clone()))
            .await
            .unwrap()
            .response;
        let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
        let result = chat
            .invitation(
                scope,
                Uuid::now_v7(),
                InviteOperation::Register {
                    id,
                    identity: InviteIdentity::Link(digest),
                    original: "First".into(),
                    normalized: "first".into(),
                    hash: "test".into(),
                    device: "test".into(),
                },
            )
            .await;
        assert!(matches!(result, Err(AuthError::UsernameTaken)));
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert!(bus.try_recv().is_err());
        // Distinct existing accounts also contend for the same final use.
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        for candidate in [first, second] {
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Candidate')")
                .bind(candidate)
                .execute(&pool)
                .await
                .unwrap();
        }
        let digest = vec![17; 32];
        let row = chat
            .invitation(scope, owner, make_link(digest.clone()))
            .await
            .unwrap()
            .response;
        let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
        let claim = || InviteOperation::Accept {
            id,
            identity: InviteIdentity::Link(digest.clone()),
        };
        let (a, b) = overlap_scope_requests(
            &pool,
            scope,
            chat.invitation(scope, first, claim()),
            chat.invitation(scope, second, claim()),
        )
        .await;
        let winner = match (a, b) {
            (Ok(_), Err(AuthError::InvalidInvite)) => first,
            (Err(AuthError::InvalidInvite), Ok(_)) => second,
            _ => panic!("expected one existing-account winner"),
        };
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM join_requests WHERE invitation_id=$1 AND status='pending'"
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        assert_eq!(
            bus.recv().await.unwrap().message["data"]["account_id"],
            json!(winner)
        );
        assert!(bus.try_recv().is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn invitation_scope_waits_and_rollback(pool: PgPool) {
        use crate::{
            auth::{Auth, AuthError},
            store::{InviteIdentity, InviteOperation},
        };
        let scope = Uuid::now_v7();
        store::fixture_community(&pool, scope, "local")
            .await
            .unwrap();
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(scope)
                .fetch_one(&pool)
                .await
                .unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        let applicant = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Applicant','Applicant','applicant')").bind(applicant).execute(&pool).await.unwrap();
        let chat = super::super::Chat::new(
            pool.clone(),
            axum::http::HeaderValue::from_static("https://localhost"),
            Auth::new(pool.clone(), 1, 1, 100),
            crate::revocation::Revocation::new(pool.clone()),
            Arc::new(DirectLookupLimiter::new()),
        );
        let mut bus = chat.events.subscribe();
        let create = |digest| InviteOperation::Create {
            kind: "link".into(),
            username: None,
            digest: Some(vec![digest; 32]),
            expires: None,
            max_uses: Some(1),
        };
        let row = chat
            .invitation(scope, owner, create(10))
            .await
            .unwrap()
            .response;
        let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
        let identity = InviteIdentity::Link(vec![10; 32]);
        assert!(identity.discover(&pool, true).await.is_ok());
        let mut blocker = super::super::access::scope_transaction(&pool, scope)
            .await
            .unwrap();
        sqlx::query("UPDATE invitations SET expires_at=clock_timestamp()+interval '200 milliseconds' WHERE id=$1").bind(id).execute(&mut *blocker).await.unwrap();
        let expired_registration = Uuid::now_v7();
        let worker = tokio::spawn({
            let chat = chat.clone();
            async move {
                chat.invitation(
                    scope,
                    expired_registration,
                    InviteOperation::Register {
                        id,
                        identity,
                        original: "Expired".into(),
                        normalized: "expired".into(),
                        hash: "test".into(),
                        device: "test".into(),
                    },
                )
                .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(3),async {
            loop {
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT approval_required FROM communities%')").fetch_one(&pool).await.unwrap();
                if waiting {break}
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        sqlx::query("SELECT pg_sleep(0.25)")
            .execute(&mut *blocker)
            .await
            .unwrap();
        blocker.commit().await.unwrap();
        assert!(matches!(
            worker.await.unwrap(),
            Err(AuthError::InvalidInvite)
        ));
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM accounts WHERE id=$1")
                .bind(expired_registration)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sessions WHERE account_id=$1")
                .bind(expired_registration)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert!(bus.try_recv().is_err());
        let row = chat
            .invitation(scope, owner, create(11))
            .await
            .unwrap()
            .response;
        let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
        let (accepted, revoked) = overlap_scope_requests(
            &pool,
            scope,
            chat.invitation(
                scope,
                applicant,
                InviteOperation::Accept {
                    id,
                    identity: InviteIdentity::Link(vec![11; 32]),
                },
            ),
            chat.invitation(scope, owner, InviteOperation::Revoke(id)),
        )
        .await;
        revoked.unwrap();
        let accepted = match accepted {
            Ok(_) => true,
            Err(AuthError::InvalidInvite) => false,
            _ => panic!("unexpected accept error"),
        };
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            i32::from(accepted)
        );
        if accepted {
            assert_eq!(
                bus.recv().await.unwrap().message["kind"],
                "join_request_upserted"
            );
        }
        assert!(bus.try_recv().is_err());
        for (username, decline) in [("DirectOne", true), ("DirectTwo", false)] {
            let direct = Uuid::now_v7();
            sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,$2,$2,lower($2))").bind(direct).bind(username).execute(&pool).await.unwrap();
            let row = chat
                .invitation(
                    scope,
                    owner,
                    InviteOperation::Create {
                        kind: "direct".into(),
                        username: Some(username.to_ascii_lowercase()),
                        digest: None,
                        expires: Some(604800),
                        max_uses: Some(1),
                    },
                )
                .await
                .unwrap()
                .response;
            let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
            let accept = || InviteOperation::Accept {
                id,
                identity: InviteIdentity::Direct(id, direct),
            };
            let (a, b) = overlap_scope_requests(
                &pool,
                scope,
                chat.invitation(scope, direct, accept()),
                chat.invitation(
                    scope,
                    direct,
                    if decline {
                        InviteOperation::Decline(id)
                    } else {
                        accept()
                    },
                ),
            )
            .await;
            b.unwrap();
            let accepted = match a {
                Ok(result) => {
                    assert_eq!(result.response, json!({"status":"pending"}));
                    true
                }
                Err(AuthError::InvalidInvite) if decline => false,
                _ => panic!("unexpected direct accept result"),
            };
            let (uses, revoked): (i32, bool) = sqlx::query_as(
                "SELECT uses_count,revoked_at IS NOT NULL FROM invitations WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(uses, i32::from(accepted));
            assert_eq!(revoked, decline);
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM join_requests WHERE account_id=$1 AND status='pending'"
                )
                .bind(direct)
                .fetch_one(&pool)
                .await
                .unwrap(),
                i64::from(accepted)
            );
            if accepted {
                assert_eq!(
                    bus.recv().await.unwrap().message["kind"],
                    "join_request_upserted"
                );
            }
            assert!(bus.try_recv().is_err());
        }
        let row = chat
            .invitation(scope, owner, create(12))
            .await
            .unwrap()
            .response;
        let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
        sqlx::query("CREATE FUNCTION reject_session() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected session failure'; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_session BEFORE INSERT ON sessions FOR EACH ROW EXECUTE FUNCTION reject_session()").execute(&pool).await.unwrap();
        let account = Uuid::now_v7();
        let rejected = chat
            .invitation(
                scope,
                account,
                InviteOperation::Register {
                    id,
                    identity: InviteIdentity::Link(vec![12; 32]),
                    original: "New".into(),
                    normalized: "new".into(),
                    hash: "test".into(),
                    device: "test".into(),
                },
            )
            .await;
        assert!(matches!(rejected, Err(AuthError::Internal(_))));
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM accounts WHERE id=$1")
                .bind(account)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert!(bus.try_recv().is_err());
        sqlx::query("DROP TRIGGER reject_session ON sessions")
            .execute(&pool)
            .await
            .unwrap();
        let settings_account = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Settings race')")
            .bind(settings_account)
            .execute(&pool)
            .await
            .unwrap();
        let row = chat
            .invitation(scope, owner, create(13))
            .await
            .unwrap()
            .response;
        let settings_invite: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
        let request_id = Uuid::now_v7();
        let request=serde_json::from_value(json!({"type":"update_community","request_id":request_id,"community_id":scope,"settings":{"approval_required":false}})).unwrap();
        let (accept, settings) = overlap_scope_requests(
            &pool,
            scope,
            chat.invitation(
                scope,
                settings_account,
                InviteOperation::Accept {
                    id: settings_invite,
                    identity: InviteIdentity::Link(vec![13; 32]),
                },
            ),
            chat.requests
                .community(chat.access.clone(), owner, request_id, scope, request),
        )
        .await;
        assert!(matches!(settings.unwrap(), RequestOutcome::Inserted { .. }));
        let member = accept.unwrap().response["status"] == "member";
        assert_eq!(
            store::policy_access(&pool, settings_account)
                .await
                .unwrap()
                .community_permissions
                .contains_key(&scope),
            member
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM join_requests WHERE account_id=$1 AND status='pending'"
            )
            .bind(settings_account)
            .fetch_one(&pool)
            .await
            .unwrap(),
            i64::from(!member)
        );
        let mut kinds = Vec::new();
        for _ in 0..if member { 3 } else { 2 } {
            kinds.push(
                bus.recv().await.unwrap().message["kind"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        kinds.sort();
        assert_eq!(
            kinds,
            if member {
                vec!["community_upserted", "membership_upserted", "user_upserted"]
            } else {
                vec!["community_upserted", "join_request_upserted"]
            }
        );
        assert!(bus.try_recv().is_err());
        sqlx::query("CREATE FUNCTION reject_membership() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected membership failure'; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_membership BEFORE INSERT ON community_members FOR EACH ROW EXECUTE FUNCTION reject_membership()").execute(&pool).await.unwrap();
        let account = Uuid::now_v7();
        let rejected = chat
            .invitation(
                scope,
                account,
                InviteOperation::Register {
                    id,
                    identity: InviteIdentity::Link(vec![12; 32]),
                    original: "New".into(),
                    normalized: "new".into(),
                    hash: "test".into(),
                    device: "test".into(),
                },
            )
            .await;
        assert!(matches!(rejected, Err(AuthError::Internal(_))));
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT uses_count FROM invitations WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM accounts WHERE id=$1")
                .bind(account)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sessions WHERE account_id=$1")
                .bind(account)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert!(bus.try_recv().is_err());
        sqlx::query("DROP TRIGGER reject_membership ON community_members")
            .execute(&pool)
            .await
            .unwrap();
        // A tombstoned membership with an old elevated grant can never
        // resurrect that grant when a new invitation is redeemed.
        let rejoin = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Rejoin')")
            .bind(rejoin)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO community_members(community_id,account_id,deleted_at) VALUES($1,$2,now())",
        )
        .bind(scope)
        .bind(rejoin)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind='mod'").bind(scope).bind(rejoin).execute(&pool).await.unwrap();
        let entry = chat.access.initialize(&pool, rejoin).await.unwrap();
        let peer = chat.access.initialize(&pool, owner).await.unwrap();
        assert!(!peer.read().await.unwrap().peers.contains(&rejoin));
        let joined = chat
            .invitation(
                scope,
                rejoin,
                InviteOperation::Accept {
                    id,
                    identity: InviteIdentity::Link(vec![12; 32]),
                },
            )
            .await
            .unwrap();
        assert_eq!(joined.response, json!({"status":"member"}));
        assert_eq!(
            entry.read().await.unwrap().community_permissions[&scope],
            crate::rbac::USER
        );
        assert!(peer.read().await.unwrap().peers.contains(&rejoin));
        let roles:Vec<String>=sqlx::query_scalar("SELECT r.system_kind FROM member_roles mr JOIN roles r ON r.id=mr.role_id WHERE mr.account_id=$1").bind(rejoin).fetch_all(&pool).await.unwrap();
        assert_eq!(roles, ["user"]);
        assert_eq!(
            bus.recv().await.unwrap().message["kind"],
            "membership_upserted"
        );
        assert_eq!(bus.recv().await.unwrap().message["kind"], "user_upserted");
        assert!(bus.try_recv().is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn invitation_commit_recovery_and_disconnect(pool: PgPool) {
        use crate::{
            auth::{Auth, AuthError},
            store::{InviteIdentity, InviteOperation},
        };
        let scope = Uuid::now_v7();
        store::fixture_community(&pool, scope, "local")
            .await
            .unwrap();
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(scope)
                .fetch_one(&pool)
                .await
                .unwrap();
        sqlx::query("UPDATE communities SET approval_required=false WHERE id=$1")
            .bind(scope)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        let work_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let mut chat = super::super::Chat::new(
            work_pool.clone(),
            axum::http::HeaderValue::from_static("https://localhost"),
            Auth::new(work_pool.clone(), 1, 1, 100),
            crate::revocation::Revocation::new(work_pool),
            Arc::new(DirectLookupLimiter::new()),
        );
        let mut bus = chat.events.subscribe();
        let owner_entry = chat.access.initialize(&chat.pool, owner).await.unwrap();
        for mode in ["disconnect", "refresh", "commit"] {
            let affected: i64 = sqlx::query_scalar("SELECT count(*)+1 FROM community_members WHERE community_id=$1 AND deleted_at IS NULL")
                .bind(scope).fetch_one(&pool).await.unwrap();
            let applicant = Uuid::now_v7();
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Applicant')")
                .bind(applicant)
                .execute(&pool)
                .await
                .unwrap();
            let entry = chat.access.initialize(&chat.pool, applicant).await.unwrap();
            let digest = crate::auth::token_hash(&crate::auth::new_code());
            let row = chat
                .invitation(
                    scope,
                    owner,
                    InviteOperation::Create {
                        kind: "link".into(),
                        username: None,
                        digest: Some(digest.clone()),
                        expires: None,
                        max_uses: Some(1),
                    },
                )
                .await
                .unwrap()
                .response;
            let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
            let op = InviteOperation::Accept {
                id,
                identity: InviteIdentity::Link(digest),
            };
            let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
            chat.requests.after_commit = Some(gate.clone());
            if mode == "commit" {
                sqlx::query("CREATE FUNCTION delay_invite_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(90504); RETURN NEW; END $$").execute(&pool).await.unwrap();
                sqlx::query("CREATE CONSTRAINT TRIGGER delay_invite_commit AFTER INSERT ON community_members DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION delay_invite_commit()").execute(&pool).await.unwrap();
                let mut blocker = pool.acquire().await.unwrap();
                sqlx::query("SELECT pg_advisory_lock(90504)")
                    .execute(&mut *blocker)
                    .await
                    .unwrap();
                let worker = tokio::spawn({
                    let chat = chat.clone();
                    async move { chat.execute_invitation(scope, applicant, op).await }
                });
                tokio::time::timeout(std::time::Duration::from_secs(5),async {
                    loop {
                        let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event='advisory' AND query='COMMIT')").fetch_one(&pool).await.unwrap();
                        if waiting {break}
                        tokio::task::yield_now().await;
                    }
                }).await.unwrap();
                worker.abort();
                assert!(matches!(worker.await,Err(error) if error.is_cancelled()));
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(100), entry.read())
                        .await
                        .is_err()
                );
                assert!(bus.try_recv().is_err());
                sqlx::query("SELECT pg_advisory_unlock(90504)")
                    .execute(&mut *blocker)
                    .await
                    .unwrap();
                drop(blocker);
                for _ in 0..affected {
                    let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(event.message["kind"], "resync_required");
                }
                assert!(bus.try_recv().is_err());
                let actual = store::policy_access(&pool, applicant).await.unwrap();
                assert_eq!(
                    entry.read().await.unwrap().community_permissions,
                    actual.community_permissions
                );
                assert_eq!(
                    owner_entry.read().await.unwrap().peers.contains(&applicant),
                    actual.community_permissions.contains_key(&scope)
                );
                continue;
            }
            let worker = tokio::spawn({
                let chat = chat.clone();
                async move { chat.invitation(scope, applicant, op).await }
            });
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let used: i32 =
                        sqlx::query_scalar("SELECT uses_count FROM invitations WHERE id=$1")
                            .bind(id)
                            .fetch_one(&pool)
                            .await
                            .unwrap();
                    if used == 1 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(100), entry.read())
                    .await
                    .is_err()
            );
            assert!(bus.try_recv().is_err());
            if mode == "disconnect" {
                worker.abort();
                assert!(matches!(worker.await,Err(error) if error.is_cancelled()));
                gate.add_permits(1);
                assert_eq!(
                    bus.recv().await.unwrap().message["kind"],
                    "membership_upserted"
                );
                assert_eq!(bus.recv().await.unwrap().message["kind"], "user_upserted");
            } else {
                sqlx::query("ALTER TABLE conversations RENAME TO conversations_unavailable")
                    .execute(&pool)
                    .await
                    .unwrap();
                gate.add_permits(1);
                assert!(matches!(worker.await.unwrap(), Err(AuthError::Internal(_))));
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(100), entry.read())
                        .await
                        .is_err()
                );
                assert!(bus.try_recv().is_err());
                sqlx::query("ALTER TABLE conversations_unavailable RENAME TO conversations")
                    .execute(&pool)
                    .await
                    .unwrap();
                // Recovery publishes a resnapshot for each affected member.
                for _ in 0..affected {
                    let event = tokio::time::timeout(std::time::Duration::from_secs(8), bus.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(event.message["kind"], "resync_required");
                }
            }
            assert!(
                entry
                    .read()
                    .await
                    .unwrap()
                    .community_permissions
                    .contains_key(&scope)
            );
            assert!(owner_entry.read().await.unwrap().peers.contains(&applicant));
            assert!(bus.try_recv().is_err());
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn competing_transfers_and_removal_serialize(pool: PgPool) {
        let observer = pool.clone();
        let (mut layer, first, channel) = setup(pool).await;
        let (scope, owner): (Uuid,Uuid) = sqlx::query_as("SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1")
            .bind(channel).fetch_one(&layer.pool).await.unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(owner)
            .execute(&layer.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO member_roles SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind='owner'").bind(scope).bind(owner).execute(&layer.pool).await.unwrap();
        let second = member(&layer.pool, channel).await;
        // Both request transactions may consume the entire pool. Refresh
        // must reuse their connections while the access guards are held.
        layer.pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with((*layer.pool.connect_options()).clone())
            .await
            .unwrap();
        let registry = super::super::access::AccessRegistry::default();
        let entry = registry.initialize(&layer.pool, owner).await.unwrap();
        let first_entry = registry.initialize(&layer.pool, first).await.unwrap();
        let second_entry = registry.initialize(&layer.pool, second).await.unwrap();
        let third = member(&layer.pool, channel).await;
        let (mod_role,user_role): (Uuid,Uuid) = sqlx::query_as(
            "SELECT m.id,u.id FROM roles m JOIN roles u ON m.community_id=u.community_id WHERE m.community_id=$1 AND m.system_kind='mod' AND u.system_kind='user'")
            .bind(scope).fetch_one(&layer.pool).await.unwrap();
        let promotion_id = Uuid::now_v7();
        let promotion = || ClientMessage::SetMemberRoles {
            request_id: promotion_id,
            community_id: scope,
            account_id: first,
            role_ids: vec![user_role, mod_role],
        };
        let before: i64 = sqlx::query_scalar("SELECT last_value FROM entity_version_seq")
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        let mut events = layer.events.subscribe();
        let (a, b) = overlap_scope_requests(
            &observer,
            scope,
            layer.community(registry.clone(), owner, promotion_id, scope, promotion()),
            layer.community(registry.clone(), owner, promotion_id, scope, promotion()),
        )
        .await;
        match (a.unwrap(), b.unwrap()) {
            (
                RequestOutcome::Inserted { response: a, .. },
                RequestOutcome::Duplicate { response: b, .. },
            )
            | (
                RequestOutcome::Duplicate { response: a, .. },
                RequestOutcome::Inserted { response: b, .. },
            ) => assert_eq!(a, b),
            outcomes => panic!("unexpected promotion outcomes: {outcomes:?}"),
        }
        let after: i64 = sqlx::query_scalar("SELECT last_value FROM entity_version_seq")
            .fetch_one(&layer.pool)
            .await
            .unwrap();
        assert_eq!(after, before + 1);
        assert_eq!(
            events.recv().await.unwrap().message["kind"],
            "membership_upserted"
        );
        assert!(events.try_recv().is_err());
        let demote_id = Uuid::now_v7();
        let remove_id = Uuid::now_v7();
        let (demote, remove) = overlap_scope_requests(
            &observer,
            scope,
            layer.community(
                registry.clone(),
                owner,
                demote_id,
                scope,
                ClientMessage::SetMemberRoles {
                    request_id: demote_id,
                    community_id: scope,
                    account_id: first,
                    role_ids: vec![user_role],
                },
            ),
            layer.community(
                registry.clone(),
                first,
                remove_id,
                scope,
                ClientMessage::RemoveMember {
                    request_id: remove_id,
                    community_id: scope,
                    account_id: third,
                },
            ),
        )
        .await;
        assert!(matches!(demote.unwrap(), RequestOutcome::Inserted { .. }));
        let removed = match remove.unwrap() {
            RequestOutcome::Inserted { .. } => true,
            RequestOutcome::Forbidden => false,
            outcome => panic!("unexpected removal outcome: {outcome:?}"),
        };
        let tombstone: bool = sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM community_members WHERE community_id=$1 AND account_id=$2")
            .bind(scope).bind(third).fetch_one(&layer.pool).await.unwrap();
        assert_eq!(tombstone, removed);
        assert_eq!(
            first_entry.read().await.unwrap().community_permissions[&scope],
            crate::rbac::USER
        );
        let transfer = |request_id, target| ClientMessage::TransferOwnership {
            request_id,
            community_id: scope,
            target_account_id: target,
        };
        let a_id = Uuid::now_v7();
        let b_id = Uuid::now_v7();
        let (a, b) = overlap_scope_requests(
            &observer,
            scope,
            layer.community(registry.clone(), owner, a_id, scope, transfer(a_id, first)),
            layer.community(registry.clone(), owner, b_id, scope, transfer(b_id, second)),
        )
        .await;
        let (winner, loser) = match (a.unwrap(), b.unwrap()) {
            (RequestOutcome::Inserted { .. }, RequestOutcome::Forbidden) => (first, second),
            (RequestOutcome::Forbidden, RequestOutcome::Inserted { .. }) => (second, first),
            outcomes => panic!("unexpected transfer outcomes: {outcomes:?}"),
        };
        assert_eq!(
            entry.read().await.unwrap().community_permissions[&scope],
            crate::rbac::MOD
        );
        let winner_entry = if winner == first {
            &first_entry
        } else {
            &second_entry
        };
        assert_eq!(
            winner_entry.read().await.unwrap().community_permissions[&scope],
            crate::rbac::OWNER
        );
        let transfer_id = Uuid::now_v7();
        let removal_id = Uuid::now_v7();
        let (a, b) = overlap_scope_requests(
            &observer,
            scope,
            layer.community(
                registry.clone(),
                winner,
                transfer_id,
                scope,
                transfer(transfer_id, loser),
            ),
            layer.community(
                registry.clone(),
                winner,
                removal_id,
                scope,
                ClientMessage::RemoveMember {
                    request_id: removal_id,
                    community_id: scope,
                    account_id: loser,
                },
            ),
        )
        .await;
        let expected_owner = match (a.unwrap(), b.unwrap()) {
            (RequestOutcome::Inserted { .. }, RequestOutcome::Forbidden) => loser,
            (RequestOutcome::Forbidden, RequestOutcome::Inserted { .. }) => winner,
            outcomes => panic!("unexpected transfer/removal outcomes: {outcomes:?}"),
        };
        let actual: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(scope)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        assert_eq!(actual, expected_owner);
        let mirrored: Vec<Uuid> = sqlx::query_scalar("SELECT mr.account_id FROM member_roles mr JOIN roles r ON r.id=mr.role_id WHERE mr.community_id=$1 AND r.system_kind='owner'")
            .bind(scope).fetch_all(&layer.pool).await.unwrap();
        assert_eq!(mirrored, vec![actual]);
        let active: bool = sqlx::query_scalar("SELECT deleted_at IS NULL FROM community_members WHERE community_id=$1 AND account_id=$2")
            .bind(scope).bind(loser).fetch_one(&layer.pool).await.unwrap();
        assert_eq!(active, actual == loser);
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
        let marker: (i64, i64) = sqlx::query_as(
            "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(account)
        .bind(channel)
        .fetch_one(&layer.pool)
        .await
        .unwrap();
        assert_eq!(marker.0, 1);
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        gate.add_permits(1);
        let read_event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read_event.message["kind"], "read_state_upserted");
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.message["kind"], "message_created");
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Duplicate { .. }
        ));
        assert_eq!(read_event.xid, event.xid);
        assert_eq!(read_event.audience, vec![account]);
        assert_eq!(
            read_event.message["data"],
            json!({"conversation_id":channel,"read_seq":1,"version":marker.1})
        );
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(count(&layer).await, (1, 1));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn cancelled_commit_recovery_waits_for_actual_outcome(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let scope: Uuid =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id = $1")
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
        messages::append_v2(&mut tx, access.channel_id, access.account_id, "uncertain")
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
        sqlx::query("SELECT g.id FROM communities g JOIN conversations c ON c.community_id = g.id WHERE c.id = $1 AND c.kind = 'channel' FOR NO KEY UPDATE OF g")
            .bind(channel).execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&mut *tx).await.unwrap();
        let worker = tokio::spawn({
            let layer = layer.clone();
            async move { send(&layer, account, channel, Uuid::now_v7()).await }
        });
        // Wait until the send is blocked on the permission transaction.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE 'SELECT id FROM communities WHERE id = ANY%')")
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
    async fn send_failure_after_marker_write_rolls_back(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        assert!(matches!(
            send(&layer, account, channel, Uuid::now_v7()).await,
            RequestOutcome::Inserted { .. }
        ));
        let persisted = async || {
            let marker: (i64,i64) = sqlx::query_as("SELECT read_seq,version FROM read_states WHERE account_id=$1 AND conversation_id=$2")
                .bind(account).bind(channel).fetch_one(&layer.pool).await.unwrap();
            let watermark: i64 = sqlx::query_scalar(
                "SELECT last_sequence FROM message_sequences WHERE conversation_id=$1",
            )
            .bind(channel)
            .fetch_one(&layer.pool)
            .await
            .unwrap();
            let messages: Value =
                sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(m) ORDER BY id) FROM messages m")
                    .fetch_one(&layer.pool)
                    .await
                    .unwrap();
            let dedup: Value = sqlx::query_scalar(
                "SELECT jsonb_agg(to_jsonb(d) ORDER BY request_id) FROM request_dedup d",
            )
            .fetch_one(&layer.pool)
            .await
            .unwrap();
            (marker, watermark, messages, dedup)
        };
        let before = persisted().await;
        assert_eq!(before.0.0, 1);
        assert_eq!(before.1, 1);
        assert_eq!(count(&layer).await, (1, 1));
        // The dedup response is updated only after the marker advances.
        // Verify the uncommitted marker is visible to the trigger before failing.
        sqlx::query("CREATE FUNCTION reject_send_response() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NOT EXISTS (SELECT 1 FROM read_states WHERE account_id=NEW.account_id AND conversation_id=(NEW.response->>'conversation_id')::uuid AND read_seq=2) THEN RAISE EXCEPTION 'marker not advanced'; END IF; RAISE EXCEPTION 'injected failure after marker write'; END $$")
            .execute(&layer.pool).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_send_response BEFORE UPDATE ON request_dedup FOR EACH ROW EXECUTE FUNCTION reject_send_response()")
            .execute(&layer.pool).await.unwrap();
        let mut bus = layer.events.subscribe();
        let id = Uuid::now_v7();
        let error = layer
            .send_message(account, id, channel, "rollback".into())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("injected failure after marker write"),
            "{error:#}"
        );
        assert_eq!(persisted().await, before);
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)"
            )
            .bind(id)
            .fetch_one(&layer.pool)
            .await
            .unwrap()
        );
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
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
        let persisted_marker = async || {
            sqlx::query_as::<_, (i64, i64)>("SELECT read_seq,version FROM read_states WHERE account_id=$1 AND conversation_id=$2")
                .bind(account).bind(channel).fetch_one(&layer.pool).await.unwrap()
        };
        let before = persisted_marker().await;
        assert_eq!(before.0, 1);
        let marker = bus.try_recv().unwrap();
        let event = bus.try_recv().unwrap();
        assert_eq!(marker.message["version"], before.1);
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let RequestOutcome::Duplicate {
            response: replay, ..
        } = send(&layer, account, channel, id).await
        else {
            panic!()
        };
        assert_eq!(response, replay);
        assert_eq!(count(&layer).await, (1, 1));
        assert_eq!(persisted_marker().await, before);
        assert_eq!(marker.message["kind"], "read_state_upserted");
        assert_eq!(event.message["data"]["message_id"], response["message_id"]);
        assert_eq!(event.message["data"]["seq"], response["seq"]);
        assert_eq!(marker.xid, event.xid);
        assert_eq!(marker.audience, vec![account]);
        assert_eq!(marker.message["data"]["read_seq"], response["seq"]);
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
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
        assert_eq!(
            bus.try_recv().unwrap().message["kind"],
            "read_state_upserted"
        );
        assert_eq!(bus.try_recv().unwrap().message["kind"], "message_created");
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
        sqlx::query("INSERT INTO conversations (kind,id, community_id, name, access_mode) SELECT 'channel',$1, community_id, 'other', 'scoped' FROM conversations WHERE id = $2")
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
                    |tx, access, body| Box::pin(messages::append_v2(
                        tx,
                        access.channel_id,
                        access.account_id,
                        body
                    ))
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

    // ---- S2: atomic self-send regression tests (review change requests) ----

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn send_rollback_preserves_marker_and_state(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;

        // Fail the insert inside the transaction so PostgreSQL rolls it back.
        sqlx::query(
            "CREATE FUNCTION reject_message() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'injected message insert failure'; END $$",
        )
        .execute(&layer.pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_message AFTER INSERT ON messages
             FOR EACH ROW EXECUTE FUNCTION reject_message()",
        )
        .execute(&layer.pool)
        .await
        .unwrap();

        let mut bus = layer.events.subscribe();
        let id = Uuid::now_v7();
        let error = layer
            .send_message(account, id, channel, "hello".into())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("injected message insert failure"),
            "{error:#}"
        );

        // Rolled back: marker, message, dedup all unchanged, no bus events.
        let marker: Option<(i64, i64)> = sqlx::query_as(
            "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(account)
        .bind(channel)
        .fetch_optional(&layer.pool)
        .await
        .unwrap();
        assert_eq!(marker, None);
        assert_eq!(count(&layer).await, (0, 0));
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        sqlx::query("DROP TRIGGER reject_message ON messages")
            .execute(&layer.pool)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION reject_message()")
            .execute(&layer.pool)
            .await
            .unwrap();
        let previous_version: i64 = sqlx::query_scalar("SELECT last_value FROM entity_version_seq")
            .fetch_one(&layer.pool)
            .await
            .unwrap();

        // Retry succeeds and writes the marker.
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Inserted { .. }
        ));
        let before: (i64, i64) = sqlx::query_as(
            "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(account)
        .bind(channel)
        .fetch_one(&layer.pool)
        .await
        .unwrap();
        // The message and marker each allocate a version from the shared sequence.
        assert_eq!(before, (1, previous_version + 2));
        assert_eq!(count(&layer).await, (1, 1));
        let event = bus.try_recv().unwrap();
        assert_eq!(event.message["kind"], "read_state_upserted");
        assert_eq!(event.message["data"]["read_seq"], before.0);
        assert_eq!(event.message["version"], before.1);
        assert_eq!(bus.try_recv().unwrap().message["kind"], "message_created");
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        // Dedup replay: marker unchanged, bus silence.
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Duplicate { .. }
        ));
        let after: (i64, i64) = sqlx::query_as(
            "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(account)
        .bind(channel)
        .fetch_one(&layer.pool)
        .await
        .unwrap();
        assert_eq!(after, before);
        assert_eq!(count(&layer).await, (1, 1));
        assert!(matches!(
            bus.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn send_dedup_replay_marker_version_stable(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let id = Uuid::now_v7();
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Inserted { .. }
        ));
        let before: (i64, i64) = sqlx::query_as(
            "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(account)
        .bind(channel)
        .fetch_one(&layer.pool)
        .await
        .unwrap();
        assert_eq!(before.0, 1);

        // Identical replay must not re-emit or bump the marker.
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Duplicate { .. }
        ));
        let after: (i64, i64) = sqlx::query_as(
            "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(account)
        .bind(channel)
        .fetch_one(&layer.pool)
        .await
        .unwrap();
        assert_eq!(after, before);
        let mut bus = layer.events.subscribe();
        assert!(bus.try_recv().is_err());
        assert_eq!(count(&layer).await, (1, 1));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn mark_read_thread_parent_inaccessible_omits_thread_marker(pool: PgPool) {
        let (layer, actor, _channel) = setup(pool).await;
        let peer = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES ($1,'Peer')")
            .bind(peer)
            .execute(&layer.pool)
            .await
            .unwrap();
        let parent = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind) VALUES ($1,'group_dm')")
            .bind(parent)
            .execute(&layer.pool)
            .await
            .unwrap();
        for acc in [actor, peer] {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES ($1,$2)",
            )
            .bind(parent)
            .bind(acc)
            .execute(&layer.pool)
            .await
            .unwrap();
        }
        let thread = Uuid::now_v7();
        let parent_msg = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO conversations(id,kind,parent_id,parent_message_id,name) VALUES ($1,'thread',$2,$3,'Thread')",
        )
        .bind(thread)
        .bind(parent)
        .bind(parent_msg)
        .execute(&layer.pool)
        .await
        .unwrap();

        let id = Uuid::now_v7();
        assert!(matches!(
            send(&layer, actor, thread, id).await,
            RequestOutcome::Inserted { .. }
        ));

        let snapshot_read_states = |layer: RequestLayer, account: Uuid| async move {
            let (mut tx, _) = super::super::snapshot::begin(&layer.pool).await.unwrap();
            let frames = super::super::snapshot::build(&mut tx, account)
                .await
                .unwrap();
            frames
                .into_iter()
                .filter_map(|frame| match frame {
                    ServerMessage::SnapshotChunk { lists, .. } => Some(lists.read_states),
                    _ => None,
                })
                .flatten()
                .map(|state| state.conversation_id)
                .collect::<std::collections::HashSet<_>>()
        };

        assert!(
            snapshot_read_states(layer.clone(), actor)
                .await
                .contains(&thread)
        );

        // Make the parent inaccessible without deleting the thread row.
        sqlx::query(
            "UPDATE conversation_participants SET deleted_at=now() WHERE conversation_id=$1 AND account_id=$2",
        )
        .bind(parent)
        .bind(actor)
        .execute(&layer.pool)
        .await
        .unwrap();

        assert!(
            !snapshot_read_states(layer.clone(), actor)
                .await
                .contains(&thread)
        );

        // Marker row remains in the DB.
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM read_states WHERE conversation_id=$1)")
                .bind(thread)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        assert!(exists);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn purge_deleted_cascades_read_states(pool: PgPool) {
        let (layer, account, channel) = setup(pool).await;
        let id = Uuid::now_v7();
        assert!(matches!(
            send(&layer, account, channel, id).await,
            RequestOutcome::Inserted { .. }
        ));
        let marker_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM read_states WHERE conversation_id=$1)")
                .bind(channel)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        assert!(marker_exists);

        // Age the tombstone past the 30-day retention.
        sqlx::query(
            "UPDATE conversations SET deleted_at = now() - interval '31 days' WHERE id = $1",
        )
        .bind(channel)
        .execute(&layer.pool)
        .await
        .unwrap();
        // Make the channel purge-eligible (no participants, no child threads, no role_scopes).
        sqlx::query("DELETE FROM conversation_participants WHERE conversation_id = $1")
            .bind(channel)
            .execute(&layer.pool)
            .await
            .unwrap();
        crate::store::purge_deleted(&layer.pool).await.unwrap();

        let conv_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1)")
                .bind(channel)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        assert!(!conv_exists);
        let marker_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM read_states WHERE conversation_id=$1)")
                .bind(channel)
                .fetch_one(&layer.pool)
                .await
                .unwrap();
        assert!(!marker_exists);
    }

    // ---- Spec 006 t4: category/channel/set_role_scope WebSocket integration ----

    type WsStream = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn ws_connect(chat: Chat) -> WsStream {
        use axum::{Router, routing::get};
        use tokio_tungstenite::connect_async;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/chat", get(super::super::upgrade))
            .with_state(chat);
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        connect_async(format!("ws://{addr}/chat")).await.unwrap().0
    }

    async fn ws_send(client: &mut WsStream, value: Value) {
        client
            .send(tokio_tungstenite::tungstenite::Message::Text(
                value.to_string().into(),
            ))
            .await
            .unwrap();
    }

    async fn ws_read(client: &mut WsStream) -> Value {
        let frame = client.next().await.unwrap().unwrap();
        serde_json::from_str(frame.to_text().unwrap()).unwrap()
    }

    async fn ws_hello_and_snapshot(client: &mut WsStream, ticket: &str) {
        ws_send(
            client,
            json!({
                "type": "hello",
                "versions": [2],
                "ticket": ticket,
                "client": {"name": "test", "version": "1"},
                "future": true
            }),
        )
        .await;
        loop {
            let v = ws_read(client).await;
            match v["type"].as_str() {
                Some("snapshot_end") => break,
                Some("snapshot_chunk" | "welcome" | "snapshot_begin") => {}
                other => panic!("unexpected message during snapshot: {other:?}: {v}"),
            }
        }
    }

    async fn ws_request(client: &mut WsStream, request: Value) -> Value {
        let request_id = request["request_id"].clone();
        ws_send(client, request).await;
        loop {
            let response = ws_read(client).await;
            if response["request_id"] == request_id {
                return response;
            }
        }
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn t4_channel_category_flow(pool: PgPool) {
        use super::super::Chat;
        use crate::{auth::Auth, revocation::Revocation, throttle::DirectLookupLimiter};
        use axum::http::HeaderValue;

        let community = Uuid::now_v7();
        let owner = Uuid::now_v7();
        let mod_account = Uuid::now_v7();
        let user_account = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        let general = Uuid::now_v7();

        crate::store::fixture_community(&pool, community, "local")
            .await
            .unwrap();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1,'Owner'),($2,'Mod'),($3,'User'),($4,'Outsider')")
            .bind(owner).bind(mod_account).bind(user_account).bind(outsider)
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ($1,$2),($1,$3),($1,$4)")
            .bind(community).bind(owner).bind(mod_account).bind(user_account)
            .execute(&pool).await.unwrap();
        sqlx::query("UPDATE communities SET owner_account_id=$2 WHERE id=$1")
            .bind(community)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        // Grant roles.
        let owner_role: Uuid = sqlx::query_scalar(
            "SELECT id FROM roles WHERE community_id=$1 AND system_kind='owner'",
        )
        .bind(community)
        .fetch_one(&pool)
        .await
        .unwrap();
        let mod_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='mod'")
                .bind(community)
                .fetch_one(&pool)
                .await
                .unwrap();
        sqlx::query("INSERT INTO member_roles (community_id,account_id,role_id) VALUES ($1,$2,$3),($1,$4,$5)")
            .bind(community).bind(owner).bind(owner_role).bind(mod_account).bind(mod_role)
            .execute(&pool).await.unwrap();
        // user role
        let user_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(community)
                .fetch_one(&pool)
                .await
                .unwrap();
        sqlx::query("INSERT INTO conversations (id,kind,community_id,name,position,access_mode,created_by_account_id) VALUES ($1,'channel',$2,'general',0,'community',$3)")
            .bind(general).bind(community).bind(owner).execute(&pool).await.unwrap();

        // Sessions + tickets.
        async fn new_secret(pool: &PgPool, account: Uuid) -> String {
            let secret = crate::auth::new_token();
            sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1,$2,$3,'test',now()+interval '1 day')")
                .bind(Uuid::now_v7()).bind(account).bind(crate::auth::token_hash(&secret)).execute(pool).await.unwrap();
            secret
        }
        let owner_secret = new_secret(&pool, owner).await;
        let _mod_secret = new_secret(&pool, mod_account).await;
        let _user_secret = new_secret(&pool, user_account).await;
        let outsider_secret = new_secret(&pool, outsider).await;

        let chat = Chat::new(
            pool.clone(),
            HeaderValue::from_static("http://localhost"),
            Auth::new(pool.clone(), 1, 1, 100),
            Revocation::new(pool),
            Arc::new(DirectLookupLimiter::new()),
        );

        let mut owner_ws = ws_connect(chat.clone()).await;
        ws_hello_and_snapshot(
            &mut owner_ws,
            &wt_ticket_owner(&chat, owner, &owner_secret).await,
        )
        .await;

        // create_category
        let cat_id = Uuid::now_v7();
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "create_category",
                "request_id": cat_id,
                "community_id": community,
                "name": "Announcements",
            }),
        )
        .await;
        assert_eq!(res["type"], "category_created");
        let category_id = res["category"]["id"].as_str().unwrap();

        // create_channel in category
        let ch_id = Uuid::now_v7();
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "create_channel",
                "request_id": ch_id,
                "community_id": community,
                "name": "news",
                "category_id": category_id,
            }),
        )
        .await;
        assert_eq!(res["type"], "channel_created");
        let ch_id = res["conversation"]["id"].as_str().unwrap();

        // update_channel: move to uncategorized (category_id = null)
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "update_channel",
                "request_id": Uuid::now_v7(),
                "conversation_id": ch_id,
                "category_id": null,
            }),
        )
        .await;
        assert_eq!(res["type"], "channel_updated");
        assert_eq!(res["conversation"]["category_id"], Value::Null);

        // update_channel: move back into category
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "update_channel",
                "request_id": Uuid::now_v7(),
                "conversation_id": ch_id,
                "category_id": category_id,
            }),
        )
        .await;
        assert_eq!(res["type"], "channel_updated");

        // duplicate channel name -> conflict
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "create_channel",
                "request_id": Uuid::now_v7(),
                "community_id": community,
                "name": "news",
            }),
        )
        .await;
        assert_eq!(res["code"], "conflict");

        // set_role_scope (owner, grant manage_channels to user on channel)
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "set_role_scope",
                "request_id": Uuid::now_v7(),
                "community_id": community,
                "role_id": user_role,
                "scope_type": "channel",
                "scope_id": ch_id,
                "permissions": ["manage_channels"],
            }),
        )
        .await;
        assert_eq!(res["type"], "role_scope_updated");

        // outsider create_category -> forbidden
        let mut outsider_ws = ws_connect(chat.clone()).await;
        ws_hello_and_snapshot(
            &mut outsider_ws,
            &wt_ticket_owner(&chat, outsider, &outsider_secret).await,
        )
        .await;
        let res = ws_request(
            &mut outsider_ws,
            json!({
                "type": "create_category",
                "request_id": Uuid::now_v7(),
                "community_id": community,
                "name": "Evil",
            }),
        )
        .await;
        assert_eq!(res["code"], "forbidden");

        // delete_channel
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "delete_channel",
                "request_id": Uuid::now_v7(),
                "conversation_id": ch_id,
            }),
        )
        .await;
        assert_eq!(res["type"], "channel_deleted");

        // delete_category
        let res = ws_request(
            &mut owner_ws,
            json!({
                "type": "delete_category",
                "request_id": Uuid::now_v7(),
                "category_id": category_id,
            }),
        )
        .await;
        assert_eq!(res["type"], "category_deleted");
    }

    async fn wt_ticket_owner(chat: &Chat, account: Uuid, secret: &str) -> String {
        let session: Uuid =
            sqlx::query_scalar("SELECT id FROM sessions WHERE account_id=$1 AND token_hash=$2")
                .bind(account)
                .bind(crate::auth::token_hash(secret))
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        chat.auth.issue_ticket(session, account).0
    }
}
