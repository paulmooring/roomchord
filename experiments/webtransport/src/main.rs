use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Router,
    extract::{
        DefaultBodyLimit,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use rcgen::{CertificateParams, KeyPair};
use time::OffsetDateTime;
use tokio::net::TcpListener;
use web_transport_quinn::{ServerBuilder, Session, crypto};

const ADDRESS: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4453));
const REPLY: &str = "ok";

#[tokio::main]
async fn main() -> Result<()> {
    let now = OffsetDateTime::now_utc();
    let mut params = CertificateParams::new(vec![ADDRESS.ip().to_string()])?;
    params.not_before = now - time::Duration::hours(1);
    params.not_after = now + time::Duration::days(1);
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    let fingerprint = crypto::sha256(&crypto::default_provider(), cert.der())?
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join("");

    let private_key = key.serialize_der().try_into().map_err(anyhow::Error::msg)?;
    let server = ServerBuilder::new()
        .with_addr(ADDRESS)
        .with_certificate(vec![cert.der().clone()], private_key)
        .context("bind WebTransport over UDP")?;
    let http = TcpListener::bind(ADDRESS)
        .await
        .context("bind HTTP over TCP")?;
    let app = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/probe.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/probe.js"),
                )
            }),
        )
        .route("/fingerprint", get(|| async { fingerprint }))
        .route("/ws", get(upgrade_websocket))
        .route("/result", post(report).layer(DefaultBodyLimit::max(2048)));

    eprintln!("Probe page: http://{ADDRESS}/");
    tokio::select! {
        result = axum::serve(http, app) => result.context("serve probe page"),
        () = accept_sessions(server) => bail!("WebTransport listener stopped"),
    }
}

async fn report(headers: HeaderMap, result: String) -> StatusCode {
    eprintln!(
        "Client result: {result:?} · UA: {:?}",
        headers.get(header::USER_AGENT)
    );
    StatusCode::NO_CONTENT
}

async fn accept_sessions(mut server: web_transport_quinn::Server) {
    while let Some(request) = server.accept().await {
        tokio::spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(15), async {
                ensure!(request.url.path() == "/session", "unexpected session path");
                exchange(request.ok().await?).await
            })
            .await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("Session failed: {error:#}"),
                Err(_) => eprintln!("Session timed out"),
            }
        });
    }
}

async fn exchange(session: Session) -> Result<()> {
    let (mut reply, mut request) = session.accept_bi().await?;
    let bytes = request.read_to_end(16).await?;
    let (cursor, events) = probe_events(&bytes)?;
    reply.write_all(REPLY.as_bytes()).await?;
    reply.finish()?;

    let mut event_stream = session.open_uni().await?;
    event_stream.write_all(events.as_bytes()).await?;
    event_stream.finish()?;
    let close = session.closed().await;
    eprintln!("Session after {cursor} closed: {close}");
    Ok(())
}

async fn upgrade_websocket(headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    // The browser must be our loopback probe page. The Rust client has no browser origin.
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin != "http://127.0.0.1:4453")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_frame_size(64)
        .max_message_size(64)
        .on_upgrade(|socket| async {
            match tokio::time::timeout(Duration::from_secs(15), websocket_exchange(socket)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("WebSocket session failed: {error:#}"),
                Err(_) => eprintln!("WebSocket session timed out"),
            }
        })
}

async fn websocket_exchange(mut socket: WebSocket) -> Result<()> {
    let request = socket.recv().await.context("missing WebSocket request")??;
    let Message::Text(request) = request else {
        bail!("expected a text request");
    };
    let (cursor, events) = probe_events(request.as_bytes())?;
    socket.send(Message::Text(REPLY.into())).await?;
    socket.send(Message::Text(events.into())).await?;
    socket
        .send(Message::Close(Some(CloseFrame {
            code: close_code::NORMAL,
            reason: "probe reconnect".into(),
        })))
        .await?;
    let close = socket
        .recv()
        .await
        .context("missing WebSocket close reply")??;
    ensure!(
        matches!(close, Message::Close(_)),
        "expected a WebSocket close reply"
    );
    eprintln!("WebSocket session after {cursor} closed");
    Ok(())
}

fn probe_events(request: &[u8]) -> Result<(u8, &'static str)> {
    match request {
        b"after 0" => Ok((0, "1 first\n2 second\n")),
        b"after 2" => Ok((2, "3 third\n")),
        _ => bail!("unexpected request"),
    }
}
