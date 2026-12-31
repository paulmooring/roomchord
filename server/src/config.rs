use std::{env, net::SocketAddr, num::NonZeroUsize, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};

#[derive(Debug, Clone)]
pub enum TransportMode {
    Acme {
        domain: String,
        email: String,
        state_dir: PathBuf,
        directory_url: String,
    },
    StaticTls {
        cert_path: PathBuf,
        key_path: PathBuf,
    },
    TrustedProxy,
    LoopbackDev,
}

impl TransportMode {
    pub fn direct_tls(&self) -> bool {
        matches!(self, Self::Acme { .. } | Self::StaticTls { .. })
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub chat_origin: String,
    pub max_concurrent_hashes: usize,
    pub max_hash_waiters: usize,
    pub throttle_capacity: usize,
    #[allow(dead_code)]
    pub group_dm_max_participants: usize,
    pub trusted_proxy: bool,
    pub transport_mode: TransportMode,
    pub listen_addr: SocketAddr,
    pub http_redirect_addr: Option<SocketAddr>,
    pub web_dist_dir: Option<PathBuf>,
    pub transport_max_pre_auth_per_ip: u32,
    pub transport_max_connections: u32,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let default_hashes = std::thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(1);
        let max_concurrent_hashes = env_usize("AUTH_MAX_CONCURRENT_HASHES", default_hashes)?;
        let max_hash_waiters = env_usize("AUTH_MAX_HASH_WAITERS", 64)?;
        let throttle_capacity = env_usize("AUTH_THROTTLE_CAPACITY", 10_000)?;
        let get = |name: &str| env::var(name).ok();
        let chat_origin = get("CHAT_ORIGIN").unwrap_or_else(|| "http://127.0.0.1:5173".into());
        let transport = Self::transport(&get, &chat_origin)?;
        Ok(Self {
            database_url: env::var("DATABASE_URL").context("DATABASE_URL is required")?,
            chat_origin,
            max_concurrent_hashes,
            max_hash_waiters,
            throttle_capacity,
            group_dm_max_participants: group_dm_max_participants(&get)?,
            trusted_proxy: matches!(transport.0, TransportMode::TrustedProxy),
            transport_mode: transport.0,
            listen_addr: transport.1,
            http_redirect_addr: transport.2,
            web_dist_dir: get("WEB_DIST_DIR").map(PathBuf::from),
            transport_max_pre_auth_per_ip: limit(&get, "TRANSPORT_MAX_PRE_AUTH_PER_IP", 32)?,
            transport_max_connections: limit(&get, "TRANSPORT_MAX_CONNECTIONS", 4096)?,
        })
    }
    fn transport(
        get: &impl Fn(&str) -> Option<String>,
        origin: &str,
    ) -> Result<(TransportMode, SocketAddr, Option<SocketAddr>)> {
        let origin_url = url::Url::parse(origin).context("invalid CHAT_ORIGIN")?;
        ensure!(
            matches!(origin_url.scheme(), "http" | "https")
                && origin_url.origin().ascii_serialization() == origin,
            "CHAT_ORIGIN must be a canonical HTTP(S) origin"
        );
        let proxy = flag(get, "TRUSTED_PROXY")?;
        let plaintext = flag(get, "ALLOW_NON_LOOPBACK_PLAINTEXT")?;
        let acme = (
            get("TLS_ACME_DOMAIN"),
            get("TLS_ACME_EMAIL"),
            get("TLS_ACME_STATE_DIR"),
            get("TLS_ACME_DIRECTORY_URL"),
        );
        let pem = (get("TLS_CERT_PATH"), get("TLS_KEY_PATH"));
        let has_acme = acme.0.is_some() || acme.1.is_some() || acme.2.is_some() || acme.3.is_some();
        let has_pem = pem.0.is_some() || pem.1.is_some();
        ensure!(
            !(has_acme && has_pem) && !(proxy && (has_acme || has_pem)),
            "conflicting transport modes"
        );
        let mode = if has_acme {
            let (Some(domain), Some(email), Some(state_dir), directory_url) = acme else {
                bail!("ACME requires domain, email and state directory");
            };
            ensure!(
                origin_url.host_str() == Some(domain.as_str()),
                "ACME domain must match CHAT_ORIGIN"
            );
            ensure!(
                !email.is_empty() && !state_dir.is_empty(),
                "empty ACME email or state directory"
            );
            TransportMode::Acme {
                domain,
                email,
                state_dir: state_dir.into(),
                directory_url: directory_url
                    .unwrap_or_else(|| "https://acme-v02.api.letsencrypt.org/directory".into()),
            }
        } else if has_pem {
            let (Some(cert_path), Some(key_path)) = pem else {
                bail!("static TLS requires certificate and key");
            };
            ensure!(
                !cert_path.is_empty() && !key_path.is_empty(),
                "empty PEM path"
            );
            TransportMode::StaticTls {
                cert_path: cert_path.into(),
                key_path: key_path.into(),
            }
        } else if proxy {
            TransportMode::TrustedProxy
        } else {
            TransportMode::LoopbackDev
        };
        ensure!(
            !mode.direct_tls() || origin_url.scheme() == "https",
            "direct TLS requires HTTPS CHAT_ORIGIN"
        );
        ensure!(
            !plaintext || proxy,
            "plaintext opt-in requires TRUSTED_PROXY"
        );
        let addr: SocketAddr = get("LISTEN_ADDR")
            .unwrap_or_else(|| {
                if mode.direct_tls() {
                    "0.0.0.0:443".into()
                } else {
                    "127.0.0.1:3000".into()
                }
            })
            .parse()
            .context("invalid LISTEN_ADDR")?;
        ensure!(
            mode.direct_tls() || addr.ip().is_loopback() || (proxy && plaintext),
            "non-loopback plaintext requires trusted proxy and explicit opt-in"
        );
        let redirect = get("HTTP_REDIRECT_ADDR")
            .map(|value| value.parse())
            .transpose()
            .context("invalid HTTP_REDIRECT_ADDR")?;
        ensure!(
            redirect.is_none() || mode.direct_tls(),
            "HTTP redirect requires direct TLS"
        );
        Ok((mode, addr, redirect))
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

fn group_dm_max_participants(get: &impl Fn(&str) -> Option<String>) -> Result<usize> {
    let value = get("GROUP_DM_MAX_PARTICIPANTS")
        .map(|value| value.parse())
        .transpose()
        .context("invalid GROUP_DM_MAX_PARTICIPANTS")?
        .unwrap_or(16);
    ensure!(value >= 2, "GROUP_DM_MAX_PARTICIPANTS must be at least 2");
    Ok(value)
}

fn flag(get: &impl Fn(&str) -> Option<String>, name: &str) -> Result<bool> {
    match get(name).as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("false" | "0" | "no" | "off") => Ok(false),
        Some("true" | "1" | "yes" | "on") => Ok(true),
        _ => bail!("invalid {name}"),
    }
}

fn limit(get: &impl Fn(&str) -> Option<String>, name: &str, default: u32) -> Result<u32> {
    let value = get(name)
        .map(|value| value.parse())
        .transpose()
        .with_context(|| format!("invalid {name}"))?
        .unwrap_or(default);
    ensure!(value > 0, "{name} must be positive");
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_dm_participant_limit() {
        assert_eq!(group_dm_max_participants(&|_| None).unwrap(), 16);
        assert_eq!(
            group_dm_max_participants(&|_| Some("32".into())).unwrap(),
            32
        );
        assert_eq!(group_dm_max_participants(&|_| Some("2".into())).unwrap(), 2);
        for value in ["0", "1", "-1", "invalid"] {
            assert!(group_dm_max_participants(&|_| Some(value.into())).is_err());
        }
    }

    #[test]
    fn deployment_modes() {
        type Case = (&'static [(&'static str, &'static str)], &'static str, bool);
        let cases: &[Case] = &[
            (&[], "dev", true),
            (&[("TRUSTED_PROXY", "true")], "proxy", true),
            (&[("LISTEN_ADDR", "0.0.0.0:3000")], "", false),
            (
                &[("LISTEN_ADDR", "0.0.0.0:3000"), ("TRUSTED_PROXY", "true")],
                "",
                false,
            ),
            (
                &[
                    ("LISTEN_ADDR", "0.0.0.0:3000"),
                    ("ALLOW_NON_LOOPBACK_PLAINTEXT", "true"),
                ],
                "",
                false,
            ),
            (
                &[
                    ("LISTEN_ADDR", "0.0.0.0:3000"),
                    ("TRUSTED_PROXY", "true"),
                    ("ALLOW_NON_LOOPBACK_PLAINTEXT", "true"),
                ],
                "proxy",
                true,
            ),
            (
                &[("TLS_CERT_PATH", "cert"), ("TLS_KEY_PATH", "key")],
                "static",
                true,
            ),
            (&[("TLS_CERT_PATH", "cert")], "", false),
            (
                &[
                    ("TLS_ACME_DOMAIN", "example.com"),
                    ("TLS_ACME_EMAIL", "a@example.com"),
                    ("TLS_ACME_STATE_DIR", "state"),
                ],
                "acme",
                true,
            ),
            (
                &[
                    ("TLS_ACME_DOMAIN", "other.com"),
                    ("TLS_ACME_EMAIL", "a@example.com"),
                    ("TLS_ACME_STATE_DIR", "state"),
                ],
                "",
                false,
            ),
            (
                &[
                    ("TLS_ACME_DOMAIN", "example.com"),
                    ("TLS_CERT_PATH", "cert"),
                ],
                "",
                false,
            ),
            (
                &[
                    ("TLS_KEY_PATH", "key"),
                    ("TLS_CERT_PATH", "cert"),
                    ("TRUSTED_PROXY", "true"),
                ],
                "",
                false,
            ),
            (&[("HTTP_REDIRECT_ADDR", "127.0.0.1:80")], "", false),
        ];
        for &(settings, expected, valid) in cases {
            let get = |key: &str| {
                settings
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.to_string())
            };
            let result = Config::transport(&get, "https://example.com");
            assert_eq!(result.is_ok(), valid, "{settings:?}: {result:?}");
            if let Ok((mode, addr, _)) = result {
                let actual = match mode {
                    TransportMode::Acme { .. } => "acme",
                    TransportMode::StaticTls { .. } => "static",
                    TransportMode::TrustedProxy => "proxy",
                    TransportMode::LoopbackDev => "dev",
                };
                assert_eq!(actual, expected);
                if get("LISTEN_ADDR").is_none() {
                    assert_eq!(
                        addr.to_string(),
                        if mode.direct_tls() {
                            "0.0.0.0:443"
                        } else {
                            "127.0.0.1:3000"
                        }
                    );
                }
            }
        }
        assert_eq!(limit(&|_| None, "limit", 32).unwrap(), 32);
        assert!(limit(&|_| Some("0".into()), "limit", 32).is_err());
    }
}
