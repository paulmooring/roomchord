use crate::{
    chat::Chat,
    store::{self, InviteIdentity, InviteOperation},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::{Auth, AuthError, Session, SessionInfo};

#[derive(Clone)]
pub struct AuthState {
    pub auth: Auth,
    pub trusted_proxy: bool,
    chat: Chat,
    preview_limit: Arc<crate::throttle::Throttle>,
    direct_limit: Arc<Mutex<HashMap<Uuid, VecDeque<Instant>>>>,
}

const SESSION_COOKIE_NAME: &str = "__Host-rc_session";

pub fn router(auth: Auth, trusted_proxy: bool, chat: Chat) -> Router {
    Router::new()
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/sessions", get(list_sessions))
        .route("/api/v1/auth/sessions/{id}", delete(delete_session))
        .route("/api/v1/auth/password", post(change_password))
        .route("/api/v1/auth/reset", post(reset))
        .route("/api/v1/auth/connect-ticket", post(connect_ticket))
        .route("/api/v1/invites/{token}", get(preview_invite))
        .route("/api/v1/invites/{token}/accept", post(accept_link))
        .route("/api/v1/invites/incoming", get(incoming_invites))
        .route("/api/v1/invites/incoming/{id}/accept", post(accept_direct))
        .route(
            "/api/v1/invites/incoming/{id}/decline",
            post(decline_direct),
        )
        .route(
            "/api/v1/communities/{id}/invites",
            get(list_invites).post(create_invite),
        )
        .route(
            "/api/v1/communities/{id}/invites/{invite_id}",
            delete(revoke_invite),
        )
        .route("/api/v1/communities/{id}/join-requests", get(list_requests))
        .route(
            "/api/v1/communities/{id}/join-requests/{req_id}/approve",
            post(approve_request),
        )
        .route(
            "/api/v1/communities/{id}/join-requests/{req_id}/reject",
            post(reject_request),
        )
        .layer(axum::middleware::from_fn(no_store))
        .with_state(AuthState {
            auth,
            trusted_proxy,
            chat,
            preview_limit: Arc::new(crate::throttle::Throttle::new(4096)),
            direct_limit: Default::default(),
        })
}

struct ApiError {
    status: StatusCode,
    code: &'static str,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            retry_after: None,
        }
    }

    fn retry_after(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    fn ambiguous_credentials() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "ambiguous_credentials")
    }

    fn rate_limited(retry_after: u64) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited").retry_after(retry_after)
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(%error, "auth request failed");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = serde_json::json!({
            "code": self.code,
            "message": self.code.replace('_', " "),
            "retryable": self.retry_after.is_some(),
        });
        if let Some(seconds) = self.retry_after {
            body["retry_after_ms"] = seconds.saturating_mul(1000).into();
        }
        let mut response = (self.status, Json(body)).into_response();
        if let Some(seconds) = self.retry_after
            && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::InvalidCredentials => {
                Self::new(StatusCode::UNAUTHORIZED, "invalid_credentials")
            }
            AuthError::InvalidUsername(message) => {
                tracing::debug!(message, "invalid username");
                Self::new(StatusCode::BAD_REQUEST, "invalid_username")
            }
            AuthError::InvalidPassword(message) => {
                tracing::debug!(message, "invalid password");
                Self::new(StatusCode::BAD_REQUEST, "invalid_password")
            }
            AuthError::InvalidInvite => Self::new(StatusCode::BAD_REQUEST, "invalid_invite"),
            AuthError::Forbidden => Self::new(StatusCode::FORBIDDEN, "forbidden"),
            AuthError::NotFound => Self::new(StatusCode::NOT_FOUND, "not_found"),
            AuthError::Conflict => Self::new(StatusCode::CONFLICT, "conflict"),
            AuthError::BadRequest => Self::new(StatusCode::BAD_REQUEST, "bad_request"),
            AuthError::InvalidCode => Self::new(StatusCode::BAD_REQUEST, "invalid_code"),
            AuthError::UsernameTaken => Self::new(StatusCode::CONFLICT, "username_taken"),
            AuthError::Busy => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "server_busy").retry_after(1)
            }
            AuthError::Internal(error) => Self::internal(error),
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::internal(error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClientKind {
    Web,
    Native,
}

fn client_kind(headers: &HeaderMap) -> Result<ClientKind, ApiError> {
    let value = headers
        .get("x-roomchord-client")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_client"))?;
    match value {
        "web" => Ok(ClientKind::Web),
        "native" => Ok(ClientKind::Native),
        _ => Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_client")),
    }
}

fn authorization_token(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .map_err(|_| ApiError::ambiguous_credentials())?;
    let token = value
        .strip_prefix("Bearer ")
        .ok_or_else(ApiError::ambiguous_credentials)?;
    if token.is_empty() {
        return Err(ApiError::ambiguous_credentials());
    }
    Ok(Some(token.to_string()))
}

/// Returns every value for the named cookie, in header order.
fn cookie_values(headers: &HeaderMap, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    for value in headers.get_all(header::COOKIE) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for part in value.split(';') {
            let Some((key, value)) = part.trim().split_once('=') else {
                continue;
            };
            if key == name {
                values.push(value.to_string());
            }
        }
    }
    values
}

fn credential_token(headers: &HeaderMap, kind: ClientKind) -> Result<Option<String>, ApiError> {
    let has_authorization = headers.contains_key(header::AUTHORIZATION);
    let cookie = cookie_values(headers, SESSION_COOKIE_NAME);

    // Reject duplicate session cookies so a stale or attacker-set cookie
    // cannot shadow the real one.
    if cookie.len() > 1 {
        return Err(ApiError::ambiguous_credentials());
    }

    match kind {
        ClientKind::Web => {
            if has_authorization {
                return Err(ApiError::ambiguous_credentials());
            }
            Ok(cookie.into_iter().next())
        }
        ClientKind::Native => {
            if !cookie.is_empty() {
                return Err(ApiError::ambiguous_credentials());
            }
            if has_authorization {
                authorization_token(headers)
            } else {
                Ok(None)
            }
        }
    }
}

async fn require_session(
    auth: &Auth,
    headers: &HeaderMap,
) -> Result<(ClientKind, String, Session), ApiError> {
    let kind = client_kind(headers)?;
    let token = credential_token(headers, kind)?;
    let Some(token) = token else {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    let Some(session) = auth.validate_session_token(&token).await? else {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    Ok((kind, token, session))
}

pub(crate) fn client_ip(headers: &HeaderMap, addr: SocketAddr, trusted_proxy: bool) -> IpAddr {
    if trusted_proxy
        && let Some(value) = headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
        && let Some(first) = value.split(',').next()
        && let Ok(ip) = first.trim().parse::<IpAddr>()
    {
        return ip;
    }
    addr.ip()
}

fn set_session_cookie(response: &mut Response, token: &str) {
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; Secure; SameSite=Strict; Path=/"
    )) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn clear_session_cookie(response: &mut Response) {
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE_NAME}=; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=0"
    )) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

#[derive(Serialize)]
struct SessionResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    session: SessionInfo,
}

fn session_response(kind: ClientKind, payload: SessionResponse, token: &str) -> Response {
    let mut response = Json(payload).into_response();
    if kind == ClientKind::Web {
        set_session_cookie(&mut response, token);
    }
    response
}

#[derive(Deserialize)]
struct RegisterBody {
    username: String,
    password: String,
    #[serde(default, alias = "code", deserialize_with = "present_string")]
    signup_code: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    invite_token: Option<String>,
    device_label: String,
}

// An omitted credential is allowed; an explicitly supplied credential must
// be a string. This also prevents a null legacy alias from bypassing exclusivity.
fn present_string<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    String::deserialize(value).map(Some)
}

async fn register(
    State(state): State<AuthState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<RegisterBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let kind = client_kind(&headers)?;
    let _ = credential_token(&headers, kind)?;
    let ip = client_ip(&headers, addr, state.trusted_proxy);
    if let Err(retry_after) = state.auth.throttle.check_ip(ip) {
        return Err(ApiError::rate_limited(retry_after));
    }

    let Json(body) = body.map_err(|_| AuthError::BadRequest)?;
    let (session, token) = match (body.signup_code, body.invite_token) {
        (Some(code), None) => {
            state
                .auth
                .register(&body.username, &body.password, &code, &body.device_label)
                .await?
        }
        (None, Some(token)) => {
            let original = body.username.trim().to_owned();
            let normalized =
                crate::auth::normalize_username(&original).map_err(AuthError::InvalidUsername)?;
            crate::auth::validate_password(&body.password, &normalized)
                .map_err(AuthError::InvalidPassword)?;
            let identity = InviteIdentity::link(&token)?;
            let (scope, id, _) = identity.discover(&state.auth.pool, true).await?;
            let hash = state.auth.hash_with_gate(&body.password).await?;
            let mutation = state
                .chat
                .invitation(
                    scope,
                    Uuid::now_v7(),
                    InviteOperation::Register {
                        id,
                        identity,
                        original,
                        normalized,
                        hash,
                        device: body.device_label,
                    },
                )
                .await?;
            let (session_id, token) = mutation
                .session
                .ok_or_else(|| ApiError::internal("missing registration session"))?;
            (state.auth.session_info(session_id, true).await?, token)
        }
        _ => return Err(AuthError::BadRequest.into()),
    };
    let payload = SessionResponse {
        token: (kind == ClientKind::Native).then(|| token.clone()),
        session,
    };
    Ok(session_response(kind, payload, &token))
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
    device_label: String,
}

async fn login(
    State(state): State<AuthState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    let kind = client_kind(&headers)?;
    let _ = credential_token(&headers, kind)?;
    let ip = client_ip(&headers, addr, state.trusted_proxy);
    if let Err(retry_after) = state.auth.throttle.check_ip(ip) {
        return Err(ApiError::rate_limited(retry_after));
    }

    let (session, token) = state
        .auth
        .login(&body.username, &body.password, &body.device_label)
        .await?;
    let payload = SessionResponse {
        token: (kind == ClientKind::Native).then(|| token.clone()),
        session,
    };
    Ok(session_response(kind, payload, &token))
}

async fn logout(State(state): State<AuthState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let (kind, _token, session) = require_session(&state.auth, &headers).await?;
    state.auth.logout(session.id, session.account_id).await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    if kind == ClientKind::Web {
        clear_session_cookie(&mut response);
    }
    Ok(response)
}

async fn list_sessions(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (_kind, _token, session) = require_session(&state.auth, &headers).await?;
    let sessions = state
        .auth
        .list_sessions(session.account_id, session.id)
        .await?;
    Ok(Json(SessionsResponse {
        sessions,
        current_session_id: session.id,
    })
    .into_response())
}

#[derive(Serialize)]
struct SessionsResponse {
    sessions: Vec<SessionInfo>,
    current_session_id: Uuid,
}

async fn delete_session(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let (_kind, _token, session) = require_session(&state.auth, &headers).await?;
    let revoked = state
        .auth
        .revoke_session(session_id, session.account_id)
        .await?;
    if !revoked {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not_found"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct PasswordBody {
    current_password: String,
    new_password: String,
}

async fn change_password(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(body): Json<PasswordBody>,
) -> Result<Response, ApiError> {
    let (_kind, _token, session) = require_session(&state.auth, &headers).await?;
    state
        .auth
        .change_password(
            session.id,
            session.account_id,
            &body.current_password,
            &body.new_password,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct ResetBody {
    username: String,
    #[serde(alias = "reset_code")]
    code: String,
    new_password: String,
}

async fn reset(
    State(state): State<AuthState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<ResetBody>,
) -> Result<Response, ApiError> {
    let kind = client_kind(&headers)?;
    let _ = credential_token(&headers, kind)?;
    let ip = client_ip(&headers, addr, state.trusted_proxy);
    if let Err(retry_after) = state.auth.throttle.check_ip(ip) {
        return Err(ApiError::rate_limited(retry_after));
    }

    state
        .auth
        .reset_password(&body.username, &body.code, &body.new_password)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Serialize)]
struct ConnectTicketResponse {
    ticket: String,
    expires_in: u64,
}

async fn connect_ticket(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (_kind, _token, session) = require_session(&state.auth, &headers).await?;
    let (ticket, expires_in) = state.auth.issue_ticket(session.id, session.account_id);
    Ok(Json(ConnectTicketResponse { ticket, expires_in }).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn shared_error_envelope() {
        let response = ApiError::ambiguous_credentials().into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"code":"ambiguous_credentials", "message":"ambiguous credentials", "retryable":false})
        );

        let response = ApiError::rate_limited(3).into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "3");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"code":"rate_limited", "message":"rate limited", "retryable":true, "retry_after_ms":3000})
        );
    }
}

async fn no_store(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn preview_invite(
    State(state): State<AuthState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    token: Result<Path<String>, axum::extract::rejection::PathRejection>,
) -> Result<Json<Value>, ApiError> {
    state
        .preview_limit
        .check_ip(client_ip(&headers, addr, state.trusted_proxy))
        .map_err(ApiError::rate_limited)?;
    let invalid = |error| match error {
        AuthError::InvalidInvite => ApiError::new(StatusCode::NOT_FOUND, "invalid_invite"),
        other => other.into(),
    };
    let Path(token) = token.map_err(|_| invalid(AuthError::InvalidInvite))?;
    let identity = InviteIdentity::link(&token).map_err(invalid)?;
    let (_, _, preview) = identity
        .discover(&state.auth.pool, true)
        .await
        .map_err(invalid)?;
    Ok(Json(preview))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum CreateInvite {
    Link {
        #[serde(default = "default_expiry")]
        expires_in: Option<i32>,
        max_uses: Option<i32>,
    },
    Direct {
        username: String,
        #[serde(default = "default_direct_expiry")]
        expires_in: i32,
    },
}

fn default_direct_expiry() -> i32 {
    7 * 24 * 60 * 60
}
fn default_expiry() -> Option<i32> {
    Some(default_direct_expiry())
}

async fn create_invite(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
    body: Result<Json<CreateInvite>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path(scope) = path.map_err(|_| AuthError::BadRequest)?;
    let Json(body) = body.map_err(|_| AuthError::BadRequest)?;
    let actor = session.account_id;
    let (kind, username, token, digest, expires, max_uses) = match body {
        CreateInvite::Link {
            expires_in,
            max_uses,
        } => {
            if expires_in.is_some_and(|v| v < 0) || max_uses.is_some_and(|v| v <= 0) {
                return Err(AuthError::BadRequest.into());
            }
            let token = crate::auth::new_code();
            let digest = crate::auth::token_hash(&token);
            (
                "link",
                None,
                Some(token),
                Some(digest),
                expires_in,
                max_uses,
            )
        }
        CreateInvite::Direct {
            username,
            expires_in,
        } => {
            if expires_in <= 0 {
                return Err(AuthError::BadRequest.into());
            }
            check_direct_limit(&state, actor)?;
            let name =
                crate::auth::normalize_username(&username).map_err(|_| AuthError::NotFound)?;
            ("direct", Some(name), None, None, Some(expires_in), Some(1))
        }
    };
    let mut result = state
        .chat
        .invitation(
            scope,
            actor,
            InviteOperation::Create {
                kind: kind.to_owned(),
                username,
                digest,
                expires,
                max_uses,
            },
        )
        .await?
        .response;
    if let Some(token) = token {
        let origin = state.chat.origin.to_str().map_err(ApiError::internal)?;
        result["share_url"] = json!(format!("{}/invite/{token}", origin.trim_end_matches('/')));
    }
    Ok((StatusCode::CREATED, Json(result)))
}

fn check_direct_limit(state: &AuthState, actor: Uuid) -> Result<(), ApiError> {
    let now = Instant::now();
    let window = Duration::from_secs(60);
    let mut buckets = state.direct_limit.lock().unwrap();
    buckets.retain(|_, attempts| {
        attempts
            .back()
            .is_some_and(|t| now.duration_since(*t) < window)
    });
    if buckets.len() >= 4096 && !buckets.contains_key(&actor) {
        return Err(ApiError::rate_limited(60));
    }
    let attempts = buckets.entry(actor).or_default();
    while attempts
        .front()
        .is_some_and(|t| now.duration_since(*t) >= window)
    {
        attempts.pop_front();
    }
    if attempts.len() >= 10 {
        return Err(ApiError::rate_limited(
            window
                .saturating_sub(now.duration_since(attempts[0]))
                .as_secs()
                .max(1),
        ));
    }
    attempts.push_back(now);
    Ok(())
}

async fn list_invites(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path(scope) = path.map_err(|_| AuthError::BadRequest)?;
    Ok(Json(
        store::invite_list(&state.auth.pool, session.account_id, Some(scope), false).await?,
    ))
}
async fn incoming_invites(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    Ok(Json(
        store::invite_list(&state.auth.pool, session.account_id, None, false).await?,
    ))
}
async fn list_requests(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path(scope) = path.map_err(|_| AuthError::BadRequest)?;
    Ok(Json(
        store::invite_list(&state.auth.pool, session.account_id, Some(scope), true).await?,
    ))
}
async fn revoke_invite(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
) -> Result<StatusCode, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path((scope, id)) = path.map_err(|_| AuthError::BadRequest)?;
    state
        .chat
        .invitation(scope, session.account_id, InviteOperation::Revoke(id))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn decline_direct(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
) -> Result<StatusCode, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path(id) = path.map_err(|_| AuthError::BadRequest)?;
    let identity = InviteIdentity::Direct(id, session.account_id);
    let (scope, _, _) = identity
        .discover(&state.auth.pool, false)
        .await
        .map_err(|e| match e {
            AuthError::InvalidInvite => AuthError::NotFound,
            other => other,
        })?;
    state
        .chat
        .invitation(scope, session.account_id, InviteOperation::Decline(id))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn accept_link(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path(token) = path.map_err(|_| AuthError::InvalidInvite)?;
    accept(&state, session.account_id, InviteIdentity::link(&token)?).await
}
async fn accept_direct(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path(id) = path.map_err(|_| AuthError::InvalidInvite)?;
    accept(
        &state,
        session.account_id,
        InviteIdentity::Direct(id, session.account_id),
    )
    .await
}
async fn accept(
    state: &AuthState,
    actor: Uuid,
    identity: InviteIdentity,
) -> Result<Json<Value>, ApiError> {
    let (scope, id, _) = identity.discover(&state.auth.pool, false).await?;
    Ok(Json(
        state
            .chat
            .invitation(scope, actor, InviteOperation::Accept { id, identity })
            .await?
            .response,
    ))
}
async fn approve_request(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
) -> Result<StatusCode, ApiError> {
    review(state, headers, path, true).await
}
async fn reject_request(
    State(state): State<AuthState>,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
) -> Result<StatusCode, ApiError> {
    review(state, headers, path, false).await
}
async fn review(
    state: AuthState,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
    approve: bool,
) -> Result<StatusCode, ApiError> {
    let (_, _, session) = require_session(&state.auth, &headers).await?;
    let Path((scope, id)) = path.map_err(|_| AuthError::BadRequest)?;
    state
        .chat
        .invitation(
            scope,
            session.account_id,
            InviteOperation::Review { id, approve },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
