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
            group_dm_max_participants: 16,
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
                group_dm_max_participants: 16,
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
                Arc::new(crate::throttle::DirectLookupLimiter::new()),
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
        let community = uuid::Uuid::now_v7();
        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO communities(id,slug,name,owner_account_id) VALUES($1,'local','Home',$2)",
        )
        .bind(community)
        .bind(account)
        .execute(&mut *tx)
        .await?;
        let owner_role = crate::cli::seed_roles(&mut tx, community).await?;
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2)")
            .bind(community)
            .bind(account)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) VALUES($1,$2,$3)")
            .bind(community)
            .bind(account)
            .bind(owner_role)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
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
        let direct_lookup = Arc::new(crate::throttle::DirectLookupLimiter::new());
        let chat = crate::chat::Chat::new(
            pool.clone(),
            HeaderValue::from_static("https://localhost"),
            auth.clone(),
            crate::revocation::Revocation::new(pool.clone()),
            direct_lookup.clone(),
        )
        .with_admission(1, 2, false);
        let app = Router::new()
            .route(
                "/chat",
                axum::routing::get(crate::chat::upgrade).with_state(chat.clone()),
            )
            .merge(crate::auth_http::router(
                auth.clone(),
                false,
                chat,
                direct_lookup,
            ));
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
        let preview = HttpRequest::builder()
            .uri("/api/v1/invites/invalid")
            .header("host", "localhost")
            .body(Full::new(Bytes::new()))?;
        let response = client.send_request(preview).await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(body["code"], "invalid_invite");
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
        let request = |method: &str,
                       path: &str,
                       credential: Option<(&str, &str)>,
                       body: serde_json::Value| {
            let mut builder = HttpRequest::builder()
                .method(method)
                .uri(path)
                .header("host", "untrusted.example");
            if let Some((kind, secret)) = credential {
                builder = builder.header("x-roomchord-client", kind);
                if kind == "web" {
                    builder = builder.header(header::COOKIE, secret);
                } else if !secret.is_empty() {
                    builder = builder.header(header::AUTHORIZATION, format!("Bearer {secret}"));
                }
            }
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(body.to_string())))
                .unwrap()
        };
        let owner = Some(("web", cookie));
        let invites = format!("/api/v1/communities/{community}/invites");
        let response = client
            .send_request(request(
                "POST",
                &invites,
                owner,
                serde_json::json!({"kind":"link","max_uses":1}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let invite: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let token = invite["share_url"]
            .as_str()
            .unwrap()
            .strip_prefix("https://localhost/invite/")
            .unwrap();
        let preview_path = format!("/api/v1/invites/{token}");
        let response = client
            .send_request(request("GET", &preview_path, None, serde_json::Value::Null))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let preview: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(
            preview,
            serde_json::json!({"community_name":"Home","approval_required":true})
        );
        let response = client
            .send_request(request("GET", &invites, owner, serde_json::Value::Null))
            .await?;
        let list = response.into_body().collect().await?.to_bytes();
        assert!(!String::from_utf8_lossy(&list).contains(token));
        assert!(!String::from_utf8_lossy(&list).contains("token_hash"));
        let stored: Vec<u8> =
            sqlx::query_scalar("SELECT token_hash FROM invitations WHERE community_id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored, crate::auth::token_hash(token));
        let attempts = auth.hash_attempts();
        let response=client.send_request(request("POST","/api/v1/auth/register",Some(("native","")),serde_json::json!({"username":"Invalid","password":password,"device_label":"native","invite_token":"invalid"}))).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        response.into_body().collect().await?;
        assert_eq!(auth.hash_attempts(), attempts);
        let registration = serde_json::json!({"username":"Applicant","password":password,"device_label":"native","invite_token":token});
        let response = client
            .send_request(request(
                "POST",
                "/api/v1/auth/register",
                Some(("native", "")),
                registration,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert_eq!(auth.hash_attempts(), attempts + 1);
        let registered: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let secret = registered["token"].as_str().unwrap();
        let applicant: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM accounts WHERE username_lower='applicant'")
                .fetch_one(&pool)
                .await?;
        let pending: uuid::Uuid = sqlx::query_scalar(
            "SELECT id FROM join_requests WHERE account_id=$1 AND status='pending'",
        )
        .bind(applicant)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_members WHERE account_id=$1"
            )
            .bind(applicant)
            .fetch_one(&pool)
            .await?,
            0
        );
        let response = client
            .send_request(request(
                "POST",
                &format!("{preview_path}/accept"),
                Some(("native", secret)),
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let status: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(status, serde_json::json!({"status":"pending"}));
        let queue_path = format!("/api/v1/communities/{community}/join-requests");
        let response = client
            .send_request(request("GET", &queue_path, owner, serde_json::Value::Null))
            .await?;
        let queue: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(queue.as_array().unwrap().len(), 1);
        assert_eq!(queue[0]["id"], pending.to_string());
        let response = client
            .send_request(request(
                "GET",
                &queue_path,
                Some(("native", secret)),
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        response.into_body().collect().await?;
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await?
            .context("missing pending event")??;
        let event: serde_json::Value = serde_json::from_str(event.to_text()?)?;
        assert_eq!(event["kind"], "join_request_upserted");
        assert_eq!(event["data"]["id"], pending.to_string());
        let response = client
            .send_request(request(
                "POST",
                &format!("/api/v1/communities/{community}/join-requests/{pending}/approve"),
                owner,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        response.into_body().collect().await?;
        let response = client
            .send_request(request(
                "POST",
                &format!("{preview_path}/accept"),
                Some(("native", secret)),
                serde_json::Value::Null,
            ))
            .await?;
        let status: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(status, serde_json::json!({"status":"member"}));
        let roles: Vec<String>=sqlx::query_scalar("SELECT r.system_kind FROM member_roles m JOIN roles r ON r.id=m.role_id WHERE m.account_id=$1").bind(applicant).fetch_all(&pool).await?;
        assert_eq!(roles, ["user"]);
        assert_eq!(
            sqlx::query_scalar::<_, i32>(
                "SELECT uses_count FROM invitations WHERE community_id=$1"
            )
            .bind(community)
            .fetch_one(&pool)
            .await?,
            1
        );
        let response = client
            .send_request(request(
                "GET",
                "/api/v1/invites/incoming",
                Some(("native", secret)),
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body().collect().await?;
        let response = client
            .send_request(request("GET", &preview_path, None, serde_json::Value::Null))
            .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let error: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(error["code"], "invalid_invite");
        let code = crate::auth::new_code();
        sqlx::query("INSERT INTO signup_codes(id,code_hash,expires_at) VALUES($1,$2,clock_timestamp()+interval '1 day')").bind(uuid::Uuid::now_v7()).bind(crate::auth::code_hash(&code)).execute(&pool).await?;
        let registration = serde_json::json!({"username":"Other","password":password,"device_label":"web","code":code});
        let response = client
            .send_request(request(
                "POST",
                "/api/v1/auth/register",
                Some(("web", "")),
                registration.clone(),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let other_cookie = response.headers()[header::SET_COOKIE]
            .to_str()?
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let body: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert!(body.get("token").is_none());
        let other = Some(("web", other_cookie.as_str()));
        let response = client
            .send_request(request("GET", &invites, other, serde_json::Value::Null))
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        response.into_body().collect().await?;
        let response = client
            .send_request(request("GET", &invites, None, serde_json::Value::Null))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        response.into_body().collect().await?;
        let mut mixed = request("GET", &invites, owner, serde_json::Value::Null);
        mixed.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {secret}"))?,
        );
        let response = client.send_request(mixed).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(error["code"], "ambiguous_credentials");
        let mut duplicate = request("GET", &invites, owner, serde_json::Value::Null);
        duplicate
            .headers_mut()
            .append(header::COOKIE, HeaderValue::from_str(cookie)?);
        let response = client.send_request(duplicate).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        response.into_body().collect().await?;
        let mut wrong = request(
            "GET",
            &invites,
            Some(("native", "")),
            serde_json::Value::Null,
        );
        wrong
            .headers_mut()
            .insert(header::COOKIE, HeaderValue::from_str(cookie)?);
        let response = client.send_request(wrong).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        response.into_body().collect().await?;
        let other_id: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM accounts WHERE username_lower='other'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_members WHERE account_id=$1"
            )
            .bind(other_id)
            .fetch_one(&pool)
            .await?,
            0
        );
        let mut both = registration.clone();
        both["invite_token"] = serde_json::json!(token);
        let response = client
            .send_request(request(
                "POST",
                "/api/v1/auth/register",
                Some(("native", "")),
                both,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(error["code"], "bad_request");
        let response = client
            .send_request(request(
                "POST",
                "/api/v1/auth/register",
                Some(("native", "")),
                registration,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        response.into_body().collect().await?;
        let response = client
            .send_request(request(
                "POST",
                &invites,
                owner,
                serde_json::json!({"kind":"direct","username":" oThEr "}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let direct: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert!(direct.get("share_url").is_none());
        let direct_id = direct["id"].as_str().unwrap();
        let direct_base = format!("/api/v1/invites/incoming/{direct_id}");
        let response = client
            .send_request(request(
                "POST",
                &format!("{direct_base}/accept"),
                Some(("native", secret)),
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        response.into_body().collect().await?;
        let response = client
            .send_request(request(
                "GET",
                "/api/v1/invites/incoming",
                other,
                serde_json::Value::Null,
            ))
            .await?;
        let list: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["id"], direct_id);
        let response = client
            .send_request(request(
                "POST",
                &format!("{direct_base}/accept"),
                other,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body().collect().await?;
        let pending: uuid::Uuid = sqlx::query_scalar(
            "SELECT id FROM join_requests WHERE account_id=$1 AND status='pending'",
        )
        .bind(other_id)
        .fetch_one(&pool)
        .await?;
        let response = client
            .send_request(request(
                "POST",
                &format!("/api/v1/communities/{community}/join-requests/{pending}/reject"),
                owner,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        response.into_body().collect().await?;
        let response = client
            .send_request(request(
                "POST",
                &format!("{direct_base}/decline"),
                other,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        response.into_body().collect().await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM join_requests WHERE id=$1")
                .bind(pending)
                .fetch_one(&pool)
                .await?,
            "rejected"
        );
        let request_id = uuid::Uuid::now_v7();
        ws.send(Message::Text(serde_json::json!({"type":"update_community","request_id":request_id,"community_id":community,"settings":{"approval_required":false}}).to_string().into())).await?;
        loop {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
                .await?
                .context("missing settings response")??;
            let body: serde_json::Value = serde_json::from_str(frame.to_text()?)?;
            if body["request_id"] == request_id.to_string() {
                assert_eq!(body["type"], "community_updated");
                break;
            }
        }
        let response = client
            .send_request(request(
                "POST",
                &invites,
                owner,
                serde_json::json!({"kind":"direct","username":"other"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let direct: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let response = client
            .send_request(request(
                "POST",
                &format!(
                    "/api/v1/invites/incoming/{}/accept",
                    direct["id"].as_str().unwrap()
                ),
                other,
                serde_json::Value::Null,
            ))
            .await?;
        let status: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(status, serde_json::json!({"status":"member"}));
        // Ordinary members see and manage only their own invitations.
        let user = Some(("native", secret));
        let response = client
            .send_request(request(
                "POST",
                &invites,
                user,
                serde_json::json!({"kind":"link","expires_in":null}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let own: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert!(own["expires_at"].is_null());
        let own_id = own["id"].as_str().unwrap();
        let response = client
            .send_request(request(
                "POST",
                &invites,
                owner,
                serde_json::json!({"kind":"link"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let owner_invite: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let response = client
            .send_request(request("GET", &invites, user, serde_json::Value::Null))
            .await?;
        let list: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["id"], own_id);
        assert!(list[0].get("share_url").is_none());
        let response = client
            .send_request(request(
                "DELETE",
                &format!("{invites}/{}", owner_invite["id"].as_str().unwrap()),
                user,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        response.into_body().collect().await?;
        let roles: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT id FROM roles WHERE community_id=$1 AND system_kind IN ('user','mod')",
        )
        .bind(community)
        .fetch_all(&pool)
        .await?;
        let request_id = uuid::Uuid::now_v7();
        ws.send(Message::Text(serde_json::json!({"type":"set_member_roles","request_id":request_id,"community_id":community,"account_id":other_id,"role_ids":roles}).to_string().into())).await?;
        loop {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
                .await?
                .context("missing role response")??;
            let body: serde_json::Value = serde_json::from_str(frame.to_text()?)?;
            if body["request_id"] == request_id.to_string() {
                assert_eq!(body["type"], "member_roles_updated");
                break;
            }
        }
        let response = client
            .send_request(request("GET", &invites, other, serde_json::Value::Null))
            .await?;
        let list: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(list.as_array().unwrap().len(), 2);
        let response = client
            .send_request(request(
                "DELETE",
                &format!("{invites}/{own_id}"),
                other,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        response.into_body().collect().await?;
        let expired_id = uuid::Uuid::parse_str(owner_invite["id"].as_str().unwrap())?;
        sqlx::query(
            "UPDATE invitations SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
        )
        .bind(expired_id)
        .execute(&pool)
        .await?;
        let foreign = uuid::Uuid::now_v7();
        crate::store::fixture_community(&pool, foreign, "foreign").await?;
        let inactive_token = crate::auth::new_code();
        let foreign_invite = uuid::Uuid::now_v7();
        sqlx::query("INSERT INTO invitations(id,community_id,created_by_account_id,kind,token_hash) VALUES($1,$2,$3,'link',$4)").bind(foreign_invite).bind(foreign).bind(account).bind(crate::auth::token_hash(&inactive_token)).execute(&pool).await?;
        let response = client
            .send_request(request(
                "DELETE",
                &format!("{invites}/{foreign_invite}"),
                owner,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        response.into_body().collect().await?;
        sqlx::query("UPDATE communities SET deleted_at=clock_timestamp() WHERE id=$1")
            .bind(foreign)
            .execute(&pool)
            .await?;
        let missing_token = crate::auth::new_code();
        for invalid in [
            own["share_url"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap(),
            owner_invite["share_url"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap(),
            inactive_token.as_str(),
            missing_token.as_str(),
        ] {
            let response = client
                .send_request(request(
                    "GET",
                    &format!("/api/v1/invites/{invalid}"),
                    None,
                    serde_json::Value::Null,
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            let error: serde_json::Value =
                serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
            assert_eq!(
                error,
                serde_json::json!({"code":"invalid_invite","message":"invalid invite","retryable":false})
            );
        }
        for _ in 0..8 {
            let response = client
                .send_request(request(
                    "POST",
                    &invites,
                    owner,
                    serde_json::json!({"kind":"direct","username":"absent"}),
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            response.into_body().collect().await?;
        }
        let response = client
            .send_request(request(
                "POST",
                &invites,
                owner,
                serde_json::json!({"kind":"direct","username":"absent"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().contains_key(header::RETRY_AFTER));
        let error: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(error["code"], "rate_limited");
        assert_eq!(error["retryable"], true);
        assert!(error["retry_after_ms"].as_u64().unwrap() > 0);
        for _ in 0..23 {
            let response = client
                .send_request(request(
                    "GET",
                    "/api/v1/invites/invalid",
                    None,
                    serde_json::Value::Null,
                ))
                .await?;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            response.into_body().collect().await?;
        }
        let response = client
            .send_request(request(
                "GET",
                "/api/v1/invites/invalid",
                None,
                serde_json::Value::Null,
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        response.into_body().collect().await?;
        let response = client
            .send_request(request("GET", &queue_path, other, serde_json::Value::Null))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let queue: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(queue, serde_json::json!([]));
        let response = client
            .send_request(request(
                "POST",
                &invites,
                owner,
                serde_json::json!({"kind":"link","max_uses":1}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let invite: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let token = invite["share_url"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        let response=client.send_request(request("POST","/api/v1/auth/register",Some(("web","")),serde_json::json!({"username":"WebJoin","password":password,"device_label":"web","invite_token":token}))).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str()?.to_owned();
        for attribute in ["Secure", "HttpOnly", "SameSite=Strict", "Path=/"] {
            assert!(cookie.split("; ").any(|part| part == attribute));
        }
        let body: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert!(body.get("token").is_none());
        let account: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM accounts WHERE username_lower='webjoin'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_members WHERE account_id=$1 AND deleted_at IS NULL"
            )
            .bind(account)
            .fetch_one(&pool)
            .await?,
            1
        );
        let response = client
            .send_request(request(
                "POST",
                "/api/v1/auth/register",
                Some(("web", "")),
                serde_json::json!({"username":"Missing","password":password,"device_label":"web"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(error["code"], "bad_request");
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
            Arc::new(crate::throttle::DirectLookupLimiter::new()),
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
