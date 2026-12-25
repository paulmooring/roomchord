use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::{
    Router,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    serve::{Listener, ListenerExt},
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tower_http::services::{ServeDir, ServeFile};

use crate::{
    cert_store::CertStore,
    config::{Config, TransportMode},
};

pub struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
    pending: JoinSet<Option<(TlsStream<TcpStream>, SocketAddr)>>,
}

impl TlsListener {
    #[allow(deprecated)] // Decision 028 uses the ring provider.
    pub fn new(tcp: TcpListener, store: Arc<CertStore>) -> Result<Self> {
        let mut settings = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(store);
        settings.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        settings.send_tls13_tickets = 0;
        settings.alpn_protocols =
            vec![b"acme-tls/1".to_vec(), b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            tcp,
            acceptor: TlsAcceptor::from(Arc::new(settings)),
            pending: JoinSet::new(),
        })
    }
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                (socket, peer) = Listener::accept(&mut self.tcp), if self.pending.len() < 256 => {
                    let acceptor = self.acceptor.clone();
                    self.pending.spawn(async move {
                        let stream = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(socket)).await.ok()?.ok()?;
                        if stream.get_ref().1.alpn_protocol() == Some(b"acme-tls/1") {
                            return None;
                        }
                        Some((stream, peer))
                    });
                }
                Some(result) = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Ok(Some(connection)) = result {
                        return connection;
                    }
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}

pub fn routes(mut app: Router, config: &Config) -> Result<Router> {
    app = app
        .route("/api", axum::routing::any(not_found))
        .route("/api/{*path}", axum::routing::any(not_found));
    if let Some(dir) = &config.web_dist_dir {
        let files = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
        app = app
            .fallback_service(files)
            .layer(middleware::from_fn(static_headers));
    }
    if config.transport_mode.direct_tls() {
        let port = url::Url::parse(&config.chat_origin)?.port().unwrap_or(443);
        let alt = HeaderValue::from_str(&format!("h3=\":{port}\"; ma=86400"))?;
        app = app.layer(middleware::from_fn(move |request: Request, next: Next| {
            let alt = alt.clone();
            async move {
                let mut response = next.run(request).await;
                response.headers_mut().insert(
                    header::STRICT_TRANSPORT_SECURITY,
                    HeaderValue::from_static("max-age=31536000; includeSubDomains"),
                );
                response.headers_mut().insert(header::ALT_SVC, alt);
                response
            }
        }));
    }
    Ok(app)
}

async fn not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({"code":"not_found","message":"not found","retryable":false})),
    )
}

async fn static_headers(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let mut response = next.run(request).await;
    let successful = response.status().is_success();
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if successful
        && path.starts_with("/assets/")
        && !headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
    {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    } else if headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
    {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    response
}

fn redirect_app(origin: String) -> Router {
    Router::new().fallback(move |request: Request| {
        let location = format!(
            "{}{}",
            origin,
            request.uri().path_and_query().map_or("/", |v| v.as_str())
        );
        async move {
            (
                StatusCode::PERMANENT_REDIRECT,
                [(header::LOCATION, location)],
            )
        }
    })
}

pub async fn serve(
    app: Router,
    config: Config,
    tcp: TcpListener,
    acme_store: Option<Arc<CertStore>>,
    chat: crate::chat::Chat,
) -> Result<()> {
    let app = routes(app, &config)?.into_make_service_with_connect_info::<SocketAddr>();
    let mut tasks = FuturesUnordered::new();
    if let Some(address) = config.http_redirect_addr {
        let redirect = TcpListener::bind(address)
            .await
            .context("bind HTTP redirect listener")?;
        let origin = config.chat_origin.clone();
        tasks.push(tokio::spawn(async move {
            axum::serve(redirect, redirect_app(origin)).await
        }));
    }
    tracing::info!(address = %tcp.local_addr()?, "TCP server listening");
    match config.transport_mode {
        TransportMode::LoopbackDev | TransportMode::TrustedProxy => {
            tasks.push(tokio::spawn(async move { axum::serve(tcp, app).await }));
        }
        TransportMode::StaticTls {
            cert_path,
            key_path,
        } => {
            let store = Arc::new(CertStore::new(None));
            store.reload_pem(&cert_path, &key_path)?;
            #[cfg(unix)]
            {
                let mut hangup =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
                let store = store.clone();
                tokio::spawn(async move {
                    while hangup.recv().await.is_some() {
                        if let Err(error) = store.reload_pem(&cert_path, &key_path) {
                            tracing::warn!(%error, "TLS certificate reload failed");
                        }
                    }
                });
            }
            let endpoint = crate::transport::wt::bind(tcp.local_addr()?, store.clone())?;
            tasks.push(tokio::spawn(crate::transport::wt::serve(endpoint, chat)));
            let listener = TlsListener::new(tcp, store)?;
            tasks.push(tokio::spawn(async move {
                axum::serve(listener.tap_io(|_| {}), app).await
            }));
        }
        TransportMode::Acme { .. } => {
            let store = acme_store.context("missing ACME certificate store")?;
            let endpoint = crate::transport::wt::bind(tcp.local_addr()?, store.clone())?;
            tasks.push(tokio::spawn(crate::transport::wt::serve(endpoint, chat)));
            let listener = TlsListener::new(tcp, store)?;
            tasks.push(tokio::spawn(async move {
                axum::serve(listener.tap_io(|_| {}), app).await
            }));
        }
    }
    tasks
        .next()
        .await
        .context("no listener tasks")??
        .context("serve HTTP")
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::{BodyExt, Empty};
    use hyper::{Request as HttpRequest, body::Bytes};
    use hyper_util::rt::{TokioExecutor, TokioIo};

    #[tokio::test]
    async fn routing_and_redirect() {
        use axum::body::Body;
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<html>app</html>").unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("assets/app.js"), "script").unwrap();
        let config = Config {
            database_url: String::new(),
            chat_origin: "https://example.com:8443".into(),
            max_concurrent_hashes: 1,
            max_hash_waiters: 1,
            throttle_capacity: 1,
            trusted_proxy: false,
            transport_mode: TransportMode::StaticTls {
                cert_path: "cert".into(),
                key_path: "key".into(),
            },
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            http_redirect_addr: None,
            web_dist_dir: Some(dir.path().into()),
            transport_max_pre_auth_per_ip: 32,
            transport_max_connections: 4096,
        };
        let app = routes(
            Router::new()
                .route(
                    "/health",
                    axum::routing::get(|| async { StatusCode::NO_CONTENT }),
                )
                .route("/api/v1/known", axum::routing::get(|| async { "known" })),
            &config,
        )
        .unwrap();
        for (path, status, body, cache) in [
            ("/health", StatusCode::NO_CONTENT, "", None),
            ("/api/v1/known", StatusCode::OK, "known", None),
            ("/api/v1/unknown", StatusCode::NOT_FOUND, "not_found", None),
            (
                "/app/settings",
                StatusCode::OK,
                "<html>app</html>",
                Some("no-cache"),
            ),
            (
                "/assets/app.js",
                StatusCode::OK,
                "script",
                Some("public, max-age=31536000, immutable"),
            ),
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(
                response.headers()[header::STRICT_TRANSPORT_SECURITY],
                "max-age=31536000; includeSubDomains"
            );
            assert_eq!(
                response.headers()[header::ALT_SVC],
                "h3=\":8443\"; ma=86400"
            );
            assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
            assert_eq!(
                response
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .map(|v| v.to_str().unwrap()),
                cache
            );
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            assert!(String::from_utf8_lossy(&bytes).contains(body));
        }
        let response = redirect_app(config.chat_origin)
            .oneshot(
                Request::builder()
                    .uri("/a%20b?q=x%26y")
                    .header(header::HOST, "evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            response.headers()[header::LOCATION],
            "https://example.com:8443/a%20b?q=x%26y"
        );
    }

    #[tokio::test]
    async fn plaintext_modes_leave_udp_unbound() {
        for mode in [TransportMode::LoopbackDev, TransportMode::TrustedProxy] {
            let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = tcp.local_addr().unwrap();
            // A pre-existing UDP socket must not prevent plaintext startup.
            let _udp = std::net::UdpSocket::bind(address).unwrap();
            let proxy = matches!(mode, TransportMode::TrustedProxy);
            let config = Config {
                database_url: String::new(),
                chat_origin: "http://localhost".into(),
                max_concurrent_hashes: 1,
                max_hash_waiters: 1,
                throttle_capacity: 1,
                trusted_proxy: proxy,
                transport_mode: mode,
                listen_addr: address,
                http_redirect_addr: None,
                web_dist_dir: None,
                transport_max_pre_auth_per_ip: 32,
                transport_max_connections: 4096,
            };
            let pool = sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://localhost/test")
                .unwrap();
            let chat = crate::chat::Chat::new(
                pool.clone(),
                HeaderValue::from_static("http://localhost"),
                crate::auth::Auth::new(pool.clone(), 1, 1, 100),
                crate::revocation::Revocation::new(pool),
            );
            let task = tokio::spawn(serve(
                Router::new().route("/health", axum::routing::get(|| async { "ok" })),
                config,
                tcp,
                None,
                chat,
            ));
            let stream = TcpStream::connect(address).await.unwrap();
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream))
                    .await
                    .unwrap();
            let connection = tokio::spawn(connection);
            let response = sender
                .send_request(
                    HttpRequest::builder()
                        .uri("/health")
                        .body(Empty::<Bytes>::new())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(!task.is_finished());
            connection.abort();
            task.abort();
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    #[allow(deprecated)]
    async fn https_cookie_and_authenticated_wss(pool: sqlx::PgPool) -> Result<()> {
        use futures_util::SinkExt;
        use http_body_util::Full;
        use tokio_tungstenite::{client_async, tungstenite::Message};
        let password = "a sufficiently long test password";
        let account = uuid::Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name, username, username_lower, password_hash) VALUES ($1, 'Ada', 'Ada', 'ada', $2)")
            .bind(account).bind(crate::auth::hash_password(password)?).execute(&pool).await?;
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
        let store = Arc::new(CertStore::new(None));
        store.load_pem(
            cert.cert.pem().as_bytes(),
            cert.signing_key.serialize_pem().as_bytes(),
        )?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let addr = tcp.local_addr()?;
        let listener = TlsListener::new(tcp, store)?;
        let auth = crate::auth::Auth::new(pool.clone(), 1, 1, 100);
        let chat = crate::chat::Chat::new(
            pool.clone(),
            HeaderValue::from_static("https://localhost"),
            auth.clone(),
            crate::revocation::Revocation::new(pool),
        )
        .with_admission(1, 2, false);
        let app = Router::new()
            .route(
                "/chat",
                axum::routing::get(crate::chat::upgrade).with_state(chat),
            )
            .merge(crate::auth_http::router(auth, false));
        let task = tokio::spawn(async move {
            axum::serve(
                listener.tap_io(|_| {}),
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone())?;
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let tls = connector
            .connect("localhost".try_into()?, TcpStream::connect(addr).await?)
            .await?;
        let (mut client, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await?;
        tokio::spawn(conn);
        let login = HttpRequest::builder()
            .method("POST")
            .uri("/api/v1/auth/login")
            .header("host", "localhost")
            .header("x-roomchord-client", "web")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(
                serde_json::json!({"username":"Ada","password":password,"device_label":"TLS test"})
                    .to_string(),
            )))?;
        let response = client.send_request(login).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str()?.to_owned();
        assert!(cookie.starts_with("__Host-rc_session="));
        for attribute in ["Secure", "HttpOnly", "SameSite=Strict", "Path=/"] {
            assert!(cookie.split("; ").any(|part| part == attribute));
        }
        response.into_body().collect().await?;
        let cookie = cookie.split(';').next().unwrap();
        let ticket_request = HttpRequest::builder()
            .method("POST")
            .uri("/api/v1/auth/connect-ticket")
            .header("host", "localhost")
            .header("x-roomchord-client", "web")
            .header(header::COOKIE, cookie)
            .body(Full::new(Bytes::new()))?;
        let response = client.send_request(ticket_request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let tls = connector
            .connect("localhost".try_into()?, TcpStream::connect(addr).await?)
            .await?;
        let (mut ws, _) = client_async("wss://localhost/chat", tls).await?;
        ws.send(Message::Text(serde_json::json!({"type":"hello","versions":[2],"ticket":body["ticket"],"client":{"name":"test","version":"1"}}).to_string().into())).await?;
        let frame = ws.next().await.context("missing welcome")??;
        let welcome: serde_json::Value = serde_json::from_str(frame.to_text()?)?;
        assert_eq!(welcome["type"], "welcome");
        assert_eq!(welcome["account_id"], account.to_string());
        // With per-IP pre-auth limit 1, a second connection is admitted after welcome.
        let tls = connector
            .connect("localhost".try_into()?, TcpStream::connect(addr).await?)
            .await?;
        let (_second, _) = client_async("wss://localhost/chat", tls).await?;
        loop {
            let frame = ws.next().await.context("missing snapshot")??;
            let message: serde_json::Value = serde_json::from_str(frame.to_text()?)?;
            assert_ne!(message["type"], "error");
            if message["type"] == "snapshot_end" {
                break;
            }
        }
        task.abort();
        Ok(())
    }

    #[tokio::test]
    #[allow(deprecated)]
    async fn tls_http_versions_and_reload() {
        let first = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let second = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let store = Arc::new(CertStore::new(None));
        let pem_dir = tempfile::tempdir().unwrap();
        let cert_path = pem_dir.path().join("cert.pem");
        let key_path = pem_dir.path().join("key.pem");
        std::fs::write(&cert_path, first.cert.pem()).unwrap();
        std::fs::write(&key_path, first.signing_key.serialize_pem()).unwrap();
        store.reload_pem(&cert_path, &key_path).unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let listener = TlsListener::new(tcp, store.clone()).unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/test")
            .unwrap();
        let chat = crate::chat::Chat::new(
            pool.clone(),
            HeaderValue::from_static("https://localhost"),
            crate::auth::Auth::new(pool.clone(), 1, 1, 100),
            crate::revocation::Revocation::new(pool),
        )
        .with_admission(1, 2, false);
        let app = Router::new()
            .route("/health", axum::routing::get(|| async { "ok" }))
            .route(
                "/chat",
                axum::routing::get(crate::chat::upgrade).with_state(chat),
            );
        let task = tokio::spawn(async move {
            axum::serve(
                listener.tap_io(|_| {}),
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(first.cert.der().clone()).unwrap();
        roots.add(second.cert.der().clone()).unwrap();
        let connect = |alpn: &'static [u8]| {
            let roots = roots.clone();
            async move {
                let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
                config.alpn_protocols = vec![alpn.to_vec()];
                let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
                    .connect(
                        "localhost".try_into().unwrap(),
                        TcpStream::connect(addr).await.unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(tls.get_ref().1.alpn_protocol(), Some(alpn));
                tls
            }
        };
        let tls = connect(b"http/1.1").await;
        assert_eq!(
            &tls.get_ref().1.peer_certificates().unwrap()[0],
            first.cert.der()
        );
        let (mut h1, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(conn);
        let request = || {
            HttpRequest::builder()
                .uri("/health")
                .header("host", "localhost")
                .body(Empty::<Bytes>::new())
                .unwrap()
        };
        assert_eq!(
            h1.send_request(request())
                .await
                .unwrap()
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
            "ok"
        );
        use futures_util::SinkExt;
        use tokio_tungstenite::{
            client_async,
            tungstenite::{Error, Message, client::IntoClientRequest},
        };
        let mut wrong = "wss://localhost/chat".into_client_request().unwrap();
        wrong.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("https://wrong.example"),
        );
        let result = client_async(wrong, connect(b"http/1.1").await).await;
        assert!(
            matches!(result, Err(Error::Http(response)) if response.status() == StatusCode::FORBIDDEN)
        );
        let (mut ws, _) = client_async("wss://localhost/chat", connect(b"http/1.1").await)
            .await
            .unwrap();
        let result = client_async("wss://localhost/chat", connect(b"http/1.1").await).await;
        assert!(
            matches!(result, Err(Error::Http(response)) if response.status() == StatusCode::TOO_MANY_REQUESTS)
        );
        std::fs::write(&cert_path, second.cert.pem()).unwrap();
        assert!(store.reload_pem(&cert_path, &key_path).is_err());
        std::fs::write(&cert_path, b"bad").unwrap();
        assert!(store.reload_pem(&cert_path, &key_path).is_err());
        let tls = connect(b"h2").await;
        assert_eq!(
            &tls.get_ref().1.peer_certificates().unwrap()[0],
            first.cert.der()
        );
        std::fs::write(&cert_path, second.cert.pem()).unwrap();
        std::fs::write(&key_path, second.signing_key.serialize_pem()).unwrap();
        store.reload_pem(&cert_path, &key_path).unwrap();
        let tls = connect(b"h2").await;
        assert_eq!(
            &tls.get_ref().1.peer_certificates().unwrap()[0],
            second.cert.der()
        );
        let (mut h2, conn) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
                .await
                .unwrap();
        tokio::spawn(conn);
        assert_eq!(
            h2.send_request(request())
                .await
                .unwrap()
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
            "ok"
        );
        assert_eq!(
            h1.send_request(request())
                .await
                .unwrap()
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
            "ok"
        );
        ws.send(Message::Text(
            serde_json::json!({"type":"ping","request_id":uuid::Uuid::now_v7()})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        let message: serde_json::Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(message["code"], "not_ready");
        ws.send(Message::Binary(Bytes::from_static(b"bad")))
            .await
            .unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        let message: serde_json::Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(message["code"], "bad_request");
        assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
        drop(ws);
        // The admission permit is released by teardown, which may race the close frame.
        let mut reclaimed = None;
        for _ in 0..10 {
            match client_async("wss://localhost/chat", connect(b"http/1.1").await).await {
                Ok((socket, _)) => {
                    reclaimed = Some(socket);
                    break;
                }
                Err(Error::Http(response))
                    if response.status() == StatusCode::TOO_MANY_REQUESTS =>
                {
                    tokio::task::yield_now().await
                }
                Err(error) => panic!("{error}"),
            }
        }
        assert!(reclaimed.is_some());
        task.abort();
    }
}
