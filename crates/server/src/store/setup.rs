//! Setup tokens: the first-run link that creates the first admin
//! (`user_id = None`, no expiry, replaced at every start while no admin
//! exists) and `reset-admin` links (`user_id = Some`, with an expiry).

use halo_server_auth::TokenHash;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::StoreError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupToken {
    /// `None`: creates the first admin. `Some`: resets that admin's password and TOTP.
    pub user_id: Option<Uuid>,
    pub expires_at: Option<i64>,
    pub used_at: Option<i64>,
}

pub fn create_setup_token(
    conn: &Connection,
    hash: &TokenHash,
    user_id: Option<Uuid>,
    expires_at: Option<i64>,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO setup_tokens (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![hash.as_bytes(), user_id, expires_at],
    )?;
    Ok(())
}

/// Removes every reset token for `user_id` (a new link replaces them).
pub fn delete_setup_tokens_for(conn: &Connection, user_id: Uuid) -> Result<usize, StoreError> {
    Ok(conn.execute("DELETE FROM setup_tokens WHERE user_id = ?1", [user_id])?)
}

/// Removes every first-admin token (a new one replaces them; or an admin now exists).
pub fn delete_first_admin_setup_tokens(conn: &Connection) -> Result<usize, StoreError> {
    Ok(conn.execute("DELETE FROM setup_tokens WHERE user_id IS NULL", [])?)
}

pub fn find_setup_token(
    conn: &Connection,
    hash: &TokenHash,
) -> Result<Option<SetupToken>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT user_id, expires_at, used_at FROM setup_tokens WHERE token_hash = ?1",
            [hash.as_bytes()],
            |row| {
                Ok(SetupToken {
                    user_id: row.get(0)?,
                    expires_at: row.get(1)?,
                    used_at: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Returns false if already used or unknown.
pub fn mark_setup_token_used(
    conn: &Connection,
    hash: &TokenHash,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE setup_tokens SET used_at = ?2 WHERE token_hash = ?1 AND used_at IS NULL",
        params![hash.as_bytes(), now],
    )? == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, test_conn};
    use halo_server_auth::hash_token;

    #[test]
    fn first_admin_and_reset_tokens() {
        let conn = test_conn();
        let first = hash_token("first");
        create_setup_token(&conn, &first, None, None).unwrap();
        let admin = create_user(&conn, "root", true, 0).unwrap();
        let reset = hash_token("reset");
        create_setup_token(&conn, &reset, Some(admin.id), Some(500)).unwrap();
        assert_eq!(
            find_setup_token(&conn, &reset).unwrap().unwrap(),
            SetupToken {
                user_id: Some(admin.id),
                expires_at: Some(500),
                used_at: None
            }
        );
        assert_eq!(delete_first_admin_setup_tokens(&conn).unwrap(), 1);
        assert!(find_setup_token(&conn, &first).unwrap().is_none());
        assert!(mark_setup_token_used(&conn, &reset, 10).unwrap());
        assert!(!mark_setup_token_used(&conn, &reset, 11).unwrap());
        assert_eq!(
            find_setup_token(&conn, &reset).unwrap().unwrap().used_at,
            Some(10)
        );
    }
}
