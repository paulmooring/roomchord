use std::time::Duration;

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
    messages::{self, SendOutcome},
    store,
};

const IO_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Chat {
    pool: PgPool,
    origin: HeaderValue,
    changed: watch::Sender<()>,
}

impl Chat {
    pub fn new(pool: PgPool, origin: HeaderValue) -> Self {
        Self {
            pool,
            origin,
            changed: watch::channel(()).0,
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
        .max_frame_size(32 * 1024)
        .max_message_size(32 * 1024)
        .on_upgrade(move |mut socket| async move {
            if let Err(error) = serve(&chat, &mut socket).await {
                tracing::debug!(%error, "chat connection ended");
            }
        })
}

async fn serve(chat: &Chat, socket: &mut WebSocket) -> Result<()> {
    let Some(request) = timeout(IO_DEADLINE, read(socket)).await?? else {
        return Ok(());
    };
    let Request::Open {
        version,
        token,
        after,
    } = request
    else {
        return reject(socket, "Open a session first.").await;
    };
    if version != VERSION || after < 0 {
        return reject(socket, "Unsupported session version or cursor.").await;
    }
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return reject(socket, "Invalid or expired device session.").await;
    }
    let hash = store::token_hash(&token);
    let Some(access) = store::access(&chat.pool, &hash).await? else {
        return reject(socket, "Invalid or expired device session.").await;
    };
    // Subscribe before reading history so commits during catch-up trigger another read.
    let mut changes = chat.changed.subscribe();
    let mut cursor = after;
    emit(
        socket,
        &Event::Ready {
            channel: access.channel,
        },
    )
    .await?;
    catch_up(chat, socket, access.channel_id, &mut cursor).await?;
    loop {
        tokio::select! {
            request = read(socket) => {
                let Some(request) = request? else { return Ok(()) };
                let Request::Send { request_id, body } = request else {
                    return reject(socket, "Session already open.").await;
                };
                let Some(access) = store::access(&chat.pool, &hash).await? else {
                    return reject(socket, "Session no longer has channel access.").await;
                };
                let event = send(chat, &access, request_id, &body).await?;
                emit(socket, &event).await?;
            }
            change = changes.changed() => {
                change?;
                let Some(access) = store::access(&chat.pool, &hash).await? else {
                    return reject(socket, "Session no longer has channel access.").await;
                };
                catch_up(chat, socket, access.channel_id, &mut cursor).await?;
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
    cursor: &mut i64,
) -> Result<()> {
    // Separate small frames keep the bootstrap history from becoming one large response.
    loop {
        let messages = messages::history(&chat.pool, channel, *cursor).await?;
        let Some(last) = messages.last() else {
            return Ok(());
        };
        *cursor = last.sequence;
        let complete = messages.len() < messages::PAGE_SIZE;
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
