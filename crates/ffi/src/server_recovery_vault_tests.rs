//! A vault's admin recovery from its Managers' apps (spec 2026-11-11 §3.5,
//! §4.4, §4.5), against the in-process server: the escrow at creation,
//! turning recovery on at a Manager's open, the switch, the escrow in every
//! rotation, and moving to a replaced recovery key.

use std::time::Duration;

use halo_core_vault::{
    commit_cak, commit_vault_key, fingerprint, open_escrow_cak, open_escrow_vault_key,
    RecoverySeed, UserPublicKeys,
};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::store::recovery::{get_escrow, replace_key, EscrowRow};
use halo_vault_log::{replay, PublicKeys};
use uuid::Uuid;

use crate::server_members_tests::{all, kind, trio, Trio};
use crate::server_rotation_tests::wait_rotated;
use crate::server_testing::eventually;
use crate::server_trust_tests::{sql_err, tamper};
use crate::{ErrorKind, HaloCore, MemberRole, VaultRecovery, VaultRecoveryState};

fn public_of(seed: &RecoverySeed) -> PublicKeys {
    let p = seed.key_pair().public();
    PublicKeys {
        x25519: p.x25519,
        ed25519: p.ed25519,
    }
}

fn digits(keys: &PublicKeys) -> String {
    fingerprint(&UserPublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    })
    .display()
}

/// Ada (the trio's Manager) becomes a Recovery admin and sets up the
/// server's recovery key; returns its seed.
fn set_up(t: &Trio) -> RecoverySeed {
    t.h.admin(admin::change_recovery_admin(
        &t.h.server.state,
        &AuditActor::cli(),
        t.h.user.id,
        true,
    ))
    .unwrap();
    let code = t.ada.set_up_recovery().unwrap();
    t.ada.confirm_break_glass_code(code.clone()).unwrap();
    RecoverySeed::parse_break_glass_code(&code).unwrap()
}

fn vault_of(core: &HaloCore) -> Uuid {
    core.header_vault_id().unwrap()
}

fn kinds(core: &HaloCore) -> Vec<&'static str> {
    core.stored_trust()
        .unwrap()
        .log
        .iter()
        .map(|e| e.body().kind_name())
        .collect()
}

fn escrow(t: &Trio, vault: Uuid) -> Option<EscrowRow> {
    t.h.admin(
        t.h.server
            .state
            .db()
            .run(move |conn| get_escrow(conn, vault)),
    )
    .unwrap()
}

/// The server's escrow of `core`'s vault opens with `seed` to exactly the
/// keys `core` holds, and to the keys its verified log commits to.
fn assert_escrow_opens(t: &Trio, core: &HaloCore, seed: &RecoverySeed) {
    let vault = vault_of(core);
    let row = escrow(t, vault).expect("the vault has an escrow");
    let state = replay(vault, &core.stored_trust().unwrap().log).unwrap();
    assert_eq!(
        (row.key_id, row.cak_key_id),
        (state.key_id, state.cak_key_id)
    );
    let keys = seed.key_pair();
    let vk = open_escrow_vault_key(&keys, vault, &row.sealed_vk).unwrap();
    let cak = open_escrow_cak(&keys, vault, &row.sealed_cak).unwrap();
    assert_eq!(commit_vault_key(&vk, vault, row.key_id), state.vk_commit);
    assert_eq!(commit_cak(&cak, vault, row.cak_key_id), state.cak_commit);
    let held = core.server_keys().unwrap();
    assert_eq!(held.vk.as_bytes(), vk.as_bytes());
    assert_eq!(held.cak.unwrap().1.as_bytes(), cak.as_bytes());
}

fn on(fp: &PublicKeys) -> VaultRecovery {
    VaultRecovery {
        state: VaultRecoveryState::On,
        fingerprint: Some(digits(fp)),
    }
}

/// Ada locks and opens the vault again, as after a relaunch.
fn reopen(t: &Trio) {
    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
}

#[test]
fn a_vault_made_after_set_up_starts_recoverable_with_its_keys_escrowed() {
    let t = trio();
    let seed = set_up(&t);
    let entry = t.ada.create_vault("Later".into()).unwrap();
    let core = t.d_ada.registry.core(entry.id.clone()).unwrap();
    assert_eq!(kinds(&core), ["genesis", "recovery_on"]);
    let row = escrow(&t, vault_of(&core)).unwrap();
    assert_eq!((row.key_id, row.cak_key_id), (1, 2));
    assert_escrow_opens(&t, &core, &seed);
    let m = t.ada.vault_members(entry.id.clone()).unwrap();
    assert_eq!(m.recovery().unwrap(), on(&public_of(&seed)));
    // Not a vault that was switched on later: no notice.
    assert!(t.d_ada.listener.recovery_on.lock().unwrap().is_empty());
}

#[test]
fn a_vault_from_before_set_up_turns_recoverable_at_its_managers_open() {
    let t = trio();
    assert_eq!(
        t.m.recovery().unwrap(),
        VaultRecovery {
            state: VaultRecoveryState::NotSet,
            fingerprint: None,
        }
    );
    let seed = set_up(&t);
    // Nothing happens before the next open.
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::NotSet);

    reopen(&t);
    eventually("recovery turned on", || {
        t.m.recovery().unwrap() == on(&public_of(&seed))
    });
    eventually("the notice", || {
        *t.d_ada.listener.recovery_on.lock().unwrap() == [t.entry.id.clone()]
    });
    assert_eq!(kinds(&t.ada_core), ["genesis", "recovery_on"]);
    assert_escrow_opens(&t, &t.ada_core, &seed);

    // Once: the next open leaves it alone.
    reopen(&t);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(t.d_ada.listener.recovery_on.lock().unwrap().len(), 1);
    t.m.recovery().unwrap();
    assert_eq!(kinds(&t.ada_core), ["genesis", "recovery_on"]);
}

#[test]
fn turned_off_a_vault_is_never_turned_on_again_and_its_keys_rotate() {
    let t = trio();
    let seed = set_up(&t);
    t.m.set_recovery(true).unwrap();
    assert_eq!(t.m.recovery().unwrap(), on(&public_of(&seed)));
    // Switched by hand: no notice.
    assert!(t.d_ada.listener.recovery_on.lock().unwrap().is_empty());
    // Again: nothing to do.
    t.m.set_recovery(true).unwrap();

    t.m.set_recovery(false).unwrap();
    assert_eq!(
        t.m.recovery().unwrap(),
        VaultRecovery {
            state: VaultRecoveryState::Off,
            fingerprint: None,
        }
    );
    assert_eq!(
        kinds(&t.ada_core),
        ["genesis", "recovery_on", "recovery_off"]
    );
    assert!(escrow(&t, vault_of(&t.ada_core)).is_none());
    // A holder may have kept the old keys: they must not open anything new.
    assert!(t.info().rotation_due);

    // Rotations are paused: the open adds no `recovery_on`.
    reopen(&t);
    std::thread::sleep(Duration::from_millis(400));
    t.m.recovery().unwrap();
    assert_eq!(
        kinds(&t.ada_core),
        ["genesis", "recovery_on", "recovery_off"]
    );
    assert!(t.d_ada.listener.recovery_on.lock().unwrap().is_empty());

    // Rotated without an escrow (the server refuses one now).
    t.ada.follow().pause_rotations(false);
    reopen(&t);
    wait_rotated(&t, 2);
    assert!(escrow(&t, vault_of(&t.ada_core)).is_none());
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::Off);
}

#[test]
fn a_rotation_of_a_recoverable_vault_escrows_its_new_keys() {
    let t = trio();
    t.ada.follow().pause_rotations(false);
    let seed = set_up(&t);
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    t.m.remove(t.bob.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);
    let row = escrow(&t, vault_of(&t.ada_core)).unwrap();
    assert_eq!((row.key_id, row.cak_key_id), (2, 3));
    assert_escrow_opens(&t, &t.ada_core, &seed);
}

#[test]
fn a_successor_key_moves_the_vault_at_a_managers_open() {
    let t = trio();
    let old = set_up(&t);
    t.m.set_recovery(true).unwrap();
    // Bob, a Manager, pins the first key; ada then replaces it.
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    assert!(!t.bob.recovery_status().unwrap().key_changed);
    let code = t.ada.replace_recovery_key().unwrap();
    t.ada.confirm_break_glass_code(code.clone()).unwrap();
    let new = RecoverySeed::parse_break_glass_code(&code).unwrap();
    assert_eq!(t.m.recovery().unwrap(), on(&public_of(&old)));

    // Bob's pin follows the signed successor; his open moves the vault.
    bob_core.lock();
    t.bob.unlock_vault(bob_entry.id.clone()).unwrap();
    let bob_m = t.bob.vault_members(bob_entry.id.clone()).unwrap();
    eventually("the vault moved to the new key", || {
        bob_m.recovery().unwrap() == on(&public_of(&new))
    });
    assert_eq!(
        kinds(&bob_core),
        ["genesis", "recovery_on", "add", "recovery_on"]
    );
    assert_escrow_opens(&t, &bob_core, &new);
    // A move, not a vault turned on, and no key to confirm.
    assert!(t.d_bob.listener.recovery_on.lock().unwrap().is_empty());
    assert!(t
        .d_bob
        .listener
        .recovery_key_changed
        .lock()
        .unwrap()
        .is_empty());
}

#[test]
fn a_key_without_a_successor_waits_for_a_manager_to_trust_it() {
    let t = trio();
    let old = set_up(&t);
    t.m.set_recovery(true).unwrap();
    // The server now claims key C, with no statement signed by the first.
    let c_seed = RecoverySeed::generate();
    let c = public_of(&c_seed);
    let by = t.h.user.id;
    tamper(&t.h, move |conn| {
        replace_key(conn, &c, b"not a statement", by, 1).map(|_| ())
    });

    reopen(&t);
    eventually("the key change is reported", || {
        *t.d_ada.listener.recovery_key_changed.lock().unwrap() == [(t.entry.id.clone(), digits(&c))]
    });
    // The vault stays on its old key, and so does the pin.
    assert_eq!(t.m.recovery().unwrap(), on(&public_of(&old)));
    assert_eq!(
        t.ada.pins().unwrap().recovery_pin().unwrap(),
        Some(public_of(&old))
    );
    assert_eq!(kind(t.m.set_recovery(true)), ErrorKind::RecoveryKeyChanged);

    // A Viewer can't confirm it for the vault.
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    let cy_m = t.cy.vault_members(cy_entry.id).unwrap();
    assert_eq!(
        kind(cy_m.trust_new_recovery_key(digits(&c))),
        ErrorKind::NotAllowed
    );
    // Only the key compared: another fingerprint is refused.
    assert_eq!(
        kind(t.m.trust_new_recovery_key(digits(&public_of(&old)))),
        ErrorKind::RecoveryKeyChanged
    );
    assert_eq!(
        t.ada.pins().unwrap().recovery_pin().unwrap(),
        Some(public_of(&old))
    );

    t.m.trust_new_recovery_key(digits(&c)).unwrap();
    assert_eq!(t.ada.pins().unwrap().recovery_pin().unwrap(), Some(c));
    assert_eq!(t.m.recovery().unwrap(), on(&c));
    assert_escrow_opens(&t, &t.ada_core, &c_seed);
    // Members accept the key the Manager signed.
    assert_eq!(cy_m.recovery().unwrap(), on(&c));
}

#[test]
fn only_a_manager_switches_recovery_and_only_with_a_key() {
    let t = trio();
    assert_eq!(kind(t.m.set_recovery(true)), ErrorKind::RecoveryNotSetUp);
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (bob_entry, _) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let bob_m = t.bob.vault_members(bob_entry.id).unwrap();
    let seed = set_up(&t);
    assert_eq!(kind(bob_m.set_recovery(true)), ErrorKind::NotAllowed);
    t.m.set_recovery(true).unwrap();
    assert_eq!(kind(bob_m.set_recovery(false)), ErrorKind::NotAllowed);
    // Every member sees the switch and the key's fingerprint.
    assert_eq!(bob_m.recovery().unwrap(), on(&public_of(&seed)));
    // And a member's device pins the key a Manager signed into the log.
    assert_eq!(
        t.bob.pins().unwrap().recovery_pin().unwrap(),
        Some(public_of(&seed))
    );
}

/// The server swaps its key again between the notice and Trust New Key: the
/// Manager compared the other one, so nothing is pinned or sealed.
#[test]
fn trusting_a_new_key_is_bound_to_the_fingerprint_compared() {
    let t = trio();
    let old = set_up(&t);
    t.m.set_recovery(true).unwrap();
    let by = t.h.user.id;
    let c = public_of(&RecoverySeed::generate());
    tamper(&t.h, move |conn| {
        replace_key(conn, &c, b"not a statement", by, 1).map(|_| ())
    });
    reopen(&t);
    eventually("the key change is reported", || {
        *t.d_ada.listener.recovery_key_changed.lock().unwrap() == [(t.entry.id.clone(), digits(&c))]
    });
    let d = public_of(&RecoverySeed::generate());
    tamper(&t.h, move |conn| {
        replace_key(conn, &d, b"not a statement", by, 2).map(|_| ())
    });
    let vault = vault_of(&t.ada_core);
    let before = escrow(&t, vault).unwrap().sealed_vk;

    let refused = t.m.trust_new_recovery_key(digits(&c)).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::RecoveryKeyChanged);
    assert!(refused.to_string().contains(&digits(&d)), "{refused}");
    assert_eq!(
        t.ada.pins().unwrap().recovery_pin().unwrap(),
        Some(public_of(&old))
    );
    assert_eq!(t.m.recovery().unwrap(), on(&public_of(&old)));
    assert_eq!(kinds(&t.ada_core), ["genesis", "recovery_on"]);
    assert_eq!(escrow(&t, vault).unwrap().sealed_vk, before);
}

/// A vault never moves back: bob's pin is the first key P, the vault moved on
/// to its successor S2, and the server then serves P again with no chain.
#[test]
fn a_vault_is_never_moved_back_to_an_older_key() {
    let t = trio();
    let p = set_up(&t);
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    assert_eq!(
        t.bob.pins().unwrap().recovery_pin().unwrap(),
        Some(public_of(&p))
    );
    let code = t.ada.replace_recovery_key().unwrap();
    t.ada.confirm_break_glass_code(code.clone()).unwrap();
    let s2 = public_of(&RecoverySeed::parse_break_glass_code(&code).unwrap());
    reopen(&t);
    eventually("the vault moved to S2", || {
        t.m.recovery().unwrap() == on(&s2)
    });

    // The server rolls back to P and drops the successor statement.
    tamper(&t.h, |conn| {
        conn.execute(
            "UPDATE recovery_keys SET replaced_at = CASE
               WHEN id = (SELECT MIN(id) FROM recovery_keys) THEN NULL ELSE 1 END,
               successor_statement = NULL",
            [],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let before = kinds(&t.ada_core).len();
    bob_core.lock();
    t.bob.unlock_vault(bob_entry.id.clone()).unwrap();
    eventually("the key change is reported", || {
        *t.d_bob.listener.recovery_key_changed.lock().unwrap()
            == [(bob_entry.id.clone(), digits(&public_of(&p)))]
    });
    let bob_m = t.bob.vault_members(bob_entry.id.clone()).unwrap();
    assert_eq!(bob_m.recovery().unwrap(), on(&s2));
    assert_eq!(kinds(&bob_core).len(), before);
    assert_eq!(
        kind(bob_m.set_recovery(true)),
        ErrorKind::RecoveryKeyChanged
    );
    assert_eq!(bob_m.recovery().unwrap(), on(&s2));

    // A device with no pin doesn't pin the older key the server serves: it
    // pins the key the verified log names.
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    assert_eq!(t.cy.pins().unwrap().recovery_pin().unwrap(), None);
    t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    assert_eq!(t.cy.pins().unwrap().recovery_pin().unwrap(), Some(s2));
}

#[test]
fn turning_off_a_vault_that_was_never_on_is_refused() {
    let t = trio();
    set_up(&t);
    let refused = t.m.set_recovery(false).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Invalid);
    assert!(refused.to_string().contains("never turned on"), "{refused}");
    t.m.set_recovery(true).unwrap();
    t.m.set_recovery(false).unwrap();
    // Off already: nothing to do.
    t.m.set_recovery(false).unwrap();
    assert_eq!(
        kinds(&t.ada_core),
        ["genesis", "recovery_on", "recovery_off"]
    );
}

/// The `recovery_on` after `POST /vaults` fails: the vault is made and
/// usable without recovery, and its Manager's next open turns it on.
#[test]
fn a_vault_whose_escrow_failed_at_creation_is_turned_on_at_its_next_open() {
    let t = trio();
    let seed = set_up(&t);
    tamper(&t.h, |conn| {
        conn.execute_batch(
            "CREATE TRIGGER no_escrow BEFORE INSERT ON vault_escrow
             BEGIN SELECT RAISE(ABORT, 'no escrow today'); END",
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let entry = t.ada.create_vault("Later".into()).unwrap();
    let core = t.d_ada.registry.core(entry.id.clone()).unwrap();
    assert_eq!(kinds(&core), ["genesis"]);
    crate::server_members_tests::add_credential(&core, "made anyway");
    let m = t.ada.vault_members(entry.id.clone()).unwrap();
    assert_eq!(m.recovery().unwrap().state, VaultRecoveryState::NotSet);
    assert!(escrow(&t, vault_of(&core)).is_none());

    tamper(&t.h, |conn| {
        conn.execute_batch("DROP TRIGGER no_escrow")
            .map_err(sql_err)?;
        Ok(())
    });
    core.lock();
    t.ada.unlock_vault(entry.id.clone()).unwrap();
    eventually("recovery turned on", || {
        m.recovery().unwrap() == on(&public_of(&seed))
    });
    eventually("the notice", || {
        *t.d_ada.listener.recovery_on.lock().unwrap() == [entry.id.clone()]
    });
    assert_escrow_opens(&t, &core, &seed);
}

/// A device with no recovery pin pins the server's key, not the (older) one
/// a vault's log names.
#[test]
fn a_member_without_a_pin_pins_the_servers_key_before_the_logs() {
    let t = trio();
    let a = set_up(&t);
    t.m.set_recovery(true).unwrap();
    let code = t.ada.replace_recovery_key().unwrap();
    t.ada.confirm_break_glass_code(code.clone()).unwrap();
    let b = public_of(&RecoverySeed::parse_break_glass_code(&code).unwrap());
    // The vault is still on A (no Manager opened it since).
    assert_eq!(t.m.recovery().unwrap(), on(&public_of(&a)));

    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    assert_eq!(t.cy.pins().unwrap().recovery_pin().unwrap(), None);
    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    assert_eq!(t.cy.pins().unwrap().recovery_pin().unwrap(), Some(b));
    let cy_m = t.cy.vault_members(cy_entry.id).unwrap();
    assert_eq!(cy_m.recovery().unwrap(), on(&public_of(&a)));
}

#[test]
fn the_recovery_switch_reads_offline_from_the_verified_log() {
    let mut t = trio();
    let seed = set_up(&t);
    t.m.set_recovery(true).unwrap();
    t.h.rt.block_on(t.h.server.pause());
    assert_eq!(t.m.recovery().unwrap(), on(&public_of(&seed)));
    t.h.rt.block_on(t.h.server.resume());
}

/// Makes the `n`th key the server ever had (0-based) its current one again,
/// keeping every successor statement.
fn serve_key(t: &Trio, n: i64) {
    tamper(&t.h, move |conn| {
        conn.execute(
            "UPDATE recovery_keys SET replaced_at = CASE
               WHEN id = (SELECT id FROM recovery_keys ORDER BY id LIMIT 1 OFFSET ?1)
               THEN NULL ELSE 1 END",
            [n],
        )
        .map_err(sql_err)?;
        Ok(())
    });
}

/// Ada replaces the recovery key; returns the new one.
fn replace(t: &Trio) -> PublicKeys {
    let code = t.ada.replace_recovery_key().unwrap();
    t.ada.confirm_break_glass_code(code.clone()).unwrap();
    public_of(&RecoverySeed::parse_break_glass_code(&code).unwrap())
}

/// The chain goes L → S → T but the server serves S: S was replaced, so the
/// vault on L doesn't move to it.
#[test]
fn a_vault_moves_only_to_the_end_of_the_successor_chain() {
    let t = trio();
    let l = public_of(&set_up(&t));
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let s = replace(&t);
    replace(&t);
    serve_key(&t, 1);
    let before = kinds(&bob_core).len();

    bob_core.lock();
    t.bob.unlock_vault(bob_entry.id.clone()).unwrap();
    eventually("the key change is reported", || {
        *t.d_bob.listener.recovery_key_changed.lock().unwrap()
            == [(bob_entry.id.clone(), digits(&s))]
    });
    let bob_m = t.bob.vault_members(bob_entry.id.clone()).unwrap();
    assert_eq!(bob_m.recovery().unwrap(), on(&l));
    assert_eq!(kinds(&bob_core).len(), before);
    assert_eq!(t.bob.pins().unwrap().recovery_pin().unwrap(), Some(l));
    assert_eq!(
        kind(bob_m.set_recovery(true)),
        ErrorKind::RecoveryKeyChanged
    );
    assert_eq!(bob_m.recovery().unwrap(), on(&l));
}

/// The vault is on L (P → L → T), the server serves P again: no path moves
/// the vault back; the pins that are behind the vault's key move up to it.
#[test]
fn a_vault_on_a_newer_key_than_the_servers_moves_only_the_pins() {
    let t = trio();
    let p = public_of(&set_up(&t));
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    assert_eq!(t.bob.pins().unwrap().recovery_pin().unwrap(), Some(p));
    let l = replace(&t);
    reopen(&t);
    eventually("the vault moved to L", || t.m.recovery().unwrap() == on(&l));
    replace(&t);
    serve_key(&t, 0);
    let before = kinds(&t.ada_core).len();

    // Bob's open: his pin moves up to the vault's key, nothing is written.
    bob_core.lock();
    t.bob.unlock_vault(bob_entry.id.clone()).unwrap();
    eventually("bob's pin moved up", || {
        t.bob.pins().unwrap().recovery_pin().unwrap() == Some(l)
    });
    let bob_m = t.bob.vault_members(bob_entry.id.clone()).unwrap();
    assert_eq!(bob_m.recovery().unwrap(), on(&l));
    assert_eq!(kinds(&bob_core).len(), before);

    // The switch does the same.
    t.bob.pins().unwrap().move_recovery_pin(&p).unwrap();
    bob_m.set_recovery(true).unwrap();
    assert_eq!(t.bob.pins().unwrap().recovery_pin().unwrap(), Some(l));
    assert_eq!(bob_m.recovery().unwrap(), on(&l));
    assert_eq!(kinds(&bob_core).len(), before);

    // Trusting P (whose fingerprint the server shows) doesn't move the
    // vault back either: ada's pin goes to the vault's key.
    t.m.trust_new_recovery_key(digits(&p)).unwrap();
    assert_eq!(t.ada.pins().unwrap().recovery_pin().unwrap(), Some(l));
    assert_eq!(t.m.recovery().unwrap(), on(&l));
    assert_eq!(kinds(&t.ada_core).len(), before);
    assert!(t
        .d_bob
        .listener
        .recovery_key_changed
        .lock()
        .unwrap()
        .is_empty());
}
