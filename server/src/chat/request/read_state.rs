use super::{RequestLayer, configure_transaction};
use crate::{
    chat::snapshot::{Audience, BusEvent},
    messages, store,
};
use anyhow::Result;
use chat_core::v2::{ErrorCode, ReadState, ServerMessage};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

impl RequestLayer {
    pub async fn mark_read(
        &self,
        account: Uuid,
        request_id: Uuid,
        conversation: Uuid,
        requested_seq: i64,
    ) -> Result<ServerMessage> {
        let layer = self.clone();
        // Complete commit and publication even if the requesting device disconnects.
        tokio::spawn(async move {
            layer
                .execute_mark_read(account, request_id, conversation, requested_seq)
                .await
        })
        .await?
    }

    async fn execute_mark_read(
        &self,
        account: Uuid,
        request_id: Uuid,
        conversation: Uuid,
        requested_seq: i64,
    ) -> Result<ServerMessage> {
        let forbidden = || crate::chat::v2::error(ErrorCode::Forbidden, Some(request_id));
        let mut tx = self.pool.begin().await?;
        configure_transaction(&mut tx).await?;
        let Some(parent) = store::access_conversation(&mut *tx, conversation).await? else {
            return Ok(forbidden());
        };
        let Some(community): Option<Option<Uuid>> =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
                .bind(parent)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(forbidden());
        };
        let scope = community.map_or(
            crate::chat::access::ScopeKey::Conversation(parent),
            crate::chat::access::ScopeKey::Community,
        );
        // Serialize authorization with conversation and membership changes.
        crate::chat::access::lock_scope(&mut tx, scope.clone()).await?;
        let parent_active = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM conversations WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(parent)
        .fetch_optional(&mut *tx)
        .await?;
        if parent_active.is_none() {
            return Ok(forbidden());
        }
        if conversation != parent
            && sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM conversations WHERE id=$1 AND parent_id=$2 AND deleted_at IS NULL FOR SHARE",
            )
            .bind(conversation)
            .bind(parent)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
        {
            return Ok(forbidden());
        }
        if !store::policy_access(&mut *tx, account)
            .await?
            .visible(parent)
        {
            return Ok(forbidden());
        }
        let effective_seq =
            requested_seq.clamp(0, messages::last_seq(&mut tx, conversation).await?);
        let updated = advance(&mut tx, account, conversation, effective_seq).await?;
        let (read_seq, version) = match updated {
            Some(row) => row,
            None => sqlx::query_as(
                "SELECT read_seq, version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
            )
            .bind(account)
            .bind(conversation)
            .fetch_one(&mut *tx)
            .await?,
        };
        if updated.is_some() {
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let xid = xid.parse()?;
            if let Err(err) = tx.commit().await {
                self.recover_unknown(scope, conversation, xid, vec![account])
                    .await;
                return Err(err.into());
            }
            let _ = self
                .events
                .send(event(xid, account, conversation, parent, read_seq, version));
        } else {
            tx.commit().await?;
        }
        Ok(ServerMessage::ReadStateUpdated {
            request_id,
            conversation_id: conversation,
            read_seq,
            version,
        })
    }
}

pub(super) async fn advance(
    tx: &mut Transaction<'_, Postgres>,
    account: Uuid,
    conversation: Uuid,
    read_seq: i64,
) -> Result<Option<(i64, i64)>> {
    Ok(sqlx::query_as(
        "INSERT INTO read_states (account_id, conversation_id, read_seq) VALUES ($1,$2,$3)
             ON CONFLICT (account_id, conversation_id) DO UPDATE
             SET read_seq = GREATEST(read_states.read_seq, EXCLUDED.read_seq),
                 version = nextval('entity_version_seq')
             WHERE read_states.read_seq < EXCLUDED.read_seq
             RETURNING read_seq, version",
    )
    .bind(account)
    .bind(conversation)
    .bind(read_seq)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(super) fn event(
    xid: u64,
    account: Uuid,
    conversation: Uuid,
    parent: Uuid,
    read_seq: i64,
    version: i64,
) -> BusEvent {
    BusEvent {
        xid,
        audience: vec![account],
        routing: Audience::ReadState {
            conversation,
            access: parent,
            owner: account,
        },
        message: json!({
            "type": "event",
            "kind": "read_state_upserted",
            "entity": {"type": "read_state", "key": {"account_id": account, "conversation_id": conversation}},
            "version": version,
            "data": ReadState { conversation_id: conversation, read_seq, version },
        }),
    }
}
