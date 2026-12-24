use super::*;
use chat_core::v2::{self, ClientMessage, ErrorCode, Limits, Peer, ProtocolError, ServerMessage};
use serde_json::Value;
use tokio::time::{Instant, timeout_at};

// Allow a bounded oversize message to reach application validation. Larger
// frames/messages are framing failures handled by the WebSocket adapter.
pub(super) const ADAPTER_CAP: usize = 2 * v2::MAX_FRAME_BYTES;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct AccessEntry {
    channel_id: Option<Uuid>,
    epoch: u64,
}

fn stage(_chat: &Chat, name: &'static str) {
    tracing::debug!(stage = name, "v2 handshake");
    #[cfg(test)]
    if let Some(sender) = &_chat.stages {
        let _ = sender.send(name);
    }
}

enum Inbound {
    Json(Value, usize),
    Error(ErrorCode, bool, Option<Uuid>),
    Closed,
}

fn decode(text: &str) -> Inbound {
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => {
            if text.len() > v2::MAX_FRAME_BYTES {
                Inbound::Error(ErrorCode::MessageTooLarge, false, request_id(&value))
            } else {
                Inbound::Json(value, text.len())
            }
        }
        _ => Inbound::Error(ErrorCode::BadRequest, true, None),
    }
}

async fn receive(socket: &mut WebSocket) -> Inbound {
    loop {
        match socket.recv().await {
            Some(Ok(Message::Text(text))) => return decode(text.as_str()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            None | Some(Ok(Message::Close(_))) => return Inbound::Closed,
            _ => return Inbound::Error(ErrorCode::BadRequest, true, None),
        }
    }
}

fn error(code: ErrorCode, request_id: Option<Uuid>) -> ServerMessage {
    ServerMessage::Error {
        request_id,
        error: ProtocolError::new(code, format!("{code:?}")),
    }
}

async fn write(socket: &mut WebSocket, message: &ServerMessage) -> Result<()> {
    let json = serde_json::to_string(message)?;
    ensure!(
        json.len() <= v2::MAX_FRAME_BYTES,
        "oversized server message"
    );
    timeout(WRITE_TIMEOUT, socket.send(Message::Text(json.into()))).await??;
    Ok(())
}

async fn close(socket: &mut WebSocket, code: ErrorCode) -> Result<()> {
    // Both best-effort frames share one teardown deadline. Returning drops
    // the transport even when the peer cannot receive either frame.
    let _ = timeout(WRITE_TIMEOUT, async {
        let _ = write(socket, &error(code, None)).await;
        let _ = socket.send(Message::Close(None)).await;
    })
    .await;
    Ok(())
}

fn request_id(value: &Value) -> Option<Uuid> {
    value
        .get("request_id")
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
}

pub(super) async fn dispatch(chat: &Chat, socket: &mut WebSocket) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(v2::HELLO_TIMEOUT_SECS);
    let mut v2_selected = false;
    loop {
        match timeout_at(deadline, receive(socket)).await {
            Err(_) | Ok(Inbound::Closed) => return Ok(()),
            Ok(Inbound::Error(code, true, _)) => return close(socket, code).await,
            Ok(Inbound::Error(code, false, id)) => {
                v2_selected = true;
                write(socket, &error(code, id)).await?;
            }
            Ok(Inbound::Json(value, encoded_len)) => {
                if !v2_selected && value["type"] == "open" {
                    if encoded_len > 32 * 1024 {
                        return super::reject(socket, "Oversized v1 request.").await;
                    }
                    return super::serve(chat, socket, serde_json::from_value(value)?).await;
                }
                v2_selected = true;
                if value["type"] == "hello" {
                    let Ok(ClientMessage::Hello {
                        versions, ticket, ..
                    }) = serde_json::from_value(value)
                    else {
                        return close(socket, ErrorCode::BadRequest).await;
                    };
                    return handshake(chat, socket, versions, ticket).await;
                }
                write(socket, &error(ErrorCode::NotReady, request_id(&value))).await?;
            }
        }
    }
}

async fn invalid_session(chat: &Chat, id: Uuid) -> Result<ErrorCode> {
    let status: Option<(bool, bool)> = sqlx::query_as(
        "SELECT revoked_at IS NOT NULL, expires_at <= now() OR last_used_at <= now() - interval '30 days' FROM sessions WHERE id = $1"
    ).bind(id).fetch_optional(&chat.pool).await?;
    Ok(match status {
        Some((true, _)) => ErrorCode::SessionRevoked,
        Some((false, true)) => ErrorCode::SessionExpired,
        _ => ErrorCode::InvalidTicket,
    })
}

async fn revoked(live: &mut LiveGuard) -> ErrorCode {
    loop {
        if let Some(reason) = live.revoked.borrow().as_deref() {
            return if reason == "session_expired" {
                ErrorCode::SessionExpired
            } else {
                ErrorCode::SessionRevoked
            };
        }
        if live.revoked.changed().await.is_err() {
            return ErrorCode::SessionRevoked;
        }
    }
}

async fn handshake(
    chat: &Chat,
    socket: &mut WebSocket,
    versions: Vec<u32>,
    ticket: String,
) -> Result<()> {
    stage(chat, "negotiate");
    if !versions.contains(&v2::VERSION) {
        return close(socket, ErrorCode::UnsupportedVersion).await;
    }
    stage(chat, "redeem");
    let Some(meta) = chat.auth.redeem_ticket(&ticket) else {
        return close(socket, ErrorCode::InvalidTicket).await;
    };
    let mut live = chat.revocation.register(meta.session_id, meta.account_id);
    stage(chat, "register");
    let result = tokio::select! {
        biased;
        code = revoked(&mut live) => Ok(Some(code)),
        result = established(chat, socket, meta) => result,
    };
    drop(live);
    match result {
        Ok(Some(code)) => close(socket, code).await,
        Ok(None) => Ok(()),
        Err(error) => {
            tracing::debug!(%error, "v2 session failed");
            close(socket, ErrorCode::Internal).await
        }
    }
}

async fn established(
    chat: &Chat,
    socket: &mut WebSocket,
    meta: crate::auth::TicketMeta,
) -> Result<Option<ErrorCode>> {
    #[cfg(test)]
    if let Some(gate) = &chat.registration_gate {
        let _permit = gate.acquire().await?;
    }
    stage(chat, "validate");
    let Some(session) = chat.auth.validate_session_id(meta.session_id).await? else {
        return invalid_session(chat, meta.session_id).await.map(Some);
    };
    if session.account_id != meta.account_id {
        return Ok(Some(ErrorCode::InvalidTicket));
    }
    let Some(seconds) = chat.auth.session_expires_in(session.id).await? else {
        return invalid_session(chat, session.id).await.map(Some);
    };
    let expiry = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
    tokio::select! {
        biased;
        _ = tokio::time::sleep_until(expiry) => Ok(Some(ErrorCode::SessionExpired)),
        result = welcomed(chat, socket, session) => result,
    }
}

async fn welcomed(
    chat: &Chat,
    socket: &mut WebSocket,
    session: crate::auth::Session,
) -> Result<Option<ErrorCode>> {
    stage(chat, "access");
    let projection = store::access_for_account(&chat.pool, session.account_id).await?;
    {
        let mut access = chat.access.lock().unwrap();
        let channel_id = projection.map(|access| access.channel_id);
        let entry = access.entry(session.account_id).or_insert(AccessEntry {
            channel_id,
            epoch: 0,
        });
        if entry.channel_id != channel_id {
            entry.channel_id = channel_id;
            entry.epoch += 1;
        }
    }
    stage(chat, "welcome");
    write(
        socket,
        &ServerMessage::Welcome {
            version: v2::VERSION,
            session_id: session.id,
            account_id: session.account_id,
            server: Peer {
                name: "roomchord".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            limits: Limits::default(),
        },
    )
    .await?;
    stage(chat, "subscribe");
    let mut subscription = chat.events.subscribe();
    let epoch = chat.access.lock().unwrap()[&session.account_id].epoch;
    let visibility = start_snapshot(chat, socket, session.account_id, epoch).await?;
    let mut touch = tokio::time::interval(Duration::from_secs(3600));
    touch.tick().await;
    loop {
        tokio::select! {
            _ = touch.tick() => {
                if chat.auth.validate_session_id(session.id).await?.is_none() {
                    return invalid_session(chat, session.id).await.map(Some);
                }
            }
            event = subscription.recv() => {
                match event {
                    Ok(event) if event.audience.contains(&session.account_id) && !visibility.visible(event.xid) => {
                        write(socket, &serde_json::from_value(event.message)?).await?;
                    }
                    Ok(_) => {}
                    Err(_) => return Ok(Some(ErrorCode::SlowConsumer)),
                }
            }
            inbound = receive(socket) => match inbound {
                Inbound::Closed => return Ok(None),
                Inbound::Error(code, true, _) => return Ok(Some(code)),
                Inbound::Error(code, false, id) => write(socket, &error(code, id)).await?,
                Inbound::Json(value, _) => {
                    let id = request_id(&value);
                    let response = match serde_json::from_value::<ClientMessage>(value) {
                        Ok(ClientMessage::Ping { request_id }) if request_id.get_version_num() == 7 => ServerMessage::Pong { request_id },
                        Ok(ClientMessage::History { request_id, conversation_id, before_seq, after_seq, limit })
                            if request_id.get_version_num() == 7 && (1..=v2::HISTORY_PAGE_MAX).contains(&limit)
                                && (before_seq.is_none() || after_seq.is_none()) =>
                        {
                            history_page(chat, session.account_id, request_id, conversation_id, before_seq, after_seq, limit).await?
                        }
                        _ => error(ErrorCode::BadRequest, id),
                    };
                    write(socket, &response).await?;
                }
            }
        }
    }
}

async fn history_page(
    chat: &Chat,
    account: Uuid,
    request_id: Uuid,
    conversation: Uuid,
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
) -> Result<ServerMessage> {
    if !store::access_for_account(&chat.pool, account)
        .await?
        .is_some_and(|access| access.channel_id == conversation)
    {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    }
    let mut rows = messages::history_v2(&chat.pool, conversation, before, after, limit).await?;
    let total = rows.len();
    rows.truncate(limit);
    loop {
        let has_more = rows.len() < total;
        let next_seq = has_more
            .then(|| rows.last().map(|message| message.seq))
            .flatten();
        if after.is_none() {
            rows.reverse();
        }
        let page = ServerMessage::HistoryPage {
            request_id,
            messages: rows,
            has_more,
            next_seq,
        };
        if serde_json::to_vec(&page)?.len() <= v2::TARGET_CHUNK_BYTES {
            return Ok(page);
        }
        let ServerMessage::HistoryPage { messages, .. } = page else {
            unreachable!()
        };
        rows = messages;
        if after.is_none() {
            rows.reverse();
        }
        rows.pop();
    }
}

async fn start_snapshot(
    chat: &Chat,
    socket: &mut WebSocket,
    account_id: Uuid,
    _epoch: u64,
) -> Result<snapshot::Visibility> {
    let (mut transaction, visibility) = snapshot::begin(&chat.pool).await?;
    stage(chat, "snapshot");
    #[cfg(test)]
    if let Some(gate) = &chat.snapshot_gate {
        let _permit = gate.acquire().await?;
    }
    let frames = snapshot::build(&mut transaction, account_id).await?;
    transaction.commit().await?;
    for frame in frames {
        write(socket, &frame).await?;
    }
    Ok(visibility)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message as Frame,
    };

    type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    fn chat(pool: PgPool) -> Chat {
        Chat::new(
            pool.clone(),
            HeaderValue::from_static("http://localhost"),
            Auth::new(pool.clone(), 1, 1, 100),
            Revocation::new(pool),
        )
    }

    async fn connect(chat: Chat) -> Client {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new()
            .route("/chat", axum::routing::get(super::super::upgrade))
            .with_state(chat);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        connect_async(format!("ws://{address}/chat"))
            .await
            .unwrap()
            .0
    }

    async fn send(client: &mut Client, value: Value) {
        client
            .send(Frame::Text(value.to_string().into()))
            .await
            .unwrap();
    }

    async fn response(client: &mut Client) -> Value {
        let frame = client.next().await.unwrap().unwrap();
        serde_json::from_str(frame.to_text().unwrap()).unwrap()
    }

    async fn expect_close(client: &mut Client, code: &str) {
        let value = response(client).await;
        assert_eq!(value["type"], "error");
        assert_eq!(value["code"], code);
        assert!(value.get("request_id").is_none());
        assert!(matches!(client.next().await, Some(Ok(Frame::Close(_)))));
    }

    fn hello(ticket: &str, version: u32) -> Value {
        json!({"type":"hello","versions":[version],"ticket":ticket,"client":{"name":"test","version":"1"},"future":true})
    }

    #[tokio::test]
    async fn pre_handshake_contract() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/test")
            .unwrap();
        let chat = chat(pool);
        let (ticket, _) = chat.auth.issue_ticket(Uuid::now_v7(), Uuid::now_v7());
        let mut client = connect(chat.clone()).await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        let value = response(&mut client).await;
        assert_eq!(value["code"], "not_ready");
        assert_eq!(value["request_id"], id.to_string());
        send(&mut client, hello(&ticket, 1)).await;
        expect_close(&mut client, "unsupported_version").await;
        assert!(chat.auth.redeem_ticket(&ticket).is_some());

        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        expect_close(&mut client, "invalid_ticket").await;

        let (expired, _) = chat.auth.issue_ticket(Uuid::now_v7(), Uuid::now_v7());
        chat.auth.expire_ticket(&expired);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&expired, 2)).await;
        expect_close(&mut client, "invalid_ticket").await;

        let mut client = connect(chat.clone()).await;
        let text = json!({"type":"ping","request_id":id,"padding":"x".repeat(v2::MAX_FRAME_BYTES)});
        send(&mut client, text).await;
        let value = response(&mut client).await;
        assert_eq!(value["type"], "error");
        assert_eq!(value["code"], "message_too_large");
        assert_eq!(value["request_id"], id.to_string());
        client.send(Frame::Text("{".into())).await.unwrap();
        expect_close(&mut client, "bad_request").await;

        let mut client = connect(chat).await;
        client.send(Frame::Binary(vec![1].into())).await.unwrap();
        expect_close(&mut client, "bad_request").await;
    }

    #[tokio::test]
    async fn rejects_over_cap_declared_length() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/test")
            .unwrap();
        let mut client = connect(chat(pool)).await;
        // FIN + text, masked, 64-bit payload length, followed by the mask.
        // Send only the header: the adapter must reject the declared length
        // before waiting for any payload bytes.
        let mut header = vec![0x81, 0xff];
        header.extend_from_slice(&((ADAPTER_CAP + 1) as u64).to_be_bytes());
        header.extend_from_slice(&[1, 2, 3, 4]);
        client.get_mut().write_all(&header).await.unwrap();
        expect_close(&mut client, "bad_request").await;
    }

    #[tokio::test(start_paused = true)]
    async fn hello_deadline() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/test")
            .unwrap();
        let mut client = connect(chat(pool)).await;
        tokio::time::advance(Duration::from_secs(9)).await;
        send(
            &mut client,
            json!({"type":"ping","request_id":Uuid::now_v7()}),
        )
        .await;
        assert_eq!(response(&mut client).await["code"], "not_ready");
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(!matches!(client.next().await, Some(Ok(Frame::Text(_)))));
    }
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn snapshot_filters_buffered_and_delayed_events(pool: PgPool) -> Result<()> {
        let account = Uuid::now_v7();
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Before')")
            .bind(account)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8; 32]).execute(&pool).await?;
        let mut chat = chat(pool.clone());
        let (stages_tx, mut stages) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages_tx);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        chat.snapshot_gate = Some(gate.clone());
        async fn change(pool: &PgPool, account: Uuid, name: &str) -> Result<snapshot::BusEvent> {
            let mut tx = pool.begin().await?;
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let version: i64 = sqlx::query_scalar(
                "UPDATE accounts SET display_name = $2 WHERE id = $1 RETURNING version",
            )
            .bind(account)
            .bind(name)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(snapshot::BusEvent {
                xid: xid.parse()?,
                audience: vec![account],
                message: json!({
                    "type":"event","kind":"user_upserted","entity":{"type":"user","key":account},
                    "version":version,"data":{"account_id":account,"display_name":name,"version":version}
                }),
            })
        }
        let delayed = change(&pool, account, "Visible").await?;
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        assert_eq!(response(&mut client).await["type"], "welcome");
        while stages.recv().await != Some("snapshot") {}
        let buffered = change(&pool, account, "Buffered").await?;
        chat.events.send(buffered)?;
        gate.add_permits(1);
        assert_eq!(response(&mut client).await["type"], "snapshot_begin");
        assert_eq!(
            response(&mut client).await["users"][0]["display_name"],
            "Visible"
        );
        assert_eq!(response(&mut client).await["type"], "snapshot_end");
        assert_eq!(
            response(&mut client).await["data"]["display_name"],
            "Buffered"
        );
        chat.events.send(delayed)?;
        let live = change(&pool, account, "Live").await?;
        chat.events.send(live)?;
        assert_eq!(response(&mut client).await["data"]["display_name"], "Live");
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn snapshot_filters_deleted_users(pool: PgPool) -> Result<()> {
        let account = Uuid::now_v7();
        let during = Uuid::now_v7();
        let before = Uuid::now_v7();
        let session = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        sqlx::query("INSERT INTO communities (id, slug) VALUES ($1, 'local')")
            .bind(community)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO channels (id, community_id, name) VALUES ($1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        for id in [account, during, before] {
            sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Original')")
                .bind(id)
                .execute(&pool)
                .await?;
            sqlx::query("INSERT INTO channel_members (channel_id, account_id) VALUES ($1, $2)")
                .bind(channel)
                .bind(id)
                .execute(&pool)
                .await?;
        }
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8; 32]).execute(&pool).await?;

        async fn mutate(
            pool: &PgPool,
            audience: Uuid,
            id: Uuid,
            delete: bool,
        ) -> Result<snapshot::BusEvent> {
            let mut tx = pool.begin().await?;
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let version: i64 = sqlx::query_scalar(if delete {
                "UPDATE accounts SET deleted_at = now() WHERE id = $1 RETURNING version"
            } else {
                "UPDATE accounts SET display_name = 'Updated' WHERE id = $1 RETURNING version"
            })
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            let mut message = json!({
                "type":"event","kind":if delete {"user_removed"} else {"user_upserted"},
                "entity":{"type":"user","key":id},"version":version,"data":{}
            });
            if !delete {
                message["data"] =
                    json!({"account_id":id,"display_name":"Updated","version":version});
            }
            Ok(snapshot::BusEvent {
                xid: xid.parse()?,
                audience: vec![audience],
                message,
            })
        }

        let delayed = mutate(&pool, account, before, false).await?;
        mutate(&pool, account, before, true).await?;
        let mut chat = chat(pool.clone());
        let (stages_tx, mut stages) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages_tx);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        chat.snapshot_gate = Some(gate.clone());
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        assert_eq!(response(&mut client).await["type"], "welcome");
        while stages.recv().await != Some("snapshot") {}

        let older = mutate(&pool, account, during, false).await?;
        let removal = mutate(&pool, account, during, true).await?;
        // Publish in reverse commit order while the snapshot is blocked.
        chat.events.send(removal)?;
        chat.events.send(older)?;
        gate.add_permits(1);

        let mut reducer = v2::SnapshotReducer::default();
        loop {
            let frame = response(&mut client).await;
            let end = frame["type"] == "snapshot_end";
            reducer.receive(serde_json::from_value(frame)?).unwrap();
            if end {
                break;
            }
        }
        assert!(
            reducer
                .state
                .entities()
                .any(|(kind, data)| kind == "user" && data["account_id"] == during.to_string())
        );
        assert!(
            !reducer
                .state
                .entities()
                .any(|(kind, data)| kind == "user" && data["account_id"] == before.to_string())
        );
        for kind in ["user_removed", "user_upserted"] {
            let frame = response(&mut client).await;
            assert_eq!(frame["kind"], kind);
            reducer.receive(serde_json::from_value(frame)?).unwrap();
        }

        // A live event on the same bus is a deterministic delivery fence for
        // the delayed upsert whose transaction is already snapshot-visible.
        chat.events.send(delayed)?;
        chat.events
            .send(mutate(&pool, account, account, false).await?)?;
        let frame = response(&mut client).await;
        assert_eq!(frame["entity"]["key"], account.to_string());
        reducer.receive(serde_json::from_value(frame)?).unwrap();

        let mut actual: Vec<(Uuid, String, i64)> = reducer
            .state
            .entities()
            .filter(|(kind, _)| *kind == "user")
            .map(|(_, data)| {
                (
                    serde_json::from_value(data["account_id"].clone()).unwrap(),
                    data["display_name"].as_str().unwrap().to_owned(),
                    data["version"].as_i64().unwrap(),
                )
            })
            .collect();
        actual.sort();
        let expected: Vec<(Uuid, String, i64)> = sqlx::query_as(
            "SELECT id, display_name, version FROM accounts WHERE deleted_at IS NULL ORDER BY id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(actual, expected);
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn listener_revokes_established_connection(pool: PgPool) -> Result<()> {
        let account = Uuid::now_v7();
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Test')")
            .bind(account)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8; 32]).execute(&pool).await?;
        let chat = chat(pool.clone());
        // Subscribe before connecting, with no periodic sweep to mask a
        // failure in the notification-driven revocation path.
        let listener = chat.revocation.start_listener_for_test().await;
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        for kind in [
            "welcome",
            "snapshot_begin",
            "snapshot_chunk",
            "snapshot_end",
        ] {
            assert_eq!(response(&mut client).await["type"], kind);
        }
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"pong","request_id":id})
        );
        assert_eq!(chat.revocation.live_count(session), 1);

        timeout(Duration::from_secs(2), async {
            let mut tx = pool.begin().await?;
            sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
                .bind(session)
                .execute(&mut *tx)
                .await?;
            crate::auth::notify_session_revoked(&mut tx, account).await?;
            tx.commit().await?;
            expect_close(&mut client, "session_revoked").await;
            // Observe the actual transport shutdown without replying to close.
            assert_eq!(client.get_mut().read(&mut [0; 1]).await?, 0);
            assert_eq!(chat.revocation.live_count(session), 0);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        listener.abort();
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn handshake_order_and_revocation(pool: PgPool) {
        let account = Uuid::now_v7();
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Test')")
            .bind(account)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8; 32]).execute(&pool).await.unwrap();
        let mut chat = chat(pool.clone());
        let (tx, mut stages) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(tx);
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        let welcome = response(&mut client).await;
        assert_eq!(welcome["type"], "welcome");
        assert_eq!(welcome["session_id"], session.to_string());
        assert_eq!(
            welcome["limits"],
            json!({"max_frame_bytes":262144,"target_chunk_bytes":196608,"max_body_bytes":4096,"history_page_max":100})
        );
        for stage in [
            "negotiate",
            "redeem",
            "register",
            "validate",
            "access",
            "welcome",
            "subscribe",
            "snapshot",
        ] {
            assert_eq!(stages.recv().await, Some(stage));
        }
        assert_eq!(response(&mut client).await["type"], "snapshot_begin");
        assert_eq!(response(&mut client).await["type"], "snapshot_chunk");
        assert_eq!(response(&mut client).await["type"], "snapshot_end");
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"pong","request_id":id})
        );
        drop(client);
        timeout(Duration::from_secs(2), async {
            while chat.revocation.live_count(session) != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        chat.registration_gate = Some(gate.clone());
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        for stage in ["negotiate", "redeem", "register"] {
            assert_eq!(stages.recv().await, Some(stage));
        }
        assert!(chat.revocation.live_count(session) >= 1);
        sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
            .bind(session)
            .execute(&pool)
            .await
            .unwrap();
        gate.add_permits(1);
        expect_close(&mut client, "session_revoked").await;
        assert_eq!(chat.revocation.live_count(session), 0);
    }
}
