use crate::tls::TlsStream;
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use http::Uri;
use rustls::RootCertStore;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub struct WebSocketSession {
    socket: WebSocketStream<TlsStream>,
    pub(crate) welcome: Option<serde_json::Value>,
}

impl WebSocketSession {
    pub async fn connect(uri: &Uri, roots: &RootCertStore) -> Result<Self> {
        ensure!(
            uri.scheme_str() == Some("wss"),
            "WebSocket URL must use WSS"
        );
        let tls = TlsStream::connect(uri, roots).await?;
        let max = 2 * chat_core::v2::MAX_FRAME_BYTES;
        let config = WebSocketConfig::default()
            .max_message_size(Some(max))
            .max_frame_size(Some(max));
        let (socket, _) =
            tokio_tungstenite::client_async_with_config(uri.to_string(), tls, Some(config)).await?;
        Ok(Self {
            socket,
            welcome: None,
        })
    }
    pub async fn send_text(&mut self, text: &str) -> Result<()> {
        self.socket.send(Message::Text(text.into())).await?;
        Ok(())
    }
    pub async fn recv(&mut self) -> Result<Message> {
        let message = self.socket.next().await.context("WebSocket closed")??;
        if matches!(message, Message::Ping(_) | Message::Close(_)) {
            self.socket.flush().await?;
        }
        Ok(message)
    }
    pub async fn close(&mut self) -> Result<()> {
        self.socket.close(None).await?;
        Ok(())
    }
}
