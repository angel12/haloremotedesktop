//! Synchronous store functions over a `rusqlite::Connection` (or a
//! `Transaction`, which derefs to one). Callers pick the transaction scope;
//! async code reaches these through [`crate::Db::run`].
//!
//! Ids are UUID BLOBs, times Unix seconds, tokens SHA-256 hashes only.

mod admin_sessions;
pub mod audit;
mod devices;
mod directory;
mod invites;
mod keys;
mod log;
mod members;
mod records;
pub mod recovery;
mod rotations;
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
    rename_device, replace_current_refresh, revoke_device, revoke_devices_except,
    revoke_other_devices, revoke_user_devices, rotate_refresh, set_passphrase_at,
    take_refresh_grace, Device, TokenOwner, REFRESH_GRACE_SECS,
};
pub use directory::{
    add_exclusion, admin_remove_rule, all_rules, count_active_users_in_group, create_enrolment,
    delete_enrolment, delete_exclusion, delete_pending_grant, exclusions, find_enrolment,
    get_sync_status, insert_rule, pending_enrolment_secret, pending_grants, put_sync_status,
    put_user_groups, record_wrong_enrolment_code, remove_rule, replace_pending_grants, user_groups,
    users_in_group, vault_rules, vaults_with_rule_activity, PendingGrantRow, RuleRow, SyncCounts,
    SyncOutcome, SyncStatus, ENROLMENT_MAX_WRONG_CODES, ENROLMENT_TTL_SECS,
};
pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
pub use keys::{
    get_key_pair, insert_key_pair, key_reset_statement, keys_reset_at, replace_key_pair,
    reset_key_pair, stored_public_keys, update_passphrase_wrap, update_recovery_wrap,
    StoredKeyPair,
};
pub use log::{append_log, load_log, load_log_after, log_head, log_len, StoredHead};
pub(crate) use log::{replay_stored, role_from_log};
pub use members::{
    admin_removed_members, delete_grant, delete_overlays, insert_grant, list_members,
    mark_admin_removed, mark_departed, replace_grant_keys, replace_grants, set_grant_role,
    set_via_rules, update_grant, GrantKeys, MemberRow, NewGrant,
};
pub use records::{
    apply_push, changes, credential_records, live_credential_ids, vault_head, PushOutcome,
};
pub use rotations::{
    abandon_rotation, abandon_stale_rotation, commit_staged_rotation, create_rotation,
    find_rotation, open_rotation, stage_records, staged_bytes, staged_count, staging_cap,
    touch_rotation, unstageable_ids, Rotation, StagedCommit, MIN_STAGED_BYTES, ROTATION_IDLE_SECS,
};
pub use settings::{
    get_ldap_settings, get_settings, ldap_settings_changes, new_store_epoch, put_ldap_settings,
    set_settings, settings_changes, store_epoch, ServerSettings, ACCESS_TTL_RANGE_SECS,
    DEFAULT_ACCESS_TTL_SECS, DEFAULT_DIRECTORY_SYNC_SECS, DEFAULT_IDLE_LIMIT_DAYS,
    DIRECTORY_SYNC_RANGE_SECS,
};
pub use setup::{
    create_setup_token, delete_first_admin_setup_tokens, delete_setup_tokens_for, find_setup_token,
    mark_setup_token_used, SetupToken,
};
pub use throttle::{clear_throttle, get_throttle, put_throttle};
pub use users::{
    accept_totp_step, apply_directory_check, clear_totp, count_admins, create_directory_user,
    create_user, delete_user, directory_link, directory_users, find_user_by_name, get_user,
    is_recovery_admin, list_users, search_users, set_admin, set_credentials, set_disabled,
    set_password_hash, set_recovery_admin, set_totp_secret, set_user_disabled,
    user_by_directory_id, user_secrets, user_secrets_by_name, validate_username, CheckEffect,
    DirectoryCheck, DirectoryLink, DirectoryState, DirectoryUserRow, DisabledBy, FoundEntry, User,
    UserSecrets, UserWithKeys, MAX_USER_SEARCH,
};
pub use vaults::{
    clear_rotation_due, create_vault, create_vault_with_genesis, delete_vault, get_vault,
    grant_for, is_manager_anywhere, set_rotation_due, set_vault_key_id, set_vault_recovery,
    vault_members, vault_stats, vaults_for_user, vaults_owned_by, CreateVault, GrantRow, Vault,
    VaultRecovery, VaultStats,
};

#[cfg(test)]
pub(crate) fn test_conn() -> rusqlite::Connection {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn
}

/// Entries and users for store tests. Signatures are not checked here (the
/// store never verifies them), so entries carry a dummy one.
#[cfg(test)]
pub(crate) mod fixtures {
    use halo_vault_log::{
        genesis_entry, EntryBody, LogEntry, PublicKeys, Role, Scope, UnsignedEntry,
    };
    use rusqlite::Connection;
    use uuid::Uuid;

    pub fn keys(n: u8) -> PublicKeys {
        PublicKeys {
            x25519: [n; 32],
            ed25519: [n.wrapping_add(1); 32],
        }
    }

    /// A genesis for key generation 1 and credentials-all generation 2.
    pub fn genesis(vault_id: Uuid, creator: Uuid) -> LogEntry {
        genesis_entry(vault_id, 0, creator, keys(1), 1, [1; 32], 2, [2; 32])
            .into_signed([0; 64])
            .unwrap()
    }

    /// The entry after `prev`.
    pub fn follow(prev: &LogEntry, signer: Uuid, body: EntryBody) -> LogEntry {
        UnsignedEntry {
            vault_id: prev.vault_id(),
            seq: prev.seq() + 1,
            prev_hash: prev.hash(),
            time: 0,
            signer,
            body,
        }
        .into_signed([0; 64])
        .unwrap()
    }

    /// An `add` of `user` as Editor with scope All.
    pub fn add(prev: &LogEntry, signer: Uuid, user: Uuid) -> LogEntry {
        follow(
            prev,
            signer,
            EntryBody::Add {
                user,
                keys: keys(9),
                role: Role::Editor,
                scope: Scope::All,
                ck_commits: Vec::new(),
                via_rules: Vec::new(),
            },
        )
    }

    /// A user with a key pair.
    pub fn user_with_keys(conn: &Connection, name: &str) -> Uuid {
        let user = super::create_user(conn, name, false, 0).unwrap();
        let pair = super::StoredKeyPair {
            public_x25519: vec![7; 32],
            public_ed25519: vec![8; 32],
            wrapped_by_passphrase: vec![1],
            wrapped_by_recovery: vec![2],
            updated_at: 0,
        };
        assert!(super::insert_key_pair(conn, user.id, &pair, 0).unwrap());
        user.id
    }
}
