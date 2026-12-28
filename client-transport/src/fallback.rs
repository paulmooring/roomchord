use crate::{
    session::TransportSession,
    ticket::{TlsError, fetch_with_roots},
    tls::{endpoint, platform_roots},
    websocket::WebSocketSession,
    webtransport::WebTransportSession,
};
use anyhow::{Context, Result, bail};
use http::Uri;
use std::{collections::HashMap, time::Duration};
use tokio::time::{Instant, timeout};

const WT_TIMEOUT: Duration = Duration::from_secs(3);
const COOLDOWN: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct FallbackTransport {
    pinned: HashMap<Uri, Instant>,
    credentials: Option<(Uri, String)>,
}

#[derive(Debug)]
struct HandshakeRejected;
impl std::fmt::Display for HandshakeRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("server rejected the realtime handshake")
    }
}
impl std::error::Error for HandshakeRejected {}

impl FallbackTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn establish(&mut self, instance_url: &Uri, token: &str) -> Result<TransportSession> {
        let wt_uri = endpoint(instance_url, "https", "/chat")?;
        let ws_uri = endpoint(instance_url, "wss", "/chat")?;
        self.credentials = Some((instance_url.clone(), token.to_owned()));
        let roots = platform_roots()?;
        self.pinned.retain(|_, until| *until > Instant::now());
        let mut ticket = fetch_with_roots(instance_url, token, &roots).await?;
        let try_wt = matches!(
            self.pinned.entry(wt_uri.clone()),
            std::collections::hash_map::Entry::Vacant(_)
        );
        if try_wt {
            let attempt = timeout(WT_TIMEOUT, async {
                let session = WebTransportSession::connect(&wt_uri, &roots).await?;
                handshake(
                    TransportSession::WebTransport(Box::new(session)),
                    &ticket.ticket,
                )
                .await
            })
            .await;
            match attempt {
                Ok(Ok(session)) => return Ok(session),
                Ok(Err(error))
                    if error.is::<TlsError>()
                        || error.is::<HandshakeRejected>()
                        || error.is::<serde_json::Error>() =>
                {
                    return Err(error);
                }
                _ => {}
            }
            // Mark WT as pinned for cooldown
            self.pinned.insert(wt_uri, Instant::now() + COOLDOWN);
            ticket = fetch_with_roots(instance_url, token, &roots).await?;
        }
        let session = WebSocketSession::connect(&ws_uri, &roots).await?;
        timeout(
            Duration::from_secs(chat_core::v2::HELLO_TIMEOUT_SECS),
            handshake(
                TransportSession::WebSocket(Box::new(session)),
                &ticket.ticket,
            ),
        )
        .await?
    }

    pub async fn reconnect(&mut self) -> Result<TransportSession> {
        let (uri, token) = self.credentials.clone().context("no previous connection")?;
        self.establish(&uri, &token).await
    }
}

async fn handshake(mut session: TransportSession, ticket: &str) -> Result<TransportSession> {
    let hello = serde_json::json!({
        "type": "hello", "versions": [chat_core::v2::VERSION], "ticket": ticket,
        "client": {"name": "roomchord-native", "version": env!("CARGO_PKG_VERSION")}
    });
    session.send_json(&hello).await?;
    let welcome = session.recv_json().await?;
    if welcome["type"] != "welcome" {
        bail!(HandshakeRejected);
    }
    match &mut session {
        TransportSession::WebTransport(session) => session.welcome = Some(welcome),
        TransportSession::WebSocket(session) => session.welcome = Some(welcome),
    }
    Ok(session)
}
