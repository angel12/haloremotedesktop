//! `config.toml` in the data directory, written with defaults on first start.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use ipnet::IpNet;
use serde::Deserialize;

use crate::ConfigError;

pub const CONFIG_FILE: &str = "config.toml";
pub const DB_FILE: &str = "halo.db";
pub const BACKUPS_DIR: &str = "backups";

/// Written when `config.toml` is missing.
pub const DEFAULT_CONFIG: &str = r#"# Halo server configuration. Restart the server after editing.

# The address people and apps use to reach this server, without a trailing
# slash. Invite and setup links are built from it.
public_url = "http://localhost:8080"

# Where the server listens inside the container.
listen = "0.0.0.0:8080"

# Reverse proxies whose X-Forwarded-For / X-Real-IP headers are believed.
# The default is Docker's bridge range.
trusted_proxies = ["172.16.0.0/12"]

# Nightly backups in <data>/backups: how many to keep, and the local hour (0-23).
backup_keep = 7
backup_hour = 3

# Optional built-in TLS. Normally the reverse proxy terminates TLS.
# tls_cert = "/data/cert.pem"
# tls_key = "/data/key.pem"
"#;

/// The validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// No trailing slash.
    pub public_url: String,
    pub listen: SocketAddr,
    pub trusted_proxies: Vec<IpNet>,
    pub backup_keep: u32,
    pub backup_hour: u8,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    public_url: Option<String>,
    listen: Option<String>,
    trusted_proxies: Option<Vec<String>>,
    backup_keep: Option<u32>,
    backup_hour: Option<u8>,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            public_url: "http://localhost:8080".into(),
            listen: SocketAddr::from(([0, 0, 0, 0], 8080)),
            trusted_proxies: vec![IpNet::from(ipnet::Ipv4Net::new_assert(
                [172, 16, 0, 0].into(),
                12,
            ))],
            backup_keep: 7,
            backup_hour: 3,
            tls_cert: None,
            tls_key: None,
        }
    }
}

impl Config {
    /// Parses and validates `config.toml` text. Missing keys take defaults.
    pub fn parse(text: &str) -> Result<Config, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError::Parse {
            path: PathBuf::from(CONFIG_FILE),
            message: e.to_string(),
        })?;
        let defaults = Config::default();
        let public_url = match raw.public_url {
            Some(url) => normalize_public_url(&url)?,
            None => defaults.public_url,
        };
        let listen = match raw.listen {
            Some(text) => text
                .parse()
                .map_err(|_| ConfigError::Invalid(format!("listen: {text:?} isn't host:port")))?,
            None => defaults.listen,
        };
        let trusted_proxies = match raw.trusted_proxies {
            Some(list) => list
                .iter()
                .map(|text| parse_net(text))
                .collect::<Result<_, _>>()?,
            None => defaults.trusted_proxies,
        };
        let backup_hour = raw.backup_hour.unwrap_or(defaults.backup_hour);
        if backup_hour > 23 {
            return Err(ConfigError::Invalid("backup_hour must be 0-23".into()));
        }
        let backup_keep = raw.backup_keep.unwrap_or(defaults.backup_keep);
        if backup_keep == 0 {
            return Err(ConfigError::Invalid(
                "backup_keep must be at least 1".into(),
            ));
        }
        if raw.tls_cert.is_some() != raw.tls_key.is_some() {
            return Err(ConfigError::Invalid(
                "set both tls_cert and tls_key, or neither".into(),
            ));
        }
        Ok(Config {
            public_url,
            listen,
            trusted_proxies,
            backup_keep,
            backup_hour,
            tls_cert: raw.tls_cert,
            tls_key: raw.tls_key,
        })
    }

    /// Reads `<data_dir>/config.toml`, first writing [`DEFAULT_CONFIG`] there
    /// if it's missing. Creates `data_dir` if needed.
    pub fn load_or_create(data_dir: &Path) -> Result<Config, ConfigError> {
        let path = data_dir.join(CONFIG_FILE);
        let io = |source| ConfigError::Io {
            path: path.clone(),
            source,
        };
        std::fs::create_dir_all(data_dir).map_err(io)?;
        if !path.exists() {
            std::fs::write(&path, DEFAULT_CONFIG).map_err(io)?;
        }
        let text = std::fs::read_to_string(&path).map_err(io)?;
        Config::parse(&text).map_err(|e| match e {
            ConfigError::Parse { message, .. } => ConfigError::Parse {
                path: path.clone(),
                message,
            },
            other => other,
        })
    }

    /// Reads `<data_dir>/config.toml` if it exists, else the defaults; writes
    /// nothing (for `healthcheck`).
    pub fn load_existing(data_dir: &Path) -> Result<Config, ConfigError> {
        let path = data_dir.join(CONFIG_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text).map_err(|e| match e {
                ConfigError::Parse { message, .. } => ConfigError::Parse { path, message },
                other => other,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::parse(""),
            Err(source) => Err(ConfigError::Io { path, source }),
        }
    }

    /// True when `ip` is one of the trusted reverse proxies.
    pub fn is_trusted_proxy(&self, ip: std::net::IpAddr) -> bool {
        self.trusted_proxies.iter().any(|net| net.contains(&ip))
    }
}

fn normalize_public_url(url: &str) -> Result<String, ConfigError> {
    let url = url.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| {
            ConfigError::Invalid("public_url must start with https:// or http://".into())
        })?;
    let invalid = || {
        ConfigError::Invalid(
            "public_url needs a host and must not contain credentials, a query or a fragment"
                .into(),
        )
    };
    let base = url::Url::parse(url).map_err(|_| invalid())?;
    if rest.starts_with('/')
        || !base.username().is_empty()
        || base.password().is_some()
        || rest.contains('\\')
        || rest.contains(char::is_whitespace)
        || !base.has_host()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(base.as_str().trim_end_matches('/').to_owned())
}

fn parse_net(text: &str) -> Result<IpNet, ConfigError> {
    let text = text.trim();
    text.parse::<IpNet>()
        .or_else(|_| text.parse::<std::net::IpAddr>().map(IpNet::from))
        .map_err(|_| ConfigError::Invalid(format!("trusted_proxies: {text:?} isn't a CIDR")))
}

/// The files under the data directory (`/data` in the container).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir(pub PathBuf);

impl DataDir {
    pub fn db_path(&self) -> PathBuf {
        self.0.join(DB_FILE)
    }

    pub fn config_path(&self) -> PathBuf {
        self.0.join(CONFIG_FILE)
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.0.join(BACKUPS_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_file_parses_to_the_defaults() {
        assert_eq!(Config::parse(DEFAULT_CONFIG).unwrap(), Config::default());
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn values_are_read_and_normalized() {
        let config = Config::parse(
            r#"
            public_url = "https://halo.example.com/"
            listen = "127.0.0.1:9000"
            trusted_proxies = ["10.0.0.0/8", "192.168.1.5"]
            backup_keep = 3
            backup_hour = 23
            tls_cert = "/data/c.pem"
            tls_key = "/data/k.pem"
            "#,
        )
        .unwrap();
        assert_eq!(config.public_url, "https://halo.example.com");
        assert_eq!(config.listen, "127.0.0.1:9000".parse().unwrap());
        assert!(config.is_trusted_proxy("10.1.2.3".parse().unwrap()));
        assert!(config.is_trusted_proxy("192.168.1.5".parse().unwrap()));
        assert!(!config.is_trusted_proxy("192.168.1.6".parse().unwrap()));
        assert_eq!((config.backup_keep, config.backup_hour), (3, 23));
        assert_eq!(config.tls_key, Some(PathBuf::from("/data/k.pem")));
    }

    #[test]
    fn public_url_preserves_a_path_prefix_for_both_links() {
        let base = normalize_public_url(" https://halo.example:8443/team/// ").unwrap();
        assert_eq!(
            crate::admin::invite_url(&base, "abc"),
            "https://halo.example:8443/team/invite/abc"
        );
        assert_eq!(
            crate::admin::setup_url(&base, "abc"),
            "https://halo.example:8443/team/admin/setup?token=abc"
        );
    }

    #[test]
    fn bad_values_are_refused() {
        for bad in [
            "public_url = \"halo.example.com\"",
            "public_url = \"https://\"",
            r#"public_url = "https://halo.example/path?x=1""#,
            r#"public_url = "https://halo.example/#""#,
            r#"public_url = "https://halo.example/?""#,
            r#"public_url = "https:///path""#,
            r#"public_url = "https://halo.example:bad""#,
            r#"public_url = "https://user:password@halo.example""#,
            "listen = \"nowhere\"",
            "trusted_proxies = [\"10.0.0.0/33\"]",
            "backup_hour = 24",
            "backup_keep = 0",
            "tls_cert = \"/c.pem\"",
            "unknown_key = 1",
            "backup_hour = \"three\"",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn missing_file_is_written_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let config = Config::load_or_create(&data).unwrap();
        assert_eq!(config, Config::default());
        let written = std::fs::read_to_string(data.join(CONFIG_FILE)).unwrap();
        assert_eq!(written, DEFAULT_CONFIG);
        std::fs::write(data.join(CONFIG_FILE), "backup_keep = 2").unwrap();
        assert_eq!(Config::load_or_create(&data).unwrap().backup_keep, 2);
        std::fs::write(data.join(CONFIG_FILE), "backup_keep = [").unwrap();
        let err = Config::load_or_create(&data).unwrap_err().to_string();
        assert!(err.contains("config.toml"), "{err}");
        let dirs = DataDir(data.clone());
        assert_eq!(dirs.db_path(), data.join("halo.db"));
        assert_eq!(dirs.backups_dir(), data.join("backups"));
    }
}
