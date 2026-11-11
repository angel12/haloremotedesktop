//! The server's recovery key (spec §3, §7.1): the key chain in
//! `recovery_keys`, Recovery admin holders and their sealed seeds in
//! `recovery_holders`, and break-glass challenges and proofs.
//!
//! A holder row exists for every flagged user; its `sealed_seed` is null
//! while the holder is **waiting**. A holder is **confirmed** when their
//! seed is sealed for the current key.

use halo_vault_log::PublicKeys;
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::StoreError;

/// The `server_settings` key set when a confirmed holder is removed and
/// cleared when the key is replaced: "Consider replacing the recovery key".
const CONSIDER_REPLACING: &str = "recovery_consider_replacing";

/// One generation of the server's recovery key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryKeyRow {
    /// Increasing with each replacement.
    pub id: i64,
    /// The public keys.
    pub public: PublicKeys,
    /// The `successor` statement (signed by the previous key) that
    /// introduced this key; `None` for the first key.
    pub successor: Option<Vec<u8>>,
    /// The user who set it up or replaced the previous key.
    pub created_by: Uuid,
    /// Unix seconds.
    pub created_at: i64,
    /// When a successor replaced it; `None` for the current key.
    pub replaced_at: Option<i64>,
}

fn array(bytes: Vec<u8>, column: usize) -> rusqlite::Result<[u8; 32]> {
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Blob,
            "a recovery public key is not 32 bytes".into(),
        )
    })
}

const KEY_COLUMNS: &str =
    "id, public_x25519, public_ed25519, successor_statement, created_by, created_at, replaced_at";

fn key_from_row(row: &Row<'_>) -> rusqlite::Result<RecoveryKeyRow> {
    Ok(RecoveryKeyRow {
        id: row.get(0)?,
        public: PublicKeys {
            x25519: array(row.get(1)?, 1)?,
            ed25519: array(row.get(2)?, 2)?,
        },
        successor: row.get(3)?,
        created_by: row.get(4)?,
        created_at: row.get(5)?,
        replaced_at: row.get(6)?,
    })
}

/// The current key (`replaced_at` null), if the server has one.
pub fn current_key(conn: &Connection) -> Result<Option<RecoveryKeyRow>, StoreError> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {KEY_COLUMNS} FROM recovery_keys WHERE replaced_at IS NULL
                 ORDER BY id DESC LIMIT 1"
            ),
            [],
            key_from_row,
        )
        .optional()?)
}

/// Every key the server has had, oldest first.
pub fn key_chain(conn: &Connection) -> Result<Vec<RecoveryKeyRow>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {KEY_COLUMNS} FROM recovery_keys ORDER BY id"
    ))?;
    let rows = stmt.query_map([], key_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Inserts the first key. `None` (and nothing written) if the server has
/// ever had one: later keys come only through [`replace_key`].
pub fn insert_first_key(
    conn: &Connection,
    public: &PublicKeys,
    by: Uuid,
    now: i64,
) -> Result<Option<i64>, StoreError> {
    let exists: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM recovery_keys)", [], |r| {
        r.get(0)
    })?;
    if exists {
        return Ok(None);
    }
    conn.execute(
        "INSERT INTO recovery_keys (public_x25519, public_ed25519, created_by, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![&public.x25519[..], &public.ed25519[..], by, now],
    )?;
    Ok(Some(conn.last_insert_rowid()))
}

/// Retires the current key and inserts `public` with its `statement`;
/// clears "Consider replacing the recovery key". Returns the new key's id.
/// The caller has checked the statement.
pub fn replace_key(
    conn: &Connection,
    public: &PublicKeys,
    statement: &[u8],
    by: Uuid,
    now: i64,
) -> Result<i64, StoreError> {
    conn.execute(
        "UPDATE recovery_keys SET replaced_at = ?1 WHERE replaced_at IS NULL",
        [now],
    )?;
    conn.execute(
        "INSERT INTO recovery_keys (public_x25519, public_ed25519, successor_statement,
                                    created_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![&public.x25519[..], &public.ed25519[..], statement, by, now],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "DELETE FROM server_settings WHERE key = ?1",
        [CONSIDER_REPLACING],
    )?;
    Ok(id)
}

/// Whether a holder has the seed of the current key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderState {
    /// Flagged; no holder has shared the current seed with them yet.
    Waiting,
    /// Their seed is sealed for the current key.
    Confirmed,
}

/// A flagged user, as holder lists show them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderRow {
    /// The flagged user.
    pub user_id: Uuid,
    /// Their username now.
    pub username: String,
    /// Whether they hold the current key's seed.
    pub state: HolderState,
    /// The user's public keys; `None` without a key pair.
    pub public: Option<PublicKeys>,
    /// The key their seed is sealed for, if any.
    pub key_id: Option<i64>,
}

/// Adds a waiting holder row for `user` (nothing if they have one).
pub fn flag_holder(
    conn: &Connection,
    user: Uuid,
    by: Option<Uuid>,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT OR IGNORE INTO recovery_holders (user_id, flagged_by, flagged_at)
         VALUES (?1, ?2, ?3)",
        params![user, by, now],
    )?;
    Ok(())
}

/// Deletes `user`'s holder row and any sealed seed. False if they had none.
pub fn unflag_holder(conn: &Connection, user: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute("DELETE FROM recovery_holders WHERE user_id = ?1", [user])? == 1)
}

/// `user`'s state, or `None` without a holder row.
pub fn holder_state(conn: &Connection, user: Uuid) -> Result<Option<HolderState>, StoreError> {
    Ok(holders(conn)?
        .into_iter()
        .find(|h| h.user_id == user)
        .map(|h| h.state))
}

/// Every holder row, by username.
pub fn holders(conn: &Connection) -> Result<Vec<HolderRow>, StoreError> {
    let current = current_key(conn)?.map(|k| k.id);
    let mut stmt = conn.prepare(
        "SELECT h.user_id, u.username, h.sealed_seed IS NOT NULL, h.key_id,
                k.public_x25519, k.public_ed25519
         FROM recovery_holders h
         JOIN users u ON u.id = h.user_id
         LEFT JOIN user_keys k ON k.user_id = h.user_id
         ORDER BY u.username COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |row| {
        let sealed: bool = row.get(2)?;
        let key_id: Option<i64> = row.get(3)?;
        let x: Option<Vec<u8>> = row.get(4)?;
        let ed: Option<Vec<u8>> = row.get(5)?;
        let public = match (x, ed) {
            (Some(x), Some(ed)) => Some(PublicKeys {
                x25519: array(x, 4)?,
                ed25519: array(ed, 5)?,
            }),
            _ => None,
        };
        let confirmed = sealed && current.is_some() && key_id == current;
        Ok(HolderRow {
            user_id: row.get(0)?,
            username: row.get(1)?,
            state: if confirmed {
                HolderState::Confirmed
            } else {
                HolderState::Waiting
            },
            public,
            key_id,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `(sealed seed, key id)` for a confirmed holder of the current key.
pub fn holder_seed(conn: &Connection, user: Uuid) -> Result<Option<(Vec<u8>, i64)>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT h.sealed_seed, h.key_id FROM recovery_holders h
             JOIN recovery_keys k ON k.id = h.key_id AND k.replaced_at IS NULL
             WHERE h.user_id = ?1 AND h.sealed_seed IS NOT NULL",
            [user],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Stores `user`'s seed sealed for key `key_id`, shared by `by`. False if
/// they have no holder row.
pub fn share_seed(
    conn: &Connection,
    user: Uuid,
    sealed: &[u8],
    key_id: i64,
    by: Uuid,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE recovery_holders SET sealed_seed = ?2, key_id = ?3, confirmed_by = ?4,
                                     confirmed_at = ?5
         WHERE user_id = ?1",
        params![user, sealed, key_id, by, now],
    )? == 1)
}

/// Deletes every sealed seed except those of `keep`: their holders wait
/// again. Used when the key is replaced.
pub fn clear_seeds_except(conn: &Connection, keep: &[Uuid]) -> Result<(), StoreError> {
    let mut stmt = conn.prepare(
        "UPDATE recovery_holders SET sealed_seed = NULL, key_id = NULL, confirmed_by = NULL,
                                     confirmed_at = NULL
         WHERE user_id = ?1",
    )?;
    for holder in holders(conn)? {
        if !keep.contains(&holder.user_id) {
            stmt.execute([holder.user_id])?;
        }
    }
    Ok(())
}

/// Flagged users and how many of them wait for a seed: who to tell, and
/// what, after holders change (`{ "recovery_holders": n }`).
pub fn holders_notice(conn: &Connection) -> Result<(Vec<Uuid>, u32), StoreError> {
    let rows = holders(conn)?;
    let waiting = rows
        .iter()
        .filter(|h| h.state == HolderState::Waiting)
        .count();
    Ok((
        rows.iter().map(|h| h.user_id).collect(),
        u32::try_from(waiting).unwrap_or(u32::MAX),
    ))
}

/// Remembers that a confirmed holder was removed, for "Consider replacing
/// the recovery key".
pub fn set_consider_replacing(conn: &Connection, now: i64) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO server_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![CONSIDER_REPLACING, now.to_string()],
    )?;
    Ok(())
}

/// Whether a confirmed holder was removed since the key was last replaced.
pub fn consider_replacing(conn: &Connection) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM server_settings WHERE key = ?1)",
        [CONSIDER_REPLACING],
        |row| row.get(0),
    )?)
}

/// Vaults whose escrow is sealed to a key other than `current_key_id`.
pub fn vaults_on_previous_key(conn: &Connection, current_key_id: i64) -> Result<u32, StoreError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM vault_escrow WHERE recovery_key_id <> ?1",
        [current_key_id],
        |row| row.get(0),
    )?)
}

/// Stores a break-glass challenge for `device`; drops expired ones.
pub fn insert_challenge(
    conn: &Connection,
    nonce: &[u8],
    device: Uuid,
    expires_at: i64,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM recovery_challenges WHERE expires_at <= ?1",
        [now],
    )?;
    conn.execute(
        "INSERT INTO recovery_challenges (nonce, device_id, expires_at) VALUES (?1, ?2, ?3)",
        params![nonce, device, expires_at],
    )?;
    Ok(())
}

/// Uses up `device`'s challenge `nonce`: true if it exists and hasn't
/// expired. Deleted either way, so each nonce is answered once; another
/// device's nonce is left alone.
pub fn take_challenge(
    conn: &Connection,
    nonce: &[u8],
    device: Uuid,
    now: i64,
) -> Result<bool, StoreError> {
    let expires_at: Option<i64> = conn
        .query_row(
            "DELETE FROM recovery_challenges WHERE nonce = ?1 AND device_id = ?2
             RETURNING expires_at",
            params![nonce, device],
            |row| row.get(0),
        )
        .optional()?;
    Ok(expires_at.is_some_and(|expires_at| expires_at > now))
}

/// When the access token with this hash expires, if it exists.
pub fn access_token_expiry(
    conn: &Connection,
    token_hash: &[u8],
) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT expires_at FROM access_tokens WHERE hash = ?1",
            [token_hash],
            |row| row.get(0),
        )
        .optional()?)
}

/// Records that the access token `token_hash` proved key `key_id` until
/// `expires_at`; drops expired proofs.
pub fn insert_proof(
    conn: &Connection,
    token_hash: &[u8],
    key_id: i64,
    expires_at: i64,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute("DELETE FROM recovery_proofs WHERE expires_at <= ?1", [now])?;
    conn.execute(
        "INSERT INTO recovery_proofs (token_hash, recovery_key_id, expires_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (token_hash) DO UPDATE SET recovery_key_id = excluded.recovery_key_id,
                                                expires_at = excluded.expires_at",
        params![token_hash, key_id, expires_at],
    )?;
    Ok(())
}

/// The key a live proof for `token_hash` is for.
pub fn proof_for(
    conn: &Connection,
    token_hash: &[u8],
    now: i64,
) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT recovery_key_id FROM recovery_proofs WHERE token_hash = ?1 AND expires_at > ?2",
            params![token_hash, now],
            |row| row.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::fixtures::{keys, user_with_keys};
    use crate::store::test_conn;

    #[test]
    fn the_first_key_once_then_successors_in_a_chain() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        assert_eq!(current_key(&conn).unwrap(), None);
        let first = insert_first_key(&conn, &keys(1), ada, 10).unwrap().unwrap();
        assert_eq!(insert_first_key(&conn, &keys(2), ada, 11).unwrap(), None);
        set_consider_replacing(&conn, 12).unwrap();
        assert!(consider_replacing(&conn).unwrap());
        let second = replace_key(&conn, &keys(3), b"statement", ada, 20).unwrap();
        assert!(second > first);
        assert!(!consider_replacing(&conn).unwrap());
        let chain = key_chain(&conn).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].replaced_at, Some(20));
        assert_eq!(chain[0].successor, None);
        assert_eq!(chain[1].successor.as_deref(), Some(&b"statement"[..]));
        let current = current_key(&conn).unwrap().unwrap();
        assert_eq!((current.id, current.public), (second, keys(3)));
        assert_eq!(insert_first_key(&conn, &keys(4), ada, 30).unwrap(), None);
    }

    #[test]
    fn holders_wait_until_sealed_for_the_current_key() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let bob = user_with_keys(&conn, "bob");
        flag_holder(&conn, ada, None, 1).unwrap();
        flag_holder(&conn, bob, Some(ada), 1).unwrap();
        flag_holder(&conn, bob, Some(ada), 2).unwrap();
        assert_eq!(holders(&conn).unwrap().len(), 2);
        assert_eq!(holders_notice(&conn).unwrap().1, 2);
        let key = insert_first_key(&conn, &keys(1), ada, 5).unwrap().unwrap();
        assert!(share_seed(&conn, ada, b"sealed-a", key, ada, 5).unwrap());
        assert!(share_seed(&conn, bob, b"sealed-b", key, ada, 6).unwrap());
        let stranger = Uuid::new_v4();
        assert!(!share_seed(&conn, stranger, b"x", key, ada, 6).unwrap());
        assert_eq!(
            holder_seed(&conn, ada).unwrap(),
            Some((b"sealed-a".to_vec(), key))
        );
        assert_eq!(
            holder_state(&conn, bob).unwrap(),
            Some(HolderState::Confirmed)
        );

        // A replacement keeps only the seeds re-shared for it.
        let next = replace_key(&conn, &keys(2), b"s", ada, 7).unwrap();
        assert_eq!(holder_seed(&conn, ada).unwrap(), None);
        clear_seeds_except(&conn, &[ada]).unwrap();
        assert!(share_seed(&conn, ada, b"sealed-a2", next, ada, 7).unwrap());
        assert_eq!(
            holder_state(&conn, ada).unwrap(),
            Some(HolderState::Confirmed)
        );
        assert_eq!(
            holder_state(&conn, bob).unwrap(),
            Some(HolderState::Waiting)
        );
        assert_eq!(holders_notice(&conn).unwrap(), (vec![ada, bob], 1));
        let row = holders(&conn).unwrap().remove(1);
        assert_eq!((row.username.as_str(), row.key_id), ("bob", None));
        assert!(row.public.is_some());

        assert!(unflag_holder(&conn, bob).unwrap());
        assert!(!unflag_holder(&conn, bob).unwrap());
        assert_eq!(holder_state(&conn, bob).unwrap(), None);
    }

    #[test]
    fn challenges_are_single_use_and_bound_to_a_device() {
        let conn = test_conn();
        let (mac, phone) = (Uuid::new_v4(), Uuid::new_v4());
        insert_challenge(&conn, &[1; 32], mac, 100, 0).unwrap();
        insert_challenge(&conn, &[2; 32], mac, 100, 0).unwrap();
        insert_challenge(&conn, &[3; 32], mac, 100, 0).unwrap();
        assert!(!take_challenge(&conn, &[1; 32], phone, 10).unwrap());
        // The other device's try left the nonce to its owner.
        assert!(take_challenge(&conn, &[1; 32], mac, 10).unwrap());
        assert!(!take_challenge(&conn, &[1; 32], mac, 10).unwrap());
        assert!(take_challenge(&conn, &[2; 32], mac, 10).unwrap());
        assert!(!take_challenge(&conn, &[3; 32], mac, 100).unwrap());
        assert!(!take_challenge(&conn, &[9; 32], mac, 10).unwrap());
    }

    #[test]
    fn proofs_last_until_they_expire() {
        let conn = test_conn();
        insert_proof(&conn, &[1; 32], 4, 100, 0).unwrap();
        assert_eq!(proof_for(&conn, &[1; 32], 99).unwrap(), Some(4));
        assert_eq!(proof_for(&conn, &[1; 32], 100).unwrap(), None);
        assert_eq!(proof_for(&conn, &[2; 32], 0).unwrap(), None);
        insert_proof(&conn, &[2; 32], 5, 300, 200).unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM recovery_proofs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 1, "the expired proof was dropped");
    }
}
