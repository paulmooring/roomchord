use super::{test_support::*, *};
use serde_json::{Value, json};

struct Fixture {
    chat: Chat,
    community: Uuid,
    owner: Uuid,
    member: Uuid,
    moderator: Uuid,
    user_role: Uuid,
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let community = Uuid::now_v7();
        store::fixture_community(&pool, community, &community.to_string())
            .await
            .unwrap();
        let owner = sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
            .bind(community)
            .fetch_one(&pool)
            .await
            .unwrap();
        activate_fixture_owner(&pool, community, owner).await;
        let member = Uuid::now_v7();
        let moderator = Uuid::now_v7();
        for (account, role) in [(member, "user"), (moderator, "mod")] {
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,$2)")
                .bind(account)
                .bind(role)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
                .bind(community)
                .bind(account)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind IN ('user',$3) ON CONFLICT DO NOTHING")
                .bind(community).bind(account).bind(role).execute(&pool).await.unwrap();
        }
        let user_role =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(community)
                .fetch_one(&pool)
                .await
                .unwrap();
        Self {
            chat: chat(pool),
            community,
            owner,
            member,
            moderator,
            user_role,
        }
    }

    async fn connect(&self, account: Uuid, wt: bool) -> Slice2Client {
        let (_, ticket) = wt_ticket(&self.chat, account, 3600).await;
        let mut client = Slice2Client::connect(self.chat.clone(), &ticket, wt).await;
        client.finish_snapshot().await;
        client
    }

    async fn channel(&self, owner: &mut Slice2Client, name: &str, mode: &str) -> Value {
        request(owner, json!({"type":"create_channel","community_id":self.community,"name":name,"access_mode":mode}), "channel_created").await["conversation"]["id"].clone()
    }

    fn scope(&self, kind: &str, id: &Value, permissions: Value) -> Value {
        json!({"type":"set_role_scope","community_id":self.community,"role_id":self.user_role,"scope_type":kind,"scope_id":id,"permissions":permissions})
    }
}

fn identified(mut payload: Value) -> Value {
    if payload["request_id"].is_null() {
        payload["request_id"] = json!(Uuid::now_v7());
    }
    payload
}

async fn request(client: &mut Slice2Client, payload: Value, expected: &str) -> Value {
    let reply = mutation_reply(client, identified(payload.clone())).await;
    if matches!(
        expected,
        "forbidden" | "idempotency_conflict" | "bad_request"
    ) {
        assert_eq!(reply["code"], expected, "{payload}: {reply}");
    } else {
        assert_eq!(reply["type"], expected, "{payload}: {reply}");
    }
    reply
}

fn send_message(conversation: &Value, body: &str) -> Value {
    json!({"type":"send_message","conversation_id":conversation,"body":body})
}

fn history(conversation: &Value) -> Value {
    json!({"type":"history","conversation_id":conversation,"after_seq":0,"limit":20})
}

fn edit(conversation: &Value, message: &Value) -> Value {
    json!({"type":"edit_message","conversation_id":conversation,"message_id":message,"body":"edited"})
}

fn delete(conversation: &Value, message: &Value) -> Value {
    json!({"type":"delete_message","conversation_id":conversation,"message_id":message})
}

fn thread_request(parent: &Value, message: &Value) -> Value {
    json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":message,"name":"Thread"})
}

async fn thread(client: &mut Slice2Client, parent: &Value) -> Value {
    let message =
        request(client, send_message(parent, "parent"), "ack").await["message_id"].clone();
    request(client, thread_request(parent, &message), "thread_created").await["conversation"]["id"]
        .clone()
}

async fn replacement_snapshot(client: &mut Slice2Client) {
    timeout(Duration::from_secs(10), async {
        loop {
            if client.next().await["type"] == "snapshot_begin" {
                client.finish_snapshot().await;
                break;
            }
        }
    })
    .await
    .unwrap();
}

async fn live_event(client: &mut Slice2Client, kind: &str, key: &Value, message: Option<&Value>) {
    timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.next().await;
            assert_ne!(frame["type"], "snapshot_begin", "{frame}");
            assert_ne!(frame["kind"], "resync_required", "{frame}");
            if frame["kind"] == kind
                && frame["entity"]["key"] == *key
                && message.is_none_or(|id| frame["data"]["message_id"] == *id)
            {
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum RevocationKind {
    Scope,
    Mode,
    Delete,
    Leave,
}

async fn revocation(pool: PgPool, wt: bool, kind: RevocationKind) {
    let f = Fixture::new(pool.clone()).await;
    let mut owner = f.connect(f.owner, wt).await;
    let general = f.channel(&mut owner, "general", "community").await;
    let parent = match kind {
        RevocationKind::Leave => request(
            &mut owner,
            json!({"type":"create_group_dm","members":[{"account_id":f.member}]}),
            "group_dm_created",
        )
        .await["conversation"]["id"]
            .clone(),
        RevocationKind::Scope | RevocationKind::Delete => {
            let id = f.channel(&mut owner, "private", "scoped").await;
            request(
                &mut owner,
                f.scope("channel", &id, json!(["view_channel", "send_messages"])),
                "role_scope_updated",
            )
            .await;
            id
        }
        _ => f.channel(&mut owner, "room", "community").await,
    };
    // Drain access changes caused by creating the parent before measuring thread creation.
    let mut owner = f.connect(f.owner, wt).await;
    let mut member = f.connect(f.member, wt).await;
    let mut observer = f.connect(f.member, wt).await;
    let entry = f.chat.access.get_or_create(f.member);
    let owner_entry = f.chat.access.get_or_create(f.owner);
    let epoch = entry.read().await.unwrap().epoch;
    let owner_epoch = owner_entry.read().await.unwrap().epoch;
    let child = thread(&mut owner, &parent).await;
    live_event(&mut observer, "conversation_upserted", &child, None).await;
    let child_id: Uuid = serde_json::from_value(child.clone()).unwrap();
    assert_eq!(entry.read().await.unwrap().epoch, epoch);
    assert_eq!(owner_entry.read().await.unwrap().epoch, owner_epoch);
    assert!(
        !entry
            .read()
            .await
            .unwrap()
            .visible_conversation_ids
            .contains(&child_id)
    );

    // Capture actual handler events and prove they reach the participant before revocation.
    let mut events = f.chat.events.subscribe();
    let replay = identified(send_message(&child, "private"));
    let sent = request(&mut member, replay.clone(), "ack").await;
    let message = sent["message_id"].clone();
    live_event(&mut owner, "message_created", &child, Some(&message)).await;
    request(&mut member, edit(&child, &message), "message_updated").await;
    live_event(&mut owner, "message_updated", &child, Some(&message)).await;
    request(&mut member, delete(&child, &message), "message_deleted").await;
    live_event(&mut owner, "message_deleted", &child, Some(&message)).await;
    // The member's control stream must also deliver all three events.
    // Use a second message authored by the owner to avoid consuming events while
    // waiting for WSS request acknowledgements.
    let visible =
        request(&mut owner, send_message(&child, "visible"), "ack").await["message_id"].clone();
    live_event(&mut observer, "message_created", &child, Some(&visible)).await;
    request(&mut owner, edit(&child, &visible), "message_updated").await;
    live_event(&mut observer, "message_updated", &child, Some(&visible)).await;
    request(&mut owner, delete(&child, &visible), "message_deleted").await;
    live_event(&mut observer, "message_deleted", &child, Some(&visible)).await;

    let page = request(&mut member, history(&child), "history_page").await;
    assert_eq!(page["messages"][0]["seq"], 1);
    assert_eq!(page["messages"][0]["body"], "");
    assert_eq!(request(&mut member, replay.clone(), "ack").await, sent);

    let mut delayed = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.message["entity"]["key"] == child
            && matches!(
                event.message["kind"].as_str(),
                Some("message_created" | "message_updated" | "message_deleted")
            )
        {
            delayed.push(event);
        }
    }
    assert_eq!(delayed.len(), 6);

    // Stall already-authorized replies immediately before the final access check.
    // Each connection is independent, so the revoking handler can commit while
    // WSS is still handling a request inline.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (stages, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let mut gated_chat = f.chat.clone();
    gated_chat.response_gate = Some(gate.clone());
    gated_chat.stages = Some(stages);
    let status_request = json!({"type":"request_status","request_ids":[replay["request_id"]]});
    let mut pending = Vec::new();
    for payload in [history(&child), replay.clone(), status_request.clone()] {
        let payload = identified(payload);
        let (_, ticket) = wt_ticket(&gated_chat, f.member, 3600).await;
        let mut client = Slice2Client::connect(gated_chat.clone(), &ticket, wt).await;
        client.finish_snapshot().await;
        let stream = client.request(payload.clone()).await;
        timeout(Duration::from_secs(10), async {
            while observed.recv().await.unwrap() != "response_ready" {}
        })
        .await
        .unwrap();
        pending.push((client, stream, payload));
    }

    match kind {
        RevocationKind::Scope => {
            request(
                &mut owner,
                f.scope("channel", &parent, json!([])),
                "role_scope_updated",
            )
            .await;
        }
        RevocationKind::Mode => {
            request(
                &mut owner,
                json!({"type":"update_channel","conversation_id":parent,"access_mode":"scoped"}),
                "channel_updated",
            )
            .await;
        }
        RevocationKind::Delete => {
            request(
                &mut owner,
                json!({"type":"delete_channel","conversation_id":parent}),
                "channel_deleted",
            )
            .await;
        }
        RevocationKind::Leave => {
            request(
                &mut member,
                json!({"type":"leave_group_dm","conversation_id":parent}),
                "group_dm_left",
            )
            .await;
        }
    }
    let parent_id: Uuid = serde_json::from_value(parent.clone()).unwrap();
    assert!(
        !entry
            .read()
            .await
            .unwrap()
            .visible_conversation_ids
            .contains(&parent_id)
    );
    gate.add_permits(pending.len());
    for (mut client, stream, payload) in pending {
        let reply = if let Some(mut stream) = stream {
            wt_response(&mut stream).await
        } else {
            loop {
                let reply = client.next().await;
                if reply["request_id"] == payload["request_id"] {
                    break reply;
                }
            }
        };
        if payload["type"] == "request_status" {
            assert_eq!(reply["results"][0]["status"], "forbidden");
            assert!(reply["results"][0]["response"].is_null());
        } else {
            assert_eq!(reply["code"], "forbidden", "{payload}: {reply}");
        }
    }
    // Replays must be denied on the existing connection as soon as the mutation returns.
    request(&mut member, history(&child), "forbidden").await;
    request(&mut member, replay.clone(), "forbidden").await;
    let status = request(
        &mut member,
        json!({"type":"request_status","request_ids":[replay["request_id"]]}),
        "request_status",
    )
    .await;
    assert_eq!(status["results"][0]["status"], "forbidden");

    timeout(Duration::from_secs(10), async {
        loop {
            let frame = observer.next().await;
            assert_ne!(frame["entity"]["key"], child, "{kind:?}: leaked {frame}");
            if let Some(conversations) = frame["conversations"].as_array() {
                assert!(
                    conversations
                        .iter()
                        .all(|c| c["id"] != child && c["id"] != parent)
                );
            }
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
    })
    .await
    .unwrap();
    // The replacement snapshot establishes the new visibility window. Re-publish the
    // captured payloads as delayed bus deliveries with an xid outside that window,
    // and explicitly include the former participant so routing must reject them.
    let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    for mut event in delayed {
        event.xid = xid.parse().unwrap();
        event.audience = vec![f.member];
        f.chat.events.send(event).unwrap();
    }
    if matches!(kind, RevocationKind::Delete) {
        let deleted: bool =
            sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM conversations WHERE id=$1")
                .bind(child_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(deleted);
        let (total, deleted): (i64, i64) =
            sqlx::query_as("SELECT count(*),count(deleted_at) FROM role_scopes WHERE scope_id=$1")
                .bind(parent_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((total, deleted), (1, 1));
    } else {
        let message = request(&mut owner, send_message(&child, "after revocation"), "ack").await["message_id"].clone();
        request(&mut owner, edit(&child, &message), "message_updated").await;
        request(&mut owner, delete(&child, &message), "message_deleted").await;
    }
    let fence =
        request(&mut owner, send_message(&general, "public fence"), "ack").await["message_id"]
            .clone();
    timeout(Duration::from_secs(10), async {
        loop {
            let frame = observer.next().await;
            assert_ne!(frame["entity"]["key"], child, "{kind:?}: leaked {frame}");
            if frame["kind"] == "message_created" && frame["data"]["message_id"] == fence {
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_thread_revocations(pool: PgPool) {
    for kind in [
        RevocationKind::Scope,
        RevocationKind::Mode,
        RevocationKind::Delete,
        RevocationKind::Leave,
    ] {
        revocation(pool.clone(), false, kind).await;
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_thread_revocations(pool: PgPool) {
    for kind in [
        RevocationKind::Scope,
        RevocationKind::Mode,
        RevocationKind::Delete,
        RevocationKind::Leave,
    ] {
        revocation(pool.clone(), true, kind).await;
    }
}

async fn archive_interaction(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let parent = f.channel(&mut owner, "general", "community").await;
    let mut member = f.connect(f.member, wt).await;
    let mut moderator = f.connect(f.moderator, wt).await;
    let child = thread(&mut member, &parent).await;
    // Keep an active child and a separately archived child to exercise both
    // inherited write restrictions and the explicit unarchive operation.
    let archived = thread(&mut member, &parent).await;
    request(
        &mut member,
        json!({"type":"archive_thread","conversation_id":archived,"archived":true}),
        "thread_updated",
    )
    .await;
    let mut messages = Vec::new();
    for conversation in [&parent, &child] {
        let own =
            request(&mut member, send_message(conversation, "author"), "ack").await["message_id"]
                .clone();
        let moderated = request(&mut member, send_message(conversation, "moderated"), "ack").await
            ["message_id"]
            .clone();
        messages.push((conversation, own, moderated));
    }
    request(
        &mut owner,
        json!({"type":"update_channel","conversation_id":parent,"archived":true}),
        "channel_updated",
    )
    .await;
    for (conversation, own, moderated) in messages {
        request(
            &mut member,
            send_message(conversation, "blocked"),
            "forbidden",
        )
        .await;
        request(&mut member, edit(conversation, &own), "forbidden").await;
        request(&mut member, history(conversation), "history_page").await;
        // AC-15 specifies bad_request for nesting visible threads.
        let expected = if conversation == &parent {
            "forbidden"
        } else {
            "bad_request"
        };
        request(&mut member, thread_request(conversation, &own), expected).await;
        request(&mut member, delete(conversation, &own), "message_deleted").await;
        request(
            &mut moderator,
            delete(conversation, &moderated),
            "message_deleted",
        )
        .await;
        let page = request(&mut member, history(conversation), "history_page").await;
        for id in [&own, &moderated] {
            let message = page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["message_id"] == *id)
                .unwrap();
            assert_eq!(message["body"], "");
            assert!(!message["deleted_at"].is_null());
        }
    }
    for id in [&child, &archived] {
        request(
            &mut member,
            json!({"type":"archive_thread","conversation_id":id,"archived":false}),
            "forbidden",
        )
        .await;
    }
}

async fn lifecycle(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool.clone()).await;
    let mut owner = f.connect(f.owner, wt).await;
    let general = f.channel(&mut owner, "general", "community").await;
    let category = request(&mut owner, json!({"type":"create_category","community_id":f.community,"name":"Private","access_mode":"scoped"}), "category_created").await["category"]["id"].clone();
    let channel = request(&mut owner, json!({"type":"create_channel","community_id":f.community,"name":"categorized","category_id":category}), "channel_created").await["conversation"].clone();
    let channel_id = &channel["id"];
    request(
        &mut owner,
        f.scope("category", &category, json!(["view_channel"])),
        "role_scope_updated",
    )
    .await;
    let mut member = f.connect(f.member, wt).await;
    let scope_id: Uuid = serde_json::from_value(category.clone()).unwrap();
    request(
        &mut owner,
        json!({"type":"delete_category","category_id":category}),
        "category_deleted",
    )
    .await;
    replacement_snapshot(&mut member).await;
    let (category_id, version): (Option<Uuid>, i64) =
        sqlx::query_as("SELECT category_id,version FROM conversations WHERE id=$1")
            .bind(serde_json::from_value::<Uuid>(channel_id.clone()).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(category_id.is_none());
    assert!(version > channel["version"].as_i64().unwrap());
    let (total, deleted): (i64, i64) =
        sqlx::query_as("SELECT count(*),count(deleted_at) FROM role_scopes WHERE scope_id=$1")
            .bind(scope_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((total, deleted), (1, 1));
    request(
        &mut member,
        send_message(channel_id, "uncategorized"),
        "ack",
    )
    .await;
    request(
        &mut owner,
        json!({"type":"delete_channel","conversation_id":channel_id}),
        "channel_deleted",
    )
    .await;
    request(
        &mut owner,
        json!({"type":"delete_channel","conversation_id":general}),
        "channel_deleted",
    )
    .await;
    let dm = request(
        &mut owner,
        json!({"type":"create_dm","target_account_id":f.member}),
        "dm_ready",
    )
    .await["conversation"]["id"]
        .clone();
    // Repeat the startup migration path and construct a fresh chat server.
    crate::community_upgrade::migrate(&pool).await.unwrap();
    let restarted = chat(pool.clone());
    let (_, ticket) = wt_ticket(&restarted, f.owner, 3600).await;
    let mut connection = if wt {
        let (session, send, control, task) = wt_open(restarted, &ticket, 512 * 1024).await;
        Slice2Client::Wt(Box::new(Slice2Wt {
            session,
            control,
            _send: send,
            task,
        }))
    } else {
        let mut connection = connect_tls(restarted).await;
        send(&mut connection, hello(&ticket, 2)).await;
        Slice2Client::Wss(Box::new(connection))
    };
    let mut browser = chat_core::v2::BrowserClient::new();
    let welcome = connection.next().await;
    assert_eq!(welcome["type"], "welcome");
    browser.receive(&welcome.to_string(), 0.0, 0.0);
    loop {
        let frame = connection.next().await;
        browser.receive(&frame.to_string(), 0.0, 0.0);
        assert!(!browser.take_reconnect(), "{frame}");
        if frame["type"] == "snapshot_end" {
            break;
        }
    }
    let view: Value = serde_json::from_str(&browser.view()).unwrap();
    assert_eq!(view["uncategorized_channels"], json!([]));
    assert_eq!(view["categories"], json!([]));
    assert_eq!(view["dms"][0]["id"], dm);
    browser.select_conversation(dm.as_str().unwrap());
    let view: Value = serde_json::from_str(&browser.view()).unwrap();
    assert_eq!(view["active_conversation"]["id"], dm);
    let outgoing = browser
        .send_to(dm.as_str().unwrap(), "still usable", 1.0, 1.0)
        .unwrap();
    browser.handed_off(&outgoing, 1.0, 1.0);
    let reply = request(
        &mut connection,
        serde_json::from_str(&outgoing).unwrap(),
        "ack",
    )
    .await;
    browser.receive(&reply.to_string(), 1.0, 1.0);
    assert!(!browser.take_reconnect());

    let group = request(
        &mut owner,
        json!({"type":"create_group_dm","members":[{"account_id":f.member}]}),
        "group_dm_created",
    )
    .await["conversation"]["id"]
        .clone();
    let mut children = Vec::new();
    for _ in 0..2 {
        let id = thread(&mut owner, &group).await;
        request(&mut owner, send_message(&id, "reply"), "ack").await;
        request(&mut owner, history(&id), "history_page").await;
        let id: Uuid = serde_json::from_value(id).unwrap();
        assert!(f.chat.history_cache.is_cached(id));
        children.push(id);
    }
    request(&mut owner, history(&group), "history_page").await;
    let group_id: Uuid = serde_json::from_value(group.clone()).unwrap();
    assert!(f.chat.history_cache.is_cached(group_id));
    request(
        &mut member,
        json!({"type":"leave_group_dm","conversation_id":group}),
        "group_dm_left",
    )
    .await;
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversations WHERE (id=$1 OR parent_id=$1) AND deleted_at IS NULL",
    )
    .bind(group_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active, 3);
    request(
        &mut owner,
        json!({"type":"leave_group_dm","conversation_id":group}),
        "group_dm_left",
    )
    .await;
    let (total, deleted, timestamps): (i64,i64,i64) = sqlx::query_as("SELECT count(*), count(deleted_at), count(DISTINCT deleted_at) FROM conversations WHERE id=$1 OR parent_id=$1")
        .bind(group_id).fetch_one(&pool).await.unwrap();
    assert_eq!((total, deleted, timestamps), (3, 3, 1));
    for id in children.into_iter().chain([group_id]) {
        assert!(!f.chat.history_cache.is_cached(id));
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_archive_and_lifecycle(pool: PgPool) {
    archive_interaction(pool.clone(), false).await;
    lifecycle(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_archive_and_lifecycle(pool: PgPool) {
    archive_interaction(pool.clone(), true).await;
    lifecycle(pool, true).await;
}

async fn attached_thread_parent_deletion(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let parent = f.channel(&mut owner, "general", "community").await;
    let mut member = f.connect(f.member, wt).await;
    let mut moderator = f.connect(f.moderator, wt).await;
    for actor in ["owner", "moderator", "author"] {
        let message =
            request(&mut member, send_message(&parent, actor), "ack").await["message_id"].clone();
        let child = request(
            &mut member,
            thread_request(&parent, &message),
            "thread_created",
        )
        .await["conversation"]["id"]
            .clone();
        request(&mut member, send_message(&child, "reply survives"), "ack").await;
        let deleter = match actor {
            "owner" => &mut owner,
            "moderator" => &mut moderator,
            _ => &mut member,
        };
        request(deleter, delete(&parent, &message), "message_deleted").await;
        let page = request(&mut member, history(&parent), "history_page").await;
        let deleted = page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["message_id"] == message)
            .unwrap();
        assert_eq!(deleted["body"], "");
        assert!(!deleted["deleted_at"].is_null());
        let replies = request(&mut member, history(&child), "history_page").await;
        assert_eq!(replies["messages"][0]["body"], "reply survives");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_attached_thread_parent_deletion(pool: PgPool) {
    attached_thread_parent_deletion(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_attached_thread_parent_deletion(pool: PgPool) {
    attached_thread_parent_deletion(pool, true).await;
}

async fn uniform_message_contract(pool: PgPool, wt: bool) {
    for kind in ["channel", "dm", "group_dm", "thread"] {
        let f = Fixture::new(pool.clone()).await;
        let mut owner = f.connect(f.owner, wt).await;
        let conversation = match kind {
            "dm" => request(
                &mut owner,
                json!({"type":"create_dm","target_account_id":f.member}),
                "dm_ready",
            )
            .await["conversation"]["id"]
                .clone(),
            "group_dm" => request(
                &mut owner,
                json!({"type":"create_group_dm","members":[{"account_id":f.member}]}),
                "group_dm_created",
            )
            .await["conversation"]["id"]
                .clone(),
            "thread" => {
                let parent = f.channel(&mut owner, "general", "community").await;
                thread(&mut owner, &parent).await
            }
            _ => f.channel(&mut owner, "general", "community").await,
        };
        let first_request = identified(send_message(&conversation, "first"));
        let first = request(&mut owner, first_request.clone(), "ack").await;
        let second = request(&mut owner, send_message(&conversation, "second"), "ack").await;
        assert_eq!(first["seq"], 1, "{kind}");
        assert_eq!(second["seq"], 2, "{kind}");
        assert_eq!(
            request(&mut owner, first_request.clone(), "ack").await,
            first
        );
        let mut conflicting = first_request.clone();
        conflicting["body"] = json!("different");
        request(&mut owner, conflicting, "idempotency_conflict").await;
        let status = request(
            &mut owner,
            json!({"type":"request_status","request_ids":[first_request["request_id"]]}),
            "request_status",
        )
        .await;
        assert_eq!(status["results"][0]["status"], "completed");
        assert_eq!(status["results"][0]["response"], first);
        let page = request(
            &mut owner,
            json!({"type":"history","conversation_id":conversation,"limit":1}),
            "history_page",
        )
        .await;
        assert_eq!(page["messages"].as_array().unwrap().len(), 1);
        assert_eq!(page["messages"][0]["message_id"], second["message_id"]);
        let earlier = request(
            &mut owner,
            json!({"type":"history","conversation_id":conversation,"before_seq":2,"limit":1}),
            "history_page",
        )
        .await;
        assert_eq!(earlier["messages"][0]["message_id"], first["message_id"]);
        let original_version = earlier["messages"][0]["version"].as_i64().unwrap();
        request(
            &mut owner,
            edit(&conversation, &first["message_id"]),
            "message_updated",
        )
        .await;
        let edited = request(&mut owner, history(&conversation), "history_page").await;
        assert_eq!(edited["messages"][0]["body"], "edited");
        let edited_version = edited["messages"][0]["version"].as_i64().unwrap();
        assert!(edited_version > original_version);
        request(
            &mut owner,
            delete(&conversation, &first["message_id"]),
            "message_deleted",
        )
        .await;
        let deleted = request(&mut owner, history(&conversation), "history_page").await;
        let messages = deleted["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["seq"], 1);
        assert_eq!(messages[0]["body"], "");
        assert!(!messages[0]["deleted_at"].is_null());
        assert!(messages[0]["version"].as_i64().unwrap() > edited_version);
        assert_eq!(messages[1]["seq"], 2);
        assert_eq!(messages[1]["body"], "second");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_uniform_message_contract(pool: PgPool) {
    uniform_message_contract(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_uniform_message_contract(pool: PgPool) {
    uniform_message_contract(pool, true).await;
}
