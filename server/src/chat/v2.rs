use super::*;
pub(super) mod preview;
mod search;
use backpressure::{Backpressure, OutboundItem};
use chat_core::v2::{self, ClientMessage, ErrorCode, Limits, Peer, ProtocolError, ServerMessage};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, timeout_at};

// Allow a bounded oversize message to reach application validation. Larger
// frames/messages are framing failures handled by the WebSocket adapter.
pub(super) const ADAPTER_CAP: usize = 2 * v2::MAX_FRAME_BYTES;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const WS_PING_INTERVAL: Duration = Duration::from_secs(25);
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

// A cancelled send may leave bytes buffered inside tungstenite. Once a send
// starts, teardown is forbidden until that send has successfully flushed.
struct Transport<'a> {
    socket: Socket<'a>,
    pending: bool,
    permit: crate::admission::Permit,
    requests: tokio::task::JoinSet<()>,
}

enum Socket<'a> {
    Ws(&'a mut WebSocket, watch::Sender<Instant>),
    Wt(Box<crate::transport::wt::Control>),
}

impl Transport<'_> {
    async fn send_json(&mut self, json: axum::body::Bytes) -> Result<()> {
        match &mut self.socket {
            Socket::Ws(socket, _) => {
                tracked_send(
                    &mut self.pending,
                    socket.send(Message::Text(json.try_into()?)),
                )
                .await?
            }
            Socket::Wt(control) => {
                tracked_send(
                    &mut self.pending,
                    crate::transport::wt::write_frame(&mut control.send, &json),
                )
                .await?;
            }
        }
        Ok(())
    }
}

async fn tracked_send<E>(
    pending: &mut bool,
    send: impl std::future::Future<Output = std::result::Result<(), E>>,
) -> std::result::Result<(), E> {
    *pending = true;
    send.await?;
    *pending = false;
    Ok(())
}

async fn teardown_if_clean(
    pending: bool,
    teardown: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    if !pending {
        let _ = timeout(WRITE_TIMEOUT, teardown).await;
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn cancelled_transport_does_not_flush_pending_private_bytes() {
    use futures_util::SinkExt;
    use tokio::io::AsyncReadExt;
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message as Frame, protocol::Role},
    };

    let (wire, mut peer) = tokio::io::duplex(16);
    let mut socket = WebSocketStream::from_raw_socket(wire, Role::Server, None).await;
    let mut pending = false;
    let result = timeout(
        WRITE_TIMEOUT,
        tracked_send(
            &mut pending,
            socket.send(Frame::Text("private".repeat(100).into())),
        ),
    )
    .await;
    assert!(result.is_err());
    assert!(pending);
    // Drain only the bytes already handed to the underlying transport.
    let mut before = [0; 16];
    peer.read_exact(&mut before).await.unwrap();
    teardown_if_clean(pending, async {
        socket.send(Frame::Close(None)).await?;
        Ok(())
    })
    .await
    .unwrap();
    drop(socket);
    let mut after = Vec::new();
    peer.read_to_end(&mut after).await.unwrap();
    assert!(after.is_empty());
}

fn stage(_chat: &Chat, name: &'static str) {
    tracing::debug!(stage = name, "v2 handshake");
    #[cfg(test)]
    if let Some(sender) = &_chat.stages {
        let _ = sender.send(name);
    }
}

// Observe the exact pending frame before taking the access read lock.
#[cfg(test)]
#[derive(Clone)]
pub(super) struct ReadStateHandoff {
    observed: tokio::sync::mpsc::UnboundedSender<Value>,
    release: Arc<tokio::sync::Semaphore>,
}

#[cfg(test)]
impl ReadStateHandoff {
    async fn pause(&self, frame: Value) -> Result<()> {
        self.observed.send(frame)?;
        self.release.acquire().await?.forget();
        Ok(())
    }
}

pub(crate) enum Inbound {
    Json(Value),
    Error(ErrorCode, bool, Option<Uuid>),
    Closed,
}

pub(crate) fn decode(text: &str) -> Inbound {
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => {
            if text.len() > v2::MAX_FRAME_BYTES {
                Inbound::Error(ErrorCode::MessageTooLarge, false, request_id(&value))
            } else {
                Inbound::Json(value)
            }
        }
        _ => Inbound::Error(ErrorCode::BadRequest, true, None),
    }
}

async fn receive(socket: &mut Socket<'_>) -> Inbound {
    match socket {
        Socket::Ws(socket, activity) => loop {
            let message = socket.recv().await;
            if matches!(message, Some(Ok(_))) {
                activity.send_replace(Instant::now());
            }
            match message {
                Some(Ok(Message::Text(text))) => return decode(text.as_str()),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                None | Some(Ok(Message::Close(_))) => return Inbound::Closed,
                _ => return Inbound::Error(ErrorCode::BadRequest, true, None),
            }
        },
        Socket::Wt(control) => control.receive().await,
    }
}

pub(crate) fn error(code: ErrorCode, request_id: Option<Uuid>) -> ServerMessage {
    ServerMessage::Error {
        request_id,
        error: ProtocolError::new(code, format!("{code:?}")),
    }
}

fn rate_limited(request_id: Uuid, retry_after_ms: u64) -> ServerMessage {
    let mut error = ProtocolError::new(ErrorCode::RateLimited, "Request rate exceeded");
    error.retry_after_ms = Some(retry_after_ms);
    ServerMessage::Error {
        request_id: Some(request_id),
        error,
    }
}

fn not_implemented(request_id: Uuid) -> ServerMessage {
    ServerMessage::Error {
        request_id: Some(request_id),
        error: ProtocolError::new(ErrorCode::Unknown, "NotImplemented"),
    }
}

async fn write(socket: &mut Transport<'_>, message: &ServerMessage) -> Result<()> {
    let json = serde_json::to_vec(message)?;
    ensure!(
        json.len() <= v2::MAX_FRAME_BYTES,
        "oversized server message"
    );
    timeout(WRITE_TIMEOUT, socket.send_json(json.into())).await??;
    Ok(())
}

async fn close(socket: &mut Transport<'_>, code: ErrorCode) -> Result<()> {
    socket.requests.shutdown().await;
    if let Socket::Wt(control) = &mut socket.socket {
        control.close(code, socket.pending).await;
        return Ok(());
    }
    teardown_if_clean(socket.pending, async {
        write(socket, &error(code, None)).await?;
        if let Socket::Ws(socket, _) = &mut socket.socket {
            socket.send(Message::Close(None)).await?;
        }
        Ok(())
    })
    .await
}

pub(crate) fn request_id(value: &Value) -> Option<Uuid> {
    value
        .get("request_id")
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
}

pub(super) async fn dispatch(
    chat: &Chat,
    socket: &mut WebSocket,
    permit: crate::admission::Permit,
) -> Result<()> {
    let (activity, mut idle) = watch::channel(Instant::now());
    let mut transport = Transport {
        socket: Socket::Ws(socket, activity),
        pending: false,
        permit,
        requests: tokio::task::JoinSet::new(),
    };
    tokio::select! {
        biased;
        _ = watch_idle(&mut idle) => {},
        result = dispatch_transport(
            chat,
            &mut transport,
            Instant::now() + Duration::from_secs(v2::HELLO_TIMEOUT_SECS),
        ) => return result,
    }
    transport.requests.shutdown().await;
    teardown_if_clean(transport.pending, async {
        if let Socket::Ws(socket, _) = &mut transport.socket {
            socket.send(Message::Close(None)).await?;
        }
        Ok(())
    })
    .await
}

async fn watch_idle(activity: &mut watch::Receiver<Instant>) {
    loop {
        let deadline = *activity.borrow_and_update() + WS_IDLE_TIMEOUT;
        tokio::select! {
            biased;
            _ = activity.changed() => {},
            _ = tokio::time::sleep_until(deadline) => return,
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn websocket_idle_deadline_tracks_inbound_activity() {
    let (activity, mut idle) = watch::channel(Instant::now());
    let watchdog = watch_idle(&mut idle);
    tokio::pin!(watchdog);
    assert!(
        timeout(Duration::from_secs(59), &mut watchdog)
            .await
            .is_err()
    );
    activity.send_replace(Instant::now());
    assert!(
        timeout(Duration::from_secs(59), &mut watchdog)
            .await
            .is_err()
    );
    assert!(timeout(Duration::from_secs(2), &mut watchdog).await.is_ok());
}

pub(crate) async fn dispatch_wt(
    chat: &Chat,
    control: crate::transport::wt::Control,
    permit: crate::admission::Permit,
    deadline: Instant,
) -> Result<()> {
    let mut failure = control.failure();
    let mut transport = Transport {
        socket: Socket::Wt(Box::new(control)),
        pending: false,
        permit,
        requests: tokio::task::JoinSet::new(),
    };
    let reason = tokio::select! {
        biased;
        _ = failure.changed() => *failure.borrow(),
        result = dispatch_transport(chat, &mut transport, deadline) => return result,
    };
    if let Some(code) = reason {
        close(&mut transport, code).await?;
    } else {
        transport.requests.shutdown().await;
    }
    Ok(())
}

async fn dispatch_transport(
    chat: &Chat,
    socket: &mut Transport<'_>,
    deadline: Instant,
) -> Result<()> {
    loop {
        match timeout_at(deadline, receive(&mut socket.socket)).await {
            Err(_) | Ok(Inbound::Closed) => return Ok(()),
            Ok(Inbound::Error(code, true, _)) => return close(socket, code).await,
            Ok(Inbound::Error(code, false, id)) => {
                write(socket, &error(code, id)).await?;
            }
            Ok(Inbound::Json(value)) => {
                if value["type"] == "hello" {
                    let Ok(ClientMessage::Hello {
                        versions, ticket, ..
                    }) = serde_json::from_value(value)
                    else {
                        return close(socket, ErrorCode::BadRequest).await;
                    };
                    if let Socket::Wt(control) = &mut socket.socket {
                        control.monitor_control();
                    }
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
    socket: &mut Transport<'_>,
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
    socket: &mut Transport<'_>,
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
    socket: &mut Transport<'_>,
    session: crate::auth::Session,
) -> Result<Option<ErrorCode>> {
    stage(chat, "access");
    let entry = chat
        .access
        .initialize(&chat.pool, session.account_id)
        .await?;
    let (abort, mut cancelled) = watch::channel(ErrorCode::SlowConsumer);
    let _registration = entry.track(abort);
    let (failure, mut failed) = watch::channel(None);
    let result = tokio::select! {
        biased;
        _ = cancelled.changed() => Ok(Some(*cancelled.borrow())),
        _ = failed.changed() => Ok(*failed.borrow()),
        result = run_session(chat, socket, session, &entry, &failure) => result,
    };
    socket.requests.shutdown().await;
    result
}

async fn run_session(
    chat: &Chat,
    socket: &mut Transport<'_>,
    session: crate::auth::Session,
    entry: &Arc<access::AccessEntry>,
    failure: &watch::Sender<Option<ErrorCode>>,
) -> Result<Option<ErrorCode>> {
    let mut changes = entry.changes.subscribe();
    stage(chat, "welcome");
    let state = entry.read().await?;
    write(
        socket,
        &ServerMessage::Welcome {
            version: v2::VERSION,
            session_id: session.id,
            account_id: session.account_id,
            server: Peer {
                name: "squelch".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            limits: Limits {
                group_dm_max_participants: chat.requests.group_dm_max_participants,
                link_previews: chat.previews.enabled(),
                giphy_enabled: chat.previews.giphy_enabled(),
                ..Limits::default()
            },
        },
    )
    .await?;
    drop(state);
    socket.permit.welcome();
    if let Socket::Wt(control) = &mut socket.socket {
        control.welcome();
    }
    stage(chat, "subscribe");
    let mut coordinator = Backpressure::new();
    let mut mark_read_limiter = crate::throttle::MarkReadLimiter::new();
    let mut subscription = chat.events.subscribe();
    let mut touch = tokio::time::interval(Duration::from_secs(3600));
    touch.tick().await;
    let mut ping = tokio::time::interval_at(Instant::now() + WS_PING_INTERVAL, WS_PING_INTERVAL);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut rebuilds = 0;
    let (deferred, mut deferred_responses) = tokio::sync::mpsc::channel::<ServerMessage>(64);
    'resync: loop {
        changes.borrow_and_update();
        let epoch = entry.read().await?.epoch;
        let mut builder = Box::pin(start_snapshot(chat, session.account_id));
        let mut visibility = None;
        let mut frames = VecDeque::new();
        let mut conversation_access = HashMap::new();
        let mut active_snapshot = None;
        loop {
            tokio::select! {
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
                _ = ping.tick(), if matches!(socket.socket, Socket::Ws(..)) => {
                    if let Socket::Ws(ws, _) = &mut socket.socket {
                        timeout(WRITE_TIMEOUT, tracked_send(&mut socket.pending, ws.send(Message::Ping(Default::default())))).await??;
                    }
                }
                _ = touch.tick() => {
                    if chat.auth.validate_session_id(session.id).await?.is_none() {
                        return invalid_session(chat, session.id).await.map(Some);
                    }
                }
                Some(result) = socket.requests.join_next(), if !socket.requests.is_empty() => { result?; }
                Some(mut response) = deferred_responses.recv() => {
                    // A WebSocket preview may have completed while channel access
                    // or the linked message changed. Revalidate at socket handoff.
                    if let ServerMessage::LinkPreview {request_id,conversation_id,message_id,version,preview}= &mut response {
                        let target=request::Target::resolve(&chat.pool,*conversation_id).await?;
                        let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM messages WHERE id=$1 AND conversation_id=$2 AND version=$3 AND deleted_at IS NULL)").bind(*message_id).bind(*conversation_id).bind(*version).fetch_one(&chat.pool).await?;
                        if !current {*preview=None;}
                        let state=entry.read().await?;
                        if !target.is_some_and(|target|target.allowed(&state)) { response=error(ErrorCode::Forbidden,Some(*request_id)); }
                        write(socket,&response).await?;
                    } else {write(socket,&response).await?;}
                }
                inbound = receive(&mut socket.socket), if socket.requests.len() < 64 => match inbound {
                    Inbound::Closed => return Ok(None),
                    Inbound::Error(code, true, _) => return Ok(Some(code)),
                    Inbound::Error(code, false, id) => {
                        let stream = match &mut socket.socket { Socket::Wt(control) => control.response.take(), Socket::Ws(..) => None };
                        respond(socket, stream, &error(code, id)).await?;
                    },
                    Inbound::Json(value) => {
                        let stream = match &mut socket.socket {
                            Socket::Wt(control) => control.response.take(),
                            Socket::Ws(..) => None,
                        };
                        if value["type"] == "resnapshot"
                            && let Ok(ClientMessage::Resnapshot { request_id }) = serde_json::from_value::<ClientMessage>(value.clone())
                            && request_id.get_version_num() == 7
                        {
                            match coordinator.record_resnapshot_started() {
                                Ok(()) => {
                                    subscription = chat.events.subscribe();
                                    if let Some(snapshot_id) = active_snapshot {
                                        write(socket, &ServerMessage::SnapshotAborted { snapshot_id }).await?;
                                    }
                                    respond(socket, stream, &ServerMessage::ResnapshotStarted { request_id }).await?;
                                    continue 'resync;
                                }
                                Err(delay) => {
                                    let mut err = ProtocolError::new(ErrorCode::RateLimited, "Resnapshot rate exceeded");
                                    err.retry_after_ms = Some(delay);
                                    respond(socket, stream, &ServerMessage::Error { request_id: Some(request_id), error: err }).await?;
                                }
                            }
                        } else {
                            if value["type"] == "mark_read"
                                && let Some(id) = request_id(&value).filter(|id| id.get_version_num() == 7)
                                && let Err(delay) = mark_read_limiter.check_and_consume()
                            {
                                respond(socket, stream, &rate_limited(id, delay)).await?;
                                continue;
                            }
                            if let Some(stream) = stream {
                                let chat = chat.clone();
                                let entry = entry.clone();
                                let account = session.account_id;
                                let failure = failure.clone();
                                socket.requests.spawn(async move {
                                    let (abort, mut cancelled) = watch::channel(ErrorCode::SlowConsumer);
                                    let _registration = entry.track(abort);
                                    let result = tokio::select! {
                                        biased;
                                        _ = cancelled.changed() => Some(*cancelled.borrow()),
                                        result = execute_request(&chat, ResponseWriter::Wt(crate::transport::wt::RequestWriter::new(stream)), account, &entry, value) => {
                                            result.err().map(|err| {
                                                if err.is::<tokio::time::error::Elapsed>() { ErrorCode::SlowConsumer } else { ErrorCode::Internal }
                                            })
                                        }
                                    };
                                    if let Some(code) = result { failure.send_replace(Some(code)); }
                                });
                            } else if matches!(value["type"].as_str(),Some("link_preview"|"search_gifs")) {
                                // External I/O must not hold the WebSocket receive loop.
                                let chat=chat.clone();let entry=entry.clone();let account=session.account_id;let deferred=deferred.clone();let failure=failure.clone();
                                socket.requests.spawn(async move {
                                    if execute_request(&chat,ResponseWriter::Deferred(deferred),account,&entry,value).await.is_err() {failure.send_replace(Some(ErrorCode::Internal));}
                                });
                            } else {
                                execute_request(chat, ResponseWriter::Ws(socket), session.account_id, entry, value).await?;
                            }
                        }
                    }
                },
                event = subscription.recv() => {
                    let overflow = match event {
                        Ok(event) if event.audience.is_empty() || event.audience.contains(&session.account_id) => {
                            let kind: v2::EventKind = serde_json::from_value(event.message["kind"].clone())?;
                            if matches!(kind, v2::EventKind::ResyncRequired) {
                                let state = entry.read().await?;
                                let authorized = match event.routing {
                                    snapshot::Audience::Conversation { access, .. } => state.visible_conversation_ids.contains(&access),
                                    snapshot::Audience::Account(account) => account == session.account_id,
                                    snapshot::Audience::Community(community) | snapshot::Audience::Category { community, .. } => state.community_permissions.contains_key(&community),
                                    _ => false,
                                };
                                if !authorized {
                                    continue;
                                }
                                coordinator.enter_snapshot();
                                subscription = chat.events.subscribe();
                                signal_resync(socket, active_snapshot).await?;
                                drop(state);
                                continue 'resync;
                            }
                            if visibility.as_ref().is_some_and(|window: &snapshot::Visibility| window.visible(event.xid)) {
                                false
                            } else {
                                let overflow = coordinator.push(OutboundItem {
                                    xid: event.xid,
                                    routing: event.routing,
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
                    for frame in &snapshot_frames {
                        if let ServerMessage::SnapshotChunk { lists, .. } = frame {
                            conversation_access.extend(lists.conversations.iter().map(|item| (item.id, item.parent_id.unwrap_or(item.id))));
                        }
                    }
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
                    #[cfg(test)]
                    if let Some(gate) = &chat.snapshot_marker_gate
                        && let Some(frame @ ServerMessage::SnapshotChunk { lists, .. }) = frames.front()
                        && !lists.read_states.is_empty()
                    {
                        gate.pause(serde_json::to_value(frame)?).await?;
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
                    if let ServerMessage::SnapshotChunk { lists, .. } = &frame
                        && !allows_lists(&state, session.account_id, lists, &conversation_access) {
                            drop(state);
                            rebuilds += 1;
                            if rebuilds >= 3 { return Ok(Some(ErrorCode::Internal)); }
                            coordinator.enter_snapshot();
                            subscription = chat.events.subscribe();
                            if let Some(snapshot_id) = active_snapshot {
                                write(socket, &ServerMessage::SnapshotAborted { snapshot_id }).await?;
                            }
                            continue 'resync;
                    }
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
                    #[cfg(test)]
                    if let Some(gate) = &chat.live_marker_gate
                        && matches!(item.routing, snapshot::Audience::ReadState { .. })
                    {
                        gate.pause(serde_json::from_slice(&item.encoded)?).await?;
                    }
                    let state = entry.read().await?;
                    let event: Value = serde_json::from_slice(&item.encoded)?;
                    if state.epoch == epoch && !visibility.as_ref().unwrap().visible(item.xid)
                        && allows_event(&state, session.account_id, &item.routing, &event)
                    {
                        ensure!(item.encoded.len() <= v2::MAX_FRAME_BYTES, "oversized server message");
                        #[cfg(test)]
                        stage(chat, "private_event_write");
                        timeout(WRITE_TIMEOUT, socket.send_json(item.encoded)).await??;
                    }
                }
            }
        }
    }
}

fn allows_event(
    state: &access::AccessState,
    account: Uuid,
    routing: &snapshot::Audience,
    event: &Value,
) -> bool {
    use snapshot::Audience;
    let id = |value: &Value| serde_json::from_value::<Uuid>(value.clone()).ok();
    let key = &event["entity"]["key"];
    let data = &event["data"];
    let kind = match event["kind"].as_str() {
        Some(
            "message_created"
            | "message_updated"
            | "message_deleted"
            | "conversation_upserted"
            | "conversation_removed",
        ) => "conversation",
        Some("category_upserted" | "category_removed") => "category",
        Some("community_upserted") => "community",
        Some("membership_upserted" | "membership_removed") => "membership",
        Some("participant_upserted" | "participant_removed") => "participant",
        Some("role_upserted" | "role_removed") => "role",
        Some("role_scope_upserted" | "role_scope_removed") => "role_scope",
        Some("join_request_upserted" | "join_request_removed") => "join_request",
        Some("user_upserted" | "user_removed") => "user",
        Some("read_state_upserted") => "read_state",
        _ => return false,
    };
    if event["entity"]["type"] != kind {
        return false;
    }
    let removed = event["kind"]
        .as_str()
        .is_some_and(|kind| kind.ends_with("_removed"));
    if removed && !data.as_object().is_some_and(|data| data.is_empty()) {
        return false;
    }
    if (matches!(kind, "role_scope" | "join_request")
        || matches!(
            event["kind"].as_str(),
            Some("message_updated" | "message_deleted")
        ))
        && (event["version"].as_i64().is_none()
            || (!removed && event["version"] != data["version"]))
    {
        return false;
    }
    let member = |community| state.community_permissions.contains_key(&community);
    let visible = |conversation| state.visible_conversation_ids.contains(&conversation);
    match (event["entity"]["type"].as_str(), routing) {
        (Some("conversation"), Audience::Conversation { entity, access }) => {
            id(key) == Some(*entity)
                && visible(*access)
                && match event["kind"].as_str() {
                    Some("message_created" | "message_updated" | "message_deleted") => {
                        id(&data["conversation_id"]) == Some(*entity)
                    }
                    _ => {
                        removed
                            || (id(&data["id"]) == Some(*entity)
                                && (if *entity == *access {
                                    data["parent_id"].is_null()
                                } else {
                                    id(&data["parent_id"]) == Some(*access)
                                }))
                    }
                }
        }
        (Some("category"), Audience::Category { community, entity }) => {
            id(key) == Some(*entity)
                && member(*community)
                && (removed
                    || (id(&data["id"]) == id(key)
                        && id(&data["community_id"]) == Some(*community)
                        && event["version"] == data["version"]))
        }
        (Some("community"), Audience::Community(community)) => {
            id(key) == Some(*community)
                && member(*community)
                && (removed || id(&data["id"]) == Some(*community))
        }
        (Some("role"), Audience::Role { community, entity })
        | (Some("role_scope"), Audience::RoleScope { community, entity }) => {
            id(key) == Some(*entity)
                && member(*community)
                && (removed
                    || (id(&data["community_id"]) == Some(*community)
                        && id(&data["id"]) == id(key)))
        }
        (Some("membership"), Audience::Community(community)) => {
            id(&key["community_id"]) == Some(*community)
                && id(&key["account_id"]).is_some()
                && member(*community)
                && (removed
                    || (data["community_id"] == key["community_id"]
                        && data["account_id"] == key["account_id"]))
        }
        (
            Some("participant"),
            Audience::Conversation {
                entity: target,
                access,
            },
        ) => {
            id(&key["conversation_id"]) == Some(*target)
                && *target == *access
                && visible(*access)
                && id(&key["account_id"])
                    .is_some_and(|user| user == account || state.peers.contains(&user))
                && (removed
                    || (data["conversation_id"] == key["conversation_id"]
                        && data["account_id"] == key["account_id"]))
        }
        (Some("user"), Audience::User(user)) => {
            id(key) == Some(*user)
                && (account == *user || state.peers.contains(user))
                && (removed || id(&data["account_id"]) == Some(*user))
        }
        (
            Some("join_request"),
            Audience::JoinRequest {
                community,
                applicant,
                entity,
            },
        ) => {
            id(key) == Some(*entity)
                && (account == *applicant
                    || state
                        .community_permissions
                        .get(community)
                        .is_some_and(|mask| mask & crate::rbac::APPROVE_MEMBERS != 0))
                && (removed
                    || (id(&data["id"]) == id(key)
                        && id(&data["community_id"]) == Some(*community)
                        && id(&data["account_id"]) == Some(*applicant)))
        }
        (
            Some("read_state"),
            Audience::ReadState {
                conversation,
                access,
                owner,
            },
        ) => {
            account == *owner
                && visible(*access)
                && id(&key["conversation_id"]) == Some(*conversation)
                && id(&key["account_id"]) == Some(*owner)
                && id(&data["conversation_id"]) == Some(*conversation)
                && event["version"].as_i64().is_some()
                && event["version"] == data["version"]
        }
        _ => false,
    }
}

fn allows_lists(
    state: &access::AccessState,
    account: Uuid,
    lists: &v2::SnapshotLists,
    conversation_access: &HashMap<Uuid, Uuid>,
) -> bool {
    let member = |id| state.community_permissions.contains_key(&id);
    let visible = |id| state.visible_conversation_ids.contains(&id);
    lists.communities.iter().all(|item| member(item.id))
        && lists
            .categories
            .iter()
            .all(|item| member(item.community_id))
        && lists
            .conversations
            .iter()
            .all(|item| visible(item.parent_id.unwrap_or(item.id)))
        && lists
            .users
            .iter()
            .all(|item| item.account_id == account || state.peers.contains(&item.account_id))
        && lists
            .memberships
            .iter()
            .all(|item| member(item.community_id))
        && lists.roles.iter().all(|item| member(item.community_id))
        && lists
            .role_scopes
            .iter()
            .all(|item| member(item.community_id))
        && lists.join_requests.iter().all(|item| {
            item.account_id == account
                || state
                    .community_permissions
                    .get(&item.community_id)
                    .is_some_and(|mask| mask & crate::rbac::APPROVE_MEMBERS != 0)
        })
        && lists.participants.iter().all(|item| {
            visible(item.conversation_id)
                && (item.account_id == account || state.peers.contains(&item.account_id))
        })
        && lists.read_states.iter().all(|item| {
            conversation_access
                .get(&item.conversation_id)
                .is_some_and(|&parent| visible(parent))
        })
}

enum ResponseWriter<'a, 'b> {
    Ws(&'a mut Transport<'b>),
    Wt(crate::transport::wt::RequestWriter),
    Deferred(tokio::sync::mpsc::Sender<ServerMessage>),
}

// Account for JSON escaping and the full envelope before handing off any frame.
fn status_frames(request_id: Uuid, results: Vec<v2::StatusResult>) -> Result<Vec<ServerMessage>> {
    let empty = serde_json::to_vec(&ServerMessage::RequestStatus {
        request_id,
        results: vec![],
    })?
    .len();
    let mut size = empty;
    let mut batch = Vec::new();
    let mut frames = Vec::new();
    for result in results {
        let bytes = serde_json::to_vec(&result)?.len();
        ensure!(
            empty + bytes <= v2::MAX_FRAME_BYTES,
            "oversized status result"
        );
        if size + bytes + usize::from(!batch.is_empty()) > v2::MAX_FRAME_BYTES {
            frames.push(ServerMessage::RequestStatus {
                request_id,
                results: std::mem::take(&mut batch),
            });
            size = empty;
        }
        size += bytes + usize::from(!batch.is_empty());
        batch.push(result);
    }
    frames.push(ServerMessage::RequestStatus {
        request_id,
        results: batch,
    });
    Ok(frames)
}

#[cfg(test)]
#[test]
fn maximum_request_status_batches_fit_transport_frames() {
    let request_id = Uuid::now_v7();
    let results: Vec<_> = (0..100)
        .map(|seq| {
            let id = Uuid::now_v7();
            v2::StatusResult {
                request_id: id,
                status: v2::RequestStatus::Completed,
                response: Some(Box::new(ServerMessage::MessageUpdated {
                    request_id: id,
                    conversation_id: Uuid::now_v7(),
                    message_id: Uuid::now_v7(),
                    seq,
                    body: "\u{1}".repeat(v2::MAX_BODY_BYTES),
                    edited_at: "2026-12-31T00:00:00.000000Z".into(),
                    version: seq,
                })),
            }
        })
        .collect();
    let expected = serde_json::to_value(&results).unwrap();
    let frames = status_frames(request_id, results).unwrap();
    assert!(frames.len() > 1);
    let mut actual = Vec::new();
    for frame in frames {
        assert!(serde_json::to_vec(&frame).unwrap().len() <= v2::MAX_FRAME_BYTES);
        let ServerMessage::RequestStatus {
            request_id: id,
            results,
        } = frame
        else {
            panic!("status expected")
        };
        assert_eq!(id, request_id);
        actual.extend(results);
    }
    assert_eq!(serde_json::to_value(actual).unwrap(), expected);
}

impl ResponseWriter<'_, '_> {
    async fn respond(&mut self, message: &ServerMessage) -> Result<()> {
        match self {
            Self::Ws(socket) => write(socket, message).await,
            Self::Deferred(sender) => {
                sender
                    .try_send(serde_json::from_value(serde_json::to_value(message)?)?)
                    .map_err(|_| anyhow::anyhow!("deferred response queue is full or closed"))?;
                Ok(())
            }
            Self::Wt(stream) => {
                let json = serde_json::to_vec(message)?;
                ensure!(
                    json.len() <= v2::MAX_FRAME_BYTES,
                    "oversized server message"
                );
                timeout(WRITE_TIMEOUT, stream.write(&json)).await??;
                Ok(())
            }
        }
    }
}

async fn respond(
    socket: &mut Transport<'_>,
    stream: Option<web_transport_quinn::SendStream>,
    message: &ServerMessage,
) -> Result<()> {
    match stream {
        Some(stream) => {
            ResponseWriter::Wt(crate::transport::wt::RequestWriter::new(stream))
                .respond(message)
                .await
        }
        None => ResponseWriter::Ws(socket).respond(message).await,
    }
}

async fn execute_request(
    chat: &Chat,
    mut writer: ResponseWriter<'_, '_>,
    account: Uuid,
    entry: &access::AccessEntry,
    value: Value,
) -> Result<()> {
    let id = request_id(&value);
    if !id.is_some_and(|id| id.get_version_num() == 7) {
        return writer.respond(&error(ErrorCode::BadRequest, id)).await;
    }
    let request = serde_json::from_value::<ClientMessage>(value);
    if matches!(
        &request,
        Ok(ClientMessage::LocateMessage { .. }
            | ClientMessage::SearchMessages { .. }
            | ClientMessage::SetReaction { .. }
            | ClientMessage::SetPin { .. }
            | ClientMessage::LinkPreview { .. }
            | ClientMessage::SearchGifs { .. }
            | ClientMessage::MentionCandidates { .. }
            | ClientMessage::ListPins { .. }
            | ClientMessage::SendMessage { .. }
            | ClientMessage::UpdateCommunity { .. }
            | ClientMessage::SetMemberRoles { .. }
            | ClientMessage::RemoveMember { .. }
            | ClientMessage::LeaveCommunity { .. }
            | ClientMessage::TransferOwnership { .. }
            | ClientMessage::CreateCategory { .. }
            | ClientMessage::UpdateCategory { .. }
            | ClientMessage::DeleteCategory { .. }
            | ClientMessage::CreateChannel { .. }
            | ClientMessage::UpdateChannel { .. }
            | ClientMessage::DeleteChannel { .. }
            | ClientMessage::SetRoleScope { .. }
            | ClientMessage::CreateDm { .. }
            | ClientMessage::CreateGroupDm { .. }
            | ClientMessage::UpdateGroupDm { .. }
            | ClientMessage::AddGroupDmMember { .. }
            | ClientMessage::LeaveGroupDm { .. }
            | ClientMessage::CreateThread { .. }
            | ClientMessage::ArchiveThread { .. }
            | ClientMessage::EditMessage { .. }
            | ClientMessage::DeleteMessage { .. })
    ) && !chat.backpressure.lock().unwrap().allow(account)
    {
        let mut err = ProtocolError::new(ErrorCode::RateLimited, "Request rate exceeded");
        err.retry_after_ms = Some(100);
        return writer
            .respond(&ServerMessage::Error {
                request_id: id,
                error: err,
            })
            .await;
    }
    let mut target = match &request {
        Ok(
            ClientMessage::History {
                conversation_id, ..
            }
            | ClientMessage::SendMessage {
                conversation_id, ..
            }
            | ClientMessage::MarkRead {
                conversation_id, ..
            }
            | ClientMessage::UpdateGroupDm {
                conversation_id, ..
            }
            | ClientMessage::AddGroupDmMember {
                conversation_id, ..
            }
            | ClientMessage::LeaveGroupDm {
                conversation_id, ..
            }
            | ClientMessage::ArchiveThread {
                conversation_id, ..
            }
            | ClientMessage::SetReaction {
                conversation_id, ..
            }
            | ClientMessage::SetPin {
                conversation_id, ..
            }
            | ClientMessage::LocateMessage {
                conversation_id, ..
            }
            | ClientMessage::LinkPreview {
                conversation_id, ..
            }
            | ClientMessage::MentionCandidates {
                conversation_id, ..
            }
            | ClientMessage::ListPins {
                conversation_id, ..
            }
            | ClientMessage::EditMessage {
                conversation_id, ..
            }
            | ClientMessage::DeleteMessage {
                conversation_id, ..
            },
        ) => Some(request::Target::Conversation(*conversation_id)),
        Ok(
            ClientMessage::UpdateCommunity { community_id, .. }
            | ClientMessage::SetMemberRoles { community_id, .. }
            | ClientMessage::RemoveMember { community_id, .. }
            | ClientMessage::LeaveCommunity { community_id, .. }
            | ClientMessage::TransferOwnership { community_id, .. }
            | ClientMessage::CreateCategory { community_id, .. }
            | ClientMessage::CreateChannel { community_id, .. }
            | ClientMessage::SetRoleScope { community_id, .. },
        ) => Some(request::Target::Community(*community_id)),
        Ok(
            ClientMessage::UpdateChannel {
                conversation_id, ..
            }
            | ClientMessage::DeleteChannel {
                conversation_id, ..
            },
        ) => Some(request::Target::Conversation(*conversation_id)),
        _ => None,
    };
    if let Some(request::Target::Conversation(conversation)) = target {
        target = request::Target::resolve(&chat.pool, conversation).await?;
    }
    if let Ok(
        ClientMessage::UpdateCategory { category_id, .. }
        | ClientMessage::DeleteCategory { category_id, .. },
    ) = &request
    {
        let community: Option<Uuid> =
            sqlx::query_scalar("SELECT community_id FROM categories WHERE id=$1")
                .bind(category_id)
                .fetch_optional(&chat.pool)
                .await?;
        target = community.map(request::Target::Community);
    }
    let mut status_targets = Vec::new();
    let mut first_leave = false;
    let mut response = match request {
        Ok(ClientMessage::Ping { request_id }) => ServerMessage::Pong { request_id },
        Ok(ClientMessage::LocateMessage {
            request_id,
            conversation_id,
            message_id,
        }) => search::locate(chat, account, request_id, conversation_id, message_id).await?,
        Ok(ClientMessage::SearchMessages {
            request_id,
            query,
            include_private,
            before,
        }) => search::search(chat, account, request_id, &query, include_private, before).await?,
        Ok(ClientMessage::History {
            request_id,
            conversation_id,
            before_seq,
            after_seq,
            limit,
        }) if (1..=v2::HISTORY_PAGE_MAX).contains(&limit)
            && (before_seq.is_none() || after_seq.is_none()) =>
        {
            history_page(
                chat,
                account,
                request_id,
                conversation_id,
                before_seq,
                after_seq,
                limit,
            )
            .await?
        }
        Ok(ClientMessage::LinkPreview {
            request_id,
            conversation_id,
            message_id,
        }) => {
            preview::message_preview(chat, account, request_id, conversation_id, message_id).await?
        }
        Ok(ClientMessage::SearchGifs { request_id, query }) => {
            chat.previews.gifs(request_id, query).await
        }
        Ok(ClientMessage::MentionCandidates {
            request_id,
            conversation_id,
            query,
        }) => search::mention_candidates(chat, account, request_id, conversation_id, query).await?,
        Ok(ClientMessage::ListPins {
            request_id,
            conversation_id,
        }) => search::pins(chat, account, request_id, conversation_id).await?,
        Ok(ClientMessage::MarkRead {
            request_id,
            conversation_id,
            read_seq,
        }) => {
            match chat
                .requests
                .mark_read(account, request_id, conversation_id, read_seq)
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    tracing::warn!(%err, "mark_read failed");
                    error(ErrorCode::Internal, Some(request_id))
                }
            }
        }
        Ok(ClientMessage::SendMessage {
            request_id,
            conversation_id,
            body,
        }) if valid_body(&body) => {
            match chat
                .requests
                .send_message(account, request_id, conversation_id, body)
                .await
            {
                Ok(
                    request::RequestOutcome::Inserted {
                        request_id,
                        response,
                    }
                    | request::RequestOutcome::Duplicate {
                        request_id,
                        response,
                    },
                ) => {
                    let policy = store::policy_access(&chat.pool, account).await?;
                    if target.is_some_and(|target| target.visible(&policy)) {
                        serde_json::from_value(response)?
                    } else {
                        error(ErrorCode::Forbidden, Some(request_id))
                    }
                }
                Ok(request::RequestOutcome::Conflict { request_id }) => {
                    error(ErrorCode::IdempotencyConflict, Some(request_id))
                }
                Ok(request::RequestOutcome::Rejected { request_id, code }) => {
                    error(code, Some(request_id))
                }
                Ok(request::RequestOutcome::RateLimited {
                    request_id,
                    retry_after_ms,
                }) => rate_limited(request_id, retry_after_ms),
                Ok(request::RequestOutcome::NotImplemented { request_id }) => {
                    not_implemented(request_id)
                }
                Ok(request::RequestOutcome::Forbidden) => {
                    error(ErrorCode::Forbidden, Some(request_id))
                }
                Err(err) => {
                    tracing::warn!(%err, "request failed");
                    error(ErrorCode::Internal, Some(request_id))
                }
            }
        }
        Ok(
            request @ (ClientMessage::UpdateCommunity { .. }
            | ClientMessage::SetMemberRoles { .. }
            | ClientMessage::RemoveMember { .. }
            | ClientMessage::LeaveCommunity { .. }
            | ClientMessage::TransferOwnership { .. }),
        ) => {
            let invalid = match &request {
                ClientMessage::UpdateCommunity { name, .. } => name
                    .as_ref()
                    .is_some_and(|n| n.trim().is_empty() || !(1..=64).contains(&n.chars().count())),
                ClientMessage::SetMemberRoles { role_ids, .. } => {
                    role_ids
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != role_ids.len()
                }
                _ => false,
            };
            let Some(request::Target::Community(scope)) = target else {
                unreachable!()
            };
            if invalid {
                error(ErrorCode::BadRequest, id)
            } else {
                match chat
                    .requests
                    .community(chat.access.clone(), account, id.unwrap(), scope, request)
                    .await
                {
                    Ok(request::RequestOutcome::Inserted { response, .. }) => {
                        let response = serde_json::from_value(response)?;
                        first_leave = matches!(response, ServerMessage::CommunityLeft { .. });
                        response
                    }
                    Ok(request::RequestOutcome::Duplicate { response, .. }) => {
                        serde_json::from_value(response)?
                    }
                    Ok(request::RequestOutcome::Conflict { .. }) => {
                        error(ErrorCode::IdempotencyConflict, id)
                    }
                    Ok(request::RequestOutcome::Rejected { code, .. }) => error(code, id),
                    Ok(request::RequestOutcome::Forbidden) => error(ErrorCode::Forbidden, id),
                    Ok(request::RequestOutcome::RateLimited {
                        request_id,
                        retry_after_ms,
                    }) => rate_limited(request_id, retry_after_ms),
                    Ok(request::RequestOutcome::NotImplemented { request_id }) => {
                        not_implemented(request_id)
                    }
                    Err(err) => {
                        tracing::warn!(%err, "community request failed");
                        error(ErrorCode::Internal, id)
                    }
                }
            }
        }
        Ok(
            request @ (ClientMessage::CreateCategory { .. }
            | ClientMessage::UpdateCategory { .. }
            | ClientMessage::DeleteCategory { .. }
            | ClientMessage::CreateChannel { .. }
            | ClientMessage::UpdateChannel { .. }
            | ClientMessage::DeleteChannel { .. }
            | ClientMessage::SetRoleScope { .. }),
        ) => {
            let invalid = match &request {
                ClientMessage::CreateCategory {
                    name, access_mode, ..
                }
                | ClientMessage::CreateChannel {
                    name, access_mode, ..
                } => {
                    let trimmed = name.trim();
                    trimmed.is_empty()
                        || trimmed.chars().count() > 64
                        || access_mode
                            .as_deref()
                            .is_some_and(|mode| !store::valid_access_mode(mode))
                }
                ClientMessage::UpdateCategory {
                    name, access_mode, ..
                } => {
                    name.as_ref()
                        .and_then(Option::as_deref)
                        .map(|name| {
                            let trimmed = name.trim();
                            trimmed.is_empty() || trimmed.chars().count() > 64
                        })
                        .unwrap_or(false)
                        || access_mode
                            .as_deref()
                            .is_some_and(|mode| !store::valid_access_mode(mode))
                }
                ClientMessage::UpdateChannel {
                    name, access_mode, ..
                } => {
                    name.as_deref().is_some_and(|name| {
                        let trimmed = name.trim();
                        trimmed.is_empty() || trimmed.chars().count() > 64
                    }) || access_mode
                        .as_deref()
                        .is_some_and(|mode| !store::valid_access_mode(mode))
                }
                ClientMessage::SetRoleScope {
                    scope_type,
                    permissions,
                    ..
                } => {
                    !matches!(scope_type.as_str(), "channel" | "conversation" | "category")
                        || store::parse_permission_names(permissions)
                            .is_none_or(|mask| mask & !crate::rbac::CHANNEL_BITS != 0)
                }
                _ => false,
            };
            if invalid {
                error(ErrorCode::BadRequest, id)
            } else {
                match chat
                    .requests
                    .handle_channel_category(chat.access.clone(), account, request)
                    .await
                {
                    Ok(
                        request::RequestOutcome::Inserted { response, .. }
                        | request::RequestOutcome::Duplicate { response, .. },
                    ) => serde_json::from_value(response)?,
                    Ok(request::RequestOutcome::Conflict { .. }) => {
                        error(ErrorCode::IdempotencyConflict, id)
                    }
                    Ok(request::RequestOutcome::Rejected { code, .. }) => error(code, id),
                    Ok(request::RequestOutcome::Forbidden) => error(ErrorCode::Forbidden, id),
                    Ok(request::RequestOutcome::RateLimited {
                        request_id,
                        retry_after_ms,
                    }) => rate_limited(request_id, retry_after_ms),
                    Ok(request::RequestOutcome::NotImplemented { request_id }) => {
                        not_implemented(request_id)
                    }
                    Err(err) => {
                        tracing::warn!(%err, "admin request failed");
                        error(ErrorCode::Internal, id)
                    }
                }
            }
        }
        Ok(
            request @ (ClientMessage::CreateDm { .. }
            | ClientMessage::CreateGroupDm { .. }
            | ClientMessage::UpdateGroupDm { .. }
            | ClientMessage::AddGroupDmMember { .. }
            | ClientMessage::LeaveGroupDm { .. }
            | ClientMessage::CreateThread { .. }
            | ClientMessage::ArchiveThread { .. }
            | ClientMessage::SetReaction { .. }
            | ClientMessage::SetPin { .. }
            | ClientMessage::EditMessage { .. }
            | ClientMessage::DeleteMessage { .. }),
        ) => {
            let outcome = if matches!(
                &request,
                ClientMessage::CreateDm { .. }
                    | ClientMessage::CreateGroupDm { .. }
                    | ClientMessage::UpdateGroupDm { .. }
                    | ClientMessage::AddGroupDmMember { .. }
                    | ClientMessage::LeaveGroupDm { .. }
            ) {
                chat.requests
                    .handle_dm(chat.access.clone(), account, request)
                    .await
            } else {
                chat.requests
                    .handle_thread_or_message_edit(chat.access.clone(), account, request)
                    .await
            };
            match outcome {
                Ok(request::RequestOutcome::Inserted { response, .. }) => {
                    let response = serde_json::from_value(response)?;
                    first_leave = matches!(response, ServerMessage::GroupDmLeft { .. });
                    response
                }
                Ok(request::RequestOutcome::Duplicate { response, .. }) => {
                    serde_json::from_value(response)?
                }
                Ok(request::RequestOutcome::Conflict { .. }) => {
                    error(ErrorCode::IdempotencyConflict, id)
                }
                Ok(request::RequestOutcome::Rejected { code, .. }) => error(code, id),
                Ok(request::RequestOutcome::Forbidden) => error(ErrorCode::Forbidden, id),
                Ok(request::RequestOutcome::RateLimited {
                    request_id,
                    retry_after_ms,
                }) => rate_limited(request_id, retry_after_ms),
                Ok(request::RequestOutcome::NotImplemented { request_id }) => {
                    not_implemented(request_id)
                }
                Err(err) => {
                    tracing::warn!(%err, "conversation request failed");
                    error(ErrorCode::Internal, id)
                }
            }
        }
        Ok(ClientMessage::RequestStatus {
            request_id,
            request_ids,
        }) if request_ids.len() <= 100 => {
            match chat
                .requests
                .status_with_targets(account, &request_ids)
                .await
            {
                Ok(results) => {
                    let (results, targets) = results.into_iter().unzip();
                    status_targets = targets;
                    ServerMessage::RequestStatus {
                        request_id,
                        results,
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, "request status lookup failed");
                    error(ErrorCode::Internal, Some(request_id))
                }
            }
        }
        _ => error(ErrorCode::BadRequest, id),
    };
    #[cfg(test)]
    if let Some(gate) = &chat.response_gate {
        stage(chat, "response_ready");
        gate.acquire().await?.forget();
    }
    match &response {
        ServerMessage::DmReady { conversation, .. }
        | ServerMessage::GroupDmCreated { conversation, .. }
        | ServerMessage::GroupDmUpdated { conversation, .. }
        | ServerMessage::GroupDmMemberAdded { conversation, .. }
        | ServerMessage::ChannelCreated { conversation, .. }
        | ServerMessage::ThreadCreated { conversation, .. }
        | ServerMessage::ThreadUpdated { conversation, .. } => {
            target = request::Target::resolve(&chat.pool, conversation.id).await?;
        }
        ServerMessage::CategoryCreated { category, .. }
        | ServerMessage::CategoryUpdated { category, .. } => {
            target = Some(request::Target::Community(category.community_id));
        }
        _ => {}
    }
    if let ServerMessage::SearchResults { matches, .. }
    | ServerMessage::PinsListed { matches, .. } = &mut response
    {
        let ids: Vec<Uuid> = matches.iter().map(|row| row.message_id).collect();
        let current: HashMap<Uuid, i64> = sqlx::query_as::<_, (Uuid, i64)>(
            "SELECT id,version FROM messages WHERE id=ANY($1) AND deleted_at IS NULL",
        )
        .bind(ids)
        .fetch_all(&chat.pool)
        .await?
        .into_iter()
        .collect();
        matches.retain(|row| current.get(&row.message_id) == Some(&row.version));
    }
    let state = entry.read().await?;
    let visible =
        |target: Option<request::Target>| target.is_some_and(|target| target.allowed(&state));
    if let ServerMessage::SearchResults { matches, .. } = &mut response {
        matches.retain(|row| {
            state
                .visible_conversation_ids
                .contains(&row.parent_id.unwrap_or(row.conversation_id))
        });
    }
    let permitted = match &response {
        ServerMessage::LocatedMessage { .. }
        | ServerMessage::LinkPreview { .. }
        | ServerMessage::MentionCandidates { .. }
        | ServerMessage::PinsListed { .. }
        | ServerMessage::MessageRichUpdated { .. } => visible(target),
        ServerMessage::HistoryPage { messages, .. } => {
            visible(target)
                && messages.iter().all(|message| match target {
                    Some(
                        request::Target::Conversation(id)
                        | request::Target::Thread {
                            conversation: id, ..
                        },
                    ) => id == message.conversation_id,
                    _ => false,
                })
        }
        ServerMessage::GroupDmLeft {
            request_id,
            conversation_id,
        } => {
            visible(target)
                || (first_leave
                    && Some(*request_id) == id
                    && target == Some(request::Target::Conversation(*conversation_id)))
        }
        ServerMessage::DmReady { .. }
        | ServerMessage::GroupDmCreated { .. }
        | ServerMessage::GroupDmUpdated { .. }
        | ServerMessage::GroupDmMemberAdded { .. }
        | ServerMessage::ThreadCreated { .. }
        | ServerMessage::ThreadUpdated { .. }
        | ServerMessage::ReadStateUpdated { .. }
        | ServerMessage::MessageUpdated { .. }
        | ServerMessage::MessageDeleted { .. }
        | ServerMessage::CategoryCreated { .. }
        | ServerMessage::CategoryUpdated { .. }
        | ServerMessage::CategoryDeleted { .. }
        | ServerMessage::ChannelCreated { .. }
        | ServerMessage::ChannelUpdated { .. }
        | ServerMessage::RoleScopeUpdated { .. }
        | ServerMessage::Ack { .. }
        | ServerMessage::CommunityUpdated { .. }
        | ServerMessage::MemberRolesUpdated { .. }
        | ServerMessage::MemberRemoved { .. }
        | ServerMessage::OwnershipTransferred { .. } => visible(target),
        ServerMessage::CommunityLeft {
            request_id,
            community_id,
        } => {
            visible(target)
                || (first_leave
                    && Some(*request_id) == id
                    && target == Some(request::Target::Community(*community_id)))
        }
        _ => true,
    };
    if !permitted {
        response = error(ErrorCode::Forbidden, id);
    }
    if let ServerMessage::RequestStatus { results, .. } = &mut response {
        for (index, result) in results.iter_mut().enumerate() {
            let target = status_targets.get(index).copied().flatten();
            if matches!(result.status, v2::RequestStatus::Completed) && !visible(target) {
                result.status = v2::RequestStatus::Forbidden;
                result.response = None;
            }
        }
    }
    #[cfg(test)]
    if matches!(
        response,
        ServerMessage::HistoryPage { .. }
            | ServerMessage::Ack { .. }
            | ServerMessage::RequestStatus { .. }
            | ServerMessage::CommunityUpdated { .. }
            | ServerMessage::MemberRolesUpdated { .. }
            | ServerMessage::MemberRemoved { .. }
            | ServerMessage::CommunityLeft { .. }
            | ServerMessage::OwnershipTransferred { .. }
            | ServerMessage::ReadStateUpdated { .. }
    ) {
        stage(chat, "private_response_write");
    }
    if let ServerMessage::LocatedMessage {
        conversation_id,
        messages,
        ..
    } = &mut response
    {
        chat.history_cache
            .reconcile_page(*conversation_id, messages);
    }
    if let ServerMessage::HistoryPage { messages, .. } = &mut response
        && let Some(message) = messages.first()
    {
        chat.history_cache
            .reconcile_page(message.conversation_id, messages);
    }
    if let ServerMessage::RequestStatus {
        request_id,
        results,
    } = response
    {
        let frames = status_frames(request_id, results)?;
        match &mut writer {
            ResponseWriter::Ws(socket) => {
                for frame in frames {
                    write(socket, &frame).await?;
                }
            }
            ResponseWriter::Deferred(_) => {
                anyhow::bail!("status response cannot use external-I/O queue")
            }
            ResponseWriter::Wt(stream) => {
                let encoded = frames
                    .iter()
                    .map(serde_json::to_vec)
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                timeout(WRITE_TIMEOUT, stream.write_batch(&encoded)).await??;
            }
        }
    } else {
        writer.respond(&response).await?;
    }
    drop(state);

    Ok(())
}

async fn signal_resync(socket: &mut Transport<'_>, active_snapshot: Option<Uuid>) -> Result<()> {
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
    let target = request::Target::resolve(&chat.pool, conversation).await?;
    let policy = store::policy_access(&chat.pool, account).await?;
    if !target.is_some_and(|target| target.visible(&policy)) {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    }
    let rows = history_rows(
        &chat.history_cache,
        conversation,
        before,
        after,
        limit,
        async || Ok(messages::history_v2(&chat.pool, conversation, before, after, limit).await?),
    )
    .await?;
    history_response(request_id, rows, before, after, limit)
}

async fn history_rows(
    cache: &history_cache::HistoryCache,
    conversation: Uuid,
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
    fetch: impl AsyncFnOnce() -> Result<Vec<v2::Message>>,
) -> Result<Vec<v2::Message>> {
    let cached = cache.is_cached(conversation);
    let refresh = cached
        && (before
            .is_some_and(|cursor| cache.min_seq(conversation).is_some_and(|min| cursor < min))
            || after.is_some_and(|cursor| {
                cache.max_seq(conversation).is_some_and(|max| {
                    cursor.saturating_sub(max) > history_cache::GAP_REFRESH_THRESHOLD
                })
            }));

    // A cache hit must cover the entire requested range, including lookahead.
    // Latest requests need SQL to establish the current high watermark.
    let cached_rows = cache.get_page(conversation, before, after, limit + 1);
    match cached_rows {
        Some(mut rows) if !refresh && complete_cached_page(&rows, before, after, limit) => {
            cache.reconcile_page(conversation, &mut rows);
            Ok(rows)
        }
        _ => {
            let mut sql_rows = fetch().await?;
            if refresh {
                cache.refresh_page(conversation, &mut sql_rows);
            } else {
                cache.reconcile_page(conversation, &mut sql_rows);
            }
            Ok(sql_rows)
        }
    }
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
        gate.acquire().await?.forget();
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
    use tokio_tungstenite::tungstenite::Message as Frame;

    use crate::chat::test_support::*;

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
        let chat = chat(pool).with_admission(1, 1, false);
        let mut client = connect(chat.clone()).await;
        let ip = "127.0.0.1".parse().unwrap();
        assert!(chat.admission.reserve(ip).is_none());
        tokio::time::advance(Duration::from_secs(9)).await;
        send(
            &mut client,
            json!({"type":"ping","request_id":Uuid::now_v7()}),
        )
        .await;
        assert_eq!(response(&mut client).await["code"], "not_ready");
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(!matches!(client.next().await, Some(Ok(Frame::Text(_)))));
        assert!(chat.admission.reserve(ip).is_some());
        let client = connect(chat.clone()).await;
        assert!(chat.admission.reserve(ip).is_none());
        drop(client);
        // Wait for the socket EOF to be observed by the server task.
        for _ in 0..100 {
            if chat.admission.reserve(ip).is_some() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("EOF did not release connection admission");
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn bootstrapped_owner_snapshot_and_message(pool: PgPool) -> Result<()> {
        let password = "a secure test password";
        let hash = crate::auth::hash_password(password)?;
        crate::cli::bootstrap_owner(&pool, "Ada", "ada", &hash, "Named").await?;
        let account: Uuid = sqlx::query_scalar(
            "SELECT owner_account_id FROM communities WHERE name = 'Named' AND approval_required",
        )
        .fetch_one(&pool)
        .await?;
        let channel = crate::store::access_for_account(&pool, account)
            .await?
            .unwrap()
            .channel_id;
        let chat = chat(pool.clone());
        let (session, _) = chat
            .auth
            .login("ada", password, "test")
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let mut client = connect(chat.clone()).await;
        let (ticket, _) = chat.auth.issue_ticket(session.id, account);
        send(&mut client, hello(&ticket, 2)).await;
        assert_eq!(response(&mut client).await["type"], "welcome");
        let mut visible = false;
        loop {
            let frame = response(&mut client).await;
            if frame["type"] == "snapshot_end" {
                break;
            }
            if let Some(conversations) = frame["conversations"].as_array() {
                visible |= conversations.iter().any(|c| c["id"] == channel.to_string());
            }
        }
        assert!(visible);
        let request_id = Uuid::now_v7();
        send(&mut client, json!({"type":"send_message","request_id":request_id,"conversation_id":channel,"body":"hello"})).await;
        loop {
            let frame = response(&mut client).await;
            if frame["type"] == "ack" {
                assert_eq!(frame["request_id"], request_id.to_string());
                assert_eq!(frame["seq"], 1);
                break;
            }
            assert_eq!(frame["type"], "event");
        }
        let history_id = Uuid::now_v7();
        send(
            &mut client,
            json!({"type":"history","request_id":history_id,"conversation_id":channel,"limit":10}),
        )
        .await;
        loop {
            let frame = response(&mut client).await;
            if frame["request_id"] == history_id.to_string() {
                assert_eq!(frame["type"], "history_page");
                assert_eq!(frame["messages"][0]["body"], "hello");
                break;
            }
            assert_eq!(frame["type"], "event");
        }
        Ok(())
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
                routing: snapshot::Audience::User(account),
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
        crate::store::fixture_community(&pool, community, "local").await?;
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        for id in [account, during, before] {
            sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Original')")
                .bind(id)
                .execute(&pool)
                .await?;
            sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM conversations WHERE id = $1), $2)")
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
                routing: snapshot::Audience::User(id),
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
        // Removing a peer changes profile access and must use the registry barrier.
        change_access(&chat, during, channel, false).await;
        let removal = mutate(&pool, account, during, true).await?;
        // Publish in reverse commit order while the snapshot is blocked.
        chat.events.send(removal)?;
        chat.events.send(older)?;
        gate.add_permits(2);

        let mut reducer = v2::SnapshotReducer::default();
        loop {
            let frame = response(&mut client).await;
            let end = frame["type"] == "snapshot_end";
            if frame["type"] == "snapshot_aborted" {
                gate.add_permits(1);
            }
            reducer.receive(serde_json::from_value(frame)?).unwrap();
            if end {
                break;
            }
        }
        assert!(!reducer.state.entities().any(|(kind, data)| kind == "user"
            && (data["account_id"] == during.to_string()
                || data["account_id"] == before.to_string())));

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
            "SELECT a.id, a.display_name, a.version FROM accounts a JOIN community_members m ON a.id = m.account_id WHERE a.deleted_at IS NULL AND m.deleted_at IS NULL ORDER BY a.id",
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
            json!({"max_frame_bytes":262144,"target_chunk_bytes":196608,"max_body_bytes":4096,"history_page_max":100,"group_dm_max_participants":16,"link_previews":chat.previews.enabled(),"giphy_enabled":chat.previews.giphy_enabled()})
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
                routing: snapshot::Audience::User(account),
                message: json!({"type":"event","kind":"user_upserted"}),
            })
            .unwrap();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn invisible_conversation_does_not_trigger_resync(pool: PgPool) {
        let (chat, account, mut client, gate, _) = backpressure_fixture(pool).await;
        finish_snapshot(&mut client, &gate).await;
        chat.events
            .send(snapshot::BusEvent {
                xid: 0,
                audience: vec![account],
                routing: snapshot::Audience::Conversation {
                    entity: Uuid::nil(),
                    access: Uuid::nil(),
                },
                message: json!({"type":"event","kind":"resync_required"}),
            })
            .unwrap();
        let id = Uuid::now_v7();
        // A following bus event, rather than the request scheduler, fences the resync.
        chat.events.send(snapshot::BusEvent {
            xid:u64::MAX,audience:vec![account],routing:snapshot::Audience::User(account),
            message:json!({"type":"event","kind":"user_upserted","entity":{"type":"user","key":account},"version":1,"data":{"account_id":account,"display_name":"fence","version":1}}),
        }).unwrap();
        let frame = response(&mut client).await;
        assert_eq!(frame["kind"], "user_upserted");
        send(&mut client, json!({"type":"ping","request_id":id})).await;
        assert_eq!(response(&mut client).await["type"], "pong");
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn non_v7_request_ids_are_rejected_without_target_lookup(pool: PgPool) {
        let (chat, _, mut client, gate, _) = backpressure_fixture(pool).await;
        finish_snapshot(&mut client, &gate).await;
        // Any attempt to resolve a conversation or category now fails immediately.
        chat.pool.close().await;
        let id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let target = Uuid::now_v7();
        for request in [
            json!({"type":"mark_read","request_id":id,"conversation_id":target,"read_seq":1}),
            json!({"type":"history","request_id":id,"conversation_id":target,"limit":10}),
            json!({"type":"delete_category","request_id":id,"category_id":target}),
        ] {
            send(&mut client, request).await;
            let frame = response(&mut client).await;
            assert_eq!(frame["type"], "error");
            assert_eq!(frame["code"], "bad_request");
            assert_eq!(frame["request_id"], id.to_string());
        }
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
                    routing: snapshot::Audience::User(account),
                    message: message.clone(),
                })
                .unwrap();
            wait_stage(&mut stages, "buffered").await;
        }
        chat.events
            .send(snapshot::BusEvent {
                xid: u64::MAX,
                audience: vec![account],
                routing: snapshot::Audience::User(account),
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
                    routing: snapshot::Audience::Account(account),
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
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"resnapshot","request_id":id})).await;
        assert_eq!(response(&mut client).await["type"], "resnapshot_started");
        wait_stage(&mut stages, "snapshot").await;
        let id = Uuid::now_v7();
        send(&mut client, json!({"type":"resnapshot","request_id":id})).await;
        let frame = response(&mut client).await;
        assert_eq!(frame["code"], "rate_limited");
        assert!(frame["retry_after_ms"].as_u64().unwrap() > 0);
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
        let frame = response(&mut client).await;
        assert_eq!(frame["code"], "rate_limited");
        assert!(frame["retry_after_ms"].as_u64().unwrap() > 0);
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
            if i == 0 {
                assert_eq!(frame["type"], "resnapshot_started");
            } else {
                assert_eq!(frame["code"], "rate_limited");
                assert!(frame["retry_after_ms"].as_u64().unwrap() > 0);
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
            "INSERT INTO community_members (community_id, account_id) SELECT (SELECT community_id FROM conversations WHERE id = $1), unnest($2::uuid[])",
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
        let scope: Uuid =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id = $1")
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
        assert_eq!(response(&mut client).await["kind"], "read_state_upserted");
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

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn queued_private_responses_recheck_after_revocation(pool: PgPool) {
        scoped_response_revocation(pool, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_queued_private_responses_recheck_after_revocation(pool: PgPool) {
        scoped_response_revocation(pool, true).await;
    }

    async fn scoped_response_revocation(pool: PgPool, wt: bool) {
        let (mut chat, account, channel) = history_fixture(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&chat.pool)
            .await
            .unwrap();
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(scope)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        activate_fixture_owner(&chat.pool, scope, owner).await;
        let (mod_role,user_role): (Uuid,Uuid) = sqlx::query_as(
            "SELECT m.id,u.id FROM roles m JOIN roles u ON m.community_id=u.community_id WHERE m.community_id=$1 AND m.system_kind='mod' AND u.system_kind='user'")
            .bind(scope).fetch_one(&chat.pool).await.unwrap();
        sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
            .bind(scope)
            .bind(account)
            .bind(mod_role)
            .execute(&chat.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE conversations SET access_mode='scoped' WHERE id=$1")
            .bind(channel)
            .execute(&chat.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) VALUES($1,$2,$3,'channel',$4,$5)")
            .bind(Uuid::now_v7()).bind(scope).bind(mod_role).bind(channel)
            .bind(crate::rbac::VIEW_CHANNEL | crate::rbac::SEND_MESSAGES).execute(&chat.pool).await.unwrap();
        let (_, owner_ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut owner_client = Slice2Client::connect(chat.clone(), &owner_ticket, wt).await;
        owner_client.finish_snapshot().await;
        let session = Uuid::now_v7();
        sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1,$2,$3,'Test',now()+interval '1 hour')")
            .bind(session).bind(account).bind(vec![0u8;32]).execute(&chat.pool).await.unwrap();
        let id = Uuid::now_v7();
        chat.requests
            .send_message(account, id, channel, "private".into())
            .await
            .unwrap();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let (stages, mut observed) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages);
        chat.response_gate = Some(gate.clone());
        for request in [
            json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":10}),
            json!({"type":"send_message","request_id":id,"conversation_id":channel,"body":"private"}),
            json!({"type":"request_status","request_id":Uuid::now_v7(),"request_ids":[id]}),
        ] {
            let (ticket, _) = chat.auth.issue_ticket(session, account);
            let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
            client.finish_snapshot().await;
            let mut reply = client.request(request.clone()).await;
            wait_stage(&mut observed, "response_ready").await;
            assert_eq!(mutation_reply(&mut owner_client,json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":account,"role_ids":[user_role]})).await["type"],"member_roles_updated");
            gate.add_permits(1);
            let frame = match &mut reply {
                Some(stream) => wt_response(stream).await,
                None => client.next().await,
            };
            if request["type"] == "request_status" {
                assert_eq!(frame["results"][0]["status"], "forbidden");
                assert!(frame["results"][0].get("response").is_none());
            } else {
                assert_eq!(frame["code"], "forbidden");
            }
            drop(client);
            assert_eq!(mutation_reply(&mut owner_client,json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":account,"role_ids":[user_role,mod_role]})).await["type"],"member_roles_updated");
        }
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        client.finish_snapshot().await;
        let mut tx = access::scope_transaction(&chat.pool, scope).await.unwrap();
        sqlx::query("UPDATE role_scopes SET deleted_at=now() WHERE community_id=$1 AND role_id=$2")
            .bind(scope)
            .bind(mod_role)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) SELECT $1,$2,id,'channel',$3,$4 FROM roles WHERE community_id=$2 AND system_kind='user'").bind(Uuid::now_v7()).bind(scope).bind(channel).bind(crate::rbac::VIEW_CHANNEL).execute(&mut *tx).await.unwrap();
        // This change removes send but preserves the visible conversation set.
        chat.access
            .commit_policy_change(&chat.pool, scope, account, tx)
            .await
            .unwrap();
        // Permission-map changes now trigger a fresh snapshot even when
        // conversation visibility is unchanged.
        client.finish_snapshot().await;
        for (request, expected) in [
            (
                json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":10}),
                "history_page",
            ),
            (
                json!({"type":"send_message","request_id":id,"conversation_id":channel,"body":"private"}),
                "ack",
            ),
            (
                json!({"type":"request_status","request_id":Uuid::now_v7(),"request_ids":[id]}),
                "request_status",
            ),
            (
                json!({"type":"send_message","request_id":Uuid::now_v7(),"conversation_id":channel,"body":"denied"}),
                "error",
            ),
        ] {
            let reply = client.request(request).await;
            wait_stage(&mut observed, "response_ready").await;
            gate.add_permits(1);
            let frame = if let Some(mut stream) = reply {
                wt_response(&mut stream).await
            } else {
                client.next().await
            };
            assert_eq!(frame["type"], expected);
            if expected == "request_status" {
                assert_eq!(frame["results"][0]["status"], "completed");
            }
            if expected == "error" {
                assert_eq!(frame["code"], "forbidden");
            }
        }
        drop(client);
        change_access(&chat, account, channel, false).await;
        let (ticket, _) = chat.auth.issue_ticket(session, account);
        let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        loop {
            let frame = client.next().await;
            assert!(frame.get("conversations").is_none());
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
    }

    fn cached_message(conversation: Uuid, seq: i64, body: String) -> v2::Message {
        v2::Message {
            message_id: Uuid::now_v7(),
            conversation_id: conversation,
            seq,
            author_account_id: Uuid::now_v7(),
            body,
            created_at: "2026-12-24T00:00:00.000000Z".into(),
            author_display_name: Some("test".into()),
            reactions: Default::default(),
            pinned: false,
            deleted_at: None,
            edited_at: None,
            version: 0,
        }
    }

    #[test]
    fn thread_message_event_inherits_parent_access() {
        let actor = Uuid::now_v7();
        let parent = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let routing = snapshot::Audience::Conversation {
            entity: thread,
            access: parent,
        };
        let mut state = access::AccessState::default();
        state.visible_conversation_ids.insert(parent);
        for kind in ["message_updated", "message_deleted"] {
            let event = json!({"kind":kind,"entity":{"type":"conversation","key":thread},"version":2,"data":{"conversation_id":thread,"version":2}});
            assert!(allows_event(&state, actor, &routing, &event));
            let mut invalid = event.clone();
            invalid["data"]["version"] = json!(1);
            assert!(!allows_event(&state, actor, &routing, &invalid));
            state.visible_conversation_ids.remove(&parent);
            assert!(!allows_event(&state, actor, &routing, &event));
            state.visible_conversation_ids.insert(parent);
        }
    }

    #[test]
    fn entity_audience_is_scoped_to_current_membership() {
        let account = Uuid::now_v7();
        let member = Uuid::now_v7();
        let channel = Uuid::now_v7();
        let community = Uuid::now_v7();
        let foreign = Uuid::now_v7();
        let mut state = access::AccessState::default();
        state
            .community_permissions
            .insert(community, crate::rbac::USER);
        state.visible_conversation_ids.insert(channel);
        state.peers.insert(member);
        let event = json!({"kind":"user_upserted","entity":{"type":"user","key":member},"data":{"account_id":member}});
        assert!(allows_event(
            &state,
            account,
            &snapshot::Audience::User(member),
            &event
        ));
        assert!(!allows_event(
            &state,
            account,
            &snapshot::Audience::User(foreign),
            &event
        ));
        let lists = v2::SnapshotLists {
            users: vec![v2::User {
                account_id: foreign,
                display_name: "private".into(),
                version: 1,
            }],
            ..Default::default()
        };
        assert!(!allows_lists(&state, account, &lists, &HashMap::new()));
    }

    #[test]
    fn slice2_private_event_routing() {
        let account = Uuid::now_v7();
        let applicant = Uuid::now_v7();
        let community = Uuid::now_v7();
        let id = Uuid::now_v7();
        let mut state = access::AccessState::default();
        state
            .community_permissions
            .insert(community, crate::rbac::MOD);
        let routing = snapshot::Audience::JoinRequest {
            community,
            applicant,
            entity: id,
        };
        let upsert = json!({"kind":"join_request_upserted","entity":{"type":"join_request","key":id},"version":2,"data":{"id":id,"community_id":community,"account_id":applicant,"version":2}});
        let removed = json!({"kind":"join_request_removed","entity":{"type":"join_request","key":id},"version":3,"data":{}});
        for event in [&upsert, &removed] {
            assert!(allows_event(&state, account, &routing, event));
            assert!(!allows_event(
                &state,
                account,
                &snapshot::Audience::Missing,
                event
            ));
            assert!(!allows_event(
                &state,
                account,
                &snapshot::Audience::Community(community),
                event
            ));
        }
        let mut mismatched = removed.clone();
        mismatched["entity"]["key"] = json!(Uuid::now_v7());
        assert!(!allows_event(&state, account, &routing, &mismatched));
        state
            .community_permissions
            .insert(community, crate::rbac::USER);
        for event in [&upsert, &removed] {
            assert!(!allows_event(&state, account, &routing, event));
            assert!(allows_event(&state, applicant, &routing, event));
        }
        let read = json!({"kind":"read_state_upserted","entity":{"type":"read_state","key":{"conversation_id":id,"account_id":account}},"version":1,"data":{"conversation_id":id,"version":1}});
        let routing = snapshot::Audience::ReadState {
            conversation: id,
            access: id,
            owner: account,
        };
        assert!(!allows_event(&state, account, &routing, &read));
        state.visible_conversation_ids.insert(id);
        assert!(allows_event(&state, account, &routing, &read));
        assert!(!allows_event(&state, applicant, &routing, &read));
    }

    #[tokio::test]
    async fn cold_history_read_populates_cache() {
        let cache = history_cache::HistoryCache::new();
        let conversation = Uuid::now_v7();
        assert!(cache.get_page(conversation, None, Some(0), 3).is_none());
        let rows = history_rows(&cache, conversation, None, Some(0), 2, async || {
            Ok((1..=3)
                .map(|seq| cached_message(conversation, seq, "test".into()))
                .collect())
        })
        .await
        .unwrap();
        assert_eq!(rows.len(), 3);
        assert!(cache.get_page(conversation, None, Some(0), 3).is_some());
        let cached = history_rows(&cache, conversation, None, Some(0), 2, async || {
            panic!("complete cached page should not fetch SQL")
        })
        .await
        .unwrap();
        assert_eq!(
            cached.iter().map(|row| row.seq).collect::<Vec<_>>(),
            [1, 2, 3]
        );
    }

    #[test]
    fn cache_evicts_least_recently_used_conversation() {
        let cache = history_cache::HistoryCache::new();
        let conversations: Vec<_> = (0..history_cache::MAX_CACHED_CONVERSATIONS)
            .map(|_| Uuid::now_v7())
            .collect();
        for &conversation in &conversations {
            cache.insert_messages(
                conversation,
                vec![cached_message(conversation, 1, "test".into())],
            );
        }
        assert!(cache.get_page(conversations[0], None, None, 1).is_some());
        cache.update_last_seq(conversations[1], 2);
        cache.insert_messages(
            conversations[2],
            vec![cached_message(conversations[2], 2, "test".into())],
        );
        let new_conversation = Uuid::now_v7();
        cache.update_last_seq(new_conversation, 1);
        assert!(!cache.is_cached(conversations[3]));
        for &conversation in &conversations[..3] {
            assert!(cache.is_cached(conversation));
        }
        let another = Uuid::now_v7();
        cache.insert_messages(another, vec![cached_message(another, 1, "test".into())]);
        assert!(!cache.is_cached(conversations[4]));
        assert!(cache.is_cached(another));
    }

    #[test]
    fn cache_bounds_messages_per_conversation() {
        let cache = history_cache::HistoryCache::new();
        let conversation = Uuid::now_v7();
        let capacity = history_cache::MAX_CACHED_MESSAGES as i64;
        cache.insert_messages(
            conversation,
            (1..=capacity + 1)
                .map(|seq| cached_message(conversation, seq, "test".into()))
                .collect(),
        );
        assert_eq!(cache.min_seq(conversation), Some(2));
        assert_eq!(cache.max_seq(conversation), Some(capacity + 1));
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

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_mark_read_rate_limit_bypasses_request_dedup(pool: PgPool) {
        let (chat, account, conversation) = history_fixture(pool.clone()).await;
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let mut device = Slice2Client::connect(chat, &ticket, false).await;
        device.finish_snapshot().await;
        let Slice2Client::Wss(client) = &mut device else {
            unreachable!()
        };
        let ids: Vec<_> = (0..100).map(|_| Uuid::now_v7()).collect();
        // Queue the whole burst before reading responses. Only the first request
        // changes state, so at most one live event can interleave with replies.
        for id in &ids {
            send(client.as_mut(), json!({"type":"mark_read","request_id":id,"conversation_id":conversation,"read_seq":0})).await;
        }
        let mut throttled = 0;
        for (index, id) in ids.iter().enumerate() {
            let reply = loop {
                let frame = device.next().await;
                if frame["type"] == "event" {
                    continue;
                }
                break frame;
            };
            assert_eq!(reply["request_id"], json!(id));
            if index < 40 || reply["type"] == "read_state_updated" {
                assert_eq!(reply["type"], "read_state_updated", "{reply}");
            } else {
                // Processing the burst can refill tokens between requests.
                assert_eq!(reply["type"], "error", "{reply}");
                assert_eq!(reply["code"], "rate_limited");
                assert!(reply["retry_after_ms"].as_u64().is_some_and(|ms| ms > 0));
                throttled += 1;
            }
        }
        assert!(throttled > 0, "the burst never reached the rate limit");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM request_dedup")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }

    async fn read_state_group(pool: &PgPool, account: Uuid, peer: Uuid) -> Uuid {
        let group = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind) VALUES ($1,'group_dm')")
            .bind(group)
            .execute(pool)
            .await
            .unwrap();
        for participant in [account, peer] {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES ($1,$2)",
            )
            .bind(group)
            .bind(participant)
            .execute(pool)
            .await
            .unwrap();
        }
        group
    }

    async fn read_state_thread(chat: &Chat, account: Uuid, parent: Uuid) -> Uuid {
        let request::RequestOutcome::Inserted { response, .. } = chat
            .requests
            .send_message(account, Uuid::now_v7(), parent, "parent".into())
            .await
            .unwrap()
        else {
            panic!("parent send failed");
        };
        let message: Uuid = serde_json::from_value(response["message_id"].clone()).unwrap();
        let thread = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind,community_id,parent_id,parent_message_id,name) SELECT $1,'thread',community_id,id,$3,'Thread' FROM conversations WHERE id=$2")
            .bind(thread).bind(parent).bind(message).execute(&chat.pool).await.unwrap();
        assert!(matches!(
            chat.requests
                .send_message(account, Uuid::now_v7(), thread, "thread".into())
                .await
                .unwrap(),
            request::RequestOutcome::Inserted { .. }
        ));
        thread
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn channel_revocation_drops_snapshot_read_states(pool: PgPool) {
        snapshot_read_state_access_loss(pool, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn group_leave_drops_snapshot_read_states(pool: PgPool) {
        snapshot_read_state_access_loss(pool, true).await;
    }

    async fn read_state_access_fixture(pool: PgPool, group: bool) -> (Chat, Uuid, Uuid, Uuid) {
        let (chat, account, channel) = history_fixture(pool.clone()).await;
        let parent = if group {
            let peer = Uuid::now_v7();
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES ($1,'Peer')")
                .bind(peer)
                .execute(&pool)
                .await
                .unwrap();
            read_state_group(&pool, account, peer).await
        } else {
            channel
        };
        let thread = read_state_thread(&chat, account, parent).await;
        (chat, account, parent, thread)
    }

    async fn revoke_read_state_access(chat: &Chat, account: Uuid, parent: Uuid, group: bool) {
        if group {
            let outcome = chat
                .requests
                .handle_dm(
                    chat.access.clone(),
                    account,
                    ClientMessage::LeaveGroupDm {
                        request_id: Uuid::now_v7(),
                        conversation_id: parent,
                    },
                )
                .await
                .unwrap();
            assert!(
                matches!(outcome, request::RequestOutcome::Inserted { response, .. } if response["type"] == "group_dm_left")
            );
        } else {
            change_access(chat, account, parent, false).await;
        }
    }

    fn read_state_handoff() -> (
        ReadStateHandoff,
        tokio::sync::mpsc::UnboundedReceiver<Value>,
    ) {
        let (observed, receiver) = tokio::sync::mpsc::unbounded_channel();
        (
            ReadStateHandoff {
                observed,
                release: Arc::new(tokio::sync::Semaphore::new(0)),
            },
            receiver,
        )
    }

    async fn pending_marker(observed: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Value {
        timeout(Duration::from_secs(10), observed.recv())
            .await
            .expect("read-state handoff was never reached")
            .unwrap()
    }

    async fn stored_read_states(pool: &PgPool, account: Uuid) -> Vec<(Uuid, i64, i64)> {
        sqlx::query_as("SELECT conversation_id,read_seq,version FROM read_states WHERE account_id=$1 ORDER BY conversation_id")
            .bind(account).fetch_all(pool).await.unwrap()
    }

    async fn assert_marker_free_snapshot(client: &mut Slice2Client) {
        let begin = client.next().await;
        assert_eq!(begin["type"], "snapshot_begin");
        loop {
            let frame = client.next().await;
            assert_eq!(frame["snapshot_id"], begin["snapshot_id"], "{frame}");
            assert!(frame.get("read_states").is_none(), "{frame}");
            if frame["type"] == "snapshot_end" {
                break;
            }
            assert_eq!(frame["type"], "snapshot_chunk");
        }
        let ping = Uuid::now_v7();
        client
            .request(json!({"type":"ping","request_id":ping}))
            .await;
        assert_eq!(
            client.next().await,
            json!({"type":"pong","request_id":ping})
        );
        assert!(
            timeout(Duration::from_millis(200), client.next())
                .await
                .is_err()
        );
    }

    async fn snapshot_read_state_access_loss(pool: PgPool, group: bool) {
        let (mut chat, account, parent, thread) =
            read_state_access_fixture(pool.clone(), group).await;
        let retained = stored_read_states(&pool, account).await;
        assert_eq!(retained.len(), 2);
        assert!(retained.iter().all(|(_, seq, _)| *seq == 1));
        let (gate, mut observed) = read_state_handoff();
        chat.snapshot_marker_gate = Some(gate.clone());
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, false).await;

        // Inspect the exact marker-bearing chunk built for this connection.
        let begin = client.next().await;
        assert_eq!(begin["type"], "snapshot_begin");
        let marker = pending_marker(&mut observed).await;
        assert_eq!(marker["type"], "snapshot_chunk");
        assert_eq!(marker["snapshot_id"], begin["snapshot_id"]);
        assert!(marker.get("conversations").is_none());
        let rows = marker["read_states"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (id, seq, version) in &retained {
            assert!(rows.iter().any(|row| row["conversation_id"] == json!(id)
                && row["read_seq"] == json!(seq)
                && row["version"] == json!(version)));
        }
        for index in 0..marker["index"].as_u64().unwrap() {
            let frame = client.next().await;
            assert_eq!(frame["type"], "snapshot_chunk");
            assert_eq!(frame["snapshot_id"], begin["snapshot_id"]);
            assert_eq!(frame["index"], index);
            assert!(frame.get("read_states").is_none(), "{frame}");
        }

        revoke_read_state_access(&chat, account, parent, group).await;
        gate.release.add_permits(1);
        let aborted = client.next().await;
        assert_eq!(aborted["type"], "snapshot_aborted");
        assert_eq!(aborted["snapshot_id"], marker["snapshot_id"]);
        assert_marker_free_snapshot(&mut client).await;
        assert_eq!(stored_read_states(&pool, account).await, retained);
        assert!(observed.try_recv().is_err());
        assert!(retained.iter().any(|(id, _, _)| *id == thread));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn channel_revocation_drops_live_parent_read_state(pool: PgPool) {
        live_read_state_access_loss(pool, false, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn channel_revocation_drops_live_thread_read_state(pool: PgPool) {
        live_read_state_access_loss(pool, false, true).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn group_leave_drops_live_parent_read_state(pool: PgPool) {
        live_read_state_access_loss(pool, true, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn group_leave_drops_live_thread_read_state(pool: PgPool) {
        live_read_state_access_loss(pool, true, true).await;
    }

    async fn live_read_state_access_loss(pool: PgPool, group: bool, in_thread: bool) {
        let (mut chat, account, parent, thread) =
            read_state_access_fixture(pool.clone(), group).await;
        let target = if in_thread { thread } else { parent };
        let (gate, mut observed) = read_state_handoff();
        chat.live_marker_gate = Some(gate.clone());
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, false).await;
        client.finish_snapshot().await;

        // The first committed event exercises the same dequeue gate with access intact.
        // The second is held after dequeue, before the access barrier is acquired.
        for seq in [2, 3] {
            assert!(matches!(
                chat.requests
                    .send_message(account, Uuid::now_v7(), target, "live".into())
                    .await
                    .unwrap(),
                request::RequestOutcome::Inserted { .. }
            ));
            let event = pending_marker(&mut observed).await;
            assert_eq!(event["type"], "event");
            assert_eq!(event["kind"], "read_state_upserted");
            assert_eq!(
                event["entity"]["key"],
                json!({"account_id":account,"conversation_id":target})
            );
            assert_eq!(event["data"]["conversation_id"], json!(target));
            assert_eq!(event["data"]["read_seq"], seq);
            let retained = stored_read_states(&pool, account).await;
            assert_eq!(retained.len(), 2);
            assert!(retained.iter().any(|(id, read_seq, version)| *id == target
                && *read_seq == seq
                && event["version"] == json!(version)));
            assert!(
                retained
                    .iter()
                    .any(|(id, read_seq, _)| *id != target && *read_seq == 1)
            );

            if seq == 2 {
                gate.release.add_permits(1);
                assert_eq!(client.next().await, event);
                assert_eq!(client.next().await["kind"], "message_created");
            } else {
                revoke_read_state_access(&chat, account, parent, group).await;
                gate.release.add_permits(1);
                let resync = client.next().await;
                assert_eq!(resync["type"], "event");
                assert_eq!(resync["kind"], "resync_required");
                assert_marker_free_snapshot(&mut client).await;
                assert_eq!(stored_read_states(&pool, account).await, retained);
                assert!(observed.try_recv().is_err());
            }
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_mark_read_syncs_only_the_owners_devices(pool: PgPool) {
        let (chat, account, conversation) = history_fixture(pool.clone()).await;
        let peer = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES ($1,'Peer')")
            .bind(peer)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) SELECT community_id,$2 FROM conversations WHERE id=$1")
            .bind(conversation).bind(peer).execute(&pool).await.unwrap();
        let group = read_state_group(&pool, account, peer).await;
        let thread = read_state_thread(&chat, account, group).await;
        let mut devices = Vec::new();
        let mut reducer = v2::SnapshotReducer::default();
        let unread = |reducer: &v2::SnapshotReducer| {
            let read_seq = reducer
                .state
                .entities()
                .find_map(|(kind, data)| {
                    (kind == "read_state" && data["conversation_id"] == json!(conversation))
                        .then(|| data["read_seq"].as_i64().unwrap())
                })
                .unwrap_or(0);
            (reducer.state.last_seq(conversation).unwrap() - read_seq).max(0)
        };
        for owner in [account, account, peer] {
            let (_, ticket) = wt_ticket(&chat, owner, 3600).await;
            let mut device = Slice2Client::connect(chat.clone(), &ticket, false).await;
            if devices.len() == 1 {
                loop {
                    let frame = device.next().await;
                    let done = frame["type"] == "snapshot_end";
                    reducer
                        .receive(serde_json::from_value(frame).unwrap())
                        .unwrap();
                    if done {
                        break;
                    }
                }
            } else {
                device.finish_snapshot().await;
            }
            devices.push(device);
        }
        let mut bus = chat.events.subscribe();
        let request_id = Uuid::now_v7();
        devices[0].request(json!({"type":"mark_read","request_id":request_id,"conversation_id":conversation,"read_seq":0})).await;
        let reply = devices[0].next().await;
        assert_eq!(reply["type"], "read_state_updated");
        assert_eq!(reply["request_id"], json!(request_id));
        let event = timeout(Duration::from_secs(5), bus.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.audience, vec![account]);
        assert!(
            matches!(event.routing, snapshot::Audience::ReadState { conversation: entity, access, owner } if entity == conversation && access == conversation && owner == account)
        );
        assert_eq!(event.message["kind"], "read_state_upserted");
        let live = devices[1].next().await;
        assert_eq!(live, event.message);
        reducer
            .receive(serde_json::from_value(live.clone()).unwrap())
            .unwrap();
        assert_eq!(unread(&reducer), 0);
        assert_eq!(live["data"]["conversation_id"], json!(conversation));
        // Confirm C remains responsive, then watch for any delayed private event.
        let ping = Uuid::now_v7();
        devices[2]
            .request(json!({"type":"ping","request_id":ping}))
            .await;
        let reply = devices[2].next().await;
        assert_eq!(reply["type"], "pong");
        assert_eq!(reply["request_id"], json!(ping));
        assert!(
            timeout(Duration::from_millis(200), devices[2].next())
                .await
                .is_err()
        );
        let request_id = Uuid::now_v7();
        let ack = mutation_reply(&mut devices[0], json!({"type":"send_message","request_id":request_id,"conversation_id":conversation,"body":"self-send"})).await;
        assert_eq!(ack["type"], "ack");
        let marker = devices[1].next().await;
        reducer
            .receive(serde_json::from_value(marker.clone()).unwrap())
            .unwrap();
        assert_eq!(
            unread(&reducer),
            0,
            "own send must never light up the unread badge"
        );
        assert_eq!(marker["kind"], "read_state_upserted");
        assert_eq!(marker["data"]["read_seq"], 1);
        let message = devices[1].next().await;
        assert_eq!(message["kind"], "message_created");
        reducer
            .receive(serde_json::from_value(message).unwrap())
            .unwrap();
        assert_eq!(reducer.state.last_seq(conversation), Some(1));
        assert_eq!(unread(&reducer), 0);
        assert_eq!(devices[2].next().await["kind"], "message_created");
        let expected: Vec<(Uuid,i64,i64)> = sqlx::query_as("SELECT conversation_id,read_seq,version FROM read_states WHERE account_id=$1 ORDER BY conversation_id")
            .bind(account).fetch_all(&pool).await.unwrap();
        assert_eq!(expected.len(), 3);
        assert!(expected.iter().all(|(_, seq, _)| *seq == 1));
        assert_eq!(
            expected
                .iter()
                .map(|(id, _, _)| *id)
                .collect::<std::collections::HashSet<_>>(),
            [conversation, group, thread].into_iter().collect()
        );
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let mut reconnected = Slice2Client::connect(chat.clone(), &ticket, false).await;
        let mut markers = Vec::new();
        loop {
            let frame = reconnected.next().await;
            if frame["type"] == "snapshot_end" {
                break;
            }
            if let Some(rows) = frame["read_states"].as_array() {
                markers.extend(rows.iter().cloned());
            }
        }
        assert!(markers.contains(&marker["data"]));
        let mut restored: Vec<(Uuid, i64, i64)> = markers
            .into_iter()
            .map(|value| {
                let row: v2::ReadState = serde_json::from_value(value).unwrap();
                (row.conversation_id, row.read_seq, row.version)
            })
            .collect();
        restored.sort_unstable_by_key(|row| row.0);
        assert_eq!(restored, expected);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_member_mutations(pool: PgPool) {
        member_mutations(pool, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_member_mutations(pool: PgPool) {
        member_mutations(pool, true).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_https_invitation_flow(pool: PgPool) -> Result<()> {
        https_invitation_flow(pool, false).await
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_https_invitation_flow(pool: PgPool) -> Result<()> {
        https_invitation_flow(pool, true).await
    }

    #[allow(deprecated)]
    async fn https_invitation_flow(pool: PgPool, wt: bool) -> Result<()> {
        use axum::{
            body::Bytes,
            http::{Request, StatusCode},
            serve::ListenerExt,
        };
        use http_body_util::{BodyExt, Full};
        let (mut chat, ordinary, channel) = history_fixture(pool.clone()).await;
        let commit_gate = Arc::new(tokio::sync::Semaphore::new(100));
        chat.requests.after_commit = Some(commit_gate.clone());
        let (scope,owner):(Uuid,Uuid)=sqlx::query_as("SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1").bind(channel).fetch_one(&pool).await?;
        activate_fixture_owner(&pool, scope, owner).await;
        let applicant = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Applicant','Applicant','applicant')").bind(applicant).execute(&pool).await?;
        let owner_secret = crate::auth::new_token();
        let applicant_secret = crate::auth::new_token();
        for (account, secret) in [(owner, &owner_secret), (applicant, &applicant_secret)] {
            sqlx::query("INSERT INTO sessions(id,account_id,token_hash,device_label,expires_at) VALUES($1,$2,$3,'test',now()+interval '1 day')").bind(Uuid::now_v7()).bind(account).bind(crate::auth::token_hash(secret)).execute(&pool).await?;
        }
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
        let store = Arc::new(crate::cert_store::CertStore::new(None));
        store.load_pem(
            cert.cert.pem().as_bytes(),
            cert.signing_key.serialize_pem().as_bytes(),
        )?;
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = tcp.local_addr()?;
        let listener = crate::listener::TlsListener::new(tcp, store)?;
        let app = crate::auth_http::router(
            chat.auth.clone(),
            false,
            chat.clone(),
            chat.direct_lookup.clone(),
        );
        let server = tokio::spawn(async move {
            axum::serve(
                listener.tap_io(|_| {}),
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone())?;
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(
                "localhost".try_into()?,
                tokio::net::TcpStream::connect(addr).await?,
            )
            .await?;
        let (mut http, connection) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls)).await?;
        let connection = tokio::spawn(connection);
        let request = |path: &str, secret: &str, body: Value| {
            let mut builder = Request::builder()
                .method("POST")
                .uri(path)
                .header("host", "localhost")
                .header("x-squelch-client", "native");
            if !secret.is_empty() {
                builder = builder.header("authorization", format!("Bearer {secret}"));
            }
            builder
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(body.to_string())))
                .unwrap()
        };
        let mod_account = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Mod')")
            .bind(mod_account)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(mod_account)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind='mod'").bind(scope).bind(mod_account).execute(&pool).await?;
        let (_, ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut reviewer = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        reviewer.finish_snapshot().await;
        let (_, ticket) = wt_ticket(&chat, mod_account, 3600).await;
        let mut moderator = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        moderator.finish_snapshot().await;
        let (_, ticket) = wt_ticket(&chat, ordinary, 3600).await;
        let mut user = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        user.finish_snapshot().await;
        let (_, ticket) = wt_ticket(&chat, applicant, 3600).await;
        let mut candidate = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        candidate.finish_snapshot().await;
        let outsider = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Outsider','Outsider','outsider')").bind(outsider).execute(&pool).await?;
        let outsider_secret = crate::auth::new_token();
        sqlx::query("INSERT INTO sessions(id,account_id,token_hash,device_label,expires_at) VALUES($1,$2,$3,'test',now()+interval '1 day')").bind(Uuid::now_v7()).bind(outsider).bind(crate::auth::token_hash(&outsider_secret)).execute(&pool).await?;
        let (_, ticket) = wt_ticket(&chat, outsider, 3600).await;
        let mut unrelated = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        unrelated.finish_snapshot().await;
        let mut events = chat.events.subscribe();
        let path = format!("/api/v1/communities/{scope}/invites");
        for approve in [false, true] {
            let response = http
                .send_request(request(
                    &path,
                    &owner_secret,
                    json!({"kind":"direct","username":"Applicant"}),
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::CREATED);
            let invite: Value =
                serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
            // A direct invite must carry a positive expiry; no-expiry is link-only.
            let response = http
                .send_request(request(
                    &path,
                    &owner_secret,
                    json!({"kind":"direct","username":"Applicant","expires_in":0}),
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let response = http
                .send_request(request(
                    &format!(
                        "/api/v1/invites/incoming/{}/accept",
                        invite["id"].as_str().unwrap()
                    ),
                    &applicant_secret,
                    Value::Null,
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            let status: Value =
                serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
            assert_eq!(status["status"], "pending");
            let event = reviewer.next().await;
            assert_eq!(event["kind"], "join_request_upserted");
            assert_eq!(event["data"]["status"], "pending");
            assert_eq!(candidate.next().await, event);
            assert_eq!(moderator.next().await, event);
            let history = || json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":10});
            assert_eq!(
                mutation_reply(&mut candidate, history()).await["code"],
                "forbidden"
            );
            let response = http
                .send_request(request(
                    &format!(
                        "/api/v1/communities/{scope}/join-requests/{}/{}",
                        event["data"]["id"].as_str().unwrap(),
                        if approve { "approve" } else { "reject" }
                    ),
                    &owner_secret,
                    Value::Null,
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            response.into_body().collect().await?;
            if !approve {
                let pending_event = events.recv().await?;
                assert_eq!(pending_event.message["data"]["status"], "pending");
                let mut delayed = events.recv().await?;
                assert_eq!(delayed.message["data"]["status"], "rejected");
                let event = reviewer.next().await;
                assert_eq!(event["data"]["status"], "rejected");
                assert_eq!(candidate.next().await, event);
                assert_eq!(moderator.next().await, event);
                assert_eq!(
                    mutation_reply(&mut candidate, history()).await["code"],
                    "forbidden"
                );
                // A later allowed event establishes that the unrelated member
                // saw neither private request event on its control writer.
                assert_eq!(mutation_reply(&mut reviewer,json!({"type":"send_message","request_id":Uuid::now_v7(),"conversation_id":channel,"body":"visible"})).await["type"],"ack");
                assert_eq!(user.next().await["kind"], "message_created");
                assert_eq!(reviewer.next().await["kind"], "read_state_upserted");
                assert_eq!(reviewer.next().await["kind"], "message_created");
                assert_eq!(moderator.next().await["kind"], "message_created");
                // The outsider's own later event fences both earlier private
                // events on the same control writer.
                let response = http
                    .send_request(request(
                        &path,
                        &owner_secret,
                        json!({"kind":"direct","username":"Outsider"}),
                    ))
                    .await?;
                assert_eq!(response.status(), StatusCode::CREATED);
                let invite: Value =
                    serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
                let response = http
                    .send_request(request(
                        &format!(
                            "/api/v1/invites/incoming/{}/accept",
                            invite["id"].as_str().unwrap()
                        ),
                        &outsider_secret,
                        Value::Null,
                    ))
                    .await?;
                assert_eq!(response.status(), StatusCode::OK);
                response.into_body().collect().await?;
                let event = unrelated.next().await;
                assert_eq!(event["kind"], "join_request_upserted");
                assert_eq!(event["data"]["account_id"], json!(outsider));
                assert_eq!(reviewer.next().await, event);
                assert_eq!(moderator.next().await, event);
                drop(candidate);
                let (_, ticket) = wt_ticket(&chat, applicant, 3600).await;
                candidate = Slice2Client::connect(chat.clone(), &ticket, wt).await;
                let mut rejected = false;
                loop {
                    let frame = candidate.next().await;
                    if frame["type"] == "snapshot_end" {
                        break;
                    }
                    if let Some(rows) = frame["join_requests"].as_array() {
                        rejected |= rows.iter().any(|row| row["status"] == "rejected");
                    }
                    assert!(frame["communities"].as_array().is_none_or(Vec::is_empty));
                }
                assert!(rejected);
                // Simulate delayed publication of the actual committed event
                // to the reconnecting applicant. Its snapshot already saw it.
                delayed.audience = vec![applicant];
                chat.events.send(delayed)?;
            } else {
                for client in [&mut candidate, &mut reviewer, &mut user, &mut moderator] {
                    let mut saw_member = false;
                    loop {
                        let frame = client.next().await;
                        if let Some(rows) = frame["memberships"].as_array() {
                            saw_member |=
                                rows.iter().any(|row| row["account_id"] == json!(applicant));
                        }
                        if frame["type"] == "snapshot_end" {
                            break;
                        }
                    }
                    assert!(saw_member);
                }
                assert_eq!(
                    mutation_reply(&mut candidate, history()).await["type"],
                    "history_page"
                );
            }
        }
        assert_eq!(mutation_reply(&mut reviewer,json!({"type":"update_community","request_id":Uuid::now_v7(),"community_id":scope,"settings":{"approval_required":false}})).await["type"],"community_updated");
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM join_requests WHERE account_id=$1 AND status='pending'"
            )
            .bind(outsider)
            .fetch_one(&pool)
            .await?,
            1
        );
        // An immediate registration must have access on its very first
        // connection, and existing peers must see the new roster.
        let response = http
            .send_request(request(
                &path,
                &owner_secret,
                json!({"kind":"link","max_uses":1}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let invite: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let token = invite["share_url"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        let response=http.send_request(request("/api/v1/auth/register","",json!({"username":"Newcomer","password":"a test password","device_label":"test","invite_token":token}))).await?;
        // Registration uses the native client marker without a credential.
        assert_eq!(response.status(), StatusCode::OK);
        let registration: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let secret = registration["token"].as_str().unwrap();
        let response = http
            .send_request(request("/api/v1/auth/connect-ticket", secret, Value::Null))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let ticket: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let mut newcomer =
            Slice2Client::connect(chat.clone(), ticket["ticket"].as_str().unwrap(), wt).await;
        let new_account: Uuid =
            sqlx::query_scalar("SELECT id FROM accounts WHERE username_lower='newcomer'")
                .fetch_one(&pool)
                .await?;
        for client in [
            &mut newcomer,
            &mut reviewer,
            &mut user,
            &mut candidate,
            &mut moderator,
        ] {
            let mut saw_member = false;
            loop {
                let frame = client.next().await;
                if let Some(rows) = frame["memberships"].as_array() {
                    saw_member |= rows
                        .iter()
                        .any(|row| row["account_id"] == json!(new_account));
                }
                if frame["type"] == "snapshot_end" {
                    break;
                }
            }
            assert!(saw_member);
        }
        let existing = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Existing','Existing','existing')").bind(existing).execute(&pool).await?;
        let secret = crate::auth::new_token();
        sqlx::query("INSERT INTO sessions(id,account_id,token_hash,device_label,expires_at) VALUES($1,$2,$3,'test',now()+interval '1 day')").bind(Uuid::now_v7()).bind(existing).bind(crate::auth::token_hash(&secret)).execute(&pool).await?;
        let (_, ticket) = wt_ticket(&chat, existing, 3600).await;
        let mut existing_client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        existing_client.finish_snapshot().await;
        let response = http
            .send_request(request(
                &path,
                &owner_secret,
                json!({"kind":"direct","username":"Existing"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let invite: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let response = http
            .send_request(request(
                &format!(
                    "/api/v1/invites/incoming/{}/accept",
                    invite["id"].as_str().unwrap()
                ),
                &secret,
                Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let status: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(status["status"], "member");
        for client in [
            &mut existing_client,
            &mut newcomer,
            &mut reviewer,
            &mut user,
            &mut candidate,
            &mut moderator,
        ] {
            let mut saw_member = false;
            loop {
                let frame = client.next().await;
                if let Some(rows) = frame["memberships"].as_array() {
                    saw_member |= rows.iter().any(|row| row["account_id"] == json!(existing));
                }
                if frame["type"] == "snapshot_end" {
                    break;
                }
            }
            assert!(saw_member);
        }
        assert_eq!(mutation_reply(&mut existing_client,json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":10})).await["type"],"history_page");
        // Close the actual HTTPS connection while the detached worker
        // holds the commit barrier. Its peers must still get the new snapshot.
        let disconnected = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Disconnected','Disconnected','disconnected')").bind(disconnected).execute(&pool).await?;
        let secret = crate::auth::new_token();
        sqlx::query("INSERT INTO sessions(id,account_id,token_hash,device_label,expires_at) VALUES($1,$2,$3,'test',now()+interval '1 day')").bind(Uuid::now_v7()).bind(disconnected).bind(crate::auth::token_hash(&secret)).execute(&pool).await?;
        let response = http
            .send_request(request(
                &path,
                &owner_secret,
                json!({"kind":"direct","username":"Disconnected"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let invite: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let id: Uuid = serde_json::from_value(invite["id"].clone())?;
        commit_gate
            .try_acquire_many(commit_gate.available_permits() as u32)?
            .forget();
        let accept = request(
            &format!("/api/v1/invites/incoming/{id}/accept"),
            &secret,
            Value::Null,
        );
        let caller = tokio::spawn(async move { http.send_request(accept).await });
        timeout(Duration::from_secs(5), async {
            loop {
                let uses: i32 =
                    sqlx::query_scalar("SELECT uses_count FROM invitations WHERE id=$1")
                        .bind(id)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                if uses == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(!caller.is_finished());
        connection.abort();
        let _ = connection.await;
        caller.abort();
        assert!(matches!(caller.await, Err(_) | Ok(Err(_))));
        commit_gate.add_permits(1);
        let mut saw_member = false;
        loop {
            let frame = reviewer.next().await;
            if let Some(rows) = frame["memberships"].as_array() {
                saw_member |= rows
                    .iter()
                    .any(|row| row["account_id"] == json!(disconnected));
            }
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
        assert!(saw_member);
        server.abort();
        Ok(())
    }

    async fn member_mutations(pool: PgPool, wt: bool) {
        let (chat, member, channel) = history_fixture(pool).await;
        let (scope, owner): (Uuid, Uuid) = sqlx::query_as(
            "SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1")
            .bind(channel).fetch_one(&chat.pool).await.unwrap();
        activate_fixture_owner(&chat.pool, scope, owner).await;
        sqlx::query("UPDATE accounts SET is_instance_owner=true WHERE id=$1")
            .bind(owner)
            .execute(&chat.pool)
            .await
            .unwrap();
        let third = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Third')")
            .bind(third)
            .execute(&chat.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(scope)
            .bind(third)
            .execute(&chat.pool)
            .await
            .unwrap();
        let (_, ticket) = wt_ticket(&chat, owner, 3600).await;
        let (_, member_ticket) = wt_ticket(&chat, member, 3600).await;
        let mut a = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        let mut b = Slice2Client::connect(chat.clone(), &member_ticket, wt).await;
        a.finish_snapshot().await;
        b.finish_snapshot().await;
        let update_id = Uuid::now_v7();
        let update = json!({"type":"update_community","request_id":update_id,"community_id":scope,"settings":{"approval_required":false}});
        let response = mutation_reply(&mut a, update.clone()).await;
        assert_eq!(response["type"], "community_updated");
        assert_eq!(
            response["community"]["settings"]["approval_required"],
            false
        );
        assert_eq!(mutation_reply(&mut a, update).await, response);
        let unchanged = mutation_reply(
            &mut a,
            json!({"type":"update_community","request_id":Uuid::now_v7(),"community_id":scope}),
        )
        .await;
        assert_eq!(unchanged["community"], response["community"]);
        let update_denied = json!({"type":"update_community","request_id":Uuid::now_v7(),"community_id":scope,"name":"Denied"});
        assert_eq!(
            mutation_reply(&mut b, update_denied).await["code"],
            "forbidden"
        );
        let roles: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind IN ('mod','user') ORDER BY id")
            .bind(scope).fetch_all(&chat.pool).await.unwrap();
        let owner_role: Uuid = sqlx::query_scalar(
            "SELECT id FROM roles WHERE community_id=$1 AND system_kind='owner'",
        )
        .bind(scope)
        .fetch_one(&chat.pool)
        .await
        .unwrap();
        for (role_ids, expected) in [
            (vec![], "forbidden"),
            (vec![roles[0], roles[0]], "bad_request"),
            (vec![owner_role, roles[0], roles[1]], "forbidden"),
            (vec![Uuid::now_v7(), roles[0], roles[1]], "forbidden"),
        ] {
            assert_eq!(mutation_reply(&mut a, json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":member,"role_ids":role_ids})).await["code"],expected);
        }
        for (mut request, expected) in [
            (
                json!({"type":"leave_community","community_id":scope}),
                "forbidden",
            ),
            (
                json!({"type":"remove_member","community_id":scope,"account_id":owner}),
                "forbidden",
            ),
            (
                json!({"type":"transfer_ownership","community_id":scope,"target_account_id":owner}),
                "forbidden",
            ),
            (
                json!({"type":"transfer_ownership","community_id":scope,"target_account_id":Uuid::now_v7()}),
                "forbidden",
            ),
            (
                json!({"type":"update_community","community_id":scope,"name":""}),
                "bad_request",
            ),
        ] {
            request["request_id"] = json!(Uuid::now_v7());
            assert_eq!(mutation_reply(&mut a, request).await["code"], expected);
        }
        let foreign_scope = Uuid::now_v7();
        store::fixture_community(&chat.pool, foreign_scope, "foreign")
            .await
            .unwrap();
        let foreign_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(foreign_scope)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        let custom_role = Uuid::now_v7();
        let tombstone_role = Uuid::now_v7();
        sqlx::query("INSERT INTO roles(id,community_id,name,permissions) VALUES($1,$2,'Invalid custom role',1)").bind(custom_role).bind(scope).execute(&chat.pool).await.unwrap();
        sqlx::query("INSERT INTO roles(id,community_id,system_kind,name,permissions,deleted_at) VALUES($1,$2,'mod','Old Mod',508,now())").bind(tombstone_role).bind(scope).execute(&chat.pool).await.unwrap();
        for invalid_role in [foreign_role, custom_role, tombstone_role] {
            assert_eq!(mutation_reply(&mut a,json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":member,"role_ids":[roles[0],roles[1],invalid_role]})).await["code"],"forbidden");
        }
        assert_eq!(mutation_reply(&mut a,json!({"type":"update_community","request_id":Uuid::now_v7(),"community_id":foreign_scope,"name":"Denied"})).await["code"],"forbidden");
        assert_eq!(mutation_reply(&mut b,json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":third,"role_ids":roles})).await["code"],"forbidden");
        let role_id = Uuid::now_v7();
        let set = json!({"type":"set_member_roles","request_id":role_id,"community_id":scope,"account_id":member,"role_ids":roles});
        let result = mutation_reply(&mut a, set.clone()).await;
        assert_eq!(result["type"], "member_roles_updated");
        assert_eq!(result["membership"]["role_ids"], json!(roles));
        assert_eq!(mutation_reply(&mut a, set).await, result);
        let reversed = roles.iter().rev().copied().collect::<Vec<_>>();
        assert_eq!(mutation_reply(&mut a,json!({"type":"set_member_roles","request_id":role_id,"community_id":scope,"account_id":member,"role_ids":reversed})).await["code"],"idempotency_conflict");
        let unchanged = mutation_reply(&mut a, json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":member,"role_ids":roles})).await;
        assert_eq!(
            unchanged["membership"]["version"],
            result["membership"]["version"]
        );
        b.finish_snapshot().await;
        let (_, extra_ticket) = wt_ticket(&chat, member, 3600).await;
        let mut extra = Slice2Client::connect(chat.clone(), &extra_ticket, wt).await;
        extra.finish_snapshot().await;
        for (request, expected) in [
            (
                json!({"type":"remove_member","community_id":scope,"account_id":member}),
                "forbidden",
            ),
            (
                json!({"type":"remove_member","community_id":scope,"account_id":owner}),
                "forbidden",
            ),
            (
                json!({"type":"set_member_roles","community_id":scope,"account_id":third,"role_ids":roles}),
                "forbidden",
            ),
            (
                json!({"type":"update_community","community_id":scope,"name":"Denied"}),
                "forbidden",
            ),
        ] {
            let mut request = request;
            request["request_id"] = json!(Uuid::now_v7());
            assert_eq!(mutation_reply(&mut b, request).await["code"], expected);
        }
        let remove = json!({"type":"remove_member","request_id":Uuid::now_v7(),"community_id":scope,"account_id":third});
        assert_eq!(
            mutation_reply(&mut b, remove).await["type"],
            "member_removed"
        );
        a.finish_snapshot().await;
        b.finish_snapshot().await;
        extra.finish_snapshot().await;
        let third_tombstoned: bool = sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM community_members WHERE community_id=$1 AND account_id=$2")
            .bind(scope).bind(third).fetch_one(&chat.pool).await.unwrap();
        assert!(third_tombstoned);
        let (_, third_ticket) = wt_ticket(&chat, third, 3600).await;
        let mut departed = Slice2Client::connect(chat.clone(), &third_ticket, wt).await;
        departed.finish_snapshot().await;
        for request in [
            json!({"type":"update_community","community_id":scope,"name":"Denied"}),
            json!({"type":"set_member_roles","community_id":scope,"account_id":member,"role_ids":roles}),
            json!({"type":"remove_member","community_id":scope,"account_id":member}),
            json!({"type":"leave_community","community_id":scope}),
            json!({"type":"transfer_ownership","community_id":scope,"target_account_id":member}),
        ] {
            let mut request = request;
            request["request_id"] = json!(Uuid::now_v7());
            assert_eq!(
                mutation_reply(&mut departed, request).await["code"],
                "forbidden"
            );
        }
        assert_eq!(mutation_reply(&mut a,json!({"type":"transfer_ownership","request_id":Uuid::now_v7(),"community_id":scope,"target_account_id":third})).await["code"],"forbidden");
        let before_transfer: i64 = sqlx::query_scalar("SELECT last_value FROM entity_version_seq")
            .fetch_one(&chat.pool)
            .await
            .unwrap();
        let mut mutation_events = chat.events.subscribe();
        let transfer = json!({"type":"transfer_ownership","request_id":Uuid::now_v7(),"community_id":scope,"target_account_id":member});
        assert_eq!(
            mutation_reply(&mut a, transfer).await["type"],
            "ownership_transferred"
        );
        let after_transfer: i64 = sqlx::query_scalar("SELECT last_value FROM entity_version_seq")
            .fetch_one(&chat.pool)
            .await
            .unwrap();
        assert_eq!(after_transfer, before_transfer + 3);
        let mut old_upsert = None;
        for _ in 0..3 {
            let event = mutation_events.recv().await.unwrap();
            if event.message["kind"] == "membership_upserted"
                && event.message["data"]["account_id"] == json!(owner)
            {
                old_upsert = Some(event);
            }
        }
        let old_upsert = old_upsert.unwrap();
        a.finish_snapshot().await;
        b.finish_snapshot().await;
        extra.finish_snapshot().await;
        let old_operator: bool =
            sqlx::query_scalar("SELECT is_instance_owner FROM accounts WHERE id=$1")
                .bind(owner)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        let new_operator: bool =
            sqlx::query_scalar("SELECT is_instance_owner FROM accounts WHERE id=$1")
                .bind(member)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        assert!(old_operator && !new_operator);
        let owner_assignments: Vec<Uuid> = sqlx::query_scalar(
            "SELECT account_id FROM member_roles WHERE community_id=$1 AND role_id=$2",
        )
        .bind(scope)
        .bind(owner_role)
        .fetch_all(&chat.pool)
        .await
        .unwrap();
        assert_eq!(owner_assignments, vec![member]);
        let prior_roles:Vec<Uuid>=sqlx::query_scalar("SELECT role_id FROM member_roles WHERE community_id=$1 AND account_id=$2 ORDER BY role_id")
            .bind(scope).bind(owner).fetch_all(&chat.pool).await.unwrap();
        assert_eq!(prior_roles, roles);

        let actual: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(scope)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        assert_eq!(actual, member);
        assert_eq!(mutation_reply(&mut a,json!({"type":"update_community","request_id":Uuid::now_v7(),"community_id":scope,"name":"Denied despite operator flag"})).await["code"],"forbidden");
        let send_id = Uuid::now_v7();
        let send = json!({"type":"send_message","request_id":send_id,"conversation_id":channel,"body":"retained"});
        assert_eq!(mutation_reply(&mut a, send).await["type"], "ack");
        let mut removal_events = chat.events.subscribe();
        let leave_id = Uuid::now_v7();
        let leave = json!({"type":"leave_community","request_id":leave_id,"community_id":scope});
        assert_eq!(
            mutation_reply(&mut a, leave.clone()).await,
            json!({"type":"community_left","request_id":leave_id,"community_id":scope})
        );
        let tombstone = removal_events.recv().await.unwrap();
        assert_eq!(tombstone.message["kind"], "membership_removed");
        assert_eq!(tombstone.message["data"], json!({}));
        // The extra live connection's fresh snapshot already represents
        // the removal. Re-deliver both events later and fence with a new
        // committed settings update on the same bus.
        loop {
            let frame = extra.next().await;
            for list in ["users", "memberships"] {
                if let Some(rows) = frame[list].as_array() {
                    assert!(rows.iter().all(|row| row["account_id"] != json!(owner)));
                }
            }
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
        chat.events.send(old_upsert).unwrap();
        chat.events.send(tombstone).unwrap();
        assert_eq!(mutation_reply(&mut b,json!({"type":"update_community","request_id":Uuid::now_v7(),"community_id":scope,"name":"Fence"})).await["type"],"community_updated");
        let fence = extra.next().await;
        assert_eq!(fence["kind"], "community_upserted");
        assert_eq!(fence["data"]["name"], "Fence");
        assert_eq!(mutation_reply(&mut a, leave).await["code"], "forbidden");
        let status = mutation_reply(&mut a, json!({"type":"request_status","request_id":Uuid::now_v7(),"request_ids":[update_id,role_id,send_id,leave_id]})).await;
        for result in status["results"].as_array().unwrap() {
            assert_eq!(result["status"], "forbidden");
            assert!(result.get("response").is_none());
        }
        let persisted: i64 =
            sqlx::query_scalar("SELECT count(*) FROM messages WHERE account_id=$1")
                .bind(owner)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        assert_eq!(persisted, 1);
        let remaining_assignments: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM member_roles WHERE community_id=$1 AND account_id=ANY($2)",
        )
        .bind(scope)
        .bind(vec![owner, third])
        .fetch_one(&chat.pool)
        .await
        .unwrap();
        assert_eq!(remaining_assignments, 0);
        let accounts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM accounts WHERE id=ANY($1) AND deleted_at IS NULL",
        )
        .bind(vec![owner, member, third])
        .fetch_one(&chat.pool)
        .await
        .unwrap();
        assert_eq!(accounts, 3);
        let state = chat.access.get_or_create(member);
        assert!(!state.read().await.unwrap().peers.contains(&owner));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_community_replay_staged_before_removal(pool: PgPool) {
        community_replay_staged_before_removal(pool, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_community_replay_staged_before_removal(pool: PgPool) {
        community_replay_staged_before_removal(pool, true).await;
    }

    async fn community_replay_staged_before_removal(pool: PgPool, wt: bool) {
        let (mut chat, member, channel) = history_fixture(pool).await;
        let (scope, owner): (Uuid, Uuid) = sqlx::query_as(
            "SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1")
            .bind(channel).fetch_one(&chat.pool).await.unwrap();
        activate_fixture_owner(&chat.pool, scope, owner).await;
        let (mod_role, user_role): (Uuid,Uuid) = sqlx::query_as(
            "SELECT m.id,u.id FROM roles m JOIN roles u ON m.community_id=u.community_id WHERE m.community_id=$1 AND m.system_kind='mod' AND u.system_kind='user'")
            .bind(scope).fetch_one(&chat.pool).await.unwrap();
        sqlx::query("UPDATE conversations SET access_mode='scoped' WHERE id=$1")
            .bind(channel)
            .execute(&chat.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) VALUES($1,$2,$3,'channel',$4,$5)")
            .bind(Uuid::now_v7()).bind(scope).bind(mod_role).bind(channel)
            .bind(crate::rbac::VIEW_CHANNEL | crate::rbac::SEND_MESSAGES).execute(&chat.pool).await.unwrap();
        let (_, ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut original_owner = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        original_owner.finish_snapshot().await;
        let update_id = Uuid::now_v7();
        let update = json!({"type":"update_community","request_id":update_id,"community_id":scope,"name":"Private community name"});
        assert_eq!(
            mutation_reply(&mut original_owner, update.clone()).await["type"],
            "community_updated"
        );
        let send_id = Uuid::now_v7();
        assert_eq!(mutation_reply(&mut original_owner,json!({"type":"send_message","request_id":send_id,"conversation_id":channel,"body":"private"})).await["type"],"ack");
        assert_eq!(mutation_reply(&mut original_owner,json!({"type":"transfer_ownership","request_id":Uuid::now_v7(),"community_id":scope,"target_account_id":member})).await["type"],"ownership_transferred");
        drop(original_owner);
        let (_, new_ticket) = wt_ticket(&chat, member, 3600).await;
        let mut new_owner = Slice2Client::connect(chat.clone(), &new_ticket, wt).await;
        new_owner.finish_snapshot().await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let (stages, mut observed) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages);
        chat.response_gate = Some(gate.clone());
        let (_, replay_ticket) = wt_ticket(&chat, owner, 3600).await;
        let (_, status_ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut replay = Slice2Client::connect(chat.clone(), &replay_ticket, wt).await;
        let mut status = Slice2Client::connect(chat.clone(), &status_ticket, wt).await;
        replay.finish_snapshot().await;
        status.finish_snapshot().await;
        // Stage a mixed status response while both targets are visible.
        // Demotion revokes scoped-channel access but retains community
        // membership, so each nested response must be checked independently.
        let mixed_id = Uuid::now_v7();
        let mut mixed_stream = status.request(json!({"type":"request_status","request_id":mixed_id,"request_ids":[update_id,send_id]})).await;
        wait_stage(&mut observed, "response_ready").await;
        assert_eq!(mutation_reply(&mut new_owner,json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":scope,"account_id":owner,"role_ids":[user_role]})).await["type"],"member_roles_updated");
        gate.add_permits(1);
        let mixed = match &mut mixed_stream {
            Some(stream) => wt_response(stream).await,
            None => loop {
                let frame = status.next().await;
                if frame["request_id"] == json!(mixed_id) {
                    break frame;
                }
            },
        };
        assert_eq!(mixed["results"][0]["status"], "completed");
        assert_eq!(mixed["results"][0]["response"]["type"], "community_updated");
        assert_eq!(mixed["results"][1]["status"], "forbidden");
        assert!(mixed["results"][1].get("response").is_none());
        status.finish_snapshot().await;
        replay.finish_snapshot().await;
        let mut replay_stream = replay.request(update).await;
        wait_stage(&mut observed, "response_ready").await;
        let status_id = Uuid::now_v7();
        let mut status_stream = status.request(json!({"type":"request_status","request_id":status_id,"request_ids":[update_id,send_id]})).await;
        wait_stage(&mut observed, "response_ready").await;
        assert_eq!(mutation_reply(&mut new_owner,json!({"type":"remove_member","request_id":Uuid::now_v7(),"community_id":scope,"account_id":owner})).await["type"],"member_removed");
        gate.add_permits(2);
        let reply = match &mut replay_stream {
            Some(stream) => wt_response(stream).await,
            None => loop {
                let frame = replay.next().await;
                if frame["request_id"] == json!(update_id) {
                    break frame;
                }
            },
        };
        assert_eq!(reply["code"], "forbidden");
        assert!(!reply.to_string().contains("Private community name"));
        let reply = match &mut status_stream {
            Some(stream) => wt_response(stream).await,
            None => loop {
                let frame = status.next().await;
                if frame["request_id"] == json!(status_id) {
                    break frame;
                }
            },
        };
        for result in reply["results"].as_array().unwrap() {
            assert_eq!(result["status"], "forbidden");
            assert!(result.get("response").is_none());
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn community_mutations_use_account_rate_bucket(pool: PgPool) {
        let (chat, member, channel) = history_fixture(pool).await;
        let scope: Uuid = sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
            .bind(channel)
            .fetch_one(&chat.pool)
            .await
            .unwrap();
        let (_, ticket) = wt_ticket(&chat, member, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, false).await;
        client.finish_snapshot().await;
        for _ in 0..30 {
            assert!(chat.backpressure.lock().unwrap().allow(member));
        }
        let reply = mutation_reply(
            &mut client,
            json!({"type":"leave_community","request_id":Uuid::now_v7(),"community_id":scope}),
        )
        .await;
        assert_eq!(reply["code"], "rate_limited");
        assert!(reply["retryable"].as_bool().unwrap());
        assert!(reply["retry_after_ms"].as_u64().unwrap() > 0);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_disconnect_during_membership_commit(pool: PgPool) {
        disconnect_during_membership_commit(pool, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_disconnect_during_membership_commit(pool: PgPool) {
        disconnect_during_membership_commit(pool, true).await;
    }

    async fn disconnect_during_membership_commit(pool: PgPool, wt: bool) {
        let (chat, member, channel) = history_fixture(pool).await;
        let (scope,owner):(Uuid,Uuid)=sqlx::query_as("SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1")
            .bind(channel).fetch_one(&chat.pool).await.unwrap();
        activate_fixture_owner(&chat.pool, scope, owner).await;
        let (_, ticket) = wt_ticket(&chat, member, 3600).await;
        let (_, observer_ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        let mut observer = Slice2Client::connect(chat.clone(), &observer_ticket, wt).await;
        client.finish_snapshot().await;
        observer.finish_snapshot().await;
        // Each SQLx test database owns its trigger. Use distinct advisory
        // keys for the two concurrently running transport cases.
        let lock = if wt { 8675903_i64 } else { 8675904_i64 };
        let trigger_sql = if wt {
            "CREATE FUNCTION delay_membership_leave() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(8675903); RETURN NEW; END $$"
        } else {
            "CREATE FUNCTION delay_membership_leave() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(8675904); RETURN NEW; END $$"
        };
        sqlx::query(trigger_sql).execute(&chat.pool).await.unwrap();
        sqlx::query("CREATE CONSTRAINT TRIGGER delay_membership_leave AFTER UPDATE ON community_members DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION delay_membership_leave()").execute(&chat.pool).await.unwrap();
        let mut blocker = chat.pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(lock)
            .execute(&mut *blocker)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let reply = client
            .request(json!({"type":"leave_community","request_id":id,"community_id":scope}))
            .await;
        timeout(Duration::from_secs(5),async {
            loop {
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks l JOIN pg_stat_activity a USING(pid) WHERE a.datname=current_database() AND l.locktype='advisory' AND NOT l.granted)").fetch_one(&chat.pool).await.unwrap();
                if waiting {break}
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        drop(reply);
        drop(client);
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(lock)
            .execute(&mut *blocker)
            .await
            .unwrap();
        drop(blocker);
        loop {
            let frame = observer.next().await;
            for list in ["users", "memberships"] {
                if let Some(rows) = frame[list].as_array() {
                    assert!(rows.iter().all(|row| row["account_id"] != json!(member)));
                }
            }
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
        let committed: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM request_dedup WHERE request_id=$1)")
                .bind(id)
                .fetch_one(&chat.pool)
                .await
                .unwrap();
        assert!(committed);
        let active:bool=sqlx::query_scalar("SELECT deleted_at IS NULL FROM community_members WHERE community_id=$1 AND account_id=$2").bind(scope).bind(member).fetch_one(&chat.pool).await.unwrap();
        assert!(!active);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_snapshot_send_history_and_revocation(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool.clone()).await;
        let listener = chat.revocation.start_listener_for_test().await;
        let (session_id, ticket) = wt_ticket(&chat, account, 3600).await;
        let (session, _send, mut control, task) =
            wt_connect(chat.clone(), &ticket, 512 * 1024).await;
        let send_id = Uuid::now_v7();
        let mut ack = wt_request(&session, json!({"type":"send_message","request_id":send_id,"conversation_id":channel,"body":"hello"})).await;
        assert_eq!(
            wt_response(&mut ack).await["request_id"],
            send_id.to_string()
        );
        assert_eq!(ack.read(&mut [0; 1]).await.unwrap(), None);
        assert_eq!(wt_response(&mut control).await["type"], "event");
        let history_id = Uuid::now_v7();
        let ping_id = Uuid::now_v7();
        let (mut history, mut ping) = tokio::join!(
            wt_request(
                &session,
                json!({"type":"history","request_id":history_id,"conversation_id":channel,"limit":10})
            ),
            wt_request(&session, json!({"type":"ping","request_id":ping_id})),
        );
        let (history, ping) = tokio::join!(wt_response(&mut history), wt_response(&mut ping));
        assert_eq!(history["request_id"], history_id.to_string());
        assert_eq!(history["messages"][0]["body"], "hello");
        assert_eq!(ping, json!({"type":"pong","request_id":ping_id}));
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .unwrap();
        crate::auth::notify_session_revoked(&mut tx, account)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let reason = timeout(Duration::from_secs(2), session.closed())
            .await
            .unwrap();
        assert!(
            matches!(reason, web_transport_quinn::SessionError::WebTransportError(web_transport_quinn::WebTransportError::Closed(_, ref reason)) if reason == "session_revoked")
        );
        assert_eq!(chat.revocation.live_count(session_id), 0);
        listener.abort();
        task.abort();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_request_boundaries_and_post_hello_control(pool: PgPool) {
        let (chat, account, _) = history_fixture(pool).await;
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let (session, mut control_send, mut control, task) =
            wt_connect(chat, &ticket, 512 * 1024).await;
        let id = Uuid::now_v7();
        let ping = serde_json::to_vec(&json!({"type":"ping","request_id":id})).unwrap();
        for size in [
            v2::MAX_FRAME_BYTES,
            v2::MAX_FRAME_BYTES + 1,
            2 * v2::MAX_FRAME_BYTES,
        ] {
            let (mut send, mut recv) = session.open_bi().await.unwrap();
            let mut bytes = ping.clone();
            bytes.resize(size, b' ');
            crate::transport::wt::write_frame(&mut send, &bytes)
                .await
                .unwrap();
            send.finish().unwrap();
            let response = wt_response(&mut recv).await;
            assert_eq!(response["request_id"], id.to_string());
            if size == v2::MAX_FRAME_BYTES {
                assert_eq!(response["type"], "pong");
            } else {
                assert_eq!(response["code"], "message_too_large");
            }
            assert!(recv.read(&mut [0; 1]).await.unwrap().is_none());
        }
        crate::transport::wt::write_frame(&mut control_send, &ping)
            .await
            .unwrap();
        assert_eq!(wt_response(&mut control).await["code"], "bad_request");
        timeout(Duration::from_secs(2), session.closed())
            .await
            .unwrap();
        task.abort();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_absolute_expiry(pool: PgPool) {
        let (chat, account, _) = history_fixture(pool).await;
        let started = Instant::now();
        let (_, ticket) = wt_ticket(&chat, account, 3).await;
        let (session, _send, mut control, task) = wt_connect(chat, &ticket, 512 * 1024).await;
        assert_eq!(wt_response(&mut control).await["code"], "session_expired");
        timeout_at(started + Duration::from_secs(5), session.closed())
            .await
            .unwrap();
        task.abort();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_missed_notify_sweep(pool: PgPool) {
        let (chat, account, _) = history_fixture(pool.clone()).await;
        chat.revocation.start();
        let (id, ticket) = wt_ticket(&chat, account, 3600).await;
        let (session, _send, _control, task) = wt_connect(chat, &ticket, 512 * 1024).await;
        sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        // No NOTIFY is sent by the direct SQL update. The initial sweep may
        // race with it, so the close reason and sweep deadline are authoritative.
        let reason = timeout(Duration::from_secs(31), session.closed())
            .await
            .unwrap();
        assert!(
            matches!(reason, web_transport_quinn::SessionError::WebTransportError(web_transport_quinn::WebTransportError::Closed(_, ref reason)) if reason == "session_revoked")
        );
        task.abort();
    }

    async fn wt_stalled_writer(pool: PgPool, control_stall: bool) {
        let (mut chat, account, channel) = history_fixture(pool.clone()).await;
        let (stages_tx, mut stages) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages_tx);
        add_history(&chat, account, channel, vec!["x".repeat(4096); 10]).await;
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let (session, _send, mut control, task) = wt_connect(chat.clone(), &ticket, 1024).await;
        let mut stalled = if control_stall {
            let mut ack = wt_request(&session, json!({"type":"send_message","request_id":Uuid::now_v7(),"conversation_id":channel,"body":"x".repeat(4096)})).await;
            assert_eq!(wt_response(&mut ack).await["type"], "ack");
            None
        } else {
            Some(wt_request(&session, json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":100})).await)
        };
        wait_stage(
            &mut stages,
            if control_stall {
                "private_event_write"
            } else {
                "private_response_write"
            },
        )
        .await;
        // Allow the private write to reach the peer's deliberately small window.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let scope: Uuid =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id = $1")
                .bind(channel)
                .fetch_one(&pool)
                .await
                .unwrap();
        timeout(
            Duration::from_secs(4),
            chat.access
                .change_membership(&pool, scope, channel, vec![account], false),
        )
        .await
        .unwrap()
        .unwrap();
        let reason = timeout(Duration::from_secs(2), session.closed())
            .await
            .unwrap();
        assert!(
            matches!(reason, web_transport_quinn::SessionError::WebTransportError(web_transport_quinn::WebTransportError::Closed(_, ref reason)) if reason == "slow_consumer")
        );
        let recv = stalled.as_mut().unwrap_or(&mut control);
        let mut prefix = [0; 4];
        if recv.read_exact(&mut prefix).await.is_ok() {
            let mut payload = vec![0; u32::from_be_bytes(prefix) as usize];
            assert!(
                recv.read_exact(&mut payload).await.is_err(),
                "private frame completed after revocation"
            );
        }
        task.abort();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_stalled_control_writer(pool: PgPool) {
        wt_stalled_writer(pool, true).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_stalled_request_writer(pool: PgPool) {
        wt_stalled_writer(pool, false).await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_scoped_view_revocation_snapshot_and_events(pool: PgPool) -> Result<()> {
        scoped_view_revocation_snapshot_and_events(pool, false).await
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_scoped_view_revocation_snapshot_and_events(pool: PgPool) -> Result<()> {
        scoped_view_revocation_snapshot_and_events(pool, true).await
    }

    async fn scoped_view_revocation_snapshot_and_events(pool: PgPool, wt: bool) -> Result<()> {
        let (mut chat, account, channel) = history_fixture(pool.clone()).await;
        let community: Uuid =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
                .bind(channel)
                .fetch_one(&pool)
                .await?;
        let role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='mod'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
            .bind(community)
            .bind(account)
            .bind(role)
            .execute(&pool)
            .await?;
        let owner: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        activate_fixture_owner(&pool, community, owner).await;
        let (_, owner_ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut owner_client = Slice2Client::connect(chat.clone(), &owner_ticket, wt).await;
        owner_client.finish_snapshot().await;
        let user_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let grant = Uuid::now_v7();
        sqlx::query("UPDATE conversations SET access_mode='scoped' WHERE id=$1")
            .bind(channel)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) VALUES($1,$2,$3,'channel',$4,$5)").bind(grant).bind(community).bind(role).bind(channel).bind(crate::rbac::VIEW_CHANNEL | crate::rbac::SEND_MESSAGES).execute(&pool).await?;
        let (_, initial_ticket) = wt_ticket(&chat, account, 3600).await;
        let mut initial = Slice2Client::connect(chat.clone(), &initial_ticket, wt).await;
        initial.finish_snapshot().await;
        assert!(matches!(
            chat.requests
                .send_message(
                    account,
                    Uuid::now_v7(),
                    channel,
                    "visible scoped message".into()
                )
                .await?,
            request::RequestOutcome::Inserted { .. }
        ));
        assert_eq!(initial.next().await["kind"], "read_state_upserted");
        let event = initial.next().await;
        assert_eq!(event["kind"], "message_created");
        assert_eq!(event["data"]["body"], "visible scoped message");
        drop(initial);
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let snapshot_gate = Arc::new(tokio::sync::Semaphore::new(0));
        let chunk_gate = Arc::new(tokio::sync::Semaphore::new(0));
        let (stages, mut observed) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages);
        chat.snapshot_gate = Some(snapshot_gate.clone());
        chat.chunk_gate = Some(chunk_gate.clone());
        let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        wait_stage(&mut observed, "snapshot").await;
        let mut tx = access::scope_transaction(&pool, community).await?;
        let version: i64 = sqlx::query_scalar(
            "UPDATE conversations SET name='private metadata' WHERE id=$1 RETURNING version",
        )
        .bind(channel)
        .fetch_one(&mut *tx)
        .await?;
        let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        chat.events.send(snapshot::BusEvent{xid:xid.parse()?,audience:vec![account],routing:snapshot::Audience::Conversation { entity: channel, access: channel },message:json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":channel},"version":version,"data":{"id":channel,"community_id":community,"kind":"channel","name":"private metadata","version":version,"last_seq":0}})})?;
        wait_stage(&mut observed, "buffered").await;
        let request = Uuid::now_v7();
        assert!(matches!(
            chat.requests
                .send_message(account, request, channel, "private message".into())
                .await?,
            request::RequestOutcome::Inserted { .. }
        ));
        wait_stage(&mut observed, "buffered").await;
        snapshot_gate.add_permits(1);
        let begin = client.next().await;
        assert_eq!(begin["type"], "snapshot_begin");
        assert_eq!(client.next().await["type"], "snapshot_chunk");
        wait_stage(&mut observed, "second_chunk").await;
        let reply = mutation_reply(&mut owner_client, json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":community,"account_id":account,"role_ids":[user_role]})).await;
        assert_eq!(reply["type"], "member_roles_updated");
        chunk_gate.add_permits(1);
        let aborted = client.next().await;
        assert_eq!(aborted["type"], "snapshot_aborted");
        assert_eq!(aborted["snapshot_id"], begin["snapshot_id"]);
        wait_stage(&mut observed, "snapshot").await;
        snapshot_gate.add_permits(1);
        loop {
            let frame = client.next().await;
            assert!(frame.get("conversations").is_none());
            assert_ne!(frame["type"], "event");
            assert!(!frame.to_string().contains("private metadata"));
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
        // A subsequent authorized request fences the buffered events.
        let reply=client.request(json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":10})).await;
        let frame = if let Some(mut stream) = reply {
            wt_response(&mut stream).await
        } else {
            client.next().await
        };
        assert_eq!(frame["code"], "forbidden");
        assert!(!frame.to_string().contains("private message"));
        Ok(())
    }

    async fn join_fixture_event(
        chat: &Chat,
        id: Uuid,
        removed: bool,
    ) -> Result<snapshot::BusEvent> {
        let mut tx = chat.pool.begin().await?;
        let (community, applicant, version, created_at): (Uuid, Uuid, i64, String) = sqlx::query_as(r#"UPDATE join_requests SET deleted_at=CASE WHEN $2 THEN now() ELSE NULL END WHERE id=$1 RETURNING community_id,account_id,version,to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#)
            .bind(id).bind(removed).fetch_one(&mut *tx).await?;
        let (username, display_name): (String, String) =
            sqlx::query_as("SELECT coalesce(username,''),display_name FROM accounts WHERE id=$1")
                .bind(applicant)
                .fetch_one(&mut *tx)
                .await?;
        let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        let data = if removed {
            json!({})
        } else {
            json!({"id":id,"community_id":community,"account_id":applicant,"username":username,"display_name":display_name,"status":"pending","created_at":created_at,"version":version})
        };
        Ok(snapshot::BusEvent {
            xid: xid.parse()?,
            audience: vec![],
            routing: snapshot::Audience::JoinRequest {
                community,
                applicant,
                entity: id,
            },
            message: json!({"type":"event","kind":if removed {"join_request_removed"} else {"join_request_upserted"},"entity":{"type":"join_request","key":id},"version":version,"data":data}),
        })
    }

    async fn publish_join_fixture(chat: &Chat, id: Uuid, removed: bool) -> Result<()> {
        chat.events
            .send(join_fixture_event(chat, id, removed).await?)?;
        Ok(())
    }

    async fn scope_fixture_event(
        chat: &Chat,
        community: Uuid,
        account: Uuid,
        id: Uuid,
        removed: bool,
    ) -> Result<snapshot::BusEvent> {
        let mut tx = access::scope_transaction(&chat.pool, community).await?;
        let (role,channel,mask,version):(Uuid,Uuid,i64,i64)=sqlx::query_as("UPDATE role_scopes SET deleted_at=CASE WHEN $2 THEN now() ELSE NULL END WHERE id=$1 RETURNING role_id,scope_id,permissions,version").bind(id).bind(removed).fetch_one(&mut *tx).await?;
        let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *tx)
            .await?;
        chat.access
            .commit_policy_change(&chat.pool, community, account, tx)
            .await?;
        let data = if removed {
            json!({})
        } else {
            json!({"id":id,"community_id":community,"role_id":role,"scope_type":"channel","scope_id":channel,"permissions":crate::rbac::names(mask),"version":version})
        };
        Ok(snapshot::BusEvent {
            xid: xid.parse()?,
            audience: vec![],
            routing: snapshot::Audience::RoleScope {
                community,
                entity: id,
            },
            message: json!({"type":"event","kind":if removed {"role_scope_removed"} else {"role_scope_upserted"},"entity":{"type":"role_scope","key":id},"version":version,"data":data}),
        })
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn slice2_snapshot_visibility_filters_new_entities(pool: PgPool) -> Result<()> {
        let (mut chat, account, channel) = history_fixture(pool.clone()).await;
        let (community,owner):(Uuid,Uuid)=sqlx::query_as("SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1").bind(channel).fetch_one(&pool).await?;
        let role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let grant = Uuid::now_v7();
        let invite = Uuid::now_v7();
        let request = Uuid::now_v7();
        sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) VALUES($1,$2,$3,'channel',$4,$5)").bind(grant).bind(community).bind(role).bind(channel).bind(crate::rbac::VIEW_CHANNEL).execute(&pool).await?;
        sqlx::query("INSERT INTO invitations(id,community_id,created_by_account_id,kind,token_hash) VALUES($1,$2,$3,'link',$4)").bind(invite).bind(community).bind(owner).bind(vec![1u8;32]).execute(&pool).await?;
        sqlx::query("INSERT INTO join_requests(id,community_id,account_id,invitation_id,status) VALUES($1,$2,$3,$4,'pending')").bind(request).bind(community).bind(account).bind(invite).execute(&pool).await?;
        let delayed_scope = scope_fixture_event(&chat, community, account, grant, false).await?;
        let delayed_join = join_fixture_event(&chat, request, false).await?;
        let removed_scope = scope_fixture_event(&chat, community, account, grant, true).await?;
        let removed_join = join_fixture_event(&chat, request, true).await?;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let (stages, mut observed) = tokio::sync::mpsc::unbounded_channel();
        chat.snapshot_gate = Some(gate.clone());
        chat.stages = Some(stages);
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let mut client = Slice2Client::connect(chat.clone(), &ticket, false).await;
        wait_stage(&mut observed, "snapshot").await;
        for event in [&delayed_scope, &delayed_join] {
            chat.events.send(event.clone())?;
            wait_stage(&mut observed, "buffered").await;
        }
        gate.add_permits(1);
        let mut reducer = v2::SnapshotReducer::default();
        loop {
            let frame = client.next().await;
            let end = frame["type"] == "snapshot_end";
            reducer.receive(serde_json::from_value(frame)?).unwrap();
            if end {
                break;
            }
        }
        assert!(
            !reducer
                .state
                .entities()
                .any(|(kind, _)| matches!(kind, "role_scope" | "join_request"))
        );
        for event in [delayed_scope, delayed_join, removed_scope, removed_join] {
            chat.events.send(event)?;
        }
        let newer_scope = scope_fixture_event(&chat, community, account, grant, false).await?;
        let newer_join = join_fixture_event(&chat, request, false).await?;
        for event in [newer_scope, newer_join] {
            chat.events.send(event.clone())?;
            let frame = client.next().await;
            assert_eq!(frame, event.message);
            reducer.receive(serde_json::from_value(frame)?).unwrap();
        }
        assert_eq!(
            reducer
                .state
                .entities()
                .filter(|(kind, _)| matches!(*kind, "role_scope" | "join_request"))
                .count(),
            2
        );
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wss_mod_demotion_snapshot_and_events(pool: PgPool) -> Result<()> {
        mod_demotion_snapshot_and_events(pool, false).await
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn wt_mod_demotion_snapshot_and_events(pool: PgPool) -> Result<()> {
        mod_demotion_snapshot_and_events(pool, true).await
    }

    async fn mod_demotion_snapshot_and_events(pool: PgPool, wt: bool) -> Result<()> {
        let (mut chat, account, channel) = history_fixture(pool.clone()).await;
        let (community,owner): (Uuid,Uuid) = sqlx::query_as("SELECT g.id,g.owner_account_id FROM communities g JOIN conversations c ON c.community_id=g.id WHERE c.id=$1").bind(channel).fetch_one(&pool).await?;
        let mod_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='mod'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
            .bind(community)
            .bind(account)
            .bind(mod_role)
            .execute(&pool)
            .await?;
        let applicant = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Other applicant')")
            .bind(applicant)
            .execute(&pool)
            .await?;
        let invite = Uuid::now_v7();
        sqlx::query("INSERT INTO invitations(id,community_id,created_by_account_id,kind,token_hash) VALUES($1,$2,$3,'link',$4)").bind(invite).bind(community).bind(owner).bind(vec![1u8;32]).execute(&pool).await?;
        let own = Uuid::now_v7();
        let other = Uuid::now_v7();
        for (id, applicant) in [(own, account), (other, applicant)] {
            sqlx::query("INSERT INTO join_requests(id,community_id,account_id,invitation_id,status) VALUES($1,$2,$3,$4,'pending')").bind(id).bind(community).bind(applicant).bind(invite).execute(&pool).await?;
        }
        let (_, initial_ticket) = wt_ticket(&chat, account, 3600).await;
        let mut initial = Slice2Client::connect(chat.clone(), &initial_ticket, wt).await;
        initial.finish_snapshot().await;
        for removed in [false, true, false] {
            publish_join_fixture(&chat, other, removed).await?;
            let event = initial.next().await;
            assert_eq!(event["entity"]["key"], json!(other));
            assert_eq!(
                event["kind"],
                if removed {
                    "join_request_removed"
                } else {
                    "join_request_upserted"
                }
            );
        }
        drop(initial);
        activate_fixture_owner(&pool, community, owner).await;
        let (_, owner_ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut owner_client = Slice2Client::connect(chat.clone(), &owner_ticket, wt).await;
        owner_client.finish_snapshot().await;
        let user_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let (_, ticket) = wt_ticket(&chat, account, 3600).await;
        let snapshot_gate = Arc::new(tokio::sync::Semaphore::new(0));
        let chunk_gate = Arc::new(tokio::sync::Semaphore::new(0));
        let (stages, mut observed) = tokio::sync::mpsc::unbounded_channel();
        chat.stages = Some(stages);
        chat.snapshot_gate = Some(snapshot_gate.clone());
        chat.chunk_gate = Some(chunk_gate.clone());
        let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
        wait_stage(&mut observed, "snapshot").await;
        let actual_applicant = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Actual applicant')")
            .bind(actual_applicant)
            .execute(&pool)
            .await?;
        let mutation = chat
            .invitation(
                community,
                actual_applicant,
                store::InviteOperation::Accept {
                    id: invite,
                    identity: store::InviteIdentity::Link(vec![1u8; 32]),
                },
            )
            .await
            .unwrap();
        assert_eq!(mutation.response["status"], "pending");
        wait_stage(&mut observed, "buffered").await;

        publish_join_fixture(&chat, other, false).await?;
        wait_stage(&mut observed, "buffered").await;
        publish_join_fixture(&chat, other, true).await?;
        wait_stage(&mut observed, "buffered").await;
        snapshot_gate.add_permits(1);
        let begin = client.next().await;
        assert_eq!(begin["type"], "snapshot_begin");
        assert_eq!(client.next().await["type"], "snapshot_chunk");
        wait_stage(&mut observed, "second_chunk").await;
        let entry = chat.access.get_or_create(account);
        let (epoch, visible) = {
            let state = entry.read().await?;
            (state.epoch, state.visible_conversation_ids.clone())
        };
        let reply = mutation_reply(&mut owner_client, json!({"type":"set_member_roles","request_id":Uuid::now_v7(),"community_id":community,"account_id":account,"role_ids":[user_role]})).await;
        assert_eq!(reply["type"], "member_roles_updated");
        {
            let state = entry.read().await?;
            assert_eq!(state.visible_conversation_ids, visible);
            assert!(state.epoch > epoch);
        }
        chunk_gate.add_permits(1);
        let aborted = client.next().await;
        assert_eq!(aborted["type"], "snapshot_aborted");
        assert_eq!(aborted["snapshot_id"], begin["snapshot_id"]);
        wait_stage(&mut observed, "snapshot").await;
        snapshot_gate.add_permits(1);
        let mut requests = Vec::new();
        loop {
            let frame = client.next().await;
            assert_ne!(frame["type"], "event");
            if let Some(rows) = frame["join_requests"].as_array() {
                requests.extend(rows.iter().map(|row| row["id"].clone()));
            }
            if frame["type"] == "snapshot_end" {
                break;
            }
        }
        assert_eq!(requests, vec![json!(own)]);
        // Real post-snapshot changes still reach the writer, which denies the
        // other applicant's upsert and key-only removal.
        publish_join_fixture(&chat, other, false).await?;
        publish_join_fixture(&chat, other, true).await?;
        publish_join_fixture(&chat, own, false).await?;
        let fence = client.next().await;
        assert_eq!(fence["entity"]["key"], json!(own));
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn slice2_scoped_policy_and_snapshot(pool: PgPool) -> Result<()> {
        let (chat, account, general) = history_fixture(pool.clone()).await;
        let community: Uuid =
            sqlx::query_scalar("SELECT community_id FROM conversations WHERE id=$1")
                .bind(general)
                .fetch_one(&pool)
                .await?;
        let (owner,): (Uuid,) =
            sqlx::query_as("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(community)
            .bind(owner)
            .execute(&pool)
            .await?;
        let user_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let mod_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='mod'")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let moderator = Uuid::now_v7();
        let applicant = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        for id in [moderator, applicant, outsider] {
            sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,'Fixture')")
                .bind(id)
                .execute(&pool)
                .await?;
        }
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(community)
            .bind(moderator)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
            .bind(community)
            .bind(moderator)
            .bind(mod_role)
            .execute(&pool)
            .await?;
        let owner_role: Uuid = sqlx::query_scalar(
            "SELECT id FROM roles WHERE community_id=$1 AND system_kind='owner'",
        )
        .bind(community)
        .fetch_one(&pool)
        .await?;
        // An assignment alone must not impersonate community ownership.
        sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
            .bind(community)
            .bind(account)
            .bind(owner_role)
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO community_members(community_id,account_id,deleted_at) VALUES($1,$2,now())",
        )
        .bind(community)
        .bind(outsider)
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
            .bind(community)
            .bind(outsider)
            .bind(mod_role)
            .execute(&pool)
            .await?;
        let private = Uuid::now_v7();
        let readonly = Uuid::now_v7();
        let blind = Uuid::now_v7();
        for (channel, name, role, mask) in [
            (
                private,
                "private",
                mod_role,
                crate::rbac::VIEW_CHANNEL | crate::rbac::SEND_MESSAGES,
            ),
            (readonly, "readonly", user_role, crate::rbac::VIEW_CHANNEL),
            (blind, "blind", user_role, crate::rbac::SEND_MESSAGES),
        ] {
            sqlx::query(
                "INSERT INTO conversations (kind,id,community_id,name,access_mode) VALUES ('channel',$1,$2,$3,'scoped')",
            )
            .bind(channel)
            .bind(community)
            .bind(name)
            .execute(&pool)
            .await?;
            sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) VALUES($1,$2,$3,'channel',$4,$5)").bind(Uuid::now_v7()).bind(community).bind(role).bind(channel).bind(mask).execute(&pool).await?;
        }
        let deleted_channel = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO conversations (kind,id,community_id,name,deleted_at) VALUES ('channel',$1,$2,'deleted',now())",
        )
        .bind(deleted_channel)
        .bind(community)
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions,deleted_at) VALUES($1,$2,$3,'channel',$4,$5,now())").bind(Uuid::now_v7()).bind(community).bind(user_role).bind(private).bind(crate::rbac::VIEW_CHANNEL).execute(&pool).await?;
        let foreign_community = Uuid::now_v7();
        crate::store::fixture_community(&pool, foreign_community, "foreign").await?;
        let foreign_channel = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1,$2,'foreign')")
            .bind(foreign_channel)
            .bind(foreign_community)
            .execute(&pool)
            .await?;
        assert!(sqlx::query("INSERT INTO role_scopes(id,community_id,role_id,scope_type,scope_id,permissions) VALUES($1,$2,$3,'channel',$4,$5)").bind(Uuid::now_v7()).bind(community).bind(user_role).bind(foreign_channel).bind(crate::rbac::VIEW_CHANNEL).execute(&pool).await.is_err());
        let foreign_role: Uuid =
            sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user'")
                .bind(foreign_community)
                .fetch_one(&pool)
                .await?;
        assert!(
            sqlx::query("INSERT INTO member_roles VALUES($1,$2,$3)")
                .bind(community)
                .bind(account)
                .bind(foreign_role)
                .execute(&pool)
                .await
                .is_err()
        );
        let invite = Uuid::now_v7();
        let request = Uuid::now_v7();
        sqlx::query("INSERT INTO invitations(id,community_id,created_by_account_id,kind,token_hash) VALUES($1,$2,$3,'link',$4)").bind(invite).bind(community).bind(owner).bind(vec![1u8;32]).execute(&pool).await?;
        sqlx::query("INSERT INTO join_requests(id,community_id,account_id,invitation_id,status) VALUES($1,$2,$3,$4,'pending')").bind(request).bind(community).bind(applicant).bind(invite).execute(&pool).await?;
        let recent = Uuid::now_v7();
        let old = Uuid::now_v7();
        for (id, days) in [(recent, 29), (old, 31)] {
            sqlx::query("INSERT INTO join_requests(id,community_id,account_id,invitation_id,status,reviewed_at) VALUES($1,$2,$3,$4,'rejected',now()-$5*interval '1 day')").bind(id).bind(community).bind(applicant).bind(invite).bind(days).execute(&pool).await?;
        }
        for (id, mask, visible, joins) in [
            (
                owner,
                Some(crate::rbac::OWNER),
                vec![general, private, readonly, blind],
                1,
            ),
            (
                moderator,
                Some(crate::rbac::MOD),
                vec![general, private, readonly],
                1,
            ),
            (account, Some(crate::rbac::USER), vec![general, readonly], 0),
            (applicant, None, vec![], 2),
            (outsider, None, vec![], 0),
        ] {
            let state = chat.access.initialize(&pool, id).await?;
            let state = state.read().await?;
            assert_eq!(state.community_permissions.get(&community).copied(), mask);
            assert_eq!(
                state.visible_conversation_ids,
                visible.iter().copied().collect()
            );
            drop(state);
            let (mut tx, _) = snapshot::begin(&pool).await?;
            let frames = snapshot::build(&mut tx, id).await?;
            tx.commit().await?;
            let mut reducer = v2::SnapshotReducer::default();
            for frame in frames {
                reducer.receive(frame).unwrap();
            }
            let entities: Vec<_> = reducer.state.entities().collect();
            let projected_ids = |kind: &str, field: &str| -> std::collections::HashSet<Uuid> {
                entities
                    .iter()
                    .filter(|(k, _)| *k == kind)
                    .map(|(_, row)| serde_json::from_value(row[field].clone()).unwrap())
                    .collect()
            };
            assert_eq!(
                projected_ids("conversation", "id"),
                visible.iter().copied().collect()
            );
            let expected_users = if mask.is_some() {
                vec![owner, account, moderator]
            } else {
                vec![id]
            };
            assert_eq!(
                projected_ids("user", "account_id"),
                expected_users.into_iter().collect()
            );
            if mask.is_some() {
                assert_eq!(
                    projected_ids("membership", "account_id"),
                    [owner, account, moderator].into_iter().collect()
                );
                assert_eq!(
                    projected_ids("role_scope", "scope_id"),
                    [private, readonly, blind].into_iter().collect()
                );
                assert_eq!(
                    projected_ids("role", "id"),
                    [owner_role, mod_role, user_role].into_iter().collect()
                );
                for (member, mut expected) in [
                    (owner, vec![user_role]),
                    (account, vec![user_role, owner_role]),
                    (moderator, vec![user_role, mod_role]),
                ] {
                    expected.sort_unstable();
                    let (_, row) = entities
                        .iter()
                        .find(|(kind, row)| {
                            *kind == "membership" && row["account_id"] == json!(member)
                        })
                        .unwrap();
                    assert_eq!(row["role_ids"], json!(expected));
                }
                for (role, kind, mask) in [
                    (owner_role, "owner", crate::rbac::OWNER),
                    (mod_role, "mod", crate::rbac::MOD),
                    (user_role, "user", crate::rbac::USER),
                ] {
                    let (_, row) = entities
                        .iter()
                        .find(|(kind, row)| *kind == "role" && row["id"] == json!(role))
                        .unwrap();
                    assert_eq!(row["system_kind"], kind);
                    assert_eq!(row["permissions"], json!(crate::rbac::names(mask)));
                }
            }
            for (_, row) in entities.iter().filter(|(kind, _)| *kind == "join_request") {
                assert!(
                    row.get("invitation_id").is_none()
                        && row.get("reviewed_by_account_id").is_none()
                );
            }
            if mask.is_some() {
                let (_, community_row) = entities
                    .iter()
                    .find(|(kind, _)| *kind == "community")
                    .unwrap();
                assert_eq!(community_row["settings"]["approval_required"], true);
            }
            if id == applicant {
                let requests: std::collections::HashSet<_> = entities
                    .iter()
                    .filter(|(kind, _)| *kind == "join_request")
                    .map(|(_, row)| row["id"].as_str().unwrap())
                    .collect();
                assert_eq!(
                    requests,
                    [request.to_string().as_str(), recent.to_string().as_str()]
                        .into_iter()
                        .collect()
                );
            }
            for (kind, count) in [
                ("community", usize::from(mask.is_some())),
                ("role", if mask.is_some() { 3 } else { 0 }),
                ("role_scope", if mask.is_some() { 3 } else { 0 }),
                ("membership", if mask.is_some() { 3 } else { 0 }),
                ("conversation", visible.len()),
                ("join_request", joins),
            ] {
                assert_eq!(
                    entities.iter().filter(|(k, _)| *k == kind).count(),
                    count,
                    "{kind} for {id}"
                );
            }
        }
        let id = Uuid::now_v7();
        assert!(matches!(
            chat.requests
                .send_message(moderator, id, private, "private".into())
                .await?,
            request::RequestOutcome::Inserted { .. }
        ));
        assert!(matches!(
            chat.requests
                .send_message(moderator, id, private, "private".into())
                .await?,
            request::RequestOutcome::Duplicate { .. }
        ));
        for target in [readonly, blind, private] {
            assert!(matches!(
                chat.requests
                    .send_message(account, Uuid::now_v7(), target, "denied".into())
                    .await?,
                request::RequestOutcome::Forbidden
            ));
        }
        assert!(matches!(
            history_page(&chat, account, Uuid::now_v7(), readonly, None, None, 10).await?,
            ServerMessage::HistoryPage { .. }
        ));
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 1);
        let mut tx = access::scope_transaction(&pool, community).await?;
        sqlx::query("UPDATE role_scopes SET permissions=$1 WHERE role_id=$2 AND scope_id=$3")
            .bind(crate::rbac::VIEW_CHANNEL)
            .bind(mod_role)
            .bind(private)
            .execute(&mut *tx)
            .await?;
        chat.access
            .commit_policy_change(&pool, community, moderator, tx)
            .await?;
        assert!(matches!(
            chat.requests
                .send_message(moderator, id, private, "private".into())
                .await?,
            request::RequestOutcome::Duplicate { .. }
        ));
        assert!(matches!(
            chat.requests
                .send_message(moderator, Uuid::now_v7(), private, "new".into())
                .await?,
            request::RequestOutcome::Forbidden
        ));
        assert!(matches!(
            chat.requests.status(moderator, &[id]).await?[0].status,
            v2::RequestStatus::Completed
        ));
        assert!(matches!(
            history_page(&chat, moderator, Uuid::now_v7(), private, None, None, 10).await?,
            ServerMessage::HistoryPage { .. }
        ));

        let mut tx = access::scope_transaction(&pool, community).await?;
        sqlx::query("UPDATE roles SET deleted_at=now() WHERE id=$1")
            .bind(mod_role)
            .execute(&mut *tx)
            .await?;
        chat.access
            .commit_policy_change(&pool, community, moderator, tx)
            .await?;
        let entry = chat.access.get_or_create(moderator);
        let state = entry.read().await?;
        assert_eq!(state.community_permissions[&community], crate::rbac::USER);
        assert!(!state.visible_conversation_ids.contains(&private));
        drop(state);
        let (mut tx, _) = snapshot::begin(&pool).await?;
        let mut reducer = v2::SnapshotReducer::default();
        for frame in snapshot::build(&mut tx, moderator).await? {
            reducer.receive(frame).unwrap();
        }
        tx.commit().await?;
        assert!(!reducer.state.entities().any(|(kind, row)| (kind == "role"
            && row["id"] == json!(mod_role))
            || (kind == "role_scope" && row["role_id"] == json!(mod_role))));
        // A zero-mask membership still projects the community, roster and roles.
        let mut tx = access::scope_transaction(&pool, community).await?;
        sqlx::query("DELETE FROM member_roles WHERE community_id=$1 AND account_id=$2")
            .bind(community)
            .bind(account)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE communities SET name='Named Home',approval_required=false WHERE id=$1")
            .bind(community)
            .execute(&mut *tx)
            .await?;
        chat.access
            .commit_policy_change(&pool, community, account, tx)
            .await?;
        let entry = chat.access.get_or_create(account);
        let state = entry.read().await?;
        assert_eq!(state.community_permissions[&community], 0);
        assert!(state.visible_conversation_ids.is_empty());
        drop(state);
        let (mut tx, _) = snapshot::begin(&pool).await?;
        let mut reducer = v2::SnapshotReducer::default();
        for frame in snapshot::build(&mut tx, account).await? {
            reducer.receive(frame).unwrap();
        }
        tx.commit().await?;
        let entities: Vec<_> = reducer.state.entities().collect();
        let (_, community_row) = entities
            .iter()
            .find(|(kind, _)| *kind == "community")
            .unwrap();
        assert_eq!(community_row["name"], "Named Home");
        assert_eq!(community_row["settings"]["approval_required"], false);
        assert_eq!(
            entities
                .iter()
                .filter(|(kind, _)| *kind == "membership")
                .count(),
            3
        );
        assert!(!entities.iter().any(|(kind, _)| *kind == "conversation"));

        // Old rejections are a projection cutoff; only tombstones are purged.
        sqlx::query("UPDATE join_requests SET deleted_at=now()-interval '31 days' WHERE id=$1")
            .bind(recent)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE role_scopes SET deleted_at=now()-interval '31 days' WHERE deleted_at IS NOT NULL").execute(&pool).await?;
        crate::store::purge_deleted(&pool).await?;
        let retained: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM join_requests ORDER BY id")
            .fetch_all(&pool)
            .await?;
        assert!(retained.contains(&old));
        assert!(!retained.contains(&recent));
        let deleted_grants: i64 =
            sqlx::query_scalar("SELECT count(*) FROM role_scopes WHERE deleted_at IS NOT NULL")
                .fetch_one(&pool)
                .await?;
        assert_eq!(deleted_grants, 0);
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn oversized_status_reply_over_both_transports(pool: PgPool) {
        let (chat, account, channel) = history_fixture(pool).await;
        let request_id = Uuid::now_v7();
        let body = "\u{1}".repeat(v2::MAX_BODY_BYTES);
        let message = ServerMessage::MessageUpdated {
            request_id,
            conversation_id: channel,
            message_id: Uuid::now_v7(),
            seq: 1,
            body: body.clone(),
            edited_at: "2026-12-31T00:00:00.000000Z".into(),
            version: 1,
        };
        sqlx::query("INSERT INTO request_dedup(account_id,request_id,payload_hash,response) VALUES($1,$2,$3,$4)")
            .bind(account).bind(request_id).bind(vec![0u8;32])
            .bind(json!({"conversation_id":channel,"response":message}))
            .execute(&chat.pool).await.unwrap();
        for wt in [false, true] {
            let (_, ticket) = wt_ticket(&chat, account, 3600).await;
            let mut client = Slice2Client::connect(chat.clone(), &ticket, wt).await;
            client.finish_snapshot().await;
            let status_id = Uuid::now_v7();
            let mut stream = client.request(json!({"type":"request_status","request_id":status_id,"request_ids":vec![request_id;100]})).await;
            let mut count = 0;
            let mut frames = 0;
            while count < 100 {
                let frame = match &mut stream {
                    Some(stream) => wt_response(stream).await,
                    None => client.next().await,
                };
                assert_eq!(frame["type"], "request_status");
                assert_eq!(frame["request_id"], json!(status_id));
                assert!(serde_json::to_vec(&frame).unwrap().len() <= v2::MAX_FRAME_BYTES);
                let results = frame["results"].as_array().unwrap();
                assert!(!results.is_empty());
                for result in results {
                    assert_eq!(result["request_id"], json!(request_id));
                    assert_eq!(result["status"], "completed");
                    assert_eq!(result["response"]["body"], body);
                }
                count += results.len();
                frames += 1;
            }
            assert_eq!(count, 100);
            assert!(frames > 1);
            if let Some(mut stream) = stream {
                assert!(stream.read(&mut [0; 1]).await.unwrap().is_none());
            }
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn spec022_rich_messaging_integration(pool: PgPool) -> Result<()> {
        let (chat, member, channel) = history_fixture(pool.clone()).await;
        let (community,owner):(Uuid,Uuid)=sqlx::query_as("SELECT c.community_id,g.owner_account_id FROM conversations c JOIN communities g ON g.id=c.community_id WHERE c.id=$1").bind(channel).fetch_one(&pool).await?;
        activate_fixture_owner(&pool, community, owner).await;
        let offline = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Offline','offline','offline')").bind(offline).execute(&pool).await?;
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(community)
            .bind(offline)
            .execute(&pool)
            .await?;
        let outsider = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts(id,display_name,username,username_lower) VALUES($1,'Outsider','outsider','outsider')").bind(outsider).execute(&pool).await?;
        sqlx::query("UPDATE accounts SET username='paul',username_lower='paul' WHERE id=$1")
            .bind(owner)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE accounts SET username='ada',username_lower='ada' WHERE id=$1")
            .bind(member)
            .execute(&pool)
            .await?;
        let (_, ticket) = wt_ticket(&chat, owner, 3600).await;
        let mut owner_client = Slice2Client::connect(chat.clone(), &ticket, false).await;
        owner_client.finish_snapshot().await;
        let (_, ticket) = wt_ticket(&chat, member, 3600).await;
        let mut member_client = Slice2Client::connect(chat.clone(), &ticket, true).await;
        member_client.finish_snapshot().await;
        let create=mutation_reply(&mut owner_client,json!({"type":"send_message","request_id":Uuid::now_v7(),"conversation_id":channel,"body":"my cool search @ada @here @channel https://127.0.0.1/private"})).await;
        assert_eq!(create["type"], "ack", "{create}");
        let id = Uuid::parse_str(create["message_id"].as_str().unwrap())?;
        let mentions: Vec<Uuid> = sqlx::query_scalar(
            "SELECT account_id FROM message_mentions WHERE message_id=$1 AND active",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            mentions
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from([member, offline])
        );
        let here=mutation_reply(&mut owner_client,json!({"type":"send_message","request_id":Uuid::now_v7(),"conversation_id":channel,"body":"only @here"})).await;
        let here_id = Uuid::parse_str(here["message_id"].as_str().unwrap())?;
        let recipients: Vec<Uuid> = sqlx::query_scalar(
            "SELECT account_id FROM message_mentions WHERE message_id=$1 AND active",
        )
        .bind(here_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(recipients, vec![member]);
        let describe=mutation_reply(&mut owner_client,json!({"type":"update_channel","request_id":Uuid::now_v7(),"conversation_id":channel,"description":"Alpha discussion"})).await;
        assert_eq!(
            describe["conversation"]["description"], "Alpha discussion",
            "{describe}"
        );
        let react = lambda_reaction(channel, id, "👍");
        let retry = react.clone();
        let (a, b) = tokio::join!(
            mutation_reply(&mut owner_client, react),
            mutation_reply(&mut member_client, lambda_reaction(channel, id, "👍"))
        );
        assert_eq!(a["type"], "message_rich_updated", "{a}");
        assert_eq!(b["type"], "message_rich_updated", "{b}");
        let replay = mutation_reply(&mut owner_client, retry).await;
        assert_eq!(replay["type"], "message_rich_updated", "{replay}");
        let pin=mutation_reply(&mut owner_client,json!({"type":"set_pin","request_id":Uuid::now_v7(),"conversation_id":channel,"message_id":id,"enabled":true})).await;
        assert_eq!(pin["message"]["pinned"], true, "{pin}");
        let history=mutation_reply(&mut member_client,json!({"type":"history","request_id":Uuid::now_v7(),"conversation_id":channel,"limit":100})).await;
        assert_eq!(
            history["messages"][0]["reactions"]["👍"]
                .as_array()
                .unwrap()
                .len(),
            2,
            "{history}"
        );
        assert_eq!(history["messages"][0]["pinned"], true);
        let pins = mutation_reply(
            &mut member_client,
            json!({"type":"list_pins","request_id":Uuid::now_v7(),"conversation_id":channel}),
        )
        .await;
        assert_eq!(pins["matches"][0]["message_id"], json!(id), "{pins}");
        let candidate=mutation_reply(&mut owner_client,json!({"type":"mention_candidates","request_id":Uuid::now_v7(),"conversation_id":channel,"query":"ada"})).await;
        assert_eq!(
            candidate["users"][0]["account_id"],
            json!(member),
            "{candidate}"
        );
        let preview=mutation_reply(&mut member_client,json!({"type":"link_preview","request_id":Uuid::now_v7(),"conversation_id":channel,"message_id":id})).await;
        assert_eq!(preview["type"], "link_preview", "{preview}");
        assert!(preview["preview"].is_null());
        let thread = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind,community_id,parent_id,parent_message_id,name,created_by_account_id) VALUES($1,'thread',$2,$3,$4,'Replies',$5)").bind(thread).bind(community).bind(channel).bind(id).bind(owner).execute(&pool).await?;
        add_history(&chat, owner, thread, ["my cool search thread".into()]).await;
        let group = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind,name) VALUES($1,'group_dm','Group')")
            .bind(group)
            .execute(&pool)
            .await?;
        for actor in [owner, member, offline] {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES($1,$2)",
            )
            .bind(group)
            .bind(actor)
            .execute(&pool)
            .await?;
        }
        add_history(&chat, owner, group, ["my cool search group".into()]).await;
        let dm = Uuid::now_v7();
        let (a, b) = if member < owner {
            (member, owner)
        } else {
            (owner, member)
        };
        sqlx::query("INSERT INTO conversations(id,kind,dm_pair_a,dm_pair_b) VALUES($1,'dm',$2,$3)")
            .bind(dm)
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await?;
        for actor in [member, owner] {
            sqlx::query(
                "INSERT INTO conversation_participants(conversation_id,account_id) VALUES($1,$2)",
            )
            .bind(dm)
            .bind(actor)
            .execute(&pool)
            .await?;
        }
        add_history(&chat, owner, dm, ["my cool search private".into()]).await;
        let hidden = Uuid::now_v7();
        sqlx::query("INSERT INTO conversations(id,kind,community_id,name,access_mode) VALUES($1,'channel',$2,'hidden','scoped')").bind(hidden).bind(community).execute(&pool).await?;
        add_history(&chat, owner, hidden, ["my cool search hidden".into()]).await;
        let query = |include_private| {
            let chat = &chat;
            async move {
                search::search(
                    chat,
                    member,
                    Uuid::now_v7(),
                    "from:@paul my cool search",
                    include_private,
                    None,
                )
                .await
            }
        };
        let ServerMessage::SearchResults { matches, .. } = query(false).await? else {
            panic!("expected results")
        };
        assert_eq!(matches.len(), 2, "{matches:?}");
        assert!(matches.iter().any(|row| row.message_id == id));
        assert!(matches.iter().any(|row| row.conversation_id == thread));
        let ServerMessage::SearchResults { matches, .. } = query(true).await? else {
            panic!("expected results")
        };
        assert_eq!(matches.len(), 4, "{matches:?}");
        let ServerMessage::SearchResults { matches, .. } = search::search(
            &chat,
            outsider,
            Uuid::now_v7(),
            "my cool search",
            true,
            None,
        )
        .await?
        else {
            panic!("expected results")
        };
        assert!(matches.is_empty());
        let unpin=mutation_reply(&mut member_client,json!({"type":"set_pin","request_id":Uuid::now_v7(),"conversation_id":channel,"message_id":id,"enabled":false})).await;
        assert_eq!(unpin["code"], "forbidden", "{unpin}");
        let edit=mutation_reply(&mut owner_client,json!({"type":"edit_message","request_id":Uuid::now_v7(),"conversation_id":channel,"message_id":id,"body":"edited @ada"})).await;
        assert_eq!(edit["type"], "message_updated", "{edit}");
        let ServerMessage::SearchResults { matches, .. } = query(false).await? else {
            panic!("expected results")
        };
        assert!(matches.iter().all(|row| row.message_id != id));
        let delete=mutation_reply(&mut owner_client,json!({"type":"delete_message","request_id":Uuid::now_v7(),"conversation_id":channel,"message_id":id})).await;
        assert_eq!(delete["type"], "message_deleted", "{delete}");
        let (pinned, reactions): (bool, Value) =
            sqlx::query_as("SELECT pinned,reactions FROM messages WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert!(!pinned);
        assert_eq!(reactions, json!({}));
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM message_mentions WHERE message_id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(count, 0);
        add_history(
            &chat,
            owner,
            channel,
            (0..35).map(|i| format!("pagination example {i}")),
        )
        .await;
        let ServerMessage::SearchResults { matches, next, .. } = search::search(
            &chat,
            member,
            Uuid::now_v7(),
            "channel:#general pagination example",
            false,
            None,
        )
        .await?
        else {
            panic!("search")
        };
        assert_eq!(matches.len(), 30);
        assert!(next.is_some());
        let ServerMessage::SearchResults {
            matches: page2,
            next,
            ..
        } = search::search(
            &chat,
            member,
            Uuid::now_v7(),
            "channel:#general pagination example",
            false,
            next,
        )
        .await?
        else {
            panic!("search")
        };
        assert_eq!(page2.len(), 5);
        assert!(next.is_none());
        assert!(page2.iter().all(|row| {
            !matches
                .iter()
                .any(|previous| previous.message_id == row.message_id)
        }));
        let removed=mutation_reply(&mut owner_client,json!({"type":"remove_member","request_id":Uuid::now_v7(),"community_id":community,"account_id":member})).await;
        assert_eq!(removed["type"], "member_removed", "{removed}");
        let ServerMessage::SearchResults { matches, .. } = search::search(
            &chat,
            member,
            Uuid::now_v7(),
            "pagination example",
            false,
            None,
        )
        .await?
        else {
            panic!("search")
        };
        assert!(matches.is_empty());
        Ok(())
    }
    fn lambda_reaction(channel: Uuid, id: Uuid, emoji: &str) -> Value {
        json!({"type":"set_reaction","request_id":Uuid::now_v7(),"conversation_id":channel,"message_id":id,"emoji":emoji,"enabled":true})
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
        crate::store::fixture_community(&pool, community, "local")
            .await
            .unwrap();
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM conversations WHERE id = $1), $2)")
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
            let mut tx = chat.pool.begin().await.unwrap();
            messages::append_v2(&mut tx, channel, account, &body)
                .await
                .unwrap();
            tx.commit().await.unwrap();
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
        assert!(chat.history_cache.is_cached(channel));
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
            "UPDATE messages SET body = repeat('x', $1) WHERE conversation_id = $2 AND sequence = 48",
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
            "UPDATE messages SET body = body || 'x' WHERE conversation_id = $1 AND sequence = 48",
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
        sqlx::query("UPDATE message_sequences SET last_sequence = 502 WHERE conversation_id = $1")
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

    #[test]
    fn allows_lists_unit_filters_read_states_by_parent_visibility() {
        use std::collections::{HashMap, HashSet};

        let account = Uuid::now_v7();
        let parent = Uuid::now_v7();
        let revoked_parent = Uuid::now_v7();
        let visible_conv = Uuid::now_v7();
        let revoked_conv = Uuid::now_v7();
        let unmapped_conv = Uuid::now_v7();

        let mut state = access::AccessState::default();
        state.visible_conversation_ids = HashSet::from([parent]);

        // Positive: read_state whose conversation's parent is visible.
        {
            let mut lists = v2::SnapshotLists::default();
            lists.read_states.push(v2::ReadState {
                conversation_id: visible_conv,
                read_seq: 1,
                version: 1,
            });
            let mut conversation_access = HashMap::new();
            conversation_access.insert(visible_conv, parent);
            assert!(allows_lists(&state, account, &lists, &conversation_access));
        }

        // Negative: read_state whose conversation's parent is not visible.
        {
            let mut lists = v2::SnapshotLists::default();
            lists.read_states.push(v2::ReadState {
                conversation_id: revoked_conv,
                read_seq: 1,
                version: 1,
            });
            let mut conversation_access = HashMap::new();
            conversation_access.insert(revoked_conv, revoked_parent);
            assert!(!allows_lists(&state, account, &lists, &conversation_access));
        }

        // Negative: read_state whose target is not in conversation_access (unmapped).
        {
            let mut lists = v2::SnapshotLists::default();
            lists.read_states.push(v2::ReadState {
                conversation_id: unmapped_conv,
                read_seq: 1,
                version: 1,
            });
            let conversation_access: HashMap<Uuid, Uuid> = HashMap::new();
            assert!(!allows_lists(&state, account, &lists, &conversation_access));
        }
    }
}
