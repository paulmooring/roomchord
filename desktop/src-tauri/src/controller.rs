use crate::{
    config::{
        Config, allow_insecure_loopback, load_config, normalize_instance_url, save_instance_url,
    },
    keyring::{TokenStore, available_store},
};
use anyhow::{Context, Result, ensure};
use chat_core::BrowserClient;
use client_transport::{fallback::FallbackTransport, session::TransportSession};
use reqwest::{Client, Method, Request, Url};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::{
    sync::{mpsc, oneshot},
    time::{MissedTickBehavior, interval, timeout},
};

const IO_TIMEOUT: Duration = Duration::from_secs(15);
const VIEW_WINDOW: Duration = Duration::from_millis(50);

#[derive(Clone, Serialize)]
pub struct BootstrapState {
    instance_url: Option<String>,
    has_token: bool,
    ephemeral: bool,
}

pub struct Coalescer {
    pending: Option<String>,
    emitted: Option<String>,
    deadline: Option<Instant>,
}

impl Coalescer {
    fn new() -> Self {
        Self {
            pending: None,
            emitted: None,
            deadline: None,
        }
    }

    fn mark(&mut self, view: String, now: Instant) {
        self.pending = Some(view);
        self.deadline.get_or_insert(now + VIEW_WINDOW);
    }

    fn take(&mut self, now: Instant) -> Option<String> {
        if now < self.deadline? {
            return None;
        }
        self.deadline = None;
        let view = self.pending.take()?;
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
    Ok(Client::builder()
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
        .header("X-Roomchord-Client", "native");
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
    ensure!(
        response.status().is_success(),
        "health check failed with HTTP {}",
        response.status()
    );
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
}

impl Controller {
    pub fn new() -> Result<Self> {
        let config = load_config()?;
        let (tokens, ephemeral) = available_store(config.instance_url.as_deref());
        Ok(Self {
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
        })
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

    fn bootstrap(&self) -> Result<BootstrapState> {
        let has_token = match &self.config.instance_url {
            Some(url) => self.tokens.get(url)?.is_some(),
            None => false,
        };
        Ok(BootstrapState {
            instance_url: self.config.instance_url.clone(),
            has_token,
            ephemeral: self.ephemeral,
        })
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
        self.schedule_retry();
    }

    async fn connect(&mut self, manual: bool) -> Result<()> {
        self.close().await;
        self.retry_at = None;
        let url = self
            .config
            .instance_url
            .as_ref()
            .context("instance not configured")?;
        let Some(token) = self.tokens.get(url)? else {
            return Ok(());
        };
        ensure!(
            url.starts_with("https://"),
            "native realtime transport requires HTTPS"
        );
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
            Ok(Err(error)) if error.to_string() == "connect-ticket HTTP status 401" => {
                self.tokens.delete(url)?;
                self.transport = FallbackTransport::new();
                self.client = BrowserClient::new();
                Ok(())
            }
            _ => {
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
                self.close().await;
                self.retry_at = None;
                self.client = BrowserClient::new();
                self.transport = FallbackTransport::new();
                Ok(json!(true))
            }
            Some("logout") => {
                self.close().await;
                self.retry_at = None;
                self.client = BrowserClient::new();
                self.transport = FallbackTransport::new();
                if let Some(url) = &self.config.instance_url {
                    let token = self.tokens.get(url)?;
                    self.tokens.delete(url)?;
                    if let Some(token) = token {
                        api(url, Method::POST, "/api/v1/auth/logout", Some(&token), None)
                            .await?
                            .error_for_status()?;
                    }
                }
                Ok(json!(true))
            }
            Some("set_instance") => {
                let url = cmd["instance_url"]
                    .as_str()
                    .context("missing instance URL")?;
                health_check(url).await?;
                self.close().await;
                self.retry_at = None;
                self.client = BrowserClient::new();
                self.transport = FallbackTransport::new();
                self.config = save_instance_url(url)?;
                (self.tokens, self.ephemeral) =
                    available_store(self.config.instance_url.as_deref());
                Ok(serde_json::to_value(self.bootstrap()?)?)
            }
            Some("api") => {
                let url = self
                    .config
                    .instance_url
                    .as_ref()
                    .context("instance not configured")?;
                let token = self.tokens.get(url)?.context("sign in required")?;
                let method = cmd["method"].as_str().context("missing method")?.parse()?;
                let path = cmd["path"].as_str().context("missing path")?;
                // Authentication flows belong to onboarding; never expose auth tokens over IPC.
                ensure!(
                    (path.starts_with("/api/v1/invites/")
                        || path.starts_with("/api/v1/communities/"))
                        && !path.contains(['%', '\\', '?', '#'])
                        && !path.chars().any(char::is_control)
                        && !path.split('/').any(|segment| matches!(segment, "." | "..")),
                    "authentication endpoint is unavailable"
                );
                let response = api(url, method, path, Some(&token), cmd.get("body")).await?;
                let status = response.status().as_u16();
                let body = if status == 204 {
                    Value::Null
                } else {
                    response.json().await?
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
        loop {
            tokio::select! {
                command = commands.recv() => {
                    let Some(command) = command else { break };
                    let result = self.command(command.cmd).await.map_err(|error| error.to_string());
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
                                if let Some(url) = &self.config.instance_url {
                                    let _ = self.tokens.delete(url);
                                }
                                self.transport = FallbackTransport::new();
                                self.client = BrowserClient::new();
                                emit("core:session_lost", String::new());
                            } else if self.client.take_reconnect() || self.send_frames(&outgoing).await.is_err() {
                                self.lost_transport().await;
                            } else if serde_json::from_str::<Value>(&self.client.view()).is_ok_and(|view| view["synchronized"] == true) {
                                self.retry_delay = Duration::from_millis(500);
                            }
                        }
                        Err(_) => self.lost_transport().await,
                    }
                }
                _ = ticks.tick() => {
                    if self.retry_at.is_some_and(|at| Instant::now() >= at) {
                        self.retry_at = None;
                        if self.connect(false).await.is_ok() && self.session.is_none() && self.retry_at.is_none() {
                            emit("core:session_lost", String::new());
                        }
                    }
                    let (elapsed, wall) = self.clock();
                    let frames = self.client.tick(elapsed, wall);
                    if self.send_frames(&frames).await.is_err() { self.lost_transport().await; }
                }
                _ = views.tick() => {
                    if let Some(view) = self.views.take(Instant::now()) {
                        emit("core:view_updated", view);
                    }
                    continue;
                }
            }
            self.views.mark(self.client.view(), Instant::now());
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
        coalescer.mark("first".into(), now);
        coalescer.mark("latest".into(), now + Duration::from_millis(10));
        assert_eq!(coalescer.take(now), None);
        assert_eq!(coalescer.take(now + VIEW_WINDOW).as_deref(), Some("latest"));
        coalescer.mark("latest".into(), now);
        assert_eq!(coalescer.take(now + VIEW_WINDOW), None);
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
        assert_eq!(req.headers()["X-Roomchord-Client"], "native");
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
