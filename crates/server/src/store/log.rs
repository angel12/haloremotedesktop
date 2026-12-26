//! A vault's membership log: the signed entries (opaque to everything but
//! `halo-vault-log`) in `seq` order, and the head kept on the vault row.

use halo_server_api::{MAX_LOG_BYTES, MAX_LOG_ENTRIES};
use halo_vault_log::{EntryBody, Hash, LogEntry, LogState, GENESIS_PREV_HASH};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::StoreError;

/// The newest log entry: its `seq` and hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredHead {
    pub seq: u64,
    pub hash: Hash,
}

/// The head from the two nullable `vaults` columns.
pub(super) fn head_from_columns(
    seq: Option<i64>,
    hash: Option<Vec<u8>>,
) -> rusqlite::Result<Option<StoredHead>> {
    let corrupt = |index, what| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Blob,
            Box::new(StoreError::Corrupt(what)),
        )
    };
    match (seq, hash) {
        (None, None) => Ok(None),
        (Some(seq), Some(hash)) => Ok(Some(StoredHead {
            seq: u64::try_from(seq).map_err(|_| corrupt(6, "log head seq"))?,
            hash: Hash::try_from(hash).map_err(|_| corrupt(7, "log head hash"))?,
        })),
        _ => Err(corrupt(6, "log head")),
    }
}

/// The vault's log head, `None` while its log is empty (a legacy vault, or
/// an unknown one).
pub fn log_head(conn: &Connection, vault_id: Uuid) -> Result<Option<StoredHead>, StoreError> {
    let columns: Option<(Option<i64>, Option<Vec<u8>>)> = conn
        .query_row(
            "SELECT log_head_seq, log_head_hash FROM vaults WHERE id = ?1",
            [vault_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match columns {
        None => Ok(None),
        Some((seq, hash)) => Ok(head_from_columns(seq, hash)?),
    }
}

/// How many entries the vault's log holds.
pub fn log_len(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM vault_log WHERE vault_id = ?1",
        [vault_id],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// The total size of the vault's stored entries.
fn log_bytes(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
    let bytes: i64 = conn.query_row(
        "SELECT COALESCE(SUM(LENGTH(bytes)), 0) FROM vault_log WHERE vault_id = ?1",
        [vault_id],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(bytes).unwrap_or(0))
}

/// Convert a membership log role to the role used by grants and API responses.
pub(crate) fn role_from_log(role: halo_vault_log::Role) -> halo_server_api::Role {
    use halo_vault_log::Role;
    match role {
        Role::Viewer => halo_server_api::Role::Viewer,
        Role::Editor => halo_server_api::Role::Editor,
        Role::Manager => halo_server_api::Role::Manager,
    }
}

/// An empty stored log has no state. Invalid stored entries are
/// database corruption, distinct from invalid entries submitted by clients.
pub(crate) fn replay_stored(
    conn: &Connection,
    vault_id: Uuid,
) -> Result<Option<LogState>, StoreError> {
    let entries: Vec<LogEntry> = load_log(conn, vault_id)?
        .iter()
        .map(|bytes| LogEntry::from_bytes(bytes))
        .collect::<Result<_, _>>()
        .map_err(|err| {
            tracing::error!("stored log of {vault_id} doesn't decode: {err}");
            StoreError::Corrupt("membership log")
        })?;
    if entries.is_empty() {
        return Ok(None);
    }
    halo_vault_log::replay(vault_id, &entries)
        .map(Some)
        .map_err(|err| {
            tracing::error!("stored log of {vault_id} doesn't replay: {err}");
            StoreError::Corrupt("membership log")
        })
}

/// Every entry of the vault's log, oldest first.
pub fn load_log(conn: &Connection, vault_id: Uuid) -> Result<Vec<Vec<u8>>, StoreError> {
    load_log_after(conn, vault_id, None)
}

/// The entries with `seq` above `after` (all of them for `None`), oldest
/// first.
pub fn load_log_after(
    conn: &Connection,
    vault_id: Uuid,
    after: Option<u64>,
) -> Result<Vec<Vec<u8>>, StoreError> {
    // Genesis is seq 0, so "after nothing" is below it.
    let after = after.map_or(-1, |seq| i64::try_from(seq).unwrap_or(i64::MAX));
    let mut stmt =
        conn.prepare("SELECT bytes FROM vault_log WHERE vault_id = ?1 AND seq > ?2 ORDER BY seq")?;
    let rows = stmt.query_map(params![vault_id, after], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Genesis and rotation have their own audit events outside this function.
/// Adding or changing a member via rules also records pending grant fulfillment.
fn audit_entry(
    conn: &Connection,
    vault_id: Uuid,
    entry: &LogEntry,
    actor: &AuditActor,
    now: i64,
) -> Result<(), StoreError> {
    let body = entry.body();
    let (name, user) = match body {
        EntryBody::Add { user, .. } => (audit::vault::MEMBER_ADDED, Some(*user)),
        EntryBody::Change { user, .. } => (audit::vault::MEMBER_CHANGED, Some(*user)),
        EntryBody::Remove { user } if *user == entry.signer() => {
            (audit::vault::MEMBER_LEFT, Some(*user))
        }
        EntryBody::Remove { user } => (audit::vault::MEMBER_REMOVED, Some(*user)),
        EntryBody::RuleAdd { .. } => (audit::vault::RULE_ADDED, None),
        EntryBody::RuleRemove { .. } => (audit::vault::RULE_REMOVED, None),
        EntryBody::RecoveryOn { .. } => (audit::vault::RECOVERY_ENABLED, None),
        EntryBody::RecoveryOff => (audit::vault::RECOVERY_DISABLED, None),
        EntryBody::Recover { user, .. } => (audit::vault::MEMBER_RECOVERED, Some(*user)),
        EntryBody::Genesis { .. } | EntryBody::Rotate { .. } => return Ok(()),
    };
    let mut event = AuditEvent::new(actor.clone(), name)
        .vault(vault_id)
        .detail("seq", entry.seq());
    if let Some(user) = user {
        let username = super::get_user(conn, user)?.map(|u| u.username);
        event = event.target("user", Some(user), username);
    }
    match body {
        EntryBody::Add {
            role,
            scope,
            via_rules,
            ..
        }
        | EntryBody::Change {
            role,
            scope,
            via_rules,
            ..
        } => {
            event = event
                .detail("role", audit::role_name(*role))
                .detail("scope", audit::scope_summary(scope))
                .detail("via_rules", via_rules.len());
            super::audit::append(conn, &event, now)?;
            if !via_rules.is_empty() {
                event.event = audit::directory::PENDING_GRANT_FULFILLED;
                super::audit::append(conn, &event, now)?;
            }
            return Ok(());
        }
        EntryBody::RuleAdd { rule } => {
            event = event
                .target("rule", Some(rule.id), Some(rule.group_name.clone()))
                .detail("role", audit::role_name(rule.role))
                .detail("scope", audit::scope_summary(&rule.scope));
        }
        EntryBody::RuleRemove { rule_id } => {
            event = event.target("rule", Some(*rule_id), None);
        }
        _ => {}
    }
    super::audit::append(conn, &event, now)?;
    Ok(())
}

/// Appends entries, in order, and moves the head. Each must belong to the
/// vault and extend the head: the next `seq` (0 for a genesis into an empty
/// log) chained to the head's hash; otherwise [`StoreError::LogOutOfOrder`].
/// Refuses with [`StoreError::LogFull`] an append that would take the log
/// past [`MAX_LOG_ENTRIES`] entries or [`MAX_LOG_BYTES`] bytes.
/// This is the storage invariant only: callers replay the entries first.
/// Run inside the transaction that also changes the grants.
///
/// Records the applicable audit events for `actor` in the same transaction.
/// Call [`crate::AppState::audit_written`] after the commit.
pub fn append_log(
    conn: &Connection,
    vault_id: Uuid,
    entries: &[LogEntry],
    actor: &AuditActor,
    now: i64,
) -> Result<StoredHead, StoreError> {
    let mut head = log_head(conn, vault_id)?;
    let added: u64 = entries.iter().map(|e| e.to_bytes().len() as u64).sum();
    if log_len(conn, vault_id)?.saturating_add(entries.len() as u64) > MAX_LOG_ENTRIES as u64
        || log_bytes(conn, vault_id)?.saturating_add(added) > MAX_LOG_BYTES as u64
    {
        return Err(StoreError::LogFull);
    }
    for entry in entries {
        let (next_seq, prev_hash) = head.map_or((0, GENESIS_PREV_HASH), |h| (h.seq + 1, h.hash));
        if entry.vault_id() != vault_id
            || entry.seq() != next_seq
            || entry.unsigned().prev_hash != prev_hash
        {
            return Err(StoreError::LogOutOfOrder);
        }
        conn.execute(
            "INSERT INTO vault_log (vault_id, seq, bytes, signer, kind, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                vault_id,
                i64::try_from(next_seq).map_err(|_| StoreError::LogOutOfOrder)?,
                entry.to_bytes(),
                entry.signer(),
                entry.body().kind_name(),
                now
            ],
        )?;
        audit_entry(conn, vault_id, entry, actor, now)?;
        head = Some(StoredHead {
            seq: next_seq,
            hash: entry.hash(),
        });
    }
    let head = head.ok_or(StoreError::LogOutOfOrder)?;
    conn.execute(
        "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
        params![
            vault_id,
            i64::try_from(head.seq).unwrap_or(i64::MAX),
            head.hash
        ],
    )?;
    Ok(head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditActor;
    use crate::store::fixtures::{add, genesis};
    use crate::store::{create_user, create_vault, test_conn};
    use halo_vault_log::LogEntry;

    fn setup() -> (Connection, Uuid, Uuid) {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let vault = Uuid::new_v4();
        create_vault(&conn, vault, ada.id, &[1], 0).unwrap();
        (conn, vault, ada.id)
    }

    #[test]
    fn a_vault_without_a_log_has_no_head() {
        let (conn, vault, _) = setup();
        assert_eq!(log_head(&conn, vault).unwrap(), None);
        assert!(load_log(&conn, vault).unwrap().is_empty());
        assert_eq!(log_head(&conn, Uuid::new_v4()).unwrap(), None);
    }

    #[test]
    fn entries_append_in_order_and_load_back_replayable() {
        let (conn, vault, ada) = setup();
        let g = genesis(vault, ada);
        let a = add(&g, ada, Uuid::new_v4());
        let head = append_log(
            &conn,
            vault,
            std::slice::from_ref(&g),
            &AuditActor::system(),
            5,
        )
        .unwrap();
        assert_eq!((head.seq, head.hash), (0, g.hash()));
        let head = append_log(
            &conn,
            vault,
            std::slice::from_ref(&a),
            &AuditActor::system(),
            6,
        )
        .unwrap();
        assert_eq!((head.seq, head.hash), (1, a.hash()));
        assert_eq!(log_head(&conn, vault).unwrap(), Some(head));

        let bytes = load_log(&conn, vault).unwrap();
        assert_eq!(bytes, vec![g.to_bytes().to_vec(), a.to_bytes().to_vec()]);
        let entries: Vec<LogEntry> = bytes
            .iter()
            .map(|b| LogEntry::from_bytes(b).unwrap())
            .collect();
        assert_eq!(entries, vec![g, a]);
        assert_eq!(load_log_after(&conn, vault, Some(0)).unwrap(), bytes[1..]);
        assert_eq!(load_log_after(&conn, vault, Some(1)).unwrap().len(), 0);
        assert_eq!(load_log_after(&conn, vault, None).unwrap(), bytes);
        let (signer, kind): (Uuid, String) = conn
            .query_row(
                "SELECT signer, kind FROM vault_log WHERE vault_id = ?1 AND seq = 1",
                [vault],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((signer, kind.as_str()), (ada, "add"));
    }

    /// Fills the log's table past `seq` with rows the head ignores.
    fn pad(conn: &Connection, vault: Uuid, rows: u64, bytes: usize) {
        for i in 0..rows {
            conn.execute(
                "INSERT INTO vault_log (vault_id, seq, bytes, signer, kind, created_at)
                 VALUES (?1, ?2, zeroblob(?3), ?4, 'add', 0)",
                params![vault, 1_000_000 + i as i64, bytes as i64, Uuid::nil()],
            )
            .unwrap();
        }
    }

    #[test]
    fn a_log_may_not_pass_its_entry_count() {
        let (conn, vault, ada) = setup();
        let g = genesis(vault, ada);
        let a = add(&g, ada, Uuid::new_v4());
        // Room for the genesis and one more, then nothing.
        pad(&conn, vault, MAX_LOG_ENTRIES as u64 - 2, 1);
        append_log(
            &conn,
            vault,
            std::slice::from_ref(&g),
            &AuditActor::system(),
            1,
        )
        .unwrap();
        assert_eq!(log_len(&conn, vault).unwrap(), MAX_LOG_ENTRIES as u64 - 1);
        append_log(
            &conn,
            vault,
            std::slice::from_ref(&a),
            &AuditActor::system(),
            1,
        )
        .unwrap();
        assert_eq!(log_len(&conn, vault).unwrap(), MAX_LOG_ENTRIES as u64);
        let b = add(&a, ada, Uuid::new_v4());
        let full = append_log(
            &conn,
            vault,
            std::slice::from_ref(&b),
            &AuditActor::system(),
            1,
        );
        assert!(matches!(full, Err(StoreError::LogFull)), "{full:?}");
        assert_eq!(log_head(&conn, vault).unwrap().unwrap().seq, 1);
        assert_eq!(log_len(&conn, vault).unwrap(), MAX_LOG_ENTRIES as u64);
    }

    #[test]
    fn a_batch_that_would_pass_the_entry_count_is_refused_whole() {
        let (conn, vault, ada) = setup();
        let g = genesis(vault, ada);
        let a = add(&g, ada, Uuid::new_v4());
        pad(&conn, vault, MAX_LOG_ENTRIES as u64 - 1, 1);
        let full = append_log(&conn, vault, &[g, a], &AuditActor::system(), 1);
        assert!(matches!(full, Err(StoreError::LogFull)), "{full:?}");
        assert_eq!(log_head(&conn, vault).unwrap(), None);
    }

    #[test]
    fn a_log_may_not_pass_its_byte_size() {
        let (conn, vault, ada) = setup();
        let g = genesis(vault, ada);
        let a = add(&g, ada, Uuid::new_v4());
        let size = g.to_bytes().len() + a.to_bytes().len();
        // Exactly full after both entries is fine; one byte more is not.
        pad(&conn, vault, 1, MAX_LOG_BYTES - size);
        append_log(
            &conn,
            vault,
            std::slice::from_ref(&g),
            &AuditActor::system(),
            1,
        )
        .unwrap();
        append_log(
            &conn,
            vault,
            std::slice::from_ref(&a),
            &AuditActor::system(),
            1,
        )
        .unwrap();
        assert_eq!(log_bytes(&conn, vault).unwrap(), MAX_LOG_BYTES as u64);
        let b = add(&a, ada, Uuid::new_v4());
        let full = append_log(
            &conn,
            vault,
            std::slice::from_ref(&b),
            &AuditActor::system(),
            1,
        );
        assert!(matches!(full, Err(StoreError::LogFull)), "{full:?}");
    }

    #[test]
    fn several_entries_append_together() {
        let (conn, vault, ada) = setup();
        let g = genesis(vault, ada);
        let a = add(&g, ada, Uuid::new_v4());
        let head = append_log(&conn, vault, &[g, a.clone()], &AuditActor::system(), 5).unwrap();
        assert_eq!((head.seq, head.hash), (1, a.hash()));
        assert_eq!(load_log(&conn, vault).unwrap().len(), 2);
    }

    #[test]
    fn entries_that_do_not_extend_the_head_are_refused_and_change_nothing() {
        let (conn, vault, ada) = setup();
        let g = genesis(vault, ada);
        let a = add(&g, ada, Uuid::new_v4());
        let refused = |r: Result<StoredHead, StoreError>| {
            assert!(matches!(r, Err(StoreError::LogOutOfOrder)), "{r:?}");
        };
        // Not a genesis into an empty log; nothing at all.
        refused(append_log(
            &conn,
            vault,
            std::slice::from_ref(&a),
            &AuditActor::system(),
            1,
        ));
        refused(append_log(&conn, vault, &[], &AuditActor::system(), 1));
        // Another vault's genesis.
        refused(append_log(
            &conn,
            vault,
            &[genesis(Uuid::new_v4(), ada)],
            &AuditActor::system(),
            1,
        ));
        append_log(
            &conn,
            vault,
            std::slice::from_ref(&g),
            &AuditActor::system(),
            1,
        )
        .unwrap();
        // A second genesis, a repeat, and a wrong previous hash.
        refused(append_log(
            &conn,
            vault,
            std::slice::from_ref(&g),
            &AuditActor::system(),
            1,
        ));
        let forked = add(&genesis(vault, Uuid::new_v4()), ada, Uuid::new_v4());
        refused(append_log(
            &conn,
            vault,
            &[forked],
            &AuditActor::system(),
            1,
        ));
        assert_eq!(log_head(&conn, vault).unwrap().unwrap().seq, 0);
        assert_eq!(load_log(&conn, vault).unwrap().len(), 1);
    }
}
