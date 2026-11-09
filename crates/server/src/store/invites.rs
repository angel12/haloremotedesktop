use halo_server_auth::TokenHash;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::StoreError;

/// An invite row. Usable while `used_at` is `None` and `now < expires_at`
/// (see `halo_server_auth::invite_is_usable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub user_id: Uuid,
    pub expires_at: i64,
    pub used_at: Option<i64>,
}

pub fn create_invite(
    conn: &Connection,
    user_id: Uuid,
    hash: &TokenHash,
    expires_at: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO invites (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![hash.as_bytes(), user_id, expires_at],
    )?;
    Ok(())
}

/// Drops every invite of the user (before re-issuing one).
pub fn delete_invites_for(conn: &Connection, user_id: Uuid) -> Result<usize, StoreError> {
    Ok(conn.execute("DELETE FROM invites WHERE user_id = ?1", [user_id])?)
}

pub fn find_invite(conn: &Connection, hash: &TokenHash) -> Result<Option<Invite>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT user_id, expires_at, used_at FROM invites WHERE token_hash = ?1",
            [hash.as_bytes()],
            |row| {
                Ok(Invite {
                    user_id: row.get(0)?,
                    expires_at: row.get(1)?,
                    used_at: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Marks the invite used. Returns false if it was already used or is unknown,
/// so two racing completions can't both succeed.
pub fn mark_invite_used(conn: &Connection, hash: &TokenHash, now: i64) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE invites SET used_at = ?2 WHERE token_hash = ?1 AND used_at IS NULL",
        params![hash.as_bytes(), now],
    )? == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, delete_user, test_conn};
    use halo_server_auth::hash_token;

    #[test]
    fn invites_are_found_by_hash_and_used_once() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        let hash = hash_token("invite-token");
        create_invite(&conn, user.id, &hash, 100).unwrap();
        let invite = find_invite(&conn, &hash).unwrap().unwrap();
        assert_eq!(
            invite,
            Invite {
                user_id: user.id,
                expires_at: 100,
                used_at: None
            }
        );
        assert!(find_invite(&conn, &hash_token("other")).unwrap().is_none());
        assert!(mark_invite_used(&conn, &hash, 50).unwrap());
        assert!(!mark_invite_used(&conn, &hash, 51).unwrap());
        assert_eq!(
            find_invite(&conn, &hash).unwrap().unwrap().used_at,
            Some(50)
        );
        assert_eq!(delete_invites_for(&conn, user.id).unwrap(), 1);
        create_invite(&conn, user.id, &hash, 100).unwrap();
        delete_user(&conn, user.id).unwrap();
        assert!(find_invite(&conn, &hash).unwrap().is_none(), "cascade");
    }
}
