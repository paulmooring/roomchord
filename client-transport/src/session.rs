use crate::{websocket::WebSocketSession, webtransport::WebTransportSession};
use anyhow::{Result, bail};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

pub enum TransportSession {
    WebTransport(Box<WebTransportSession>),
    WebSocket(Box<WebSocketSession>),
}

impl TransportSession {
    pub async fn send_json(&mut self, value: &Value) -> Result<()> {
        match self {
            Self::WebTransport(session) => session.send_json(value).await,
            Self::WebSocket(session) => session.send_text(&serde_json::to_string(value)?).await,
        }
    }
    pub async fn recv_json(&mut self) -> Result<Value> {
        match self {
            Self::WebTransport(session) => {
                if let Some(welcome) = session.welcome.take() {
                    return Ok(welcome);
                }
                session.recv_json().await
            }
            Self::WebSocket(session) => {
                if let Some(welcome) = session.welcome.take() {
                    return Ok(welcome);
                }
                loop {
                    match session.recv().await? {
                        Message::Text(text) => return Ok(serde_json::from_str(&text)?),
                        Message::Ping(_) | Message::Pong(_) => {}
                        Message::Close(_) => bail!("WebSocket closed"),
                        _ => bail!("unexpected WebSocket message"),
                    }
                }
            }
        }
    }
    pub async fn close(&mut self) -> Result<()> {
        match self {
            Self::WebTransport(session) => {
                session.close();
                Ok(())
            }
            Self::WebSocket(session) => session.close().await,
        }
    }
}
