use std::{env, time::Duration};

use anyhow::{Context, Result};
use axum::{Router, extract::State, http::StatusCode, routing::get};
use sqlx::{PgPool, migrate::Migrator, postgres::PgPoolOptions};
use tokio::net::TcpListener;

static MIGRATOR: Migrator = sqlx::migrate!();

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let database_url = env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(3))
        .connect(&database_url)
        .await
        .context("connect to PostgreSQL")?;
    MIGRATOR.run(&pool).await.context("apply SQL migrations")?;

    let listener = TcpListener::bind(("127.0.0.1", 3000))
        .await
        .context("bind development HTTP listener")?;
    let app = Router::new().route("/health", get(health)).with_state(pool);

    tracing::info!(address = %listener.local_addr()?, "development server listening");
    axum::serve(listener, app).await.context("serve HTTP")
}

async fn health(State(pool): State<PgPool>) -> StatusCode {
    match pool.acquire().await {
        Ok(_) => StatusCode::NO_CONTENT,
        Err(error) => {
            tracing::warn!(%error, "PostgreSQL health check failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn health_reports_database_readiness(pool: PgPool) -> sqlx::Result<()> {
        let migration_history_exists: bool =
            sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
                .fetch_one(&pool)
                .await?;
        assert!(migration_history_exists);
        assert_eq!(health(State(pool.clone())).await, StatusCode::NO_CONTENT);

        pool.close().await;
        assert_eq!(health(State(pool)).await, StatusCode::SERVICE_UNAVAILABLE);
        Ok(())
    }
}
