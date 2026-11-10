use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::StoreError;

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

const USER_COLUMNS: &str =
    "id, username, is_admin, disabled, created_at, password_hash, totp_secret, totp_last_step";

fn secrets_from_row(row: &Row<'_>) -> rusqlite::Result<UserSecrets> {
    let password_hash: Option<String> = row.get(5)?;
    let totp_secret: Option<Vec<u8>> = row.get(6)?;
    let totp_last_step: Option<i64> = row.get(7)?;
    Ok(UserSecrets {
        user: User {
            id: row.get(0)?,
            username: row.get(1)?,
            is_admin: row.get(2)?,
            disabled: row.get(3)?,
            created_at: row.get(4)?,
            has_password: password_hash.is_some(),
            has_totp: totp_secret.is_some(),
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
    })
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

pub fn set_disabled(conn: &Connection, id: Uuid, disabled: bool) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET disabled = ?2 WHERE id = ?1",
        params![id, disabled],
    )? == 1)
}

pub fn set_admin(conn: &Connection, id: Uuid, is_admin: bool) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE users SET is_admin = ?2 WHERE id = ?1",
        params![id, is_admin],
    )? == 1)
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
    use crate::store::test_conn;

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
}
