//! Synchronous store functions over a `rusqlite::Connection` (or a
//! `Transaction`, which derefs to one). Callers pick the transaction scope;
//! async code reaches these through [`crate::Db::run`].
//!
//! Ids are UUID BLOBs, times Unix seconds, tokens SHA-256 hashes only.

mod admin_sessions;
mod devices;
mod invites;
mod keys;
mod records;
mod settings;
mod setup;
mod throttle;
mod users;
mod vaults;

pub use admin_sessions::{
    create_admin_session, delete_admin_session, delete_admin_sessions_for, get_admin_session,
    purge_expired_admin_sessions, touch_admin_session, AdminSession,
};
pub use devices::{
    access_token_owner, create_access_token, create_device, device_by_refresh,
    device_by_retired_refresh, get_device, list_devices, purge_expired_access_tokens, purge_stale,
    rename_device, replace_current_refresh, revoke_device, revoke_other_devices,
    revoke_user_devices, rotate_refresh, set_passphrase_at, take_refresh_grace, Device, TokenOwner,
    REFRESH_GRACE_SECS,
};
pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
pub use records::{apply_push, changes, vault_head, PushOutcome};
pub use settings::{
    get_settings, new_store_epoch, set_settings, store_epoch, ServerSettings,
    ACCESS_TTL_RANGE_SECS, DEFAULT_ACCESS_TTL_SECS, DEFAULT_IDLE_LIMIT_DAYS,
};
pub use setup::{
    create_setup_token, delete_first_admin_setup_tokens, find_setup_token, mark_setup_token_used,
    SetupToken,
};
pub use throttle::{clear_throttle, get_throttle, put_throttle};
pub use users::{
    accept_totp_step, count_admins, create_user, delete_user, find_user_by_name, get_user,
    list_users, set_admin, set_credentials, set_disabled, set_password_hash, user_secrets,
    user_secrets_by_name, validate_username, User, UserSecrets,
};
pub use vaults::{
    create_vault, delete_vault, get_vault, grant_for, vault_members, vault_stats, vaults_for_user,
    vaults_owned_by, CreateVault, GrantRow, Vault, VaultStats,
};

#[cfg(test)]
pub(crate) fn test_conn() -> rusqlite::Connection {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn
}
