//! A server that lies about recovery (spec 2026-11-11 §8), for the lies the
//! per-module tests leave out: a forged `key_reset` seen outside a re-add,
//! a recovery key swapped without a successor under a vault that was never
//! on, a reset member's keys swapped after the approval, and recovery
//! material for a vault its log turned off. Lies are SQL edits through
//! [`tamper`].

use std::sync::Arc;
use std::time::Duration;

use halo_core_vault::{RecoverySeed, UserKeyPair};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::store::recovery::{get_escrow, put_escrow, replace_key};
use halo_vault_log::{PublicKeys, SignedKeyReset};
use uuid::Uuid;

use crate::server_members_tests::{all, kind, trio, Trio};
use crate::server_testing::{eventually, Device};
use crate::server_trust_tests::{sql_err, tamper};
use crate::{ErrorKind, HaloCore, KeyTrust, MemberRole, ServerAccount, VaultRecoveryState};

fn public_of(seed: &RecoverySeed) -> PublicKeys {
    let p = seed.key_pair().public();
    PublicKeys {
        x25519: p.x25519,
        ed25519: p.ed25519,
    }
}

fn log_keys(keys: &UserKeyPair) -> PublicKeys {
    let p = keys.public();
    PublicKeys {
        x25519: p.x25519,
        ed25519: p.ed25519,
    }
}

/// Ada becomes a Recovery admin and sets up the server's recovery key.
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

/// bob asks for recovery on a new device.
fn bob_asks(t: &Trio, device: &Device) -> Arc<ServerAccount> {
    let bob = t.h.sign_in_as(&t.bob_user, device).account;
    bob.follow().pause_rotations(true);
    bob.request_recovery("new passphrase".into()).unwrap();
    bob
}

/// Ada approves bob's request; the approval's own result.
fn ada_approves(t: &Trio) -> Result<(), crate::HaloError> {
    let view = t
        .ada
        .recovery_requests()
        .unwrap()
        .into_iter()
        .find(|r| r.username == "bob")
        .expect("the request is listed");
    t.ada.approve_recovery_request(view.id)
}

/// The server serves `keys` as bob's.
fn swap_bobs_keys(t: &Trio, keys: PublicKeys) {
    let bob_id = t.bob_user.id;
    tamper(&t.h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
            rusqlite::params![keys.x25519.to_vec(), keys.ed25519.to_vec(), bob_id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
}

/// The server's `key_reset` for bob, re-signed by another key.
#[test]
fn a_forged_key_reset_moves_no_pin_and_is_never_re_added() {
    let t = trio();
    set_up(&t);
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    t.m.set_recovery(false).unwrap();
    let old = log_keys(&t.bob.keys_copy().unwrap());
    // cy's device sees only what she asks for below.
    t.cy.stop_sync_for_tests();

    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&t, &d_new);
    ada_approves(&t).unwrap();
    eventually("bob's new keys adopted", || {
        bob_new.info().key_pair_unlocked
    });
    let bob_id = t.bob_user.id;
    let genuine: Vec<u8> =
        t.h.admin(
            t.h.server
                .state
                .db()
                .run(move |conn| halo_server::store::key_reset_statement(conn, bob_id)),
        )
        .unwrap()
        .unwrap();
    let mut forged = SignedKeyReset::from_bytes(&genuine).unwrap().statement;
    forged.time += 1;
    let other = RecoverySeed::generate().key_pair();
    let bytes = forged
        .into_signed(other.sign(&forged.signing_message()))
        .to_bytes();
    tamper(&t.h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET key_reset_statement = ?1 WHERE user_id = ?2",
            rusqlite::params![bytes, bob_id],
        )
        .map_err(sql_err)?;
        Ok(())
    });

    // cy looks bob up: his keys changed, and her pin stays on the old ones.
    let cy_m = t.cy.vault_members(cy_entry.id).unwrap();
    let found = cy_m.search_users("bob".into()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].trust, KeyTrust::KeyChanged);
    let pin = t.cy.pins().unwrap().get(t.bob.user_id()).unwrap().unwrap();
    assert_eq!(pin.x25519.as_bytes(), old.x25519);
    assert!(pin.keys_reset_at.is_none());
    assert!(pin.changed.is_some());

    // ada's re-add checks the reset against her recovery pin.
    let before = t.log_len();
    t.m.pending_recovers().unwrap();
    let refused = t.m.readd(Trio::id(&t.bob)).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::KeysMismatch, "{refused}");
    // Refused by the signed reset, not for want of the server's keys.
    assert!(!refused.to_string().contains("couldn't check"), "{refused}");
    assert_eq!(t.log_len(), before);
}

/// A vault from before set-up (never on): the server then replaces its key
/// with one the device's pinned key never signed a successor for.
#[test]
fn a_key_without_a_successor_never_turns_an_existing_vault_on() {
    let t = trio();
    let a = public_of(&set_up(&t));
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::NotSet);
    let c = public_of(&RecoverySeed::generate());
    let by = t.h.user.id;
    tamper(&t.h, move |conn| {
        replace_key(conn, &c, b"not a statement", by, 1).map(|_| ())
    });

    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    eventually("the key change is reported", || {
        !t.d_ada
            .listener
            .recovery_key_changed
            .lock()
            .unwrap()
            .is_empty()
    });
    std::thread::sleep(Duration::from_millis(400));
    let reported = t
        .d_ada
        .listener
        .recovery_key_changed
        .lock()
        .unwrap()
        .clone();
    assert!(
        reported.iter().all(|(entry, _)| *entry == t.entry.id),
        "{reported:?}"
    );
    assert_eq!(kinds(&t.ada_core), ["genesis"]);
    assert!(t.d_ada.listener.recovery_on.lock().unwrap().is_empty());
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::NotSet);
    assert_eq!(t.ada.pins().unwrap().recovery_pin().unwrap(), Some(a));
    let vault = vault_of(&t.ada_core);
    let escrow =
        t.h.admin(
            t.h.server
                .state
                .db()
                .run(move |conn| get_escrow(conn, vault)),
        )
        .unwrap();
    assert!(escrow.is_none());
    // Turning it on by hand is refused the same way.
    assert_eq!(kind(t.m.set_recovery(true)), ErrorKind::RecoveryKeyChanged);
    assert_eq!(kinds(&t.ada_core), ["genesis"]);
}

/// bob is in "Team" (recovery turned off) and "Ops" (recoverable). After
/// ada approved his reset, the server serves other keys for him than the
/// ones the signed reset names.
#[test]
fn keys_swapped_after_the_approval_are_neither_re_granted_nor_re_added() {
    let t = trio();
    set_up(&t);
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.m.set_recovery(false).unwrap();
    let ops = t.ada.create_vault("Ops".into()).unwrap();
    let ops_core = t.d_ada.registry.core(ops.id.clone()).unwrap();
    let ops_m = t.ada.vault_members(ops.id.clone()).unwrap();
    assert_eq!(ops_m.recovery().unwrap().state, VaultRecoveryState::On);
    ops_m.search_users("bob".into()).unwrap();
    ops_m
        .add(Trio::id(&t.bob), MemberRole::Viewer, all())
        .unwrap();
    let ops_len = ops_m.refresh().unwrap().log.len();
    let team_len = t.log_len();

    t.ada.follow().holders.pause(true);
    let d_new = Device::new("Bob's new Mac");
    let _bob_new = bob_asks(&t, &d_new);
    ada_approves(&t).unwrap();
    swap_bobs_keys(&t, log_keys(&UserKeyPair::generate()));

    // A holder's pass (ada on another device) refuses Ops: the keys the
    // server holds aren't the ones the reset names.
    let d_other = Device::new("Ada's iPad");
    let ada_other = t.h.sign_in_as(&t.h.user, &d_other).account;
    ada_other.follow().pause_rotations(true);
    ada_other.unlock_key_pair("pw".into()).unwrap();
    eventually("the refusal reported", || {
        !d_other.listener.regrant_refused.lock().unwrap().is_empty()
    });
    let refused = d_other.listener.regrant_refused.lock().unwrap().clone();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].0, vault_of(&ops_core).to_string());
    assert!(refused[0].1.contains("names other keys"), "{refused:?}");
    let fresh = ops_m.refresh().unwrap();
    assert_eq!(fresh.log.len(), ops_len);

    // Team waits for a Manager; the re-add refuses the same lie.
    let pending = t.m.pending_recovers().unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    let refused = t.m.readd(Trio::id(&t.bob)).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::KeysMismatch, "{refused}");
    // Refused by the signed reset, not for want of the server's keys.
    assert!(!refused.to_string().contains("couldn't check"), "{refused}");
    assert_eq!(t.log_len(), team_len);
}

/// The server keeps (or restores) an escrow and calls the vault recoverable
/// after a Manager signed `recovery_off`.
#[test]
fn material_for_a_vault_whose_log_turned_recovery_off_is_refused() {
    let t = trio();
    set_up(&t);
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    let vault = vault_of(&t.ada_core);
    let kept =
        t.h.admin(
            t.h.server
                .state
                .db()
                .run(move |conn| get_escrow(conn, vault)),
        )
        .unwrap()
        .expect("an escrow while on");
    t.m.set_recovery(false).unwrap();
    let before = t.log_len();

    let d_new = Device::new("Bob's new Mac");
    let _bob_new = bob_asks(&t, &d_new);
    tamper(&t.h, move |conn| {
        conn.execute(
            "UPDATE vaults SET recovery = 'on' WHERE id = ?1",
            rusqlite::params![vault],
        )
        .map_err(sql_err)?;
        put_escrow(conn, vault, &kept)
    });
    let refused = ada_approves(&t).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::RecoveryKeyChanged, "{refused}");
    assert!(refused.to_string().contains("approved"), "{refused}");
    assert_eq!(t.m.refresh().unwrap().log.len(), before);
    assert_eq!(
        kinds(&t.ada_core).last(),
        Some(&"recovery_off"),
        "nothing was signed after the switch"
    );
}
