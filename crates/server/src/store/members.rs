//! Grant changes and member listings of shared vaults. Each function is one
//! step; callers combine them with [`append_log`](super::append_log) in a
//! single transaction so the log and the grants never disagree.

use halo_server_api::{RemovedReason, Role, Scope};
use rusqlite::{params, Connection};
use uuid::Uuid;

use super::vaults::{corrupt, role_from_text, role_text, scope_text};
use crate::StoreError;

/// The sealed keys a grant holds besides the vault key.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct GrantKeys {
    /// The credentials-all key, for a Manager or scope All once the vault's
    /// `cak_key_id` is 2 or more.
    pub wrapped_cak: Option<Vec<u8>>,
    /// `(credential id, sealed credential key)` of a Selected scope.
    pub wrapped_cks: Vec<(Uuid, Vec<u8>)>,
}

impl std::fmt::Debug for GrantKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrantKeys")
            .field("wrapped_cak", &self.wrapped_cak.is_some())
            .field("wrapped_cks", &self.wrapped_cks.len())
            .finish()
    }
}

/// A grant to write: who, what they may do and every key they hold.
#[derive(Clone, PartialEq, Eq)]
pub struct NewGrant {
    pub user_id: Uuid,
    pub role: Role,
    pub scope: Scope,
    pub key_id: u32,
    pub cak_key_id: u32,
    pub wrapped_vk: Vec<u8>,
    pub keys: GrantKeys,
}

impl std::fmt::Debug for NewGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewGrant")
            .field("user_id", &self.user_id)
            .field("role", &self.role)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// One member as the members listing shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRow {
    pub user_id: Uuid,
    pub username: String,
    pub role: Role,
    pub scope: Scope,
    /// An administrator removed them; the grant stays (without keys or
    /// access) until a rotation commits their removal.
    pub admin_removed: bool,
    /// When the grant was made.
    pub added_at: i64,
    /// The group rules that grant this member access (empty: a manual
    /// member). See [`set_via_rules`].
    pub via_rules: Vec<Uuid>,
    /// With `admin_removed`: who cut the member off.
    pub removed_reason: Option<RemovedReason>,
}

fn put_cks(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    cks: &[(Uuid, Vec<u8>)],
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO grant_cks (vault_id, user_id, credential_id, sealed_ck)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (credential_id, sealed) in cks {
        stmt.execute(params![vault_id, user_id, credential_id, sealed])?;
    }
    Ok(())
}

/// Adds a member's grant (and its credential keys). The member must not
/// already hold one (a constraint error otherwise).
pub fn insert_grant(
    conn: &Connection,
    vault_id: Uuid,
    grant: &NewGrant,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at,
                             key_id, cak_key_id, wrapped_cak)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            vault_id,
            grant.user_id,
            role_text(grant.role),
            scope_text(&grant.scope)?,
            grant.wrapped_vk,
            now,
            grant.key_id,
            grant.cak_key_id,
            grant.keys.wrapped_cak,
        ],
    )?;
    put_cks(conn, vault_id, grant.user_id, &grant.keys.wrapped_cks)
}

/// A member's new role and scope with the complete set of their other keys:
/// `keys` replaces their `wrapped_cak` and credential keys (so narrowing
/// drops what is no longer wanted). The vault key and `created_at`
/// stay. A `change` entry without `via_rule` makes the member manual, so
/// this also clears `via_rules`; a rule-managed change calls [`set_via_rules`]
/// after it. Returns false if the member has no grant.
pub fn update_grant(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    role: Role,
    scope: &Scope,
    keys: &GrantKeys,
) -> Result<bool, StoreError> {
    let changed = conn.execute(
        "UPDATE grants SET role = ?3, scope = ?4, wrapped_cak = ?5, via_rules = NULL
         WHERE vault_id = ?1 AND user_id = ?2",
        params![
            vault_id,
            user_id,
            role_text(role),
            scope_text(scope)?,
            keys.wrapped_cak
        ],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    conn.execute(
        "DELETE FROM grant_cks WHERE vault_id = ?1 AND user_id = ?2",
        params![vault_id, user_id],
    )?;
    put_cks(conn, vault_id, user_id, &keys.wrapped_cks)?;
    Ok(true)
}

/// A recovered member's keys (a `recover`): `grant`'s vault key, key ids,
/// CAK and credential keys replace theirs, which were sealed to the lost key
/// pair. Role, scope, `via_rules` and `created_at` stay as they are. Returns
/// false if the member has no live grant.
pub fn replace_grant_keys(
    conn: &Connection,
    vault_id: Uuid,
    grant: &NewGrant,
) -> Result<bool, StoreError> {
    let changed = conn.execute(
        "UPDATE grants SET wrapped_vk = ?3, key_id = ?4, cak_key_id = ?5, wrapped_cak = ?6
         WHERE vault_id = ?1 AND user_id = ?2 AND admin_removed_at IS NULL",
        params![
            vault_id,
            grant.user_id,
            grant.wrapped_vk,
            grant.key_id,
            grant.cak_key_id,
            grant.keys.wrapped_cak
        ],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    conn.execute(
        "DELETE FROM grant_cks WHERE vault_id = ?1 AND user_id = ?2",
        params![vault_id, grant.user_id],
    )?;
    put_cks(conn, vault_id, grant.user_id, &grant.keys.wrapped_cks)?;
    Ok(true)
}

/// Records the rules named by the member's latest `add` or `change` (empty:
/// manual). `grants.via_rules` is the mirror of the replayed log's
/// "rule-managed" state, kept in step where the entry is appended:
/// [`insert_grant`] leaves it manual, [`update_grant`] resets it, and the
/// caller appending a rule-managed `add`/`change` calls this in the same
/// transaction. A rotation ([`replace_grants`]) keeps it. (Chosen over
/// replaying the log per listing: the store has no log state, and the
/// members listing and sync both read it for every member.) Returns false if
/// the member has no grant.
pub fn set_via_rules(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    rules: &[Uuid],
) -> Result<bool, StoreError> {
    let text = if rules.is_empty() {
        None
    } else {
        Some(serde_json::to_string(rules).map_err(|_| StoreError::Corrupt("via_rules"))?)
    };
    Ok(conn.execute(
        "UPDATE grants SET via_rules = ?3 WHERE vault_id = ?1 AND user_id = ?2",
        params![vault_id, user_id, text],
    )? == 1)
}

/// Sets a live member's role in the grant mirror, leaving the keys alone:
/// the server's enforcement of a rule narrowing a role (spec §5.5) until a
/// Manager's `change` makes the log say the same. False if the member has no
/// live grant.
pub fn set_grant_role(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    role: Role,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE grants SET role = ?3
         WHERE vault_id = ?1 AND user_id = ?2 AND admin_removed_at IS NULL",
        params![vault_id, user_id, role_text(role)],
    )? == 1)
}

/// Deletes a member's grant and credential keys. Returns false if they had
/// none.
pub fn delete_grant(conn: &Connection, vault_id: Uuid, user_id: Uuid) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM grants WHERE vault_id = ?1 AND user_id = ?2",
        params![vault_id, user_id],
    )? == 1)
}

/// Replaces the vault's grants with `grants` (a committed rotation): every
/// other grant is deleted, including those of administrator-removed
/// members; a member who keeps one keeps their
/// `created_at`, and gets all of the new keys.
pub fn replace_grants(
    conn: &Connection,
    vault_id: Uuid,
    grants: &[NewGrant],
    now: i64,
) -> Result<(), StoreError> {
    // The credential keys are rewritten in full; a deleted grant's go with it.
    conn.execute("DELETE FROM grant_cks WHERE vault_id = ?1", [vault_id])?;
    let existing: Vec<Uuid> = {
        let mut stmt = conn.prepare("SELECT user_id FROM grants WHERE vault_id = ?1")?;
        let rows = stmt.query_map([vault_id], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for user_id in existing {
        if !grants.iter().any(|g| g.user_id == user_id) {
            delete_grant(conn, vault_id, user_id)?;
        }
    }
    for grant in grants {
        conn.execute(
            "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at,
                                 key_id, cak_key_id, wrapped_cak)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (vault_id, user_id) DO UPDATE SET
               role = excluded.role, scope = excluded.scope,
               wrapped_vk = excluded.wrapped_vk, key_id = excluded.key_id,
               cak_key_id = excluded.cak_key_id, wrapped_cak = excluded.wrapped_cak",
            params![
                vault_id,
                grant.user_id,
                role_text(grant.role),
                scope_text(&grant.scope)?,
                grant.wrapped_vk,
                now,
                grant.key_id,
                grant.cak_key_id,
                grant.keys.wrapped_cak,
            ],
        )?;
        put_cks(conn, vault_id, grant.user_id, &grant.keys.wrapped_cks)?;
    }
    Ok(())
}

/// Every grant of the vault with the member's username, oldest grant first,
/// administrator-removed members included.
pub fn list_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<MemberRow>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT g.user_id, u.username, g.role, g.scope, g.admin_removed_at IS NOT NULL,
                g.created_at, g.removed_reason, g.via_rules
         FROM grants g JOIN users u ON u.id = g.user_id
         WHERE g.vault_id = ?1
         ORDER BY g.created_at, u.username COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([vault_id], |row| {
        let role: String = row.get(2)?;
        let scope: String = row.get(3)?;
        let admin_removed: bool = row.get(4)?;
        let reason: Option<String> = row.get(6)?;
        let via: Option<String> = row.get(7)?;
        Ok(MemberRow {
            user_id: row.get(0)?,
            username: row.get(1)?,
            role: role_from_text(&role).ok_or_else(|| corrupt(2, "grant role"))?,
            scope: serde_json::from_str(&scope).map_err(|_| corrupt(3, "grant scope"))?,
            admin_removed,
            added_at: row.get(5)?,
            via_rules: match via {
                None => Vec::new(),
                Some(text) => {
                    serde_json::from_str(&text).map_err(|_| corrupt(7, "grant via_rules"))?
                }
            },
            removed_reason: admin_removed.then_some(match reason.as_deref() {
                Some("directory") => RemovedReason::Directory,
                _ => RemovedReason::Admin,
            }),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Marks a member as removed by an administrator ([`mark_departed`] with
/// [`RemovedReason::Admin`]).
pub fn mark_admin_removed(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    now: i64,
) -> Result<bool, StoreError> {
    mark_departed(conn, vault_id, user_id, RemovedReason::Admin, now)
}

/// Marks a member as departed (clearing `via_rules`): an administrator removed them, or the
/// directory no longer lets them in (`reason`). They lose access and their
/// sealed keys at once (and `via_rules` is cleared: a departed member is no
/// longer rule-managed), while the grant row waits for the rotation. Returns
/// false if they have no grant or were already marked.
pub fn mark_departed(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
    reason: RemovedReason,
    now: i64,
) -> Result<bool, StoreError> {
    let reason = match reason {
        RemovedReason::Admin => "admin",
        RemovedReason::Directory => "directory",
    };
    let changed = conn.execute(
        "UPDATE grants SET admin_removed_at = ?3, removed_reason = ?4, wrapped_cak = NULL,
             via_rules = NULL
         WHERE vault_id = ?1 AND user_id = ?2 AND admin_removed_at IS NULL",
        params![vault_id, user_id, now, reason],
    )?;
    if changed == 1 {
        conn.execute(
            "DELETE FROM grant_cks WHERE vault_id = ?1 AND user_id = ?2",
            params![vault_id, user_id],
        )?;
    }
    Ok(changed == 1)
}

/// Users an administrator removed whose grants still await a rotation.
pub fn admin_removed_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT user_id FROM grants WHERE vault_id = ?1 AND admin_removed_at IS NOT NULL
         ORDER BY user_id",
    )?;
    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Deletes the user's overlay records in the vault outright (no tombstone:
/// nobody else can read them). Returns how many.
pub fn delete_overlays(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
) -> Result<u64, StoreError> {
    let removed = conn.execute(
        "DELETE FROM records WHERE vault_id = ?1 AND owner_id = ?2 AND rtype = 'overlay'",
        params![vault_id, user_id],
    )?;
    Ok(removed as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Caller;
    use crate::store::fixtures::user_with_keys;
    use crate::store::{apply_push, changes, create_vault, grant_for, test_conn, vault_members};
    use halo_server_api::RecordIn;

    fn setup() -> (Connection, Uuid, Uuid, Uuid) {
        let conn = test_conn();
        let ada = user_with_keys(&conn, "ada");
        let bob = user_with_keys(&conn, "bob");
        let vault = Uuid::new_v4();
        create_vault(&conn, vault, ada, &[1], 1).unwrap();
        (conn, vault, ada, bob)
    }

    fn grant(user_id: Uuid, role: Role, scope: Scope, keys: GrantKeys) -> NewGrant {
        NewGrant {
            user_id,
            role,
            scope,
            key_id: 1,
            cak_key_id: 2,
            wrapped_vk: vec![user_id.as_bytes()[15]],
            keys,
        }
    }

    const C1: Uuid = Uuid::from_u128(1);
    const C2: Uuid = Uuid::from_u128(2);

    fn selected_keys() -> GrantKeys {
        GrantKeys {
            wrapped_cak: None,
            wrapped_cks: vec![(C1, vec![10]), (C2, vec![20])],
        }
    }

    #[test]
    fn grants_are_inserted_updated_and_deleted_with_their_keys() {
        let (conn, vault, ada, bob) = setup();
        let g = grant(
            bob,
            Role::Editor,
            Scope::Selected(vec![C1, C2]),
            selected_keys(),
        );
        insert_grant(&conn, vault, &g, 5).unwrap();
        assert!(insert_grant(&conn, vault, &g, 5).is_err());
        let stored = grant_for(&conn, vault, bob).unwrap().unwrap();
        assert_eq!(
            (stored.role, stored.scope.clone(), stored.created_at),
            (Role::Editor, Scope::Selected(vec![C1, C2]), 5)
        );
        assert_eq!(stored.wrapped_cks, vec![(C1, vec![10]), (C2, vec![20])]);
        assert_eq!(vault_members(&conn, vault).unwrap().len(), 2);

        // Narrowing replaces the keys wholesale; the vault key stays.
        let narrowed = GrantKeys {
            wrapped_cak: None,
            wrapped_cks: vec![(C1, vec![10])],
        };
        assert!(update_grant(
            &conn,
            vault,
            bob,
            Role::Viewer,
            &Scope::Selected(vec![C1]),
            &narrowed
        )
        .unwrap());
        let stored = grant_for(&conn, vault, bob).unwrap().unwrap();
        assert_eq!(
            (stored.role, stored.wrapped_vk.clone()),
            (Role::Viewer, g.wrapped_vk.clone())
        );
        assert_eq!(stored.wrapped_cks, vec![(C1, vec![10])]);
        // Widening to All with a wrapped_cak.
        let all = GrantKeys {
            wrapped_cak: Some(vec![99]),
            wrapped_cks: vec![],
        };
        assert!(update_grant(&conn, vault, bob, Role::Editor, &Scope::All, &all).unwrap());
        let stored = grant_for(&conn, vault, bob).unwrap().unwrap();
        assert_eq!(
            (stored.scope.clone(), stored.wrapped_cak.clone()),
            (Scope::All, Some(vec![99]))
        );
        assert!(stored.wrapped_cks.is_empty());
        assert!(!update_grant(
            &conn,
            vault,
            Uuid::new_v4(),
            Role::Viewer,
            &Scope::None,
            &GrantKeys::default()
        )
        .unwrap());

        // Restore selected keys so deletion must cascade to grant_cks.
        assert!(update_grant(&conn, vault, bob, g.role, &g.scope, &g.keys).unwrap());
        assert_eq!(
            grant_for(&conn, vault, bob).unwrap().unwrap().wrapped_cks,
            g.keys.wrapped_cks
        );
        assert!(delete_grant(&conn, vault, bob).unwrap());
        assert!(!delete_grant(&conn, vault, bob).unwrap());
        assert!(grant_for(&conn, vault, bob).unwrap().is_none());
        let keys_left: i64 = conn
            .query_row("SELECT COUNT(*) FROM grant_cks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(keys_left, 0);
        assert!(grant_for(&conn, vault, ada).unwrap().is_some());
    }

    #[test]
    fn members_list_with_usernames_and_removal_marks() {
        let (conn, vault, ada, bob) = setup();
        insert_grant(
            &conn,
            vault,
            &grant(bob, Role::Viewer, Scope::None, GrantKeys::default()),
            5,
        )
        .unwrap();
        let members = list_members(&conn, vault).unwrap();
        let view: Vec<_> = members
            .iter()
            .map(|m| (m.username.as_str(), m.role, m.admin_removed, m.added_at))
            .collect();
        assert_eq!(
            view,
            [
                ("ada", Role::Manager, false, 1),
                ("bob", Role::Viewer, false, 5)
            ]
        );
        assert_eq!(members[1].scope, Scope::None);

        assert!(mark_admin_removed(&conn, vault, bob, 9).unwrap());
        assert!(!mark_admin_removed(&conn, vault, bob, 10).unwrap());
        assert!(list_members(&conn, vault).unwrap()[1].admin_removed);
        assert_eq!(admin_removed_members(&conn, vault).unwrap(), vec![bob]);
        // No access and no poke; but the row remains.
        assert!(grant_for(&conn, vault, bob).unwrap().is_none());
        assert_eq!(vault_members(&conn, vault).unwrap(), vec![ada]);
        assert!(crate::store::vaults_for_user(&conn, bob)
            .unwrap()
            .is_empty());
        assert!(list_members(&conn, Uuid::new_v4()).unwrap().is_empty());
    }

    #[test]
    fn marking_a_removal_drops_the_members_keys() {
        let (conn, vault, _, bob) = setup();
        insert_grant(
            &conn,
            vault,
            &grant(
                bob,
                Role::Editor,
                Scope::Selected(vec![C1, C2]),
                GrantKeys {
                    wrapped_cak: Some(vec![5]),
                    wrapped_cks: selected_keys().wrapped_cks,
                },
            ),
            5,
        )
        .unwrap();
        mark_admin_removed(&conn, vault, bob, 6).unwrap();
        let (cak, cks): (Option<Vec<u8>>, i64) = conn
            .query_row(
                "SELECT wrapped_cak, (SELECT COUNT(*) FROM grant_cks) FROM grants WHERE user_id = ?1",
                [bob],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((cak, cks), (None, 0));
    }

    #[test]
    fn replacing_grants_swaps_keys_and_drops_the_rest() {
        let (conn, vault, ada, bob) = setup();
        let cy = user_with_keys(&conn, "cy");
        let dee = user_with_keys(&conn, "dee");
        insert_grant(
            &conn,
            vault,
            &grant(
                bob,
                Role::Editor,
                Scope::Selected(vec![C1, C2]),
                selected_keys(),
            ),
            5,
        )
        .unwrap();
        insert_grant(
            &conn,
            vault,
            &grant(cy, Role::Viewer, Scope::All, GrantKeys::default()),
            6,
        )
        .unwrap();
        mark_admin_removed(&conn, vault, cy, 7).unwrap();

        let new_keys = GrantKeys {
            wrapped_cak: None,
            wrapped_cks: vec![(C2, vec![21])],
        };
        let replacement = [
            NewGrant {
                key_id: 2,
                cak_key_id: 3,
                wrapped_vk: vec![100],
                keys: GrantKeys {
                    wrapped_cak: Some(vec![101]),
                    wrapped_cks: vec![],
                },
                ..grant(ada, Role::Manager, Scope::All, GrantKeys::default())
            },
            NewGrant {
                key_id: 2,
                cak_key_id: 3,
                wrapped_vk: vec![102],
                keys: new_keys,
                ..grant(
                    bob,
                    Role::Editor,
                    Scope::Selected(vec![C2]),
                    GrantKeys::default(),
                )
            },
            NewGrant {
                key_id: 2,
                cak_key_id: 3,
                keys: GrantKeys::default(),
                ..grant(dee, Role::Viewer, Scope::None, GrantKeys::default())
            },
        ];
        replace_grants(&conn, vault, &replacement, 50).unwrap();

        let a = grant_for(&conn, vault, ada).unwrap().unwrap();
        assert_eq!(
            (a.key_id, a.cak_key_id, a.wrapped_vk.clone()),
            (2, 3, vec![100])
        );
        assert_eq!((a.wrapped_cak.clone(), a.created_at), (Some(vec![101]), 1));
        let b = grant_for(&conn, vault, bob).unwrap().unwrap();
        assert_eq!(b.scope, Scope::Selected(vec![C2]));
        assert_eq!(b.wrapped_cks, vec![(C2, vec![21])]);
        assert_eq!(b.created_at, 5);
        let d = grant_for(&conn, vault, dee).unwrap().unwrap();
        assert_eq!(d.created_at, 50);
        // The removed member's row is gone.
        assert!(admin_removed_members(&conn, vault).unwrap().is_empty());
        assert_eq!(list_members(&conn, vault).unwrap().len(), 3);
        let cks: i64 = conn
            .query_row("SELECT COUNT(*) FROM grant_cks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cks, 1);
        // Replacing with nothing leaves no grants.
        replace_grants(&conn, vault, &[], 60).unwrap();
        assert!(list_members(&conn, vault).unwrap().is_empty());
    }

    #[test]
    fn overlays_of_one_user_are_deleted_without_a_trace() {
        let (conn, vault, ada, bob) = setup();
        let mk = |id: &str, rtype: &str| RecordIn {
            rtype: rtype.into(),
            key_id: u32::from(rtype != "overlay"),
            ..rec(id)
        };
        apply_push(
            &conn,
            vault,
            &Caller::manager(ada),
            &[mk("o1", "overlay"), mk("o2", "overlay"), mk("h", "host")],
            0,
        )
        .unwrap();
        apply_push(
            &conn,
            vault,
            &Caller::manager(bob),
            &[mk("o3", "overlay")],
            0,
        )
        .unwrap();
        assert_eq!(delete_overlays(&conn, vault, ada).unwrap(), 2);
        assert_eq!(delete_overlays(&conn, vault, ada).unwrap(), 0);
        let ids: Vec<String> = changes(&conn, vault, &Caller::manager(bob), 0, 10)
            .unwrap()
            .records
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, ["h", "o3"]);
    }

    fn rec(id: &str) -> RecordIn {
        RecordIn {
            id: id.into(),
            rtype: "host".into(),
            schema: 1,
            base_seq: 0,
            envelope: halo_server_api::Blob(vec![1]),
            deleted: false,
            key_id: 1,
        }
    }

    #[test]
    fn departed_members_report_why_and_via_rules_follow_the_entries() {
        let (conn, vault, ada, bob) = setup();
        let cat = user_with_keys(&conn, "cat");
        let (r1, r2) = (Uuid::from_u128(11), Uuid::from_u128(12));
        for (user, at) in [(bob, 5), (cat, 6)] {
            insert_grant(
                &conn,
                vault,
                &grant(user, Role::Editor, Scope::All, GrantKeys::default()),
                at,
            )
            .unwrap();
        }
        assert!(set_via_rules(&conn, vault, bob, &[r1, r2]).unwrap());
        assert!(!set_via_rules(&conn, vault, Uuid::new_v4(), &[r1]).unwrap());
        let view = |conn: &Connection| {
            list_members(conn, vault)
                .unwrap()
                .into_iter()
                .map(|m| (m.user_id, m.via_rules, m.admin_removed, m.removed_reason))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            view(&conn),
            [
                (ada, vec![], false, None),
                (bob, vec![r1, r2], false, None),
                (cat, vec![], false, None)
            ]
        );
        // A manual change clears them; a rotation keeps them.
        assert!(update_grant(
            &conn,
            vault,
            bob,
            Role::Viewer,
            &Scope::All,
            &GrantKeys::default()
        )
        .unwrap());
        assert!(view(&conn)[1].1.is_empty());
        set_via_rules(&conn, vault, bob, &[r1]).unwrap();
        let keep = [
            grant(ada, Role::Manager, Scope::All, GrantKeys::default()),
            grant(bob, Role::Viewer, Scope::All, GrantKeys::default()),
        ];
        replace_grants(&conn, vault, &keep, 9).unwrap();
        assert_eq!(view(&conn)[1].1, vec![r1]);
        set_via_rules(&conn, vault, bob, &[]).unwrap();
        assert!(view(&conn)[1].1.is_empty());

        set_via_rules(&conn, vault, bob, &[r1]).unwrap();
        assert_eq!(view(&conn)[1].1, vec![r1]);
        assert!(mark_departed(&conn, vault, bob, RemovedReason::Directory, 10).unwrap());
        assert!(!mark_departed(&conn, vault, bob, RemovedReason::Admin, 11).unwrap());
        assert!(mark_admin_removed(&conn, vault, ada, 12).unwrap());
        assert_eq!(
            view(&conn),
            [
                (ada, vec![], true, Some(RemovedReason::Admin)),
                (bob, vec![], true, Some(RemovedReason::Directory)),
            ]
        );
        assert_eq!(admin_removed_members(&conn, vault).unwrap().len(), 2);
    }

    #[test]
    fn set_grant_role_changes_only_a_live_members_role() {
        let conn = test_conn();
        let (ada, bea) = (user_with_keys(&conn, "ada"), user_with_keys(&conn, "bea"));
        let vault = Uuid::from_u128(1);
        create_vault(&conn, vault, ada, &[1], 1).unwrap();
        let grant = NewGrant {
            user_id: bea,
            role: Role::Editor,
            scope: Scope::All,
            key_id: 1,
            cak_key_id: 2,
            wrapped_vk: vec![1],
            keys: GrantKeys::default(),
        };
        insert_grant(&conn, vault, &grant, 1).unwrap();
        assert!(set_grant_role(&conn, vault, bea, Role::Viewer).unwrap());
        let held = grant_for(&conn, vault, bea).unwrap().unwrap();
        assert_eq!((held.role, held.scope), (Role::Viewer, Scope::All));
        assert_eq!(held.wrapped_vk, vec![1]);
        // No grant, or a departed one: nothing.
        assert!(!set_grant_role(&conn, vault, Uuid::from_u128(7), Role::Viewer).unwrap());
        mark_departed(&conn, vault, bea, RemovedReason::Directory, 2).unwrap();
        assert!(!set_grant_role(&conn, vault, bea, Role::Editor).unwrap());
    }
}
