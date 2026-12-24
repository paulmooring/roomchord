use super::*;
use backpressure::{Backpressure, OutboundItem};
use chat_core::v2::{self, ClientMessage, ErrorCode, Limits, Peer, ProtocolError, ServerMessage};
use serde_json::Value;
use std::collections::VecDeque;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, timeout_at};

// Allow a bounded oversize message to reach application validation. Larger
// frames/messages are framing failures handled by the WebSocket adapter.
pub(super) const ADAPTER_CAP: usize = 2 * v2::MAX_FRAME_BYTES;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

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
            close(
                socket,
                if error.is::<tokio::time::error::Elapsed>() {
                    ErrorCode::SlowConsumer
                } else {
                    ErrorCode::Internal
                },
            )
            .await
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
    let entry = chat
        .access
        .initialize(&chat.pool, session.account_id)
        .await?;
    let (abort, mut cancelled) = watch::channel(());
    let _registration = entry.track(abort);
    tokio::select! {
        biased;
        _ = cancelled.changed() => Ok(Some(ErrorCode::SlowConsumer)),
        result = run_session(chat, socket, session, &entry) => result,
    }
}

async fn run_session(
    chat: &Chat,
    socket: &mut WebSocket,
    session: crate::auth::Session,
    entry: &access::AccessEntry,
) -> Result<Option<ErrorCode>> {
    let mut changes = entry.changes.subscribe();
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
    let mut coordinator = Backpressure::new();
    let mut subscription = chat.events.subscribe();
    let mut touch = tokio::time::interval(Duration::from_secs(3600));
    touch.tick().await;
    let mut rebuilds = 0;
    'resync: loop {
        changes.borrow_and_update();
        let epoch = entry.read().await?.epoch;
        let mut builder = Box::pin(start_snapshot(chat, session.account_id));
        let mut visibility = None;
        let mut frames = VecDeque::new();
        let mut active_snapshot = None;
        loop {
            tokio::select! {
                biased;
                _ = changes.changed() => {
                    let state = entry.read().await?;
                    if state.epoch != epoch {
                        drop(state);
                        if coordinator.snapshotting() {
                            rebuilds += 1;
                            if rebuilds >= 3 {
                                return Ok(Some(ErrorCode::Internal));
                            }
                        }
                        coordinator.enter_snapshot();
                        subscription = chat.events.subscribe();
                        signal_resync(socket, active_snapshot).await?;
                        continue 'resync;
                    }
                }
                _ = touch.tick() => {
                    if chat.auth.validate_session_id(session.id).await?.is_none() {
                        return invalid_session(chat, session.id).await.map(Some);
                    }
                }
                inbound = receive(socket) => match inbound {
                    Inbound::Closed => return Ok(None),
                    Inbound::Error(code, true, _) => return Ok(Some(code)),
                    Inbound::Error(code, false, id) => write(socket, &error(code, id)).await?,
                    Inbound::Json(value, _) => {
                        let id = request_id(&value);
                        let request = serde_json::from_value::<ClientMessage>(value);
                        if matches!(&request, Ok(ClientMessage::SendMessage { .. } | ClientMessage::Resnapshot { .. } | ClientMessage::RequestStatus { .. }))
                            && id.is_some_and(|id| id.get_version_num() == 7)
                            && !chat.backpressure.lock().unwrap().allow(session.account_id)
                        {
                            let mut err = ProtocolError::new(ErrorCode::RateLimited, "Request rate exceeded");
                            err.retry_after_ms = Some(100);
                            write(socket, &ServerMessage::Error { request_id: id, error: err }).await?;
                            continue;
                        }
                        let target = match &request {
                            Ok(ClientMessage::History { conversation_id, .. } | ClientMessage::SendMessage { conversation_id, .. }) => Some(*conversation_id),
                            _ => None,
                        };
                        let mut status_targets = Vec::new();
                        let mut response = match request {
                            Ok(ClientMessage::Resnapshot { request_id }) if request_id.get_version_num() == 7 => {
                                let rebuild = coordinator.record_resnapshot_started();
                                if rebuild {
                                    subscription = chat.events.subscribe();
                                }
                                write(socket, &ServerMessage::ResnapshotStarted { request_id }).await?;
                                if rebuild {
                                    continue 'resync;
                                }
                                continue;
                            }
                            Ok(ClientMessage::Ping { request_id }) if request_id.get_version_num() == 7 => ServerMessage::Pong { request_id },
                            Ok(ClientMessage::History { request_id, conversation_id, before_seq, after_seq, limit })
                                if request_id.get_version_num() == 7 && (1..=v2::HISTORY_PAGE_MAX).contains(&limit)
                                    && (before_seq.is_none() || after_seq.is_none()) =>
                            {
                                history_page(chat, session.account_id, request_id, conversation_id, before_seq, after_seq, limit).await?
                            }
                            Ok(ClientMessage::SendMessage { request_id, conversation_id, body })
                                if request_id.get_version_num() == 7 && valid_body(&body) =>
                            {
                                match chat.requests.send_message(session.account_id, request_id, conversation_id, body).await {
                                    Ok(request::RequestOutcome::Inserted { request_id, response } | request::RequestOutcome::Duplicate { request_id, response }) => {
                                        if store::access_for_account(&chat.pool, session.account_id).await?.is_some_and(|a| a.channel_id == conversation_id) {
                                            serde_json::from_value(response)?
                                        } else {
                                            error(ErrorCode::Forbidden, Some(request_id))
                                        }
                                    }
                                    Ok(request::RequestOutcome::Conflict { request_id }) => error(ErrorCode::IdempotencyConflict, Some(request_id)),
                                    Ok(request::RequestOutcome::Forbidden) => error(ErrorCode::Forbidden, Some(request_id)),
                                    Err(err) => {
                                        tracing::warn!(%err, "request failed");
                                        error(ErrorCode::Internal, Some(request_id))
                                    }
                                }
                            }
                            Ok(ClientMessage::RequestStatus { request_id, request_ids })
                                if request_id.get_version_num() == 7 && request_ids.len() <= 100 =>
                            {
                                match chat.requests.status_with_targets(session.account_id, &request_ids).await {
                                    Ok(results) => {
                                        let (results, targets) = results.into_iter().unzip();
                                        status_targets = targets;
                                        ServerMessage::RequestStatus { request_id, results }
                                    },
                                    Err(err) => {
                                        tracing::warn!(%err, "request status lookup failed");
                                        error(ErrorCode::Internal, Some(request_id))
                                    }
                                }
                            }
                            _ => error(ErrorCode::BadRequest, id),
                        };
                        let state = entry.read().await?;
                        if matches!(response, ServerMessage::HistoryPage { .. } | ServerMessage::Ack { .. })
                            && state.channel_id != target
                        {
                            response = error(ErrorCode::Forbidden, id);
                        }
                        if let ServerMessage::RequestStatus { results, .. } = &mut response {
                            for (result, target) in results.iter_mut().zip(status_targets) {
                                if matches!(result.status, v2::RequestStatus::Completed)
                                    && (target.is_none() || state.channel_id != target)
                                {
                                    result.status = v2::RequestStatus::Forbidden;
                                    result.response = None;
                                }
                            }
                        }
                        write(socket, &response).await?;
                        drop(state);
                    }
                },
                event = subscription.recv() => {
                    let overflow = match event {
                        Ok(event) if event.audience.contains(&session.account_id) => {
                            let kind: v2::EventKind = serde_json::from_value(event.message["kind"].clone())?;
                            if matches!(kind, v2::EventKind::ResyncRequired) {
                                coordinator.enter_snapshot();
                                subscription = chat.events.subscribe();
                                signal_resync(socket, active_snapshot).await?;
                                continue 'resync;
                            }
                            if visibility.as_ref().is_some_and(|window: &snapshot::Visibility| window.visible(event.xid)) {
                                false
                            } else {
                                let overflow = coordinator.push(OutboundItem {
                                    xid: event.xid,
                                    encoded: serde_json::to_vec(&event.message)?.into(),
                                }).is_err();
                                #[cfg(test)]
                                if !overflow {
                                    stage(chat, "buffered");
                                }
                                overflow
                            }
                        }
                        Ok(_) => false,
                        Err(RecvError::Lagged(_)) => true,
                        Err(RecvError::Closed) => return Ok(None),
                    };
                    if overflow {
                        coordinator.on_overflow();
                        if coordinator.should_close_slow_consumer() {
                            return Ok(Some(ErrorCode::SlowConsumer));
                        }
                        subscription = chat.events.subscribe();
                        signal_resync(socket, active_snapshot).await?;
                        continue 'resync;
                    }
                }
                result = &mut builder, if visibility.is_none() => {
                    let (window, snapshot_frames) = result?;
                    visibility = Some(window);
                    frames = snapshot_frames.into();
                }
                _ = std::future::ready(()), if !frames.is_empty() => {
                    #[cfg(test)]
                    if matches!(frames.front(), Some(ServerMessage::SnapshotChunk { index: 1, .. }))
                        && let Some(gate) = &chat.chunk_gate
                    {
                        stage(chat, "second_chunk");
                        let _permit = gate.acquire().await?;
                    }
                    let state = entry.read().await?;
                    if state.epoch != epoch {
                        drop(state);
                        rebuilds += 1;
                        if rebuilds >= 3 {
                            return Ok(Some(ErrorCode::Internal));
                        }
                        coordinator.enter_snapshot();
                        subscription = chat.events.subscribe();
                        if let Some(snapshot_id) = active_snapshot {
                            write(socket, &ServerMessage::SnapshotAborted { snapshot_id }).await?;
                        }
                        continue 'resync;
                    }
                    let frame = frames.pop_front().unwrap();
                    if let ServerMessage::SnapshotBegin { snapshot_id, .. } = &frame {
                        active_snapshot = Some(*snapshot_id);
                    }
                    write(socket, &frame).await?;
                    drop(state);
                    if frames.is_empty() {
                        rebuilds = 0;
                        active_snapshot = None;
                        coordinator.finish_snapshot();
                    }
                }
                _ = std::future::ready(()), if coordinator.has_live_events() => {
                    let item = coordinator.pop().unwrap();
                    let state = entry.read().await?;
                    let event: Value = serde_json::from_slice(&item.encoded)?;
                    let own_user = event["entity"]["type"] == "user"
                        && event["entity"]["key"].as_str().and_then(|id| id.parse::<Uuid>().ok()) == Some(session.account_id);
                    let allowed = own_user || state.channel_id.is_some_and(|channel| {
                        event["entity"]["type"] != "conversation"
                            || event["entity"]["key"].as_str().and_then(|id| id.parse::<Uuid>().ok()) == Some(channel)
                    });
                    if state.epoch == epoch && allowed && !visibility.as_ref().unwrap().visible(item.xid) {
                        ensure!(item.encoded.len() <= v2::MAX_FRAME_BYTES, "oversized server message");
                        timeout(WRITE_TIMEOUT, socket.send(Message::Text(item.encoded.try_into()?))).await??;
                    }
                }
            }
        }
    }
}

async fn signal_resync(socket: &mut WebSocket, active_snapshot: Option<Uuid>) -> Result<()> {
    write(
        socket,
        &ServerMessage::Event {
            kind: v2::EventKind::ResyncRequired,
            entity: None,
            version: None,
            data: None,
        },
    )
    .await?;
    if let Some(snapshot_id) = active_snapshot {
        write(socket, &ServerMessage::SnapshotAborted { snapshot_id }).await?;
    }
    Ok(())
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
    let cache = &chat.history_cache;
    let cached = cache.is_cached(conversation);
    let refresh = cached
        && (before
            .is_some_and(|cursor| cache.min_seq(conversation).is_some_and(|min| cursor < min))
            || after.is_some_and(|cursor| {
                cache.max_seq(conversation).is_some_and(|max| {
                    cursor.saturating_sub(max) > history_cache::GAP_REFRESH_THRESHOLD
                })
            }));
    if refresh {
        cache.clear(conversation);
    }
    // A cache hit must cover the entire requested range, including lookahead.
    // Latest requests need SQL to establish the current high watermark.
    let cached_rows = cache.get_page(conversation, before, after, limit + 1);
    let rows = match cached_rows {
        Some(rows) if !refresh && complete_cached_page(&rows, before, after, limit) => rows,
        _ => {
            let sql_rows =
                messages::history_v2(&chat.pool, conversation, before, after, limit).await?;
            if cached {
                cache.insert_messages(conversation, sql_rows.clone());
                // The SQL range is authoritative, including its lookahead and end.
                // Concurrent inserts or a stale cache must not extend that range.
                cache
                    .get_page(conversation, before, after, limit + 1)
                    .map(|mut rows| {
                        if before.is_none() && after.is_none() {
                            rows.reverse();
                        }
                        rows
                    })
                    .filter(|rows| {
                        rows.iter()
                            .map(|row| row.seq)
                            .eq(sql_rows.iter().map(|row| row.seq))
                    })
                    .unwrap_or(sql_rows)
            } else {
                if let Some(seq) = sql_rows.iter().map(|row| row.seq).max() {
                    cache.update_last_seq(conversation, seq);
                }
                sql_rows
            }
        }
    };
    history_response(request_id, rows, before, after, limit)
}

fn complete_cached_page(
    rows: &[v2::Message],
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
) -> bool {
    if rows.len() != limit + 1 {
        return false;
    }
    if let Some(cursor) = after {
        rows.iter()
            .map(|row| row.seq)
            .eq((1..=rows.len()).map(|offset| cursor.saturating_add(offset as i64)))
    } else if let Some(cursor) = before {
        rows.iter()
            .map(|row| row.seq)
            .eq((1..=rows.len()).map(|offset| cursor.saturating_sub(offset as i64)))
    } else {
        false
    }
}

fn history_response(
    request_id: Uuid,
    mut rows: Vec<v2::Message>,
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
) -> Result<ServerMessage> {
    let total = rows.len();
    rows.truncate(limit);
    loop {
        let has_more = rows.len() < total;
        let next_seq = has_more
            .then(|| rows.last().map(|message| message.seq))
            .flatten();
        if before.is_none() && after.is_none() {
            rows.reverse();
        }
        let at_least_one = rows.len() <= 1;
        let page = ServerMessage::HistoryPage {
            request_id,
            messages: rows,
            has_more,
            next_seq,
        };
        if serde_json::to_vec(&page)?.len() <= v2::TARGET_CHUNK_BYTES || at_least_one {
            return Ok(page);
        }
        let ServerMessage::HistoryPage { messages, .. } = page else {
            unreachable!()
        };
        rows = messages;
        if before.is_none() && after.is_none() {
            rows.reverse();
        }
        rows.pop();
    }
}

async fn start_snapshot(
    chat: &Chat,
    account_id: Uuid,
) -> Result<(snapshot::Visibility, Vec<ServerMessage>)> {
    let (mut transaction, visibility) = snapshot::begin(&chat.pool).await?;
    stage(chat, "snapshot");
    #[cfg(test)]
    if let Some(gate) = &chat.snapshot_gate {
        let _permit = gate.acquire().await?;
    }
    let frames = snapshot::build(&mut transaction, account_id).await?;
    transaction.commit().await?;
    Ok((visibility, frames))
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
    async fn backpressure_fixture(
        pool: PgPool,
    ) -> (
        Chat,
        Uuid,
        Client,
        Arc<tokio::sync::Semaphore>,
        tokio::sync::mpsc::UnboundedReceiver<&'static str>,
    ) {
        let (mut chat, account, _) = history_fixture(pool).await;
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8; 32]).execute(&chat.pool).await.unwrap();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        chat.snapshot_gate = Some(gate.clone());
        let (tx, mut stages) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(tx);
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        assert_eq!(response(&mut client).await["type"], "welcome");
        wait_stage(&mut stages, "snapshot").await;
        (chat, account, client, gate, stages)
    }

    async fn wait_stage(
        stages: &mut tokio::sync::mpsc::UnboundedReceiver<&'static str>,
        stage: &str,
    ) {
        timeout(Duration::from_secs(5), async {
            while stages.recv().await.unwrap() != stage {}
        })
        .await
        .unwrap();
    }

    fn test_event(chat: &Chat, account: Uuid) {
        chat.events
            .send(snapshot::BusEvent {
                xid: u64::MAX,
                audience: vec![account],
                message: json!({"type":"event","kind":"user_upserted"}),
            })
            .unwrap();
    }

    async fn fill_queue(
        chat: &Chat,
        account: Uuid,
        stages: &mut tokio::sync::mpsc::UnboundedReceiver<&'static str>,
    ) {
        for _ in 0..backpressure::QUEUE_MAX_EVENTS {
            test_event(chat, account);
            wait_stage(stages, "buffered").await;
        }
    }

    async fn finish_snapshot(client: &mut Client, gate: &tokio::sync::Semaphore) {
        gate.add_permits(1);
        assert_eq!(response(client).await["type"], "snapshot_begin");
        while response(client).await["type"] != "snapshot_end" {}
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_overflow_resync_required(pool: PgPool) {
        let (chat, account, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        fill_queue(&chat, account, &mut stages).await;
        test_event(&chat, account);
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        wait_stage(&mut stages, "snapshot").await;
        finish_snapshot(&mut client, &gate).await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"pong","request_id":id})
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_byte_overflow(pool: PgPool) {
        let (chat, account, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        let message = json!({"type":"event","kind":"user_upserted","data":"x".repeat(128 * 1024)});
        let count = backpressure::QUEUE_MAX_BYTES / serde_json::to_vec(&message).unwrap().len();
        for _ in 0..count {
            chat.events
                .send(snapshot::BusEvent {
                    xid: u64::MAX,
                    audience: vec![account],
                    message: message.clone(),
                })
                .unwrap();
            wait_stage(&mut stages, "buffered").await;
        }
        chat.events
            .send(snapshot::BusEvent {
                xid: u64::MAX,
                audience: vec![account],
                message,
            })
            .unwrap();
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        wait_stage(&mut stages, "snapshot").await;
        finish_snapshot(&mut client, &gate).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_bus_lag(pool: PgPool) {
        let (chat, account, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        // Publish to another account so only bus lag can trigger recovery.
        let other = Uuid::now_v7();
        assert_ne!(account, other);
        for _ in 0..=backpressure::QUEUE_MAX_EVENTS {
            test_event(&chat, other);
        }
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        wait_stage(&mut stages, "snapshot").await;
        finish_snapshot(&mut client, &gate).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_server_resync_does_not_strike(pool: PgPool) {
        let (chat, account, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        for _ in 0..2 {
            chat.events
                .send(snapshot::BusEvent {
                    xid: 0,
                    audience: vec![account],
                    message: json!({"type":"event","kind":"resync_required"}),
                })
                .unwrap();
            assert_eq!(response(&mut client).await["kind"], "resync_required");
            wait_stage(&mut stages, "snapshot").await;
        }
        fill_queue(&chat, account, &mut stages).await;
        test_event(&chat, account);
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        wait_stage(&mut stages, "snapshot").await;
        finish_snapshot(&mut client, &gate).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_second_overflow_closes_slow_consumer(pool: PgPool) {
        let (chat, account, mut client, _, mut stages) = backpressure_fixture(pool).await;
        fill_queue(&chat, account, &mut stages).await;
        test_event(&chat, account);
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        wait_stage(&mut stages, "snapshot").await;
        fill_queue(&chat, account, &mut stages).await;
        test_event(&chat, account);
        expect_close(&mut client, "slow_consumer").await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_resnapshot_coalescing(pool: PgPool) {
        let (_, _, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        for _ in 0..2 {
            let id = Uuid::now_v7();
            send(&mut client, json!({"type":"resnapshot","request_id":id})).await;
            assert_eq!(
                response(&mut client).await,
                json!({"type":"resnapshot_started","request_id":id})
            );
        }
        finish_snapshot(&mut client, &gate).await;
        assert!(stages.try_recv().is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_resnapshot_rate_rule(pool: PgPool) {
        let (_, _, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        finish_snapshot(&mut client, &gate).await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"resnapshot","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"resnapshot_started","request_id":id})
        );
        wait_stage(&mut stages, "snapshot").await;
        finish_snapshot(&mut client, &gate).await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"resnapshot","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"resnapshot_started","request_id":id})
        );
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"pong","request_id":id})
        );
        assert!(stages.try_recv().is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_responses_outside_queue(pool: PgPool) {
        let (chat, account, mut client, _, mut stages) = backpressure_fixture(pool).await;
        fill_queue(&chat, account, &mut stages).await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(
            response(&mut client).await,
            json!({"type":"pong","request_id":id})
        );
        let id = Uuid::now_v7();
        send(
            &mut client,
            json!({"type":"request_status","request_id":id,"request_ids":[]}),
        )
        .await;
        let status = response(&mut client).await;
        assert_eq!(status["type"], "request_status");
        assert_eq!(status["request_id"], id.to_string());

        let channel = store::access_for_account(&chat.pool, account)
            .await
            .unwrap()
            .unwrap()
            .channel_id;
        let id = Uuid::now_v7();
        send(
            &mut client,
            json!({"type":"history","request_id":id,"conversation_id":channel,"limit":10}),
        )
        .await;
        assert_eq!(response(&mut client).await["type"], "history_page");

        let id = Uuid::now_v7();
        send(
            &mut client,
            json!({"type":"send_message","request_id":id,"conversation_id":channel,"body":"hello"}),
        )
        .await;
        let ack = response(&mut client).await;
        assert_eq!(ack["type"], "ack");
        assert_eq!(ack["request_id"], id.to_string());
        assert_eq!(response(&mut client).await["kind"], "resync_required");
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn backpressure_rate_limit_mutating_requests(pool: PgPool) {
        let (_, _, mut client, _, _) = backpressure_fixture(pool).await;
        let ids: Vec<_> = (0..31).map(|_| Uuid::now_v7()).collect();
        for id in &ids {
            send(&mut client, json!({"type":"resnapshot","request_id":id})).await;
        }
        for (i, id) in ids.into_iter().enumerate() {
            let frame = response(&mut client).await;
            assert_eq!(frame["request_id"], id.to_string());
            if i < 30 {
                assert_eq!(frame["type"], "resnapshot_started");
            } else {
                assert_eq!(frame["code"], "rate_limited");
                assert_eq!(frame["retry_after_ms"], 100);
            }
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_snapshot_aborted_on_change(pool: PgPool) {
        let (mut chat, account, channel) = history_fixture(pool).await;
        let members: Vec<_> = (0..1000).map(|_| Uuid::now_v7()).collect();
        sqlx::query("INSERT INTO accounts (id, display_name) SELECT unnest($1::uuid[]), $2")
            .bind(&members)
            .bind("😀".repeat(64))
            .execute(&chat.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO channel_members (channel_id, account_id) SELECT $1, unnest($2::uuid[])",
        )
        .bind(channel)
        .bind(&members)
        .execute(&chat.pool)
        .await
        .unwrap();
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8;32]).execute(&chat.pool).await.unwrap();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        chat.chunk_gate = Some(gate.clone());
        let (tx, mut stages) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(tx);
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat.clone()).await;
        send(&mut client, hello(&ticket, 2)).await;
        assert_eq!(response(&mut client).await["type"], "welcome");
        let begin = response(&mut client).await;
        assert_eq!(begin["type"], "snapshot_begin");
        assert_eq!(response(&mut client).await["type"], "snapshot_chunk");
        wait_stage(&mut stages, "second_chunk").await;
        change_access(&chat, account, channel, false).await;
        gate.add_permits(1);
        let aborted = response(&mut client).await;
        assert_eq!(aborted["type"], "snapshot_aborted");
        assert_eq!(aborted["snapshot_id"], begin["snapshot_id"]);
        assert_eq!(response(&mut client).await["type"], "snapshot_begin");
        let chunk = response(&mut client).await;
        assert!(
            chunk.get("conversations").is_none()
                || chunk["conversations"].as_array().unwrap().is_empty()
        );
        assert_eq!(response(&mut client).await["type"], "snapshot_end");
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_internal_on_recompute_failure(pool: PgPool) {
        let (chat, account, mut client, gate, _) = backpressure_fixture(pool).await;
        finish_snapshot(&mut client, &gate).await;
        chat.access
            .get_or_create(account)
            .force_failed_reconciliation(&chat.pool, account)
            .await;
        let frame = timeout(Duration::from_secs(7), response(&mut client))
            .await
            .unwrap();
        assert_eq!(frame["code"], "internal");
        assert_eq!(frame["retryable"], true);
        assert!(matches!(client.next().await, Some(Ok(Frame::Close(_)))));
    }

    async fn change_access(chat: &Chat, account: Uuid, channel: Uuid, gain: bool) {
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM channels WHERE id = $1")
            .bind(channel)
            .fetch_one(&chat.pool)
            .await
            .unwrap();
        chat.access
            .change_membership(&chat.pool, scope, channel, vec![account], gain)
            .await
            .unwrap();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_gain_triggers_resnapshot(pool: PgPool) {
        let (chat, account, mut client, gate, _) = backpressure_fixture(pool).await;
        let channel = store::access_for_account(&chat.pool, account)
            .await
            .unwrap()
            .unwrap()
            .channel_id;
        finish_snapshot(&mut client, &gate).await;
        change_access(&chat, account, channel, false).await;
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        finish_snapshot(&mut client, &gate).await;
        change_access(&chat, account, channel, true).await;
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        finish_snapshot(&mut client, &gate).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_loss_drops_queued_events(pool: PgPool) {
        let (chat, account, mut client, gate, mut stages) = backpressure_fixture(pool).await;
        let channel = store::access_for_account(&chat.pool, account)
            .await
            .unwrap()
            .unwrap()
            .channel_id;
        test_event(&chat, account);
        wait_stage(&mut stages, "buffered").await;
        change_access(&chat, account, channel, false).await;
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        finish_snapshot(&mut client, &gate).await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(response(&mut client).await["type"], "pong");
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn access_loss_forbids_history_and_status(pool: PgPool) {
        let (chat, account, mut client, gate, _) = backpressure_fixture(pool).await;
        let channel = store::access_for_account(&chat.pool, account)
            .await
            .unwrap()
            .unwrap()
            .channel_id;
        finish_snapshot(&mut client, &gate).await;
        let id = Uuid::now_v7();
        chat.requests
            .send_message(account, id, channel, "private".into())
            .await
            .unwrap();
        assert_eq!(response(&mut client).await["kind"], "message_created");
        change_access(&chat, account, channel, false).await;
        assert_eq!(response(&mut client).await["kind"], "resync_required");
        send(&mut client, json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":10})).await;
        assert_eq!(response(&mut client).await["code"], "forbidden");
        send(
            &mut client,
            json!({"type":"request_status","request_id":Uuid::now_v7(),"request_ids":[id]}),
        )
        .await;
        assert_eq!(
            response(&mut client).await["results"][0]["status"],
            "forbidden"
        );
    }

    fn cached_message(conversation: Uuid, seq: i64, body: String) -> v2::Message {
        v2::Message {
            message_id: Uuid::now_v7(),
            conversation_id: conversation,
            seq,
            author_account_id: Uuid::now_v7(),
            body,
            created_at: "2026-12-24T00:00:00.000000Z".into(),
        }
    }

    #[test]
    fn cache_pages_require_contiguous_lookahead() {
        let cache = history_cache::HistoryCache::new();
        let conversation = Uuid::now_v7();
        cache.update_last_seq(conversation, 10);
        assert!(!cache.is_cached(conversation));
        assert!(cache.get_page(conversation, None, None, 2).is_none());

        let row = |seq| cached_message(conversation, seq, "test".into());
        cache.insert_messages(conversation, vec![row(4), row(1), row(4)]);
        let rows = cache.get_page(conversation, None, Some(0), 3).unwrap();
        assert!(!complete_cached_page(&rows, None, Some(0), 2));
        cache.insert_messages(conversation, vec![row(3), row(2), row(4)]);
        let rows = cache.get_page(conversation, None, Some(0), 3).unwrap();
        assert!(complete_cached_page(&rows, None, Some(0), 2));
        let rows = cache.get_page(conversation, Some(5), None, 3).unwrap();
        assert!(complete_cached_page(&rows, Some(5), None, 2));
        let rows = cache.get_page(conversation, None, None, 2).unwrap();
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), [3, 4]);
        assert_eq!(cache.min_seq(conversation), Some(1));
        assert_eq!(cache.max_seq(conversation), Some(4));
        cache.clear(conversation);
        assert!(!cache.is_cached(conversation));
    }

    #[test]
    fn history_response_exact_encoded_boundary() {
        let conversation = Uuid::now_v7();
        let id = Uuid::now_v7();
        let mut rows: Vec<_> = (1..=48)
            .map(|seq| cached_message(conversation, seq, "x".repeat(3900)))
            .collect();
        let full_size = serde_json::to_vec(&ServerMessage::HistoryPage {
            request_id: id,
            messages: rows.clone(),
            has_more: false,
            next_seq: None,
        })
        .unwrap()
        .len();
        let body_size = 3900_i64 + v2::TARGET_CHUNK_BYTES as i64 - full_size as i64;
        assert!((1..4096).contains(&body_size));
        rows.last_mut().unwrap().body = "x".repeat(body_size as usize);
        let exact = history_response(id, rows.clone(), None, Some(0), 100).unwrap();
        assert_eq!(
            serde_json::to_vec(&exact).unwrap().len(),
            v2::TARGET_CHUNK_BYTES
        );
        assert_page(exact, &(1..=48).collect::<Vec<_>>(), false, None);
        rows.last_mut().unwrap().body.push('x');
        let over = history_response(id, rows, None, Some(0), 100).unwrap();
        assert_page(over, &(1..=47).collect::<Vec<_>>(), true, Some(47));
    }

    async fn history_fixture(pool: PgPool) -> (Chat, Uuid, Uuid) {
        let account = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Test')")
            .bind(account)
            .execute(&pool)
            .await
            .unwrap();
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
        sqlx::query("INSERT INTO channel_members (channel_id, account_id) VALUES ($1, $2)")
            .bind(channel)
            .bind(account)
            .execute(&pool)
            .await
            .unwrap();
        (chat(pool), account, channel)
    }

    async fn add_history(
        chat: &Chat,
        account: Uuid,
        channel: Uuid,
        bodies: impl IntoIterator<Item = String>,
    ) {
        for body in bodies {
            assert_eq!(
                messages::send(&chat.pool, channel, account, "Test", Uuid::now_v7(), &body)
                    .await
                    .unwrap(),
                messages::SendOutcome::Inserted
            );
        }
    }

    async fn page(
        chat: &Chat,
        account: Uuid,
        channel: Uuid,
        before: Option<i64>,
        after: Option<i64>,
        limit: usize,
    ) -> ServerMessage {
        history_page(chat, account, Uuid::now_v7(), channel, before, after, limit)
            .await
            .unwrap()
    }

    fn assert_page(page: ServerMessage, expected: &[i64], more: bool, next: Option<i64>) {
        let ServerMessage::HistoryPage {
            messages,
            has_more,
            next_seq,
            ..
        } = page
        else {
            panic!("expected history page");
        };
        assert_eq!(
            messages
                .iter()
                .map(|message| message.seq)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(has_more, more);
        assert_eq!(next_seq, next);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_serves_latest(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["hello".into(); 5]).await;
        assert_page(
            page(&chat, account, channel, None, None, 2).await,
            &[4, 5],
            true,
            Some(4),
        );
        assert!(!chat.history_cache.is_cached(channel));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_before_seq(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["hello".into(); 5]).await;
        assert_page(
            page(&chat, account, channel, Some(5), None, 2).await,
            &[4, 3],
            true,
            Some(3),
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_after_seq(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["hello".into(); 5]).await;
        assert_page(
            page(&chat, account, channel, None, Some(2), 2).await,
            &[3, 4],
            true,
            Some(4),
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_rejects_both_cursors(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8; 32]).execute(&chat.pool).await.unwrap();
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = connect(chat).await;
        send(&mut client, hello(&ticket, 2)).await;
        loop {
            if response(&mut client).await["type"] == "snapshot_end" {
                break;
            }
        }
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"history","request_id":id,"conversation_id":channel,"before_seq":5,"after_seq":1,"limit":10})).await;
        let value = response(&mut client).await;
        assert_eq!(value["code"], "bad_request");
        assert_eq!(value["request_id"], id.to_string());
    }

    async fn assert_split_history(chat: &Chat, account: Uuid, channel: Uuid, forward: bool) {
        let mut cursor = if forward { 0 } else { 101 };
        let mut all = Vec::new();
        loop {
            let response = page(
                chat,
                account,
                channel,
                (!forward).then_some(cursor),
                forward.then_some(cursor),
                100,
            )
            .await;
            assert!(serde_json::to_vec(&response).unwrap().len() <= v2::TARGET_CHUNK_BYTES);
            let ServerMessage::HistoryPage {
                messages,
                has_more,
                next_seq,
                ..
            } = response
            else {
                panic!("expected history page")
            };
            assert!(!messages.is_empty());
            all.extend(messages.iter().map(|row| row.seq));
            if !has_more {
                assert!(next_seq.is_none());
                break;
            }
            cursor = next_seq.unwrap();
            assert_eq!(cursor, messages.last().unwrap().seq);
            assert!(all.len() < 100);
        }
        let expected: Vec<_> = if forward {
            (1..=100).collect()
        } else {
            (1..=100).rev().collect()
        };
        assert_eq!(all, expected);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_size_cap(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["x".repeat(4096); 100]).await;
        for forward in [true, false] {
            assert_split_history(&chat, account, channel, forward).await;
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_multibyte_bodies(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        let bodies = (0..100).map(|i| {
            if i % 2 == 0 {
                "\u{0001}".repeat(4096)
            } else {
                "😀".repeat(1024)
            }
        });
        add_history(&chat, account, channel, bodies).await;
        for forward in [true, false] {
            assert_split_history(&chat, account, channel, forward).await;
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_empty(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        assert_page(
            page(&chat, account, channel, None, None, 100).await,
            &[],
            false,
            None,
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_exact_boundary(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["x".repeat(3900); 48]).await;
        let rows = messages::history_v2(&chat.pool, channel, None, Some(0), 100)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let full_size = serde_json::to_vec(&ServerMessage::HistoryPage {
            request_id: id,
            messages: rows,
            has_more: false,
            next_seq: None,
        })
        .unwrap()
        .len();
        // Adjust the total through a single SQL update after measuring actual metadata.
        let body_size = 3900_i64 + v2::TARGET_CHUNK_BYTES as i64 - full_size as i64;
        assert!((1..4096).contains(&body_size));
        sqlx::query(
            "UPDATE messages SET body = repeat('x', $1) WHERE channel_id = $2 AND sequence = 48",
        )
        .bind(body_size as i32)
        .bind(channel)
        .execute(&chat.pool)
        .await
        .unwrap();
        let exact = page(&chat, account, channel, None, Some(0), 100).await;
        assert_eq!(
            serde_json::to_vec(&exact).unwrap().len(),
            v2::TARGET_CHUNK_BYTES
        );
        assert_page(exact, &(1..=48).collect::<Vec<_>>(), false, None);
        sqlx::query(
            "UPDATE messages SET body = body || 'x' WHERE channel_id = $1 AND sequence = 48",
        )
        .bind(channel)
        .execute(&chat.pool)
        .await
        .unwrap();
        assert_page(
            page(&chat, account, channel, None, Some(0), 100).await,
            &(1..=47).collect::<Vec<_>>(),
            true,
            Some(47),
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_at_least_one(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["x".repeat(4096)]).await;
        assert_page(
            page(&chat, account, channel, None, None, 100).await,
            &[1],
            false,
            None,
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_forbidden(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["secret".into()]).await;
        let rows = messages::history_v2(&chat.pool, channel, None, None, 10)
            .await
            .unwrap();
        chat.history_cache.insert_messages(channel, rows);
        let response = page(&chat, Uuid::now_v7(), channel, None, None, 100).await;
        assert!(matches!(
            response,
            ServerMessage::Error {
                error: ProtocolError {
                    code: ErrorCode::Forbidden,
                    ..
                },
                ..
            }
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_cache_gap_fill(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["hello".into(); 6]).await;
        let rows = messages::history_v2(&chat.pool, channel, None, Some(0), 10)
            .await
            .unwrap();
        chat.history_cache.insert_messages(
            channel,
            vec![rows[4].clone(), rows[0].clone(), rows[4].clone()],
        );
        assert_page(
            page(&chat, account, channel, None, Some(1), 3).await,
            &[2, 3, 4],
            true,
            Some(4),
        );
        let cached = chat
            .history_cache
            .get_page(channel, None, Some(0), 10)
            .unwrap();
        assert_eq!(
            cached.iter().map(|row| row.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5]
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_refresh_on_gap_over_500(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["hello".into(); 3]).await;
        let rows = messages::history_v2(&chat.pool, channel, None, Some(0), 1)
            .await
            .unwrap();
        chat.history_cache
            .insert_messages(channel, vec![rows[0].clone()]);
        sqlx::query("UPDATE message_sequences SET last_sequence = 502 WHERE channel_id = $1")
            .bind(channel)
            .execute(&chat.pool)
            .await
            .unwrap();
        add_history(&chat, account, channel, vec!["new".into()]).await;
        assert_page(
            page(&chat, account, channel, None, Some(501), 10).await,
            &[503],
            false,
            None,
        );
        assert_eq!(chat.history_cache.min_seq(channel), Some(1));
        // Reseed the old range to exercise the strict 501 boundary.
        chat.history_cache.clear(channel);
        chat.history_cache
            .insert_messages(channel, vec![rows[0].clone()]);
        assert_page(
            page(&chat, account, channel, None, Some(502), 10).await,
            &[503],
            false,
            None,
        );
        assert_eq!(chat.history_cache.min_seq(channel), Some(503));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn history_page_refresh_on_backward_watermark(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        add_history(&chat, account, channel, vec!["hello".into(); 6]).await;
        let rows = messages::history_v2(&chat.pool, channel, None, Some(4), 10)
            .await
            .unwrap();
        chat.history_cache.insert_messages(channel, rows);
        assert_page(
            page(&chat, account, channel, Some(4), None, 2).await,
            &[3, 2],
            true,
            Some(2),
        );
        assert_eq!(chat.history_cache.max_seq(channel), Some(3));
    }
}
