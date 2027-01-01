use crate::{
    config::{
        Config, allow_insecure_loopback, clear_instance_url, load_config, normalize_instance_url,
        save_instance_url,
    },
    keyring::{
        EphemeralStore, SecretServiceStore, TokenStore, available_store, store_token_with_fallback,
    },
};
use anyhow::{Context, Result, ensure};
use chat_core::BrowserClient;
use client_transport::{fallback::FallbackTransport, session::TransportSession};
use reqwest::{Client, Method, Request, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::{
    sync::{mpsc, oneshot},
    time::{MissedTickBehavior, interval, timeout},
};
use uuid::Uuid;

const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_JSON_BODY_BYTES: usize = 1024 * 1024;
const VIEW_WINDOW: Duration = Duration::from_millis(50);

#[derive(Clone, Serialize)]
pub struct BootstrapState {
    instance_url: Option<String>,
    has_token: bool,
    ephemeral: bool,
    allow_insecure_loopback: bool,
}

pub struct Coalescer {
    emitted: Option<String>,
    deadline: Option<Instant>,
}

impl Coalescer {
    fn new() -> Self {
        Self {
            emitted: None,
            deadline: None,
        }
    }

    fn mark(&mut self, now: Instant) {
        self.deadline.get_or_insert(now + VIEW_WINDOW);
    }

    fn take(&mut self, now: Instant, project: impl FnOnce() -> String) -> Option<String> {
        if now < self.deadline? {
            return None;
        }
        self.deadline = None;
        let view = project();
        if self.emitted.as_ref() == Some(&view) {
            return None;
        }
        self.emitted = Some(view.clone());
        Some(view)
    }
}

pub fn handle_chat_command(
    client: &mut BrowserClient,
    cmd: &Value,
    elapsed: f64,
    wall: f64,
) -> Option<String> {
    let id = || cmd["id"].as_str();
    match cmd["type"].as_str()? {
        "send" => client.send(cmd["body"].as_str()?.into(), elapsed, wall),
        "send_to" => client.send_to(id()?, cmd["body"].as_str()?, elapsed, wall),
        "send_again" => client.send_again(id()?, elapsed, wall),
        "command" => client.command(&cmd["payload"].to_string(), elapsed, wall),
        "action" => client.action(
            cmd["kind"].as_str()?,
            cmd["target"].as_str().unwrap_or(""),
            cmd["enabled"].as_bool().unwrap_or(false),
        ),
        "select_conversation" => client.select_conversation(id()?),
        "open_thread" => client.open_thread(id()?),
        "close_thread" => {
            client.close_thread();
            None
        }
        "load_older" => client.load_older(id()?),
        "set_seen_seq" => {
            client.set_seen_seq(id()?, cmd["seq"].as_i64()?, elapsed);
            None
        }
        "mark_read" => {
            client.mark_read(id()?, cmd["seq"].as_i64()?, elapsed);
            None
        }
        "flush_pending_reads" => Some(client.flush_pending_reads()),
        _ => None,
    }
}

fn http_client() -> Result<Client> {
    // Preserve reqwest 0.12's WebPKI roots and Ring provider. Reqwest 0.13
    // otherwise uses the platform verifier by default.
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)] // Keep the existing TLS provider for this migration.
    let provider = rustls::crypto::ring::default_provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(IO_TIMEOUT)
        .build()?)
}

fn request(
    client: &Client,
    instance_url: &str,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<Request> {
    let origin = Url::parse(&normalize_instance_url(
        instance_url,
        allow_insecure_loopback(),
    )?)?;
    ensure!(
        path == "/health" || path.starts_with("/api/v1/"),
        "invalid API path"
    );
    let url = origin.join(path)?;
    ensure!(
        url.origin() == origin.origin()
            && (url.path() == "/health" || url.path().starts_with("/api/v1/")),
        "invalid API URL"
    );
    let mut builder = client
        .request(method, url)
        .header("X-Squelch-Client", "native");
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    if let Some(body) = body {
        builder = builder.json(body);
    }
    Ok(builder.build()?)
}

pub async fn health_check(instance_url: &str) -> Result<()> {
    let client = http_client()?;
    let response = client
        .execute(request(
            &client,
            instance_url,
            Method::GET,
            "/health",
            None,
            None,
        )?)
        .await?;
    if !response.status().is_success() {
        return Err(OnboardingError("unhealthy_instance").into());
    }
    Ok(())
}

pub async fn api(
    instance_url: &str,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<reqwest::Response> {
    let client = http_client()?;
    Ok(client
        .execute(request(&client, instance_url, method, path, token, body)?)
        .await?)
}

fn append_json_chunk(body: &mut Vec<u8>, chunk: &[u8]) -> Result<()> {
    ensure!(
        chunk.len() <= MAX_JSON_BODY_BYTES.saturating_sub(body.len()),
        "HTTP JSON response exceeds 1 MiB"
    );
    body.extend_from_slice(chunk);
    Ok(())
}

async fn read_json_body(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        append_json_chunk(&mut body, &chunk)?;
    }
    Ok(body)
}

fn login_body(cmd: &Value) -> Result<Value> {
    Ok(json!({
        "username": cmd["username"].as_str().context("missing username")?,
        "password": cmd["password"].as_str().context("missing password")?,
        "device_label": cmd["device_label"].as_str().unwrap_or("Squelch Desktop"),
    }))
}

#[derive(Deserialize, Serialize)]
struct DeviceSession {
    id: Uuid,
    device_label: Option<String>,
    created_at: Option<String>,
    last_used_at: Option<String>,
    expires_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct DeviceSessions {
    current_session_id: Uuid,
    sessions: Vec<DeviceSession>,
}

fn reset_body(cmd: &Value) -> Result<Value> {
    Ok(json!({
        "username": cmd["username"].as_str().context("missing username")?,
        "code": cmd["code"].as_str().context("missing code")?,
        "new_password": cmd["new_password"].as_str().context("missing new password")?,
    }))
}

async fn sanitized_auth_error(response: reqwest::Response) -> Result<Value> {
    let status = response.status().as_u16();
    let body = serde_json::from_slice(&read_json_body(response).await?).unwrap_or(Value::Null);
    Ok(auth_error(status, &body))
}

fn register_body(cmd: &Value) -> Result<Value> {
    let mut body = login_body(cmd)?;
    for field in ["signup_code", "invite_token"] {
        if let Some(value) = cmd.get(field) {
            body[field] = json!(value.as_str().context("invalid registration credential")?);
        }
    }
    Ok(body)
}

#[derive(Debug)]
struct OnboardingError(&'static str);

impl std::fmt::Display for OnboardingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for OnboardingError {}

// Hyper's connector can wrap rustls beneath multiple io::Errors. The
// standard source chain may skip those inner errors, so inspect each wrapper.
fn is_rustls_error(cause: &(dyn std::error::Error + 'static)) -> bool {
    cause.is::<rustls::Error>()
        || cause
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .is_some_and(|source| is_rustls_error(source))
}

fn transport_issue(error: &anyhow::Error) -> &'static str {
    if let Some(error) = error.downcast_ref::<OnboardingError>() {
        return error.0;
    }
    if error.is::<client_transport::TlsError>() || error.chain().any(is_rustls_error) {
        return "tls_failure";
    }
    if let Some(error) = error.downcast_ref::<reqwest::Error>() {
        return if error.is_timeout() {
            "timeout"
        } else if error.is_connect() {
            "unreachable"
        } else {
            "request_failed"
        };
    }
    "request_failed"
}

fn bound_origin<'a>(configured: Option<&'a str>, cmd: &Value) -> Result<&'a str> {
    let origin = configured.ok_or(OnboardingError("instance_not_configured"))?;
    if cmd["expected_origin"].as_str() != Some(origin) {
        return Err(OnboardingError("instance_changed").into());
    }
    Ok(origin)
}

fn invite_token(cmd: &Value) -> Result<&str> {
    let token = cmd["invite_token"].as_str().unwrap_or("");
    if token.is_empty()
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(OnboardingError("invalid_invite").into());
    }
    Ok(token)
}

fn auth_success_token(body: &Value) -> Option<String> {
    body["token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
}

fn auth_error(status: u16, body: &Value) -> Value {
    // Only expose known server codes, never arbitrary response content.
    let code = body["code"]
        .as_str()
        .filter(|code| {
            matches!(
                *code,
                "invalid_credentials"
                    | "invalid_username"
                    | "invalid_password"
                    | "invalid_invite"
                    | "invalid_code"
                    | "username_taken"
                    | "bad_request"
                    | "ambiguous_credentials"
                    | "forbidden"
                    | "not_found"
                    | "conflict"
                    | "rate_limited"
                    | "server_busy"
                    | "internal_error"
            )
        })
        .unwrap_or("request_failed");
    json!({"ok": false, "status": status, "code": code})
}

fn finish_auth(
    tokens: &mut Box<dyn TokenStore>,
    url: &str,
    ephemeral: &mut bool,
    status: u16,
    body: &Value,
) -> Result<Value> {
    if !(200..300).contains(&status) {
        return Ok(auth_error(status, body));
    }
    let Some(token) = auth_success_token(body) else {
        return Ok(json!({"ok": false, "status": status, "code": "missing_token"}));
    };
    let store = std::mem::replace(tokens, Box::new(EphemeralStore::default()));
    let (store, fell_back) = store_token_with_fallback(store, url, &token);
    *tokens = store;
    *ephemeral |= fell_back;
    Ok(json!({"ok": true, "has_token": true, "ephemeral": *ephemeral}))
}

fn is_connect_ticket_unauthorized(error: &anyhow::Error) -> bool {
    // client-transport currently returns an untyped anyhow error for this status.
    error.to_string() == "connect-ticket HTTP status 401"
}

pub struct Command {
    pub cmd: Value,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

pub struct Controller {
    client: BrowserClient,
    transport: FallbackTransport,
    session: Option<TransportSession>,
    config: Config,
    tokens: Box<dyn TokenStore>,
    ephemeral: bool,
    views: Coalescer,
    started: Instant,
    retry_at: Option<Instant>,
    retry_delay: Duration,
    connection_issue: Option<&'static str>,
}

impl Controller {
    pub fn new() -> Result<Self> {
        let config = load_config()?;
        let (tokens, ephemeral) = available_store(config.instance_url.as_deref());
        Ok(Self::with_store(config, tokens, ephemeral))
    }

    fn with_store(config: Config, tokens: Box<dyn TokenStore>, ephemeral: bool) -> Self {
        Self {
            client: BrowserClient::new(),
            transport: FallbackTransport::new(),
            session: None,
            config,
            tokens,
            ephemeral,
            views: Coalescer::new(),
            started: Instant::now(),
            retry_at: None,
            retry_delay: Duration::from_millis(500),
            connection_issue: None,
        }
    }

    fn clock(&self) -> (f64, f64) {
        (
            self.started.elapsed().as_secs_f64() * 1000.,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64()
                * 1000.,
        )
    }

    fn bootstrap(&mut self) -> Result<BootstrapState> {
        let has_token = self.current_token().is_some();
        Ok(BootstrapState {
            instance_url: self.config.instance_url.clone(),
            has_token,
            ephemeral: self.ephemeral,
            allow_insecure_loopback: allow_insecure_loopback(),
        })
    }

    fn current_token(&mut self) -> Option<String> {
        let url = self.config.instance_url.as_deref()?;
        match self.tokens.get(url) {
            Ok(token) => token,
            Err(_) => {
                self.tokens = Box::new(EphemeralStore::default());
                self.ephemeral = true;
                None
            }
        }
    }

    fn clear_token(&mut self) -> bool {
        let Some(url) = self.config.instance_url.as_deref() else {
            return true;
        };
        let removed = self.tokens.delete(url).is_ok();
        if !removed {
            self.tokens = Box::new(EphemeralStore::default());
            self.ephemeral = true;
            return false;
        }
        // In-memory fallback may have replaced a previously accessible
        // keyring. Confirm removal there too before reporting local cleanup.
        !self.ephemeral || SecretServiceStore.delete(url).is_ok()
    }

    async fn reset_session(&mut self) {
        self.close().await;
        self.retry_at = None;
        self.retry_delay = Duration::from_millis(500);
        self.connection_issue = None;
        self.client = BrowserClient::new();
        self.transport = FallbackTransport::new();
        self.views = Coalescer::new();
    }

    async fn close(&mut self) {
        if let Some(mut session) = self.session.take() {
            let _ = timeout(Duration::from_secs(2), session.close()).await;
        }
        self.client.disconnected();
    }

    fn schedule_retry(&mut self) {
        self.retry_at = Some(Instant::now() + self.retry_delay);
        self.retry_delay = (self.retry_delay * 2).min(Duration::from_secs(30));
    }

    async fn lost_transport(&mut self) {
        self.close().await;
        self.connection_issue = Some("unreachable");
        self.schedule_retry();
    }

    async fn connect(&mut self, manual: bool) -> Result<()> {
        self.close().await;
        self.retry_at = None;
        self.connection_issue = None;
        let Some(token) = self.current_token() else {
            return Ok(());
        };
        let url = self
            .config
            .instance_url
            .as_deref()
            .context("instance not configured")?;
        if !url.starts_with("https://") {
            self.connection_issue = Some("https_required");
            return Ok(());
        }
        let uri = url.parse()?;
        if manual {
            // The underlying reconnect method preserves its cooldown. A fresh
            // transport clears the pin and re-probes WT with current credentials.
            self.transport = FallbackTransport::new();
        }
        match timeout(IO_TIMEOUT, self.transport.establish(&uri, &token)).await {
            Ok(Ok(session)) => {
                self.session = Some(session);
                Ok(())
            }
            Ok(Err(error)) if is_connect_ticket_unauthorized(&error) => {
                self.clear_token();
                self.transport = FallbackTransport::new();
                self.client = BrowserClient::new();
                Ok(())
            }
            Ok(Err(error)) if transport_issue(&error) == "tls_failure" => {
                self.connection_issue = Some("tls_failure");
                Ok(())
            }
            _ => {
                self.connection_issue = Some("unreachable");
                self.schedule_retry();
                Ok(())
            }
        }
    }

    async fn send_frame(&mut self, frame: &str) -> Result<()> {
        let (elapsed, wall) = self.clock();
        if !self.client.can_hand_off(frame, elapsed, wall) {
            return Ok(());
        }
        if let Some(session) = &mut self.session {
            let value = serde_json::from_str(frame)?;
            // Once a send begins, failure may mean uncertain delivery.
            self.client.handed_off(frame, elapsed, wall);
            timeout(IO_TIMEOUT, session.send_json(&value)).await??;
        }
        Ok(())
    }

    async fn send_frames(&mut self, frames: &str) -> Result<()> {
        // Preserve the core's serialized frame representation for can_hand_off.
        let frames: Vec<Box<serde_json::value::RawValue>> = serde_json::from_str(frames)?;
        for frame in frames {
            self.send_frame(frame.get()).await?;
        }
        Ok(())
    }

    async fn chat(&mut self, cmd: &Value) -> Result<Value> {
        let (elapsed, wall) = self.clock();
        let kind = cmd["type"].as_str().unwrap_or("");
        if self.session.is_none()
            && matches!(
                kind,
                "send" | "send_to" | "send_again" | "command" | "action"
            )
        {
            return Ok(json!(false));
        }
        let frame = handle_chat_command(&mut self.client, cmd, elapsed, wall);
        let sent = frame.is_some();
        let result = async {
            if matches!(kind, "select_conversation" | "open_thread" | "close_thread") {
                let reads = self.client.flush_pending_reads();
                self.send_frames(&reads).await?;
            }
            if let Some(frame) = frame {
                if kind == "flush_pending_reads" {
                    self.send_frames(&frame).await?;
                } else {
                    self.send_frame(&frame).await?;
                }
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if result.is_err() {
            self.lost_transport().await;
        }
        Ok(json!(sent))
    }

    async fn command(&mut self, cmd: Value) -> Result<Value> {
        match cmd["type"].as_str() {
            Some("bootstrap") => Ok(serde_json::to_value(self.bootstrap()?)?),
            Some("connect" | "reconnect") => {
                self.views.emitted = None;
                self.connect(cmd["type"] == "reconnect").await?;
                Ok(serde_json::to_value(self.bootstrap()?)?)
            }
            Some("disconnect") => {
                self.reset_session().await;
                Ok(json!(true))
            }
            Some("login" | "register") => {
                let url = bound_origin(self.config.instance_url.as_deref(), &cmd)?.to_owned();
                let (path, body) = if cmd["type"] == "login" {
                    ("/api/v1/auth/login", login_body(&cmd)?)
                } else {
                    if cmd.get("invite_token").is_some() {
                        invite_token(&cmd)?;
                    }
                    ("/api/v1/auth/register", register_body(&cmd)?)
                };
                let response = api(&url, Method::POST, path, None, Some(&body)).await?;
                let status = response.status().as_u16();
                let body =
                    serde_json::from_slice(&read_json_body(response).await?).unwrap_or(Value::Null);
                let result =
                    finish_auth(&mut self.tokens, &url, &mut self.ephemeral, status, &body)?;
                if result["ok"] == true {
                    self.reset_session().await;
                }
                Ok(result)
            }
            Some("list_sessions" | "revoke_session") => {
                let url = bound_origin(self.config.instance_url.as_deref(), &cmd)?.to_owned();
                let target = if cmd["type"] == "revoke_session" {
                    Some(Uuid::parse_str(
                        cmd["session_id"].as_str().context("missing session ID")?,
                    )?)
                } else {
                    None
                };
                let Some(token) = self.current_token() else {
                    self.reset_session().await;
                    return Ok(json!({"ok":false,"status":401,"code":"invalid_credentials"}));
                };
                let response = api(
                    &url,
                    Method::GET,
                    "/api/v1/auth/sessions",
                    Some(&token),
                    None,
                )
                .await?;
                let status = response.status().as_u16();
                if status == 401 {
                    self.clear_token();
                    self.reset_session().await;
                }
                if !response.status().is_success() {
                    return sanitized_auth_error(response).await;
                }
                let sessions: DeviceSessions =
                    serde_json::from_slice(&read_json_body(response).await?)?;
                let Some(target) = target else {
                    return Ok(json!({"ok":true,"devices":sessions}));
                };
                if target == sessions.current_session_id {
                    return Ok(json!({"ok":false,"status":409,"code":"current_session"}));
                }
                if !sessions.sessions.iter().any(|session| session.id == target) {
                    return Ok(json!({"ok":false,"status":404,"code":"not_found"}));
                }
                let response = api(
                    &url,
                    Method::DELETE,
                    &format!("/api/v1/auth/sessions/{target}"),
                    Some(&token),
                    None,
                )
                .await?;
                if response.status().as_u16() == 401 {
                    self.clear_token();
                    self.reset_session().await;
                }
                if response.status().is_success() {
                    Ok(json!({"ok":true}))
                } else {
                    sanitized_auth_error(response).await
                }
            }
            Some("reset_password") => {
                let url = bound_origin(self.config.instance_url.as_deref(), &cmd)?.to_owned();
                let body = reset_body(&cmd)?;
                let response =
                    api(&url, Method::POST, "/api/v1/auth/reset", None, Some(&body)).await?;
                if response.status().is_success() {
                    self.reset_session().await;
                    let local_cleared = self.clear_token();
                    Ok(json!({"ok":true,"local_cleared":local_cleared}))
                } else {
                    sanitized_auth_error(response).await
                }
            }
            Some("accept_invitation") => {
                let url = bound_origin(self.config.instance_url.as_deref(), &cmd)?.to_owned();
                let invite = invite_token(&cmd)?;
                let Some(token) = self.current_token() else {
                    return Ok(json!({"status":401,"body":{"code":"invalid_credentials"}}));
                };
                let response = api(
                    &url,
                    Method::POST,
                    &format!("/api/v1/invites/{invite}/accept"),
                    Some(&token),
                    None,
                )
                .await?;
                let status = response.status().as_u16();
                if status == 401 {
                    self.clear_token();
                    self.reset_session().await;
                }
                let body: Value =
                    serde_json::from_slice(&read_json_body(response).await?).unwrap_or(Value::Null);
                // Return only the outcome and known error code, never arbitrary response fields.
                let body = if (200..300).contains(&status) {
                    let outcome = body["status"]
                        .as_str()
                        .filter(|value| matches!(*value, "pending" | "member"))
                        .ok_or(OnboardingError("request_failed"))?;
                    json!({"status": outcome})
                } else {
                    auth_error(status, &body)
                };
                Ok(json!({"status":status,"body":body}))
            }
            Some("clear_instance") => {
                self.reset_session().await;
                let local_cleared = self.clear_token();
                self.config = clear_instance_url()?;
                (self.tokens, self.ephemeral) = available_store(None);
                if !local_cleared {
                    return Err(OnboardingError("keyring_cleanup_failed").into());
                }
                Ok(serde_json::to_value(self.bootstrap()?)?)
            }
            Some("logout") => {
                self.reset_session().await;
                let url = self.config.instance_url.clone();
                let token = url.as_deref().map(|url| self.tokens.get(url)).transpose();
                let local_cleared = self.clear_token() && token.is_ok();
                let server_revoked = match (url, token) {
                    (Some(url), Ok(Some(Some(token)))) => api(
                        &url,
                        Method::POST,
                        "/api/v1/auth/logout",
                        Some(&token),
                        None,
                    )
                    .await
                    .is_ok_and(|response| {
                        response.status().is_success() || response.status().as_u16() == 401
                    }),
                    (_, Ok(_)) => local_cleared,
                    _ => false,
                };
                Ok(json!({"local_cleared": local_cleared, "server_revoked": server_revoked}))
            }
            Some("set_instance") => {
                let raw = cmd["instance_url"]
                    .as_str()
                    .ok_or(OnboardingError("invalid_instance"))?;
                let url = normalize_instance_url(raw, allow_insecure_loopback())
                    .map_err(|_| OnboardingError("invalid_instance"))?;
                health_check(&url).await?;
                self.reset_session().await;
                self.config = save_instance_url(&url)?;
                (self.tokens, self.ephemeral) =
                    available_store(self.config.instance_url.as_deref());
                Ok(serde_json::to_value(self.bootstrap()?)?)
            }
            Some("api") => {
                let url = self
                    .config
                    .instance_url
                    .clone()
                    .context("instance not configured")?;
                let Some(token) = self.current_token() else {
                    self.reset_session().await;
                    return Ok(json!({"status":401,"body":{"code":"invalid_credentials"}}));
                };
                let method = cmd["method"].as_str().context("missing method")?.parse()?;
                let path = cmd["path"].as_str().context("missing path")?;
                // Authentication flows belong to onboarding; never expose auth tokens over IPC.
                ensure!(
                    (path == "/api/v1/invites/incoming"
                        || path.starts_with("/api/v1/invites/incoming/")
                        || path.starts_with("/api/v1/communities/"))
                        && !path.contains(['%', '\\', '?', '#'])
                        && !path.chars().any(char::is_control)
                        && !path.split('/').any(|segment| matches!(segment, "." | "..")),
                    "authentication endpoint is unavailable"
                );
                let response = api(&url, method, path, Some(&token), cmd.get("body")).await?;
                let status = response.status().as_u16();
                if status == 401 {
                    self.clear_token();
                    self.reset_session().await;
                }
                let body = if status == 204 {
                    Value::Null
                } else {
                    serde_json::from_slice(&read_json_body(response).await?)?
                };
                Ok(json!({"status":status,"body":body}))
            }
            _ => self.chat(&cmd).await,
        }
    }

    pub async fn run(mut self, mut commands: mpsc::Receiver<Command>, emit: impl Fn(&str, String)) {
        let mut ticks = interval(Duration::from_millis(250));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut views = interval(VIEW_WINDOW);
        views.set_missed_tick_behavior(MissedTickBehavior::Skip);
        self.views.mark(Instant::now());
        loop {
            tokio::select! {
                command = commands.recv() => {
                    let Some(command) = command else { break };
                    let device_auth = matches!(command.cmd["type"].as_str(), Some("list_sessions" | "revoke_session"));
                    let result = self.command(command.cmd).await.map_err(|error| transport_issue(&error).to_owned());
                    // The view that initiated the request may have been closed while
                    // HTTP was in flight. Session loss belongs to the controller,
                    // even if the caller discards the now-stale result.
                    if device_auth && result.as_ref().is_ok_and(|result| result["status"] == 401) {
                        emit("core:session_lost", String::new());
                    }
                    let _ = command.reply.send(result);
                }
                frame = async { self.session.as_mut().unwrap().recv_json().await }, if self.session.is_some() => {
                    match frame {
                        Ok(frame) => {
                            let (elapsed, wall) = self.clock();
                            let outgoing = self.client.receive(&frame.to_string(), elapsed, wall);
                            if self.client.take_session_lost() {
                                self.close().await;
                                self.retry_at = None;
                                self.clear_token();
                                self.transport = FallbackTransport::new();
                                self.client = BrowserClient::new();
                                emit("core:session_lost", String::new());
                            } else if self.client.take_reconnect() || self.send_frames(&outgoing).await.is_err() {
                                self.lost_transport().await;
                            } else if self.client.is_synchronized() {
                                self.retry_delay = Duration::from_millis(500);
                            }
                        }
                        Err(_) => self.lost_transport().await,
                    }
                }
                _ = ticks.tick() => {
                    let retrying = self.retry_at.is_some_and(|at| Instant::now() >= at);
                    if retrying {
                        self.retry_at = None;
                        if self.connect(false).await.is_ok() && self.session.is_none() && self.retry_at.is_none() && self.current_token().is_none() {
                            emit("core:session_lost", String::new());
                        }
                    }
                    let (elapsed, wall) = self.clock();
                    let (frames, changed) = self.client.tick_native(elapsed, wall);
                    if self.send_frames(&frames).await.is_err() {
                        self.lost_transport().await;
                    } else if !changed && !retrying {
                        continue;
                    }
                }
                _ = views.tick() => {
                    if let Some(view) = self.views.take(Instant::now(), || {
                        let mut view = self.client.presentation_view();
                        view["connection_issue"] = json!(self.connection_issue);
                        view["ephemeral"] = json!(self.ephemeral);
                        view.to_string()
                    }) {
                        emit("core:view_updated", view);
                    }
                    continue;
                }
            }
            self.views.mark(Instant::now());
        }
        self.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesces_latest_and_suppresses_duplicates() {
        let now = Instant::now();
        let mut coalescer = Coalescer::new();
        coalescer.mark(now);
        coalescer.mark(now + Duration::from_millis(10));
        assert_eq!(
            coalescer.take(now, || panic!("projected before deadline")),
            None
        );
        assert_eq!(
            coalescer
                .take(now + VIEW_WINDOW, || "latest".into())
                .as_deref(),
            Some("latest")
        );
        assert_eq!(
            coalescer.take(now + VIEW_WINDOW * 2, || panic!("projected idle view")),
            None
        );
        coalescer.mark(now);
        assert_eq!(coalescer.take(now + VIEW_WINDOW, || "latest".into()), None);
    }

    #[test]
    fn command_dispatch_uses_core_validation() {
        let mut client = BrowserClient::new();
        for cmd in [
            json!({"type":"send_to","id":"invalid","body":"hi"}),
            json!({"type":"command","payload":{"type":"invalid"}}),
            json!({"type":"mark_read","id":"invalid","seq":4}),
            json!({"type":"unknown"}),
        ] {
            assert!(handle_chat_command(&mut client, &cmd, 0., 0.).is_none());
        }
        assert_eq!(
            handle_chat_command(&mut client, &json!({"type":"flush_pending_reads"}), 0., 0.)
                .as_deref(),
            Some("[]")
        );
    }

    #[test]
    fn dispatches_valid_chat_commands() {
        let mut client = BrowserClient::new();
        let actor = "00000000-0000-7000-8000-000000000001";
        let peer = "00000000-0000-7000-8000-000000000002";
        let conversation = "00000000-0000-7000-8000-000000000003";
        let snapshot = "00000000-0000-7000-8000-000000000004";
        for frame in [
            json!({"type":"snapshot_begin","snapshot_id":snapshot,"account":{"account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":false}}),
            json!({"type":"snapshot_chunk","snapshot_id":snapshot,"index":0,"conversations":[{"id":conversation,"kind":"dm","version":1,"last_seq":0}],"participants":[{"conversation_id":conversation,"account_id":actor,"version":1},{"conversation_id":conversation,"account_id":peer,"version":1}],"users":[{"account_id":peer,"display_name":"Grace","version":1}]}),
            json!({"type":"snapshot_end","snapshot_id":snapshot,"chunk_count":1}),
        ] {
            client.receive(&frame.to_string(), 0., 0.);
        }
        let frame = handle_chat_command(
            &mut client,
            &json!({"type":"send_to","id":conversation,"body":"hello"}),
            0.,
            0.,
        )
        .unwrap();
        assert!(client.can_hand_off(&frame, 0., 0.));
        let value: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(value["type"], "send_message");
        assert_eq!(value["conversation_id"], conversation);
        assert_eq!(value["body"], "hello");
        let frame = handle_chat_command(
            &mut client,
            &json!({"type":"command","payload":{"type":"create_dm","username":"another"}}),
            0.,
            0.,
        )
        .unwrap();
        assert!(client.can_hand_off(&frame, 0., 0.));
        assert_eq!(
            serde_json::from_str::<Value>(&frame).unwrap()["type"],
            "create_dm"
        );
    }

    #[tokio::test]
    async fn generic_membership_ipc_cannot_redeem_link_or_access_auth() {
        let origin = "https://one.example";
        let mut tokens = EphemeralStore::default();
        tokens.set(origin, "test-token").unwrap();
        let mut controller = Controller::with_store(
            Config {
                instance_url: Some(origin.into()),
            },
            Box::new(tokens),
            false,
        );
        for path in [
            "/api/v1/invites/another-instance-token/accept",
            "/api/v1/auth/login",
            "/api/v1/invites/incoming/../token/accept",
        ] {
            let error = controller
                .command(json!({"type":"api","method":"POST","path":path}))
                .await
                .unwrap_err();
            assert_eq!(transport_issue(&error), "request_failed");
        }
    }

    #[tokio::test]
    async fn account_commands_validate_origin_and_ids_before_network() {
        let origin = "https://one.example";
        let mut tokens = EphemeralStore::default();
        tokens.set(origin, "private-test-token").unwrap();
        let mut controller = Controller::with_store(
            Config {
                instance_url: Some(origin.into()),
            },
            Box::new(tokens),
            false,
        );
        for kind in ["list_sessions", "revoke_session", "reset_password"] {
            let error = controller
                .command(json!({"type":kind,"expected_origin":"https://two.example"}))
                .await
                .unwrap_err();
            assert_eq!(transport_issue(&error), "instance_changed");
        }
        assert!(controller.command(json!({"type":"revoke_session","expected_origin":origin,"session_id":"../auth/logout"})).await.is_err());
        assert_eq!(
            controller.current_token().as_deref(),
            Some("private-test-token")
        );
        let body = reset_body(&json!({"username":"tester","code":"test-code","new_password":"test-password","token":"never-forward"})).unwrap();
        assert_eq!(
            body,
            json!({"username":"tester","code":"test-code","new_password":"test-password"})
        );
        for field in ["username", "code", "new_password"] {
            let mut bad = body.clone();
            bad[field] = Value::Null;
            assert!(reset_body(&bad).is_err());
        }
        assert!(
            controller
                .command(json!({"type":"api","method":"GET","path":"/api/v1/auth/sessions"}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn device_auth_loss_is_emitted_even_when_reply_is_discarded() {
        let origin = "https://one.example";
        let controller = Controller::with_store(
            Config {
                instance_url: Some(origin.into()),
            },
            Box::new(EphemeralStore::default()),
            false,
        );
        let (sender, receiver) = mpsc::channel(1);
        let (emit, mut events) = mpsc::unbounded_channel();
        let task = tokio::spawn(controller.run(receiver, move |name, _| {
            let _ = emit.send(name.to_owned());
        }));
        let (reply, discarded) = oneshot::channel();
        drop(discarded);
        sender
            .send(Command {
                cmd: json!({"type":"list_sessions","expected_origin":origin}),
                reply,
            })
            .await
            .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .as_deref(),
            Some("core:session_lost")
        );
        drop(sender);
        task.await.unwrap();
    }

    #[test]
    fn device_response_redacts_unapproved_fields() {
        let id = "00000000-0000-7000-8000-000000000001";
        let value = json!({"current_session_id":id,"token":"hidden","sessions":[{"id":id,"device_label":"Desktop","last_used_at":"2027-01-01","token_hash":"hidden","account_id":"hidden","current":false}]});
        let result: DeviceSessions = serde_json::from_value(value).unwrap();
        let projected = serde_json::to_value(result).unwrap();
        assert_eq!(
            projected,
            json!({"current_session_id":id,"sessions":[{"id":id,"device_label":"Desktop","created_at":null,"last_used_at":"2027-01-01","expires_at":null}]})
        );
        assert!(
            serde_json::from_value::<DeviceSessions>(
                json!({"current_session_id":"bad","sessions":[]})
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn offline_startup_retains_saved_credential_for_retry() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        drop(listener);
        let mut tokens = EphemeralStore::default();
        tokens.set(&origin, "test-saved-token").unwrap();
        let mut controller = Controller::with_store(
            Config {
                instance_url: Some(origin),
            },
            Box::new(tokens),
            false,
        );
        assert!(controller.bootstrap().unwrap().has_token);
        controller.connect(false).await.unwrap();
        assert_eq!(controller.connection_issue, Some("unreachable"));
        assert!(controller.retry_at.is_some());
        assert!(controller.bootstrap().unwrap().has_token);
    }

    #[tokio::test]
    #[ignore = "requires a disposable HTTPS owner and concurrent spec018-account-browser.mjs"]
    async fn device_security_live() {
        async fn call(sender: &mpsc::Sender<Command>, cmd: Value) -> Value {
            let (reply, result) = oneshot::channel();
            sender.send(Command { cmd, reply }).await.unwrap();
            timeout(Duration::from_secs(25), result)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        }
        async fn event(events: &mut mpsc::UnboundedReceiver<(String, String)>, expected: &str) {
            timeout(Duration::from_secs(90), async {
                while let Some((name, payload)) = events.recv().await {
                    if name == expected
                        && (expected != "core:view_updated"
                            || serde_json::from_str::<Value>(&payload).unwrap()["synchronized"]
                                == true)
                    {
                        return;
                    }
                }
                panic!("event stream ended");
            })
            .await
            .expect("expected native session event");
        }
        let origin = std::env::var("SQUELCH_TEST_ORIGIN").unwrap();
        let username = std::env::var("SQUELCH_TEST_OWNER").unwrap();
        let password = std::env::var("SQUELCH_TEST_PASSWORD").unwrap();
        let mut clients = Vec::new();
        for label in ["Spec 018 Desktop A", "Spec 018 Desktop B"] {
            let controller = Controller::with_store(
                Config {
                    instance_url: Some(origin.clone()),
                },
                Box::new(EphemeralStore::default()),
                false,
            );
            let (sender, receiver) = mpsc::channel(8);
            let (emit, events) = mpsc::unbounded_channel();
            let task = tokio::spawn(controller.run(receiver, move |name, payload| {
                let _ = emit.send((name.to_owned(), payload));
            }));
            let result = call(&sender, json!({"type":"login","expected_origin":origin,"username":username,"password":password,"device_label":label})).await;
            assert_eq!(result["ok"], true);
            assert!(result.get("token").is_none());
            call(&sender, json!({"type":"connect"})).await;
            clients.push((sender, events, task));
        }
        for (_, events, _) in &mut clients {
            event(events, "core:view_updated").await;
        }
        // Browser revokes Desktop A. Observe the real transport event and local key removal.
        event(&mut clients[0].1, "core:session_lost").await;
        assert_eq!(
            call(&clients[0].0, json!({"type":"bootstrap"})).await["has_token"],
            false
        );
        let list = call(
            &clients[1].0,
            json!({"type":"list_sessions","expected_origin":origin}),
        )
        .await;
        assert_eq!(list["ok"], true);
        let devices = &list["devices"];
        let sessions = devices["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        assert!(
            !sessions
                .iter()
                .any(|row| row["device_label"] == "Spec 018 Desktop A")
        );
        let browser = sessions
            .iter()
            .find(|row| row["device_label"] == "Browser")
            .expect("browser session");
        let target = &browser["id"];
        let current = &devices["current_session_id"];
        assert_eq!(
            call(
                &clients[1].0,
                json!({"type":"revoke_session","expected_origin":origin,"session_id":current})
            )
            .await["code"],
            "current_session"
        );
        assert_eq!(
            call(
                &clients[1].0,
                json!({"type":"revoke_session","expected_origin":origin,"session_id":target})
            )
            .await["ok"],
            true
        );
        assert_eq!(
            call(
                &clients[1].0,
                json!({"type":"revoke_session","expected_origin":origin,"session_id":target})
            )
            .await["status"],
            404
        );
        assert_eq!(
            call(&clients[1].0, json!({"type":"bootstrap"})).await["has_token"],
            true
        );
        // The browser reset invalidates the remaining native session and local cached credentials.
        event(&mut clients[1].1, "core:session_lost").await;
        assert_eq!(
            call(&clients[1].0, json!({"type":"bootstrap"})).await["has_token"],
            false
        );
        assert_eq!(call(&clients[1].0, json!({"type":"login","expected_origin":origin,"username":username,"password":password})).await["code"], "invalid_credentials");
        for (sender, _, task) in clients {
            drop(sender);
            task.await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "requires a disposable HTTPS account"]
    async fn onboarding_live_connect_recover_and_revoke() {
        let origin = std::env::var("SQUELCH_TEST_ORIGIN").unwrap();
        let username = std::env::var("SQUELCH_TEST_OWNER").unwrap();
        let password = std::env::var("SQUELCH_TEST_PASSWORD").unwrap();
        let mut controller = Controller::with_store(
            Config {
                instance_url: Some(origin.clone()),
            },
            Box::new(EphemeralStore::default()),
            false,
        );
        let result = controller
            .command(json!({
                "type":"login", "expected_origin":origin, "username":username, "password":password
            }))
            .await
            .unwrap();
        assert_eq!(result["ok"], true);
        assert!(result.get("token").is_none());
        assert!(controller.bootstrap().unwrap().has_token);
        controller.connect(false).await.unwrap();
        assert!(controller.session.is_some());
        controller.lost_transport().await;
        assert!(controller.retry_at.is_some());
        assert!(controller.bootstrap().unwrap().has_token);
        controller.connect(false).await.unwrap();
        assert!(controller.session.is_some());
        let token = controller.current_token().unwrap();
        let response = api(
            &origin,
            Method::POST,
            "/api/v1/auth/logout",
            Some(&token),
            None,
        )
        .await
        .unwrap();
        assert!(response.status().is_success());
        controller.connect(false).await.unwrap();
        assert!(!controller.bootstrap().unwrap().has_token);
        assert!(controller.session.is_none());
        assert!(controller.retry_at.is_none());
    }

    #[tokio::test]
    #[ignore = "requires a disposable HTTPS endpoint and an invalid-certificate endpoint"]
    async fn onboarding_live_health_classification() {
        let trusted = std::env::var("SQUELCH_TEST_ORIGIN").unwrap();
        let invalid = std::env::var("SQUELCH_TEST_BAD_TLS_ORIGIN").unwrap();
        health_check(&trusted)
            .await
            .expect("trusted endpoint health");
        let error = health_check(&invalid)
            .await
            .expect_err("invalid certificate must fail");
        assert_eq!(transport_issue(&error), "tls_failure");
    }

    #[test]
    fn onboarding_binds_origin_and_validates_invite() {
        let origin = "https://one.example";
        let command = json!({"expected_origin":origin,"invite_token":"abc_-123"});
        assert_eq!(bound_origin(Some(origin), &command).unwrap(), origin);
        assert_eq!(invite_token(&command).unwrap(), "abc_-123");
        assert_eq!(
            transport_issue(&bound_origin(Some("https://two.example"), &command).unwrap_err()),
            "instance_changed"
        );
        for token in ["", "../secret", "a/b", "%61", "a?b", "é"] {
            assert_eq!(
                transport_issue(&invite_token(&json!({"invite_token":token})).unwrap_err()),
                "invalid_invite"
            );
        }
        assert_eq!(
            transport_issue(&anyhow::anyhow!("https://secret.example/invite/private")),
            "request_failed"
        );
        assert_eq!(
            transport_issue(&anyhow::Error::new(rustls::Error::General(
                "certificate".into()
            ))),
            "tls_failure"
        );
    }

    #[test]
    fn nested_connector_tls_errors_are_fatal() {
        let error = std::io::Error::other(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::General("certificate".into()),
        ));
        assert_eq!(transport_issue(&anyhow::Error::new(error)), "tls_failure");
        let unreachable = std::io::Error::other("disconnected");
        assert_ne!(
            transport_issue(&anyhow::Error::new(unreachable)),
            "tls_failure"
        );
    }

    #[test]
    fn auth_request_bodies_only_include_known_fields() {
        let cmd = json!({"username":"ada","password":"password","signup_code":"code",
            "device_label":"Laptop","token":"ignored","type":"register"});
        assert_eq!(
            login_body(&cmd).unwrap(),
            json!({"username":"ada","password":"password","device_label":"Laptop"})
        );
        assert_eq!(
            register_body(&cmd).unwrap(),
            json!({"username":"ada","password":"password","device_label":"Laptop","signup_code":"code"})
        );
        assert_eq!(
            register_body(&json!({"username":"ada","password":"password","invite_token":"invite"}))
                .unwrap(),
            json!({"username":"ada","password":"password","device_label":"Squelch Desktop","invite_token":"invite"})
        );
        assert!(login_body(&json!({"username":"ada"})).is_err());
        assert!(
            register_body(&json!({"username":"ada","password":"password","invite_token":null}))
                .is_err()
        );
    }

    #[test]
    fn auth_success_stores_token_without_returning_it() {
        let mut store: Box<dyn TokenStore> = Box::new(EphemeralStore::default());
        let mut ephemeral = true;
        let url = "https://example.com";
        let body = json!({"token":"secret","session":{}});
        assert_eq!(auth_success_token(&body).as_deref(), Some("secret"));
        assert_eq!(
            finish_auth(&mut store, url, &mut ephemeral, 200, &body).unwrap(),
            json!({"ok":true,"has_token":true,"ephemeral":true})
        );
        assert_eq!(store.get(url).unwrap().as_deref(), Some("secret"));
    }

    struct LockedStore;

    impl TokenStore for LockedStore {
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn set(&mut self, _: &str, _: &str) -> Result<()> {
            anyhow::bail!("collection locked")
        }
        fn delete(&mut self, _: &str) -> Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn auth_write_failure_preserves_session_in_memory() {
        let mut store: Box<dyn TokenStore> = Box::new(LockedStore);
        let mut ephemeral = false;
        let url = "https://example.com";
        assert_eq!(store.get(url).unwrap(), None);
        for token in ["issued-once", "replacement"] {
            assert_eq!(
                finish_auth(
                    &mut store,
                    url,
                    &mut ephemeral,
                    200,
                    &json!({"token": token})
                )
                .unwrap(),
                json!({"ok":true,"has_token":true,"ephemeral":true})
            );
            assert!(ephemeral);
            assert_eq!(store.get(url).unwrap().as_deref(), Some(token));
        }
    }

    #[tokio::test]
    async fn interrupted_logout_with_locked_credential_clears_active_store() {
        struct UndeletableStore;
        impl TokenStore for UndeletableStore {
            fn get(&self, _: &str) -> Result<Option<String>> {
                Ok(Some("private-test-token".into()))
            }
            fn set(&mut self, _: &str, _: &str) -> Result<()> {
                anyhow::bail!("locked")
            }
            fn delete(&mut self, _: &str) -> Result<()> {
                anyhow::bail!("locked")
            }
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        drop(listener);
        let mut controller = Controller::with_store(
            Config {
                instance_url: Some(origin),
            },
            Box::new(UndeletableStore),
            false,
        );
        let result = controller.command(json!({"type":"logout"})).await.unwrap();
        assert_eq!(
            result,
            json!({"local_cleared":false,"server_revoked":false})
        );
        let bootstrap = controller.bootstrap().unwrap();
        assert!(!bootstrap.has_token);
        assert!(bootstrap.ephemeral);
        assert!(controller.retry_at.is_none());
        assert!(controller.session.is_none());
    }

    #[test]
    fn auth_successful_write_preserves_store_mode() {
        let mut store: Box<dyn TokenStore> = Box::new(EphemeralStore::default());
        let mut ephemeral = false;
        let url = "https://example.com";
        assert_eq!(
            finish_auth(
                &mut store,
                url,
                &mut ephemeral,
                200,
                &json!({"token": "secret"})
            )
            .unwrap(),
            json!({"ok":true,"has_token":true,"ephemeral":false})
        );
        assert!(!ephemeral);
        assert_eq!(store.get(url).unwrap().as_deref(), Some("secret"));
    }

    #[test]
    fn json_body_cap_rejects_oversized_chunks() {
        let mut body = Vec::new();
        assert!(append_json_chunk(&mut body, &vec![0; MAX_JSON_BODY_BYTES + 1]).is_err());
        assert!(body.is_empty());
        append_json_chunk(&mut body, &vec![0; MAX_JSON_BODY_BYTES - 1]).unwrap();
        append_json_chunk(&mut body, &[0]).unwrap();
        assert!(append_json_chunk(&mut body, &[0]).is_err());
        assert_eq!(body.len(), MAX_JSON_BODY_BYTES);
    }

    #[test]
    fn auth_failures_store_nothing() {
        let mut store: Box<dyn TokenStore> = Box::new(EphemeralStore::default());
        let mut ephemeral = true;
        let url = "https://example.com";
        for body in [json!({}), json!({"token":null}), json!({"token":""})] {
            assert_eq!(
                finish_auth(&mut store, url, &mut ephemeral, 200, &body).unwrap(),
                json!({"ok":false,"status":200,"code":"missing_token"})
            );
            assert_eq!(store.get(url).unwrap(), None);
        }
        assert_eq!(
            finish_auth(
                &mut store,
                url,
                &mut ephemeral,
                401,
                &json!({"token":"secret","code":"invalid_credentials"})
            )
            .unwrap(),
            json!({"ok":false,"status":401,"code":"invalid_credentials"})
        );
        assert_eq!(store.get(url).unwrap(), None);
        assert_eq!(
            auth_error(500, &json!({"code":"secret"})),
            json!({"ok":false,"status":500,"code":"request_failed"})
        );
    }

    #[test]
    fn native_headers_and_origin() {
        let client = http_client().unwrap();
        let req = request(
            &client,
            "https://example.com",
            Method::POST,
            "/api/v1/auth/logout",
            Some("secret"),
            Some(&json!({})),
        )
        .unwrap();
        assert_eq!(req.headers()["X-Squelch-Client"], "native");
        assert_eq!(req.headers()["Authorization"], "Bearer secret");
        assert!(
            request(
                &client,
                "https://example.com",
                Method::GET,
                "//evil.example",
                Some("secret"),
                None
            )
            .is_err()
        );
        let health = request(
            &client,
            "https://example.com",
            Method::GET,
            "/health",
            None,
            None,
        )
        .unwrap();
        assert!(!health.headers().contains_key("Authorization"));
    }
}
