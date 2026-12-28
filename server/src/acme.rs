use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use instant_acme::{
    Account, AccountBuilder, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier,
    NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use rcgen::{CertificateParams, CustomExtension, KeyPair};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::cert_store::CertStore;

const RECHECK: Duration = Duration::from_secs(12 * 3600);
const MIN_BACKOFF: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(6 * 3600);
const DAY: i64 = 86400;

#[derive(Clone, Copy)]
struct Validity {
    start: i64,
    end: i64,
}

impl Validity {
    fn renewal_due(self, now: i64) -> bool {
        self.end - now <= (30 * DAY).min((self.end - self.start) / 3)
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Serialize, Deserialize)]
struct StoredAccount {
    directory: String,
    credentials: AccountCredentials,
}

pub struct AcmeManager {
    state_dir: PathBuf,
    domain: String,
    email: String,
    directory_url: String,
    store: Arc<CertStore>,
    account: Option<Account>,
    credentials: Option<AccountCredentials>,
    validity: Option<Validity>,
    #[cfg(test)]
    test_root: Option<PathBuf>,
}

impl AcmeManager {
    pub fn new(
        state_dir: PathBuf,
        domain: String,
        email: String,
        directory_url: String,
        store: Arc<CertStore>,
    ) -> Result<Self> {
        fs::create_dir_all(&state_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700))?;
        }
        let credentials = match fs::read(state_dir.join("account.json")) {
            Ok(bytes) => {
                let saved: StoredAccount = serde_json::from_slice(&bytes)
                    .map_err(|_| anyhow::anyhow!("invalid stored ACME account"))?;
                ensure!(
                    saved.directory == directory_url,
                    "stored ACME account directory differs"
                );
                Some(saved.credentials)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let mut manager = Self {
            state_dir,
            domain,
            email,
            directory_url,
            store,
            account: None,
            credentials,
            validity: None,
            #[cfg(test)]
            test_root: None,
        };
        match fs::read(manager.state_dir.join("certificate.pem")) {
            Ok(pem) => match manager.validate(&pem, &pem, now()) {
                Ok((key, validity)) => {
                    manager.store.set_live(key);
                    manager.validity = Some(validity);
                }
                Err(_) => {
                    tracing::warn!("stored ACME certificate unusable; will obtain replacement")
                }
            },
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(manager)
    }

    fn validate(&self, cert: &[u8], key: &[u8], now: i64) -> Result<(CertifiedKey, Validity)> {
        let certified = CertStore::parse_pem(cert, key)?;
        let leaf = &certified.cert[0];
        let parsed = rustls::server::ParsedCertificate::try_from(leaf)?;
        rustls::client::verify_server_name(&parsed, &self.domain.clone().try_into()?)?;
        let certificates = certified
            .cert
            .iter()
            .map(|cert| {
                let (remaining, parsed) = X509Certificate::from_der(cert.as_ref())
                    .map_err(|_| anyhow::anyhow!("invalid certificate in ACME chain"))?;
                ensure!(remaining.is_empty(), "trailing data in ACME certificate");
                ensure!(
                    parsed.validity().not_before.timestamp() <= now
                        && now < parsed.validity().not_after.timestamp(),
                    "certificate outside validity period"
                );
                Ok(parsed)
            })
            .collect::<Result<Vec<_>>>()?;
        for pair in certificates.windows(2) {
            ensure!(
                pair[0].issuer() == pair[1].subject(),
                "invalid ACME chain order"
            );
            pair[0]
                .verify_signature(Some(pair[1].public_key()))
                .map_err(|_| anyhow::anyhow!("invalid ACME chain signature"))?;
        }
        let leaf = &certificates[0];
        let validity = Validity {
            start: leaf.validity().not_before.timestamp(),
            end: leaf.validity().not_after.timestamp(),
        };
        Ok((certified, validity))
    }

    fn builder(&self) -> Result<AccountBuilder> {
        #[cfg(test)]
        if let Some(root) = &self.test_root {
            return Ok(Account::builder_with_root(root)?);
        }
        Ok(Account::builder()?)
    }

    async fn account(&mut self) -> Result<Account> {
        if let Some(account) = &self.account {
            return Ok(account.clone());
        }
        let builder = self.builder()?;
        let account = if let Some(credentials) = &self.credentials {
            // Keep credentials available across transient restoration failures.
            let credentials = serde_json::from_slice(&serde_json::to_vec(credentials)?)?;
            builder.from_credentials(credentials).await?
        } else {
            let (account, credentials) = builder
                .create(
                    &NewAccount {
                        contact: &[&format!("mailto:{}", self.email)],
                        terms_of_service_agreed: true,
                        only_return_existing: false,
                    },
                    self.directory_url.clone(),
                    None,
                )
                .await?;
            self.credentials = Some(credentials);
            account
        };
        let saved = serde_json::json!({
            "directory": self.directory_url,
            "credentials": self.credentials.as_ref().context("missing ACME credentials")?,
        });
        atomic_write(
            &self.state_dir,
            "account.json",
            &serde_json::to_vec(&saved)?,
        )?;
        self.account = Some(account.clone());
        Ok(account)
    }

    #[allow(deprecated)] // Decision 028 uses the ring provider.
    async fn issue(&mut self) -> Result<()> {
        let account = self.account().await?;
        let mut order = account
            .new_order(&NewOrder::new(&[Identifier::Dns(self.domain.clone())]))
            .await?;
        let mut authorizations = order.authorizations();
        // Clear the challenge on every exit, including timeout or cancellation.
        let guard = ChallengeGuard(&self.store);
        while let Some(result) = authorizations.next().await {
            let mut auth = result?;
            if auth.status == AuthorizationStatus::Valid {
                continue;
            }
            ensure!(
                auth.status == AuthorizationStatus::Pending,
                "ACME authorization not pending"
            );
            let mut challenge = auth
                .challenge(ChallengeType::TlsAlpn01)
                .context("ACME server lacks TLS-ALPN-01 challenge")?;
            let mut params = CertificateParams::new(vec![self.domain.clone()])?;
            params
                .custom_extensions
                .push(CustomExtension::new_acme_identifier(
                    challenge.key_authorization().digest().as_ref(),
                ));
            let key = KeyPair::generate()?;
            let cert = params.self_signed(&key)?;
            // The critical ACME extension is intentionally unknown to WebPKI.
            // Both the certificate and signing key come from the same generated keypair.
            let signing_key = rustls::crypto::ring::sign::any_supported_type(
                &rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )?;
            self.store.set_challenge(Some(CertifiedKey::new(
                vec![cert.der().clone()],
                signing_key,
            )));
            challenge.set_ready().await?;
        }
        ensure!(
            order.poll_ready(&RetryPolicy::default()).await? == OrderStatus::Ready,
            "ACME order not ready"
        );
        drop(guard);
        let key = order.finalize().await?;
        let chain = order.poll_certificate(&RetryPolicy::default()).await?;
        let (certified, validity) = self.validate(chain.as_bytes(), key.as_bytes(), now())?;
        // One PEM bundle makes the certificate and key a single atomic generation.
        let bundle = format!("{chain}\n{key}");
        atomic_write(&self.state_dir, "certificate.pem", bundle.as_bytes())?;
        self.store.set_live(certified);
        self.validity = Some(validity);
        tracing::info!(domain = %self.domain, "ACME certificate installed");
        Ok(())
    }

    async fn recheck(&mut self, timestamp: i64, backoff: &mut Duration) -> Duration {
        if self.validity.is_some_and(|v| !v.renewal_due(timestamp)) {
            return RECHECK;
        }
        match tokio::time::timeout(Duration::from_secs(300), self.issue()).await {
            Ok(Ok(())) => {
                *backoff = MIN_BACKOFF;
                RECHECK
            }
            _ => {
                // ACME responses and serialization errors can contain sensitive data.
                tracing::warn!(domain = %self.domain, retry_seconds = backoff.as_secs(), "ACME issuance failed; retrying");
                let delay = *backoff;
                *backoff = next_backoff(*backoff);
                delay
            }
        }
    }

    pub async fn run(mut self) -> Result<()> {
        let mut backoff = MIN_BACKOFF;
        loop {
            let delay = self.recheck(now(), &mut backoff).await;
            tokio::time::sleep(delay).await;
        }
    }
}

struct ChallengeGuard<'a>(&'a CertStore);
impl Drop for ChallengeGuard<'_> {
    fn drop(&mut self) {
        self.0.set_challenge(None);
    }
}

fn next_backoff(delay: Duration) -> Duration {
    (delay * 2).min(MAX_BACKOFF)
}

fn atomic_write(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    staged.write_all(data)?;
    staged.as_file().sync_all()?;
    staged.persist(dir.join(name))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listener::TlsListener;
    use axum::{
        Router,
        extract::ws::{Message, WebSocketUpgrade},
        routing::get,
    };
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    use tokio_rustls::{TlsConnector, client::TlsStream};

    #[test]
    fn renewal_schedule() {
        for (lifetime, threshold) in [
            (120 * DAY, 30 * DAY),
            (90 * DAY, 30 * DAY),
            (6 * DAY, 2 * DAY),
        ] {
            let validity = Validity {
                start: 0,
                end: lifetime,
            };
            assert!(!validity.renewal_due(lifetime - threshold - 1));
            assert!(validity.renewal_due(lifetime - threshold));
            assert!(validity.renewal_due(lifetime));
        }
        assert_eq!(RECHECK, Duration::from_secs(43200));
        let mut delay = MIN_BACKOFF;
        for seconds in [
            60, 120, 240, 480, 960, 1920, 3840, 7680, 15360, 21600, 21600,
        ] {
            assert_eq!(delay.as_secs(), seconds);
            delay = next_backoff(delay);
        }
    }

    #[test]
    fn persisted_certificate_validation() -> Result<()> {
        let state = tempfile::tempdir()?;
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
        let other = rcgen::generate_simple_self_signed(vec!["wrong.example".into()])?;
        let make_manager = || {
            AcmeManager::new(
                state.path().into(),
                "localhost".into(),
                "test@example.com".into(),
                "https://localhost:1/dir".into(),
                Arc::new(CertStore::new(Some("localhost".into()))),
            )
        };
        let manager = make_manager()?;
        let pem = cert.cert.pem();
        let key = cert.signing_key.serialize_pem();
        let (_, validity) = manager.validate(pem.as_bytes(), key.as_bytes(), now())?;
        assert!(
            manager
                .validate(pem.as_bytes(), key.as_bytes(), validity.end)
                .is_err()
        );
        assert!(
            manager
                .validate(pem.as_bytes(), key.as_bytes(), validity.start - 1)
                .is_err()
        );
        assert!(
            manager
                .validate(
                    pem.as_bytes(),
                    other.signing_key.serialize_pem().as_bytes(),
                    now()
                )
                .is_err()
        );
        assert!(
            manager
                .validate(
                    other.cert.pem().as_bytes(),
                    other.signing_key.serialize_pem().as_bytes(),
                    now()
                )
                .is_err()
        );
        assert!(
            manager
                .validate(
                    format!("{pem}{}", other.cert.pem()).as_bytes(),
                    key.as_bytes(),
                    now()
                )
                .is_err()
        );
        atomic_write(
            state.path(),
            "certificate.pem",
            format!("{pem}\n{key}").as_bytes(),
        )?;
        assert!(make_manager()?.validity.is_some());
        atomic_write(state.path(), "certificate.pem", b"invalid")?;
        assert!(make_manager()?.validity.is_none());
        Ok(())
    }

    #[allow(deprecated)]
    async fn handshake(
        addr: std::net::SocketAddr,
        name: &str,
        alpn: &[u8],
        roots: rustls::RootCertStore,
    ) -> Result<TlsStream<TcpStream>> {
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        config.alpn_protocols = vec![alpn.to_vec()];
        Ok(TlsConnector::from(Arc::new(config))
            .connect(name.to_owned().try_into()?, TcpStream::connect(addr).await?)
            .await?)
    }

    fn roots(pem: &[u8]) -> Result<rustls::RootCertStore> {
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls_pemfile::certs(&mut &pem[..]) {
            roots.add(cert?)?;
        }
        Ok(roots)
    }

    #[tokio::test]
    async fn challenge_isolation() -> Result<()> {
        let store = Arc::new(CertStore::new(Some("localhost".into())));
        let cert =
            rcgen::generate_simple_self_signed(vec!["localhost".into(), "wrong.example".into()])?;
        let trusted = roots(cert.cert.pem().as_bytes())?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let addr = tcp.local_addr()?;
        let listener = TlsListener::new(tcp, store.clone())?;
        let task = tokio::spawn(async move { axum::serve(listener, Router::new()).await });
        assert!(
            handshake(addr, "localhost", b"http/1.1", trusted.clone())
                .await
                .is_err()
        );
        store.set_challenge(Some(CertStore::parse_pem(
            cert.cert.pem().as_bytes(),
            cert.signing_key.serialize_pem().as_bytes(),
        )?));
        let tls = handshake(addr, "localhost", b"acme-tls/1", trusted.clone()).await?;
        assert_eq!(
            tls.get_ref().1.alpn_protocol(),
            Some(b"acme-tls/1".as_slice())
        );
        assert!(
            handshake(addr, "localhost", b"http/1.1", trusted.clone())
                .await
                .is_err()
        );
        assert!(
            handshake(addr, "wrong.example", b"acme-tls/1", trusted.clone())
                .await
                .is_err()
        );
        store.set_challenge(None);
        assert!(
            handshake(addr, "localhost", b"acme-tls/1", trusted)
                .await
                .is_err()
        );
        task.abort();
        Ok(())
    }

    // Run server/tests/run_pebble.py to start a local Pebble instance with real validation.
    // PEBBLE_DIRECTORY, PEBBLE_API_CA and PEBBLE_ISSUER_CA point to its directory and trusted
    // API/issuance roots. PEBBLE_TLS_PORT must match the configured validation port.
    #[tokio::test]
    async fn pebble_lifecycle() -> Result<()> {
        let Ok(directory) = std::env::var("PEBBLE_DIRECTORY") else {
            eprintln!(
                "Pebble integration requires PEBBLE_DIRECTORY, PEBBLE_API_CA, PEBBLE_ISSUER_CA, PEBBLE_TLS_PORT"
            );
            return Ok(());
        };
        let url = url::Url::parse(&directory)?;
        ensure!(
            matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
            "Pebble directory must be local"
        );
        let api_ca = PathBuf::from(std::env::var("PEBBLE_API_CA")?);
        let trusted = roots(&fs::read(std::env::var("PEBBLE_ISSUER_CA")?)?)?;
        let port = std::env::var("PEBBLE_TLS_PORT")?.parse::<u16>()?;
        let state = tempfile::tempdir()?;
        let store = Arc::new(CertStore::new(Some("localhost".into())));
        let tcp = TcpListener::bind(("::", port)).await?;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let endpoint = crate::transport::wt::bind(tcp.local_addr()?, store.clone())?;
        let mut wt_server = web_transport_quinn::Server::new(endpoint);
        let wt_task = tokio::spawn(async move {
            while let Some(request) = wt_server.accept().await {
                tokio::spawn(async move {
                    if let Ok(session) = request.ok().await {
                        while let Ok((mut send, mut recv)) = session.accept_bi().await {
                            if let Ok(bytes) = recv.read_to_end(1024).await {
                                let _ = send.write_all(&bytes).await;
                                let _ = send.finish();
                            }
                        }
                    }
                });
            }
        });
        let listener = TlsListener::new(tcp, store.clone())?;
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/health", get(|| async { "ok" }))
                    .route(
                        "/chat",
                        get(|ws: WebSocketUpgrade| async move {
                            ws.on_upgrade(|mut socket| async move {
                                while let Some(Ok(Message::Text(text))) = socket.recv().await {
                                    if socket.send(Message::Text(text)).await.is_err() {
                                        break;
                                    }
                                }
                            })
                        }),
                    ),
            )
            .await
        });
        let make_manager = |store| -> Result<AcmeManager> {
            let mut manager = AcmeManager::new(
                state.path().into(),
                "localhost".into(),
                "test@example.com".into(),
                directory.clone(),
                store,
            )?;
            manager.test_root = Some(api_ca.clone());
            Ok(manager)
        };
        let mut manager = make_manager(store.clone())?;
        assert!(manager.validity.is_none());
        assert!(
            handshake(addr, "localhost", b"http/1.1", trusted.clone())
                .await
                .is_err()
        );
        let mut backoff = MIN_BACKOFF;
        assert_eq!(
            tokio::time::timeout(
                Duration::from_secs(60),
                manager.recheck(now(), &mut backoff)
            )
            .await?,
            RECHECK
        );
        assert!(manager.validity.is_some());
        let mut old_tls = handshake(addr, "localhost", b"http/1.1", trusted.clone()).await?;
        let first = old_tls.get_ref().1.peer_certificates().unwrap()[0].clone();
        let (mut ws, _) = tokio_tungstenite::client_async(
            "wss://localhost/chat",
            handshake(addr, "localhost", b"http/1.1", trusted.clone()).await?,
        )
        .await?;
        let wt_url: url::Url = format!("https://localhost:{port}/chat").parse()?;
        let old_client = web_transport_quinn::ClientBuilder::new()
            .with_server_certificates(vec![first.clone()])?;
        let old_wt = old_client.connect(wt_url.clone()).await?;
        let old_account = fs::read(state.path().join("account.json"))?;
        let old_pem = fs::read(state.path().join("certificate.pem"))?;
        let restored = Arc::new(CertStore::new(Some("localhost".into())));
        let mut restart = make_manager(restored.clone())?;
        assert!(!restart.validity.unwrap().renewal_due(now()));
        assert!(restart.account.is_none());
        // Restore to a new listener so the persisted certificate is actually served.
        let restart_tcp = TcpListener::bind("127.0.0.1:0").await?;
        let restart_addr = restart_tcp.local_addr()?;
        let restart_listener = TlsListener::new(restart_tcp, restored)?;
        let restart_task =
            tokio::spawn(async move { axum::serve(restart_listener, Router::new()).await });
        let tls = handshake(restart_addr, "localhost", b"http/1.1", trusted.clone()).await?;
        assert_eq!(tls.get_ref().1.peer_certificates().unwrap()[0], first);
        // Restored account is usable and retains its credentials across issuance.
        restart.store = store.clone();
        assert_eq!(restart.recheck(now(), &mut backoff).await, RECHECK);
        assert!(restart.account.is_none());
        let validity = restart.validity.unwrap();
        let due = validity.end - (30 * DAY).min((validity.end - validity.start) / 3);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(60), restart.recheck(due, &mut backoff))
                .await?,
            RECHECK
        );
        assert!(restart.account.is_some());
        let tls = handshake(addr, "localhost", b"http/1.1", trusted.clone()).await?;
        let second = tls.get_ref().1.peer_certificates().unwrap()[0].clone();
        assert_ne!(first, second);
        assert_ne!(fs::read(state.path().join("certificate.pem"))?, old_pem);
        assert_eq!(fs::read(state.path().join("account.json"))?, old_account);
        // Existing HTTPS and WSS connections survive the swap.
        old_tls
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        old_tls.read_to_end(&mut response).await?;
        assert!(String::from_utf8_lossy(&response).contains("200 OK"));
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            "still connected".into(),
        ))
        .await?;
        assert_eq!(
            ws.next().await.context("missing echo")??.to_text()?,
            "still connected"
        );
        let (mut send, mut recv) = old_wt.open_bi().await?;
        send.write_all(b"still connected").await?;
        send.finish()?;
        assert_eq!(recv.read_to_end(1024).await?, b"still connected");
        let new_client = web_transport_quinn::ClientBuilder::new()
            .with_server_certificates(vec![second.clone()])?;
        let new_wt = new_client.connect(wt_url.clone()).await?;
        let (mut send, mut recv) = new_wt.open_bi().await?;
        send.write_all(b"new certificate").await?;
        send.finish()?;
        assert_eq!(recv.read_to_end(1024).await?, b"new certificate");
        assert!(old_client.connect(wt_url).await.is_err());
        let fresh = handshake(addr, "localhost", b"http/1.1", trusted.clone()).await?;
        assert_eq!(fresh.get_ref().1.peer_certificates().unwrap()[0], second);
        let (_new_ws, _) = tokio_tungstenite::client_async("wss://localhost/chat", fresh).await?;
        // A network failure must retain the last installed generation.
        let account = restart.account.take();
        let credentials = restart.credentials.take();
        restart.directory_url = "https://127.0.0.1:1/directory".into();
        let validity = restart.validity.unwrap();
        let due = validity.end - (30 * DAY).min((validity.end - validity.start) / 3);
        for delay in [60, 120, 240] {
            assert_eq!(
                restart.recheck(due, &mut backoff).await,
                Duration::from_secs(delay)
            );
        }
        let tls = handshake(addr, "localhost", b"http/1.1", trusted.clone()).await?;
        assert_eq!(tls.get_ref().1.peer_certificates().unwrap()[0], second);
        restart.account = account;
        restart.credentials = credentials;
        restart.directory_url = directory;
        assert_eq!(restart.recheck(due, &mut backoff).await, RECHECK);
        assert_eq!(backoff, MIN_BACKOFF);
        let tls = handshake(addr, "localhost", b"http/1.1", trusted).await?;
        assert_ne!(tls.get_ref().1.peer_certificates().unwrap()[0], second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(state.path())?.permissions().mode() & 0o777,
                0o700
            );
            for name in ["account.json", "certificate.pem"] {
                assert_eq!(
                    fs::metadata(state.path().join(name))?.permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        task.abort();
        wt_task.abort();
        restart_task.abort();
        Ok(())
    }
}
