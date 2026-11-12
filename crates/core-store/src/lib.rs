#![forbid(unsafe_code)]

mod apply;
mod error;
mod keyed_credential;
mod keys;
mod records;
mod repository;
mod snapshot;
mod store;
mod sync;

pub use apply::{DrainReport, Merged, TRASH_DAYS};
pub use error::StoreError;
pub use keyed_credential::credential_key_from_envelope;
pub use keys::VaultKeys;
pub use records::{QuarantinedRow, RecordRow};
pub use repository::{
    rules_for, LoadedCredentials, LoadedTree, MigrateReport, NewRecord, RepoError, Repository,
    ResealedRecord, RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE,
    RTYPE_OVERLAY, RTYPE_PINNED_CERT, RTYPE_VAULT_SETTINGS, VAULT_SETTINGS_RECORD_ID,
};
pub use snapshot::{
    check_backup, list_snapshots, prune_daily_snapshots, prune_snapshots, restore_snapshot,
    snapshot_stamp, SNAPSHOT_PREFIX,
};
pub use store::{Store, META_HEADER};
pub use sync::{
    keys as sync_keys, HeaderUpload, InboxRow, OutboxEntry, MAX_CONFLICTS, RTYPE_DELETED_MARKER,
};
