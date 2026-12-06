use std::{env, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use tauri::{Url, WebviewUrl, WebviewWindowBuilder};
use tokio::time::timeout;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig, protocol::frame::coding::CloseCode},
};
use web_transport_quinn::{ClientBuilder, Session};

const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(1);
const EXCHANGE_DEADLINE: Duration = Duration::from_secs(5);

#[tauri::command]
async fn run_probe() -> Result<String, String> {
    probe().await.map_err(|error| format!("{error:#}"))
}

async fn probe() -> Result<String> {
    let fingerprint = env::var("PROBE_FINGERPRINT").context("PROBE_FINGERPRINT is required")?;
    ensure!(
        fingerprint.len() == 64 && fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "PROBE_FINGERPRINT must be a 64-character SHA-256 hex digest"
    );
    let hash = (0..fingerprint.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&fingerprint[index..index + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    let client = ClientBuilder::new().with_server_certificate_hashes(vec![hash])?;
    let url = Url::parse("https://127.0.0.1:4453/session")?;

    let mut transports = Vec::with_capacity(2);
    let mut try_webtransport = true;
    for (cursor, events) in [(0, "1 first\n2 second\n"), (2, "3 third\n")] {
        if try_webtransport {
            match timeout(HANDSHAKE_DEADLINE, client.connect(url.clone())).await {
                Ok(session) => {
                    let session = session.context("connect WebTransport")?;
                    timeout(
                        EXCHANGE_DEADLINE,
                        webtransport_exchange(session, cursor, events),
                    )
                    .await
                    .with_context(|| format!("WebTransport exchange after {cursor} timed out"))??;
                    transports.push("WebTransport");
                    continue;
                }
                Err(_) => {
                    eprintln!("WebTransport handshake timed out; using WebSocket");
                    try_webtransport = false;
                }
            }
        }
        timeout(EXCHANGE_DEADLINE, websocket_exchange(cursor, events))
            .await
            .with_context(|| format!("WebSocket exchange after {cursor} timed out"))??;
        transports.push("WebSocket");
    }
    Ok(format!(
        "PASS via {} (request, events 1–2, close, reconnect, event 3)",
        transports.join(" → ")
    ))
}

async fn webtransport_exchange(session: Session, cursor: u8, expected_events: &str) -> Result<()> {
    let (mut request, mut reply) = session.open_bi().await.context("open request stream")?;
    request
        .write_all(format!("after {cursor}").as_bytes())
        .await?;
    request.finish()?;
    ensure!(reply.read_to_end(16).await? == b"ok", "unexpected reply");

    let mut events = session.accept_uni().await.context("accept event stream")?;
    ensure!(
        events.read_to_end(64).await? == expected_events.as_bytes(),
        "unexpected events"
    );
    session.close(0, b"probe reconnect");
    session.closed().await;
    Ok(())
}

async fn websocket_exchange(cursor: u8, expected_events: &str) -> Result<()> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(64))
        .max_frame_size(Some(64));
    let (mut socket, _) = connect_async_with_config("ws://127.0.0.1:4453/ws", Some(config), false)
        .await
        .context("connect WebSocket")?;
    socket
        .send(Message::Text(format!("after {cursor}").into()))
        .await?;
    for expected in ["ok", expected_events] {
        let message = socket.next().await.context("missing WebSocket message")??;
        ensure!(
            matches!(message, Message::Text(text) if text.as_str() == expected),
            "unexpected WebSocket message"
        );
    }
    let close = socket
        .next()
        .await
        .context("missing WebSocket close frame")??;
    ensure!(
        matches!(close, Message::Close(Some(frame)) if frame.code == CloseCode::Normal),
        "unexpected WebSocket close frame"
    );
    socket.flush().await.context("reply to WebSocket close")
}

fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![run_probe])
        .setup(|app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Native WebTransport probe")
                .inner_size(720.0, 250.0)
                .on_document_title_changed(|_, title| eprintln!("Webview title: {title}"))
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
}
