#![allow(dead_code)]
use super::*;
use axum::http::HeaderValue;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message as Frame,
};
pub(super) type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) fn chat(pool: PgPool) -> Chat {
    Chat::new(
        pool.clone(),
        HeaderValue::from_static("http://localhost"),
        Auth::new(pool.clone(), 1, 1, 100),
        Revocation::new(pool),
        Arc::new(crate::throttle::DirectLookupLimiter::new()),
    )
}

pub(super) async fn connect(chat: Chat) -> Client {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/chat", axum::routing::get(super::upgrade))
        .with_state(chat);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    connect_async(format!("ws://{address}/chat"))
        .await
        .unwrap()
        .0
}

#[allow(deprecated)]
pub(super) async fn connect_tls(
    chat: Chat,
) -> WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    use axum::serve::ListenerExt;
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let store = Arc::new(crate::cert_store::CertStore::new(None));
    store
        .load_pem(
            cert.cert.pem().as_bytes(),
            cert.signing_key.serialize_pem().as_bytes(),
        )
        .unwrap();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let listener = crate::listener::TlsListener::new(tcp, store).unwrap();
    let app = axum::Router::new()
        .route("/chat", axum::routing::get(super::upgrade))
        .with_state(chat);
    tokio::spawn(async move {
        axum::serve(
            listener.tap_io(|_| {}),
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(
            "localhost".try_into().unwrap(),
            tokio::net::TcpStream::connect(addr).await.unwrap(),
        )
        .await
        .unwrap();
    tokio_tungstenite::client_async("wss://localhost/chat", tls)
        .await
        .unwrap()
        .0
}

pub(super) async fn send<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    client: &mut WebSocketStream<S>,
    value: Value,
) {
    client
        .send(Frame::Text(value.to_string().into()))
        .await
        .unwrap();
}

pub(super) async fn response<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    client: &mut WebSocketStream<S>,
) -> Value {
    let frame = client.next().await.unwrap().unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

pub(super) async fn expect_close(client: &mut Client, code: &str) {
    let value = response(client).await;
    assert_eq!(value["type"], "error");
    assert_eq!(value["code"], code);
    assert!(value.get("request_id").is_none());
    assert!(matches!(client.next().await, Some(Ok(Frame::Close(_)))));
}

pub(super) fn hello(ticket: &str, version: u32) -> Value {
    json!({"type":"hello","versions":[version],"ticket":ticket,"client":{"name":"test","version":"1"},"future":true})
}

pub(super) async fn wt_open(
    chat: Chat,
    ticket: &str,
    window: u32,
) -> (
    web_transport_quinn::Session,
    web_transport_quinn::SendStream,
    web_transport_quinn::RecvStream,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let store = Arc::new(crate::cert_store::CertStore::new(None));
    store
        .load_pem(
            cert.cert.pem().as_bytes(),
            cert.signing_key.serialize_pem().as_bytes(),
        )
        .unwrap();
    let endpoint = crate::transport::wt::bind("127.0.0.1:0".parse().unwrap(), store).unwrap();
    let address = endpoint.local_addr().unwrap();
    let task = tokio::spawn(crate::transport::wt::serve(endpoint, chat));
    let mut transport = quinn::TransportConfig::default();
    transport.stream_receive_window(window.into());
    let client = web_transport_quinn::ClientBuilder::new()
        .with_transport_config(transport)
        .with_server_certificates(vec![cert.cert.der().clone()])
        .unwrap();
    let url: url::Url = format!("https://127.0.0.1:{}/chat", address.port())
        .parse()
        .unwrap();
    let session = client.connect(url).await.unwrap();
    let (mut send, recv) = session.open_bi().await.unwrap();
    crate::transport::wt::write_frame(&mut send, &serde_json::to_vec(&hello(ticket, 2)).unwrap())
        .await
        .unwrap();
    (session, send, recv, task)
}

pub(super) enum Slice2Client {
    Wss(Box<WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>>),
    Wt(Box<Slice2Wt>),
}

pub(super) struct Slice2Wt {
    pub(super) session: web_transport_quinn::Session,
    pub(super) control: web_transport_quinn::RecvStream,
    pub(super) _send: web_transport_quinn::SendStream,
    pub(super) task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Slice2Client {
    pub(super) async fn connect(chat: Chat, ticket: &str, wt: bool) -> Self {
        let mut client = if wt {
            let (session, send, control, task) = wt_open(chat, ticket, 512 * 1024).await;
            Self::Wt(Box::new(Slice2Wt {
                session,
                control,
                _send: send,
                task,
            }))
        } else {
            let mut client = connect_tls(chat).await;
            send(&mut client, hello(ticket, 2)).await;
            Self::Wss(Box::new(client))
        };
        assert_eq!(client.next().await["type"], "welcome");
        client
    }

    pub(super) async fn next(&mut self) -> Value {
        match self {
            Self::Wss(client) => timeout(Duration::from_secs(10), response(client))
                .await
                .unwrap(),
            Self::Wt(client) => wt_response(&mut client.control).await,
        }
    }

    pub(super) async fn finish_snapshot(&mut self) {
        loop {
            if self.next().await["type"] == "snapshot_end" {
                break;
            }
        }
    }

    pub(super) async fn request(
        &mut self,
        request: Value,
    ) -> Option<web_transport_quinn::RecvStream> {
        match self {
            Self::Wss(client) => {
                send(client.as_mut(), request).await;
                None
            }
            Self::Wt(client) => Some(wt_request(&client.session, request).await),
        }
    }
}

impl Drop for Slice2Client {
    fn drop(&mut self) {
        if let Self::Wt(client) = self {
            client.task.abort();
        }
    }
}

pub(super) async fn wt_connect(
    chat: Chat,
    ticket: &str,
    window: u32,
) -> (
    web_transport_quinn::Session,
    web_transport_quinn::SendStream,
    web_transport_quinn::RecvStream,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (session, send, mut recv, task) = wt_open(chat, ticket, window).await;
    assert_eq!(wt_response(&mut recv).await["type"], "welcome");
    assert_eq!(wt_response(&mut recv).await["type"], "snapshot_begin");
    loop {
        let frame = wt_response(&mut recv).await;
        if frame["type"] == "snapshot_end" {
            break;
        }
        assert_eq!(frame["type"], "snapshot_chunk");
    }
    (session, send, recv, task)
}

pub(super) async fn wt_response(recv: &mut web_transport_quinn::RecvStream) -> Value {
    timeout(Duration::from_secs(5), async {
        let mut prefix = [0; 4];
        recv.read_exact(&mut prefix).await.unwrap();
        let len = u32::from_be_bytes(prefix) as usize;
        assert!(len <= chat_core::v2::MAX_FRAME_BYTES);
        let mut bytes = vec![0; len];
        recv.read_exact(&mut bytes).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    })
    .await
    .unwrap()
}

pub(super) async fn wt_request(
    session: &web_transport_quinn::Session,
    value: Value,
) -> web_transport_quinn::RecvStream {
    let (mut send, recv) = session.open_bi().await.unwrap();
    crate::transport::wt::write_frame(&mut send, &serde_json::to_vec(&value).unwrap())
        .await
        .unwrap();
    send.finish().unwrap();
    recv
}

pub(super) async fn wt_ticket(chat: &Chat, account: Uuid, seconds: i64) -> (Uuid, String) {
    let session = Uuid::now_v7();
    sqlx::query("INSERT INTO sessions (id, account_id, token_hash, device_label, expires_at) VALUES ($1, $2, $3, 'Test', now() + $4 * interval '1 second')")
        .bind(session).bind(account).bind(session.as_bytes().repeat(2)).bind(seconds)
        .execute(&chat.pool).await.unwrap();
    (session, chat.auth.issue_ticket(session, account).0)
}

pub(super) async fn mutation_reply(client: &mut Slice2Client, request: Value) -> Value {
    let id = request["request_id"].clone();
    if let Some(mut stream) = client.request(request).await {
        return wt_response(&mut stream).await;
    }
    loop {
        let frame = client.next().await;
        if frame["request_id"] == id {
            return frame;
        }
    }
}

pub(super) async fn activate_fixture_owner(pool: &PgPool, scope: Uuid, owner: Uuid) {
    sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
        .bind(scope)
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind='owner'")
        .bind(scope).bind(owner).execute(pool).await.unwrap();
}
