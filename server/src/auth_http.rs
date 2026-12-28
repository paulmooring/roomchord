use std::net::{IpAddr, SocketAddr};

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
}

const SESSION_COOKIE_NAME: &str = "__Host-rc_session";

pub fn router(auth: Auth, trusted_proxy: bool) -> Router {
    Router::new()
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/sessions", get(list_sessions))
        .route("/api/v1/auth/sessions/{id}", delete(delete_session))
        .route("/api/v1/auth/password", post(change_password))
        .route("/api/v1/auth/reset", post(reset))
        .route("/api/v1/auth/connect-ticket", post(connect_ticket))
        .with_state(AuthState {
            auth,
            trusted_proxy,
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
    #[serde(alias = "code")]
    signup_code: String,
    device_label: String,
}

async fn register(
    State(state): State<AuthState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<RegisterBody>,
) -> Result<Response, ApiError> {
    let kind = client_kind(&headers)?;
    let _ = credential_token(&headers, kind)?;
    let ip = client_ip(&headers, addr, state.trusted_proxy);
    if let Err(retry_after) = state.auth.throttle.check_ip(ip) {
        return Err(ApiError::rate_limited(retry_after));
    }

    let (session, token) = state
        .auth
        .register(
            &body.username,
            &body.password,
            &body.signup_code,
            &body.device_label,
        )
        .await?;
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
