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
    cfg!(debug_assertions) || std::env::var("SQUELCH_ALLOW_INSECURE_LOOPBACK").as_deref() == Ok("1")
}

pub fn normalize_instance_url(raw: &str, allow_insecure_loopback: bool) -> Result<String> {
    let raw = raw.trim();
    let (_, authority_and_path) = raw.split_once("://").context("missing URL scheme")?;
    let authority = authority_and_path.split('/').next().unwrap_or("");
    ensure!(!authority.is_empty(), "missing instance host");
    ensure!(
        !raw.contains('\\')
            && !raw.contains('%')
            && !raw.chars().any(|c| c.is_control() || c.is_whitespace()),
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
        authority_and_path == authority || authority_and_path == format!("{authority}/"),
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

enum Platform {
    Linux,
    Macos,
}

fn resolve_config_path(
    platform: Platform,
    xdg: Option<PathBuf>,
    home: &Path,
    config_dir: &Path,
) -> PathBuf {
    match platform {
        Platform::Linux => xdg
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".config"))
            .join("squelch/config.json"),
        Platform::Macos => config_dir.join("gg.pwm.squelch/config.json"),
    }
}

fn path() -> Result<PathBuf> {
    let dirs = BaseDirs::new().context("home directory unavailable")?;
    let platform = if cfg!(target_os = "macos") {
        Platform::Macos
    } else {
        Platform::Linux
    };
    Ok(resolve_config_path(
        platform,
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        dirs.home_dir(),
        dirs.config_dir(),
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
            normalize_instance_url(" https://EXAMPLE.com/ ", false).unwrap(),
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
            "https://example.com///",
            "https://example.com/path/..",
            "https://example.com/%2e",
        ] {
            assert!(normalize_instance_url(raw, false).is_err(), "{raw}");
        }
        assert!(normalize_instance_url("http://example.com", true).is_err());
    }
    #[test]
    fn macos_ignores_xdg() {
        let home = Path::new("/Users/example");
        let config_dir = home.join("Library/Application Support");
        assert_eq!(
            resolve_config_path(
                Platform::Macos,
                Some(PathBuf::from("/custom")),
                home,
                &config_dir,
            ),
            config_dir.join("gg.pwm.squelch/config.json")
        );
    }

    #[test]
    fn linux_absolute_xdg() {
        assert_eq!(
            resolve_config_path(
                Platform::Linux,
                Some(PathBuf::from("/custom")),
                Path::new("/home/example"),
                Path::new("/unused"),
            ),
            PathBuf::from("/custom/squelch/config.json")
        );
    }

    #[test]
    fn linux_relative_xdg_falls_back() {
        assert_eq!(
            resolve_config_path(
                Platform::Linux,
                Some(PathBuf::from("relative")),
                Path::new("/home/example"),
                Path::new("/unused"),
            ),
            PathBuf::from("/home/example/.config/squelch/config.json")
        );
    }

    #[test]
    fn linux_home_fallback() {
        assert_eq!(
            resolve_config_path(
                Platform::Linux,
                None,
                Path::new("/home/example"),
                Path::new("/unused"),
            ),
            PathBuf::from("/home/example/.config/squelch/config.json")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes the real macOS config path; quit the app first"]
    fn config_path_probe() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let path = path()?;
        println!("Resolved path: {}", path.display());
        ensure!(path.is_absolute(), "config path is relative");
        let parent = path.parent().context("missing config parent")?;
        let original_mode = fs::metadata(parent).ok().map(|m| m.permissions());
        let backup = tempfile::tempdir_in(parent.parent().context("missing support dir")?)?;
        let saved = backup.path().join("config.json");
        let had_config = path.try_exists()?;
        if had_config {
            fs::rename(&path, &saved)?;
        }
        println!("Existing config backed up: {had_config}");

        // Return errors rather than panic so the original file is restored.
        let result = (|| -> Result<()> {
            save_instance_url("https://example.com")?;
            ensure!(fs::metadata(&path)?.permissions().mode() & 0o777 == 0o600);
            ensure!(fs::metadata(parent)?.permissions().mode() & 0o777 == 0o700);
            println!("PASS save and modes 0600/0700");
            ensure!(load_config()?.instance_url.as_deref() == Some("https://example.com"));
            println!("PASS load");
            clear_instance_url()?;
            ensure!(load_config()?.instance_url.is_none());
            println!("PASS clear");
            Ok(())
        })();
        let cleanup = (|| -> Result<()> {
            if had_config {
                fs::rename(&saved, &path)?;
            } else if path.try_exists()? {
                fs::remove_file(&path)?;
            }
            if let Some(mode) = original_mode {
                fs::set_permissions(parent, mode)?;
            } else if parent.try_exists()? {
                fs::remove_dir(parent)?;
            }
            Ok(())
        })();
        if let Err(error) = cleanup {
            let retained = backup.keep();
            anyhow::bail!(
                "cleanup failed: {error}; backup retained at {}",
                retained.display()
            );
        }
        backup.close()?;
        println!("PASS cleanup; original config restored if present");
        result
    }

    #[test]
    fn xdg_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = resolve_config_path(
            Platform::Linux,
            Some(dir.path().to_owned()),
            Path::new("/unused"),
            Path::new("/unused"),
        );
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
