use crate::tls::{TlsError, config};
use anyhow::{Result, ensure};
use http::Uri;
use rustls::RootCertStore;
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::JoinSet};
use web_transport_quinn::{Client, Session};
pub use web_transport_quinn::{RecvStream, SendStream};

pub struct WebTransportSession {
    session: Session,
    client: ClosingClient,
    pub(crate) welcome: Option<serde_json::Value>,
    control_send: Option<SendStream>,
    incoming: mpsc::Receiver<Result<Vec<u8>>>,
    outgoing: mpsc::Sender<Result<Vec<u8>>>,
    readers: JoinSet<()>,
}

// Close the endpoint even if the connect future is cancelled during HTTP/3
// establishment, before a WebTransportSession has been constructed.
struct ClosingClient(Client);

impl Drop for ClosingClient {
    fn drop(&mut self) {
        self.0.close(0u32.into(), b"closed");
    }
}

impl WebTransportSession {
    pub async fn connect(uri: &Uri, roots: &RootCertStore) -> Result<Self> {
        ensure!(
            uri.scheme_str() == Some("https"),
            "WebTransport URL must use HTTPS"
        );
        let mut crypto = config(roots)?;
        crypto.alpn_protocols = vec![web_transport_quinn::ALPN.as_bytes().to_vec()];
        let crypto = web_transport_quinn::crypto::QuicClientConfig::try_from(crypto)
            .map_err(|e| TlsError(e.into()))?;
        let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
        let mut transport = quinn::TransportConfig::default();
        transport.keep_alive_interval(Some(Duration::from_secs(15)));
        transport.max_idle_timeout(Some(Duration::from_secs(60).try_into()?));
        cfg.transport_config(Arc::new(transport));
        let client = ClosingClient(Client::from(cfg));
        // Infer the URL type from the library's public request field, since
        // the foundation does not directly depend on the url crate.
        fn parse_url<T: std::str::FromStr>(
            _: fn(&web_transport_quinn::proto::ConnectRequest) -> &T,
            text: &str,
        ) -> std::result::Result<T, T::Err> {
            text.parse()
        }
        let url = parse_url(|request| &request.url, &uri.to_string())?;
        let session = match client.0.connect(url).await {
            Ok(session) => session,
            Err(error) => {
                if is_tls_error(&error) {
                    return Err(TlsError(error.into()).into());
                }
                return Err(error.into());
            }
        };
        let (outgoing, incoming) = mpsc::channel(64);
        Ok(Self {
            session,
            client,
            welcome: None,
            control_send: None,
            incoming,
            outgoing,
            readers: JoinSet::new(),
        })
    }

    pub async fn open_bidi(&self) -> Result<(SendStream, RecvStream)> {
        Ok(self.session.open_bi().await?)
    }
    pub async fn send_framed(stream: &mut SendStream, payload: &[u8]) -> Result<()> {
        ensure!(
            !payload.is_empty() && payload.len() <= 2 * chat_core::v2::MAX_FRAME_BYTES,
            "invalid frame length"
        );
        stream
            .write_all(&(payload.len() as u32).to_be_bytes())
            .await?;
        stream.write_all(payload).await?;
        Ok(())
    }
    pub async fn recv_framed(stream: &mut RecvStream) -> Result<Vec<u8>> {
        let mut prefix = [0; 4];
        stream.read_exact(&mut prefix).await?;
        let len = u32::from_be_bytes(prefix) as usize;
        ensure!(
            len > 0 && len <= 2 * chat_core::v2::MAX_FRAME_BYTES,
            "invalid frame length"
        );
        let mut payload = vec![0; len];
        stream.read_exact(&mut payload).await?;
        Ok(payload)
    }
    pub(crate) async fn send_json(&mut self, value: &serde_json::Value) -> Result<()> {
        let payload = serde_json::to_vec(value)?;
        let hello = value["type"] == "hello";
        let status = value["type"] == "request_status";
        ensure!(
            hello == self.control_send.is_none(),
            "invalid WebTransport hello state"
        );
        while self.readers.try_join_next().is_some() {}
        ensure!(self.readers.len() < 65, "too many outstanding requests");
        let (mut send, mut recv) = self.open_bidi().await?;
        Self::send_framed(&mut send, &payload).await?;
        let outgoing = self.outgoing.clone();
        if hello {
            self.control_send = Some(send);
            self.readers.spawn(async move {
                loop {
                    let result = Self::recv_framed(&mut recv).await;
                    let failed = result.is_err();
                    if outgoing.send(result).await.is_err() || failed {
                        break;
                    }
                }
            });
        } else {
            send.finish()?;
            self.readers.spawn(async move {
                if status {
                    let result = async {
                        let mut payload = Self::recv_framed(&mut recv).await?;
                        loop {
                            let is_status = serde_json::from_slice::<serde_json::Value>(&payload)?
                                ["type"]
                                == "request_status";
                            let mut prefix = [0; 4];
                            let next = recv.read(&mut prefix[..1]).await?;
                            if next.is_none() {
                                let _ = outgoing.send(Ok(payload)).await;
                                return Ok(());
                            }
                            ensure!(is_status, "trailing request response data");
                            if outgoing.send(Ok(payload)).await.is_err() {
                                return Ok(());
                            }
                            recv.read_exact(&mut prefix[1..]).await?;
                            let len = u32::from_be_bytes(prefix) as usize;
                            ensure!(
                                len > 0 && len <= chat_core::v2::MAX_FRAME_BYTES,
                                "invalid frame length"
                            );
                            payload = vec![0; len];
                            recv.read_exact(&mut payload).await?;
                        }
                    }
                    .await;
                    if let Err(error) = result {
                        let _ = outgoing.send(Err(error)).await;
                    }
                    return;
                }
                let result = async {
                    let payload = Self::recv_framed(&mut recv).await?;
                    ensure!(
                        recv.read(&mut [0; 1]).await?.is_none(),
                        "trailing request response data"
                    );
                    Ok(payload)
                }
                .await;
                let _ = outgoing.send(result).await;
            });
        }
        Ok(())
    }
    pub(crate) async fn recv_json(&mut self) -> Result<serde_json::Value> {
        let payload = self
            .incoming
            .recv()
            .await
            .ok_or_else(|| anyhow::anyhow!("WebTransport closed"))??;
        Ok(serde_json::from_slice(&payload)?)
    }
    pub fn close(&mut self) {
        self.session.close(0, b"closed");
        self.client.0.close(0u32.into(), b"closed");
        self.incoming.close();
        self.readers.abort_all();
    }
}

impl Drop for WebTransportSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn is_tls_error(error: &web_transport_quinn::ClientError) -> bool {
    use web_transport_quinn::ClientError;
    match error {
        ClientError::Crypto(_) | ClientError::Rustls(_) | ClientError::UnsupportedCpu(_) => true,
        ClientError::Connection(quinn::ConnectionError::TransportError(error)) => {
            (0x100..0x200).contains(&u64::from(error.code))
                || error.reason.starts_with("TLS error:")
        }
        ClientError::Connection(quinn::ConnectionError::ConnectionClosed(error)) => {
            (0x100..0x200).contains(&u64::from(error.error_code))
        }
        _ => false,
    }
}
