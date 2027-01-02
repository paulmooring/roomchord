use super::*;
use crate::chat::{
    access::{AccessBarrier, AccessRegistry, Completion, ScopeKey},
    snapshot::Audience,
};
use chat_core::v2::{AccountTarget, Conversation, ErrorCode, Participant, User};

type DmResult<T> = std::result::Result<T, Failure>;

enum Failure {
    Rejected(ErrorCode),
    RateLimited(u64),
    Internal(anyhow::Error),
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<store::MutationError> for Failure {
    fn from(error: store::MutationError) -> Self {
        match error {
            store::MutationError::Conflict => Self::Rejected(ErrorCode::Conflict),
            store::MutationError::NotFound => Self::Rejected(ErrorCode::NotFound),
            store::MutationError::Forbidden => Self::Rejected(ErrorCode::Forbidden),
            store::MutationError::Invalid => Self::Rejected(ErrorCode::BadRequest),
            store::MutationError::Database(error) => error.into(),
        }
    }
}

struct Mutation {
    response: ServerMessage,
    conversation: Uuid,
    audience: Vec<Uuid>,
    scope: Option<ScopeKey>,
    events: Vec<(Audience, Value)>,
    clear_cache: Vec<Uuid>,
}

impl Mutation {
    fn new(response: ServerMessage, conversation: Uuid, audience: Vec<Uuid>) -> Self {
        Self {
            response,
            conversation,
            audience,
            scope: None,
            events: Vec::new(),
            clear_cache: Vec::new(),
        }
    }

    fn event(
        &mut self,
        routing: Audience,
        kind: &str,
        entity: &str,
        key: Value,
        version: i64,
        data: Value,
    ) {
        self.events.push((
            routing,
            json!({
                "type": "event", "kind": kind,
                "entity": {"type": entity, "key": key}, "version": version, "data": data
            }),
        ));
    }

    fn conversation_event(&mut self, conversation: &Conversation) {
        self.event(
            Audience::Conversation {
                entity: conversation.id,
                access: self.conversation,
            },
            "conversation_upserted",
            "conversation",
            json!(conversation.id),
            conversation.version,
            json!(conversation),
        );
    }

    fn participant_event(&mut self, participant: &Participant, removed: bool) {
        self.event(
            Audience::Conversation {
                entity: self.conversation,
                access: self.conversation,
            },
            if removed {
                "participant_removed"
            } else {
                "participant_upserted"
            },
            "participant",
            json!({"conversation_id":self.conversation,"account_id":participant.account_id}),
            participant.version,
            if removed {
                json!({})
            } else {
                json!(participant)
            },
        );
    }

    fn user_event(&mut self, user: &User) {
        self.event(
            Audience::User(user.account_id),
            "user_upserted",
            "user",
            json!(user.account_id),
            user.version,
            json!(user),
        );
    }

    fn removed_conversation(&mut self, id: Uuid, version: i64) {
        self.event(
            Audience::Conversation {
                entity: id,
                access: self.conversation,
            },
            "conversation_removed",
            "conversation",
            json!(id),
            version,
            json!({}),
        );
        self.clear_cache.push(id);
    }
}

fn validate_name(name: Option<&str>) -> DmResult<()> {
    if name.is_some_and(|name| !store::valid_name(name)) {
        return Err(Failure::Rejected(ErrorCode::BadRequest));
    }
    Ok(())
}

async fn resolve_target(
    tx: &mut Transaction<'_, Postgres>,
    target: &AccountTarget,
) -> DmResult<Uuid> {
    let id = if let Some(id) = target.account_id {
        sqlx::query_scalar("SELECT id FROM accounts WHERE id=$1 AND deleted_at IS NULL")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
    } else {
        let username =
            crate::auth::normalize_username(target.username.as_deref().unwrap_or_default())
                .map_err(|_| Failure::Rejected(ErrorCode::NotFound))?;
        sqlx::query_scalar("SELECT id FROM accounts WHERE username_lower=$1 AND deleted_at IS NULL")
            .bind(username)
            .fetch_optional(&mut **tx)
            .await?
    };
    id.ok_or(Failure::Rejected(ErrorCode::NotFound))
}

async fn lock_accounts(tx: &mut Transaction<'_, Postgres>, ids: &[Uuid]) -> DmResult<Vec<User>> {
    let rows: Vec<(Uuid, String, i64, bool)> = sqlx::query_as(
        "SELECT id,display_name,version,deleted_at IS NULL FROM accounts WHERE id=ANY($1) ORDER BY id FOR NO KEY UPDATE"
    ).bind(ids).fetch_all(&mut **tx).await?;
    Ok(rows
        .into_iter()
        .filter(|row| row.3)
        .map(|(account_id, display_name, version, _)| User {
            account_id,
            display_name,
            version,
        })
        .collect())
}

async fn read_conversation(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> DmResult<Conversation> {
    let (kind, name, version, last_seq): (String, Option<String>, i64, i64) = sqlx::query_as(
        "SELECT c.kind,c.name,c.version,coalesce(s.last_sequence,0) FROM conversations c
         LEFT JOIN message_sequences s ON s.conversation_id=c.id WHERE c.id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Conversation {
        id,
        kind,
        name,
        version,
        last_seq,
        community_id: None,
        parent_id: None,
        category_id: None,
        parent_message_id: None,
        created_by_account_id: None,
        position: 0,
        access_mode: String::new(),
        archived_at: None,
        description: String::new(),
    })
}

async fn lock_group(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    actor: Uuid,
) -> DmResult<Vec<(Uuid, bool)>> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM conversations WHERE id=$1 AND kind='group_dm' AND deleted_at IS NULL FOR NO KEY UPDATE"
    ).bind(id).fetch_optional(&mut **tx).await?;
    if found.is_none() {
        return Err(Failure::Rejected(ErrorCode::Forbidden));
    }
    let participants: Vec<(Uuid,bool)> = sqlx::query_as(
        "SELECT account_id,deleted_at IS NULL FROM conversation_participants WHERE conversation_id=$1 ORDER BY account_id FOR UPDATE"
    ).bind(id).fetch_all(&mut **tx).await?;
    if !participants.contains(&(actor, true)) {
        return Err(Failure::Rejected(ErrorCode::Forbidden));
    }
    Ok(participants)
}

async fn create_dm(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    request_id: Uuid,
    target: &AccountTarget,
) -> DmResult<Mutation> {
    let target = resolve_target(tx, target).await?;
    if actor == target {
        return Err(Failure::Rejected(ErrorCode::BadRequest));
    }
    let ids = vec![actor.min(target), actor.max(target)];
    let users = lock_accounts(tx, &ids).await?;
    if users.len() != ids.len() {
        return Err(Failure::Rejected(ErrorCode::NotFound));
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM conversations WHERE kind='dm' AND dm_pair_a=$1 AND dm_pair_b=$2 AND deleted_at IS NULL"
    ).bind(ids[0]).bind(ids[1]).fetch_optional(&mut **tx).await?;
    if let Some(id) = existing {
        let conversation = read_conversation(tx, id).await?;
        return Ok(Mutation::new(
            ServerMessage::DmReady {
                request_id,
                conversation,
            },
            id,
            ids,
        ));
    }
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO conversations(id,kind,dm_pair_a,dm_pair_b,created_by_account_id) VALUES($1,'dm',$2,$3,$4)")
        .bind(id).bind(ids[0]).bind(ids[1]).bind(actor).execute(&mut **tx).await?;
    let conversation = read_conversation(tx, id).await?;
    let mut mutation = Mutation::new(
        ServerMessage::DmReady {
            request_id,
            conversation,
        },
        id,
        ids.clone(),
    );
    finish_creation(tx, &mut mutation, users).await?;
    Ok(mutation)
}

async fn create_group_dm(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    request_id: Uuid,
    name: Option<&str>,
    members: &[AccountTarget],
) -> DmResult<Mutation> {
    let mut ids = vec![actor];
    for target in members {
        ids.push(resolve_target(tx, target).await?);
    }
    ids.sort_unstable();
    if ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Failure::Rejected(ErrorCode::BadRequest));
    }
    let users = lock_accounts(tx, &ids).await?;
    if users.len() != ids.len() {
        return Err(Failure::Rejected(ErrorCode::NotFound));
    }
    let mut conversation = store::create_conversation(
        tx,
        None,
        "group_dm",
        name,
        None,
        0,
        "community",
        Some(actor),
    )
    .await?;
    conversation.access_mode.clear();
    let id = conversation.id;
    let mut mutation = Mutation::new(
        ServerMessage::GroupDmCreated {
            request_id,
            conversation,
        },
        id,
        ids,
    );
    finish_creation(tx, &mut mutation, users).await?;
    Ok(mutation)
}

async fn finish_creation(
    tx: &mut Transaction<'_, Postgres>,
    mutation: &mut Mutation,
    users: Vec<User>,
) -> DmResult<()> {
    let conversation = read_conversation(tx, mutation.conversation).await?;
    mutation.conversation_event(&conversation);
    for user in users {
        let participant =
            store::add_conversation_participant(tx, mutation.conversation, user.account_id).await?;
        mutation.participant_event(&participant, false);
        mutation.user_event(&user);
    }
    mutation.scope = Some(ScopeKey::Accounts(mutation.audience.clone()));
    Ok(())
}

async fn update_group_dm(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    request_id: Uuid,
    id: Uuid,
    name: &Option<Option<String>>,
) -> DmResult<Mutation> {
    let participants = lock_group(tx, id, actor).await?;
    if lock_accounts(tx, &[actor]).await?.is_empty() {
        return Err(Failure::Rejected(ErrorCode::Forbidden));
    }
    let current = read_conversation(tx, id).await?;
    let changed = name.as_ref().is_some_and(|name| *name != current.name);
    if changed {
        sqlx::query(
            "UPDATE conversations SET name=$2,version=nextval('entity_version_seq') WHERE id=$1",
        )
        .bind(id)
        .bind(name.as_ref().unwrap())
        .execute(&mut **tx)
        .await?;
    }
    let conversation = read_conversation(tx, id).await?;
    let audience = participants
        .into_iter()
        .filter(|row| row.1)
        .map(|row| row.0)
        .collect();
    let mut mutation = Mutation::new(
        ServerMessage::GroupDmUpdated {
            request_id,
            conversation,
        },
        id,
        audience,
    );
    if changed {
        mutation.conversation_event(&read_conversation(tx, id).await?);
    }
    Ok(mutation)
}

async fn add_group_dm_member(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    request_id: Uuid,
    id: Uuid,
    target: &AccountTarget,
    cap: usize,
) -> DmResult<Mutation> {
    let participants = lock_group(tx, id, actor).await?;
    let target = resolve_target(tx, target).await?;
    let mut audience: Vec<_> = participants
        .iter()
        .filter(|row| row.1)
        .map(|row| row.0)
        .collect();
    audience.push(target);
    audience.sort_unstable();
    audience.dedup();
    let users = lock_accounts(tx, &audience).await?;
    if !users.iter().any(|user| user.account_id == actor) {
        return Err(Failure::Rejected(ErrorCode::Forbidden));
    }
    let user = users
        .iter()
        .find(|user| user.account_id == target)
        .ok_or(Failure::Rejected(ErrorCode::NotFound))?;
    let conversation = read_conversation(tx, id).await?;
    let mut mutation = Mutation::new(
        ServerMessage::GroupDmMemberAdded {
            request_id,
            conversation,
        },
        id,
        audience,
    );
    if participants.contains(&(target, true)) {
        return Ok(mutation);
    }
    if users.len() > cap {
        return Err(Failure::Rejected(ErrorCode::Conflict));
    }
    let participant = store::add_conversation_participant(tx, id, target).await?;
    mutation.participant_event(&participant, false);
    mutation.user_event(user);
    mutation.scope = Some(ScopeKey::Conversation(id));
    Ok(mutation)
}

async fn leave_group_dm(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    request_id: Uuid,
    id: Uuid,
) -> DmResult<Mutation> {
    let participants = lock_group(tx, id, actor).await?;
    let audience: Vec<_> = participants.iter().map(|row| row.0).collect();
    // Lock child threads before account rows, even if the group survives.
    sqlx::query("SELECT id FROM conversations WHERE parent_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE")
        .bind(id).fetch_all(&mut **tx).await?;
    let users = lock_accounts(tx, &audience).await?;
    if !users.iter().any(|user| user.account_id == actor) {
        return Err(Failure::Rejected(ErrorCode::Forbidden));
    }
    let mut mutation = Mutation::new(
        ServerMessage::GroupDmLeft {
            request_id,
            conversation_id: id,
        },
        id,
        audience,
    );
    let participant = store::remove_conversation_participant(tx, id, actor)
        .await?
        .ok_or(Failure::Rejected(ErrorCode::Forbidden))?;
    mutation.participant_event(&participant, true);
    if !participants.iter().any(|(account, active)| {
        *account != actor && *active && users.iter().any(|user| user.account_id == *account)
    }) {
        // The parent and child rows are already locked in DAG order. Avoid
        // upgrading the parent lock after acquiring the account locks.
        let version: i64 = sqlx::query_scalar(
            "UPDATE conversations SET deleted_at=now(),version=nextval('entity_version_seq') WHERE id=$1 RETURNING version",
        ).bind(id).fetch_one(&mut **tx).await?;
        let threads: Vec<(Uuid, i64)> = sqlx::query_as(
            "UPDATE conversations SET deleted_at=now(),version=nextval('entity_version_seq')
             WHERE parent_id=$1 AND deleted_at IS NULL RETURNING id,version",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        for (thread, version) in threads {
            mutation.removed_conversation(thread, version);
        }
        mutation.removed_conversation(id, version);
    }
    mutation.scope = Some(ScopeKey::Conversation(id));
    Ok(mutation)
}

impl RequestLayer {
    pub(in crate::chat) async fn handle_dm(
        &self,
        registry: AccessRegistry,
        account: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let layer = self.clone();
        tokio::spawn(async move { layer.execute_dm(registry, account, request).await }).await?
    }

    fn charge_lookup(&self, actor: Uuid, targets: &[AccountTarget]) -> DmResult<()> {
        let tokens = targets
            .iter()
            .filter(|target| target.username.is_some())
            .count();
        if tokens > 10 || targets.iter().any(|target| !target.is_valid()) {
            return Err(Failure::Rejected(ErrorCode::BadRequest));
        }
        self.direct_lookup
            .check_and_consume(actor, tokens)
            .map_err(Failure::RateLimited)
    }

    async fn apply_dm(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: Uuid,
        request_id: Uuid,
        request: &ClientMessage,
        charged: &mut bool,
    ) -> DmResult<Mutation> {
        let mut charge = |targets: &[AccountTarget]| -> DmResult<()> {
            if !*charged {
                self.charge_lookup(actor, targets)?;
                *charged = true;
            }
            Ok(())
        };
        match request {
            ClientMessage::CreateDm {
                target_account_id,
                username,
                ..
            } => {
                let target = AccountTarget {
                    account_id: *target_account_id,
                    username: username.clone(),
                };
                charge(std::slice::from_ref(&target))?;
                create_dm(tx, actor, request_id, &target).await
            }
            ClientMessage::CreateGroupDm { name, members, .. } => {
                validate_name(name.as_deref())?;
                if members.is_empty() || members.len() >= self.group_dm_max_participants {
                    return Err(Failure::Rejected(ErrorCode::BadRequest));
                }
                charge(members)?;
                create_group_dm(tx, actor, request_id, name.as_deref(), members).await
            }
            ClientMessage::UpdateGroupDm {
                conversation_id,
                name,
                ..
            } => {
                validate_name(name.as_ref().and_then(|name| name.as_deref()))?;
                update_group_dm(tx, actor, request_id, *conversation_id, name).await
            }
            ClientMessage::AddGroupDmMember {
                conversation_id,
                account_id,
                username,
                ..
            } => {
                let target = AccountTarget {
                    account_id: *account_id,
                    username: username.clone(),
                };
                charge(std::slice::from_ref(&target))?;
                add_group_dm_member(
                    tx,
                    actor,
                    request_id,
                    *conversation_id,
                    &target,
                    self.group_dm_max_participants,
                )
                .await
            }
            ClientMessage::LeaveGroupDm {
                conversation_id, ..
            } => leave_group_dm(tx, actor, request_id, *conversation_id).await,
            _ => Err(Failure::Rejected(ErrorCode::BadRequest)),
        }
    }

    async fn execute_dm(
        &self,
        registry: AccessRegistry,
        account: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let request_id = mutation_request_id(&request)?;
        let mut payload = serde_json::to_value(&request)?;
        payload.as_object_mut().unwrap().remove("request_id");
        let hash = Sha256::digest(serde_json::to_vec(&payload)?);
        let mut charged = false;
        for _ in 0..3 {
            let mut connection = self.pool.acquire().await?;
            let mut tx = connection.begin().await?;
            configure_transaction(&mut tx).await?;
            if let Some((stored_hash, stored)) =
                reserve(&mut tx, account, request_id, hash.as_slice()).await?
            {
                let outcome = if stored_hash != hash.as_slice() {
                    RequestOutcome::Conflict { request_id }
                } else if let Some(target) = Target::stored(&stored, request_id)
                    && stored["response"]["type"] != "group_dm_left"
                    && target.visible(&store::policy_access(&mut *tx, account).await?)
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
            let mutation = match self
                .apply_dm(&mut tx, account, request_id, &request, &mut charged)
                .await
            {
                Ok(mutation) => mutation,
                Err(failure) => {
                    tx.rollback().await?;
                    return match failure {
                        Failure::Rejected(code) => {
                            Ok(RequestOutcome::Rejected { request_id, code })
                        }
                        Failure::RateLimited(retry_after_ms) => Ok(RequestOutcome::RateLimited {
                            request_id,
                            retry_after_ms,
                        }),
                        Failure::Internal(error) => Err(error),
                    };
                }
            };
            let response = serde_json::to_value(&mutation.response)?;
            let envelope = json!({"conversation_id":mutation.conversation,"access_conversation_id":mutation.conversation,"response":response});
            sqlx::query(
                "UPDATE request_dedup SET response=$3 WHERE account_id=$1 AND request_id=$2",
            )
            .bind(account)
            .bind(request_id)
            .bind(envelope)
            .execute(&mut *tx)
            .await?;
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let xid = xid.parse()?;
            if let Some(scope) = mutation.scope {
                let mut entries = match registry.lock_affected(mutation.audience.clone()).await? {
                    AccessBarrier::Stale(entry) => {
                        tx.rollback().await?;
                        drop(connection);
                        drop(entry.read().await?);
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
                // Invalidate on either commit outcome; history can reload from SQL.
                let committed = tx.commit().await;
                for &id in &mutation.clear_cache {
                    self.cache.clear_conversation(id);
                }
                committed?;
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
            } else {
                tx.commit().await?;
            }
            drop(connection);
            for (routing, message) in mutation.events {
                let _ = self.events.send(BusEvent {
                    xid,
                    routing,
                    audience: mutation.audience.clone(),
                    message,
                });
            }
            return Ok(RequestOutcome::Inserted {
                request_id,
                response,
            });
        }
        anyhow::bail!("DM access change retry limit exceeded")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::test_support::{Slice2Client, chat, mutation_reply, wt_ticket};

    async fn account(pool: &PgPool, name: &str) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,$2,$2,$2)",
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    async fn connect(chat: &crate::chat::Chat, account: Uuid) -> Slice2Client {
        let (_, ticket) = wt_ticket(chat, account, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, false).await;
        client.finish_snapshot().await;
        client
    }

    async fn request(client: &mut Slice2Client, mut payload: Value, expected: &str) -> Value {
        payload["request_id"] = json!(Uuid::now_v7());
        let reply = mutation_reply(client, payload).await;
        assert!(
            reply["type"] == expected || reply["code"] == expected,
            "{reply}"
        );
        reply
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn dm_pair_and_peer_access(pool: PgPool) {
        let a = account(&pool, "alice").await;
        let b = account(&pool, "bobby").await;
        let deleted = account(&pool, "deleted").await;
        sqlx::query("UPDATE accounts SET deleted_at=now() WHERE id=$1")
            .bind(deleted)
            .execute(&pool)
            .await
            .unwrap();
        let chat = chat(pool.clone());
        let mut alice = connect(&chat, a).await;
        let mut bob = connect(&chat, b).await;
        request(&mut alice, json!({"type":"create_dm"}), "bad_request").await;
        request(
            &mut alice,
            json!({"type":"create_dm","username":"bobby","target_account_id":b}),
            "bad_request",
        )
        .await;
        for target in [a, deleted, Uuid::now_v7()] {
            request(
                &mut alice,
                json!({"type":"create_dm","target_account_id":target}),
                if target == a {
                    "bad_request"
                } else {
                    "not_found"
                },
            )
            .await;
        }
        let mut events = chat.events.subscribe();
        let (first, second) = tokio::join!(
            request(
                &mut alice,
                json!({"type":"create_dm","username":"BOBBY"}),
                "dm_ready"
            ),
            request(
                &mut bob,
                json!({"type":"create_dm","target_account_id":a}),
                "dm_ready"
            )
        );
        let id: Uuid = serde_json::from_value(first["conversation"]["id"].clone()).unwrap();
        assert_eq!(first["conversation"], second["conversation"]);
        let mut user_ids = Vec::new();
        while let Ok(event) = events.try_recv() {
            if event.message["kind"] == "user_upserted" {
                assert_eq!(event.audience, vec![a.min(b), a.max(b)]);
                user_ids.push(
                    serde_json::from_value::<Uuid>(event.message["data"]["account_id"].clone())
                        .unwrap(),
                );
            }
        }
        user_ids.sort_unstable();
        assert_eq!(user_ids, vec![a.min(b), a.max(b)]);
        let entry = chat.access.get_or_create(a);
        let epoch = entry.read().await.unwrap().epoch;
        let repeated = request(
            &mut alice,
            json!({"type":"create_dm","target_account_id":b}),
            "dm_ready",
        )
        .await;
        assert_eq!(repeated["conversation"]["id"], json!(id));
        let state = entry.read().await.unwrap();
        assert_eq!(state.epoch, epoch);
        assert!(state.visible_conversation_ids.contains(&id));
        assert!(state.peers.contains(&b));
        drop(state);
        let (_, ticket) = wt_ticket(&chat, a, 3600).await;
        let mut reconnect = Slice2Client::connect(chat.clone(), &ticket, false).await;
        let mut found_peer = false;
        loop {
            let frame = reconnect.next().await;
            if frame["type"] == "snapshot_end" {
                break;
            }
            if let Some(users) = frame["users"].as_array() {
                found_peer |= users.iter().any(|user| user["account_id"] == json!(b));
            }
        }
        assert!(found_peer);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn group_lifecycle(pool: PgPool) {
        let a = account(&pool, "alice").await;
        let b = account(&pool, "bobby").await;
        let c = account(&pool, "carol").await;
        let chat = chat(pool.clone()).with_group_dm_max_participants(2);
        let mut alice = connect(&chat, a).await;
        let mut bob = connect(&chat, b).await;
        let mut carol = connect(&chat, c).await;
        request(
            &mut alice,
            json!({"type":"create_group_dm","members":[]}),
            "bad_request",
        )
        .await;
        request(
            &mut alice,
            json!({"type":"create_group_dm","members":[{"account_id":a}]}),
            "bad_request",
        )
        .await;
        request(
            &mut alice,
            json!({"type":"create_group_dm","members":[{"account_id":Uuid::now_v7()}]}),
            "not_found",
        )
        .await;
        let created = request(
            &mut alice,
            json!({"type":"create_group_dm","name":"Friends","members":[{"account_id":b}]}),
            "group_dm_created",
        )
        .await;
        let id = created["conversation"]["id"].clone();
        request(
            &mut carol,
            json!({"type":"update_group_dm","conversation_id":id,"name":"Other"}),
            "forbidden",
        )
        .await;
        let unchanged = request(
            &mut bob,
            json!({"type":"update_group_dm","conversation_id":id}),
            "group_dm_updated",
        )
        .await;
        assert_eq!(unchanged["conversation"], created["conversation"]);
        let renamed = request(
            &mut bob,
            json!({"type":"update_group_dm","conversation_id":id,"name":"Renamed"}),
            "group_dm_updated",
        )
        .await;
        assert_eq!(renamed["conversation"]["name"], "Renamed");
        let cleared = request(
            &mut bob,
            json!({"type":"update_group_dm","conversation_id":id,"name":null}),
            "group_dm_updated",
        )
        .await;
        assert!(cleared["conversation"]["name"].is_null());
        request(
            &mut alice,
            json!({"type":"add_group_dm_member","conversation_id":id,"account_id":c}),
            "conflict",
        )
        .await;
        request(
            &mut alice,
            json!({"type":"add_group_dm_member","conversation_id":id,"account_id":b}),
            "group_dm_member_added",
        )
        .await;
        let send = json!({"type":"send_message","conversation_id":id,"body":"Before leaving","request_id":Uuid::now_v7()});
        assert_eq!(mutation_reply(&mut bob, send.clone()).await["type"], "ack");
        let history = json!({"type":"history","conversation_id":id,"limit":20});
        let page = request(&mut bob, history.clone(), "history_page").await;
        assert_eq!(page["messages"][0]["body"], "Before leaving");
        let leave =
            json!({"type":"leave_group_dm","conversation_id":id,"request_id":Uuid::now_v7()});
        assert_eq!(
            mutation_reply(&mut bob, leave.clone()).await["type"],
            "group_dm_left"
        );
        assert_eq!(
            mutation_reply(&mut bob, leave.clone()).await["code"],
            "forbidden"
        );
        assert_eq!(
            mutation_reply(&mut bob, send.clone()).await["code"],
            "forbidden"
        );
        request(&mut bob, history.clone(), "forbidden").await;
        let status = request(
            &mut bob,
            json!({"type":"request_status","request_ids":[leave["request_id"],send["request_id"]]}),
            "request_status",
        )
        .await;
        assert!(
            status["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|result| result["status"] == "forbidden")
        );
        let entry = chat.access.get_or_create(b);
        assert!(!entry.read().await.unwrap().peers.contains(&a));
        request(
            &mut alice,
            json!({"type":"add_group_dm_member","conversation_id":id,"username":"BOBBY"}),
            "group_dm_member_added",
        )
        .await;
        assert!(entry.read().await.unwrap().peers.contains(&a));
        let page = request(&mut bob, history, "history_page").await;
        assert_eq!(page["messages"][0]["body"], "Before leaving");
        assert_eq!(
            mutation_reply(&mut bob, leave.clone()).await["code"],
            "forbidden"
        );
        let status = request(
            &mut bob,
            json!({"type":"request_status","request_ids":[leave["request_id"]]}),
            "request_status",
        )
        .await;
        assert_eq!(status["results"][0]["status"], "forbidden");
        let conversation: Uuid = serde_json::from_value(id.clone()).unwrap();
        let thread = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind,parent_id,parent_message_id,name) VALUES($1,'thread',$2,$3,'Thread')")
            .bind(thread).bind(conversation).bind(Uuid::now_v7()).execute(&pool).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        let thread_message = messages::append_v2(&mut tx, thread, a, "Thread history")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        chat.history_cache
            .insert_messages(thread, vec![thread_message]);
        assert!(chat.history_cache.is_cached(thread));
        assert!(chat.history_cache.is_cached(conversation));
        request(
            &mut bob,
            json!({"type":"leave_group_dm","conversation_id":id}),
            "group_dm_left",
        )
        .await;
        request(
            &mut alice,
            json!({"type":"leave_group_dm","conversation_id":id}),
            "group_dm_left",
        )
        .await;
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations WHERE id=ANY($1) AND deleted_at IS NOT NULL",
        )
        .bind(vec![thread, conversation])
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 2);
        assert!(!chat.history_cache.is_cached(conversation));
        assert!(!chat.history_cache.is_cached(thread));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn group_validation_and_lowered_cap(pool: PgPool) {
        let a = account(&pool, "alice").await;
        let b = account(&pool, "bobby").await;
        let c = account(&pool, "carol").await;
        let d = account(&pool, "david").await;
        let chat = chat(pool.clone()).with_group_dm_max_participants(3);
        let mut alice = connect(&chat, a).await;
        request(
            &mut alice,
            json!({"type":"create_group_dm","members":[{"account_id":b},{"username":"BOBBY"}]}),
            "bad_request",
        )
        .await;
        request(
            &mut alice,
            json!({"type":"create_group_dm","name":"","members":[{"account_id":b}]}),
            "bad_request",
        )
        .await;
        request(&mut alice,json!({"type":"create_group_dm","members":[{"account_id":b},{"account_id":c},{"account_id":d}]}),"bad_request").await;
        let group = request(
            &mut alice,
            json!({"type":"create_group_dm","members":[{"username":"BOBBY"},{"account_id":c}]}),
            "group_dm_created",
        )
        .await;
        let id = group["conversation"]["id"].clone();
        let lowered = chat.clone().with_group_dm_max_participants(2);
        let mut alice = connect(&lowered, a).await;
        let mut david = connect(&lowered, d).await;
        request(
            &mut alice,
            json!({"type":"add_group_dm_member","conversation_id":id,"account_id":b}),
            "group_dm_member_added",
        )
        .await;
        request(
            &mut alice,
            json!({"type":"add_group_dm_member","conversation_id":id,"account_id":d}),
            "conflict",
        )
        .await;
        request(
            &mut david,
            json!({"type":"add_group_dm_member","conversation_id":id,"account_id":d}),
            "forbidden",
        )
        .await;
        request(
            &mut david,
            json!({"type":"leave_group_dm","conversation_id":id}),
            "forbidden",
        )
        .await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn shared_http_lookup_budget(pool: PgPool) {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let a = account(&pool, "alice").await;
        let b = account(&pool, "bobby").await;
        let chat = chat(pool.clone());
        let mut alice = connect(&chat, a).await;
        let token = crate::auth::new_token();
        sqlx::query("INSERT INTO sessions(id,account_id,token_hash,device_label,expires_at) VALUES($1,$2,$3,'Test',now()+interval '1 hour')")
            .bind(Uuid::now_v7()).bind(a).bind(crate::auth::token_hash(&token)).execute(&pool).await.unwrap();
        let app = crate::auth_http::router(
            chat.auth.clone(),
            false,
            chat.clone(),
            chat.direct_lookup.clone(),
        );
        // Lookup is charged before community authorization.
        for _ in 0..7 {
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/v1/communities/{}/invites", Uuid::now_v7()))
                        .header("x-squelch-client", "native")
                        .header("authorization", format!("Bearer {token}"))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"kind":"direct","username":"missing"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_ne!(response.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
            assert_ne!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        request(&mut alice,json!({"type":"create_group_dm","members": (0..11).map(|n|json!({"username":format!("missing{n}")})).collect::<Vec<_>>()}),"bad_request").await;
        // An oversized atomic charge must leave the three remaining tokens available.
        request(&mut alice,json!({"type":"create_group_dm","members": (0..4).map(|n|json!({"username":format!("missing{n}")})).collect::<Vec<_>>()}),"rate_limited").await;
        for _ in 0..3 {
            request(
                &mut alice,
                json!({"type":"create_dm","username":"missing"}),
                "not_found",
            )
            .await;
        }
        let limited = request(
            &mut alice,
            json!({"type":"create_dm","username":"bobby"}),
            "rate_limited",
        )
        .await;
        assert!(limited["retry_after_ms"].as_u64().unwrap() > 0);
        request(
            &mut alice,
            json!({"type":"create_dm","target_account_id":b}),
            "dm_ready",
        )
        .await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn accounts_completion_reconciles_unknown_outcome(pool: PgPool) {
        let a = account(&pool, "alice").await;
        let b = account(&pool, "bobby").await;
        let chat = chat(pool.clone());
        let _alice = connect(&chat, a).await;
        let _bob = connect(&chat, b).await;
        let ids = vec![a.min(b), a.max(b)];
        let scope = ScopeKey::Accounts(ids.clone());
        let mut tx = crate::chat::access::scope_transaction(&pool, &scope)
            .await
            .unwrap();
        let conversation = store::create_conversation(
            &mut tx,
            None,
            "group_dm",
            None,
            None,
            0,
            "community",
            Some(a),
        )
        .await
        .unwrap();
        for id in &ids {
            store::add_conversation_participant(&mut tx, conversation.id, *id)
                .await
                .unwrap();
        }
        let AccessBarrier::Ready(mut entries) =
            chat.access.lock_affected(ids.clone()).await.unwrap()
        else {
            panic!("stale")
        };
        let completion = Completion::mark(&pool, scope, &mut entries, chat.events.clone(), ids, 0);
        tx.commit().await.unwrap();
        drop(entries);
        // Simulate losing the commit acknowledgment before refresh.
        drop(completion);
        let entry = chat.access.get_or_create(a);
        let state = entry.read().await.unwrap();
        assert!(state.visible_conversation_ids.contains(&conversation.id));
        assert!(state.peers.contains(&b));
    }
}
