use super::{test_support::*, *};
use serde_json::{Value, json};

struct Fixture {
    chat: Chat,
    community: Uuid,
    owner: Uuid,
    member: Uuid,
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
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Member')")
            .bind(member)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(community)
            .bind(member)
            .execute(&pool)
            .await
            .unwrap();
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
            user_role,
        }
    }

    async fn snapshot_connection(&self, account: Uuid, wt: bool) -> Slice2Client {
        let (_, ticket) = wt_ticket(&self.chat, account, 3600).await;
        Slice2Client::connect(self.chat.clone(), &ticket, wt).await
    }

    async fn connect(&self, account: Uuid, wt: bool) -> Slice2Client {
        let mut client = self.snapshot_connection(account, wt).await;
        client.finish_snapshot().await;
        client
    }

    async fn channel(&self, owner: &mut Slice2Client, mode: &str) -> Value {
        request(owner, json!({"type":"create_channel","community_id":self.community,"name":"read-state","access_mode":mode}), "channel_created").await["conversation"]["id"].clone()
    }

    async fn set_scope(&self, owner: &mut Slice2Client, channel: &Value, permissions: Value) {
        request(owner, json!({"type":"set_role_scope","community_id":self.community,"role_id":self.user_role,"scope_type":"channel","scope_id":channel,"permissions":permissions}), "role_scope_updated").await;
    }

    async fn marker(&self, conversation: &Value) -> (i64, i64) {
        sqlx::query_as(
            "SELECT read_seq,version FROM read_states WHERE account_id=$1 AND conversation_id=$2",
        )
        .bind(self.member)
        .bind(Uuid::parse_str(conversation.as_str().unwrap()).unwrap())
        .fetch_one(&self.chat.pool)
        .await
        .unwrap()
    }
}

async fn request(client: &mut Slice2Client, mut payload: Value, expected: &str) -> Value {
    payload["request_id"] = json!(Uuid::now_v7());
    let reply = timeout(
        Duration::from_secs(10),
        mutation_reply(client, payload.clone()),
    )
    .await
    .unwrap();
    assert_eq!(reply["request_id"], payload["request_id"]);
    assert_eq!(reply["type"], expected, "{payload}: {reply}");
    reply
}

async fn send_message(client: &mut Slice2Client, conversation: &Value) -> Value {
    request(
        client,
        json!({"type":"send_message","conversation_id":conversation,"body":"Message"}),
        "ack",
    )
    .await
}

async fn thread(owner: &mut Slice2Client, parent: &Value) -> Value {
    let message = send_message(owner, parent).await["message_id"].clone();
    request(owner, json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":message,"name":"Thread"}), "thread_created").await["conversation"]["id"].clone()
}

fn mark_read(conversation: &Value, seq: i64) -> Value {
    json!({"type":"mark_read","conversation_id":conversation,"read_seq":seq})
}

async fn read_event(client: &mut Slice2Client, account: Uuid, conversation: &Value) -> Value {
    timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.next().await;
            assert_ne!(frame["type"], "snapshot_begin", "{frame}");
            assert_ne!(frame["kind"], "resync_required", "{frame}");
            if frame["kind"] == "read_state_upserted" {
                assert_eq!(frame["type"], "event");
                assert_eq!(frame["entity"], json!({"type":"read_state","key":{"account_id":account,"conversation_id":conversation}}));
                assert_eq!(frame["data"]["conversation_id"], *conversation);
                assert_eq!(frame["version"], frame["data"]["version"]);
                break frame["data"].clone();
            }
        }
    }).await.unwrap()
}

async fn snapshot_markers(client: &mut Slice2Client) -> Vec<Value> {
    timeout(Duration::from_secs(10), async {
        assert_eq!(client.next().await["type"], "snapshot_begin");
        let mut markers = Vec::new();
        loop {
            let frame = client.next().await;
            if frame["type"] == "snapshot_end" {
                return markers;
            }
            assert_eq!(frame["type"], "snapshot_chunk");
            if let Some(rows) = frame["read_states"].as_array() {
                markers.extend(rows.iter().cloned());
            }
        }
    })
    .await
    .unwrap()
}

async fn cross_device_mark_read(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let channel = f.channel(&mut owner, "community").await;
    let mut owner = f.connect(f.owner, wt).await;
    let mut a = f.connect(f.member, wt).await;
    let mut b = f.connect(f.member, wt).await;
    let sent = send_message(&mut owner, &channel).await;
    let seq = sent["seq"].as_i64().unwrap();
    assert_eq!(seq, 1);
    for device in [&mut a, &mut b] {
        let event = device.next().await;
        assert_eq!(event["kind"], "message_created");
        assert_eq!(event["data"]["conversation_id"], channel);
        assert_eq!(event["data"]["message_id"], sent["message_id"]);
        assert_eq!(event["data"]["seq"], seq);
    }
    let reply = request(&mut a, mark_read(&channel, seq), "read_state_updated").await;
    assert_eq!(reply["conversation_id"], channel);
    assert_eq!(reply["read_seq"], seq);
    let marker = read_event(&mut b, f.member, &channel).await;
    assert_eq!(
        marker,
        json!({"conversation_id":channel,"read_seq":seq,"version":reply["version"]})
    );
    drop(b);
    let mut b = f.snapshot_connection(f.member, wt).await;
    assert!(snapshot_markers(&mut b).await.contains(&marker));
}

async fn clamped_monotonic_read(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let channel = f.channel(&mut owner, "community").await;
    send_message(&mut owner, &channel).await;
    let seq = send_message(&mut owner, &channel).await["seq"]
        .as_i64()
        .unwrap();
    assert_eq!(seq, 2);
    let mut a = f.connect(f.member, wt).await;
    let mut b = f.connect(f.member, wt).await;
    let reply = request(&mut a, mark_read(&channel, i64::MAX), "read_state_updated").await;
    assert_eq!(reply["read_seq"], seq);
    let version = reply["version"].as_i64().unwrap();
    assert_eq!(f.marker(&channel).await, (seq, version));
    assert_eq!(
        read_event(&mut b, f.member, &channel).await["version"],
        version
    );
    for requested in [seq - 1, seq] {
        let reply = request(&mut a, mark_read(&channel, requested), "read_state_updated").await;
        assert_eq!(reply["read_seq"], seq);
        assert_eq!(reply["version"], version);
        assert_eq!(f.marker(&channel).await, (seq, version));
    }
    assert!(
        timeout(Duration::from_millis(500), async {
            loop {
                let frame = b.next().await;
                assert_ne!(frame["kind"], "read_state_upserted", "{frame}");
                assert_ne!(frame["type"], "snapshot_begin", "{frame}");
                assert_ne!(frame["kind"], "resync_required", "{frame}");
            }
        })
        .await
        .is_err()
    );
}

async fn self_send_advances_read(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let channel = f.channel(&mut owner, "community").await;
    let mut a = f.connect(f.member, wt).await;
    let mut b = f.connect(f.member, wt).await;
    let sent = send_message(&mut a, &channel).await;
    let seq = sent["seq"].as_i64().unwrap();
    assert_eq!(seq, 1);
    let (read_seq, version) = f.marker(&channel).await;
    assert_eq!(read_seq, seq);
    let marker = b.next().await;
    assert_eq!(marker["kind"], "read_state_upserted");
    assert_eq!(
        marker["entity"]["key"],
        json!({"account_id":f.member,"conversation_id":channel})
    );
    assert_eq!(
        marker["data"],
        json!({"conversation_id":channel,"read_seq":seq,"version":version})
    );
    let delivered = b.next().await;
    assert_eq!(delivered["kind"], "message_created");
    assert_eq!(delivered["data"]["message_id"], sent["message_id"]);
    drop(b);
    let mut b = f.snapshot_connection(f.member, wt).await;
    assert!(snapshot_markers(&mut b).await.contains(&marker["data"]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_cross_device_mark_read(pool: PgPool) {
    cross_device_mark_read(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_cross_device_mark_read(pool: PgPool) {
    cross_device_mark_read(pool, true).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_clamped_monotonic_read(pool: PgPool) {
    clamped_monotonic_read(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_clamped_monotonic_read(pool: PgPool) {
    clamped_monotonic_read(pool, true).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_self_send_advances_read(pool: PgPool) {
    self_send_advances_read(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_self_send_advances_read(pool: PgPool) {
    self_send_advances_read(pool, true).await;
}

async fn revoked_read_states(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let parent = f.channel(&mut owner, "scoped").await;
    f.set_scope(
        &mut owner,
        &parent,
        json!(["view_channel", "send_messages"]),
    )
    .await;
    let child = thread(&mut owner, &parent).await;
    send_message(&mut owner, &child).await;
    let group = request(
        &mut owner,
        json!({"type":"create_group_dm","members":[{"account_id":f.member}]}),
        "group_dm_created",
    )
    .await["conversation"]["id"]
        .clone();
    send_message(&mut owner, &group).await;
    let mut member = f.connect(f.member, wt).await;
    let mut retained = Vec::new();
    for conversation in [&parent, &child, &group] {
        let reply = request(
            &mut member,
            mark_read(conversation, 1),
            "read_state_updated",
        )
        .await;
        assert_eq!(reply["read_seq"], 1);
        retained.push((conversation, f.marker(conversation).await));
    }
    let mut before = f.snapshot_connection(f.member, wt).await;
    let markers = snapshot_markers(&mut before).await;
    for conversation in [&parent, &child, &group] {
        assert!(
            markers
                .iter()
                .any(|row| row["conversation_id"] == *conversation && row["read_seq"] == 1)
        );
    }
    f.set_scope(&mut owner, &parent, json!([])).await;
    request(
        &mut member,
        json!({"type":"leave_group_dm","conversation_id":group}),
        "group_dm_left",
    )
    .await;
    let mut after = f.snapshot_connection(f.member, wt).await;
    let markers = snapshot_markers(&mut after).await;
    for (conversation, stored) in retained {
        assert!(
            markers
                .iter()
                .all(|row| row["conversation_id"] != *conversation)
        );
        assert_eq!(f.marker(conversation).await, stored);
        let reply = request(&mut member, mark_read(conversation, 2), "error").await;
        assert_eq!(reply["code"], "forbidden");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_revoked_read_states(pool: PgPool) {
    revoked_read_states(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_revoked_read_states(pool: PgPool) {
    revoked_read_states(pool, true).await;
}

async fn browser_thread_rollup(pool: PgPool, wt: bool) {
    let f = Fixture::new(pool).await;
    let mut owner = f.connect(f.owner, wt).await;
    let parent = f.channel(&mut owner, "community").await;
    let child = thread(&mut owner, &parent).await;
    send_message(&mut owner, &child).await;
    send_message(&mut owner, &child).await;

    let (_, ticket) = wt_ticket(&f.chat, f.member, 3600).await;
    let mut b = if wt {
        let (session, send, control, task) = wt_open(f.chat.clone(), &ticket, 512 * 1024).await;
        Slice2Client::Wt(Box::new(Slice2Wt {
            session,
            control,
            _send: send,
            task,
        }))
    } else {
        let mut socket = connect_tls(f.chat.clone()).await;
        send(&mut socket, hello(&ticket, 2)).await;
        Slice2Client::Wss(Box::new(socket))
    };
    let mut browser = chat_core::v2::BrowserClient::new();
    let welcome = b.next().await;
    assert_eq!(welcome["type"], "welcome");
    browser.receive(&welcome.to_string(), 0.0, 0.0);
    let mut outgoing: Vec<Value> = Vec::new();
    timeout(Duration::from_secs(10), async {
        loop {
            let frame = b.next().await;
            let requests: Vec<Value> =
                serde_json::from_str(&browser.receive(&frame.to_string(), 0.0, 0.0)).unwrap();
            outgoing.extend(requests);
            assert!(!browser.take_reconnect(), "{frame}");
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
    })
    .await
    .unwrap();
    let view: Value = serde_json::from_str(&browser.view()).unwrap();
    let parent_view = view["uncategorized_channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|channel| channel["id"] == parent)
        .unwrap();
    assert_eq!(parent_view["has_unread_threads"], true);
    if let Some(frame) = browser.select_conversation(parent.as_str().unwrap()) {
        outgoing.push(serde_json::from_str(&frame).unwrap());
    }
    let history = outgoing
        .into_iter()
        .find(|frame| frame["type"] == "history" && frame["conversation_id"] == parent)
        .unwrap();
    let reply = mutation_reply(&mut b, history).await;
    assert_eq!(reply["type"], "history_page");
    browser.receive(&reply.to_string(), 1.0, 1.0);
    assert!(!browser.take_reconnect());
    let view: Value = serde_json::from_str(&browser.view()).unwrap();
    let message = &view["active_conversation"]["messages"][0];
    assert_eq!(message["thread"]["id"], child);
    assert_eq!(message["thread"]["unread_count"], 2);
    assert_eq!(message["thread"]["has_unread"], true);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wss_browser_thread_rollup(pool: PgPool) {
    browser_thread_rollup(pool, false).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires local PostgreSQL"]
async fn wt_browser_thread_rollup(pool: PgPool) {
    browser_thread_rollup(pool, true).await;
}
