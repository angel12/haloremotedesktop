//! A lying server and the pending grants a Manager's device fulfils (LDAP
//! spec §5.4, §5.6, §7.1).
//!
//! The server's `GET /pending-grants` is a hint: the in-process server's
//! `pending_grants` table (and its rules, keys and log) is rewritten behind
//! the app's back, as a compromised operator could, and the Manager's device
//! must sign only what the *verified log* supports. Every refused case
//! asserts that nothing was appended to the log, nothing was posted, and no
//! pin was written or changed.
//!
//! The accepted limit (§5.6): the server decides who is *in* a group, so it
//! can name a person the device has never seen as matching a live rule. The
//! device then grants exactly that rule's result, and never more: not wider
//! than the rule, never a Manager.

use halo_server::store::{self, PendingGrantRow};
use halo_vault_log::{LogEntry, Role, Scope};
use uuid::Uuid;

use crate::server_grants_tests::{world, World};
use crate::server_members_tests::{all, kind, selected};
use crate::server_testing::eventually;
use crate::server_trust_tests::{sql_err, tamper};
use crate::{CredentialScope, ErrorKind, MemberRole, ServerAccount};

const MORE_ACCESS: &str = "It asks for more access than the vault's group rules give.";
const NO_SUCH_RULE: &str = "It names group rules this vault doesn't have.";
const MANAGER: &str = "It would make someone a Manager.";
const KEY_CHANGED: &str = "That person's key changed.";

/// A world where Ada's own fulfilment passes are held back, so the grants
/// the test serves are judged only when it asks.
fn held() -> World {
    let w = world();
    w.t.ada.follow().grants.pause_and_drain();
    w
}

fn row(user: &ServerAccount, role: Role, scope: Scope, mut rules: Vec<Uuid>) -> PendingGrantRow {
    rules.sort_unstable();
    PendingGrantRow {
        user_id: user.user_id(),
        role,
        scope,
        rule_ids: rules,
        created_at: 1_700_000_000,
    }
}

/// The server's pending list becomes exactly `rows`.
fn serve(w: &World, rows: Vec<PendingGrantRow>) {
    let vault = w.vault();
    tamper(&w.t.h, move |conn| {
        store::replace_pending_grants(conn, vault, &rows)
    });
}

/// How many entries the server holds for the vault.
fn server_log_len(w: &World) -> i64 {
    let vault = w.vault();
    w.t.h
        .admin(w.t.h.server.state.db().run(move |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM vault_log WHERE vault_id = ?1",
                [vault],
                |r| r.get(0),
            )
            .map_err(sql_err)
        }))
        .unwrap()
}

fn log_of(w: &World) -> Vec<LogEntry> {
    w.t.m.list().unwrap();
    w.t.ada_core.stored_trust().unwrap().log
}

/// What Ada's device pinned for each user.
fn pins(w: &World, users: &[&ServerAccount]) -> Vec<Option<crate::server_trust::Pin>> {
    users
        .iter()
        .map(|u| w.t.ada.pins().unwrap().get(u.user_id()).unwrap())
        .collect()
}

/// Runs a pass and checks that it refused exactly `want` (username, reason),
/// posted nothing and changed no pin.
fn refused_with(w: &World, users: &[&ServerAccount], want: &[(&str, &str)]) {
    let before_log = server_log_len(w);
    let before_pins = pins(w, users);
    w.t.m.fulfil_pending().unwrap();
    let mut got = w.refused();
    got.sort();
    let mut want: Vec<(String, String)> = want
        .iter()
        .map(|(u, r)| ((*u).to_owned(), (*r).to_owned()))
        .collect();
    want.sort();
    assert_eq!(got, want);
    assert_eq!(server_log_len(w), before_log, "nothing was appended");
    assert_eq!(pins(w, users), before_pins, "no pin was written");
}

/// The server's cache of a user's groups says they are in exactly `groups`
/// (the directory says otherwise: this is the server lying about who is in
/// a group, so that its own check of the entry agrees with it).
fn in_groups(w: &World, user: &ServerAccount, groups: &[&str]) {
    let id = user.user_id();
    let dns: Vec<String> = groups.iter().map(|g| w.group(g)).collect();
    tamper(&w.t.h, move |conn| store::put_user_groups(conn, id, &dns));
}

fn add_directory_users(w: &World, names: &[&str]) {
    for name in names {
        w.dir.add_user(name, halo_ldap_testserver::SEED_PASSWORD);
    }
}

#[test]
fn a_grant_naming_a_rule_the_log_does_not_have_is_refused() {
    let w = held();
    let live = w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    let (eli, _e) = w.user("eli");
    serve(
        &w,
        vec![
            // A rule id nobody ever signed.
            row(&dana, Role::Editor, Scope::All, vec![Uuid::new_v4()]),
            // A live rule next to one that isn't.
            row(&eli, Role::Editor, Scope::All, vec![live, Uuid::new_v4()]),
        ],
    );
    refused_with(
        &w,
        &[&dana, &eli],
        &[("dana", NO_SUCH_RULE), ("eli", NO_SUCH_RULE)],
    );
    assert!(w.member("dana").is_none() && w.member("eli").is_none());

    // A rule only the server has (its table, not the signed log) is no rule.
    let vault = w.vault();
    let invented = halo_vault_log::Rule {
        id: Uuid::new_v4(),
        group_dn: w.group("halo-users"),
        group_name: "halo-users".into(),
        role: Role::Editor,
        scope: Scope::All,
    };
    let id = invented.id;
    tamper(&w.t.h, move |conn| {
        store::insert_rule(conn, vault, &invented, 1_700_000_100)
    });
    serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![id])]);
    w.t.ada.follow().grants.pause_and_drain();
    // Reported once already, so look at what is new.
    let before = w.refused().len();
    let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
    w.t.m.fulfil_pending().unwrap();
    assert_eq!(
        w.refused().len(),
        before,
        "the same refusal is not repeated"
    );
    assert_eq!(server_log_len(&w), log);
    assert_eq!(pins(&w, &[&dana]), pinned);
    assert!(w.member("dana").is_none());
}

#[test]
fn a_grant_that_does_not_equal_the_result_of_its_rules_is_refused_wider_or_narrower() {
    let w = held();
    // dana's rules: a Viewer rule on every credential and an Editor rule on
    // none of them, and a Viewer rule on one credential.
    let viewer_all = w.add_rule("halo-users", MemberRole::Viewer, all());
    let editor_none = w.add_rule("halo-ops", MemberRole::Editor, CredentialScope::None);
    let viewer_root = w.add_rule("ops-inner", MemberRole::Viewer, selected(&[&w.t.root]));
    add_directory_users(&w, &["gil", "ivy"]);
    let (dana, _d1) = w.user("dana");
    let (eli, _d2) = w.user("eli");
    let (fay, _d3) = w.user("fay");
    let (gil, _d4) = w.user("gil");
    let (ivy, _d6) = w.user("ivy");
    let db = w.t.db.clone();
    serve(
        &w,
        vec![
            // Wider role: the rule says Viewer.
            row(&dana, Role::Editor, Scope::All, vec![viewer_all]),
            // Wider scope: the rule says Selected(root).
            row(&eli, Role::Viewer, Scope::All, vec![viewer_root]),
            // A different selection is no narrower: it is another grant.
            row(
                &fay,
                Role::Viewer,
                Scope::Selected(vec![Uuid::parse_str(&db).unwrap()]),
                vec![viewer_root],
            ),
            // Narrower role: the rules say Editor.
            row(&gil, Role::Viewer, Scope::None, vec![editor_none]),
            // Narrower scope: two rules whose strongest result is
            // Editor/All; a claim of Editor/None is not that.
            row(
                &ivy,
                Role::Editor,
                Scope::None,
                vec![viewer_all, editor_none],
            ),
        ],
    );
    refused_with(
        &w,
        &[&dana, &eli, &fay, &gil, &ivy],
        &[
            ("dana", MORE_ACCESS),
            ("eli", MORE_ACCESS),
            ("fay", MORE_ACCESS),
            ("gil", MORE_ACCESS),
            ("ivy", MORE_ACCESS),
        ],
    );
}

#[test]
fn a_grant_for_someone_a_manual_add_or_a_manager_already_is_refused() {
    let w = held();
    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    let (eli, _e) = w.user("eli");
    // dana was added by hand as a Manager; eli by hand as a Viewer.
    w.t.m.search_users("dana".into()).unwrap();
    w.t.m
        .add(dana.user_id().to_string(), MemberRole::Manager, all())
        .unwrap();
    w.t.m.search_users("eli".into()).unwrap();
    w.t.m
        .add(eli.user_id().to_string(), MemberRole::Viewer, all())
        .unwrap();
    serve(
        &w,
        vec![
            row(&dana, Role::Editor, Scope::All, vec![rule]),
            row(&eli, Role::Editor, Scope::All, vec![rule]),
        ],
    );
    refused_with(
        &w,
        &[&dana, &eli],
        &[("dana", MANAGER), ("eli", MORE_ACCESS)],
    );
    // They are still what the log says.
    let state = w.state();
    assert_eq!(state.members[&dana.user_id()].role, Role::Manager);
    assert_eq!(state.members[&eli.user_id()].role, Role::Viewer);
    assert!(state.members[&eli.user_id()].via_rules.is_empty());
}

#[test]
fn a_grant_for_a_member_whose_served_keys_differ_from_the_logs_is_refused() {
    let w = world();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    w.wait_member("dana");
    w.t.ada.follow().grants.pause_and_drain();
    let first = w.state().members[&dana.user_id()].via_rules[0];
    // A second rule changes dana's rule set but not her result: a grant to
    // sign, which the server asks to seal to another key.
    let second = w.add_rule("halo-users", MemberRole::Viewer, all());
    let other = halo_core_vault::UserKeyPair::generate().public();
    let (x, e) = (other.x25519.to_vec(), other.ed25519.to_vec());
    let id = dana.user_id();
    tamper(&w.t.h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
            rusqlite::params![x, e, id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    serve(
        &w,
        vec![row(&dana, Role::Editor, Scope::All, vec![first, second])],
    );
    refused_with(&w, &[&dana], &[("dana", KEY_CHANGED)]);
    // The log still holds the keys it pinned.
    assert_eq!(w.state().members[&id].via_rules, [first]);
}

#[test]
fn a_user_the_device_has_never_seen_gets_at_most_the_rule_the_server_cites() {
    let w = held();
    let editor = w.add_rule("halo-ops", MemberRole::Editor, all());
    let viewer = w.add_rule("halo-users", MemberRole::Viewer, selected(&[&w.t.root]));
    // fay is in neither ops nor nested ops: only the server says she is.
    let (fay, _d) = w.user("fay");
    assert!(pins(&w, &[&fay])[0].is_none());
    in_groups(&w, &fay, &["halo-ops"]);
    serve(&w, vec![row(&fay, Role::Editor, Scope::All, vec![editor])]);
    w.t.m.fulfil_pending().unwrap();
    assert_eq!(w.refused(), []);
    // The accepted limit: she is granted, exactly as the live rule says.
    let state = w.state();
    let member = &state.members[&fay.user_id()];
    assert_eq!(member.role, Role::Editor);
    assert_eq!(member.scope, Scope::All);
    assert_eq!(member.via_rules, [editor]);
    assert_ne!(member.role, Role::Manager);
    assert_eq!(w.kinds().last(), Some(&"add"));
    assert!(pins(&w, &[&fay])[0].is_some());

    // Never wider: a user the server invents for the Viewer/Selected rule
    // gets that, and a claim of more is refused.
    add_directory_users(&w, &["gil", "hal", "ivy"]);
    let (gil, _g) = w.user("gil");
    let (hal, _h) = w.user("hal");
    let (ivy, _i) = w.user("ivy");
    in_groups(&w, &gil, &["halo-users"]);
    serve(
        &w,
        vec![
            row(
                &gil,
                Role::Viewer,
                Scope::Selected(vec![Uuid::parse_str(&w.t.root).unwrap()]),
                vec![viewer],
            ),
            row(&hal, Role::Editor, Scope::All, vec![viewer]),
            row(&ivy, Role::Editor, Scope::None, vec![editor]),
        ],
    );
    let log = server_log_len(&w);
    w.t.m.fulfil_pending().unwrap();
    assert_eq!(server_log_len(&w), log + 1, "only gil was granted");
    let state = w.state();
    let gil_member = &state.members[&gil.user_id()];
    assert_eq!(gil_member.role, Role::Viewer);
    assert_eq!(
        gil_member.scope,
        Scope::Selected(vec![Uuid::parse_str(&w.t.root).unwrap()])
    );
    assert_eq!(gil_member.via_rules, [viewer]);
    assert!(!state.members.contains_key(&hal.user_id()));
    assert!(!state.members.contains_key(&ivy.user_id()));
    let mut refused = w.refused();
    refused.sort();
    assert_eq!(
        refused,
        [
            ("hal".to_owned(), MORE_ACCESS.to_owned()),
            ("ivy".to_owned(), MORE_ACCESS.to_owned())
        ]
    );
    assert!(pins(&w, &[&hal, &ivy]).iter().all(Option::is_none));
    // No member holds Manager but ada.
    assert!(state
        .members
        .iter()
        .all(|(u, m)| m.role != Role::Manager || *u == w.t.ada.user_id()));
}

#[test]
fn a_removed_rule_served_again_as_live_is_not_acted_on_by_a_device_that_saw_it_go() {
    let w = held();
    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    let before = log_of(&w);
    assert_eq!(before.len(), 2);
    w.t.m.remove_rule(rule.to_string()).unwrap();
    assert_eq!(log_of(&w).len(), 3);

    // The server serves the log without the `rule_remove`, and still lists
    // dana as owed a grant by the rule.
    let (vault, keep, hash) = (w.vault(), before[1].seq(), before[1].hash().to_vec());
    tamper(&w.t.h, move |conn| {
        conn.execute(
            "DELETE FROM vault_log WHERE vault_id = ?1 AND seq > ?2",
            rusqlite::params![vault, i64::try_from(keep).unwrap()],
        )
        .map_err(sql_err)?;
        conn.execute(
            "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
            rusqlite::params![vault, i64::try_from(keep).unwrap(), hash],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![rule])]);
    let log = server_log_len(&w);
    let pinned = pins(&w, &[&dana]);
    let err = w.t.m.fulfil_pending().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::MemberLogMismatch, "{err}");
    assert_eq!(server_log_len(&w), log, "nothing was appended");
    assert_eq!(pins(&w, &[&dana]), pinned);
    assert!(w.refused().is_empty());
    // What the device verified (the removal) is still in its cache.
    assert_eq!(
        w.t.ada_core.stored_trust().unwrap().log.len(),
        3,
        "the removal stays"
    );
    assert_eq!(
        kind(w.t.m.list()),
        ErrorKind::MemberLogMismatch,
        "and the screen stops too"
    );

    // Run as a pass on its own thread, the same lie is a trust problem.
    w.t.ada.follow().grants.pause(false);
    crate::server_grants::request(&w.t.ada, w.vault(), crate::server_grants::Trigger::Event);
    eventually("the trust problem", || {
        !w.t.d_ada.listener.trust.lock().unwrap().is_empty()
    });
    assert_eq!(server_log_len(&w), log);

    // Reordered: the same entries with the `rule_remove` ahead of its
    // `rule_add`, rule served live in the table.
    let full = w.t.ada_core.stored_trust().unwrap().log;
    assert_eq!(full.len(), 3);
    let reordered = [full[0].clone(), full[2].clone(), full[1].clone()];
    let vault = w.vault();
    tamper(&w.t.h, move |conn| {
        conn.execute(
            "DELETE FROM vault_log WHERE vault_id = ?1",
            rusqlite::params![vault],
        )
        .map_err(sql_err)?;
        conn.execute(
            "UPDATE vaults SET log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
            rusqlite::params![vault],
        )
        .map_err(sql_err)?;
        // Raw rows: the server's own append check would refuse this order.
        for (at, entry) in reordered.iter().enumerate() {
            conn.execute(
                "INSERT INTO vault_log (vault_id, seq, bytes, signer, kind, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1700000100)",
                rusqlite::params![
                    vault,
                    i64::try_from(at).unwrap() + 1,
                    entry.to_bytes().to_vec(),
                    entry.signer(),
                    entry.body().kind_name()
                ],
            )
            .map_err(sql_err)?;
        }
        let last = reordered.last().unwrap();
        conn.execute(
            "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
            rusqlite::params![vault, 2_i64, last.hash().to_vec()],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![rule])]);
    let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
    let err = w.t.m.fulfil_pending().unwrap_err();
    assert!(
        matches!(
            err.kind(),
            ErrorKind::MemberLogMismatch | ErrorKind::KeysMismatch | ErrorKind::KeyChanged
        ),
        "{err}"
    );
    assert_eq!(server_log_len(&w), log, "nothing was appended");
    assert_eq!(pins(&w, &[&dana]), pinned);
    assert_eq!(kind(w.t.m.list()), ErrorKind::MemberLogMismatch);
}

#[test]
fn more_than_five_refusals_in_one_pass_give_five_notices_and_a_summary() {
    let w = held();
    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
    let names = ["dana", "eli", "fay", "gil", "hal", "ivy", "jon"];
    add_directory_users(&w, &["gil", "hal", "ivy", "jon"]);
    let devices: Vec<_> = names.iter().map(|n| w.user(n)).collect();
    let rows = devices
        .iter()
        .map(|(a, _)| row(a, Role::Viewer, Scope::All, vec![rule]))
        .collect();
    serve(&w, rows);
    let accounts: Vec<&ServerAccount> = devices.iter().map(|(a, _)| a.as_ref()).collect();
    let (log, pinned) = (server_log_len(&w), pins(&w, &accounts));
    w.t.m.fulfil_pending().unwrap();
    let notices = w.t.d_ada.listener.grants_refused.lock().unwrap().clone();
    assert_eq!(notices.len(), 6, "{notices:?}");
    assert!(notices[..5]
        .iter()
        .all(|(_, user, reason)| !user.is_empty() && reason == MORE_ACCESS));
    assert_eq!(
        (notices[5].1.as_str(), notices[5].2.as_str()),
        ("", "…and 2 more group grants were refused.")
    );
    assert_eq!(server_log_len(&w), log);
    assert_eq!(pins(&w, &accounts), pinned);
    for name in names {
        assert!(w.member(name).is_none());
    }
    // The same pass again says nothing new.
    w.t.m.fulfil_pending().unwrap();
    assert_eq!(w.t.d_ada.listener.grants_refused.lock().unwrap().len(), 6);
}

/// The server's own store can't even hold a Manager grant (and a log with a
/// Manager rule doesn't replay), so a Manager claim can't be served from its
/// database. The judge, given one as a hostile server's reply would carry it,
/// refuses it with nothing signed or pinned.
#[test]
fn a_manager_role_claim_is_refused_by_the_judge() {
    use halo_server_api::{Blob, PendingGrantOut};
    let w = held();
    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    let keys = dana.keys_copy().unwrap().public();
    let claim = |role, scope, rules: Vec<Uuid>| PendingGrantOut {
        user_id: dana.user_id(),
        username: "dana".into(),
        public_x25519: Blob(keys.x25519.to_vec()),
        public_ed25519: Blob(keys.ed25519.to_vec()),
        role,
        scope,
        rule_ids: rules,
    };
    let fresh = w.t.m.refresh().unwrap();
    let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
    for rules in [vec![rule], vec![], vec![Uuid::new_v4()]] {
        let verdict =
            w.t.m
                .judge(
                    &fresh,
                    &claim(
                        halo_server_api::Role::Manager,
                        halo_server_api::Scope::All,
                        rules,
                    ),
                )
                .unwrap();
        assert!(
            matches!(&verdict, crate::server_grants::Verdict::Refuse(_)),
            "a Manager claim was not refused"
        );
    }
    assert_eq!(pins(&w, &[&dana]), pinned, "no pin was written");
    // The same claim at the Editor result the rule gives is let through.
    let ok =
        w.t.m
            .judge(
                &fresh,
                &claim(
                    halo_server_api::Role::Editor,
                    halo_server_api::Scope::All,
                    vec![rule],
                ),
            )
            .unwrap();
    assert!(matches!(
        ok,
        crate::server_grants::Verdict::Go {
            role: Role::Editor,
            ..
        }
    ));
    assert_eq!(server_log_len(&w), log);
}
