//! Fulfilling pending group grants on a Manager's device, against the
//! in-process server with `halo-ldap-testserver` (spec 2026-11-10 §5, §7.1):
//! ada (a local Manager, see `server_members_tests::trio`) holds the vault,
//! and the seed directory's `dana`, `eli` and `fay` sign in with their
//! directory passwords. `dana` is in `halo-ops` directly and in `halo-users`;
//! `eli` is in `halo-ops` through the nested `ops-inner`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
use halo_server::directory_sync::{self, RunResult};
use halo_server::store;
use halo_server_ldap::{LdapSettings, Preset};
use halo_vault_log::{replay, PublicKeys};
use uuid::Uuid;

use crate::server_grants::{request, Trigger};
use crate::server_members_tests::{all, selected, trio, Trio};
use crate::server_testing::{eventually, Device};
use crate::{CredentialScope, KeyTrust, MemberInfo, MemberRole, ServerAccount, ServerSignIn};

pub(crate) struct World {
    pub(crate) t: Trio,
    // Keeps the directory's server running.
    _ldap: LdapTestServer,
    pub(crate) dir: Directory,
}

/// Waits until no pass is queued or running and none has started for 400 ms.
fn quiet(account: &ServerAccount, vault: Uuid) {
    let grants = &account.follow().grants;
    let runs = || grants.runs.load(std::sync::atomic::Ordering::SeqCst);
    let (mut seen, mut since) = (runs(), std::time::Instant::now());
    eventually("the passes to settle", || {
        let now = runs();
        if now != seen || !grants.idle(vault) {
            (seen, since) = (now, std::time::Instant::now());
        }
        since.elapsed() >= Duration::from_millis(400)
    });
}

pub(crate) fn world() -> World {
    let t = trio();
    t.ada.follow().pause_rotations(false);
    let dir = Directory::seeded(Profile::ActiveDirectory);
    let ldap = t.h.rt.block_on(LdapTestServer::start(dir.clone())).unwrap();
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = false;
    t.h.rt.block_on(async {
        t.h.server
            .state
            .db()
            .run(move |conn| store::put_ldap_settings(conn, &s))
            .await
            .unwrap();
        t.h.server.state.reload_directory().await.unwrap();
    });
    World {
        t,
        _ldap: ldap,
        dir,
    }
}

impl World {
    pub(crate) fn group(&self, name: &str) -> String {
        format!("cn={name},ou=groups,{}", self.dir.base_dn())
    }

    pub(crate) fn add_rule(&self, group: &str, role: MemberRole, scope: CredentialScope) -> Uuid {
        let id = self
            .t
            .m
            .add_rule(self.group(group), group.into(), role, scope)
            .unwrap();
        Uuid::parse_str(&id).unwrap()
    }

    /// A directory user signs in on a device of their own and sets up their keys.
    pub(crate) fn user(&self, name: &str) -> (Arc<ServerAccount>, Device) {
        let device = Device::new(&format!("{name}'s Mac"));
        let account = device
            .registry
            .clone()
            .sign_in_to_server(ServerSignIn {
                url: self.t.h.server.url(),
                username: name.into(),
                password: SEED_PASSWORD.into(),
                totp: String::new(),
                device_name: device.name.clone(),
                platform: "test".into(),
            })
            .unwrap()
            .signed_in()
            .account;
        account.set_listener(Some(device.listener.clone()));
        account.setup_key_pair("pw".into()).unwrap();
        (account, device)
    }

    pub(crate) fn member(&self, name: &str) -> Option<MemberInfo> {
        self.t
            .m
            .list()
            .unwrap()
            .members
            .into_iter()
            .find(|m| m.username == name)
    }

    pub(crate) fn wait_member(&self, name: &str) -> MemberInfo {
        eventually(&format!("{name} to be a member"), || {
            self.member(name).is_some()
        });
        self.member(name).unwrap()
    }

    pub(crate) fn state(&self) -> halo_vault_log::LogState {
        self.t.m.list().unwrap();
        let vault = self.t.ada_core.header_vault_id().unwrap();
        replay(vault, &self.t.ada_core.stored_trust().unwrap().log).unwrap()
    }

    pub(crate) fn kinds(&self) -> Vec<&'static str> {
        self.t.m.list().unwrap();
        self.t
            .ada_core
            .stored_trust()
            .unwrap()
            .log
            .iter()
            .map(|e| e.body().kind_name())
            .collect()
    }

    pub(crate) fn sync(&self) {
        let done = self
            .t
            .h
            .rt
            .block_on(directory_sync::run_once(&self.t.h.server.state, false))
            .unwrap();
        assert!(matches!(done, RunResult::Finished(_)), "{done:?}");
    }

    pub(crate) fn leave(&self, group: &str, user: &str) {
        let dn = self.dir.user(user).unwrap().dn;
        self.dir.remove_member(group, &dn);
    }

    pub(crate) fn refused(&self) -> Vec<(String, String)> {
        self.t
            .d_ada
            .listener
            .grants_refused
            .lock()
            .unwrap()
            .iter()
            .map(|(_, user, reason)| (user.clone(), reason.clone()))
            .collect()
    }

    pub(crate) fn vault(&self) -> Uuid {
        self.t.ada_core.header_vault_id().unwrap()
    }
}

#[test]
fn a_directory_user_in_a_ruled_group_is_added_and_opens_the_vault() {
    let w = world();
    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, d_dana) = w.user("dana");

    let member = w.wait_member("dana");
    assert_eq!(member.role, MemberRole::Editor);
    assert_eq!(member.scope, CredentialScope::All);
    assert_eq!(member.via_groups, ["halo-ops"]);
    assert_eq!(member.user_id, dana.user_id().to_string());
    assert_eq!(member.trust, KeyTrust::New);
    let state = w.state();
    assert_eq!(state.members[&dana.user_id()].via_rules, [rule]);

    let (_, core) = w.t.attach(&dana, &d_dana, &["db login", "root login"]);
    assert_eq!(
        crate::server_members_tests::credential_names(&core).len(),
        2
    );

    // Progress counted down to zero, and nothing was refused.
    eventually("progress reached zero", || {
        w.t.d_ada
            .listener
            .grants_progress
            .lock()
            .unwrap()
            .last()
            .map(|p| p.1)
            == Some(0)
    });
    let progress = w.t.d_ada.listener.grants_progress.lock().unwrap().clone();
    assert_eq!(progress.first().map(|p| p.1), Some(1));
    assert!(w.refused().is_empty());
    assert!(w.t.d_ada.listener.trust.lock().unwrap().is_empty());
}

#[test]
fn two_rules_give_the_strongest_result_and_a_selected_rule_shares_only_its_credentials() {
    let w = world();
    let viewer = w.add_rule("halo-users", MemberRole::Viewer, selected(&[&w.t.root]));
    let editor = w.add_rule("halo-ops", MemberRole::Editor, CredentialScope::None);
    let (dana, d_dana) = w.user("dana");

    let member = w.wait_member("dana");
    assert_eq!(member.role, MemberRole::Editor);
    assert_eq!(member.scope, selected(&[&w.t.root]));
    assert_eq!(member.via_groups, ["halo-ops", "halo-users"]);
    let mut want = vec![viewer, editor];
    want.sort();
    assert_eq!(w.state().members[&dana.user_id()].via_rules, want);
    // Only the selected credential reached dana.
    w.t.attach(&dana, &d_dana, &["root login"]);

    // eli matches only the Viewer rule (halo-users) and `halo-ops` through
    // `ops-inner`: also both.
    let (eli, _d) = w.user("eli");
    let m = w.wait_member("eli");
    assert_eq!(m.user_id, eli.user_id().to_string());
    assert_eq!(m.scope, selected(&[&w.t.root]));
    assert!(w.refused().is_empty());
}

#[test]
fn a_selected_rule_naming_a_credential_this_device_cannot_open_is_refused_once() {
    let w = world();
    w.add_rule("halo-ops", MemberRole::Viewer, selected(&[&w.t.root]));
    // The credential is gone here before anyone is granted its key.
    w.t.ada_core.delete_credential(w.t.root.clone()).unwrap();
    let (_dana, _d) = w.user("dana");

    eventually("a refusal", || !w.refused().is_empty());
    let refused = w.refused();
    assert_eq!(refused[0].0, "dana");
    assert_eq!(
        refused[0].1,
        "A credential in this rule can't be opened on this device."
    );
    // A refused grant leaves no pin behind.
    assert!(w
        .t
        .ada
        .pins()
        .unwrap()
        .get(_dana.user_id())
        .unwrap()
        .is_none());
    assert!(w.member("dana").is_none());
    assert_eq!(w.kinds(), ["genesis", "rule_add"]);

    // Passes that find it still pending don't announce it again.
    w.t.m.fulfil_pending().unwrap();
    w.t.m.fulfil_pending().unwrap();
    assert_eq!(w.refused().len(), 1);
}

#[test]
fn a_user_leaving_the_group_is_removed_by_the_rotation_and_reported_as_left() {
    let w = world();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    w.wait_member("dana");

    w.leave("halo-ops", "dana");
    w.sync();
    eventually("the left-groups notice", || {
        !w.t.d_ada.listener.left_groups.lock().unwrap().is_empty()
    });
    let left = w.t.d_ada.listener.left_groups.lock().unwrap().clone();
    assert_eq!(left[0].1, ["dana"]);
    assert!(w.t.d_ada.listener.admin_removed.lock().unwrap().is_empty());
    eventually("dana is gone", || w.member("dana").is_none());
    assert!(!w.state().members.contains_key(&dana.user_id()));
    assert_eq!(w.kinds().last(), Some(&"rotate"));
}

#[test]
fn narrowing_the_scope_removes_the_member_and_grants_the_narrower_scope_after_the_rotation() {
    let w = world();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let users = w.add_rule("halo-users", MemberRole::Viewer, selected(&[&w.t.root]));
    let (dana, _d) = w.user("dana");
    let member = w.wait_member("dana");
    assert_eq!((member.role, member.scope), (MemberRole::Editor, all()));

    w.leave("halo-ops", "dana");
    w.sync();
    eventually("dana is re-added with the narrower grant", || {
        w.member("dana")
            .is_some_and(|m| m.scope == selected(&[&w.t.root]))
    });
    let member = w.member("dana").unwrap();
    assert_eq!(member.role, MemberRole::Viewer);
    assert_eq!(member.via_groups, ["halo-users"]);
    assert_eq!(w.state().members[&dana.user_id()].via_rules, [users]);
    // Removed and rotated in between: the log shows it.
    let kinds = w.kinds();
    let after_add = &kinds[kinds.len() - 3..];
    assert_eq!(after_add, ["remove", "rotate", "add"], "{kinds:?}");
    assert_eq!(
        w.t.d_ada
            .listener
            .left_groups
            .lock()
            .unwrap()
            .last()
            .map(|l| l.1.clone()),
        Some(vec!["dana".to_owned()])
    );
}

#[test]
fn narrowing_only_the_role_is_fulfilled_as_a_change() {
    let w = world();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let users = w.add_rule("halo-users", MemberRole::Viewer, all());
    let (dana, _d) = w.user("dana");
    let member = w.wait_member("dana");
    assert_eq!((member.role, member.scope), (MemberRole::Editor, all()));
    let before = w.kinds().len();

    w.leave("halo-ops", "dana");
    w.sync();
    eventually("dana is a Viewer", || {
        w.member("dana")
            .is_some_and(|m| m.role == MemberRole::Viewer)
    });
    assert_eq!(w.state().members[&dana.user_id()].via_rules, [users]);
    let kinds = w.kinds();
    assert_eq!(&kinds[before..], ["change"], "{kinds:?}");
    assert!(w.t.d_ada.listener.left_groups.lock().unwrap().is_empty());
}

#[test]
fn two_managers_racing_post_one_entry_and_neither_reports_an_error() {
    let w = world();
    let t = &w.t;
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let bob_members = t.bob.vault_members(entry.id).unwrap();
    t.ada.follow().grants.pause_and_drain();
    t.bob.follow().grants.pause_and_drain();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");

    // Both see the pending grant before either has posted.
    let barrier = Arc::new(Barrier::new(2));
    let run = |m: Arc<crate::VaultMembers>| {
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            m.fulfil_pending()
        })
    };
    let (a, b) = (run(t.m.clone()), run(bob_members));
    a.join().unwrap().unwrap();
    b.join().unwrap().unwrap();

    let state = w.state();
    assert!(state.members.contains_key(&dana.user_id()));
    let adds = w.kinds().iter().filter(|k| **k == "add").count();
    // Bob's own add, and one for dana.
    assert_eq!(adds, 2);
    assert!(w.refused().is_empty());
    assert!(t.d_bob.listener.grants_refused.lock().unwrap().is_empty());
}

#[test]
fn a_pending_grant_for_a_pinned_user_whose_key_changed_is_refused() {
    let w = world();
    w.t.ada.follow().grants.pause_and_drain();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    // Ada pinned other keys for this person earlier.
    let id = dana.user_id();
    w.t.ada
        .pins()
        .unwrap()
        .observe_all(
            &BTreeMap::from([(
                id,
                PublicKeys {
                    x25519: [7; 32],
                    ed25519: [8; 32],
                },
            )]),
            &HashMap::from([(id, "dana".to_owned())]),
        )
        .unwrap();

    w.t.m.fulfil_pending().unwrap();
    let refused = w.refused();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].0, "dana");
    assert_eq!(refused[0].1, "That person's key changed.");
    assert!(w.member("dana").is_none());
    assert!(w
        .t
        .ada
        .pins()
        .unwrap()
        .get(id)
        .unwrap()
        .unwrap()
        .changed
        .is_some());
    assert_eq!(w.kinds(), ["genesis", "rule_add"]);
}

#[test]
fn a_grant_the_server_refuses_is_reported_as_refused() {
    let w = world();
    w.t.ada.follow().grants.pause_and_drain();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (dana, _d) = w.user("dana");
    // The server's own view changes without its pending list: a Manager's
    // removal of dana elsewhere, say. Its check on the entry says no.
    let (vault, user) = (w.vault(), dana.user_id());
    w.t.h
        .rt
        .block_on(
            w.t.h
                .server
                .state
                .db()
                .run(move |conn| store::add_exclusion(conn, vault, user, 1)),
        )
        .unwrap();

    w.t.m.fulfil_pending().unwrap();
    let refused = w.refused();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].1, "The server refused this grant.");
    assert!(w.member("dana").is_none());
}

#[test]
fn a_burst_of_triggers_runs_one_pass() {
    let w = world();
    quiet(&w.t.ada, w.vault());
    let grants = &w.t.ada.follow().grants;
    let before = grants.runs.load(std::sync::atomic::Ordering::SeqCst);

    for _ in 0..6 {
        request(&w.t.ada, w.vault(), Trigger::Event);
    }
    assert!(!grants.idle(w.vault()));
    eventually("the pass is over", || grants.idle(w.vault()));
    let runs = grants.runs.load(std::sync::atomic::Ordering::SeqCst) - before;
    assert_eq!(runs, 1);
}

#[test]
fn a_member_without_the_manager_role_runs_no_pass() {
    let w = world();
    w.t.add(&w.t.bob, MemberRole::Editor, all()).unwrap();
    let (entry, _core) =
        w.t.attach(&w.t.bob, &w.t.d_bob, &["db login", "root login"]);
    let grants = &w.t.bob.follow().grants;
    quiet(&w.t.bob, w.vault());
    let before = grants.runs.load(std::sync::atomic::Ordering::SeqCst);
    request(&w.t.bob, w.vault(), Trigger::Event);
    eventually("the request is over", || grants.idle(w.vault()));
    assert_eq!(
        grants.runs.load(std::sync::atomic::Ordering::SeqCst),
        before
    );
    // Calling it directly does nothing either.
    w.t.bob
        .vault_members(entry.id)
        .unwrap()
        .fulfil_pending()
        .unwrap();
    assert!(w.refused().is_empty());
}

#[test]
fn routine_triggers_skip_a_vault_whose_log_did_not_move_but_an_event_always_runs() {
    let w = world();
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (_dana, _d) = w.user("dana");
    w.wait_member("dana");
    quiet(&w.t.ada, w.vault());
    let grants = &w.t.ada.follow().grants;
    let runs = || grants.runs.load(std::sync::atomic::Ordering::SeqCst);

    // The Synced hook, an unlock, a rotation's end: nothing new, no pass.
    let before = runs();
    for _ in 0..3 {
        request(&w.t.ada, w.vault(), Trigger::Routine);
        eventually("the request is over", || grants.idle(w.vault()));
    }
    assert_eq!(runs(), before);
    // The server's event always looks.
    request(&w.t.ada, w.vault(), Trigger::Event);
    eventually("the pass is over", || grants.idle(w.vault()));
    assert_eq!(runs(), before + 1);
    // The routine checks the cached log. Refresh it before triggering the pass.
    let rule = w.add_rule("halo-users", MemberRole::Viewer, all());
    assert!(w.state().rules.contains_key(&rule));
    request(&w.t.ada, w.vault(), Trigger::Routine);
    quiet(&w.t.ada, w.vault());
    assert!(runs() > before + 1);
}

#[test]
fn a_panicking_pass_does_not_wedge_the_vault() {
    let w = world();
    quiet(&w.t.ada, w.vault());
    let grants = &w.t.ada.follow().grants;
    w.t.d_ada
        .listener
        .panic_on_grants_progress
        .store(true, std::sync::atomic::Ordering::SeqCst);
    w.add_rule("halo-ops", MemberRole::Editor, all());
    let (_dana, _d) = w.user("dana");
    // The pass reaches the listener and unwinds; the vault is free again.
    eventually("a pass to run", || {
        grants.runs.load(std::sync::atomic::Ordering::SeqCst) > 0
    });
    quiet(&w.t.ada, w.vault());
    assert!(grants.idle(w.vault()));
    assert!(w.member("dana").is_none());

    w.t.d_ada
        .listener
        .panic_on_grants_progress
        .store(false, std::sync::atomic::Ordering::SeqCst);
    request(&w.t.ada, w.vault(), Trigger::Event);
    w.wait_member("dana");
}
