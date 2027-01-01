#![forbid(unsafe_code)]
use std::{env, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::State,
    http::{HeaderValue, StatusCode},
    routing::get,
};
use sqlx::{PgPool, migrate::Migrator, postgres::PgPoolOptions};

mod acme;
mod admission;
mod auth;
mod auth_http;
mod cert_store;
mod chat;
mod cli;
mod community_upgrade;
mod config;
mod listener;
mod messages;
mod rbac;
mod revocation;
mod store;
mod throttle;
mod transport;

use crate::throttle::DirectLookupLimiter;

static MIGRATOR: Migrator = sqlx::migrate!();

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let config = config::Config::from_env()?;
    let direct_lookup = Arc::new(DirectLookupLimiter::new());
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(3))
        .connect(&config.database_url)
        .await
        .context("connect to PostgreSQL")?;
    community_upgrade::migrate(&pool)
        .await
        .context("apply SQL migrations")?;

    let args: Vec<String> = env::args().skip(1).collect();
    match args.split_first() {
        None => {}
        Some((command, rest)) if command == "admin" => {
            cli::run(&pool, rest).await?;
            return Ok(());
        }
        Some(_) => bail!("usage: server [admin create-owner|signup-code|reset-password]"),
    }

    let origin = HeaderValue::from_str(&config.chat_origin).context("invalid CHAT_ORIGIN")?;

    let auth = auth::Auth::new(
        pool.clone(),
        config.max_concurrent_hashes,
        config.max_hash_waiters,
        config.throttle_capacity,
    );
    auth.spawn_sweeper();
    let purge_pool = pool.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        loop {
            interval.tick().await;
            if let Err(error) = store::purge_deleted(&purge_pool).await {
                tracing::warn!(%error, "entity tombstone purge failed");
            }
            if let Err(error) = chat::request::purge(&purge_pool).await {
                tracing::warn!(%error, "request dedup purge failed");
            }
        }
    });

    let revocation = revocation::Revocation::new(pool.clone());
    revocation.start();

    let chat = chat::Chat::new(
        pool.clone(),
        origin,
        auth.clone(),
        revocation,
        direct_lookup.clone(),
    )
    .with_group_dm_max_participants(config.group_dm_max_participants)
    .with_admission(
        config.transport_max_pre_auth_per_ip,
        config.transport_max_connections,
        config.trusted_proxy,
    );
    let app = Router::new()
        .route("/health", get(health).with_state(pool.clone()))
        .route("/chat", get(chat::upgrade).with_state(chat.clone()))
        .merge(auth_http::router(
            auth,
            config.trusted_proxy,
            chat.clone(),
            direct_lookup,
        ));

    let acme = if let config::TransportMode::Acme {
        domain,
        email,
        state_dir,
        directory_url,
    } = &config.transport_mode
    {
        let store = Arc::new(cert_store::CertStore::new(Some(domain.clone())));
        let manager = acme::AcmeManager::new(
            state_dir.clone(),
            domain.clone(),
            email.clone(),
            directory_url.clone(),
            store.clone(),
        )?;
        Some((store, manager))
    } else {
        None
    };
    let tcp = tokio::net::TcpListener::bind(config.listen_addr)
        .await
        .context("bind TCP listener")?;
    let acme_store = acme.map(|(store, manager)| {
        tokio::spawn(async move {
            if let Err(error) = manager.run().await {
                tracing::error!(%error, "ACME manager stopped");
            }
        });
        store
    });
    listener::serve(app, config, tcp, acme_store, chat).await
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
