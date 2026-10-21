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
}
