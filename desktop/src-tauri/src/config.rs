use anyhow::{Context, Result, ensure};
use directories::BaseDirs;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
pub struct Config {
    pub instance_url: Option<String>,
}

pub fn allow_insecure_loopback() -> bool {
    cfg!(debug_assertions)
        || std::env::var("ROOMCHORD_ALLOW_INSECURE_LOOPBACK").as_deref() == Ok("1")
}

pub fn normalize_instance_url(raw: &str, allow_insecure_loopback: bool) -> Result<String> {
    let raw = raw.trim();
    let (_, authority_and_path) = raw.split_once("://").context("missing URL scheme")?;
    let authority = authority_and_path.split('/').next().unwrap_or("");
    ensure!(!authority.is_empty(), "missing instance host");
    ensure!(
        !raw.contains('\\') && !raw.chars().any(char::is_control),
        "invalid instance URL"
    );
    let url = Url::parse(raw).context("invalid instance URL")?;
    ensure!(url.host_str().is_some(), "missing instance host");
    ensure!(
        url.username().is_empty() && url.password().is_none() && !authority.contains('@'),
        "credentials are forbidden"
    );
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "query and fragment are forbidden"
    );
    ensure!(
        url.path().trim_matches('/').is_empty(),
        "instance URL must be an origin"
    );
    ensure!(
        url.scheme() == "https"
            || (allow_insecure_loopback
                && url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))),
        "HTTPS is required"
    );
    Ok(url.origin().ascii_serialization())
}

fn config_path(xdg: Option<PathBuf>, home: &Path) -> PathBuf {
    xdg.filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("roomchord/config.json")
}

fn path() -> Result<PathBuf> {
    let dirs = BaseDirs::new().context("home directory unavailable")?;
    Ok(config_path(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        dirs.home_dir(),
    ))
}

pub fn load_config() -> Result<Config> {
    load(&path()?)
}

fn load(path: &Path) -> Result<Config> {
    let mut config: Config = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(error) => return Err(error.into()),
    };
    if let Some(url) = &mut config.instance_url {
        *url = normalize_instance_url(url, allow_insecure_loopback())?;
    }
    Ok(config)
}

pub fn save_instance_url(raw: &str) -> Result<Config> {
    save(&path()?, raw)
}

fn save(path: &Path, raw: &str) -> Result<Config> {
    let config = Config {
        instance_url: Some(normalize_instance_url(raw, allow_insecure_loopback())?),
    };
    write_config(path, config)
}

pub fn clear_instance_url() -> Result<Config> {
    write_config(&path()?, Config::default())
}

fn write_config(path: &Path, config: Config) -> Result<Config> {
    let parent = path.parent().context("missing config directory")?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, &config)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalize() {
        assert_eq!(
            normalize_instance_url(" https://EXAMPLE.com/// ", false).unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalize_instance_url("http://localhost:8080/", true).unwrap(),
            "http://localhost:8080"
        );
        for raw in [
            "http://localhost",
            "http://example.com",
            "https://user:pass@example.com",
            "https://@example.com",
            "https://example.com/?x",
            "https://example.com/#x",
            "https://example.com/path",
        ] {
            assert!(normalize_instance_url(raw, false).is_err(), "{raw}");
        }
        assert!(normalize_instance_url("http://example.com", true).is_err());
    }
    #[test]
    fn xdg_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(Some(dir.path().to_owned()), Path::new("/unused"));
        assert!(load(&path).unwrap().instance_url.is_none());
        save(&path, "https://example.com/").unwrap();
        assert_eq!(
            load(&path).unwrap().instance_url.as_deref(),
            Some("https://example.com")
        );
        write_config(&path, Config::default()).unwrap();
        assert!(load(&path).unwrap().instance_url.is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }
}
