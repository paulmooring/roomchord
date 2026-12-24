use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

mod access;
mod backpressure;
mod history_cache;
pub(crate) mod request;
mod snapshot;
mod v2;

use crate::revocation::LiveGuard;
use anyhow::{Context, Result, ensure};
use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chat_core::{Event, Request, VERSION, valid_body};
use sqlx::PgPool;
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

use crate::{
    auth::Auth,
    messages::{self, SendOutcome},
    revocation::Revocation,
    store,
};

const IO_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Chat {
    pool: PgPool,
    origin: HeaderValue,
    changed: watch::Sender<()>,
    events: tokio::sync::broadcast::Sender<snapshot::BusEvent>,
    requests: request::RequestLayer,
    auth: Auth,
    revocation: Revocation,
    history_cache: history_cache::HistoryCache,
    backpressure: Arc<Mutex<backpressure::RequestLimiter>>,
    access: access::AccessRegistry,
    #[cfg(test)]
    stages: Option<tokio::sync::mpsc::UnboundedSender<&'static str>>,
    #[cfg(test)]
    registration_gate: Option<Arc<tokio::sync::Semaphore>>,
    #[cfg(test)]
    snapshot_gate: Option<Arc<tokio::sync::Semaphore>>,
    #[cfg(test)]
    chunk_gate: Option<Arc<tokio::sync::Semaphore>>,
}

impl Chat {
    pub fn new(pool: PgPool, origin: HeaderValue, auth: Auth, revocation: Revocation) -> Self {
        let events = tokio::sync::broadcast::channel(backpressure::QUEUE_MAX_EVENTS).0;
        let history_cache = history_cache::HistoryCache::new();
        let requests =
            request::RequestLayer::new(pool.clone(), events.clone(), history_cache.clone());
        Self {
            pool,
            requests,
            origin,
            changed: watch::channel(()).0,
            events,
            auth,
            revocation,
            history_cache,
            backpressure: Default::default(),
            access: Default::default(),
            #[cfg(test)]
            stages: None,
            #[cfg(test)]
            registration_gate: None,
            #[cfg(test)]
            snapshot_gate: None,
            #[cfg(test)]
            chunk_gate: None,
        }
    }
}

pub async fn upgrade(
    State(chat): State<Chat>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin != chat.origin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_frame_size(v2::ADAPTER_CAP)
        .max_message_size(v2::ADAPTER_CAP)
        .on_upgrade(move |mut socket| async move {
            if let Err(error) = v2::dispatch(&chat, &mut socket).await {
                tracing::debug!(%error, "chat connection ended");
            }
        })
}

async fn serve(chat: &Chat, socket: &mut WebSocket, request: Request) -> Result<()> {
    let Request::Open {
        version,
        token: ticket,
        after,
    } = request
    else {
        return reject(socket, "Open a session first.").await;
    };
    if version != VERSION || after < 0 {
        return reject(socket, "Unsupported session version or cursor.").await;
    }

    let Some(meta) = chat.auth.peek_ticket(&ticket) else {
        return reject(socket, "Invalid or expired connect ticket.").await;
    };
    let mut live = chat.revocation.register(meta.session_id, meta.account_id);

    let Some(redeemed) = chat.auth.redeem_ticket(&ticket) else {
        return reject(socket, "Invalid or expired connect ticket.").await;
    };
    if redeemed.session_id != meta.session_id {
        return reject(socket, "Invalid or expired connect ticket.").await;
    }

    let Some(session) = chat.auth.validate_session_id(redeemed.session_id).await? else {
        return reject(socket, "Invalid or expired session.").await;
    };
    if session.account_id != redeemed.account_id {
        return reject(socket, "Invalid or expired session.").await;
    }

    let entry = chat
        .access
        .initialize(&chat.pool, session.account_id)
        .await?;
    let mut access_changes = entry.changes.subscribe();
    let Some(access) = store::access_for_account(&chat.pool, session.account_id).await? else {
        return reject(socket, "No channel access.").await;
    };

    // Subscribe before reading history so commits during catch-up trigger another read.
    let mut changes = chat.changed.subscribe();
    let mut cursor = after;

    let expires_in = chat
        .auth
        .session_expires_in(session.id)
        .await?
        .unwrap_or(0.0);
    let seconds = if expires_in.is_finite() {
        expires_in.max(0.0)
    } else {
        0.0
    };
    let expiry = tokio::time::sleep(Duration::from_secs_f64(seconds));
    tokio::pin!(expiry);
    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(seconds);

    let mut touch = tokio::time::interval(Duration::from_secs(3600));
    touch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    touch.tick().await;

    let guard = entry.read().await?;
    ensure!(
        guard.channel_id == Some(access.channel_id),
        "access changed"
    );
    emit(
        socket,
        &Event::Ready {
            channel: access.channel.clone(),
        },
    )
    .await?;
    drop(guard);
    catch_up(
        chat,
        socket,
        access.channel_id,
        &entry,
        &mut cursor,
        &mut live,
        deadline,
    )
    .await?;

    loop {
        tokio::select! {
            _ = access_changes.changed() => {
                if entry.read().await?.channel_id != Some(access.channel_id) {
                    return reject(socket, "Session no longer has channel access.").await;
                }
            }
            _ = &mut expiry => {
                return reject(socket, "session_expired").await;
            }
            _ = live.revoked.changed() => {
                let reason = live
                    .revoked
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| "session_revoked".into());
                return reject(socket, &reason).await;
            }
            _ = touch.tick() => {
                if chat.auth.validate_session_id(session.id).await?.is_none() {
                    return reject(socket, "session_expired").await;
                }
            }
            request = read(socket) => {
                let Some(request) = request? else { return Ok(()) };
                let Request::Send { request_id, body } = request else {
                    return reject(socket, "Session already open.").await;
                };
                let Some(current) = chat.auth.validate_session_id(session.id).await? else {
                    return reject(socket, "session_revoked").await;
                };
                let Some(access) = store::access_for_account(&chat.pool, current.account_id).await? else {
                    return reject(socket, "Session no longer has channel access.").await;
                };
                let event = send(chat, &access, request_id, &body).await?;
                let guard = entry.read().await?;
                ensure!(guard.channel_id == Some(access.channel_id), "access changed");
                emit(socket, &event).await?;
            }
            change = changes.changed() => {
                change?;
                let Some(current) = chat.auth.validate_session_id(session.id).await? else {
                    return reject(socket, "session_revoked").await;
                };
                let Some(access) = store::access_for_account(&chat.pool, current.account_id).await? else {
                    return reject(socket, "Session no longer has channel access.").await;
                };
                catch_up(
                    chat,
                    socket,
                    access.channel_id,
                    &entry,
                    &mut cursor,
                    &mut live,
                    deadline,
                )
                .await?;
            }
        }
    }
}

async fn send(chat: &Chat, access: &store::Access, request_id: Uuid, body: &str) -> Result<Event> {
    if !valid_body(body) {
        return Ok(Event::Rejected {
            request_id,
            reason: "Invalid message body.".into(),
        });
    }
    match messages::send(
        &chat.pool,
        access.channel_id,
        access.account_id,
        &access.author,
        request_id,
        body,
    )
    .await?
    {
        SendOutcome::Inserted => {
            chat.changed.send_replace(());
            Ok(Event::Ack { request_id })
        }
        SendOutcome::Duplicate => Ok(Event::Ack { request_id }),
        SendOutcome::Conflict => Ok(Event::Rejected {
            request_id,
            reason: "Request ID already used for a different message.".into(),
        }),
    }
}

async fn catch_up(
    chat: &Chat,
    socket: &mut WebSocket,
    channel: Uuid,
    entry: &access::AccessEntry,
    cursor: &mut i64,
    live: &mut LiveGuard,
    deadline: tokio::time::Instant,
) -> Result<()> {
    // Deliver history in small pages, but let revocation or expiry interrupt
    // delivery between pages so a revoked connection does not keep receiving
    // history past its close target.
    loop {
        if tokio::time::Instant::now() >= deadline {
            return reject(socket, "session_expired").await;
        }
        let reason = {
            let guard = live.revoked.borrow();
            guard.as_deref().map(str::to_owned)
        };
        if let Some(reason) = reason {
            return reject(socket, &reason).await;
        }

        let messages = messages::history(&chat.pool, channel, *cursor).await?;
        let Some(last) = messages.last() else {
            return Ok(());
        };
        *cursor = last.sequence;
        let complete = messages.len() < messages::PAGE_SIZE;
        let guard = entry.read().await?;
        ensure!(guard.channel_id == Some(channel), "access changed");
        emit(socket, &Event::Messages { messages }).await?;
        if complete {
            return Ok(());
        }
    }
}

async fn read(socket: &mut WebSocket) -> Result<Option<Request>> {
    while let Some(frame) = socket.recv().await {
        match frame? {
            Message::Text(text) => {
                ensure!(text.len() <= 32 * 1024, "oversized v1 request");
                return Ok(Some(
                    serde_json::from_str(text.as_str()).context("invalid request")?,
                ));
            }
            Message::Close(_) => return Ok(None),
            frame => ensure!(
                matches!(frame, Message::Ping(_) | Message::Pong(_)),
                "expected text frame"
            ),
        }
    }
    Ok(None)
}

async fn emit(socket: &mut WebSocket, event: &Event) -> Result<()> {
    let frame = Message::Text(serde_json::to_string(event)?.into());
    timeout(IO_DEADLINE, socket.send(frame)).await??;
    Ok(())
}

async fn reject(socket: &mut WebSocket, reason: &str) -> Result<()> {
    emit(
        socket,
        &Event::Error {
            reason: reason.into(),
        },
    )
    .await?;
    timeout(IO_DEADLINE, socket.send(Message::Close(None))).await??;
    Ok(())
}
