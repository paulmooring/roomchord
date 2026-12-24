use std::{
    io::{self, IsTerminal, Read},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth;

pub async fn run(pool: &PgPool, args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("create-owner") => create_owner(pool, &args[1..]).await,
        Some("signup-code") => signup_code(pool, &args[1..]).await,
        Some("reset-password") => reset_password(pool, &args[1..]).await,
        _ => bail!(
            "usage: server admin <create-owner USERNAME [--password-stdin] | \
             signup-code [--expires 7d] | reset-password USERNAME>"
        ),
    }
}

async fn create_owner(pool: &PgPool, args: &[String]) -> Result<()> {
    let username = args
        .first()
        .context("usage: server admin create-owner USERNAME [--password-stdin]")?;
    let password_stdin = args.iter().skip(1).any(|arg| arg == "--password-stdin");
    if args.iter().skip(1).any(|arg| arg != "--password-stdin") {
        bail!("usage: server admin create-owner USERNAME [--password-stdin]");
    }

    let original = username.trim().to_string();
    let normalized = auth::normalize_username(&original).map_err(|message| anyhow!(message))?;

    let owner_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM accounts WHERE is_instance_owner)")
            .fetch_one(pool)
            .await?;
    if owner_exists {
        bail!("an owner already exists");
    }

    let password = read_password(password_stdin)?;
    auth::validate_password(&password, &normalized).map_err(|message| anyhow!(message))?;
    let password_hash = auth::hash_password(&password)?;

    let mut tx = pool.begin().await?;
    let account_id = Uuid::now_v7();
    let inserted = sqlx::query(
        "INSERT INTO accounts
            (id, display_name, username, username_lower, password_hash, credential_epoch, is_instance_owner)
         VALUES ($1, $2, $3, $4, $5, 0, true)",
    )
    .bind(account_id)
    .bind(&original)
    .bind(&original)
    .bind(&normalized)
    .bind(password_hash)
    .execute(&mut *tx)
    .await;

    if let Err(error) = inserted {
        if let sqlx::Error::Database(db) = &error
            && db.code().as_deref() == Some("23505")
        {
            bail!("an owner or username with that value already exists");
        }
        return Err(error.into());
    }

    tx.commit().await?;
    println!("owner {original} created");
    Ok(())
}

async fn signup_code(pool: &PgPool, args: &[String]) -> Result<()> {
    let expires = match args {
        [] => Duration::from_secs(7 * 24 * 60 * 60),
        [flag, value] if flag == "--expires" => parse_duration(value)?,
        _ => bail!("usage: server admin signup-code [--expires 7d]"),
    };
    if expires.is_zero() {
        bail!("signup code expiry must be positive");
    }

    let code = auth::new_code();
    let code_digest = auth::code_hash(&code);
    sqlx::query(
        "INSERT INTO signup_codes (id, code_hash, expires_at)
         VALUES ($1, $2, now() + make_interval(secs => $3))",
    )
    .bind(Uuid::now_v7())
    .bind(code_digest)
    .bind(expires.as_secs_f64())
    .execute(pool)
    .await?;
    println!("{code}");
    Ok(())
}

async fn reset_password(pool: &PgPool, args: &[String]) -> Result<()> {
    let [username] = args else {
        bail!("usage: server admin reset-password USERNAME");
    };
    let normalized = auth::normalize_username(username).map_err(|message| anyhow!(message))?;

    let mut tx = pool.begin().await?;
    let account_id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE username_lower = $1 FOR UPDATE")
            .bind(&normalized)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(account_id) = account_id else {
        bail!("account not found");
    };

    let code = auth::new_code();
    let code_digest = auth::code_hash(&code);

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

    auth::notify_session_revoked(&mut tx, account_id).await?;

    sqlx::query(
        "INSERT INTO reset_codes (id, account_id, code_hash, expires_at)
         VALUES ($1, $2, $3, now() + interval '24 hours')",
    )
    .bind(Uuid::now_v7())
    .bind(account_id)
    .bind(code_digest)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    println!("{code}");
    Ok(())
}

fn read_password(password_stdin: bool) -> Result<String> {
    if password_stdin {
        let mut buffer = String::new();
        io::stdin().read_to_string(&mut buffer)?;
        trim_trailing_newlines(&mut buffer);
        return Ok(buffer);
    }

    if !io::stdin().is_terminal() {
        bail!("stdin is not a terminal; pass --password-stdin");
    }

    // Hide the typed password on a TTY so it is not echoed to the terminal.
    Ok(rpassword::prompt_password("Password: ")?)
}

fn trim_trailing_newlines(buffer: &mut String) {
    while buffer.ends_with('\n') || buffer.ends_with('\r') {
        buffer.pop();
    }
}

fn parse_duration(value: &str) -> Result<Duration> {
    let value = value.trim();
    if value.is_empty() {
        bail!("duration is empty");
    }

    let (number, unit) = if let Some(number) = value.strip_suffix('d') {
        (number, 'd')
    } else if let Some(number) = value.strip_suffix('h') {
        (number, 'h')
    } else if let Some(number) = value.strip_suffix('m') {
        (number, 'm')
    } else if let Some(number) = value.strip_suffix('s') {
        (number, 's')
    } else {
        (value, 's')
    };

    let amount: u64 = number
        .parse()
        .with_context(|| format!("invalid duration: {value}"))?;
    let seconds = match unit {
        'd' => amount.checked_mul(24 * 60 * 60),
        'h' => amount.checked_mul(60 * 60),
        'm' => amount.checked_mul(60),
        's' => Some(amount),
        _ => None,
    }
    .ok_or_else(|| anyhow!("duration is too large: {value}"))?;
    Ok(Duration::from_secs(seconds))
}
