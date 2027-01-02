use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

use sqlx::PgPool;
use uuid::Uuid;

fn create_owner(pool: &PgPool, args: &[&str]) -> anyhow::Result<Output> {
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let options = pool.connect_options();
    url.set_path(options.get_database().expect("SQLx test database"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_server"))
        .args(["admin", "create-owner", "Ada"])
        .args(args)
        .env("DATABASE_URL", url.as_str())
        .env("CHAT_ORIGIN", "http://127.0.0.1:5173")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"a test-only password\n")?;
    Ok(child.wait_with_output()?)
}

async fn verify(pool: &PgPool, expected_name: &str) -> anyhow::Result<()> {
    let (community, account, name, approval): (Uuid, Uuid, String, bool) =
        sqlx::query_as("SELECT id, owner_account_id, name, approval_required FROM communities WHERE slug = 'local'")
            .fetch_one(pool).await?;
    assert_eq!(name, expected_name);
    assert!(approval);
    assert_eq!(community.get_version_num(), 7);
    assert_eq!(account.get_version_num(), 7);
    let roles: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT id, permissions FROM roles WHERE community_id = $1 ORDER BY permissions",
    )
    .bind(community)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        roles.iter().map(|(_, mask)| *mask).collect::<Vec<_>>(),
        [392, 508, 511]
    );
    assert!(roles.iter().all(|(id, _)| id.get_version_num() == 7));
    let assigned: Vec<i64> = sqlx::query_scalar("SELECT r.permissions FROM member_roles m JOIN roles r ON r.id = m.role_id WHERE m.community_id = $1 AND m.account_id = $2 ORDER BY r.permissions")
        .bind(community).bind(account).fetch_all(pool).await?;
    assert_eq!(assigned, [392, 511]);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT access_mode FROM conversations WHERE community_id = $1 AND name = 'general'"
        )
        .bind(community)
        .fetch_one(pool)
        .await?,
        "community"
    );
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
async fn default_owner_cli(pool: PgPool) -> anyhow::Result<()> {
    let output = create_owner(&pool, &["--password-stdin"])?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("a test-only password"));
    verify(&pool, "Home").await?;
    assert!(!create_owner(&pool, &["--password-stdin"])?.status.success());
    verify(&pool, "Home").await
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL PostgreSQL test database (ignored PG suite)"]
async fn named_owner_cli(pool: PgPool) -> anyhow::Result<()> {
    let output = create_owner(&pool, &["--password-stdin", "--community", "Named"])?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    verify(&pool, "Named").await
}
