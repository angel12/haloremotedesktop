use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("migration to v{version} failed: {source} (backup: {backup:?})")]
    Migration {
        version: u32,
        source: rusqlite::Error,
        backup: Option<PathBuf>,
    },
    #[error("database schema v{found} is newer than this app supports (v{supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("that file isn't a Halo backup")]
    NotABackup,
    #[error("invalid snapshot stamp {0:?}")]
    InvalidStamp(String),
}
