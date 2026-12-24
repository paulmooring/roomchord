use std::{env, num::NonZeroUsize};

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub chat_origin: String,
    pub max_concurrent_hashes: usize,
    pub max_hash_waiters: usize,
    pub throttle_capacity: usize,
    pub trusted_proxy: bool,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let default_hashes = std::thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(1);
        let max_concurrent_hashes = env_usize("AUTH_MAX_CONCURRENT_HASHES", default_hashes)?;
        let max_hash_waiters = env_usize("AUTH_MAX_HASH_WAITERS", 64)?;
        let throttle_capacity = env_usize("AUTH_THROTTLE_CAPACITY", 10_000)?;
        let trusted_proxy = env::var("TRUSTED_PROXY")
            .map(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);

        Ok(Self {
            database_url: env::var("DATABASE_URL").context("DATABASE_URL is required")?,
            chat_origin: env::var("CHAT_ORIGIN").unwrap_or_else(|_| "http://127.0.0.1:5173".into()),
            max_concurrent_hashes,
            max_hash_waiters,
            throttle_capacity,
            trusted_proxy,
        })
    }
}

fn env_usize(name: &str, default: usize) -> Result<usize> {
    match env::var(name) {
        Ok(value) => value
            .parse()
            .with_context(|| format!("invalid {name} value: {value}")),
        Err(_) => Ok(default),
    }
}
