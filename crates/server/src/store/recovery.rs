//! The server's recovery key (spec §3, §7.1): the key chain in
//! `recovery_keys`, Recovery admin holders and their sealed seeds in
//! `recovery_holders`, and break-glass challenges and proofs.
//!
//! Also recovery requests (`recovery_requests`), the pending recovers an
//! approval creates (`pending_recovers`), and the vaults whose logs list a
//! user.
//!
//! A holder row exists for every flagged user; its `sealed_seed` is null
//! while the holder is **waiting**. A holder is **confirmed** when their
//! seed is sealed for the current key.

use halo_server_api::RequestState;
use halo_vault_log::{LogEntry, PublicKeys, SignedKeyReset};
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

/// Deletes `user`'s sealed seed (they wait again, still flagged). True if
/// they had one.
pub fn clear_seed(conn: &Connection, user: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE recovery_holders SET sealed_seed = NULL, key_id = NULL, confirmed_by = NULL,
                                     confirmed_at = NULL
         WHERE user_id = ?1 AND sealed_seed IS NOT NULL",
        [user],
    )? == 1)
}

/// The confirmed holders' ids: who to tell about recovery requests.
pub fn confirmed_holders(conn: &Connection) -> Result<Vec<Uuid>, StoreError> {
    Ok(holders(conn)?
        .into_iter()
        .filter(|h| h.state == HolderState::Confirmed)
        .map(|h| h.user_id)
        .collect())
}

/// How long a recovery request stays open (spec §5.2): 7 days.
pub const REQUEST_TTL_SECS: i64 = 7 * 86_400;

/// A recovery request. `Debug` leaves out the wrapped keys.
#[derive(Clone, PartialEq, Eq)]
pub struct RequestRow {
    /// The request.
    pub id: Uuid,
    /// Who asked.
    pub user_id: Uuid,
    /// The new public keys.
    pub public: PublicKeys,
    /// The new private keys wrapped by the new passphrase.
    pub wrapped_by_passphrase: Vec<u8>,
    /// The new private keys wrapped by the new Recovery Key.
    pub wrapped_by_recovery: Vec<u8>,
    /// The device that asked; the one an approval keeps signed in.
    pub device_id: Option<Uuid>,
    /// The address it asked from.
    pub ip: Option<String>,
    /// Unix seconds.
    pub created_at: i64,
    /// When it stops being open.
    pub expires_at: i64,
    /// Where it stands.
    pub state: RequestState,
    /// The holder or admin who approved or denied it.
    pub decided_by: Option<Uuid>,
    /// When it left `open` (decided, cancelled or expired).
    pub decided_at: Option<i64>,
    /// The signed `key_reset` an approval through the recovery key sent.
    pub statement: Option<Vec<u8>>,
}

impl std::fmt::Debug for RequestRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestRow")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("state", &self.state)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// The text `recovery_requests.state` stores.
pub fn state_text(state: RequestState) -> &'static str {
    match state {
        RequestState::Open => "open",
        RequestState::Approved => "approved",
        RequestState::Denied => "denied",
        RequestState::Cancelled => "cancelled",
        RequestState::Expired => "expired",
    }
}

fn state_from(text: &str) -> Option<RequestState> {
    Some(match text {
        "open" => RequestState::Open,
        "approved" => RequestState::Approved,
        "denied" => RequestState::Denied,
        "cancelled" => RequestState::Cancelled,
        "expired" => RequestState::Expired,
        _ => return None,
    })
}

const REQUEST_COLUMNS: &str = "id, user_id, public_x25519, public_ed25519, wrapped_by_passphrase,
     wrapped_by_recovery, device_id, ip, created_at, expires_at, state, decided_by, decided_at,
     statement";

fn request_from_row(row: &Row<'_>) -> rusqlite::Result<RequestRow> {
    let state: String = row.get(10)?;
    Ok(RequestRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        public: PublicKeys {
            x25519: array(row.get(2)?, 2)?,
            ed25519: array(row.get(3)?, 3)?,
        },
        wrapped_by_passphrase: row.get(4)?,
        wrapped_by_recovery: row.get(5)?,
        device_id: row.get(6)?,
        ip: row.get(7)?,
        created_at: row.get(8)?,
        expires_at: row.get(9)?,
        state: state_from(&state).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                10,
                rusqlite::types::Type::Text,
                format!("unknown request state {state:?}").into(),
            )
        })?,
        decided_by: row.get(11)?,
        decided_at: row.get(12)?,
        statement: row.get(13)?,
    })
}

/// A request to store.
pub struct NewRequest<'a> {
    /// Who asks.
    pub user_id: Uuid,
    /// The new public keys.
    pub public: &'a PublicKeys,
    /// The new private keys wrapped by the new passphrase.
    pub wrapped_by_passphrase: &'a [u8],
    /// The new private keys wrapped by the new Recovery Key.
    pub wrapped_by_recovery: &'a [u8],
    /// The asking device.
    pub device_id: Uuid,
    /// The asking address.
    pub ip: &'a str,
}

/// Stores an open request expiring [`REQUEST_TTL_SECS`] from `now`. `None`
/// (nothing written) while the user has an open one.
pub fn insert_request(
    conn: &Connection,
    new: &NewRequest<'_>,
    now: i64,
) -> Result<Option<RequestRow>, StoreError> {
    if open_request_for(conn, new.user_id)?.is_some() {
        return Ok(None);
    }
    let id = Uuid::new_v4();
    conn.execute(
        "INSERT INTO recovery_requests (id, user_id, public_x25519, public_ed25519,
             wrapped_by_passphrase, wrapped_by_recovery, device_id, ip, created_at, expires_at,
             state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'open')",
        params![
            id,
            new.user_id,
            &new.public.x25519[..],
            &new.public.ed25519[..],
            new.wrapped_by_passphrase,
            new.wrapped_by_recovery,
            new.device_id,
            new.ip,
            now,
            now + REQUEST_TTL_SECS
        ],
    )?;
    get_request(conn, id)
}

/// The request with this id.
pub fn get_request(conn: &Connection, id: Uuid) -> Result<Option<RequestRow>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {REQUEST_COLUMNS} FROM recovery_requests WHERE id = ?1"),
            [id],
            request_from_row,
        )
        .optional()?)
}

/// The user's open request, if any (expired or not: see
/// [`expire_requests`]).
pub fn open_request_for(conn: &Connection, user: Uuid) -> Result<Option<RequestRow>, StoreError> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {REQUEST_COLUMNS} FROM recovery_requests
                 WHERE user_id = ?1 AND state = 'open'"
            ),
            [user],
            request_from_row,
        )
        .optional()?)
}

/// The user's newest request.
pub fn latest_request(conn: &Connection, user: Uuid) -> Result<Option<RequestRow>, StoreError> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {REQUEST_COLUMNS} FROM recovery_requests WHERE user_id = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT 1"
            ),
            [user],
            request_from_row,
        )
        .optional()?)
}

/// Every open request, oldest first.
pub fn open_requests(conn: &Connection) -> Result<Vec<RequestRow>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {REQUEST_COLUMNS} FROM recovery_requests WHERE state = 'open'
         ORDER BY created_at, rowid"
    ))?;
    let rows = stmt.query_map([], request_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// How many requests are open.
pub fn open_request_count(conn: &Connection) -> Result<u32, StoreError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM recovery_requests WHERE state = 'open'",
        [],
        |row| row.get(0),
    )?)
}

/// Moves an open request to `state` (decided by `by`, with the approval's
/// `statement`). False if it wasn't open.
pub fn close_request(
    conn: &Connection,
    id: Uuid,
    state: RequestState,
    by: Option<Uuid>,
    statement: Option<&[u8]>,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE recovery_requests SET state = ?2, decided_by = ?3, decided_at = ?4, statement = ?5
         WHERE id = ?1 AND state = 'open'",
        params![id, state_text(state), by, now, statement],
    )? == 1)
}

/// Whether any open request is past its `expires_at` at `now`: a read
/// that lets [`expire_requests`] callers skip a write transaction.
pub fn any_expired(conn: &Connection, now: i64) -> Result<bool, StoreError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM recovery_requests WHERE state = 'open' AND expires_at <= ?1 LIMIT 1",
            [now],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Marks every open request whose `expires_at` has come `expired`, and
/// returns them as they were.
pub fn expire_requests(conn: &Connection, now: i64) -> Result<Vec<RequestRow>, StoreError> {
    let due: Vec<RequestRow> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT {REQUEST_COLUMNS} FROM recovery_requests
             WHERE state = 'open' AND expires_at <= ?1 ORDER BY created_at, rowid"
        ))?;
        let rows = stmt.query_map([now], request_from_row)?;
        rows.collect::<Result<_, _>>()?
    };
    for request in &due {
        close_request(conn, request.id, RequestState::Expired, None, None, now)?;
    }
    Ok(due)
}

/// Records that `user` waits to be re-granted in `vault` (an approved
/// `request`); replaces an earlier one.
pub fn insert_pending_recover(
    conn: &Connection,
    vault: Uuid,
    user: Uuid,
    request: Uuid,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO pending_recovers (vault_id, user_id, request_id, created_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (vault_id, user_id) DO UPDATE SET request_id = excluded.request_id,
                                                       created_at = excluded.created_at",
        params![vault, user, request, now],
    )?;
    Ok(())
}

/// `user`'s pending recovers: `(vault, request)`.
pub fn pending_recovers_for(
    conn: &Connection,
    user: Uuid,
) -> Result<Vec<(Uuid, Uuid)>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT vault_id, request_id FROM pending_recovers WHERE user_id = ?1 ORDER BY vault_id",
    )?;
    let rows = stmt.query_map([user], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One pending recover: `user` waits to be re-granted in `vault`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingRecoverRow {
    /// The vault.
    pub vault_id: Uuid,
    /// The user whose keys were replaced.
    pub user_id: Uuid,
    /// The approved request that created it.
    pub request_id: Uuid,
    /// Unix seconds.
    pub created_at: i64,
}

fn pending_from_row(row: &Row<'_>) -> rusqlite::Result<PendingRecoverRow> {
    Ok(PendingRecoverRow {
        vault_id: row.get(0)?,
        user_id: row.get(1)?,
        request_id: row.get(2)?,
        created_at: row.get(3)?,
    })
}

/// The pending recover of `user` in `vault`, if any.
pub fn get_pending_recover(
    conn: &Connection,
    vault: Uuid,
    user: Uuid,
) -> Result<Option<PendingRecoverRow>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT vault_id, user_id, request_id, created_at FROM pending_recovers
             WHERE vault_id = ?1 AND user_id = ?2",
            params![vault, user],
            pending_from_row,
        )
        .optional()?)
}

/// Deletes the pending recover of `user` in `vault`. True if there was one.
pub fn delete_pending_recover(
    conn: &Connection,
    vault: Uuid,
    user: Uuid,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM pending_recovers WHERE vault_id = ?1 AND user_id = ?2",
        params![vault, user],
    )? == 1)
}

/// The pending recovers of `vault` whose user still holds a live grant
/// there, oldest first.
pub fn pending_recovers_in(
    conn: &Connection,
    vault: Uuid,
) -> Result<Vec<PendingRecoverRow>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT p.vault_id, p.user_id, p.request_id, p.created_at FROM pending_recovers p
         JOIN grants g ON g.vault_id = p.vault_id AND g.user_id = p.user_id
         WHERE p.vault_id = ?1 AND g.admin_removed_at IS NULL
         ORDER BY p.created_at, p.user_id",
    )?;
    let rows = stmt.query_map([vault], pending_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The pending recovers holders complete: those in live vaults with
/// `recovery = 'on'` whose user still holds a live grant and was approved
/// with a signed `key_reset` (a web admin's approval goes to Managers) and
/// whose keys haven't been reset since, oldest first.
pub fn recoverable_pending(conn: &Connection) -> Result<Vec<PendingRecoverRow>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT p.vault_id, p.user_id, p.request_id, p.created_at FROM pending_recovers p
         JOIN vaults v ON v.id = p.vault_id
         JOIN grants g ON g.vault_id = p.vault_id AND g.user_id = p.user_id
         JOIN user_keys k ON k.user_id = p.user_id
         WHERE v.recovery = 'on' AND v.deleted_at IS NULL AND g.admin_removed_at IS NULL
           AND k.key_reset_statement IS NOT NULL AND k.reset_at IS NULL
         ORDER BY p.created_at, p.vault_id, p.user_id",
    )?;
    let rows = stmt.query_map([], pending_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A vault's escrow: its keys sealed to a recovery key. `Debug` leaves out
/// the sealed keys.
#[derive(Clone, PartialEq, Eq)]
pub struct EscrowRow {
    /// The vault key generation `sealed_vk` holds.
    pub key_id: u32,
    /// The CAK generation `sealed_cak` holds.
    pub cak_key_id: u32,
    /// The `recovery_keys` row the keys are sealed to.
    pub recovery_key_id: i64,
    /// The vault key sealed to the recovery X25519 key.
    pub sealed_vk: Vec<u8>,
    /// The CAK sealed to the recovery X25519 key.
    pub sealed_cak: Vec<u8>,
    /// Unix seconds.
    pub updated_at: i64,
}

impl std::fmt::Debug for EscrowRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EscrowRow")
            .field("key_id", &self.key_id)
            .field("cak_key_id", &self.cak_key_id)
            .field("recovery_key_id", &self.recovery_key_id)
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}

/// Stores `escrow` as the vault's, replacing any earlier one.
pub fn put_escrow(conn: &Connection, vault: Uuid, escrow: &EscrowRow) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO vault_escrow (vault_id, key_id, cak_key_id, recovery_key_id, sealed_vk,
                                   sealed_cak, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (vault_id) DO UPDATE SET
           key_id = excluded.key_id, cak_key_id = excluded.cak_key_id,
           recovery_key_id = excluded.recovery_key_id, sealed_vk = excluded.sealed_vk,
           sealed_cak = excluded.sealed_cak, updated_at = excluded.updated_at",
        params![
            vault,
            escrow.key_id,
            escrow.cak_key_id,
            escrow.recovery_key_id,
            escrow.sealed_vk,
            escrow.sealed_cak,
            escrow.updated_at
        ],
    )?;
    Ok(())
}

/// The vault's escrow, if it has one.
pub fn get_escrow(conn: &Connection, vault: Uuid) -> Result<Option<EscrowRow>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT key_id, cak_key_id, recovery_key_id, sealed_vk, sealed_cak, updated_at
             FROM vault_escrow WHERE vault_id = ?1",
            [vault],
            |row| {
                Ok(EscrowRow {
                    key_id: row.get(0)?,
                    cak_key_id: row.get(1)?,
                    recovery_key_id: row.get(2)?,
                    sealed_vk: row.get(3)?,
                    sealed_cak: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            },
        )
        .optional()?)
}

/// Deletes the vault's escrow. True if it had one.
pub fn delete_escrow(conn: &Connection, vault: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute("DELETE FROM vault_escrow WHERE vault_id = ?1", [vault])? == 1)
}

/// The vaults in which `user` owns overlay records.
pub fn overlay_vaults(conn: &Connection, user: Uuid) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT vault_id FROM records WHERE owner_id = ?1 AND rtype = 'overlay'",
    )?;
    let rows = stmt.query_map([user], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A live vault whose replayed log lists a user as a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedVault {
    /// The vault.
    pub vault_id: Uuid,
    /// `vaults.recovery` is `on`: holders can re-grant the user.
    pub recoverable: bool,
    /// The keys the log pins for the user.
    pub keys: PublicKeys,
}

/// The live vaults whose replayed membership log lists `user`, among those
/// where they hold a live grant (a member an admin or the directory removed
/// has lost access and waits only for the rotation's `remove`).
pub fn logged_vaults(conn: &Connection, user: Uuid) -> Result<Vec<LoggedVault>, StoreError> {
    let candidates: Vec<(Uuid, bool)> = {
        let mut stmt = conn.prepare(
            "SELECT v.id, v.recovery = 'on' FROM grants g JOIN vaults v ON v.id = g.vault_id
             WHERE g.user_id = ?1 AND g.admin_removed_at IS NULL AND v.deleted_at IS NULL
             ORDER BY v.created_at, v.id",
        )?;
        let rows = stmt.query_map([user], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let corrupt = |_| StoreError::Corrupt("membership log");
    let mut out = Vec::new();
    for (vault_id, recoverable) in candidates {
        let entries = super::load_log(conn, vault_id)?
            .iter()
            .map(|bytes| LogEntry::from_bytes(bytes))
            .collect::<Result<Vec<_>, _>>()
            .map_err(corrupt)?;
        if entries.is_empty() {
            continue;
        }
        let state = halo_vault_log::replay(vault_id, &entries).map_err(corrupt)?;
        if let Some(member) = state.member(user) {
            out.push(LoggedVault {
                vault_id,
                recoverable,
                keys: member.keys,
            });
        }
    }
    Ok(out)
}

/// Whether a signed `key_reset` resets the keys a vault's log holds for its
/// user: it decodes and its `old` keys are `log_keys`. Holders re-grant a
/// member only then; after a second recovery, a vault not re-granted in
/// between still logs keys older than the latest statement's `old`, so its
/// Managers re-add them there. The signature was checked at approval.
pub fn statement_resets(statement: Option<&[u8]>, log_keys: &PublicKeys) -> bool {
    statement
        .and_then(|bytes| SignedKeyReset::from_bytes(bytes).ok())
        .is_some_and(|signed| signed.statement.old == *log_keys)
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

    fn new_request(user: Uuid, public: &PublicKeys) -> NewRequest<'_> {
        NewRequest {
            user_id: user,
            public,
            wrapped_by_passphrase: &[1; 4],
            wrapped_by_recovery: &[2; 4],
            device_id: Uuid::from_u128(5),
            ip: "192.0.2.1",
        }
    }

    #[test]
    fn one_open_request_per_user_until_it_closes_or_expires() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let bob = user_with_keys(&conn, "bob");
        let first = insert_request(&conn, &new_request(ada, &keys(3)), 100)
            .unwrap()
            .unwrap();
        assert_eq!(first.state, RequestState::Open);
        assert_eq!(first.expires_at, 100 + REQUEST_TTL_SECS);
        assert_eq!(first.device_id, Some(Uuid::from_u128(5)));
        assert!(!format!("{first:?}").contains("[1"));
        assert_eq!(
            insert_request(&conn, &new_request(ada, &keys(4)), 101).unwrap(),
            None
        );
        let other = insert_request(&conn, &new_request(bob, &keys(5)), 102)
            .unwrap()
            .unwrap();
        assert_eq!(open_request_count(&conn).unwrap(), 2);
        assert_eq!(open_requests(&conn).unwrap()[0].id, first.id);

        assert!(
            close_request(&conn, first.id, RequestState::Denied, Some(bob), None, 110).unwrap()
        );
        assert!(!close_request(&conn, first.id, RequestState::Approved, None, None, 111).unwrap());
        let denied = get_request(&conn, first.id).unwrap().unwrap();
        assert_eq!(
            (denied.state, denied.decided_by, denied.decided_at),
            (RequestState::Denied, Some(bob), Some(110))
        );
        assert_eq!(open_request_for(&conn, ada).unwrap(), None);
        let second = insert_request(&conn, &new_request(ada, &keys(6)), 120)
            .unwrap()
            .unwrap();
        assert_eq!(latest_request(&conn, ada).unwrap().unwrap().id, second.id);

        // Only requests whose time has come expire.
        assert!(!any_expired(&conn, 102 + REQUEST_TTL_SECS - 1).unwrap());
        assert!(expire_requests(&conn, 102 + REQUEST_TTL_SECS - 1)
            .unwrap()
            .is_empty());
        assert!(any_expired(&conn, 102 + REQUEST_TTL_SECS).unwrap());
        let expired = expire_requests(&conn, 102 + REQUEST_TTL_SECS).unwrap();
        assert_eq!(expired.len(), 1);
        assert!(!any_expired(&conn, 102 + REQUEST_TTL_SECS).unwrap());
        assert_eq!(expired[0].id, other.id);
        assert_eq!(
            get_request(&conn, other.id).unwrap().unwrap().state,
            RequestState::Expired
        );
        assert_eq!(open_request_count(&conn).unwrap(), 1);
    }

    #[test]
    fn seeds_clear_and_pending_recovers_replace() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        flag_holder(&conn, ada, None, 1).unwrap();
        let key = insert_first_key(&conn, &keys(1), ada, 2).unwrap().unwrap();
        share_seed(&conn, ada, b"sealed", key, ada, 3).unwrap();
        assert_eq!(confirmed_holders(&conn).unwrap(), vec![ada]);
        assert!(clear_seed(&conn, ada).unwrap());
        assert!(!clear_seed(&conn, ada).unwrap());
        assert_eq!(
            holder_state(&conn, ada).unwrap(),
            Some(HolderState::Waiting)
        );
        assert!(confirmed_holders(&conn).unwrap().is_empty());

        let (vault, first, second) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        insert_pending_recover(&conn, vault, ada, first, 10).unwrap();
        insert_pending_recover(&conn, vault, ada, second, 11).unwrap();
        assert_eq!(
            pending_recovers_for(&conn, ada).unwrap(),
            vec![(vault, second)]
        );
    }

    #[test]
    fn escrow_is_replaced_and_pending_recovers_listed_for_live_grants() {
        use crate::store::{create_vault, mark_admin_removed, set_vault_recovery, VaultRecovery};
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let bob = user_with_keys(&conn, "bob");
        let (on, off) = (Uuid::from_u128(10), Uuid::from_u128(11));
        create_vault(&conn, on, ada, &[1], 1).unwrap();
        create_vault(&conn, off, bob, &[1], 1).unwrap();
        set_vault_recovery(&conn, on, VaultRecovery::On).unwrap();

        assert_eq!(get_escrow(&conn, on).unwrap(), None);
        let mut escrow = EscrowRow {
            key_id: 1,
            cak_key_id: 2,
            recovery_key_id: 1,
            sealed_vk: vec![7; 40],
            sealed_cak: vec![8; 40],
            updated_at: 5,
        };
        put_escrow(&conn, on, &escrow).unwrap();
        escrow.key_id = 2;
        escrow.sealed_vk = vec![9; 40];
        put_escrow(&conn, on, &escrow).unwrap();
        assert_eq!(get_escrow(&conn, on).unwrap(), Some(escrow.clone()));
        assert!(!format!("{escrow:?}").contains("[9"));
        assert!(delete_escrow(&conn, on).unwrap());
        assert!(!delete_escrow(&conn, on).unwrap());

        let request = Uuid::from_u128(3);
        insert_pending_recover(&conn, on, ada, request, 20).unwrap();
        insert_pending_recover(&conn, off, bob, request, 21).unwrap();
        let mine = get_pending_recover(&conn, on, ada).unwrap().unwrap();
        assert_eq!((mine.request_id, mine.created_at), (request, 20));
        assert_eq!(get_pending_recover(&conn, on, bob).unwrap(), None);
        // Only an approval with a signed key_reset goes to holders.
        let listed = |conn: &Connection| -> Vec<(Uuid, Uuid)> {
            recoverable_pending(conn)
                .unwrap()
                .iter()
                .map(|p| (p.vault_id, p.user_id))
                .collect()
        };
        assert!(listed(&conn).is_empty());
        conn.execute(
            "UPDATE user_keys SET key_reset_statement = x'01' WHERE user_id = ?1",
            [ada],
        )
        .unwrap();
        let listed: Vec<_> = recoverable_pending(&conn)
            .unwrap()
            .iter()
            .map(|p| (p.vault_id, p.user_id))
            .collect();
        assert_eq!(listed, vec![(on, ada)]);
        // Reset keys leave nothing to recover from: no longer listed.
        assert!(crate::store::reset_key_pair(&conn, ada, 21).unwrap());
        assert!(recoverable_pending(&conn).unwrap().is_empty());
        assert_eq!(pending_recovers_in(&conn, off).unwrap().len(), 1);
        // A member an administrator cut off is no longer waiting.
        mark_admin_removed(&conn, off, bob, 22).unwrap();
        assert!(pending_recovers_in(&conn, off).unwrap().is_empty());
        assert!(delete_pending_recover(&conn, on, ada).unwrap());
        assert!(!delete_pending_recover(&conn, on, ada).unwrap());
        assert!(recoverable_pending(&conn).unwrap().is_empty());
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
