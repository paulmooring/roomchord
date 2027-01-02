use std::{
    io::{self, IsTerminal, Read},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{auth, rbac};

pub async fn run(pool: &PgPool, args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("create-owner") => create_owner(pool, &args[1..]).await,
        Some("signup-code") => signup_code(pool, &args[1..]).await,
        Some("reset-password") => reset_password(pool, &args[1..]).await,
        _ => bail!(
            "usage: server admin <create-owner USERNAME [--community NAME] [--password-stdin] | \
             signup-code [--expires 7d] | reset-password USERNAME>"
        ),
    }
}

async fn create_owner(pool: &PgPool, args: &[String]) -> Result<()> {
    let username = args.first().context(
        "usage: server admin create-owner USERNAME [--community NAME] [--password-stdin]",
    )?;
    let (community_name, password_stdin) = owner_options(&args[1..])?;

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

    bootstrap_owner(
        pool,
        &original,
        &normalized,
        &password_hash,
        &community_name,
    )
    .await?;
    println!("owner {original} created");
    Ok(())
}

fn owner_options(args: &[String]) -> Result<(String, bool)> {
    let mut name = None;
    let mut password_stdin = false;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--password-stdin" if !password_stdin => password_stdin = true,
            "--community" if name.is_none() => {
                let value = args.next().context("missing community name")?;
                if value.starts_with("--")
                    || value.trim().is_empty()
                    || !(1..=64).contains(&value.chars().count())
                {
                    bail!("invalid community name");
                }
                name = Some(value.clone());
            }
            _ => bail!("invalid create-owner option"),
        }
    }
    Ok((name.unwrap_or_else(|| "Home".into()), password_stdin))
}

pub(crate) async fn bootstrap_owner(
    pool: &PgPool,
    original: &str,
    normalized: &str,
    password_hash: &str,
    community_name: &str,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let account_id = Uuid::now_v7();
    let inserted = sqlx::query(
        "INSERT INTO accounts
            (id, display_name, username, username_lower, password_hash, credential_epoch, is_instance_owner)
         VALUES ($1, $2, $3, $4, $5, 0, true)",
    )
    .bind(account_id)
    .bind(original)
    .bind(original)
    .bind(normalized)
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

    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM communities)")
        .fetch_one(&mut *tx)
        .await?;
    if exists {
        bail!("a community already exists");
    }
    let community_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO communities (id, slug, name, owner_account_id) VALUES ($1,'local',$2,$3)",
    )
    .bind(community_id)
    .bind(community_name)
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    let owner_role = seed_roles(&mut tx, community_id).await?;
    sqlx::query("INSERT INTO community_members (community_id, account_id) VALUES ($1,$2)")
        .bind(community_id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO member_roles VALUES ($1,$2,$3)")
        .bind(community_id)
        .bind(account_id)
        .bind(owner_role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1,$2,'general')",
    )
    .bind(Uuid::now_v7())
    .bind(community_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn seed_roles(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    community: Uuid,
) -> sqlx::Result<Uuid> {
    let owner = Uuid::now_v7();
    for (id, kind, name, permissions) in [
        (owner, "owner", "Owner", rbac::OWNER),
        (Uuid::now_v7(), "mod", "Mod", rbac::MOD),
        (Uuid::now_v7(), "user", "User", rbac::USER),
    ] {
        sqlx::query("INSERT INTO roles (id, community_id, system_kind, name, permissions) VALUES ($1,$2,$3,$4,$5)")
            .bind(id).bind(community).bind(kind).bind(name).bind(permissions).execute(&mut **tx).await?;
    }
    Ok(owner)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    #[test]
    fn options() {
        let parse =
            |args: &[&str]| owner_options(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(parse(&[]).unwrap(), ("Home".into(), false));
        for args in [
            ["--community", "Named", "--password-stdin"],
            ["--password-stdin", "--community", "Named"],
        ] {
            assert_eq!(parse(&args).unwrap(), ("Named".into(), true));
        }
        for args in [
            &["--community"][..],
            &["--community", ""],
            &["--community", "--password-stdin"],
            &["--password-stdin", "--password-stdin"],
            &["--unknown"],
        ] {
            assert!(parse(args).is_err());
        }
        assert!(parse(&["--community", &"x".repeat(65)]).is_err());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
    async fn atomic_bootstrap(pool: PgPool) -> Result<()> {
        let hash = auth::hash_password("a strong password")?;
        sqlx::query(
            "ALTER TABLE conversations ADD CONSTRAINT injected_failure CHECK (name <> 'general')",
        )
        .execute(&pool)
        .await?;
        assert!(
            bootstrap_owner(&pool, "Ada", "ada", &hash, "Home")
                .await
                .is_err()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM accounts")
                .fetch_one(&pool)
                .await?,
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM communities")
                .fetch_one(&pool)
                .await?,
            0
        );
        sqlx::query("ALTER TABLE conversations DROP CONSTRAINT injected_failure")
            .execute(&pool)
            .await?;
        let (a, b) = tokio::join!(
            bootstrap_owner(&pool, "Ada", "ada", &hash, "Home"),
            bootstrap_owner(&pool, "Bob", "bob", &hash, "Named")
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let username = if a.is_ok() { "ada" } else { "bob" };
        let auth = auth::Auth::new(pool.clone(), 2, 4, 100);
        let (session, _) = auth
            .login(username, "a strong password", "test")
            .await
            .map_err(|e| anyhow!("{e:?}"))?;
        let account: Uuid = sqlx::query_scalar("SELECT owner_account_id FROM communities")
            .fetch_one(&pool)
            .await?;
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT account_id FROM sessions WHERE id = $1")
                .bind(session.id)
                .fetch_one(&pool)
                .await?,
            account
        );
        let access = store::access_for_account(&pool, account).await?.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM member_roles")
                .fetch_one(&pool)
                .await?,
            2
        );
        assert!(
            bootstrap_owner(&pool, "Cat", "cat", &hash, "Second")
                .await
                .is_err()
        );
        sqlx::query("UPDATE conversations SET access_mode = 'scoped' WHERE id = $1")
            .bind(access.channel_id)
            .execute(&pool)
            .await?;
        assert!(store::access_for_account(&pool, account).await?.is_none());
        Ok(())
    }
}
