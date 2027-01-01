use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::throttle::{HashGate, HashGateError, Throttle};

#[allow(dead_code)]
const SESSION_IDLE_DAYS: i64 = 30;
const TICKET_TTL: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum AuthError {
    InvalidCredentials,
    InvalidUsername(&'static str),
    InvalidPassword(&'static str),
    InvalidCode,
    InvalidInvite,
    Forbidden,
    NotFound,
    Conflict,
    BadRequest,
    UsernameTaken,
    Busy,
    Internal(anyhow::Error),
}

impl AuthError {
    pub(crate) fn internal(error: impl Into<anyhow::Error>) -> Self {
        Self::Internal(error.into())
    }
}

impl From<sqlx::Error> for AuthError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<HashGateError> for AuthError {
    fn from(error: HashGateError) -> Self {
        match error {
            HashGateError::Busy => Self::Busy,
            HashGateError::Join => Self::Internal(anyhow!("password hashing task failed")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: Uuid,
    pub account_id: Uuid,
    #[allow(dead_code)]
    pub device_label: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub device_label: String,
    pub created_at: String,
    pub last_used_at: String,
    pub expires_at: String,
    pub current: bool,
}

#[derive(Debug, Clone)]
pub struct TicketMeta {
    pub session_id: Uuid,
    pub account_id: Uuid,
}

struct Ticket {
    session_id: Uuid,
    account_id: Uuid,
    expires_at: Instant,
}

pub struct TicketStore {
    tickets: Mutex<HashMap<Vec<u8>, Ticket>>,
}

impl TicketStore {
    fn new() -> Self {
        Self {
            tickets: Mutex::new(HashMap::new()),
        }
    }

    fn issue(&self, session_id: Uuid, account_id: Uuid) -> (String, u64) {
        let ticket = new_token();
        let key = code_hash(&ticket);
        let expires_at = Instant::now() + TICKET_TTL;
        let mut tickets = self.tickets.lock().unwrap();
        let now = Instant::now();
        tickets.retain(|_, ticket| ticket.expires_at > now);

        // Cap tickets per session at four so a single session cannot grow the
        // in-memory store without bound; evict the oldest before issuing.
        let session_tickets: Vec<(Vec<u8>, Instant)> = tickets
            .iter()
            .filter(|(_, t)| t.session_id == session_id)
            .map(|(k, t)| (k.clone(), t.expires_at))
            .collect();
        if session_tickets.len() >= 4
            && let Some((oldest_key, _)) = session_tickets
                .into_iter()
                .min_by_key(|(_, expires)| *expires)
        {
            tickets.remove(&oldest_key);
        }

        tickets.insert(
            key,
            Ticket {
                session_id,
                account_id,
                expires_at,
            },
        );
        (ticket, TICKET_TTL.as_secs())
    }

    fn redeem(&self, ticket: &str) -> Option<TicketMeta> {
        let key = code_hash(ticket);
        let mut tickets = self.tickets.lock().unwrap();
        let ticket = tickets.remove(&key)?;
        if ticket.expires_at <= Instant::now() {
            return None;
        }
        Some(TicketMeta {
            session_id: ticket.session_id,
            account_id: ticket.account_id,
        })
    }
}

#[derive(Clone)]
pub struct Auth {
    pub pool: PgPool,
    pub throttle: Arc<Throttle>,
    gate: HashGate,
    tickets: Arc<TicketStore>,
    #[cfg(test)]
    hash_attempts: Arc<std::sync::atomic::AtomicUsize>,
}

impl Auth {
    pub fn new(
        pool: PgPool,
        max_concurrent_hashes: usize,
        max_hash_waiters: usize,
        throttle_capacity: usize,
    ) -> Self {
        Self {
            pool,
            throttle: Arc::new(Throttle::new(throttle_capacity)),
            gate: HashGate::new(max_concurrent_hashes, max_hash_waiters),
            tickets: Arc::new(TicketStore::new()),
            #[cfg(test)]
            hash_attempts: Default::default(),
        }
    }

    pub fn spawn_sweeper(&self) {
        self.throttle.clone().spawn_sweeper();
    }

    pub async fn login(
        &self,
        username: &str,
        password: &str,
        device_label: &str,
    ) -> Result<(SessionInfo, String), AuthError> {
        let mut throttle_key = username.trim().to_ascii_lowercase();
        let delay = self.throttle.username_delay(&throttle_key);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }

        let normalized = match normalize_username(username) {
            Ok(normalized) => normalized,
            Err(_) => {
                self.dummy_verify(password).await?;
                self.throttle.record_username_failure(&throttle_key);
                return Err(AuthError::InvalidCredentials);
            }
        };
        throttle_key = normalized.clone();

        let row: Option<(Uuid, Option<String>, i64)> = sqlx::query_as(
            "SELECT id, password_hash, credential_epoch
             FROM accounts
             WHERE username_lower = $1",
        )
        .bind(&normalized)
        .fetch_optional(&self.pool)
        .await?;

        let Some((account_id, stored_hash, read_epoch)) = row else {
            self.dummy_verify(password).await?;
            self.throttle.record_username_failure(&throttle_key);
            return Err(AuthError::InvalidCredentials);
        };

        let verified = match stored_hash.as_deref() {
            Some(hash) => self.verify_with_gate(hash, password).await?,
            None => {
                self.dummy_verify(password).await?;
                false
            }
        };

        if !verified {
            self.throttle.record_username_failure(&throttle_key);
            return Err(AuthError::InvalidCredentials);
        }

        let rehash = if stored_hash.as_deref().is_some_and(needs_rehash) {
            Some(self.hash_with_gate(password).await?)
        } else {
            None
        };

        let mut tx = self.pool.begin().await?;
        let epoch: Option<i64> =
            sqlx::query_scalar("SELECT credential_epoch FROM accounts WHERE id = $1 FOR UPDATE")
                .bind(account_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(epoch) = epoch else {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCredentials);
        };
        if epoch != read_epoch {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCredentials);
        }

        if let Some(new_hash) = rehash {
            sqlx::query("UPDATE accounts SET password_hash = $2 WHERE id = $1")
                .bind(account_id)
                .bind(new_hash)
                .execute(&mut *tx)
                .await?;
        }

        let (session_id, token) = create_session_tx(&mut tx, account_id, device_label).await?;
        tx.commit().await?;
        self.throttle.record_username_success(&throttle_key);

        let info = self.session_info(session_id, true).await?;
        Ok((info, token))
    }

    pub async fn register(
        &self,
        username: &str,
        password: &str,
        signup_code: &str,
        device_label: &str,
    ) -> Result<(SessionInfo, String), AuthError> {
        let original = username.trim().to_string();
        let normalized = normalize_username(&original).map_err(AuthError::InvalidUsername)?;
        validate_password(password, &normalized).map_err(AuthError::InvalidPassword)?;

        let code_digest = code_hash(signup_code);
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM signup_codes
                WHERE code_hash = $1 AND used_at IS NULL AND expires_at > now()
            )",
        )
        .bind(&code_digest)
        .fetch_one(&self.pool)
        .await?;
        if !valid {
            return Err(AuthError::InvalidCode);
        }

        let password_hash = self.hash_with_gate(password).await?;

        let mut tx = self.pool.begin().await?;
        let code_id: Option<Uuid> = sqlx::query_scalar(
            "UPDATE signup_codes
             SET used_at = now()
             WHERE code_hash = $1 AND used_at IS NULL AND expires_at > now()
             RETURNING id",
        )
        .bind(&code_digest)
        .fetch_optional(&mut *tx)
        .await?;
        if code_id.is_none() {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCode);
        }

        let account_id = Uuid::now_v7();
        insert_account(&mut tx, account_id, &original, &normalized, &password_hash).await?;

        let (session_id, token) = create_session_tx(&mut tx, account_id, device_label).await?;
        tx.commit().await?;

        let info = self.session_info(session_id, true).await?;
        Ok((info, token))
    }

    pub async fn change_password(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        let row: Option<(String, Option<String>, i64)> = sqlx::query_as(
            "SELECT username_lower, password_hash, credential_epoch
             FROM accounts
             WHERE id = $1",
        )
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((username_lower, stored_hash, read_epoch)) = row else {
            return Err(AuthError::InvalidCredentials);
        };
        validate_password(new_password, &username_lower).map_err(AuthError::InvalidPassword)?;
        let Some(stored_hash) = stored_hash else {
            return Err(AuthError::InvalidCredentials);
        };

        if !self
            .verify_with_gate(&stored_hash, current_password)
            .await?
        {
            return Err(AuthError::InvalidCredentials);
        }

        let new_hash = self.hash_with_gate(new_password).await?;

        let mut tx = self.pool.begin().await?;
        // Lock the account row and revalidate the authorizing session under the
        // same transaction so a revoked session cannot commit a password
        // change (e.g. after a reset code was issued and all sessions
        // revoked without bumping the account epoch).
        let epoch: Option<i64> =
            sqlx::query_scalar("SELECT credential_epoch FROM accounts WHERE id = $1 FOR UPDATE")
                .bind(account_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(epoch) = epoch else {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCredentials);
        };
        if epoch != read_epoch {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCredentials);
        }

        let session_live: Option<(bool,)> = sqlx::query_as(
            "SELECT revoked_at IS NULL
             FROM sessions
             WHERE id = $1 AND account_id = $2 FOR UPDATE",
        )
        .bind(session_id)
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((live,)) = session_live else {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCredentials);
        };
        if !live {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCredentials);
        }

        sqlx::query(
            "UPDATE accounts
             SET password_hash = $2, credential_epoch = credential_epoch + 1
             WHERE id = $1",
        )
        .bind(account_id)
        .bind(new_hash)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE sessions
             SET revoked_at = now()
             WHERE account_id = $1 AND id <> $2 AND revoked_at IS NULL",
        )
        .bind(account_id)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE reset_codes
             SET used_at = now()
             WHERE account_id = $1 AND used_at IS NULL",
        )
        .bind(account_id)
        .execute(&mut *tx)
        .await?;

        notify_session_revoked(&mut tx, account_id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn reset_password(
        &self,
        username: &str,
        code: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        let normalized = normalize_username(username).map_err(AuthError::InvalidUsername)?;
        validate_password(new_password, &normalized).map_err(AuthError::InvalidPassword)?;

        let code_digest = code_hash(code);
        let account_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT r.account_id
             FROM reset_codes r
             JOIN accounts a ON a.id = r.account_id
             WHERE r.code_hash = $1
               AND r.used_at IS NULL
               AND r.expires_at > now()
               AND a.username_lower = $2",
        )
        .bind(&code_digest)
        .bind(&normalized)
        .fetch_optional(&self.pool)
        .await?;
        let Some(account_id) = account_id else {
            return Err(AuthError::InvalidCode);
        };

        let new_hash = self.hash_with_gate(new_password).await?;

        let mut tx = self.pool.begin().await?;
        let epoch: Option<i64> =
            sqlx::query_scalar("SELECT credential_epoch FROM accounts WHERE id = $1 FOR UPDATE")
                .bind(account_id)
                .fetch_optional(&mut *tx)
                .await?;
        if epoch.is_none() {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCode);
        }

        let consumed: Option<Uuid> = sqlx::query_scalar(
            "UPDATE reset_codes
             SET used_at = now()
             WHERE code_hash = $1
               AND account_id = $2
               AND used_at IS NULL
               AND expires_at > now()
             RETURNING id",
        )
        .bind(&code_digest)
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await?;
        if consumed.is_none() {
            tx.rollback().await.ok();
            return Err(AuthError::InvalidCode);
        }

        sqlx::query(
            "UPDATE accounts
             SET password_hash = $2, credential_epoch = credential_epoch + 1
             WHERE id = $1",
        )
        .bind(account_id)
        .bind(new_hash)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE reset_codes
             SET used_at = now()
             WHERE account_id = $1 AND used_at IS NULL",
        )
        .bind(account_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE sessions
             SET revoked_at = now()
             WHERE account_id = $1 AND revoked_at IS NULL",
        )
        .bind(account_id)
        .execute(&mut *tx)
        .await?;

        notify_session_revoked(&mut tx, account_id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn logout(&self, session_id: Uuid, account_id: Uuid) -> Result<(), AuthError> {
        let mut tx = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE sessions
             SET revoked_at = now()
             WHERE id = $1 AND account_id = $2 AND revoked_at IS NULL",
        )
        .bind(session_id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if changed > 0 {
            notify_session_revoked(&mut tx, account_id).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn revoke_session(
        &self,
        session_id: Uuid,
        account_id: Uuid,
    ) -> Result<bool, AuthError> {
        let mut tx = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE sessions
             SET revoked_at = now()
             WHERE id = $1 AND account_id = $2 AND revoked_at IS NULL",
        )
        .bind(session_id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if changed > 0 {
            notify_session_revoked(&mut tx, account_id).await?;
            tx.commit().await?;
            Ok(true)
        } else {
            tx.commit().await?;
            Ok(false)
        }
    }

    pub async fn list_sessions(
        &self,
        account_id: Uuid,
        current_session_id: Uuid,
    ) -> Result<Vec<SessionInfo>, AuthError> {
        let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
            "SELECT id, device_label, created_at::text, last_used_at::text, expires_at::text
             FROM sessions
             WHERE account_id = $1
               AND revoked_at IS NULL
               AND expires_at > now()
               AND last_used_at > now() - interval '30 days'
             ORDER BY created_at DESC",
        )
        .bind(account_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(
                |(id, device_label, created_at, last_used_at, expires_at)| SessionInfo {
                    id,
                    device_label,
                    created_at,
                    last_used_at,
                    expires_at,
                    current: id == current_session_id,
                },
            )
            .collect())
    }

    pub fn issue_ticket(&self, session_id: Uuid, account_id: Uuid) -> (String, u64) {
        self.tickets.issue(session_id, account_id)
    }

    #[cfg(test)]
    pub fn expire_ticket(&self, ticket: &str) {
        self.tickets
            .tickets
            .lock()
            .unwrap()
            .get_mut(&code_hash(ticket))
            .unwrap()
            .expires_at = Instant::now();
    }

    pub fn redeem_ticket(&self, ticket: &str) -> Option<TicketMeta> {
        self.tickets.redeem(ticket)
    }

    pub async fn validate_session_token(&self, token: &str) -> sqlx::Result<Option<Session>> {
        let token_hash = token_hash(token);
        let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT id, account_id, device_label
             FROM sessions
             WHERE token_hash = $1
               AND revoked_at IS NULL
               AND expires_at > now()
               AND last_used_at > now() - interval '30 days'",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;

        if let Some((id, account_id, device_label)) = row {
            touch_session(&self.pool, id).await?;
            Ok(Some(Session {
                id,
                account_id,
                device_label,
            }))
        } else {
            Ok(None)
        }
    }

    pub async fn validate_session_id(&self, session_id: Uuid) -> sqlx::Result<Option<Session>> {
        let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT id, account_id, device_label
             FROM sessions
             WHERE id = $1
               AND revoked_at IS NULL
               AND expires_at > now()
               AND last_used_at > now() - interval '30 days'",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await?;

        if let Some((id, account_id, device_label)) = row {
            touch_session(&self.pool, id).await?;
            Ok(Some(Session {
                id,
                account_id,
                device_label,
            }))
        } else {
            Ok(None)
        }
    }

    pub async fn session_expires_in(&self, session_id: Uuid) -> sqlx::Result<Option<f64>> {
        sqlx::query_scalar(
            "SELECT GREATEST(EXTRACT(EPOCH FROM (expires_at - now())), 0)::float8
             FROM sessions
             WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub(crate) async fn session_info(
        &self,
        session_id: Uuid,
        current: bool,
    ) -> Result<SessionInfo, AuthError> {
        let row: Option<(Uuid, String, String, String, String)> = sqlx::query_as(
            "SELECT id, device_label, created_at::text, last_used_at::text, expires_at::text
             FROM sessions
             WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some((id, device_label, created_at, last_used_at, expires_at)) = row else {
            return Err(AuthError::InvalidCredentials);
        };
        Ok(SessionInfo {
            id,
            device_label,
            created_at,
            last_used_at,
            expires_at,
            current,
        })
    }

    async fn verify_with_gate(&self, hash: &str, password: &str) -> Result<bool, AuthError> {
        let hash = hash.to_owned();
        let password = password.to_owned();
        match self
            .gate
            .run(move || verify_password(&hash, &password))
            .await
        {
            Ok(result) => Ok(result),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(test)]
    pub fn hash_attempts(&self) -> usize {
        self.hash_attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) async fn hash_with_gate(&self, password: &str) -> Result<String, AuthError> {
        #[cfg(test)]
        self.hash_attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let password = password.to_owned();
        match self.gate.run(move || hash_password(&password)).await {
            Ok(result) => result.map_err(AuthError::internal),
            Err(error) => Err(error.into()),
        }
    }

    async fn dummy_verify(&self, password: &str) -> Result<(), AuthError> {
        let _ = self.verify_with_gate(dummy_hash(), password).await?;
        Ok(())
    }
}

pub(crate) async fn insert_account(
    tx: &mut Transaction<'_, Postgres>,
    account_id: Uuid,
    original: &str,
    normalized: &str,
    password_hash: &str,
) -> Result<(), AuthError> {
    let inserted = sqlx::query(
        "INSERT INTO accounts
                (id, display_name, username, username_lower, password_hash, credential_epoch)
             VALUES ($1, $2, $3, $4, $5, 0)",
    )
    .bind(account_id)
    .bind(original)
    .bind(original)
    .bind(normalized)
    .bind(password_hash)
    .execute(&mut **tx)
    .await;

    if let Err(error) = inserted {
        if let sqlx::Error::Database(db) = &error
            && db.code().as_deref() == Some("23505")
        {
            return Err(AuthError::UsernameTaken);
        }
        return Err(error.into());
    }

    Ok(())
}

pub(crate) async fn create_session_tx(
    tx: &mut Transaction<'_, Postgres>,
    account_id: Uuid,
    device_label: &str,
) -> sqlx::Result<(Uuid, String)> {
    let session_id = Uuid::now_v7();
    let token = new_token();
    let hash = token_hash(&token);
    sqlx::query(
        "INSERT INTO sessions
            (id, account_id, token_hash, device_label, expires_at)
         VALUES ($1, $2, $3, $4, now() + interval '365 days')",
    )
    .bind(session_id)
    .bind(account_id)
    .bind(hash)
    .bind(device_label)
    .execute(&mut **tx)
    .await?;
    Ok((session_id, token))
}

async fn touch_session(pool: &PgPool, session_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions
         SET last_used_at = now()
         WHERE id = $1 AND last_used_at < now() - interval '1 hour'",
    )
    .bind(session_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn notify_session_revoked(
    tx: &mut Transaction<'_, Postgres>,
    account_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_notify('session_revoked', $1)")
        .bind(account_id.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub fn normalize_username(username: &str) -> Result<String, &'static str> {
    let trimmed = username.trim();
    let count = trimmed.chars().count();
    if !(3..=32).contains(&count) {
        return Err("Username must have 3 to 32 characters.");
    }
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        return Err("Username contains invalid characters.");
    }
    Ok(trimmed.to_ascii_lowercase())
}

pub fn validate_password(password: &str, username_lower: &str) -> Result<(), &'static str> {
    let count = password.chars().count();
    if !(10..=256).contains(&count) {
        return Err("Password must have 10 to 256 characters.");
    }
    if password.eq_ignore_ascii_case(username_lower) {
        return Err("Password must not equal the username.");
    }
    Ok(())
}

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|error| anyhow!("{error}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn needs_rehash(hash: &str) -> bool {
    if !hash.starts_with("$argon2id$") {
        return true;
    }

    let mut memory = None;
    let mut iterations = None;
    let mut parallelism = None;
    for part in hash.split('$') {
        for pair in part.split(',') {
            if let Some(value) = pair.strip_prefix("m=") {
                memory = value.parse::<u32>().ok();
            } else if let Some(value) = pair.strip_prefix("t=") {
                iterations = value.parse::<u32>().ok();
            } else if let Some(value) = pair.strip_prefix("p=") {
                parallelism = value.parse::<u32>().ok();
            }
        }
    }

    match (memory, iterations, parallelism) {
        (Some(memory), Some(iterations), Some(parallelism)) => {
            memory < 19_456 || iterations < 2 || parallelism < 1
        }
        _ => true,
    }
}

fn dummy_hash() -> &'static str {
    static DUMMY_HASH: OnceLock<String> = OnceLock::new();
    DUMMY_HASH.get_or_init(|| {
        hash_password("dummy-password-for-constant-time-login")
            .expect("dummy password hash generation")
    })
}

pub fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn code_hash(code: &str) -> Vec<u8> {
    Sha256::digest(code.as_bytes()).to_vec()
}

pub fn new_token() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

pub fn new_code() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_upgrade_phc_hash_still_verifies() {
        // Generated by production hash_password with argon2 0.5.3/password-hash 0.5.0.
        let hash = "$argon2id$v=19$m=19456,t=2,p=1$ikYQsgoVsE28dwyB3eGyfg$dPH1p6a88FjwakZNDJzvXUqov2p5ZnWg23mfYEcn8ME";
        assert!(verify_password(hash, "correct horse battery staple"));
        assert!(!verify_password(hash, "wrong password"));
    }
}
