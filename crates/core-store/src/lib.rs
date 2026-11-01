#![forbid(unsafe_code)]

mod error;
mod records;
mod repository;
mod snapshot;
mod store;

pub use error::StoreError;
pub use records::{QuarantinedRow, RecordRow};
pub use repository::{
    LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK,
    RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
};
pub use snapshot::{
    check_backup, list_snapshots, prune_daily_snapshots, prune_snapshots, restore_snapshot,
    snapshot_stamp, SNAPSHOT_PREFIX,
};
pub use store::Store;
