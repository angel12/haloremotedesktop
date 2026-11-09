use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::StoreError;

/// A user's public keys and wrapped private keys, all opaque.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredKeyPair {
    pub public_x25519: Vec<u8>,
    pub public_ed25519: Vec<u8>,
    pub wrapped_by_passphrase: Vec<u8>,
    pub wrapped_by_recovery: Vec<u8>,
    pub updated_at: i64,
}

impl std::fmt::Debug for StoredKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredKeyPair")
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}

pub fn get_key_pair(conn: &Connection, user_id: Uuid) -> Result<Option<StoredKeyPair>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, updated_at
             FROM user_keys WHERE user_id = ?1",
            [user_id],
            |row| {
                Ok(StoredKeyPair {
                    public_x25519: row.get(0)?,
                    public_ed25519: row.get(1)?,
                    wrapped_by_passphrase: row.get(2)?,
                    wrapped_by_recovery: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            },
        )
        .optional()?)
}

/// First upload only: returns false (and changes nothing) if one exists.
/// `pair.updated_at` is ignored in favour of `now`.
pub fn insert_key_pair(
    conn: &Connection,
    user_id: Uuid,
    pair: &StoredKeyPair,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "INSERT OR IGNORE INTO user_keys
         (user_id, public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            user_id,
            pair.public_x25519,
            pair.public_ed25519,
            pair.wrapped_by_passphrase,
            pair.wrapped_by_recovery,
            now
        ],
    )? == 1)
}

/// Replaces only the passphrase wrap. Returns false if the user has no key pair.
pub fn update_passphrase_wrap(
    conn: &Connection,
    user_id: Uuid,
    wrapped: &[u8],
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE user_keys SET wrapped_by_passphrase = ?2, updated_at = ?3 WHERE user_id = ?1",
        params![user_id, wrapped, now],
    )? == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, test_conn};

    #[test]
    fn key_pair_is_set_once_and_passphrase_wrap_replaced() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        assert!(get_key_pair(&conn, user.id).unwrap().is_none());
        assert!(!update_passphrase_wrap(&conn, user.id, &[1], 1).unwrap());
        let pair = StoredKeyPair {
            public_x25519: vec![1; 32],
            public_ed25519: vec![2; 32],
            wrapped_by_passphrase: vec![3; 10],
            wrapped_by_recovery: vec![4; 10],
            updated_at: 0,
        };
        assert!(insert_key_pair(&conn, user.id, &pair, 5).unwrap());
        let other = StoredKeyPair {
            public_x25519: vec![9; 32],
            ..pair.clone()
        };
        assert!(!insert_key_pair(&conn, user.id, &other, 6).unwrap());
        let stored = get_key_pair(&conn, user.id).unwrap().unwrap();
        assert_eq!(stored.public_x25519, vec![1; 32]);
        assert_eq!(stored.updated_at, 5);
        assert!(update_passphrase_wrap(&conn, user.id, &[7; 12], 8).unwrap());
        let stored = get_key_pair(&conn, user.id).unwrap().unwrap();
        assert_eq!(stored.wrapped_by_passphrase, vec![7; 12]);
        assert_eq!(stored.wrapped_by_recovery, vec![4; 10]);
        assert_eq!(stored.updated_at, 8);
        assert!(!format!("{stored:?}").contains("[7"));
    }
}
