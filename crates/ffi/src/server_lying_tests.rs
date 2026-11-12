//! A lying server. The in-process server's database is rewritten behind the
//! app's back (what a hostile or compromised operator could do, since the
//! server never holds a key or a signature that the clients rely on), and a
//! device must refuse each lie with its own error kind, report it to the
//! listener as a `TrustProblem` when it was following live, and keep what it
//! had already verified.
//!
//! The harness is `Liar`: each lie is a direct write to the server's SQLite
//! store through the test server's own handle (`TestServer::state.db()`),
//! plus a poke of the real stream hub so devices follow at once. Nothing in
//! the server crate is changed or gated for this, and no proxy sits between
//! client and server, so the client talks to the real HTTP API throughout.
//!
//! Already covered exactly elsewhere, so not repeated here:
//! - a sealed VK or CAK swapped in a cached or served grant, on unlock and
//!   on attach (`server_trust_tests::keys_that_dont_match_...`);
//! - a rolled back or forked log at unlock (`server_trust_tests::a_rolled_back_or_forked_...`
//!   and `a_longer_log_extends_the_cache_...`);
//! - a pinned key that no longer matches, set on the device
//!   (`server_trust_tests::a_changed_pinned_key_...`, `server_members_tests`,
//!   `server_rotation_tests::a_failed_check_while_following_...`).

use halo_core_vault::{UserKeyPair, VaultKey};
use halo_vault_log::LogEntry;
use uuid::Uuid;

use crate::server_members_tests::{all, kind, trio, Trio};
use crate::server_testing::{eventually, Harness};
use crate::server_trust::test_vault;
use crate::server_trust_tests::{sealed_vk_for, signed_add, sql_err, tamper};
use crate::{ErrorKind, HaloCore, KeyTrust, MemberRole, TrustProblem};

/// The ways a server can lie, each one a write to its database.
struct Liar<'a> {
    h: &'a Harness,
    vault: Uuid,
}

impl Liar<'_> {
    /// Another sealed vault key (correctly sealed to the member) in their grant.
    fn swap_grant_vk(&self, member: Uuid, sealed: Vec<u8>) {
        let vault = self.vault;
        tamper(self.h, move |conn| {
            conn.execute(
                "UPDATE grants SET wrapped_vk = ?1 WHERE vault_id = ?2 AND user_id = ?3",
                rusqlite::params![sealed, vault, member],
            )
            .map_err(sql_err)?;
            Ok(())
        });
    }

    /// Appends entries to the log without any check of who signed them.
    fn inject(&self, entries: Vec<LogEntry>) {
        let vault = self.vault;
        tamper(self.h, move |conn| {
            halo_server::store::append_log(
                conn,
                vault,
                &entries,
                &halo_server::audit::AuditActor::system(),
                1_700_000_100,
            )?;
            Ok(())
        });
    }

    /// Serves the log only up to `keep` (drops what came after, such as a `remove`).
    fn cut_log(&self, keep: &LogEntry) {
        let (vault, seq, hash) = (self.vault, keep.seq(), keep.hash().to_vec());
        tamper(self.h, move |conn| {
            conn.execute(
                "DELETE FROM vault_log WHERE vault_id = ?1 AND seq > ?2",
                rusqlite::params![vault, i64::try_from(seq).unwrap()],
            )
            .map_err(sql_err)?;
            conn.execute(
                "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
                rusqlite::params![vault, i64::try_from(seq).unwrap(), hash],
            )
            .map_err(sql_err)?;
            Ok(())
        });
    }

    /// Throws the whole log away and serves another one.
    fn replace_log(&self, entries: Vec<LogEntry>) {
        let vault = self.vault;
        tamper(self.h, move |conn| {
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
            halo_server::store::append_log(
                conn,
                vault,
                &entries,
                &halo_server::audit::AuditActor::system(),
                1_700_000_100,
            )?;
            Ok(())
        });
    }

    /// Serves other public keys for a user (in `/users`, which feeds searches).
    fn replace_user_keys(&self, user: Uuid, keys: &halo_core_vault::UserPublicKeys) {
        let (x, e) = (keys.x25519.to_vec(), keys.ed25519.to_vec());
        tamper(self.h, move |conn| {
            conn.execute(
                "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
                rusqlite::params![x, e, user],
            )
            .map_err(sql_err)?;
            Ok(())
        });
    }

    /// Says no rotation is due, whatever the log holds.
    fn clear_rotation_due(&self) {
        let vault = self.vault;
        tamper(self.h, move |conn| {
            conn.execute(
                "UPDATE vaults SET rotation_due = NULL WHERE id = ?1",
                rusqlite::params![vault],
            )
            .map_err(sql_err)?;
            Ok(())
        });
    }

    /// Tells the members' open streams the member list changed, as the
    /// server does after a real change; devices then refetch and verify.
    fn poke(&self, members: &[Uuid]) {
        self.h.server.state.members_changed(self.vault, members);
    }
}

fn liar(t: &Trio) -> Liar<'_> {
    Liar {
        h: &t.h,
        vault: t.ada_core.header_vault_id().unwrap(),
    }
}

fn log_of(core: &HaloCore) -> Vec<LogEntry> {
    core.stored_trust().unwrap().log
}

fn problems(device: &crate::server_testing::Device) -> Vec<(String, TrustProblem)> {
    device.listener.trust.lock().unwrap().clone()
}

#[test]
fn a_swapped_vault_key_in_a_grant_is_reported_by_a_device_that_follows_live() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let held = bob.server_keys().unwrap();
    let lie = liar(&t);
    lie.swap_grant_vk(
        t.bob.user_id(),
        sealed_vk_for(&t.bob, lie.vault, &VaultKey::generate()),
    );
    lie.poke(&[t.bob.user_id()]);
    eventually("bob reports the keys", || !problems(&t.d_bob).is_empty());
    assert_eq!(problems(&t.d_bob), [(entry.id, TrustProblem::KeysMismatch)]);
    // He keeps the keys he verified, and the vault keeps working on them.
    let now = bob.server_keys().unwrap();
    assert_eq!(now.vk.as_bytes(), held.vk.as_bytes());
    assert_eq!(bob.state(), crate::VaultState::Unlocked);
    assert_eq!(
        crate::server_members_tests::credential_names(&bob),
        ["db login", "root login"]
    );
}

#[test]
fn an_entry_signed_by_a_non_manager_or_a_forged_key_is_refused() {
    let t = trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (entry, cy) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    let good = log_of(&cy);
    assert_eq!(good.len(), 3);
    let lie = liar(&t);
    let (ada, bob) = (t.ada.user_id(), t.bob.user_id());

    // An `add` signed by bob, a member who is not a Manager.
    lie.inject(vec![signed_add(
        &t.bob.keys_copy().unwrap(),
        bob,
        &good,
        lie.vault,
        21,
    )]);
    lie.poke(&[t.cy.user_id()]);
    eventually("cy reports it", || problems(&t.d_cy).len() == 1);
    assert_eq!(
        problems(&t.d_cy)[0],
        (entry.id.clone(), TrustProblem::LogMismatch)
    );
    cy.lock();
    assert_eq!(
        kind(t.cy.unlock_vault(entry.id.clone())),
        ErrorKind::MemberLogMismatch
    );
    // The truth again: the device opens the vault and follows once more.
    lie.cut_log(&good[2]);
    t.cy.unlock_vault(entry.id.clone()).unwrap();

    // An `add` that claims to be ada's but is signed with another key.
    let attacker = UserKeyPair::generate();
    lie.inject(vec![signed_add(&attacker, ada, &good, lie.vault, 22)]);
    lie.poke(&[t.cy.user_id()]);
    eventually("cy reports the forgery", || problems(&t.d_cy).len() == 2);
    assert_eq!(problems(&t.d_cy)[1].1, TrustProblem::LogMismatch);
    cy.lock();
    assert_eq!(
        kind(t.cy.unlock_vault(entry.id.clone())),
        ErrorKind::MemberLogMismatch
    );
    // Neither entry was cached or pinned, and the truth still opens the vault.
    assert_eq!(log_of(&cy).len(), 3);
    assert!(t
        .cy
        .pins()
        .unwrap()
        .get(Uuid::from_u128(21))
        .unwrap()
        .is_none());
    lie.cut_log(&good[2]);
    t.cy.unlock_vault(entry.id).unwrap();
    assert_eq!(
        crate::server_members_tests::credential_names(&cy),
        ["db login", "root login"]
    );
}

#[test]
fn a_dropped_remove_is_caught_by_a_device_that_saw_it() {
    let t = trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let before = log_of(&t.ada_core);
    assert_eq!(before.len(), 3);

    // Ada removes cy and bob's device sees the removal.
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    eventually("bob saw the remove", || {
        log_of(&bob).last().map(|e| e.body().kind_name()) == Some("remove")
    });
    let seen = log_of(&bob);
    assert_eq!(seen.len(), 4);

    // The server now serves the log as it was before: cy is a member again.
    let lie = liar(&t);
    lie.cut_log(&before[2]);
    lie.poke(&[t.bob.user_id()]);
    eventually("bob reports the rollback", || {
        !problems(&t.d_bob).is_empty()
    });
    assert_eq!(
        problems(&t.d_bob),
        [(entry.id.clone(), TrustProblem::LogMismatch)]
    );
    bob.lock();
    assert_eq!(
        kind(t.bob.unlock_vault(entry.id)),
        ErrorKind::MemberLogMismatch
    );
    // What bob verified stays: the removal is still in his cache.
    assert_eq!(log_of(&bob), seen);
    assert_eq!(bob.state(), crate::VaultState::Locked);
}

#[test]
fn a_replaced_public_key_for_a_known_user_is_refused_in_users_and_in_the_log() {
    let t = trio();
    let lie = liar(&t);

    // /users: ada looked cy up, so her device pinned cy's key. The server
    // now serves another key for cy: the search says so and adding refuses.
    assert_eq!(
        t.m.search_users("cy".into()).unwrap()[0].trust,
        KeyTrust::New
    );
    let other = UserKeyPair::generate().public();
    lie.replace_user_keys(t.cy.user_id(), &other);
    assert_eq!(
        t.m.search_users("cy".into()).unwrap()[0].trust,
        KeyTrust::KeyChanged
    );
    let err =
        t.m.add(Trio::id(&t.cy), MemberRole::Viewer, all())
            .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::KeyChanged);
    assert!(err.to_string().contains("cy"), "{err}");
    assert_eq!(t.log_len(), 1, "nothing was signed");

    // The log: bob pinned ada's keys from her signed log, then set the vault
    // up afresh (no checkpoint). The server serves a log that says ada is
    // someone with another key: attaching refuses and names her.
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (entry, _bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    t.d_bob.registry.remove(entry.id.clone(), true).unwrap();
    let forged = test_vault(&UserKeyPair::generate(), t.ada.user_id(), lie.vault)
        .1
        .log;
    lie.replace_log(forged);
    let err = t.bob.attach_vault(t.entry.id.clone()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::KeyChanged);
    assert!(err.to_string().contains("ada"), "{err}");
    assert!(t.d_bob.registry.vaults().is_empty());
    // The warning is kept: bob's pin of ada is marked changed.
    let pin = t.bob.pins().unwrap().get(t.ada.user_id()).unwrap().unwrap();
    assert!(pin.changed.is_some());
}

#[test]
fn a_server_that_hides_the_rotation_a_signed_remove_needs_still_gets_one() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    // Rotations are paused: ada removes bob and nothing rotates yet.
    t.m.remove(t.bob.user_id().to_string()).unwrap();
    let lie = liar(&t);
    lie.clear_rotation_due();
    let vault = lie.vault;
    let listed = t
        .ada
        .call(|api, access| async move { api.members(&access, vault).await })
        .unwrap();
    assert!(!listed.rotation_due, "the server hides the rotation");
    assert!(listed.members.iter().all(|m| !m.admin_removed));

    // The signed log says bob was removed after the last rotation: the
    // banner shows, and ada's app rotates.
    assert!(t.info().rotation_due);
    t.ada.follow().pause_rotations(false);
    crate::server_rotation::rotate_in_background(&t.ada, &t.entry.id);
    crate::server_rotation_tests::wait_rotated(&t, 2);
    assert_eq!(
        log_of(&t.ada_core).last().map(|e| e.body().kind_name()),
        Some("rotate")
    );
}

#[test]
fn a_server_that_flags_a_live_rule_gets_only_that_rule_removed() {
    use halo_vault_log::{Role, Rule, Scope};
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let rule = Uuid::parse_str(
        &t.m.add_rule(
            "cn=eng,dc=x".into(),
            "eng".into(),
            MemberRole::Editor,
            all(),
        )
        .unwrap(),
    )
    .unwrap();
    let lie = liar(&t);
    let vault = lie.vault;
    // No administrator removed it, and the server also invents a rule.
    let invented = Rule {
        id: Uuid::new_v4(),
        group_dn: "cn=made-up,dc=x".into(),
        group_name: "made-up".into(),
        role: Role::Viewer,
        scope: Scope::All,
    };
    tamper(&t.h, move |conn| {
        halo_server::store::insert_rule(conn, vault, &invented, 1_700_000_100)?;
        halo_server::store::admin_remove_rule(conn, vault, invented.id, 1_700_000_101)?;
        halo_server::store::admin_remove_rule(conn, vault, rule, 1_700_000_101)?;
        Ok(())
    });
    let members_before = t.info().members; // also refreshes the cached log
    let before: Vec<&'static str> = log_of(&t.ada_core)
        .iter()
        .map(|e| e.body().kind_name())
        .collect();

    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    eventually("the manager was told", || {
        !t.d_ada.listener.rules_removed.lock().unwrap().is_empty()
    });
    assert_eq!(
        t.d_ada.listener.rules_removed.lock().unwrap()[0],
        (t.entry.id.clone(), vec!["eng".to_string()])
    );
    t.m.list().unwrap();
    let after: Vec<&'static str> = log_of(&t.ada_core)
        .iter()
        .map(|e| e.body().kind_name())
        .collect();
    assert_eq!(after[..before.len()], before[..]);
    assert_eq!(after[before.len()..], ["rule_remove"]);
    assert_eq!(t.info().members, members_before);
    assert!(t.m.rules().unwrap().is_empty());
    assert!(problems(&t.d_ada).is_empty());
}
