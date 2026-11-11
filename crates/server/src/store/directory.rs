//! Directory state: cached group membership, TOTP enrolments, the sync
//! status, the mirror of each vault's group rules, and pending grants.
//!
//! Stored forms (documented here so later tasks agree):
//! - Group DNs are stored through [`halo_server_ldap::normalize_dn`], so
//!   comparisons are plain string equality.
//! - A rule's or pending grant's `role` is `"viewer"` or `"editor"` (the
//!   same text `grants.role` uses; `"manager"` is never stored here).
//! - `scope` is JSON: `"all"`, `"none"` or `{"selected":["<uuid>",...]}`
//!   (the same text `grants.scope` uses).
//! - `rule_ids` is a JSON array of rule UUID strings, ascending.

use halo_server_auth::{new_token, NewToken, TokenHash};
use halo_server_ldap::normalize_dn;
use halo_vault_log::{Role, Rule, Scope};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::StoreError;

/// How long an in-app TOTP enrolment token lives.
pub const ENROLMENT_TTL_SECS: i64 = 600;

// ---- group cache (R6) ----

/// Replaces the cached groups of a directory user (DNs are normalised;
/// duplicates collapse).
pub fn put_user_groups(
    conn: &Connection,
    user_id: Uuid,
    groups: &[String],
) -> Result<(), StoreError> {
    conn.execute("DELETE FROM user_groups WHERE user_id = ?1", [user_id])?;
    let mut stmt = conn
        .prepare_cached("INSERT OR IGNORE INTO user_groups (user_id, group_dn) VALUES (?1, ?2)")?;
    for group in groups {
        stmt.execute(params![user_id, normalize_dn(group)])?;
    }
    Ok(())
}

/// The user's cached group DNs (normalised), sorted.
pub fn user_groups(conn: &Connection, user_id: Uuid) -> Result<Vec<String>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT group_dn FROM user_groups WHERE user_id = ?1 ORDER BY group_dn")?;
    let rows = stmt.query_map([user_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Users whose cached groups contain `group_dn` (normalised here).
pub fn users_in_group(conn: &Connection, group_dn: &str) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT user_id FROM user_groups WHERE group_dn = ?1 ORDER BY user_id")?;
    let rows = stmt.query_map([normalize_dn(group_dn)], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// How many enabled directory users are in the group (a rule's
/// `matching_users`).
pub fn count_active_users_in_group(conn: &Connection, group_dn: &str) -> Result<u32, StoreError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM user_groups g JOIN users u ON u.id = g.user_id
         WHERE g.group_dn = ?1 AND u.source = 'ldap' AND u.disabled = 0",
        [normalize_dn(group_dn)],
        |row| row.get(0),
    )?)
}

/// Vaults where rules may have something to do: those with rules, pending
/// grants or rule-managed members.
pub fn vaults_with_rule_activity(conn: &Connection) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT vault_id FROM vault_rules
         UNION SELECT vault_id FROM pending_grants
         UNION SELECT vault_id FROM rule_exclusions
         UNION SELECT vault_id FROM grants WHERE via_rules IS NOT NULL
         ORDER BY 1",
    )?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

// ---- exclusions: manual removals stick (§5.5) ----

/// Remembers that a Manager removed the user (or they left) while rules
/// could still give them access: no pending grant until they stop matching
/// every rule of the vault.
pub fn add_exclusion(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT OR IGNORE INTO rule_exclusions (vault_id, user_id, created_at)
         VALUES (?1, ?2, ?3)",
        params![vault_id, user_id, now],
    )?;
    Ok(())
}

/// The vault's excluded users.
pub fn exclusions(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT user_id FROM rule_exclusions WHERE vault_id = ?1 ORDER BY user_id")?;
    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Lifts the exclusion. False if there was none.
pub fn delete_exclusion(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM rule_exclusions WHERE vault_id = ?1 AND user_id = ?2",
        params![vault_id, user_id],
    )? == 1)
}

// ---- TOTP enrolments ----

/// Starts an enrolment for the user with a fresh `secret`, replacing any
/// earlier one of theirs. The returned token goes to the client; only its
/// hash is stored. Valid for [`ENROLMENT_TTL_SECS`].
pub fn create_enrolment(
    conn: &Connection,
    user_id: Uuid,
    secret: &[u8],
    now: i64,
) -> Result<NewToken, StoreError> {
    conn.execute("DELETE FROM totp_enrolments WHERE user_id = ?1", [user_id])?;
    conn.execute("DELETE FROM totp_enrolments WHERE expires_at <= ?1", [now])?;
    let token = new_token();
    conn.execute(
        "INSERT INTO totp_enrolments (token_hash, user_id, secret, expires_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            token.hash.as_bytes(),
            user_id,
            secret,
            now + ENROLMENT_TTL_SECS
        ],
    )?;
    Ok(token)
}

/// The secret of the user's pending enrolment, if there is one that hasn't
/// expired at `now`. Doesn't consume it.
pub fn pending_enrolment_secret(
    conn: &Connection,
    user_id: Uuid,
    now: i64,
) -> Result<Option<Vec<u8>>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT secret FROM totp_enrolments WHERE user_id = ?1 AND expires_at > ?2",
            params![user_id, now],
            |row| row.get(0),
        )
        .optional()?)
}

/// How many wrong codes an enrolment token survives; the last one spends it.
/// A convenience for typos, not a security limit: whoever holds the token
/// was handed its secret and can compute the code. Guessing is bounded by
/// the `ip:` throttle and by needing the directory password for each token.
pub const ENROLMENT_MAX_WRONG_CODES: i64 = 5;

/// The `(user id, secret)` of the enrolment `hash` names, if it is known and
/// not expired at `now`. An expired row is deleted and reported as `None`.
/// Doesn't consume it: call inside a write transaction together with
/// [`delete_enrolment`] or [`record_wrong_enrolment_code`], so that of two
/// racing requests only one can win.
pub fn find_enrolment(
    conn: &Connection,
    hash: &TokenHash,
    now: i64,
) -> Result<Option<(Uuid, Vec<u8>)>, StoreError> {
    let row: Option<(Uuid, Vec<u8>, i64)> = conn
        .query_row(
            "SELECT user_id, secret, expires_at FROM totp_enrolments WHERE token_hash = ?1",
            [hash.as_bytes()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((user, secret, expires_at)) = row else {
        return Ok(None);
    };
    if now < expires_at {
        Ok(Some((user, secret)))
    } else {
        delete_enrolment(conn, hash)?;
        Ok(None)
    }
}

/// Spends the enrolment. True if the row existed.
pub fn delete_enrolment(conn: &Connection, hash: &TokenHash) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM totp_enrolments WHERE token_hash = ?1",
        [hash.as_bytes()],
    )? == 1)
}

/// Counts a wrong code against the enrolment; the
/// [`ENROLMENT_MAX_WRONG_CODES`]th deletes it. Returns whether the token is
/// still alive afterwards.
pub fn record_wrong_enrolment_code(
    conn: &Connection,
    hash: &TokenHash,
) -> Result<bool, StoreError> {
    conn.execute(
        "UPDATE totp_enrolments SET wrong_codes = wrong_codes + 1 WHERE token_hash = ?1",
        [hash.as_bytes()],
    )?;
    let deleted = conn.execute(
        "DELETE FROM totp_enrolments WHERE token_hash = ?1 AND wrong_codes >= ?2",
        params![hash.as_bytes(), ENROLMENT_MAX_WRONG_CODES],
    )?;
    Ok(deleted == 0)
}

// ---- sync status ----

/// How a sync run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOutcome {
    Ok,
    Failed,
    /// The safety brake stopped it with nothing applied (`paused_gone` users
    /// would have been marked gone).
    Paused,
}

/// What a sync run did or would do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCounts {
    pub checked: u32,
    pub disabled: u32,
    pub enabled: u32,
    pub gone: u32,
    pub pending: u32,
    pub removed: u32,
}

/// The single `ldap_sync` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncStatus {
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub outcome: SyncOutcome,
    pub counts: SyncCounts,
    pub error: Option<String>,
    /// With `Paused`: how many users would be marked gone.
    pub paused_gone: Option<u32>,
}

fn outcome_text(outcome: SyncOutcome) -> &'static str {
    match outcome {
        SyncOutcome::Ok => "ok",
        SyncOutcome::Failed => "failed",
        SyncOutcome::Paused => "paused",
    }
}

/// The last sync run's status, or `None` if none ever ran.
pub fn get_sync_status(conn: &Connection) -> Result<Option<SyncStatus>, StoreError> {
    let row = conn
        .query_row(
            "SELECT started_at, finished_at, outcome, counts, error, paused_gone
             FROM ldap_sync WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<u32>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((started_at, finished_at, outcome, counts, error, paused_gone)) = row else {
        return Ok(None);
    };
    let outcome = match outcome.as_deref() {
        Some("ok") => SyncOutcome::Ok,
        Some("failed") => SyncOutcome::Failed,
        Some("paused") => SyncOutcome::Paused,
        _ => return Err(StoreError::Corrupt("sync outcome")),
    };
    let counts = match counts {
        Some(text) => {
            serde_json::from_str(&text).map_err(|_| StoreError::Corrupt("sync counts"))?
        }
        None => SyncCounts::default(),
    };
    Ok(Some(SyncStatus {
        started_at,
        finished_at,
        outcome,
        counts,
        error,
        paused_gone,
    }))
}

/// Replaces the status row.
pub fn put_sync_status(conn: &Connection, status: &SyncStatus) -> Result<(), StoreError> {
    let counts =
        serde_json::to_string(&status.counts).map_err(|_| StoreError::Corrupt("sync counts"))?;
    conn.execute(
        "INSERT INTO ldap_sync (id, started_at, finished_at, outcome, counts, error, paused_gone)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET
           started_at = excluded.started_at, finished_at = excluded.finished_at,
           outcome = excluded.outcome, counts = excluded.counts, error = excluded.error,
           paused_gone = excluded.paused_gone",
        params![
            status.started_at,
            status.finished_at,
            outcome_text(status.outcome),
            counts,
            status.error,
            status.paused_gone
        ],
    )?;
    Ok(())
}

// ---- role / scope text ----

fn role_text(role: Role) -> Result<&'static str, StoreError> {
    match role {
        Role::Viewer => Ok("viewer"),
        Role::Editor => Ok("editor"),
        // A Manager rule is refused by the log.
        Role::Manager => Err(StoreError::Corrupt("manager rule")),
    }
}

fn role_parse(text: &str) -> Result<Role, StoreError> {
    match text {
        "viewer" => Ok(Role::Viewer),
        "editor" => Ok(Role::Editor),
        _ => Err(StoreError::Corrupt("rule role")),
    }
}

fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::All => "\"all\"".to_string(),
        Scope::None => "\"none\"".to_string(),
        Scope::Selected(ids) => serde_json::json!({ "selected": ids }).to_string(),
    }
}

fn scope_parse(text: &str) -> Result<Scope, StoreError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Wire {
        All,
        None,
        Selected(Vec<Uuid>),
    }
    Ok(
        match serde_json::from_str(text).map_err(|_| StoreError::Corrupt("rule scope"))? {
            Wire::All => Scope::All,
            Wire::None => Scope::None,
            Wire::Selected(ids) => Scope::Selected(ids),
        },
    )
}

// ---- rules (R7) ----

/// A group rule as mirrored from the vault's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRow {
    pub rule_id: Uuid,
    /// Normalised DN.
    pub group_dn: String,
    pub group_name: String,
    pub role: Role,
    pub scope: Scope,
    pub created_at: i64,
    /// Set when a server admin deleted the rule: it produces no pending
    /// grants and counts as not matching, until a Manager signs
    /// `rule_remove` (which deletes the row).
    pub admin_removed_at: Option<i64>,
}

const RULE_COLUMNS: &str =
    "rule_id, group_dn, group_name, role, scope, created_at, admin_removed_at";

fn rule_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<RuleRow, StoreError>> {
    let role: String = row.get(3)?;
    let scope: String = row.get(4)?;
    let base = (
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(5)?,
        row.get(6)?,
    );
    Ok((|| {
        Ok(RuleRow {
            rule_id: base.0,
            group_dn: base.1,
            group_name: base.2,
            role: role_parse(&role)?,
            scope: scope_parse(&scope)?,
            created_at: base.3,
            admin_removed_at: base.4,
        })
    })())
}

/// The vault's rules (admin-removed ones included), oldest first.
pub fn vault_rules(conn: &Connection, vault_id: Uuid) -> Result<Vec<RuleRow>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RULE_COLUMNS} FROM vault_rules WHERE vault_id = ?1 ORDER BY created_at, rule_id"
    ))?;
    let rows = stmt.query_map([vault_id], rule_from_row)?;
    rows.map(|r| r?).collect()
}

/// Every vault's rules, by vault then age.
pub fn all_rules(conn: &Connection) -> Result<Vec<(Uuid, RuleRow)>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RULE_COLUMNS}, vault_id FROM vault_rules
         ORDER BY vault_id, created_at, rule_id"
    ))?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, Uuid>(7)?, rule_from_row(row)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (vault, rule) = row?;
        out.push((vault, rule?));
    }
    Ok(out)
}

/// Mirrors a `rule_add` entry (the DN is normalised). A rule id already
/// present is a constraint error (the log refuses reuse).
pub fn insert_rule(
    conn: &Connection,
    vault_id: Uuid,
    rule: &Rule,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO vault_rules (vault_id, rule_id, group_dn, group_name, role, scope, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            vault_id,
            rule.id,
            normalize_dn(&rule.group_dn),
            rule.group_name,
            role_text(rule.role)?,
            scope_text(&rule.scope),
            now
        ],
    )?;
    Ok(())
}

/// Mirrors a `rule_remove` entry. False if there was no such rule.
pub fn remove_rule(conn: &Connection, vault_id: Uuid, rule_id: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM vault_rules WHERE vault_id = ?1 AND rule_id = ?2",
        params![vault_id, rule_id],
    )? == 1)
}

/// A server admin's deletion of a rule: sets `admin_removed_at`. False if no
/// such rule or already marked.
pub fn admin_remove_rule(
    conn: &Connection,
    vault_id: Uuid,
    rule_id: Uuid,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE vault_rules SET admin_removed_at = ?3
         WHERE vault_id = ?1 AND rule_id = ?2 AND admin_removed_at IS NULL",
        params![vault_id, rule_id, now],
    )? == 1)
}

// ---- pending grants (§5.4) ----

/// A grant a Manager's app should sign for a directory user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingGrantRow {
    pub user_id: Uuid,
    pub role: Role,
    pub scope: Scope,
    /// The rules behind the result, ascending.
    pub rule_ids: Vec<Uuid>,
    pub created_at: i64,
}

/// Replaces the vault's pending grants with `rows`.
pub fn replace_pending_grants(
    conn: &Connection,
    vault_id: Uuid,
    rows: &[PendingGrantRow],
) -> Result<(), StoreError> {
    conn.execute("DELETE FROM pending_grants WHERE vault_id = ?1", [vault_id])?;
    let mut stmt = conn.prepare_cached(
        "INSERT INTO pending_grants (vault_id, user_id, role, scope, rule_ids, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for row in rows {
        stmt.execute(params![
            vault_id,
            row.user_id,
            role_text(row.role)?,
            scope_text(&row.scope),
            serde_json::to_string(&row.rule_ids).map_err(|_| StoreError::Corrupt("rule ids"))?,
            row.created_at
        ])?;
    }
    Ok(())
}

/// The vault's pending grants, oldest first.
pub fn pending_grants(
    conn: &Connection,
    vault_id: Uuid,
) -> Result<Vec<PendingGrantRow>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT user_id, role, scope, rule_ids, created_at FROM pending_grants
         WHERE vault_id = ?1 ORDER BY created_at, user_id",
    )?;
    let rows = stmt.query_map([vault_id], |row| {
        let role: String = row.get(1)?;
        let scope: String = row.get(2)?;
        let ids: String = row.get(3)?;
        Ok((|| {
            Ok(PendingGrantRow {
                user_id: row.get(0)?,
                role: role_parse(&role)?,
                scope: scope_parse(&scope)?,
                rule_ids: serde_json::from_str(&ids)
                    .map_err(|_| StoreError::Corrupt("rule ids"))?,
                created_at: row.get(4)?,
            })
        })())
    })?;
    rows.map(|r: rusqlite::Result<Result<PendingGrantRow, StoreError>>| r?)
        .collect()
}

/// Drops one pending grant (it was fulfilled). False if none.
pub fn delete_pending_grant(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM pending_grants WHERE vault_id = ?1 AND user_id = ?2",
        params![vault_id, user_id],
    )? == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::fixtures::user_with_keys;
    use crate::store::{create_vault, delete_user, test_conn};
    use halo_server_auth::hash_token;

    /// Find and spend, as a right code does.
    fn take_enrolment(
        conn: &Connection,
        hash: &TokenHash,
        now: i64,
    ) -> Result<Option<(Uuid, Vec<u8>)>, StoreError> {
        let found = find_enrolment(conn, hash, now)?;
        if found.is_some() {
            delete_enrolment(conn, hash)?;
        }
        Ok(found)
    }

    #[test]
    fn the_fifth_wrong_code_spends_an_enrolment() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let t = create_enrolment(&conn, ada, &[1; 20], 100).unwrap();
        for _ in 1..ENROLMENT_MAX_WRONG_CODES {
            assert!(record_wrong_enrolment_code(&conn, &t.hash).unwrap());
            assert!(find_enrolment(&conn, &t.hash, 101).unwrap().is_some());
        }
        assert!(!record_wrong_enrolment_code(&conn, &t.hash).unwrap());
        assert!(find_enrolment(&conn, &t.hash, 101).unwrap().is_none());
    }

    fn rule(n: u128, dn: &str, role: Role, scope: Scope) -> Rule {
        Rule {
            id: Uuid::from_u128(n),
            group_dn: dn.into(),
            group_name: "Ops".into(),
            role,
            scope,
        }
    }

    #[test]
    fn groups_are_cached_normalised_and_replaced() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let bob = user_with_keys(&conn, "bob");
        put_user_groups(
            &conn,
            ada,
            &[
                "CN=Ops, OU=Groups,DC=Halo,DC=Test".into(),
                "cn=ops,ou=groups,dc=halo,dc=test".into(),
                "cn=dev,ou=groups,dc=halo,dc=test".into(),
            ],
        )
        .unwrap();
        put_user_groups(&conn, bob, &["cn=x,dc=t".into()]).unwrap();
        let groups = user_groups(&conn, ada).unwrap();
        assert_eq!(groups.len(), 2, "duplicates collapse: {groups:?}");
        assert!(groups.iter().all(|g| *g == normalize_dn(g)));
        put_user_groups(&conn, ada, &[]).unwrap();
        assert!(user_groups(&conn, ada).unwrap().is_empty());
        assert_eq!(user_groups(&conn, bob).unwrap().len(), 1);
        delete_user(&conn, bob).unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM user_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "deleting the user drops the cache");
    }

    #[test]
    fn a_pending_enrolment_secret_is_readable_until_it_expires() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        assert_eq!(pending_enrolment_secret(&conn, ada, 0).unwrap(), None);
        let t = create_enrolment(&conn, ada, &[7; 20], 100).unwrap();
        let live = 100 + ENROLMENT_TTL_SECS - 1;
        assert_eq!(
            pending_enrolment_secret(&conn, ada, live).unwrap(),
            Some(vec![7; 20])
        );
        assert!(take_enrolment(&conn, &t.hash, live).unwrap().is_some());
        assert_eq!(pending_enrolment_secret(&conn, ada, live).unwrap(), None);
        create_enrolment(&conn, ada, &[8; 20], 100).unwrap();
        assert_eq!(
            pending_enrolment_secret(&conn, ada, 100 + ENROLMENT_TTL_SECS).unwrap(),
            None
        );
    }

    #[test]
    fn enrolments_are_single_use_expire_and_are_replaced() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let first = create_enrolment(&conn, ada, &[1; 20], 100).unwrap();
        let second = create_enrolment(&conn, ada, &[2; 20], 101).unwrap();
        assert!(take_enrolment(&conn, &first.hash, 102).unwrap().is_none());
        assert_eq!(
            take_enrolment(&conn, &second.hash, 102).unwrap(),
            Some((ada, vec![2; 20]))
        );
        assert!(
            take_enrolment(&conn, &second.hash, 102).unwrap().is_none(),
            "single use"
        );
        assert!(take_enrolment(&conn, &hash_token("nope"), 0)
            .unwrap()
            .is_none());
        // Ten minutes, exclusive.
        let t = create_enrolment(&conn, ada, &[3; 20], 1000).unwrap();
        assert!(take_enrolment(&conn, &t.hash, 1000 + ENROLMENT_TTL_SECS)
            .unwrap()
            .is_none());
        assert!(
            take_enrolment(&conn, &t.hash, 1001).unwrap().is_none(),
            "an expired take still consumed it"
        );
        let t = create_enrolment(&conn, ada, &[4; 20], 2000).unwrap();
        assert!(
            take_enrolment(&conn, &t.hash, 2000 + ENROLMENT_TTL_SECS - 1)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn sync_status_round_trips_and_is_one_row() {
        let conn = test_conn();
        assert!(get_sync_status(&conn).unwrap().is_none());
        let ok = SyncStatus {
            started_at: Some(10),
            finished_at: Some(12),
            outcome: SyncOutcome::Ok,
            counts: SyncCounts {
                checked: 5,
                disabled: 1,
                enabled: 2,
                gone: 3,
                pending: 4,
                removed: 6,
            },
            error: None,
            paused_gone: None,
        };
        put_sync_status(&conn, &ok).unwrap();
        assert_eq!(get_sync_status(&conn).unwrap().unwrap(), ok);
        let paused = SyncStatus {
            outcome: SyncOutcome::Paused,
            paused_gone: Some(40),
            error: Some("boom".into()),
            ..ok.clone()
        };
        put_sync_status(&conn, &paused).unwrap();
        assert_eq!(get_sync_status(&conn).unwrap().unwrap(), paused);
        let failed = SyncStatus {
            outcome: SyncOutcome::Failed,
            finished_at: None,
            ..paused
        };
        put_sync_status(&conn, &failed).unwrap();
        assert_eq!(get_sync_status(&conn).unwrap().unwrap(), failed);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM ldap_sync", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    fn vault(conn: &Connection) -> Uuid {
        let owner = user_with_keys(conn, "owner");
        let vault = Uuid::new_v4();
        create_vault(conn, vault, owner, &[1], 1).unwrap();
        vault
    }

    #[test]
    fn rules_are_mirrored_removed_and_admin_removed() {
        let conn = test_conn();
        let (v1, v2) = (vault(&conn), {
            let o = user_with_keys(&conn, "o2");
            let v = Uuid::new_v4();
            create_vault(&conn, v, o, &[1], 1).unwrap();
            v
        });
        let selected = Scope::Selected(vec![Uuid::from_u128(5), Uuid::from_u128(6)]);
        insert_rule(
            &conn,
            v1,
            &rule(1, "CN=Ops, DC=Halo", Role::Viewer, Scope::All),
            10,
        )
        .unwrap();
        insert_rule(
            &conn,
            v1,
            &rule(2, "cn=dev,dc=halo", Role::Editor, selected.clone()),
            11,
        )
        .unwrap();
        insert_rule(
            &conn,
            v2,
            &rule(3, "cn=x,dc=halo", Role::Editor, Scope::None),
            12,
        )
        .unwrap();
        assert!(insert_rule(&conn, v1, &rule(1, "cn=y", Role::Viewer, Scope::All), 13).is_err());
        assert!(
            insert_rule(&conn, v1, &rule(9, "cn=y", Role::Manager, Scope::All), 13).is_err(),
            "no Manager rules"
        );

        let rows = vault_rules(&conn, v1).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.rule_id.as_u128()).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(rows[0].group_dn, normalize_dn("CN=Ops, DC=Halo"));
        assert_eq!(
            (rows[0].role, rows[0].scope.clone(), rows[0].created_at),
            (Role::Viewer, Scope::All, 10)
        );
        assert_eq!(
            (rows[1].role, rows[1].scope.clone()),
            (Role::Editor, selected)
        );
        assert_eq!(rows[0].group_name, "Ops");
        assert_eq!(vault_rules(&conn, v2).unwrap()[0].scope, Scope::None);
        assert_eq!(all_rules(&conn).unwrap().len(), 3);
        assert!(all_rules(&conn)
            .unwrap()
            .iter()
            .any(|(v, r)| *v == v2 && r.rule_id.as_u128() == 3));

        assert!(admin_remove_rule(&conn, v1, rows[0].rule_id, 20).unwrap());
        assert!(!admin_remove_rule(&conn, v1, rows[0].rule_id, 21).unwrap());
        assert!(!admin_remove_rule(&conn, v1, Uuid::new_v4(), 21).unwrap());
        assert_eq!(
            vault_rules(&conn, v1).unwrap()[0].admin_removed_at,
            Some(20)
        );
        assert!(remove_rule(&conn, v1, rows[0].rule_id).unwrap());
        assert!(!remove_rule(&conn, v1, rows[0].rule_id).unwrap());
        assert_eq!(vault_rules(&conn, v1).unwrap().len(), 1);
    }

    #[test]
    fn pending_grants_are_replaced_listed_and_deleted() {
        let conn = test_conn();
        let v = vault(&conn);
        let (a, b) = (user_with_keys(&conn, "a"), user_with_keys(&conn, "b"));
        let row = |user, role, scope, ids: &[u128], at| PendingGrantRow {
            user_id: user,
            role,
            scope,
            rule_ids: ids.iter().map(|n| Uuid::from_u128(*n)).collect(),
            created_at: at,
        };
        let first = [
            row(b, Role::Viewer, Scope::All, &[1], 20),
            row(
                a,
                Role::Editor,
                Scope::Selected(vec![Uuid::from_u128(7)]),
                &[1, 2],
                10,
            ),
        ];
        replace_pending_grants(&conn, v, &first).unwrap();
        let listed = pending_grants(&conn, v).unwrap();
        assert_eq!(listed, [first[1].clone(), first[0].clone()]);
        replace_pending_grants(&conn, v, &first[..1]).unwrap();
        assert_eq!(pending_grants(&conn, v).unwrap(), [first[0].clone()]);
        assert!(delete_pending_grant(&conn, v, b).unwrap());
        assert!(!delete_pending_grant(&conn, v, b).unwrap());
        assert!(pending_grants(&conn, v).unwrap().is_empty());
        replace_pending_grants(&conn, v, &first).unwrap();
        delete_user(&conn, a).unwrap();
        assert_eq!(
            pending_grants(&conn, v).unwrap().len(),
            1,
            "a user's go with them"
        );
        insert_rule(&conn, v, &rule(1, "cn=a", Role::Viewer, Scope::All), 1).unwrap();
        crate::store::delete_vault(&conn, v, 50).unwrap().unwrap();
        assert!(vault_rules(&conn, v).unwrap().is_empty());
        assert!(pending_grants(&conn, v).unwrap().is_empty());
    }

    #[test]
    fn deleting_a_user_cascades_and_tombstoning_a_vault_clears_its_rules_and_pending() {
        let conn = test_conn();
        let v = vault(&conn);
        let (a, b) = (user_with_keys(&conn, "a"), user_with_keys(&conn, "b"));
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        for user in [a, b] {
            put_user_groups(&conn, user, &["cn=g,dc=t".into()]).unwrap();
            create_enrolment(&conn, user, &[1; 20], 1).unwrap();
        }
        let pending = |user| PendingGrantRow {
            user_id: user,
            role: Role::Viewer,
            scope: Scope::All,
            rule_ids: vec![Uuid::from_u128(1)],
            created_at: 1,
        };
        replace_pending_grants(&conn, v, &[pending(a), pending(b)]).unwrap();
        insert_rule(&conn, v, &rule(1, "cn=g,dc=t", Role::Viewer, Scope::All), 1).unwrap();
        assert_eq!(
            (
                count("user_groups"),
                count("pending_grants"),
                count("totp_enrolments")
            ),
            (2, 2, 2)
        );
        delete_user(&conn, a).unwrap();
        assert_eq!(
            (
                count("user_groups"),
                count("pending_grants"),
                count("totp_enrolments")
            ),
            (1, 1, 1)
        );
        assert_eq!(
            count("vault_rules"),
            1,
            "rules belong to the vault, not users"
        );
        crate::store::delete_vault(&conn, v, 9).unwrap().unwrap();
        assert_eq!((count("vault_rules"), count("pending_grants")), (0, 0));
        assert_eq!(count("user_groups"), 1, "group cache is the user's");
    }

    #[test]
    fn group_lookups_count_only_enabled_directory_users() {
        let conn = test_conn();
        let dana = crate::store::create_directory_user(&conn, "dana", "d", "cn=dana", 0).unwrap();
        let eli = crate::store::create_directory_user(&conn, "eli", "e", "cn=eli", 0).unwrap();
        let local = user_with_keys(&conn, "lou");
        for user in [dana.id, eli.id, local] {
            put_user_groups(&conn, user, &["CN=Ops, DC=t".to_string()]).unwrap();
        }
        let mut both = vec![dana.id, eli.id, local];
        both.sort();
        // The DN is normalised on the way in.
        assert_eq!(users_in_group(&conn, "cn=ops,dc=t").unwrap(), both);
        assert!(users_in_group(&conn, "cn=other,dc=t").unwrap().is_empty());
        assert_eq!(
            count_active_users_in_group(&conn, "cn=ops,dc=t").unwrap(),
            2
        );
        crate::store::set_user_disabled(&conn, eli.id, true, crate::store::DisabledBy::Directory)
            .unwrap();
        assert_eq!(
            count_active_users_in_group(&conn, "cn=ops,dc=t").unwrap(),
            1
        );
    }

    #[test]
    fn rule_activity_covers_rules_pending_grants_exclusions_and_rule_managed_members() {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let dana = user_with_keys(&conn, "dana");
        let (v1, v2, v3, v4, v5) = (
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            Uuid::from_u128(3),
            Uuid::from_u128(4),
            Uuid::from_u128(5),
        );
        for v in [v1, v2, v3, v4, v5] {
            create_vault(&conn, v, ada, &[1], 1).unwrap();
        }
        assert!(vaults_with_rule_activity(&conn).unwrap().is_empty());
        insert_rule(
            &conn,
            v1,
            &rule(9, "cn=g,dc=t", Role::Viewer, Scope::None),
            1,
        )
        .unwrap();
        replace_pending_grants(
            &conn,
            v2,
            &[PendingGrantRow {
                user_id: dana,
                role: Role::Viewer,
                scope: Scope::None,
                rule_ids: vec![Uuid::from_u128(9)],
                created_at: 1,
            }],
        )
        .unwrap();
        add_exclusion(&conn, v3, dana, 1).unwrap();
        conn.execute(
            "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at, key_id,
                                 cak_key_id, via_rules)
             VALUES (?1, ?2, 'viewer', '\"none\"', x'01', 1, 1, 2, '[]')",
            params![v4, dana],
        )
        .unwrap();
        conn.execute(
            "UPDATE grants SET via_rules = NULL WHERE vault_id = ?1",
            [v4],
        )
        .unwrap();
        let mut expected = vec![v1, v2, v3];
        expected.sort();
        assert_eq!(vaults_with_rule_activity(&conn).unwrap(), expected);
        // A rule-managed member counts.
        crate::store::set_via_rules(&conn, v4, dana, &[Uuid::from_u128(9)]).unwrap();
        assert!(vaults_with_rule_activity(&conn).unwrap().contains(&v4));
        assert!(!vaults_with_rule_activity(&conn).unwrap().contains(&v5));
    }

    #[test]
    fn exclusions_are_added_once_listed_and_deleted() {
        let conn = test_conn();
        let dana = user_with_keys(&conn, "dana");
        let vault = Uuid::from_u128(1);
        assert!(exclusions(&conn, vault).unwrap().is_empty());
        add_exclusion(&conn, vault, dana, 1).unwrap();
        add_exclusion(&conn, vault, dana, 2).unwrap();
        assert_eq!(exclusions(&conn, vault).unwrap(), [dana]);
        assert!(exclusions(&conn, Uuid::from_u128(2)).unwrap().is_empty());
        assert!(delete_exclusion(&conn, vault, dana).unwrap());
        assert!(!delete_exclusion(&conn, vault, dana).unwrap());
        // They go with the user.
        add_exclusion(&conn, vault, dana, 1).unwrap();
        delete_user(&conn, dana).unwrap();
        assert!(exclusions(&conn, vault).unwrap().is_empty());
    }
}
