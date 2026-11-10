use std::path::PathBuf;

/// Errors from storage and the database pool.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("database schema v{found} is newer than this server supports (v{supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("migration to v{version} failed: {source}")]
    Migration {
        version: u32,
        source: rusqlite::Error,
    },
    #[error("usernames are 1–64 letters, digits, '.', '_', '-' or '@'")]
    InvalidUsername,
    #[error("that username is taken")]
    UsernameTaken,
    #[error("invalid setting: {0}")]
    InvalidSetting(&'static str),
    #[error("a log entry doesn't extend the stored log")]
    LogOutOfOrder,
    #[error("corrupt row: {0}")]
    Corrupt(&'static str),
    #[error("database worker failed: {0}")]
    Worker(String),
    #[error("{0} isn't a Halo server database")]
    NotABackup(PathBuf),
    #[error(
        "A Halo server is still using the database. Stop it first (docker compose stop halo), then run restore again."
    )]
    DatabaseInUse,
}

/// Errors loading `config.toml`.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("config: {0}")]
    Invalid(String),
}
