use halo_vault_log::PublicKeys;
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

/// The user's usable key pair: `None` without one, and while an admin's
/// **Reset keys…** has cleared its wraps (`reset_at` set).
pub fn get_key_pair(conn: &Connection, user_id: Uuid) -> Result<Option<StoredKeyPair>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, updated_at
             FROM user_keys WHERE user_id = ?1 AND reset_at IS NULL",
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

/// Replaces only the passphrase wrap. Returns false if the user has no
/// usable key pair (none, or reset).
pub fn update_passphrase_wrap(
    conn: &Connection,
    user_id: Uuid,
    wrapped: &[u8],
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE user_keys SET wrapped_by_passphrase = ?2, updated_at = ?3
         WHERE user_id = ?1 AND reset_at IS NULL",
        params![user_id, wrapped, now],
    )? == 1)
}

/// Replaces only the Recovery Key wrap. Returns false if the user has no
/// usable key pair (none, or reset).
pub fn update_recovery_wrap(
    conn: &Connection,
    user_id: Uuid,
    wrapped: &[u8],
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE user_keys SET wrapped_by_recovery = ?2, updated_at = ?3
         WHERE user_id = ?1 AND reset_at IS NULL",
        params![user_id, wrapped, now],
    )? == 1)
}

/// The public keys in the user's `user_keys` row, reset or not: after a
/// reset they still describe the keys the vault logs pin.
pub fn stored_public_keys(
    conn: &Connection,
    user_id: Uuid,
) -> Result<Option<PublicKeys>, StoreError> {
    let row: Option<(Vec<u8>, Vec<u8>)> = conn
        .query_row(
            "SELECT public_x25519, public_ed25519 FROM user_keys WHERE user_id = ?1",
            [user_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(x, ed)| {
        Ok(PublicKeys {
            x25519: x
                .try_into()
                .map_err(|_| StoreError::Corrupt("user_keys public key"))?,
            ed25519: ed
                .try_into()
                .map_err(|_| StoreError::Corrupt("user_keys public key"))?,
        })
    })
    .transpose()
}

/// When an admin reset the user's keys, if they did and no approved
/// recovery has replaced them since.
pub fn keys_reset_at(conn: &Connection, user_id: Uuid) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT reset_at FROM user_keys WHERE user_id = ?1",
            [user_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// **Reset keys…**: empties both wraps and sets `reset_at`, keeping the
/// public keys. False if the user has no key pair row.
pub fn reset_key_pair(conn: &Connection, user_id: Uuid, now: i64) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE user_keys SET wrapped_by_passphrase = x'', wrapped_by_recovery = x'',
                              reset_at = ?2, updated_at = ?2
         WHERE user_id = ?1",
        params![user_id, now],
    )? == 1)
}

/// An approved recovery: the user's keys become `pair`, `reset_at` is
/// cleared and `statement` (the signed `key_reset`, if a recovery key signed
/// one) is kept for `GET /users/{id}/key-reset`.
pub fn replace_key_pair(
    conn: &Connection,
    user_id: Uuid,
    pair: &StoredKeyPair,
    statement: Option<&[u8]>,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO user_keys (user_id, public_x25519, public_ed25519, wrapped_by_passphrase,
                                wrapped_by_recovery, updated_at, reset_at, key_reset_statement)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)
         ON CONFLICT (user_id) DO UPDATE SET
             public_x25519 = excluded.public_x25519,
             public_ed25519 = excluded.public_ed25519,
             wrapped_by_passphrase = excluded.wrapped_by_passphrase,
             wrapped_by_recovery = excluded.wrapped_by_recovery,
             updated_at = excluded.updated_at,
             reset_at = NULL,
             key_reset_statement = excluded.key_reset_statement",
        params![
            user_id,
            pair.public_x25519,
            pair.public_ed25519,
            pair.wrapped_by_passphrase,
            pair.wrapped_by_recovery,
            now,
            statement
        ],
    )?;
    Ok(())
}

/// The `key_reset` statement of the user's latest approved recovery, if a
/// recovery key signed one.
pub fn key_reset_statement(
    conn: &Connection,
    user_id: Uuid,
) -> Result<Option<Vec<u8>>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT key_reset_statement FROM user_keys WHERE user_id = ?1",
            [user_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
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

    #[test]
    fn a_reset_hides_the_pair_until_a_recovery_replaces_it() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        assert!(!reset_key_pair(&conn, user.id, 1).unwrap());
        let pair = StoredKeyPair {
            public_x25519: vec![1; 32],
            public_ed25519: vec![2; 32],
            wrapped_by_passphrase: vec![3; 10],
            wrapped_by_recovery: vec![4; 10],
            updated_at: 0,
        };
        assert!(insert_key_pair(&conn, user.id, &pair, 5).unwrap());
        assert!(update_recovery_wrap(&conn, user.id, &[6; 9], 6).unwrap());
        assert_eq!(
            get_key_pair(&conn, user.id)
                .unwrap()
                .unwrap()
                .wrapped_by_recovery,
            vec![6; 9]
        );
        assert_eq!(keys_reset_at(&conn, user.id).unwrap(), None);

        assert!(reset_key_pair(&conn, user.id, 7).unwrap());
        assert_eq!(keys_reset_at(&conn, user.id).unwrap(), Some(7));
        assert!(get_key_pair(&conn, user.id).unwrap().is_none());
        assert!(!update_passphrase_wrap(&conn, user.id, &[1], 8).unwrap());
        assert!(!update_recovery_wrap(&conn, user.id, &[1], 8).unwrap());
        assert!(!insert_key_pair(&conn, user.id, &pair, 8).unwrap());
        let kept = stored_public_keys(&conn, user.id).unwrap().unwrap();
        assert_eq!((kept.x25519, kept.ed25519), ([1; 32], [2; 32]));
        assert_eq!(key_reset_statement(&conn, user.id).unwrap(), None);

        let next = StoredKeyPair {
            public_x25519: vec![8; 32],
            public_ed25519: vec![9; 32],
            ..pair
        };
        replace_key_pair(&conn, user.id, &next, Some(b"statement"), 9).unwrap();
        assert_eq!(keys_reset_at(&conn, user.id).unwrap(), None);
        let stored = get_key_pair(&conn, user.id).unwrap().unwrap();
        assert_eq!((stored.public_x25519, stored.updated_at), (vec![8; 32], 9));
        assert_eq!(
            key_reset_statement(&conn, user.id).unwrap().as_deref(),
            Some(&b"statement"[..])
        );
        // Without a statement (a web admin's approval) none is kept.
        replace_key_pair(&conn, user.id, &next, None, 10).unwrap();
        assert_eq!(key_reset_statement(&conn, user.id).unwrap(), None);
    }
}
