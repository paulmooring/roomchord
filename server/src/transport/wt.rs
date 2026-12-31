use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::Result;
use axum::http::{StatusCode, header};
use chat_core::v2::{ErrorCode, MAX_FRAME_BYTES};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use web_transport_quinn::{RecvStream, SendStream, Session};

use crate::{
    cert_store::CertStore,
    chat::{
        Chat,
        v2::{self, Inbound},
    },
};

#[allow(deprecated)] // Decision 028 selects ring.
fn server_config(store: Arc<CertStore>) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_cert_resolver(store);
    tls.alpn_protocols = vec![web_transport_quinn::ALPN.as_bytes().to_vec()];
    tls.send_tls13_tickets = 0;
    Ok(quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)?,
    )))
}

pub fn bind(addr: SocketAddr, store: Arc<CertStore>) -> Result<quinn::Endpoint> {
    let mut config = server_config(store)?;
    let mut transport = quinn::TransportConfig::default();
    // HTTP/3 requires a control stream and permits two QPACK streams.
    // The CONNECT stream also occupies a bidirectional stream credit.
    transport
        .max_concurrent_uni_streams(3u32.into())
        .max_concurrent_bidi_streams(66u32.into())
        .stream_receive_window((512 * 1024u32).into())
        .receive_window((2 * 1024 * 1024u32).into())
        .send_window(2 * 1024 * 1024)
        .keep_alive_interval(Some(Duration::from_secs(15)))
        .max_idle_timeout(Some(Duration::from_secs(60).try_into()?));
    config.transport_config(Arc::new(transport));
    Ok(quinn::Endpoint::server(config, addr)?)
}

pub async fn serve(endpoint: quinn::Endpoint, chat: Chat) -> std::io::Result<()> {
    while let Some(incoming) = endpoint.accept().await {
        let Some(permit) = chat.admission.reserve(incoming.remote_address().ip()) else {
            incoming.refuse();
            continue;
        };
        let chat = chat.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_connection(incoming, chat, permit).await {
                tracing::debug!(%error, "WebTransport connection ended");
            }
        });
    }
    Ok(())
}

async fn handle_connection(
    incoming: quinn::Incoming,
    chat: Chat,
    permit: crate::admission::Permit,
) -> Result<()> {
    let session = tokio::time::timeout(Duration::from_secs(10), async {
        let conn = incoming.await?;
        let request = web_transport_quinn::Request::accept(conn).await?;
        let status = if request.url.path() != "/chat" {
            Some(StatusCode::NOT_FOUND)
        } else if request
            .headers
            .get_all(header::ORIGIN)
            .iter()
            .any(|origin| origin != chat.origin)
        {
            Some(StatusCode::FORBIDDEN)
        } else {
            None
        };
        if let Some(status) = status {
            request.reject(status).await?;
            return Ok::<_, anyhow::Error>(None);
        }
        Ok(Some(request.ok().await?))
    })
    .await??;
    let Some(session) = session else {
        return Ok(());
    };
    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(chat_core::v2::HELLO_TIMEOUT_SECS);
    let first = tokio::time::timeout_at(deadline, async {
        tokio::select! {
            result = session.accept_bi() => Ok::<_, anyhow::Error>(Some(result?)),
            result = session.accept_uni() => {
                result?;
                session.close(1, b"bad_request");
                Ok(None)
            }
        }
    })
    .await??;
    let Some((send, recv)) = first else {
        return Ok(());
    };
    if send.quic_id().index() != 1 {
        session.close(1, b"bad_request");
        return Ok(());
    }
    v2::dispatch_wt(&chat, Control::new(session, send, recv), permit, deadline).await
}

pub async fn write_frame(send: &mut SendStream, bytes: &[u8]) -> Result<()> {
    send.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    send.write_all(bytes).await?;
    Ok(())
}

async fn read_frame(recv: &mut RecvStream) -> Inbound {
    let mut prefix = [0; 4];
    let bad = Inbound::Error(ErrorCode::BadRequest, true, None);
    if recv.read_exact(&mut prefix).await.is_err() {
        return bad;
    }
    let len = u32::from_be_bytes(prefix) as usize;
    if len == 0 || len > 2 * MAX_FRAME_BYTES {
        return bad;
    }
    let mut bytes = vec![0; len];
    if recv.read_exact(&mut bytes).await.is_err() {
        return bad;
    }
    match std::str::from_utf8(&bytes) {
        Ok(text) => v2::decode(text),
        Err(_) => bad,
    }
}

type Reader = BoxFuture<'static, (SendStream, Inbound)>;

pub struct Control {
    session: Session,
    pub send: SendStream,
    recv: Option<RecvStream>,
    ready: Arc<std::sync::atomic::AtomicBool>,
    pub response: Option<SendStream>,
    incoming: tokio::sync::mpsc::Receiver<(SendStream, Inbound)>,
    failure: tokio::sync::watch::Sender<Option<ErrorCode>>,
    driver: Option<tokio::task::JoinHandle<()>>,
    monitor: Option<tokio::task::JoinHandle<()>>,
}

impl Control {
    fn new(session: Session, send: SendStream, recv: RecvStream) -> Self {
        let (outgoing, incoming) = tokio::sync::mpsc::channel(64);
        let mut control = Self {
            session,
            send,
            recv: Some(recv),
            ready: Default::default(),
            response: None,
            incoming,
            failure: tokio::sync::watch::channel(None).0,
            driver: None,
            monitor: None,
        };
        control.start_requests(outgoing);
        control
    }

    pub fn failure(&self) -> tokio::sync::watch::Receiver<Option<ErrorCode>> {
        let mut receiver = self.failure.subscribe();
        if receiver.borrow().is_some() {
            receiver.mark_changed();
        }
        receiver
    }

    pub fn welcome(&self) {
        self.ready.store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn monitor_control(&mut self) {
        let mut recv = self.recv.take().unwrap();
        let failure = self.failure.clone();
        self.monitor = Some(tokio::spawn(async move {
            if matches!(recv.read(&mut [0; 1]).await, Ok(Some(_))) {
                failure.send_replace(Some(ErrorCode::BadRequest));
            }
        }));
    }

    fn start_requests(&mut self, outgoing: tokio::sync::mpsc::Sender<(SendStream, Inbound)>) {
        let session = self.session.clone();
        let ready = self.ready.clone();
        let failure = self.failure.clone();
        self.driver = Some(tokio::spawn(async move {
            let mut readers: FuturesUnordered<Reader> = FuturesUnordered::new();
            let reason = loop {
                tokio::select! {
                    result = session.accept_uni() => {
                        if result.is_err() { break None; }
                        break Some(ErrorCode::BadRequest);
                    }
                    result = session.accept_bi(), if readers.len() < 64 => {
                        let Ok((send, mut recv)) = result else { break None; };
                        let welcomed = ready.load(std::sync::atomic::Ordering::Acquire);
                        readers.push(Box::pin(async move {
                            let mut frame = read_frame(&mut recv).await;
                            if !matches!(frame, Inbound::Error(_, true, _)) && !matches!(recv.read(&mut [0; 1]).await, Ok(None)) {
                                frame = Inbound::Error(ErrorCode::BadRequest, true, None);
                            }
                            if !welcomed && let Inbound::Json(value) = frame {
                                frame = Inbound::Error(ErrorCode::NotReady, false, v2::request_id(&value));
                            }
                            (send, frame)
                        }));
                    }
                    Some((send, frame)) = readers.next(), if !readers.is_empty() => {
                        if let Inbound::Error(code, true, _) = frame {
                            break Some(code);
                        }
                        if ready.load(std::sync::atomic::Ordering::Acquire) {
                            if outgoing.try_send((send, frame)).is_err() { break Some(ErrorCode::SlowConsumer); }
                        } else {
                            let (code, id) = match frame {
                                Inbound::Error(code, _, id) => (code, id),
                                Inbound::Json(value) => (ErrorCode::NotReady, v2::request_id(&value)),
                                Inbound::Closed => break None,
                            };
                            let response = v2::error(code, id);
                            let bytes = serde_json::to_vec(&response).unwrap();
                            let mut writer = RequestWriter::new(send);
                            if !matches!(tokio::time::timeout(Duration::from_secs(2), writer.write(&bytes)).await, Ok(Ok(()))) {
                                break Some(ErrorCode::SlowConsumer);
                            }
                        }
                    }
                }
            };
            failure.send_replace(reason);
        }));
    }

    pub async fn receive(&mut self) -> Inbound {
        if let Some(recv) = &mut self.recv {
            return read_frame(recv).await;
        }
        match self.incoming.recv().await {
            Some((send, frame)) => {
                self.response = Some(send);
                frame
            }
            None => Inbound::Closed,
        }
    }

    pub async fn close(&mut self, code: ErrorCode, pending: bool) {
        if let Some(monitor) = self.monitor.take() {
            monitor.abort();
            let _ = monitor.await;
        }
        if let Some(driver) = self.driver.take() {
            driver.abort();
            let _ = driver.await;
        }
        self.response.take();
        self.incoming.close();
        while self.incoming.try_recv().is_ok() {}
        let message = v2::error(code, None);
        if !pending && let Ok(bytes) = serde_json::to_vec(&message) {
            let _ = tokio::time::timeout(
                Duration::from_millis(50),
                write_frame(&mut self.send, &bytes),
            )
            .await;
        }
        if pending {
            let _ = self.send.reset(1);
        }
        let reason = serde_json::to_value(code).unwrap();
        self.session
            .close(1, reason.as_str().unwrap_or("internal").as_bytes());
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        if let Some(monitor) = &self.monitor {
            monitor.abort();
        }
        if let Some(driver) = &self.driver {
            driver.abort();
        }
        self.session.close(0, b"closed");
    }
}

// Quinn implicitly finishes a dropped send stream. Reset an interrupted
// response so cancellation cannot finish a partial private frame.
pub struct RequestWriter {
    send: SendStream,
    finished: bool,
}

impl RequestWriter {
    pub fn new(send: SendStream) -> Self {
        Self {
            send,
            finished: false,
        }
    }

    pub async fn write_batch(&mut self, frames: &[Vec<u8>]) -> Result<()> {
        for bytes in frames {
            write_frame(&mut self.send, bytes).await?;
        }
        self.send.finish()?;
        self.finished = true;
        Ok(())
    }

    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        write_frame(&mut self.send, bytes).await?;
        self.send.finish()?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for RequestWriter {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.send.reset(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::json;

    async fn fixture(
        per_ip: u32,
    ) -> (
        web_transport_quinn::Client,
        SocketAddr,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ) {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let store = Arc::new(CertStore::new(None));
        store
            .load_pem(
                cert.cert.pem().as_bytes(),
                cert.signing_key.serialize_pem().as_bytes(),
            )
            .unwrap();
        let endpoint = bind("127.0.0.1:0".parse().unwrap(), store).unwrap();
        let address = endpoint.local_addr().unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/test")
            .unwrap();
        let chat = Chat::new(
            pool.clone(),
            HeaderValue::from_static("https://localhost"),
            crate::auth::Auth::new(pool.clone(), 1, 1, 100),
            crate::revocation::Revocation::new(pool),
            Arc::new(crate::throttle::DirectLookupLimiter::new()),
        )
        .with_admission(per_ip, 4096, false);
        let client = web_transport_quinn::ClientBuilder::new()
            .with_server_certificates(vec![cert.cert.der().clone()])
            .unwrap();
        (client, address, tokio::spawn(serve(endpoint, chat)))
    }

    #[tokio::test]
    async fn live_listener_framing_and_path() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (client, address, task) = fixture(32).await;
            let bad_url: url::Url = format!("https://127.0.0.1:{}/wrong", address.port())
                .parse()
                .unwrap();
            assert!(matches!(client.connect(bad_url).await, Err(web_transport_quinn::ClientError::HttpError(web_transport_quinn::ConnectError::ErrorStatus(response))) if response.status == StatusCode::NOT_FOUND));
            let url: url::Url = format!("https://127.0.0.1:{}/chat", address.port())
                .parse()
                .unwrap();
            let request = web_transport_quinn::proto::ConnectRequest::new(url.clone())
                .with_header(header::ORIGIN, HeaderValue::from_static("https://wrong.example"));
            assert!(matches!(client.connect(request).await, Err(web_transport_quinn::ClientError::HttpError(web_transport_quinn::ConnectError::ErrorStatus(response))) if response.status == StatusCode::FORBIDDEN));
            let session = client.connect(url).await.unwrap();
            let (mut send, mut recv) = session.open_bi().await.unwrap();
            let value =
                serde_json::to_vec(&json!({"type":"ping","request_id":uuid::Uuid::now_v7()}))
                    .unwrap();
            for byte in (value.len() as u32).to_be_bytes() {
                send.write_all(&[byte]).await.unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            send.write_all(&value).await.unwrap();
            let mut prefix = [0; 4];
            recv.read_exact(&mut prefix).await.unwrap();
            let mut bytes = vec![0; u32::from_be_bytes(prefix) as usize];
            recv.read_exact(&mut bytes).await.unwrap();
            let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(response["code"], "not_ready");
            let hello =
                serde_json::to_vec(&json!({"type":"hello","versions":[2],"ticket":"invalid","client":{"name":"test","version":"1"}}))
                    .unwrap();
            write_frame(&mut send, &hello).await.unwrap();
            recv.read_exact(&mut prefix).await.unwrap();
            let mut bytes = vec![0; u32::from_be_bytes(prefix) as usize];
            recv.read_exact(&mut bytes).await.unwrap();
            let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(response["code"], "invalid_ticket");
            task.abort();
        })
        .await
        .unwrap();
    }

    async fn response(recv: &mut RecvStream) -> serde_json::Value {
        let mut prefix = [0; 4];
        recv.read_exact(&mut prefix).await.unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(prefix) as usize];
        recv.read_exact(&mut bytes).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn live_frame_boundaries() {
        tokio::time::timeout(Duration::from_secs(15), async {
            let (client, address, task) = fixture(32).await;
            let url: url::Url = format!("https://127.0.0.1:{}/chat", address.port())
                .parse()
                .unwrap();
            let session = client.connect(url.clone()).await.unwrap();
            let (mut send, mut recv) = session.open_bi().await.unwrap();
            let id = uuid::Uuid::now_v7();
            for (size, code) in [
                (MAX_FRAME_BYTES, "not_ready"),
                (MAX_FRAME_BYTES + 1, "message_too_large"),
                (2 * MAX_FRAME_BYTES, "message_too_large"),
            ] {
                let mut bytes =
                    serde_json::to_vec(&json!({"type":"ping","request_id":id})).unwrap();
                bytes.resize(size, b' ');
                write_frame(&mut send, &bytes).await.unwrap();
                let message = response(&mut recv).await;
                assert_eq!(message["code"], code);
                assert_eq!(message["request_id"], id.to_string());
            }
            send.write_all(&((2 * MAX_FRAME_BYTES + 1) as u32).to_be_bytes())
                .await
                .unwrap();
            assert_eq!(response(&mut recv).await["code"], "bad_request");
            let mut oversized_array = b"[]".to_vec();
            oversized_array.resize(MAX_FRAME_BYTES + 1, b' ');
            let mut oversized_frame = ((MAX_FRAME_BYTES + 1) as u32).to_be_bytes().to_vec();
            oversized_frame.extend(oversized_array);
            for bytes in [
                vec![0, 0, 0, 0],
                vec![0, 0, 0, 1, b'!'],
                vec![0, 0, 0, 1, 0xff],
                vec![0, 0, 0, 4, b'{'],
                oversized_frame,
            ] {
                let session = client.connect(url.clone()).await.unwrap();
                let (mut send, mut recv) = session.open_bi().await.unwrap();
                send.write_all(&bytes).await.unwrap();
                send.finish().unwrap();
                assert_eq!(response(&mut recv).await["code"], "bad_request");
            }
            task.abort();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn live_admission_and_stream_capacity() {
        tokio::time::timeout(Duration::from_secs(15), async {
            let (client, address, task) = fixture(1).await;
            let url: url::Url = format!("https://127.0.0.1:{}/chat", address.port())
                .parse()
                .unwrap();
            let session = client.connect(url.clone()).await.unwrap();
            assert!(client.connect(url.clone()).await.is_err());
            let (mut control, mut control_recv) = session.open_bi().await.unwrap();
            let ping =
                serde_json::to_vec(&json!({"type":"ping","request_id":uuid::Uuid::now_v7()}))
                    .unwrap();
            write_frame(&mut control, &ping).await.unwrap();
            assert_eq!(response(&mut control_recv).await["code"], "not_ready");
            let mut streams = Vec::new();
            for _ in 0..64 {
                streams.push(session.open_bi().await.unwrap());
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(100), session.open_bi())
                    .await
                    .is_err()
            );
            // Quinn batches MAX_STREAMS updates until more than 1/8 of
            // the advertised stream window has been reclaimed.
            for _ in 0..10 {
                let (mut send, mut recv) = streams.pop().unwrap();
                write_frame(&mut send, &ping).await.unwrap();
                send.finish().unwrap();
                assert_eq!(response(&mut recv).await["code"], "not_ready");
                assert!(recv.read(&mut [0; 1]).await.unwrap().is_none());
            }
            let _recovered = session.open_bi().await.unwrap();
            session.close(0, b"done");
            let recovered = loop {
                match client.connect(url.clone()).await {
                    Ok(session) => break session,
                    Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            };
            recovered.close(0, b"done");
            task.abort();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn live_rejects_application_uni_and_trailing_request() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (client, address, task) = fixture(32).await;
            let url: url::Url = format!("https://127.0.0.1:{}/chat", address.port())
                .parse()
                .unwrap();
            for uni in [false, true] {
                let session = client.connect(url.clone()).await.unwrap();
                let (mut control, mut control_recv) = session.open_bi().await.unwrap();
                let ping =
                    serde_json::to_vec(&json!({"type":"ping","request_id":uuid::Uuid::now_v7()}))
                        .unwrap();
                write_frame(&mut control, &ping).await.unwrap();
                assert_eq!(response(&mut control_recv).await["code"], "not_ready");
                if uni {
                    let mut stream = session.open_uni().await.unwrap();
                    stream.write_all(b"forbidden").await.unwrap();
                    stream.finish().unwrap();
                } else {
                    let (mut stream, _recv) = session.open_bi().await.unwrap();
                    write_frame(&mut stream, &ping).await.unwrap();
                    stream.write_all(b"trailing").await.unwrap();
                    stream.finish().unwrap();
                }
                assert_eq!(response(&mut control_recv).await["code"], "bad_request");
            }
            task.abort();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn live_quic_write_stalls_close_session() {
        tokio::time::timeout(Duration::from_secs(12), async {
            let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let store = Arc::new(CertStore::new(None));
            store.load_pem(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
            let endpoint = bind("127.0.0.1:0".parse().unwrap(), store).unwrap();
            let url: url::Url = format!("https://127.0.0.1:{}/chat", endpoint.local_addr().unwrap().port()).parse().unwrap();
            let mut server = web_transport_quinn::Server::new(endpoint);
            let mut transport = quinn::TransportConfig::default();
            transport.stream_receive_window(1024u32.into());
            let client = web_transport_quinn::ClientBuilder::new().with_transport_config(transport)
                .with_server_certificates(vec![cert.cert.der().clone()]).unwrap();
            for control_stall in [true, false] {
                let (client_session, server_session) = tokio::join!(
                    client.connect(url.clone()),
                    async { server.accept().await.unwrap().ok().await.unwrap() }
                );
                let client_session = client_session.unwrap();
                let ((_send, _recv), (send, recv)) = tokio::join!(
                    async { client_session.open_bi().await.unwrap() },
                    async { server_session.accept_bi().await.unwrap() }
                );
                let mut control = Control::new(server_session, send, recv);
                control.monitor_control();
                control.welcome();
                let bytes = vec![b'x'; MAX_FRAME_BYTES];
                if control_stall {
                    assert!(tokio::time::timeout(Duration::from_secs(2), write_frame(&mut control.send, &bytes)).await.is_err());
                } else {
                    let (mut send, _recv) = client_session.open_bi().await.unwrap();
                    write_frame(&mut send, br#"{"type":"ping"}"#).await.unwrap();
                    send.finish().unwrap();
                    assert!(matches!(control.receive().await, Inbound::Json(_)));
                    let mut writer = RequestWriter::new(control.response.take().unwrap());
                    assert!(tokio::time::timeout(Duration::from_secs(2), writer.write(&bytes)).await.is_err());
                    drop(writer);
                }
                control.close(ErrorCode::SlowConsumer, control_stall).await;
                let reason = tokio::time::timeout(Duration::from_secs(2), client_session.closed()).await.unwrap();
                assert!(matches!(reason, web_transport_quinn::SessionError::WebTransportError(web_transport_quinn::WebTransportError::Closed(_, ref reason)) if reason == "slow_consumer"));
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn zero_quic_uni_credit_prevents_http3_settings() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let store = Arc::new(CertStore::new(None));
            store
                .load_pem(
                    cert.cert.pem().as_bytes(),
                    cert.signing_key.serialize_pem().as_bytes(),
                )
                .unwrap();
            let mut config = server_config(store).unwrap();
            let mut transport = quinn::TransportConfig::default();
            transport.max_concurrent_uni_streams(0u32.into());
            config.transport_config(Arc::new(transport));
            let endpoint = quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
            let client = web_transport_quinn::ClientBuilder::new()
                .with_server_certificates(vec![cert.cert.der().clone()])
                .unwrap();
            let url: url::Url = format!(
                "https://127.0.0.1:{}/chat",
                endpoint.local_addr().unwrap().port()
            )
            .parse()
            .unwrap();
            let (client_result, server_result) = tokio::join!(
                tokio::time::timeout(Duration::from_secs(1), client.connect(url)),
                async {
                    // TLS succeeds; the HTTP/3 SETTINGS exchange cannot complete.
                    let connection = endpoint.accept().await.unwrap().await.unwrap();
                    tokio::time::timeout(
                        Duration::from_millis(500),
                        web_transport_quinn::Request::accept(connection),
                    )
                    .await
                }
            );
            assert!(server_result.is_err());
            // Dropping the timed-out server handshake can close the client early.
            assert!(!matches!(client_result, Ok(Ok(_))));
        })
        .await
        .unwrap();
    }
}
