use std::fmt;

use halo_server_api::AccountSource;
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use super::directory::put_user_groups;
use crate::StoreError;

/// Who disabled an account (`users.disabled_by`, set while `disabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisabledBy {
    /// A server admin. Sticks: the directory never re-enables it.
    Admin,
    /// A directory check (disabled, gone, or outside the required group).
    Directory,
}

impl DisabledBy {
    fn text(self) -> &'static str {
        match self {
            DisabledBy::Admin => "admin",
            DisabledBy::Directory => "directory",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "admin" => Some(DisabledBy::Admin),
            "directory" => Some(DisabledBy::Directory),
            _ => None,
        }
    }
}

/// What the last directory check said (`users.directory_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryState {
    Active,
    /// Disabled in the directory, or outside the required group.
    Disabled,
    /// Not found by `directory_id` under the user base.
    Gone,
}

impl DirectoryState {
    fn text(self) -> &'static str {
        match self {
            DirectoryState::Active => "active",
            DirectoryState::Disabled => "disabled",
            DirectoryState::Gone => "gone",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "active" => Some(DirectoryState::Active),
            "disabled" => Some(DirectoryState::Disabled),
            "gone" => Some(DirectoryState::Gone),
            _ => None,
        }
    }
}

/// A user as the admin UI and API see it (no secrets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub is_admin: bool,
    pub disabled: bool,
    pub created_at: i64,
    /// False until the invite (or setup) is completed.
    pub has_password: bool,
    pub has_totp: bool,
    pub source: AccountSource,
    /// Who disabled the account; `Some` exactly while `disabled`.
    pub disabled_by: Option<DisabledBy>,
    /// `None` for a local user.
    pub directory_state: Option<DirectoryState>,
    /// The admin flag follows the directory's admin group.
    pub admin_from_directory: bool,
}

/// A user with the stored password hash and TOTP secret, for sign-in checks.
#[derive(Clone)]
pub struct UserSecrets {
    pub user: User,
    pub password_hash: Option<String>,
    pub totp_secret: Option<Vec<u8>>,
    /// The TOTP step of the last accepted code (a code works once).
    pub totp_last_step: Option<u64>,
}

impl fmt::Debug for UserSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserSecrets")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// A user who has a key pair, as the member picker lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserWithKeys {
    pub id: Uuid,
    pub username: String,
    pub public_x25519: Vec<u8>,
    pub public_ed25519: Vec<u8>,
}

/// Most users [`search_users`] returns.
pub const MAX_USER_SEARCH: usize = 50;

const USER_COLUMNS: &str = "id, username, is_admin, disabled, created_at, password_hash, \
     totp_secret, totp_last_step, source, disabled_by, directory_state, admin_from_directory";

fn secrets_from_row(row: &Row<'_>) -> rusqlite::Result<UserSecrets> {
    let password_hash: Option<String> = row.get(5)?;
    let totp_secret: Option<Vec<u8>> = row.get(6)?;
    let totp_last_step: Option<i64> = row.get(7)?;
    let source: String = row.get(8)?;
    let disabled_by: Option<String> = row.get(9)?;
    let directory_state: Option<String> = row.get(10)?;
    Ok(UserSecrets {
        user: User {
            id: row.get(0)?,
            username: row.get(1)?,
            is_admin: row.get(2)?,
            disabled: row.get(3)?,
            created_at: row.get(4)?,
            has_password: password_hash.is_some(),
            has_totp: totp_secret.is_some(),
            source: if source == "ldap" {
                AccountSource::Ldap
            } else {
                AccountSource::Local
            },
            disabled_by: disabled_by.as_deref().and_then(DisabledBy::parse),
            directory_state: directory_state.as_deref().and_then(DirectoryState::parse),
            admin_from_directory: row.get(11)?,
        },
        password_hash,
        totp_secret,
        totp_last_step: totp_last_step.and_then(|step| u64::try_from(step).ok()),
    })
}

/// Trims and checks a username: 1–64 of ASCII letters, digits, `.`, `_`,
/// `-`, `@`. Case is kept; uniqueness ignores case.
pub fn validate_username(name: &str) -> Result<String, StoreError> {
    let name = name.trim();
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'));
    if ok {
        Ok(name.to_string())
    } else {
        Err(StoreError::InvalidUsername)
    }
}

/// A new user without password or TOTP (set when the invite completes).
pub fn create_user(
    conn: &Connection,
    username: &str,
    is_admin: bool,
    now: i64,
) -> Result<User, StoreError> {
    let username = validate_username(username)?;
    if find_user_by_name(conn, &username)?.is_some() {
        return Err(StoreError::UsernameTaken);
    }
    let id = Uuid::new_v4();
    // Outside a write transaction another insert can win between the check
    // and here: report that as taken too.
    conn.execute(
        "INSERT INTO users (id, username, is_admin, disabled, created_at) VALUES (?1, ?2, ?3, 0, ?4)",
        params![id, username, is_admin, now],
    )
    .map_err(taken_or_sql)?;
    Ok(User {
        id,
        username,
        is_admin,
        disabled: false,
        created_at: now,
        has_password: false,
        has_totp: false,
        source: AccountSource::Local,
        disabled_by: None,
        directory_state: None,
        admin_from_directory: false,
    })
}

/// A new account linked to a directory entry: no password or TOTP (the
/// directory checks the password; the app enrols the TOTP at first sign-in),
/// `directory_state = active`, checked at `now`. `directory_id` is the
/// directory's immutable id and `dn` the entry's DN as the directory
/// returned it. [`StoreError::UsernameTaken`] if the name or the directory
/// id is already linked.
pub fn create_directory_user(
    conn: &Connection,
    username: &str,
    directory_id: &str,
    dn: &str,
    now: i64,
) -> Result<User, StoreError> {
    let username = validate_username(username)?;
    if find_user_by_name(conn, &username)?.is_some()
        || user_by_directory_id(conn, directory_id)?.is_some()
    {
        return Err(StoreError::UsernameTaken);
    }
    let id = Uuid::new_v4();
    conn.execute(
        "INSERT INTO users (id, username, is_admin, disabled, created_at, source,
                            directory_id, directory_dn, directory_state, directory_checked_at)
         VALUES (?1, ?2, 0, 0, ?3, 'ldap', ?4, ?5, 'active', ?3)",
        params![id, username, now, directory_id, dn],
    )
    .map_err(taken_or_sql)?;
    Ok(user_secrets(conn, id)?
        .ok_or(StoreError::Corrupt("new directory user"))?
        .user)
}

/// The user linked to the directory id, if any.
pub fn user_by_directory_id(
    conn: &Connection,
    directory_id: &str,
) -> Result<Option<User>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {USER_COLUMNS} FROM users WHERE directory_id = ?1"),
            [directory_id],
            secrets_from_row,
        )
        .optional()?
        .map(|s| s.user))
}

/// A directory user's link to the directory and when it was last checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryLink {
    pub directory_id: String,
    /// `None` until the first check is recorded.
    pub checked_at: Option<i64>,
}

/// The user's directory link; `None` for a local user or a missing one.
pub fn directory_link(conn: &Connection, id: Uuid) -> Result<Option<DirectoryLink>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT directory_id, directory_checked_at FROM users
             WHERE id = ?1 AND source = 'ldap' AND directory_id IS NOT NULL",
            [id],
            |row| {
                Ok(DirectoryLink {
                    directory_id: row.get(0)?,
                    checked_at: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// One directory user, as the sync walks them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryUserRow {
    pub id: Uuid,
    pub username: String,
    pub directory_id: String,
    pub disabled: bool,
    pub disabled_by: Option<DisabledBy>,
    pub is_admin: bool,
    pub admin_from_directory: bool,
    pub directory_state: Option<DirectoryState>,
    /// When the directory last answered for this user (any path).
    pub directory_checked_at: Option<i64>,
}

/// Every user with `source = ldap`, by username.
pub fn directory_users(conn: &Connection) -> Result<Vec<DirectoryUserRow>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, username, directory_id, disabled, disabled_by, is_admin, admin_from_directory,
                directory_state, directory_checked_at
         FROM users WHERE source = 'ldap' AND directory_id IS NOT NULL
         ORDER BY username COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |row| {
        let disabled_by: Option<String> = row.get(4)?;
        let state: Option<String> = row.get(7)?;
        Ok(DirectoryUserRow {
            id: row.get(0)?,
            username: row.get(1)?,
            directory_id: row.get(2)?,
            disabled: row.get(3)?,
            disabled_by: disabled_by.as_deref().and_then(DisabledBy::parse),
            is_admin: row.get(5)?,
            admin_from_directory: row.get(6)?,
            directory_state: state.as_deref().and_then(DirectoryState::parse),
            directory_checked_at: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A directory entry found for a user, as the check reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundEntry {
    /// The entry's DN as returned (stored as `directory_dn`).
    pub dn: String,
    /// The entry's username attribute.
    pub username: String,
    /// The directory marks the account disabled.
    pub disabled: bool,
    /// The user's groups (DNs; normalised when cached).
    pub groups: Vec<String>,
    /// In the required group, or none is required.
    pub allowed: bool,
    /// In the admin group; `None` when no admin group is configured (the
    /// admin flag is then left alone entirely).
    pub admin: Option<bool>,
}

/// The directory's answer for one user: `None` = not found by `directory_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryCheck {
    pub found: Option<FoundEntry>,
}

/// What [`apply_directory_check`] changed, so the caller can sign devices out
/// and tell streams.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckEffect {
    /// Was enabled, now disabled by the directory.
    pub disabled_now: bool,
    /// Was disabled by the directory, now enabled.
    pub enabled_now: bool,
    /// `is_admin` changed.
    pub admin_changed: bool,
    /// The username changed.
    pub renamed: bool,
    /// A disable or an admin demotion was skipped because this is the last
    /// enabled admin.
    pub kept_last_admin: bool,
}

/// Applies a directory check to a directory user (spec §4.1, §4.2) and
/// stamps `directory_checked_at`. Run in a transaction.
///
/// - Not found: `directory_state = gone`; disabled by the directory if
///   enabled. Groups and the admin flag stay as they were.
/// - Found: the DN is stored; the username follows the directory only if
///   the new one is valid and no *other* user holds it (case-insensitive;
///   a case-only change of one's own name is a rename). Disabled or not
///   `allowed` gives `directory_state = disabled` and disables an enabled
///   account (`disabled_by = directory`); otherwise `active`, and the
///   account is re-enabled only if `disabled_by = directory` (an admin's
///   disable sticks). The group cache is replaced (R6).
/// - Admin flag (found only): `Some(true)` grants admin with
///   `admin_from_directory = 1`; `Some(false)` removes it only when
///   `admin_from_directory = 1`; `None` (no admin group) changes nothing.
///   A hand-set flag is never changed.
/// - The directory never disables the last enabled admin, and never removes
///   admin when no *other* enabled admin would remain (even if this user is
///   currently disabled): `kept_last_admin`. The state still records what the
///   directory said.
///
/// A missing user is a no-op (default effect).
pub fn apply_directory_check(
    conn: &Connection,
    user_id: Uuid,
    check: &DirectoryCheck,
    now: i64,
) -> Result<CheckEffect, StoreError> {
    let mut effect = CheckEffect::default();
    let Some(user) = get_user(conn, user_id)? else {
        return Ok(effect);
    };
    let is_last_enabled_admin = |conn: &Connection, user: &User| -> Result<bool, StoreError> {
        Ok(user.is_admin && !user.disabled && count_admins(conn, true)? <= 1)
    };

    let (state, should_disable) = match &check.found {
        None => (DirectoryState::Gone, true),
        Some(entry) if entry.disabled || !entry.allowed => (DirectoryState::Disabled, true),
        Some(_) => (DirectoryState::Active, false),
    };
    conn.execute(
        "UPDATE users SET directory_state = ?2, directory_checked_at = ?3 WHERE id = ?1",
        params![user_id, state.text(), now],
    )?;

    let mut disabled = user.disabled;
    if should_disable {
        if !disabled {
            if is_last_enabled_admin(conn, &user)? {
                effect.kept_last_admin = true;
            } else {
                set_user_disabled(conn, user_id, true, DisabledBy::Directory)?;
                disabled = true;
                effect.disabled_now = true;
            }
        }
    } else if disabled && user.disabled_by == Some(DisabledBy::Directory) {
        set_user_disabled(conn, user_id, false, DisabledBy::Directory)?;
        disabled = false;
        effect.enabled_now = true;
    }

    if let Some(entry) = &check.found {
        conn.execute(
            "UPDATE users SET directory_dn = ?2 WHERE id = ?1",
            params![user_id, entry.dn],
        )?;
        put_user_groups(conn, user_id, &entry.groups)?;

        if entry.username != user.username {
            if let Ok(name) = validate_username(&entry.username) {
                let held_by_other =
                    find_user_by_name(conn, &name)?.is_some_and(|other| other.id != user_id);
                if !held_by_other {
                    conn.execute(
                        "UPDATE users SET username = ?2 WHERE id = ?1",
                        params![user_id, name],
                    )
                    .map_err(taken_or_sql)?;
                    effect.renamed = true;
                }
            }
        }

        let current = User {
            disabled,
            ..user.clone()
        };
        if entry.admin == Some(true) && !user.is_admin {
            conn.execute(
                "UPDATE users SET is_admin = 1, admin_from_directory = 1 WHERE id = ?1",
                [user_id],
            )?;
            effect.admin_changed = true;
        } else if entry.admin == Some(false) && user.is_admin && user.admin_from_directory {
            let others = count_admins(conn, true)?
                .saturating_sub(u32::from(current.is_admin && !current.disabled));
            if others == 0 {
                effect.kept_last_admin = true;
            } else {
                conn.execute(
                    "UPDATE users SET is_admin = 0, admin_from_directory = 0 WHERE id = ?1",
                    [user_id],
                )?;
                effect.admin_changed = true;
            }
        }
    }
    Ok(effect)
}

/// Sets the TOTP secret and the step of the code that proved it (enrolment),
/// so that code can't be replayed. Returns false if no such user.
pub fn set_totp_secret(
    conn: &Connection,
    id: Uuid,
    secret: &[u8],
    last_step: Option<u64>,
) -> Result<bool, StoreError> {
    let step = last_step
        .map(|s| i64::try_from(s).map_err(|_| StoreError::Corrupt("totp step")))
        .transpose()?;
    Ok(conn.execute(
        "UPDATE users SET totp_secret = ?2, totp_last_step = ?3 WHERE id = ?1",
        params![id, secret, step],
    )? == 1)
}

/// Forgets the TOTP secret and last step (a directory user enrols again at
/// next sign-in). Returns false if no such user.
pub fn clear_totp(conn: &Connection, id: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET totp_secret = NULL, totp_last_step = NULL WHERE id = ?1",
        [id],
    )? == 1)
}

/// A UNIQUE violation on insert means the username is taken.
fn taken_or_sql(err: rusqlite::Error) -> StoreError {
    match err.sqlite_error_code() {
        Some(rusqlite::ErrorCode::ConstraintViolation) => StoreError::UsernameTaken,
        _ => StoreError::Sql(err),
    }
}

pub fn user_secrets(conn: &Connection, id: Uuid) -> Result<Option<UserSecrets>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"),
            [id],
            secrets_from_row,
        )
        .optional()?)
}

/// Case-insensitive lookup.
pub fn user_secrets_by_name(
    conn: &Connection,
    username: &str,
) -> Result<Option<UserSecrets>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {USER_COLUMNS} FROM users WHERE username = ?1"),
            [username.trim()],
            secrets_from_row,
        )
        .optional()?)
}

pub fn get_user(conn: &Connection, id: Uuid) -> Result<Option<User>, StoreError> {
    Ok(user_secrets(conn, id)?.map(|s| s.user))
}

pub fn find_user_by_name(conn: &Connection, username: &str) -> Result<Option<User>, StoreError> {
    Ok(user_secrets_by_name(conn, username)?.map(|s| s.user))
}

/// All users, by username.
pub fn list_users(conn: &Connection) -> Result<Vec<User>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLUMNS} FROM users ORDER BY username COLLATE NOCASE"
    ))?;
    let rows = stmt.query_map([], secrets_from_row)?;
    Ok(rows.map(|r| r.map(|s| s.user)).collect::<Result<_, _>>()?)
}

/// Sets (or with `None`, clears) both factors at once, forgetting the last
/// accepted TOTP step. Returns false if no such user.
pub fn set_credentials(
    conn: &Connection,
    id: Uuid,
    password_hash: Option<&str>,
    totp_secret: Option<&[u8]>,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET password_hash = ?2, totp_secret = ?3, totp_last_step = NULL
         WHERE id = ?1",
        params![id, password_hash, totp_secret],
    )? == 1)
}

/// Records `step` as the user's last accepted TOTP step if it is newer than
/// the stored one. False if it isn't (the code was already used, possibly
/// by a request running at the same time) or no such user.
pub fn accept_totp_step(conn: &Connection, id: Uuid, step: u64) -> Result<bool, StoreError> {
    let step = i64::try_from(step).map_err(|_| StoreError::Corrupt("totp step"))?;
    Ok(conn.execute(
        "UPDATE users SET totp_last_step = ?2
         WHERE id = ?1 AND (totp_last_step IS NULL OR totp_last_step < ?2)",
        params![id, step],
    )? == 1)
}

pub fn set_password_hash(conn: &Connection, id: Uuid, hash: &str) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET password_hash = ?2 WHERE id = ?1",
        params![id, hash],
    )? == 1)
}

/// An administrator's disable / enable: `disabled_by = admin` / NULL.
pub fn set_disabled(conn: &Connection, id: Uuid, disabled: bool) -> Result<bool, StoreError> {
    set_user_disabled(conn, id, disabled, DisabledBy::Admin)
}

/// Disables (recording `by`) or enables (clearing `disabled_by`, `by`
/// ignored). Returns false if no such user.
pub fn set_user_disabled(
    conn: &Connection,
    id: Uuid,
    disabled: bool,
    by: DisabledBy,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET disabled = ?2, disabled_by = ?3 WHERE id = ?1",
        params![id, disabled, disabled.then(|| by.text())],
    )? == 1)
}

/// An administrator's setting of the admin flag. It is then set by hand, so
/// `admin_from_directory` is cleared (the directory never changes it).
pub fn set_admin(conn: &Connection, id: Uuid, is_admin: bool) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET is_admin = ?2, admin_from_directory = 0 WHERE id = ?1",
        params![id, is_admin],
    )? == 1)
}

/// Whether the user carries the Recovery admin flag (`users.recovery_admin`).
/// False for an unknown user.
pub fn is_recovery_admin(conn: &Connection, id: Uuid) -> Result<bool, StoreError> {
    Ok(conn
        .query_row(
            "SELECT recovery_admin FROM users WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Sets or clears the Recovery admin flag. The holder row is the caller's
/// ([`super::recovery::flag_holder`]). Returns false if no such user.
pub fn set_recovery_admin(conn: &Connection, id: Uuid, on: bool) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET recovery_admin = ?2 WHERE id = ?1",
        params![id, on],
    )? == 1)
}

/// Every user with the Recovery admin flag.
pub fn recovery_admins(conn: &Connection) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt = conn.prepare("SELECT id FROM users WHERE recovery_admin = 1")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Admins, optionally only those not disabled.
pub fn count_admins(conn: &Connection, enabled_only: bool) -> Result<u32, StoreError> {
    let sql = if enabled_only {
        "SELECT COUNT(*) FROM users WHERE is_admin = 1 AND disabled = 0"
    } else {
        "SELECT COUNT(*) FROM users WHERE is_admin = 1"
    };
    Ok(conn.query_row(sql, [], |row| row.get(0))?)
}

/// Deletes the user; their invites, devices, tokens, key pair, grants and
/// admin sessions go with them (foreign keys). Vaults they own are left to
/// the caller. Returns false if no such user.
pub fn delete_user(conn: &Connection, id: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute("DELETE FROM users WHERE id = ?1", [id])? == 1)
}

/// Users with a key pair who aren't disabled and whose username starts with
/// `prefix` (case-insensitive; every such user for an empty prefix), by
/// username, at most [`MAX_USER_SEARCH`].
pub fn search_users(conn: &Connection, prefix: &str) -> Result<Vec<UserWithKeys>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT u.id, u.username, k.public_x25519, k.public_ed25519
         FROM users u JOIN user_keys k ON k.user_id = u.id
         WHERE u.disabled = 0 AND substr(u.username, 1, ?2) = ?1 COLLATE NOCASE
         ORDER BY u.username COLLATE NOCASE
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(
        params![prefix, prefix.chars().count(), MAX_USER_SEARCH],
        |row| {
            Ok(UserWithKeys {
                id: row.get(0)?,
                username: row.get(1)?,
                public_x25519: row.get(2)?,
                public_ed25519: row.get(3)?,
            })
        },
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{test_conn, user_groups};

    #[test]
    fn usernames_are_validated_and_unique_ignoring_case() {
        let conn = test_conn();
        assert_eq!(validate_username("  ada.l@lab ").unwrap(), "ada.l@lab");
        for bad in ["", " ", "has space", "ünï", &"x".repeat(65)] {
            assert!(matches!(
                validate_username(bad),
                Err(StoreError::InvalidUsername)
            ));
        }
        let ada = create_user(&conn, "Ada", false, 10).unwrap();
        assert!(!ada.has_password && !ada.has_totp && !ada.is_admin);
        assert!(matches!(
            create_user(&conn, "ada", false, 11),
            Err(StoreError::UsernameTaken)
        ));
        assert_eq!(find_user_by_name(&conn, "ADA").unwrap().unwrap().id, ada.id);
        // A racing insert that slips past the check is still "taken".
        let raced = conn.execute(
            "INSERT INTO users (id, username, is_admin, disabled, created_at) VALUES (?1, 'ADA', 0, 0, 0)",
            [Uuid::new_v4()],
        );
        assert!(matches!(
            taken_or_sql(raced.unwrap_err()),
            StoreError::UsernameTaken
        ));
        assert_eq!(get_user(&conn, ada.id).unwrap().unwrap(), ada);
        assert!(get_user(&conn, Uuid::new_v4()).unwrap().is_none());
    }

    #[test]
    fn credentials_flags_and_listing() {
        let conn = test_conn();
        let b = create_user(&conn, "bob", false, 1).unwrap();
        let a = create_user(&conn, "Alice", true, 2).unwrap();
        assert!(set_credentials(&conn, b.id, Some("$argon2id$x"), Some(&[1; 20])).unwrap());
        let secrets = user_secrets_by_name(&conn, "BOB").unwrap().unwrap();
        assert_eq!(secrets.password_hash.as_deref(), Some("$argon2id$x"));
        assert_eq!(secrets.totp_secret.as_deref(), Some(&[1u8; 20][..]));
        assert!(secrets.user.has_password && secrets.user.has_totp);
        assert!(!format!("{secrets:?}").contains("argon2id"));
        assert!(set_password_hash(&conn, b.id, "$argon2id$y").unwrap());
        assert_eq!(
            user_secrets(&conn, b.id)
                .unwrap()
                .unwrap()
                .password_hash
                .as_deref(),
            Some("$argon2id$y")
        );
        assert_eq!(secrets.totp_last_step, None);
        assert!(accept_totp_step(&conn, b.id, 100).unwrap());
        assert!(!accept_totp_step(&conn, b.id, 100).unwrap(), "used once");
        assert!(!accept_totp_step(&conn, b.id, 99).unwrap());
        assert!(accept_totp_step(&conn, b.id, 101).unwrap());
        assert_eq!(
            user_secrets(&conn, b.id).unwrap().unwrap().totp_last_step,
            Some(101)
        );
        assert!(set_credentials(&conn, b.id, None, None).unwrap());
        let cleared = user_secrets(&conn, b.id).unwrap().unwrap();
        assert!(!cleared.user.has_password);
        assert_eq!(cleared.totp_last_step, None, "a new secret starts over");

        assert_eq!(count_admins(&conn, true).unwrap(), 1);
        assert!(set_disabled(&conn, a.id, true).unwrap());
        assert_eq!(count_admins(&conn, true).unwrap(), 0);
        assert_eq!(count_admins(&conn, false).unwrap(), 1);
        assert!(set_admin(&conn, b.id, true).unwrap());
        assert_eq!(count_admins(&conn, false).unwrap(), 2);
        let names: Vec<_> = list_users(&conn)
            .unwrap()
            .into_iter()
            .map(|u| u.username)
            .collect();
        assert_eq!(names, ["Alice", "bob"]);
        assert!(delete_user(&conn, a.id).unwrap());
        assert!(!delete_user(&conn, a.id).unwrap());
        assert!(!set_disabled(&conn, a.id, false).unwrap());
    }

    use crate::store::fixtures::user_with_keys;

    #[test]
    fn search_matches_prefixes_of_enabled_users_with_keys_ignoring_case() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "Ada");
        let adam = user_with_keys(&conn, "adam.k");
        let off = user_with_keys(&conn, "adrian");
        set_disabled(&conn, off, true).unwrap();
        create_user(&conn, "adele", false, 0).unwrap(); // no key pair
        user_with_keys(&conn, "bea");
        let names = |q: &str| -> Vec<String> {
            search_users(&conn, q)
                .unwrap()
                .into_iter()
                .map(|u| u.username)
                .collect()
        };
        assert_eq!(names("ad"), ["Ada", "adam.k"]);
        assert_eq!(names("AD"), ["Ada", "adam.k"]);
        assert_eq!(names("ada"), ["Ada", "adam.k"]);
        assert_eq!(names("adam"), ["adam.k"]);
        assert_eq!(names("x"), Vec::<String>::new());
        assert_eq!(names("").len(), 3);
        let found = search_users(&conn, "ada").unwrap();
        assert_eq!(found[0].id, ada);
        assert_eq!(found[1].id, adam);
        assert_eq!(
            (&found[0].public_x25519[..], &found[0].public_ed25519[..]),
            (&[7u8; 32][..], &[8u8; 32][..])
        );
        // Wildcard characters are plain text.
        assert_eq!(names("%"), Vec::<String>::new());
        assert_eq!(names("_"), Vec::<String>::new());
    }

    #[test]
    fn search_returns_at_most_fifty() {
        let conn = test_conn();
        for i in 0..60 {
            user_with_keys(&conn, &format!("u{i:02}"));
        }
        let found = search_users(&conn, "u").unwrap();
        assert_eq!(found.len(), MAX_USER_SEARCH);
        assert_eq!(found[0].username, "u00");
    }

    #[test]
    fn directory_users_are_created_found_listed_and_credentials_cleared() {
        let conn = test_conn();
        create_user(&conn, "local", false, 1).unwrap();
        let dana = create_directory_user(&conn, "dana", "id-1", "cn=dana,dc=t", 5).unwrap();
        assert_eq!(
            (
                dana.source,
                dana.directory_state,
                dana.disabled_by,
                dana.admin_from_directory
            ),
            (
                AccountSource::Ldap,
                Some(DirectoryState::Active),
                None,
                false
            )
        );
        assert!(!dana.has_password && !dana.has_totp && !dana.is_admin);
        assert_eq!(user_by_directory_id(&conn, "id-1").unwrap().unwrap(), dana);
        assert!(user_by_directory_id(&conn, "id-2").unwrap().is_none());
        for (name, id) in [("DANA", "id-9"), ("eli", "id-1")] {
            assert!(matches!(
                create_directory_user(&conn, name, id, "dn", 6),
                Err(StoreError::UsernameTaken)
            ));
        }
        assert!(matches!(
            create_directory_user(&conn, "bad name", "id-3", "dn", 6),
            Err(StoreError::InvalidUsername)
        ));
        let rows = directory_users(&conn).unwrap();
        assert_eq!(rows.len(), 1, "local users aren't listed");
        assert_eq!(
            (
                rows[0].id,
                rows[0].username.as_str(),
                rows[0].directory_id.as_str()
            ),
            (dana.id, "dana", "id-1")
        );

        assert!(set_totp_secret(&conn, dana.id, &[7; 20], Some(55)).unwrap());
        let s = user_secrets(&conn, dana.id).unwrap().unwrap();
        assert_eq!(
            (s.totp_secret, s.totp_last_step),
            (Some(vec![7; 20]), Some(55))
        );
        assert!(clear_totp(&conn, dana.id).unwrap());
        let s = user_secrets(&conn, dana.id).unwrap().unwrap();
        assert_eq!(
            (s.totp_secret, s.totp_last_step, s.user.has_totp),
            (None, None, false)
        );
        assert!(!set_totp_secret(&conn, Uuid::new_v4(), &[1], None).unwrap());
        assert!(!clear_totp(&conn, Uuid::new_v4()).unwrap());
    }

    #[test]
    fn disabling_records_who_and_enabling_clears_it() {
        let conn = test_conn();
        let u = create_user(&conn, "u", false, 0).unwrap();
        let by = |conn: &Connection| {
            let u = get_user(conn, u.id).unwrap().unwrap();
            (u.disabled, u.disabled_by)
        };
        assert_eq!(by(&conn), (false, None));
        set_disabled(&conn, u.id, true).unwrap();
        assert_eq!(by(&conn), (true, Some(DisabledBy::Admin)));
        set_user_disabled(&conn, u.id, true, DisabledBy::Directory).unwrap();
        assert_eq!(by(&conn), (true, Some(DisabledBy::Directory)));
        set_disabled(&conn, u.id, false).unwrap();
        assert_eq!(by(&conn), (false, None));
    }

    /// A user's state before a check.
    #[derive(Clone, Copy)]
    struct Before {
        disabled_by: Option<DisabledBy>,
        is_admin: bool,
        admin_from_directory: bool,
    }
    const ENABLED: Before = Before {
        disabled_by: None,
        is_admin: false,
        admin_from_directory: false,
    };

    fn entry() -> FoundEntry {
        FoundEntry {
            dn: "cn=dana,dc=t".into(),
            username: "dana".into(),
            disabled: false,
            groups: vec!["cn=g,dc=t".into()],
            allowed: true,
            admin: Some(false),
        }
    }

    /// What the table expects afterwards.
    struct After {
        disabled: bool,
        disabled_by: Option<DisabledBy>,
        state: DirectoryState,
        is_admin: bool,
        admin_from_directory: bool,
        effect: CheckEffect,
    }

    fn fx(f: impl FnOnce(&mut CheckEffect)) -> CheckEffect {
        let mut e = CheckEffect::default();
        f(&mut e);
        e
    }

    #[test]
    fn apply_directory_check_follows_the_state_tables() {
        use DirectoryState::{Active, Disabled, Gone};
        let dir = Some(DisabledBy::Directory);
        let adm = Some(DisabledBy::Admin);
        // (name, before, other enabled admins, directory says, after)
        let cases: Vec<(&str, Before, u32, Option<FoundEntry>, After)> = vec![
            (
                "active stays enabled",
                ENABLED,
                0,
                Some(entry()),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "disabled in the directory disables",
                ENABLED,
                0,
                Some(FoundEntry { disabled: true, ..entry() }),
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Disabled,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: fx(|e| e.disabled_now = true),
                },
            ),
            (
                "outside the required group disables",
                ENABLED,
                0,
                Some(FoundEntry { allowed: false, ..entry() }),
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Disabled,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: fx(|e| e.disabled_now = true),
                },
            ),
            (
                "gone disables",
                ENABLED,
                0,
                None,
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Gone,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: fx(|e| e.disabled_now = true),
                },
            ),
            (
                "active again re-enables a directory disable",
                Before { disabled_by: dir, ..ENABLED },
                0,
                Some(entry()),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: fx(|e| e.enabled_now = true),
                },
            ),
            (
                "an admin's disable sticks when the directory says active",
                Before { disabled_by: adm, ..ENABLED },
                0,
                Some(entry()),
                After {
                    disabled: true,
                    disabled_by: adm,
                    state: Active,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "an admin's disable stays an admin's when the directory disables too",
                Before { disabled_by: adm, ..ENABLED },
                0,
                Some(FoundEntry { disabled: true, ..entry() }),
                After {
                    disabled: true,
                    disabled_by: adm,
                    state: Disabled,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "still disabled by the directory: nothing to do",
                Before { disabled_by: dir, ..ENABLED },
                0,
                None,
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Gone,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "the admin group grants admin",
                ENABLED,
                0,
                Some(FoundEntry { admin: Some(true), ..entry() }),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: true,
                    admin_from_directory: true,
                    effect: fx(|e| e.admin_changed = true),
                },
            ),
            (
                "leaving the admin group removes a directory admin",
                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
                1,
                Some(entry()),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: fx(|e| e.admin_changed = true),
                },
            ),
            (
                "a hand-made admin is never demoted",
                Before { is_admin: true, ..ENABLED },
                1,
                Some(entry()),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: true,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "a hand-made admin in the admin group stays hand-made",
                Before { is_admin: true, ..ENABLED },
                1,
                Some(FoundEntry { admin: Some(true), ..entry() }),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: true,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "the last enabled admin is not demoted",
                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
                0,
                Some(entry()),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: true,
                    admin_from_directory: true,
                    effect: fx(|e| e.kept_last_admin = true),
                },
            ),
            (
                "the last enabled admin is not disabled",
                Before { is_admin: true, ..ENABLED },
                0,
                Some(FoundEntry { disabled: true, ..entry() }),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Disabled,
                    is_admin: true,
                    admin_from_directory: false,
                    effect: fx(|e| e.kept_last_admin = true),
                },
            ),
            (
                "gone: the last enabled admin is not disabled",
                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
                0,
                None,
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Gone,
                    is_admin: true,
                    admin_from_directory: true,
                    effect: fx(|e| e.kept_last_admin = true),
                },
            ),
            (
                "an admin is disabled when another enabled admin remains",
                Before { is_admin: true, ..ENABLED },
                1,
                Some(FoundEntry { disabled: true, ..entry() }),
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Disabled,
                    is_admin: true,
                    admin_from_directory: false,
                    effect: fx(|e| e.disabled_now = true),
                },
            ),
            (
                "a disabled directory admin who left the group is kept when no other enabled admin remains",
                Before {
                    disabled_by: dir,
                    is_admin: true,
                    admin_from_directory: true,
                },
                0,
                Some(FoundEntry { disabled: true, admin: Some(false), ..entry() }),
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Disabled,
                    is_admin: true,
                    admin_from_directory: true,
                    effect: fx(|e| e.kept_last_admin = true),
                },
            ),
            (
                "a disabled directory admin who left the group loses admin when another enabled admin remains",
                Before {
                    disabled_by: dir,
                    is_admin: true,
                    admin_from_directory: true,
                },
                1,
                Some(FoundEntry { disabled: true, admin: Some(false), ..entry() }),
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Disabled,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: fx(|e| e.admin_changed = true),
                },
            ),
            (
                "no admin group configured leaves a directory admin alone",
                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
                0,
                Some(FoundEntry { admin: None, ..entry() }),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: true,
                    admin_from_directory: true,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "no admin group configured grants nothing",
                ENABLED,
                0,
                Some(FoundEntry { admin: None, ..entry() }),
                After {
                    disabled: false,
                    disabled_by: None,
                    state: Active,
                    is_admin: false,
                    admin_from_directory: false,
                    effect: CheckEffect::default(),
                },
            ),
            (
                "gone leaves the admin flag alone",
                Before {
                    disabled_by: dir,
                    is_admin: true,
                    admin_from_directory: true,
                },
                0,
                None,
                After {
                    disabled: true,
                    disabled_by: dir,
                    state: Gone,
                    is_admin: true,
                    admin_from_directory: true,
                    effect: CheckEffect::default(),
                },
            ),
        ];
        for (name, before, other_admins, found, after) in cases {
            let conn = test_conn();
            for i in 0..other_admins {
                create_user(&conn, &format!("admin{i}"), true, 0).unwrap();
            }
            let dana = create_directory_user(&conn, "dana", "id-1", "cn=old,dc=t", 1).unwrap();
            conn.execute(
                "UPDATE users SET is_admin = ?2, admin_from_directory = ?3,
                        disabled = ?4, disabled_by = ?5 WHERE id = ?1",
                params![
                    dana.id,
                    before.is_admin,
                    before.admin_from_directory,
                    before.disabled_by.is_some(),
                    before.disabled_by.map(DisabledBy::text)
                ],
            )
            .unwrap();
            put_user_groups(&conn, dana.id, &["cn=old,dc=t".to_string()]).unwrap();

            let effect = apply_directory_check(
                &conn,
                dana.id,
                &DirectoryCheck {
                    found: found.clone(),
                },
                99,
            )
            .unwrap();
            let got = get_user(&conn, dana.id).unwrap().unwrap();
            assert_eq!(effect, after.effect, "{name}: effect");
            assert_eq!(got.disabled, after.disabled, "{name}: disabled");
            assert_eq!(got.disabled_by, after.disabled_by, "{name}: disabled_by");
            assert_eq!(got.directory_state, Some(after.state), "{name}: state");
            assert_eq!(got.is_admin, after.is_admin, "{name}: is_admin");
            assert_eq!(
                got.admin_from_directory, after.admin_from_directory,
                "{name}: admin_from_directory"
            );
            let (dn, checked): (String, i64) = conn
                .query_row(
                    "SELECT directory_dn, directory_checked_at FROM users WHERE id = ?1",
                    [dana.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(checked, 99, "{name}: checked_at");
            let groups = user_groups(&conn, dana.id).unwrap();
            match found {
                Some(entry) => {
                    assert_eq!(dn, entry.dn, "{name}: dn");
                    assert_eq!(groups, ["cn=g,dc=t"], "{name}: groups");
                }
                None => {
                    assert_eq!(dn, "cn=old,dc=t", "{name}: dn kept");
                    assert_eq!(groups, ["cn=old,dc=t"], "{name}: groups kept");
                }
            }
        }
    }

    #[test]
    fn apply_directory_check_renames_only_to_a_free_valid_name() {
        let cases: [(&str, &str, bool, &str); 6] = [
            ("free name", "dana.k", true, "dana.k"),
            ("case-only change of its own name", "DANA", true, "DANA"),
            ("taken by another (case-insensitive)", "BOB", false, "dana"),
            ("invalid characters", "dana k", false, "dana"),
            ("empty", "", false, "dana"),
            ("unchanged", "dana", false, "dana"),
        ];
        for (name, new, renamed, expect) in cases {
            let conn = test_conn();
            create_user(&conn, "bob", false, 0).unwrap();
            let dana = create_directory_user(&conn, "dana", "id-1", "dn", 1).unwrap();
            let effect = apply_directory_check(
                &conn,
                dana.id,
                &DirectoryCheck {
                    found: Some(FoundEntry {
                        username: new.into(),
                        ..entry()
                    }),
                },
                5,
            )
            .unwrap();
            assert_eq!(effect.renamed, renamed, "{name}");
            assert_eq!(
                get_user(&conn, dana.id).unwrap().unwrap().username,
                expect,
                "{name}"
            );
        }
    }

    #[test]
    fn apply_directory_check_on_a_missing_user_does_nothing() {
        let conn = test_conn();
        let effect =
            apply_directory_check(&conn, Uuid::new_v4(), &DirectoryCheck { found: None }, 1)
                .unwrap();
        assert_eq!(effect, CheckEffect::default());
    }
}
