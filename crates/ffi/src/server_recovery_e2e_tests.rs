//! Recovery end to end against the in-process server (spec 2026-11-11),
//! for what the per-module tests leave out: a sole Manager's vault that
//! comes back through its escrow and rotates away from the lost keys, a
//! recovery-off vault whose recovered Manager another Manager re-adds, an
//! existing vault turned on at its Manager's open and then off, and an
//! approval from a break-glass session by someone who isn't a holder.

use std::sync::Arc;
use std::time::Duration;

use halo_core_vault::{open_escrow_vault_key, open_vault_key, RecoverySeed};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::store::recovery::{get_escrow, EscrowRow};
use halo_server::testing::TestUser;
use halo_server_api::RecordOut;
use halo_vault_log::{EntryBody, RECOVERY_SIGNER};
use uuid::Uuid;

use crate::server_members::RotationReason;
use crate::server_members_tests::{add_credential, all, credential_names, kind, trio, Trio};
use crate::server_rotation_tests::{keys_held, live_records, readable_with, wait_rotated};
use crate::server_testing::{eventually, Device, Harness};
use crate::{
    ErrorKind, HaloCore, KeyTrust, MemberRole, RecoveryRole, RequestVaultState, ServerAccount,
    VaultRecoveryState,
};

const PASSPHRASE: &str = "correct horse";

fn flag(h: &Harness, user: &TestUser) {
    h.admin(admin::change_recovery_admin(
        &h.server.state,
        &AuditActor::cli(),
        user.id,
        true,
    ))
    .unwrap();
}

/// `user` (flagged) sets up the server's recovery key; returns its code.
fn sets_up(h: &Harness, user: &TestUser, account: &ServerAccount) -> String {
    flag(h, user);
    let code = account.set_up_recovery().unwrap();
    account.confirm_break_glass_code(code.clone()).unwrap();
    code
}

fn escrow(h: &Harness, vault: Uuid) -> Option<EscrowRow> {
    h.admin(h.server.state.db().run(move |conn| get_escrow(conn, vault)))
        .unwrap()
}

fn records(account: &ServerAccount, vault: Uuid) -> Vec<RecordOut> {
    account
        .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
        .unwrap()
        .records
}

fn kinds(core: &HaloCore) -> Vec<&'static str> {
    core.stored_trust()
        .unwrap()
        .log
        .iter()
        .map(|e| e.body().kind_name())
        .collect()
}

/// `user` asks for recovery on `device` with a new passphrase.
fn asks(h: &Harness, user: &TestUser, device: &Device) -> Arc<ServerAccount> {
    let account = h.sign_in_as(user, device).account;
    account.follow().pause_rotations(true);
    account.request_recovery("new passphrase".into()).unwrap();
    account
}

/// The holder (or break-glass session) `by` approves `username`'s request.
fn approves(by: &ServerAccount, username: &str) {
    let view = by
        .recovery_requests()
        .unwrap()
        .into_iter()
        .find(|r| r.username == username)
        .expect("the request is listed");
    by.approve_recovery_request(view.id).unwrap();
}

#[test]
fn a_sole_managers_vault_comes_back_through_escrow_and_rotates_away_from_the_lost_keys() {
    let h = Harness::new();
    let d_ada = Device::new("Mac");
    let ada = h.sign_in_as(&h.user, &d_ada).account;
    ada.setup_key_pair(PASSPHRASE.into()).unwrap();
    ada.follow().pause_rotations(true);
    let seed = RecoverySeed::parse_break_glass_code(&sets_up(&h, &h.user, &ada)).unwrap();

    // bob's own vault, made after set-up: recoverable from the start.
    let bob_user = h.add_user("bob");
    let d_bob = Device::new("Bob's Mac");
    let bob = h.sign_in_as(&bob_user, &d_bob).account;
    bob.setup_key_pair("bob's pw".into()).unwrap();
    bob.follow().pause_rotations(true);
    let entry = bob.create_vault("Bob's".into()).unwrap();
    let core = d_bob.registry.core(entry.id.clone()).unwrap();
    let secret = add_credential(&core, "bob secret");
    let vault = core.header_vault_id().unwrap();
    assert_eq!(
        bob.vault_members(entry.id.clone())
            .unwrap()
            .recovery()
            .unwrap()
            .state,
        VaultRecoveryState::On
    );
    eventually("the credential reached the server", || {
        core.clone().sync().status().unwrap().pending == 0
    });
    // What the lost device held: its key pair, and the vault's keys.
    let lost_pair = bob.keys_copy().unwrap();
    let lost_keys = keys_held(&core, &[&secret]);
    assert_eq!(lost_keys.key_id, 1);

    let d_new = Device::new("Bob's new Mac");
    let bob_new = asks(&h, &bob_user, &d_new);
    approves(&ada, "bob");
    eventually("bob's new keys adopted", || {
        bob_new.info().key_pair_unlocked
    });
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.vaults.len(), 1);
    assert_eq!(status.vaults[0].state, RequestVaultState::Recovered);

    let own = bob_new.attach_vault(vault.to_string()).unwrap();
    let own_core = d_new.registry.core(own.id.clone()).unwrap();
    eventually("bob's credential", || {
        credential_names(&own_core) == ["bob secret"]
    });
    let own_m = bob_new.vault_members(own.id.clone()).unwrap();
    let info = own_m.list().unwrap();
    assert!(info.rotation_due);
    assert_eq!(info.members.len(), 1);
    assert_eq!(info.members[0].role, MemberRole::Manager);
    assert_eq!(
        kinds(&own_core),
        ["genesis", "recovery_on", "recover"],
        "the recovery signer re-granted him"
    );

    // His own device rotates the vault at its next open.
    bob_new.follow().pause_rotations(false);
    own_core.lock();
    bob_new.unlock_vault(own.id.clone()).unwrap();
    eventually("the rotation ended", || {
        bob_new.vault_summary(vault).unwrap().grant.key_id == 2
            && !own_m.list().unwrap().rotation_due
            && !bob_new.follow().is_rotating(vault)
    });
    assert_eq!(
        kinds(&own_core),
        ["genesis", "recovery_on", "recover", "rotate"]
    );

    // The lost key pair opens neither the new grant nor the new escrow...
    let grant = bob_new.vault_summary(vault).unwrap().grant;
    assert!(open_vault_key(&lost_pair, vault, bob_user.id, grant.wrapped_vk.as_bytes()).is_err());
    let new_pair = bob_new.keys_copy().unwrap();
    let vk = open_vault_key(&new_pair, vault, bob_user.id, grant.wrapped_vk.as_bytes()).unwrap();
    assert_ne!(vk.as_bytes(), lost_keys.vk.as_bytes());
    let row = escrow(&h, vault).expect("the rotation escrowed its keys");
    assert_eq!(row.key_id, 2);
    assert!(open_escrow_vault_key(&lost_pair, vault, &row.sealed_vk).is_err());
    let escrowed = open_escrow_vault_key(&seed.key_pair(), vault, &row.sealed_vk).unwrap();
    assert_eq!(escrowed.as_bytes(), vk.as_bytes());

    // ...and the vault keys the lost device held read nothing on the server.
    let after = records(&bob_new, vault);
    assert!(live_records(&after) > 0);
    assert_eq!(readable_with(&lost_keys, &after), 0);
    let now = keys_held(&own_core, &[&secret]);
    assert_eq!(now.key_id, 2);
    assert_eq!(readable_with(&now, &after), live_records(&after));
}

#[test]
fn a_recovery_off_vault_re_adds_its_recovered_manager_after_the_prompt() {
    let t = trio();
    sets_up(&t.h, &t.h.user, &t.ada);
    t.m.set_recovery(true).unwrap();
    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
    t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    t.bob.follow().pause_rotations(true);
    t.m.set_recovery(false).unwrap();
    // The keys left with the recovery copy rotate first.
    t.m.rotate_vault(RotationReason::RecoveryOff).unwrap();
    assert!(!t.info().rotation_due);
    let before = t.log_len();

    let d_new = Device::new("Bob's new Mac");
    let bob_new = asks(&t.h, &t.bob_user, &d_new);
    approves(&t.ada, "bob");
    eventually("bob's new keys adopted", || {
        bob_new.info().key_pair_unlocked
    });
    // Not recoverable: the holder's pass left it to a Manager, who is told.
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.vaults.len(), 1);
    assert_ne!(status.vaults[0].state, RequestVaultState::Recovered);
    eventually("ada told", || {
        t.d_ada
            .listener
            .pending_recovers
            .lock()
            .unwrap()
            .contains(&t.entry.id)
    });
    assert_eq!(t.log_len(), before);

    let new_keys = bob_new.keys_copy().unwrap();
    let pending = t.m.pending_recovers().unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].username, "bob");
    assert_eq!(pending[0].approved_by.as_deref(), Some("ada"));
    assert_eq!(
        pending[0].fingerprint,
        halo_core_vault::fingerprint(&new_keys.public()).display()
    );
    t.m.readd(Trio::id(&t.bob)).unwrap();
    assert!(t.m.pending_recovers().unwrap().is_empty());
    let log = t.ada_core.stored_trust().unwrap().log;
    assert_eq!(log.len(), before + 1);
    assert_eq!(log.last().unwrap().signer(), t.ada.user_id());
    assert!(matches!(
        log.last().unwrap().body(),
        EntryBody::Recover { .. }
    ));
    let row = t.member(&t.bob).unwrap();
    assert_eq!(row.role, MemberRole::Manager);
    assert!(
        matches!(row.trust, KeyTrust::KeysReset { .. }),
        "{:?}",
        row.trust
    );
    assert!(t.info().rotation_due);
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::Off);

    // bob is back as a Manager on the new device, and can't re-add himself.
    let (bob_entry, _) = t.attach(&bob_new, &d_new, &["db login", "root login"]);
    let bob_m = bob_new.vault_members(bob_entry.id).unwrap();
    assert_eq!(bob_m.list().unwrap().members.len(), 2);
    assert_eq!(kind(bob_m.readd(Trio::id(&t.bob))), ErrorKind::Invalid);
    t.m.rotate_vault(RotationReason::Recovered).unwrap();
    assert!(!t.info().rotation_due);
    // Still off: no escrow came back with the rotation.
    assert!(escrow(&t.h, t.ada_core.header_vault_id().unwrap()).is_none());
}

#[test]
fn an_existing_vault_turned_on_at_its_managers_open_can_be_turned_off() {
    let t = trio();
    t.ada.follow().pause_rotations(false);
    sets_up(&t.h, &t.h.user, &t.ada);
    let vault = t.ada_core.header_vault_id().unwrap();
    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    eventually("recovery turned on", || {
        t.m.recovery().unwrap().state == VaultRecoveryState::On
    });
    assert!(escrow(&t.h, vault).is_some());

    t.m.set_recovery(false).unwrap();
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::Off);
    assert!(escrow(&t.h, vault).is_none());
    // The escrowed keys rotate away, with no new escrow, and the next opens
    // never turn recovery on again.
    wait_rotated(&t, 2);
    for _ in 0..2 {
        t.ada_core.lock();
        t.ada.unlock_vault(t.entry.id.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
    }
    assert_eq!(
        kinds(&t.ada_core),
        ["genesis", "recovery_on", "recovery_off", "rotate"]
    );
    assert!(escrow(&t.h, vault).is_none());
    assert_eq!(t.m.recovery().unwrap().state, VaultRecoveryState::Off);
    assert_eq!(
        t.d_ada.listener.recovery_on.lock().unwrap().as_slice(),
        std::slice::from_ref(&t.entry.id)
    );
}

#[test]
fn a_break_glass_session_approves_and_re_grants_without_being_a_holder() {
    let h = Harness::new();
    let d_ada = Device::new("Mac");
    let ada = h.sign_in_as(&h.user, &d_ada).account;
    ada.setup_key_pair(PASSPHRASE.into()).unwrap();
    ada.follow().pause_rotations(true);
    let code = sets_up(&h, &h.user, &ada);
    // ada's own passes stay out of it: cy's session does the work.
    ada.follow().holders.pause(true);

    let bob_user = h.add_user("bob");
    let d_bob = Device::new("Bob's Mac");
    let bob = h.sign_in_as(&bob_user, &d_bob).account;
    bob.setup_key_pair("bob's pw".into()).unwrap();
    bob.follow().pause_rotations(true);
    let entry = bob.create_vault("Bob's".into()).unwrap();
    let core = d_bob.registry.core(entry.id.clone()).unwrap();
    add_credential(&core, "bob secret");
    let vault = core.header_vault_id().unwrap();
    let log_before = core.stored_trust().unwrap().log.len();

    // cy is no Recovery admin; the break-glass code lets her act as one.
    let cy_user = h.add_user("cy");
    let d_cy = Device::new("Cy's Mac");
    let cy = h.sign_in_as(&cy_user, &d_cy).account;
    cy.setup_key_pair("cy's pw".into()).unwrap();
    cy.follow().pause_rotations(true);
    assert_eq!(kind(cy.recovery_requests()), ErrorKind::NotRecoveryAdmin);
    cy.use_break_glass_code(code).unwrap();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::BreakGlass);

    let d_new = Device::new("Bob's new Mac");
    let bob_new = asks(&h, &bob_user, &d_new);
    approves(&cy, "bob");
    // cy's own pass re-granted bob before the approval returned.
    assert_eq!(
        d_cy.listener.recovery_progress.lock().unwrap().last(),
        Some(&(1, 1))
    );
    assert!(d_ada.listener.recovery_progress.lock().unwrap().is_empty());
    eventually("bob's new keys adopted", || {
        bob_new.info().key_pair_unlocked
    });
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert!(
        status
            .vaults
            .iter()
            .all(|v| v.state == RequestVaultState::Recovered),
        "{:?}",
        status.vaults
    );
    let own = bob_new.attach_vault(vault.to_string()).unwrap();
    let own_core = d_new.registry.core(own.id.clone()).unwrap();
    eventually("bob's credential", || {
        credential_names(&own_core) == ["bob secret"]
    });
    let log = own_core.stored_trust().unwrap().log;
    assert_eq!(log.len(), log_before + 1);
    assert_eq!(log.last().unwrap().signer(), RECOVERY_SIGNER);

    // Locking ends the session: cy is no holder.
    cy.lock_key_pair();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::None);
}
