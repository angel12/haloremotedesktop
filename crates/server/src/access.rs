//! The role and scope rules of spec §2, as pure decisions.
//!
//! The server enforces the table from a record's `rtype` and `id` and the
//! caller's grant, and never opens an envelope. [`can_read`] filters
//! `/changes`; [`check_write`] judges each pushed record.
//!
//! Record types are the strings `core-store` writes: `node`, `credential`,
//! the trust records `known_host`, `pinned_cert` and `insecure_ack`,
//! `vault_settings`, `vault_header` and `overlay`. A sync tombstone keeps the
//! `rtype` of the record it deletes, but the server does not trust that: a
//! delete is judged by the `rtype` of the live row it deletes. Any other
//! `rtype` is a record this server doesn't know, which only a Manager may
//! write.

use halo_server_api::{Role, Scope, RTYPE_CREDENTIAL, RTYPE_OVERLAY};
use uuid::Uuid;

const RTYPE_NODE: &str = "node";
const TRUST_RTYPES: [&str; 3] = ["known_host", "pinned_cert", "insecure_ack"];
const MANAGER_RTYPES: [&str; 2] = ["vault_settings", "vault_header"];

/// Who is asking: a member's role and scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub user_id: Uuid,
    pub role: Role,
    pub scope: Scope,
}

impl Caller {
    pub fn new(user_id: Uuid, role: Role, scope: Scope) -> Caller {
        Caller {
            user_id,
            role,
            scope,
        }
    }

    /// A Manager with scope All, who may do everything but touch another
    /// member's overlays.
    pub fn manager(user_id: Uuid) -> Caller {
        Caller::new(user_id, Role::Manager, Scope::All)
    }

    /// Whether this caller's scope covers the credential record `id`.
    fn covers(&self, id: &str) -> bool {
        match &self.scope {
            Scope::All => true,
            Scope::None => false,
            Scope::Selected(ids) => Uuid::parse_str(id).is_ok_and(|id| ids.contains(&id)),
        }
    }
}

/// The stored row a push would replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingRow {
    pub rtype: String,
    /// A tombstone: the id has no live record.
    pub deleted: bool,
    /// The overlay's owner; `None` for every other record.
    pub owner_id: Option<Uuid>,
}

impl ExistingRow {
    fn live(&self) -> bool {
        !self.deleted
    }
}

/// The part of a pushed record the rules look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Incoming<'a> {
    pub id: &'a str,
    pub rtype: &'a str,
    pub deleted: bool,
    pub key_id: u32,
}

/// What to do with one pushed record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteDecision {
    Allow,
    Forbidden,
    /// The record's `key_id` is older than the vault's, which is this value.
    StaleKey(u32),
}

/// Whether `caller` may be served the record (`rtype`, `id`) whose overlay
/// owner is `owner`. Credentials go to scope All or to a Selected list
/// holding the id, overlays only to their owner, everything else to every
/// member. Tombstones follow the same rule as the record they delete.
pub fn can_read(caller: &Caller, rtype: &str, id: &str, owner: Option<Uuid>) -> bool {
    match rtype {
        RTYPE_OVERLAY => owner == Some(caller.user_id),
        RTYPE_CREDENTIAL => caller.covers(id),
        _ => true,
    }
}

/// Judges one pushed record against the role table (spec §2), the overlay
/// owner and the vault's current `key_id`.
///
/// - Overlays: any role, `key_id` 0, only where the id is unused or is the
///   caller's own overlay (live or deleted). No one, Managers included, turns
///   a record (live or deleted) into an overlay or back.
/// - Everything else: `key_id` equal to `vault_key_id` (lower is
///   [`StaleKey`](WriteDecision::StaleKey), higher is forbidden), then by role:
///   Viewers may only create trust records; Editors may do everything except
///   write `vault_settings` and `vault_header`, but creating or deleting a
///   credential needs scope All and editing one needs it in their scope;
///   Managers may do everything. Changing a live record's `rtype` and unknown
///   `rtype`s are Manager only.
/// - A delete is judged as the stored row it deletes; "create" means the id
///   has no live row.
pub fn check_write(
    caller: &Caller,
    vault_key_id: u32,
    existing: Option<&ExistingRow>,
    incoming: &Incoming<'_>,
) -> WriteDecision {
    let live = existing.filter(|row| row.live());
    // Whose rules apply: a delete takes those of the row it deletes.
    let rtype = match existing {
        Some(row) if incoming.deleted => row.rtype.as_str(),
        _ => incoming.rtype,
    };

    // Another member's overlay is untouchable, even as a tombstone.
    if let Some(row) = existing {
        if row.rtype == RTYPE_OVERLAY && row.owner_id != Some(caller.user_id) {
            return WriteDecision::Forbidden;
        }
    }
    // An overlay and a non-overlay never trade places, live or deleted, for
    // anyone: the id's kind is fixed by its first write.
    if let Some(row) = existing {
        if (row.rtype == RTYPE_OVERLAY) != (rtype == RTYPE_OVERLAY) {
            return WriteDecision::Forbidden;
        }
    }
    if rtype == RTYPE_OVERLAY {
        // Here `existing` is None or an overlay of the caller's.
        return if incoming.key_id == 0 {
            WriteDecision::Allow
        } else {
            WriteDecision::Forbidden
        };
    }
    // Re-typing a record, live or deleted, is Manager only: a tombstone's
    // type is what other members see of the delete.
    if existing.is_some_and(|row| row.rtype != rtype) && !manages(caller) {
        return WriteDecision::Forbidden;
    }

    if !role_allows(caller, rtype, incoming.id, live.is_some(), incoming.deleted) {
        return WriteDecision::Forbidden;
    }
    match incoming.key_id.cmp(&vault_key_id) {
        std::cmp::Ordering::Equal => WriteDecision::Allow,
        std::cmp::Ordering::Less => WriteDecision::StaleKey(vault_key_id),
        std::cmp::Ordering::Greater => WriteDecision::Forbidden,
    }
}

fn manages(caller: &Caller) -> bool {
    caller.role == Role::Manager
}

/// The role table for a non-overlay record of type `rtype`; `exists` is
/// whether the id has a live row.
fn role_allows(caller: &Caller, rtype: &str, id: &str, exists: bool, deleting: bool) -> bool {
    match caller.role {
        Role::Manager => true,
        Role::Viewer => TRUST_RTYPES.contains(&rtype) && !exists && !deleting,
        Role::Editor => match rtype {
            _ if MANAGER_RTYPES.contains(&rtype) => false,
            RTYPE_CREDENTIAL if exists && !deleting => caller.covers(id),
            RTYPE_CREDENTIAL => caller.scope == Scope::All,
            RTYPE_NODE => true,
            _ => TRUST_RTYPES.contains(&rtype),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Uuid = Uuid::from_u128(1);
    const OTHER: Uuid = Uuid::from_u128(2);
    const MINE: &str = "00000000-0000-0000-0000-0000000000a1";
    const NOT_MINE: &str = "00000000-0000-0000-0000-0000000000a2";

    fn mine() -> Uuid {
        Uuid::parse_str(MINE).unwrap()
    }

    fn viewer() -> Caller {
        Caller::new(ME, Role::Viewer, Scope::None)
    }
    fn editor(scope: Scope) -> Caller {
        Caller::new(ME, Role::Editor, scope)
    }
    fn selected() -> Scope {
        Scope::Selected(vec![mine()])
    }

    fn row(rtype: &str) -> ExistingRow {
        ExistingRow {
            rtype: rtype.into(),
            deleted: false,
            owner_id: None,
        }
    }
    fn tomb(rtype: &str) -> ExistingRow {
        ExistingRow {
            deleted: true,
            ..row(rtype)
        }
    }
    fn overlay(owner: Uuid) -> ExistingRow {
        ExistingRow {
            owner_id: Some(owner),
            ..row("overlay")
        }
    }

    fn put<'a>(id: &'a str, rtype: &'a str) -> Incoming<'a> {
        Incoming {
            id,
            rtype,
            deleted: false,
            key_id: if rtype == "overlay" { 0 } else { 2 },
        }
    }
    fn del<'a>(id: &'a str, rtype: &'a str) -> Incoming<'a> {
        Incoming {
            deleted: true,
            ..put(id, rtype)
        }
    }

    fn judge(caller: &Caller, existing: Option<&ExistingRow>, incoming: Incoming<'_>) -> bool {
        check_write(caller, 2, existing, &incoming) == WriteDecision::Allow
    }

    #[test]
    fn reads_follow_scope_and_overlay_owner() {
        let manager = Caller::manager(ME);
        let none = viewer();
        let sel = editor(selected());
        assert!(can_read(&manager, "credential", NOT_MINE, None));
        assert!(!can_read(&none, "credential", MINE, None));
        assert!(can_read(&sel, "credential", MINE, None));
        assert!(!can_read(&sel, "credential", NOT_MINE, None));
        assert!(!can_read(&sel, "credential", "not-a-uuid", None));
        for rtype in ["node", "known_host", "vault_settings", "vault_header", "x"] {
            for who in [&manager, &none, &sel] {
                assert!(can_read(who, rtype, "n", None), "{rtype}");
            }
        }
        // Overlays: only the owner, even a Manager; unowned ones nobody.
        assert!(can_read(&manager, "overlay", "o", Some(ME)));
        assert!(!can_read(&manager, "overlay", "o", Some(OTHER)));
        assert!(!can_read(&manager, "overlay", "o", None));
    }

    #[test]
    fn viewers_only_create_trust_records_and_overlays() {
        let v = viewer();
        for rtype in ["known_host", "pinned_cert", "insecure_ack"] {
            assert!(judge(&v, None, put("t", rtype)));
            assert!(judge(&v, Some(&tomb(rtype)), put("t", rtype)));
            assert!(!judge(&v, Some(&row(rtype)), put("t", rtype)), "replace");
            assert!(!judge(&v, Some(&row(rtype)), del("t", rtype)), "delete");
            assert!(!judge(&v, None, del("t", rtype)), "delete of nothing");
        }
        for rtype in ["node", "credential", "vault_settings", "vault_header", "x"] {
            assert!(!judge(&v, None, put(MINE, rtype)), "{rtype}");
            assert!(!judge(&v, Some(&row(rtype)), put(MINE, rtype)), "{rtype}");
        }
        assert!(judge(&v, None, put("o", "overlay")));
        assert!(judge(&v, Some(&overlay(ME)), put("o", "overlay")));
        assert!(judge(&v, Some(&overlay(ME)), del("o", "overlay")));
    }

    #[test]
    fn editors_write_all_but_settings_and_header() {
        let e = editor(Scope::None);
        for rtype in ["node", "known_host", "pinned_cert", "insecure_ack"] {
            assert!(judge(&e, None, put("n", rtype)), "{rtype}");
            assert!(judge(&e, Some(&row(rtype)), put("n", rtype)), "{rtype}");
            assert!(judge(&e, Some(&row(rtype)), del("n", rtype)), "{rtype}");
        }
        for rtype in ["vault_settings", "vault_header", "mystery"] {
            assert!(!judge(&e, None, put("n", rtype)), "{rtype}");
            assert!(!judge(&e, Some(&row(rtype)), put("n", rtype)), "{rtype}");
            assert!(!judge(&e, Some(&row(rtype)), del("n", rtype)), "{rtype}");
        }
    }

    #[test]
    fn editor_credentials_follow_scope() {
        let all = editor(Scope::All);
        let sel = editor(selected());
        let none = editor(Scope::None);
        let c = row("credential");
        // Creating and deleting need scope All.
        assert!(judge(&all, None, put(NOT_MINE, "credential")));
        assert!(judge(
            &all,
            Some(&tomb("credential")),
            put(MINE, "credential")
        ));
        assert!(judge(&all, Some(&c), del(NOT_MINE, "credential")));
        for who in [&sel, &none] {
            assert!(!judge(who, None, put(MINE, "credential")));
            assert!(!judge(
                who,
                Some(&tomb("credential")),
                put(MINE, "credential")
            ));
            assert!(!judge(who, Some(&c), del(MINE, "credential")));
        }
        // Editing needs the credential in scope.
        assert!(judge(&all, Some(&c), put(NOT_MINE, "credential")));
        assert!(judge(&sel, Some(&c), put(MINE, "credential")));
        assert!(!judge(&sel, Some(&c), put(NOT_MINE, "credential")));
        assert!(!judge(&none, Some(&c), put(MINE, "credential")));
    }

    #[test]
    fn managers_write_everything_but_other_overlays() {
        let m = Caller::manager(ME);
        for rtype in [
            "node",
            "credential",
            "known_host",
            "vault_settings",
            "vault_header",
            "mystery",
        ] {
            assert!(judge(&m, None, put(MINE, rtype)), "{rtype}");
            assert!(judge(&m, Some(&row(rtype)), put(MINE, rtype)), "{rtype}");
            assert!(judge(&m, Some(&row(rtype)), del(MINE, rtype)), "{rtype}");
        }
        assert!(!judge(&m, Some(&overlay(OTHER)), put("o", "overlay")));
        assert!(!judge(&m, Some(&overlay(OTHER)), del("o", "overlay")));
    }

    #[test]
    fn a_delete_follows_the_live_row_not_its_own_rtype() {
        let v = viewer();
        let e = editor(Scope::None);
        // A tombstone labelled as a trust record over a node, a credential
        // or settings is judged as the node, credential or settings.
        for (who, live) in [
            (&v, "node"),
            (&e, "credential"),
            (&e, "vault_settings"),
            (&v, "credential"),
        ] {
            assert!(!judge(who, Some(&row(live)), del(MINE, "known_host")));
        }
        // A tombstone labelled as an overlay over someone's node is judged
        // as the node, so a Viewer cannot delete it.
        assert!(!judge(&v, Some(&row("node")), del(MINE, "overlay")));
        // And one labelled as a node over another's overlay is forbidden.
        assert!(!judge(&e, Some(&overlay(OTHER)), del("o", "node")));
        // Labelled honestly it is allowed.
        assert!(judge(&e, Some(&row("node")), del(MINE, "node")));
    }

    #[test]
    fn overlays_belong_to_their_owner_with_key_id_zero() {
        let e = editor(Scope::Selected(vec![]));
        assert!(judge(&e, None, put("o", "overlay")));
        assert!(!judge(&e, Some(&overlay(OTHER)), put("o", "overlay")));
        assert!(!judge(&e, Some(&overlay(OTHER)), del("o", "overlay")));
        // An overlay row with no owner is nobody's.
        assert!(!judge(&e, Some(&row("overlay")), put("o", "overlay")));
        let with = |key_id| Incoming {
            key_id,
            ..put("o", "overlay")
        };
        assert!(!judge(&e, None, with(1)));
        assert!(!judge(&e, None, with(2)));
        // No record turns into an overlay or back.
        assert!(!judge(&e, Some(&row("node")), put("n", "overlay")));
        let m = Caller::manager(ME);
        assert!(!judge(&m, Some(&row("node")), put("n", "overlay")));
        assert!(!judge(&m, Some(&overlay(ME)), put("o", "node")));
        // A tombstoned id may be reused by its owner.
        let mine_tomb = ExistingRow {
            owner_id: Some(ME),
            ..tomb("overlay")
        };
        assert!(judge(&e, Some(&mine_tomb), put("o", "overlay")));
    }

    #[test]
    fn key_id_must_match_the_vault() {
        let m = Caller::manager(ME);
        let at = |key_id| Incoming {
            key_id,
            ..put("n", "node")
        };
        assert_eq!(check_write(&m, 2, None, &at(2)), WriteDecision::Allow);
        assert_eq!(check_write(&m, 2, None, &at(1)), WriteDecision::StaleKey(2));
        assert_eq!(check_write(&m, 2, None, &at(0)), WriteDecision::StaleKey(2));
        assert_eq!(check_write(&m, 2, None, &at(3)), WriteDecision::Forbidden);
        // A forbidden write is forbidden, not stale.
        assert_eq!(
            check_write(&viewer(), 2, None, &at(1)),
            WriteDecision::Forbidden
        );
        // Deletes carry the key id too.
        let tombstone = Incoming {
            key_id: 1,
            ..del("n", "node")
        };
        assert_eq!(
            check_write(&m, 2, Some(&row("node")), &tombstone),
            WriteDecision::StaleKey(2)
        );
    }

    #[test]
    fn changing_the_rtype_of_a_live_record_is_manager_only() {
        let e = editor(Scope::All);
        let m = Caller::manager(ME);
        assert!(!judge(&e, Some(&row("node")), put("n", "known_host")));
        assert!(judge(&m, Some(&row("node")), put("n", "known_host")));
        // A tombstone's type is kept too: a non-Manager can't re-type it.
        assert!(!judge(&e, Some(&tomb("credential")), put("n", "node")));
        assert!(!judge(&e, Some(&tomb("credential")), put("n", "overlay")));
        assert!(judge(&e, Some(&tomb("credential")), put("n", "credential")));
        assert!(judge(&m, Some(&tomb("credential")), put("n", "node")));
        let v = viewer();
        assert!(!judge(&v, Some(&tomb("credential")), put("n", "overlay")));
        assert!(!judge(&v, Some(&tomb("known_host")), put("n", "overlay")));
        assert!(!judge(&v, Some(&tomb("node")), put("n", "known_host")));
        // Not even a Manager turns a tombstone into an overlay or back.
        assert!(!judge(&m, Some(&tomb("credential")), put("n", "overlay")));
        let mine_tomb = ExistingRow {
            owner_id: Some(ME),
            ..tomb("overlay")
        };
        assert!(!judge(&m, Some(&mine_tomb), put("n", "node")));
        assert!(!judge(&e, Some(&mine_tomb), put("n", "node")));
    }
}
