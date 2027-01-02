use super::*;
use crate::chat::{access::ScopeKey, snapshot::Audience};
use chat_core::v2::{Conversation, ErrorCode};

#[derive(sqlx::FromRow)]
struct ConversationState {
    kind: String,
    community_id: Option<Uuid>,
    parent_id: Option<Uuid>,
    archived: bool,
    created_by_account_id: Option<Uuid>,
}

enum ConversationLock {
    Read,
    Share,
    Update,
}

async fn conversation_state(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    lock: ConversationLock,
) -> sqlx::Result<Option<ConversationState>> {
    let query = match lock {
        ConversationLock::Update => {
            "SELECT kind,community_id,parent_id,archived_at IS NOT NULL AS archived,created_by_account_id FROM conversations WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"
        }
        ConversationLock::Share => {
            "SELECT kind,community_id,parent_id,archived_at IS NOT NULL AS archived,created_by_account_id FROM conversations WHERE id=$1 AND deleted_at IS NULL FOR SHARE"
        }
        ConversationLock::Read => {
            "SELECT kind,community_id,parent_id,archived_at IS NOT NULL AS archived,created_by_account_id FROM conversations WHERE id=$1 AND deleted_at IS NULL"
        }
    };
    sqlx::query_as(query)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
}

fn valid_emoji(emoji: &str) -> bool {
    use unicode_properties::UnicodeEmoji;
    use unicode_segmentation::UnicodeSegmentation;
    !emoji.is_empty()
        && emoji.len() <= 64
        && emoji.graphemes(true).count() == 1
        && emoji.chars().all(|ch| {
            ch.is_emoji_char_or_emoji_component()
                || ch == '\u{200d}'
                || ch == '\u{fe0f}'
                || ch == '\u{20e3}'
        })
        && emoji
            .chars()
            .any(|ch| ch.is_emoji_char() && !ch.is_ascii() || ch == '\u{20e3}')
}

fn can_moderate(policy: &store::PolicyAccess, parent: Uuid) -> bool {
    policy
        .channel_permissions
        .get(&parent)
        .is_some_and(|mask| mask & crate::rbac::MODERATE_MESSAGES != 0)
}

struct Mutation {
    conversation: Uuid,
    response: ServerMessage,
    event: Option<Value>,
    cache: CacheChange,
}

enum CacheChange {
    None,
    Edit(chat_core::v2::Message),
    Delete(chat_core::v2::Message),
}

fn event(kind: &str, conversation: Uuid, version: i64, data: Value) -> Value {
    json!({"type":"event","kind":kind,"entity":{"type":"conversation","key":conversation},"version":version,"data":data})
}

fn conversation_mutation(
    request_id: Uuid,
    conversation: Conversation,
    created: bool,
    changed: bool,
) -> Mutation {
    let id = conversation.id;
    let event = changed.then(|| {
        event(
            "conversation_upserted",
            id,
            conversation.version,
            json!(conversation),
        )
    });
    let response = if created {
        ServerMessage::ThreadCreated {
            request_id,
            conversation,
        }
    } else {
        ServerMessage::ThreadUpdated {
            request_id,
            conversation,
        }
    };
    Mutation {
        conversation: id,
        response,
        event,
        cache: CacheChange::None,
    }
}

async fn create_thread(
    tx: &mut Transaction<'_, Postgres>,
    account: Uuid,
    parent: Uuid,
    community: Option<Uuid>,
    parent_message: Uuid,
    name: &str,
    request_id: Uuid,
) -> Result<Option<Mutation>> {
    if !messages::message_active_in_conversation(tx, parent, parent_message).await? {
        return Ok(None);
    }
    let id = Uuid::now_v7();
    let version = sqlx::query_scalar("INSERT INTO conversations (id,kind,community_id,parent_id,parent_message_id,name,created_by_account_id) VALUES ($1,'thread',$2,$3,$4,$5,$6) RETURNING version")
        .bind(id).bind(community).bind(parent).bind(parent_message).bind(name).bind(account)
        .fetch_one(&mut **tx).await?;
    Ok(Some(conversation_mutation(
        request_id,
        Conversation {
            id,
            kind: "thread".into(),
            community_id: community,
            parent_id: Some(parent),
            parent_message_id: Some(parent_message),
            created_by_account_id: Some(account),
            name: Some(name.into()),
            category_id: None,
            position: 0,
            access_mode: String::new(),
            archived_at: None,
            description: String::new(),
            version,
            last_seq: 0,
        },
        true,
        true,
    )))
}

impl RequestLayer {
    pub(in crate::chat) async fn handle_thread_or_message_edit(
        &self,
        _registry: crate::chat::access::AccessRegistry,
        account: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let layer = self.clone();
        tokio::spawn(async move { layer.execute_thread_message(account, request).await }).await?
    }

    async fn execute_thread_message(
        &self,
        account: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let request_id = mutation_request_id(&request)?;
        let reject = |code| Ok(RequestOutcome::Rejected { request_id, code });
        let target = match &request {
            ClientMessage::CreateThread {
                parent_conversation_id,
                name,
                ..
            } if store::valid_name(name.trim()) => *parent_conversation_id,
            ClientMessage::EditMessage {
                conversation_id,
                body,
                ..
            } if chat_core::valid_body(body) => *conversation_id,
            ClientMessage::SetReaction {
                conversation_id,
                emoji,
                ..
            } if valid_emoji(emoji) => *conversation_id,
            ClientMessage::SetReaction { .. } => return reject(ErrorCode::BadRequest),
            ClientMessage::SetPin {
                conversation_id, ..
            }
            | ClientMessage::ArchiveThread {
                conversation_id, ..
            }
            | ClientMessage::DeleteMessage {
                conversation_id, ..
            } => *conversation_id,
            ClientMessage::CreateThread { .. } | ClientMessage::EditMessage { .. } => {
                return reject(ErrorCode::BadRequest);
            }
            _ => return Ok(RequestOutcome::NotImplemented { request_id }),
        };
        let mut payload = serde_json::to_value(&request)?;
        payload.as_object_mut().unwrap().remove("request_id");
        let hash = Sha256::digest(serde_json::to_vec(&payload)?);
        let mut tx = self.pool.begin().await?;
        configure_transaction(&mut tx).await?;
        let stored = reserve(&mut tx, account, request_id, hash.as_slice()).await?;
        if stored
            .as_ref()
            .is_some_and(|(stored_hash, _)| stored_hash != hash.as_slice())
        {
            tx.rollback().await?;
            return Ok(RequestOutcome::Conflict { request_id });
        }
        sqlx::query("SET LOCAL lock_timeout = '4s'")
            .execute(&mut *tx)
            .await?;
        let Some(initial) = conversation_state(&mut tx, target, ConversationLock::Read).await?
        else {
            return reject(ErrorCode::Forbidden);
        };
        let access = initial.parent_id.unwrap_or(target);
        let scope = initial
            .community_id
            .map_or(ScopeKey::Conversation(access), ScopeKey::Community);
        super::super::access::lock_scope(&mut tx, scope.clone()).await?;
        // Parent precedes child; the scope serializes policy and message mutations.
        let Some(parent) = conversation_state(&mut tx, access, ConversationLock::Share).await?
        else {
            return reject(ErrorCode::Forbidden);
        };
        let state = if access == target {
            None
        } else {
            let Some(child) = conversation_state(
                &mut tx,
                target,
                if matches!(request, ClientMessage::ArchiveThread { .. }) {
                    ConversationLock::Update
                } else {
                    ConversationLock::Share
                },
            )
            .await?
            else {
                return reject(ErrorCode::Forbidden);
            };
            Some(child)
        };
        let current = state.as_ref().unwrap_or(&parent);
        let policy = store::policy_access(&mut *tx, account).await?;
        if !policy.visible(access) {
            return reject(ErrorCode::Forbidden);
        }
        if let Some((_, stored)) = stored {
            if let Some(stored_target) = Target::stored(&stored, request_id)
                && stored_target.visible(&policy)
            {
                return Ok(RequestOutcome::Duplicate {
                    request_id,
                    response: stored["response"].clone(),
                });
            }
            return reject(ErrorCode::Forbidden);
        }
        let mutation = match request {
            ClientMessage::CreateThread {
                parent_message_id,
                name,
                ..
            } => {
                if current.kind == "thread" {
                    return reject(ErrorCode::BadRequest);
                }
                if parent.archived || !policy.can_send(access) {
                    return reject(ErrorCode::Forbidden);
                }
                match create_thread(
                    &mut tx,
                    account,
                    access,
                    parent.community_id,
                    parent_message_id,
                    name.trim(),
                    request_id,
                )
                .await
                {
                    Ok(Some(mutation)) => mutation,
                    Ok(None) => return reject(ErrorCode::NotFound),
                    Err(error)
                        if error
                            .downcast_ref::<sqlx::Error>()
                            .and_then(sqlx::Error::as_database_error)
                            .is_some_and(|db| {
                                db.code().as_deref() == Some("23505")
                                    && db.constraint()
                                        == Some("conversations_active_thread_message")
                            }) =>
                    {
                        return reject(ErrorCode::Conflict);
                    }
                    Err(error) => return Err(error),
                }
            }
            ClientMessage::ArchiveThread { archived, .. } => {
                if current.kind != "thread" {
                    return reject(ErrorCode::BadRequest);
                }
                if (parent.kind == "channel"
                    && current.created_by_account_id != Some(account)
                    && !can_moderate(&policy, access))
                    || (!archived && parent.archived)
                {
                    return reject(ErrorCode::Forbidden);
                }
                // update_conversation takes FOR UPDATE and preserves the version on no-ops.
                let mut change = store::update_conversation(
                    &mut tx,
                    target,
                    &store::ConversationPatch {
                        archived: Some(archived),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|error| anyhow::anyhow!("thread archive: {error:?}"))?
                .ok_or_else(|| anyhow::anyhow!("locked thread disappeared"))?;
                change.conversation.access_mode.clear();
                conversation_mutation(request_id, change.conversation, false, change.changed)
            }
            ClientMessage::SetReaction { .. } | ClientMessage::SetPin { .. } => {
                if parent.archived || current.archived || !policy.can_send(access) {
                    return reject(ErrorCode::Forbidden);
                }
                let (message_id, reaction, pin) = match &request {
                    ClientMessage::SetReaction {
                        message_id,
                        emoji,
                        enabled,
                        ..
                    } => (*message_id, Some((emoji.as_str(), *enabled)), None),
                    ClientMessage::SetPin {
                        message_id,
                        enabled,
                        ..
                    } => {
                        if parent.kind == "channel" && !can_moderate(&policy, access) {
                            return reject(ErrorCode::Forbidden);
                        }
                        (*message_id, None, Some(*enabled))
                    }
                    _ => unreachable!(),
                };
                let Some((message, changed)) =
                    messages::update_rich(&mut tx, target, message_id, account, reaction, pin)
                        .await?
                else {
                    return reject(ErrorCode::BadRequest);
                };
                Mutation {
                    conversation: target,
                    response: ServerMessage::MessageRichUpdated {
                        request_id,
                        message: message.clone(),
                    },
                    event: changed
                        .then(|| event("message_updated", target, message.version, json!(message))),
                    cache: if changed {
                        CacheChange::Edit(message)
                    } else {
                        CacheChange::None
                    },
                }
            }
            ClientMessage::EditMessage {
                message_id, body, ..
            } => {
                if parent.archived || current.archived {
                    return reject(ErrorCode::Forbidden);
                }
                let (message, changed) =
                    match messages::edit_v2(&mut tx, target, message_id, account, &body).await? {
                        messages::EditOutcome::NotFound => return reject(ErrorCode::NotFound),
                        messages::EditOutcome::Forbidden => return reject(ErrorCode::Forbidden),
                        messages::EditOutcome::Unchanged(message) => (message, false),
                        messages::EditOutcome::Updated(message) => (message, true),
                    };
                let response = ServerMessage::MessageUpdated {
                    request_id,
                    conversation_id: target,
                    message_id,
                    seq: message.seq,
                    body,
                    // The existing response schema requires a timestamp even for a pristine no-op.
                    edited_at: message.edited_at.clone().unwrap_or_default(),
                    version: message.version,
                };
                Mutation {
                    conversation: target,
                    response,
                    event: changed
                        .then(|| event("message_updated", target, message.version, json!(message))),
                    cache: if changed {
                        CacheChange::Edit(message)
                    } else {
                        CacheChange::None
                    },
                }
            }
            ClientMessage::DeleteMessage { message_id, .. } => {
                let (seq, deleted_at, version, cache) = match messages::delete_v2(
                    &mut tx,
                    target,
                    message_id,
                    account,
                    parent.kind == "channel" && can_moderate(&policy, access),
                )
                .await?
                {
                    messages::DeleteOutcome::NotFound => return reject(ErrorCode::NotFound),
                    messages::DeleteOutcome::Forbidden => return reject(ErrorCode::Forbidden),
                    messages::DeleteOutcome::AlreadyDeleted {
                        seq,
                        deleted_at,
                        version,
                    } => (seq, deleted_at, version, CacheChange::None),
                    messages::DeleteOutcome::Deleted(message) => (
                        message.seq,
                        message.deleted_at.clone().expect("deleted timestamp"),
                        message.version,
                        CacheChange::Delete(message),
                    ),
                };
                Mutation {
                    conversation: target,
                    response: ServerMessage::MessageDeleted {
                        request_id,
                        conversation_id: target,
                        message_id,
                        seq,
                        deleted_at: deleted_at.clone(),
                        version,
                    },
                    event: matches!(cache, CacheChange::Delete(_)).then(|| event(
                        "message_deleted",
                        target,
                        version,
                        json!({"conversation_id":target,"message_id":message_id,"seq":seq,"deleted_at":deleted_at,"version":version}),
                    )),
                    cache,
                }
            }
            _ => unreachable!(),
        };
        let mentions = match &mutation.cache {
            CacheChange::Edit(message)
                if matches!(&mutation.response, ServerMessage::MessageUpdated { .. }) =>
            {
                let recipients =
                    super::mentions::resolve(&mut tx, &self.registry, access, message).await?;
                Some((message.message_id, message.seq, recipients))
            }
            CacheChange::Delete(message) => {
                sqlx::query("DELETE FROM message_mentions WHERE message_id=$1")
                    .bind(message.message_id)
                    .execute(&mut *tx)
                    .await?;
                None
            }
            _ => None,
        };
        let response = serde_json::to_value(&mutation.response)?;
        let envelope = json!({"conversation_id":mutation.conversation,"access_conversation_id":access,"response":response});
        sqlx::query("UPDATE request_dedup SET response=$3 WHERE account_id=$1 AND request_id=$2")
            .bind(account)
            .bind(request_id)
            .bind(envelope)
            .execute(&mut *tx)
            .await?;
        let audience = store::audience(&mut tx, access).await?;
        let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *tx)
            .await?;
        let xid = xid.parse()?;
        match mutation.cache {
            CacheChange::None => {}
            CacheChange::Edit(message) => {
                self.cache.apply_edit(target, &message);
                self.cache.insert_messages(target, vec![message]);
            }
            CacheChange::Delete(message) => {
                self.cache.apply_delete(
                    target,
                    message.message_id,
                    message.seq,
                    message.deleted_at.as_deref().expect("deleted timestamp"),
                    message.version,
                );
                self.cache.insert_messages(target, vec![message]);
            }
        }
        if let Err(error) = tx.commit().await {
            self.recover_unknown(scope, mutation.conversation, xid, audience)
                .await;
            return Err(error.into());
        }
        if let Some(message) = mutation.event {
            let _ = self.events.send(BusEvent {
                xid,
                routing: Audience::Conversation {
                    entity: mutation.conversation,
                    access,
                },
                audience,
                message,
            });
        }
        if let Some((message, seq, recipients)) = mentions {
            super::mentions::publish(&self.events, xid, target, access, message, seq, recipients);
        }
        Ok(RequestOutcome::Inserted {
            request_id,
            response,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::test_support::{
        Slice2Client, activate_fixture_owner, chat, mutation_reply, wt_ticket,
    };

    async fn request(client: &mut Slice2Client, mut payload: Value, expected: &str) -> Value {
        if payload["request_id"].is_null() {
            payload["request_id"] = json!(Uuid::now_v7());
        }
        let reply = mutation_reply(client, payload).await;
        if matches!(
            expected,
            "forbidden" | "conflict" | "bad_request" | "not_found"
        ) {
            assert_eq!(reply["code"], expected, "{reply}");
        } else {
            assert_eq!(reply["type"], expected, "{reply}");
        }
        reply
    }

    async fn connect(chat: &crate::chat::Chat, account: Uuid) -> Slice2Client {
        let (_, ticket) = wt_ticket(chat, account, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, false).await;
        client.finish_snapshot().await;
        client
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_is_fresh_during_edit_and_delete_commit(pool: PgPool) -> Result<()> {
        let community = Uuid::now_v7();
        store::fixture_community(&pool, community, "local").await?;
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        activate_fixture_owner(&pool, community, owner).await;
        let conversation = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO conversations(id,kind,community_id,name) VALUES($1,'channel',$2,'Room')",
        )
        .bind(conversation)
        .bind(community)
        .execute(&pool)
        .await?;
        let chat = chat(pool.clone());
        let mut writer = connect(&chat, owner).await;
        let mut reader = connect(&chat, owner).await;
        let sent = request(
            &mut writer,
            json!({"type":"send_message","conversation_id":conversation,"body":"original"}),
            "ack",
        )
        .await;
        let message_id = sent["message_id"].clone();

        // A deferred trigger blocks COMMIT after the mutation and cache update.
        // The separate history connection must reconcile SQL's old version even
        // when the cache was cold at the start of the mutation.
        sqlx::raw_sql(
            "CREATE FUNCTION pause_message_commit() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN PERFORM pg_advisory_xact_lock(937842); RETURN NEW; END $$;
            CREATE CONSTRAINT TRIGGER pause_message_commit AFTER UPDATE ON messages
            DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pause_message_commit();",
        )
        .execute(&pool)
        .await?;
        for (mutation, response_type, expected, old) in [
            (
                json!({"type":"edit_message","conversation_id":conversation,"message_id":message_id,"body":"edited"}),
                "message_updated",
                "edited",
                "original",
            ),
            (
                json!({"type":"delete_message","conversation_id":conversation,"message_id":message_id}),
                "message_deleted",
                "",
                "edited",
            ),
        ] {
            chat.history_cache.clear(conversation);
            let mut lock = pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(937842)")
                .execute(&mut *lock)
                .await?;
            let mut mutation = mutation;
            mutation["request_id"] = json!(Uuid::now_v7());
            writer.request(mutation).await;

            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let waiting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND objid=937842 AND NOT granted)")
                        .fetch_one(&pool).await?;
                    if waiting { return Ok::<_, sqlx::Error>(()); }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }).await??;
            assert_eq!(
                messages::history_v2(&pool, conversation, None, None, 10).await?[0].body,
                old
            );
            let history = json!({"type":"history","conversation_id":conversation,"limit":10});
            let page = request(&mut reader, history.clone(), "history_page").await;
            assert_eq!(page["messages"][0]["body"], expected);
            assert_eq!(
                page["messages"][0]["deleted_at"].is_string(),
                expected.is_empty()
            );
            lock.commit().await?;
            loop {
                if writer.next().await["type"] == response_type {
                    break;
                }
            }
            let page = request(&mut reader, history, "history_page").await;
            assert_eq!(page["messages"][0]["body"], expected);
            assert_eq!(
                page["messages"][0]["deleted_at"].is_string(),
                expected.is_empty()
            );
        }
        Ok(())
    }

    async fn exercise(pool: PgPool, kind: &str) -> Result<()> {
        let community = Uuid::now_v7();
        store::fixture_community(&pool, community, "local").await?;
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        activate_fixture_owner(&pool, community, owner).await;
        let peer = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        for account in [peer, outsider] {
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Test')")
                .bind(account)
                .execute(&pool)
                .await?;
        }
        let parent = Uuid::now_v7();
        match kind {
            "channel" => {
                sqlx::query("INSERT INTO conversations(id,kind,community_id,name) VALUES($1,'channel',$2,'Room')").bind(parent).bind(community).execute(&pool).await?;
                sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
                    .bind(community)
                    .bind(peer)
                    .execute(&pool)
                    .await?;
                sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind='user' ON CONFLICT DO NOTHING").bind(community).bind(peer).execute(&pool).await?;
            }
            "dm" => {
                sqlx::query(
                    "INSERT INTO conversations(id,kind,dm_pair_a,dm_pair_b) VALUES($1,'dm',$2,$3)",
                )
                .bind(parent)
                .bind(owner.min(peer))
                .bind(owner.max(peer))
                .execute(&pool)
                .await?;
            }
            _ => {
                sqlx::query("INSERT INTO conversations(id,kind) VALUES($1,'group_dm')")
                    .bind(parent)
                    .execute(&pool)
                    .await?;
            }
        }
        if kind != "channel" {
            for account in [owner, peer] {
                sqlx::query("INSERT INTO conversation_participants(conversation_id,account_id) VALUES($1,$2)").bind(parent).bind(account).execute(&pool).await?;
            }
        }
        let chat = chat(pool.clone());
        let mut author = connect(&chat, owner).await;
        let mut other = connect(&chat, peer).await;
        let mut stranger = connect(&chat, outsider).await;
        let epoch = chat.access.get_or_create(owner).read().await?.epoch;
        let sent = request(
            &mut author,
            json!({"type":"send_message","conversation_id":parent,"body":"parent"}),
            "ack",
        )
        .await;
        let message = &sent["message_id"];
        let create_id = Uuid::now_v7();
        let create = json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":message,"name":"Thread","request_id":create_id});
        request(&mut stranger, create.clone(), "forbidden").await;
        let thread =
            request(&mut author, create.clone(), "thread_created").await["conversation"]["id"]
                .clone();
        assert_eq!(chat.access.get_or_create(owner).read().await?.epoch, epoch);
        loop {
            let frame = other.next().await;
            assert_ne!(frame["kind"], "resync_required");
            assert_ne!(frame["type"], "snapshot_begin");
            if frame["kind"] == "conversation_upserted" {
                assert_eq!(frame["entity"]["key"], thread);
                assert_eq!(frame["data"]["parent_id"], json!(parent));
                assert_eq!(frame["data"]["created_by_account_id"], json!(owner));
                break;
            }
        }
        assert_eq!(
            request(&mut author, create.clone(), "thread_created").await["conversation"]["id"],
            thread
        );
        let mut duplicate = create.clone();
        duplicate["request_id"] = json!(Uuid::now_v7());
        request(&mut author, duplicate, "conflict").await;
        request(&mut author, json!({"type":"create_thread","parent_conversation_id":thread,"parent_message_id":message,"name":"Nested"}), "bad_request").await;
        request(&mut stranger, json!({"type":"create_thread","parent_conversation_id":thread,"parent_message_id":message,"name":"Nested"}), "forbidden").await;
        let sent = request(
            &mut author,
            json!({"type":"send_message","conversation_id":thread,"body":"reply"}),
            "ack",
        )
        .await;
        let reply_id = &sent["message_id"];
        let history = json!({"type":"history","conversation_id":thread,"after_seq":0,"limit":10});
        let before = request(&mut author, history.clone(), "history_page").await;
        let old = &before["messages"][0];
        let pristine = request(&mut author, json!({"type":"edit_message","conversation_id":thread,"message_id":reply_id,"body":"reply"}), "message_updated").await;
        assert_eq!(pristine["version"], old["version"]);
        assert!(
            request(&mut author, history.clone(), "history_page").await["messages"][0]["edited_at"]
                .is_null()
        );
        let peer_send_id = Uuid::now_v7();
        let peer_send = json!({"type":"send_message","conversation_id":thread,"body":"peer reply","request_id":peer_send_id});
        let peer_message =
            request(&mut other, peer_send.clone(), "ack").await["message_id"].clone();
        assert_eq!(
            request(&mut other, peer_send.clone(), "ack").await["message_id"],
            peer_message
        );
        request(&mut author, json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":Uuid::now_v7(),"name":"Missing"}), "not_found").await;
        let edit = json!({"type":"edit_message","conversation_id":thread,"message_id":reply_id,"body":"updated"});
        request(&mut other, edit.clone(), "forbidden").await;
        let updated = request(&mut author, edit.clone(), "message_updated").await;
        assert!(updated["version"].as_i64() > old["version"].as_i64());
        assert_eq!(
            request(&mut author, edit, "message_updated").await["version"],
            updated["version"]
        );
        let mut stale = vec![serde_json::from_value(old.clone())?];
        let thread_id: Uuid = serde_json::from_value(thread.clone())?;
        chat.history_cache.reconcile_page(thread_id, &mut stale);
        assert_eq!(stale[0].body, "updated");
        if kind == "channel" {
            request(
                &mut author,
                json!({"type":"update_channel","conversation_id":parent,"archived":true}),
                "channel_updated",
            )
            .await;
            request(&mut author, json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":message,"name":"Archived"}), "forbidden").await;
            request(
                &mut author,
                json!({"type":"archive_thread","conversation_id":thread,"archived":false}),
                "forbidden",
            )
            .await;
        }
        if kind == "dm" {
            let race_message = request(
                &mut author,
                json!({"type":"send_message","conversation_id":parent,"body":"race"}),
                "ack",
            )
            .await["message_id"]
                .clone();
            let mut second_device = connect(&chat, owner).await;
            let edit = json!({"type":"edit_message","request_id":Uuid::now_v7(),"conversation_id":parent,"message_id":race_message,"body":"raced edit"});
            let delete = json!({"type":"delete_message","request_id":Uuid::now_v7(),"conversation_id":parent,"message_id":race_message});
            let (edited, deleted) = tokio::join!(
                mutation_reply(&mut author, edit),
                mutation_reply(&mut second_device, delete),
            );
            assert_eq!(deleted["type"], "message_deleted");
            if edited["type"] == "message_updated" {
                assert!(edited["version"].as_i64() < deleted["version"].as_i64());
            } else {
                assert_eq!(edited["code"], "not_found");
            }
            request(&mut author, json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":race_message,"name":"Deleted parent"}), "not_found").await;
        }
        let archive = json!({"type":"archive_thread","conversation_id":thread,"archived":true});
        if kind == "channel" {
            request(&mut other, archive.clone(), "forbidden").await;
        } else {
            request(&mut other, archive.clone(), "thread_updated").await;
        }
        request(&mut author, archive, "thread_updated").await;
        request(
            &mut author,
            json!({"type":"send_message","conversation_id":thread,"body":"blocked"}),
            "forbidden",
        )
        .await;
        request(&mut author, json!({"type":"edit_message","conversation_id":thread,"message_id":reply_id,"body":"blocked"}), "forbidden").await;
        assert_eq!(
            request(&mut author, history.clone(), "history_page").await["messages"][0]["body"],
            "updated"
        );
        let deletion =
            json!({"type":"delete_message","conversation_id":thread,"message_id":reply_id});
        request(&mut other, deletion.clone(), "forbidden").await;
        let deleted = request(&mut author, deletion.clone(), "message_deleted").await;
        assert_eq!(
            request(&mut author, deletion, "message_deleted").await["version"],
            deleted["version"]
        );
        let tombstone =
            request(&mut author, history.clone(), "history_page").await["messages"][0].clone();
        assert_eq!(tombstone["body"], "");
        assert_eq!(tombstone["seq"], 1);
        assert_eq!(tombstone["version"], deleted["version"]);
        chat.history_cache.reconcile_page(thread_id, &mut stale);
        assert!(stale[0].body.is_empty());
        let peer_deletion =
            json!({"type":"delete_message","conversation_id":thread,"message_id":peer_message});
        if kind == "channel" {
            request(&mut author, peer_deletion, "message_deleted").await;
        } else {
            request(&mut author, peer_deletion.clone(), "forbidden").await;
            request(&mut other, peer_deletion, "message_deleted").await;
        }
        request(
            &mut author,
            json!({"type":"delete_message","conversation_id":parent,"message_id":message}),
            "message_deleted",
        )
        .await;
        request(&mut author, history.clone(), "history_page").await;
        request(&mut stranger, history.clone(), "forbidden").await;
        if kind == "channel" {
            request(
                &mut author,
                json!({"type":"update_channel","conversation_id":parent,"access_mode":"scoped"}),
                "channel_updated",
            )
            .await;
        } else if kind == "group_dm" {
            request(
                &mut other,
                json!({"type":"leave_group_dm","conversation_id":parent}),
                "group_dm_left",
            )
            .await;
        }
        if kind != "dm" {
            request(&mut other, history, "forbidden").await;
            request(&mut other, peer_send, "forbidden").await;
            let status = request(
                &mut other,
                json!({"type":"request_status","request_ids":[peer_send_id]}),
                "request_status",
            )
            .await;
            assert_eq!(status["results"][0]["status"], "forbidden");
        }
        if kind == "group_dm" {
            request(
                &mut author,
                json!({"type":"archive_thread","conversation_id":thread,"archived":false}),
                "thread_updated",
            )
            .await;
            let private_message = request(
                &mut author,
                json!({"type":"send_message","conversation_id":thread,"body":"after leave"}),
                "ack",
            )
            .await["message_id"]
                .clone();
            request(&mut author, json!({"type":"edit_message","conversation_id":thread,"message_id":private_message,"body":"private edit"}), "message_updated").await;
            request(&mut author, json!({"type":"delete_message","conversation_id":thread,"message_id":private_message}), "message_deleted").await;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(200);
            while let Ok(frame) = tokio::time::timeout_at(deadline, other.next()).await {
                assert_ne!(
                    frame["data"]["message_id"], private_message,
                    "revoked participant received a live event"
                );
            }
        }
        let status = request(
            &mut author,
            json!({"type":"request_status","request_ids":[create_id]}),
            "request_status",
        )
        .await;
        assert_eq!(status["results"][0]["status"], "completed");
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn channel_thread_mutations(pool: PgPool) -> Result<()> {
        exercise(pool, "channel").await
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn dm_thread_mutations(pool: PgPool) -> Result<()> {
        exercise(pool, "dm").await
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn group_dm_thread_mutations(pool: PgPool) -> Result<()> {
        exercise(pool, "group_dm").await
    }
}
