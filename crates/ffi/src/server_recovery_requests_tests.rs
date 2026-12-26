//! Lost keys end to end against the in-process server: a user asks for
//! recovery on a fresh device, a Recovery admin approves (or denies) it,
//! and holders re-grant the recoverable vaults through their escrow.

use std::sync::Arc;

use halo_core_vault::{
    fingerprint, seal_escrow_cak, seal_escrow_vault_key, RecoverySeed, UserKeyPair, UserPublicKeys,
    VaultKey,
};
use halo_server::testing::TestUser;
use halo_server_api::{AppendLogRequest, Blob, Escrow};
use halo_vault_log::{EntryBody, PublicKeys};
use uuid::Uuid;

use crate::server_members::sign;
use crate::server_members_tests::{add_credential, credential_names, kind, selected};
use crate::server_recovery_admin_tests::{flag, public_of};
use crate::server_testing::{eventually, Device, Harness};
use crate::server_trust::now_secs;
use crate::server_trust_tests::{sql_err, tamper};
use crate::{
    ErrorKind, HaloCore, MemberRole, RecoveryRequestState, RequestVaultState, ServerAccount,
    ServerStatus, VaultEntry,
};

const PASSPHRASE: &str = "correct horse";

/// Turns recovery on for the vault as its Manager `account`: a signed
/// `recovery_on` naming `recovery`, with the vault's keys escrowed to it.
/// Nothing when it is on under `recovery` already (a vault made after the
/// server's recovery key starts so).
pub(crate) fn turn_recovery_on(account: &ServerAccount, entry_id: &str, recovery: &PublicKeys) {
    let members = account.vault_members(entry_id.to_owned()).unwrap();
    let fresh = members.refresh().unwrap();
    if fresh.state.recovery == Some(*recovery) {
        return;
    }
    let to = UserPublicKeys {
        x25519: recovery.x25519,
        ed25519: recovery.ed25519,
    };
    let vault = fresh.state.vault_id;
    let (cak_key_id, cak) = fresh.keys.cak.clone().unwrap();
    let escrow = Escrow {
        key_id: fresh.state.key_id,
        cak_key_id,
        sealed_vk: Blob(seal_escrow_vault_key(&to, vault, &fresh.keys.vk).unwrap()),
        sealed_cak: Blob(seal_escrow_cak(&to, vault, &cak).unwrap()),
    };
    let entry = sign(
        &fresh.me,
        fresh.state.next_entry(
            account.user_id(),
            now_secs(),
            EntryBody::RecoveryOn { keys: *recovery },
        ),
    )
    .unwrap();
    let request = AppendLogRequest {
        entry: Blob(entry.to_bytes().to_vec()),
        grant: None,
        escrow: Some(escrow),
    };
    account
        .call(|api, access| {
            let request = request.clone();
            async move { api.append_log(&access, vault, &request).await }
        })
        .unwrap();
}

/// ada holds the recovery key; bob owns "Bob's" alone and is a Selected
/// member (one of two credentials) of ada's "Team"; both are recoverable.
struct Scene {
    h: Harness,
    bob_user: TestUser,
    d_ada: Device,
    d_bob: Device,
    ada: Arc<ServerAccount>,
    bob: Arc<ServerAccount>,
    team: VaultEntry,
    team_core: Arc<HaloCore>,
    bobs: VaultEntry,
    recovery: PublicKeys,
}

fn scene() -> Scene {
    let h = Harness::new();
    let bob_user = h.add_user("bob");
    let (d_ada, d_bob) = (Device::new("Mac"), Device::new("Bob's Mac"));
    let ada = h.sign_in_as(&h.user, &d_ada).account;
    ada.setup_key_pair(PASSPHRASE.into()).unwrap();
    ada.follow().pause_rotations(true);
    flag(&h, &h.user);
    let code = ada.set_up_recovery().unwrap();
    ada.confirm_break_glass_code(code.clone()).unwrap();
    let recovery = public_of(&RecoverySeed::parse_break_glass_code(&code).unwrap());

    let bob = h.sign_in_as(&bob_user, &d_bob).account;
    bob.setup_key_pair("bob's pw".into()).unwrap();
    bob.follow().pause_rotations(true);
    let bobs = bob.create_vault("Bob's".into()).unwrap();
    let bobs_core = d_bob.registry.core(bobs.id.clone()).unwrap();
    add_credential(&bobs_core, "bob secret");
    turn_recovery_on(&bob, &bobs.id, &recovery);

    let team = ada.create_vault("Team".into()).unwrap();
    let team_core = d_ada.registry.core(team.id.clone()).unwrap();
    let root = add_credential(&team_core, "root login");
    add_credential(&team_core, "db login");
    let m = ada.vault_members(team.id.clone()).unwrap();
    m.search_users("bob".into()).unwrap();
    m.add(
        bob.user_id().to_string(),
        MemberRole::Viewer,
        selected(&[&root]),
    )
    .unwrap();
    turn_recovery_on(&ada, &team.id, &recovery);
    Scene {
        h,
        bob_user,
        d_ada,
        d_bob,
        ada,
        bob,
        team,
        team_core,
        bobs,
        recovery,
    }
}

fn vault_of(core: &HaloCore) -> Uuid {
    core.header_vault_id().unwrap()
}

fn log_len(core: &HaloCore) -> usize {
    core.stored_trust().unwrap().log.len()
}

/// bob, on a fresh device, asks for recovery with a new passphrase.
fn bob_asks(s: &Scene, device: &Device) -> Arc<ServerAccount> {
    let bob = s.h.sign_in_as(&s.bob_user, device).account;
    bob.follow().pause_rotations(true);
    let code = bob.request_recovery("new passphrase".into()).unwrap();
    assert!(!code.is_empty());
    // Pending until approved: not the account's keys yet, and not handed out.
    assert!(!bob.info().key_pair_unlocked);
    assert_eq!(
        bob.info().recovery_request,
        Some(RecoveryRequestState::Open)
    );
    assert!(bob
        .recovery_request_status()
        .unwrap()
        .unwrap()
        .private_key
        .is_none());
    bob
}

fn the_request_of(ada: &ServerAccount, username: &str) -> crate::RecoveryRequestView {
    ada.recovery_requests()
        .unwrap()
        .into_iter()
        .find(|r| r.username == username)
        .expect("the request is listed")
}

#[test]
fn a_lost_account_comes_back_through_a_holder() {
    let s = scene();
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.state, RecoveryRequestState::Open);
    assert!(status.expires_at > status.created_at);

    let view = the_request_of(&s.ada, "bob");
    // The requester sees the fingerprint the holder compares with.
    assert_eq!(
        status.fingerprint.as_deref(),
        Some(view.fingerprint.as_str())
    );
    // A device that didn't make the request doesn't know the new keys.
    let elsewhere = s.bob.recovery_request_status().unwrap().unwrap();
    assert_eq!(elsewhere.state, RecoveryRequestState::Open);
    assert_eq!(elsewhere.fingerprint, None);
    assert_eq!(view.recoverable_vaults, 2);
    assert_eq!(view.manager_vaults, 0);
    assert_eq!(view.device_name.as_deref(), Some("Bob's new Mac"));

    let team_log = log_len(&s.team_core);
    s.ada.approve_recovery_request(view.id.clone()).unwrap();
    // The pass ran before the approval returned: both vaults, one by one.
    let progress = s.d_ada.listener.recovery_progress.lock().unwrap().clone();
    assert_eq!(progress.last(), Some(&(2, 2)), "{progress:?}");
    assert!(s.ada.recovery_requests().unwrap().is_empty());

    // bob's new device adopts the keys it asked for.
    eventually("bob's new keys adopted", || {
        bob_new.info().key_pair_unlocked
    });
    let after = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(after.state, RecoveryRequestState::Approved);
    // The private bytes for the Keychain, once, now that they were adopted:
    // the keys whose fingerprint ada was shown.
    let new_keys =
        UserKeyPair::from_private_bytes(&after.private_key.clone().unwrap().bytes).unwrap();
    assert_eq!(view.fingerprint, fingerprint(&new_keys.public()).display());
    // Adopted: still the same fingerprint, now from the account's keys.
    assert_eq!(
        after.fingerprint.as_deref(),
        Some(view.fingerprint.as_str())
    );
    assert!(bob_new
        .recovery_request_status()
        .unwrap()
        .unwrap()
        .private_key
        .is_none());
    assert_eq!(after.vaults.len(), 2);
    assert!(
        after
            .vaults
            .iter()
            .all(|v| v.state == RequestVaultState::Recovered && v.entry_id.is_none()),
        "{:?}",
        after.vaults
    );
    assert!(!bob_new.info().keys_reset);

    // His own vault comes back whole on the new device...
    let bobs_vault = s
        .d_bob
        .registry
        .core(s.bobs.id.clone())
        .unwrap()
        .header_vault_id()
        .unwrap();
    let own = bob_new.attach_vault(bobs_vault.to_string()).unwrap();
    let own_core = d_new.registry.core(own.id.clone()).unwrap();
    eventually("bob's own credential", || {
        credential_names(&own_core) == ["bob secret"]
    });
    // ...and the shared one with exactly his selected credential.
    let team = bob_new
        .attach_vault(vault_of(&s.team_core).to_string())
        .unwrap();
    let team_core = d_new.registry.core(team.id.clone()).unwrap();
    eventually("bob's selected credential", || {
        credential_names(&team_core) == ["root login"]
    });
    let listed = bob_new.recovery_request_status().unwrap().unwrap();
    assert!(listed.vaults.iter().all(|v| v.entry_id.is_some()));

    // One `recover` entry, signed by the recovery signer, in ada's vault.
    let members = s.ada.vault_members(s.team.id.clone()).unwrap();
    let fresh = members.refresh().unwrap();
    assert_eq!(fresh.log.len(), team_log + 1);
    let last = fresh.log.last().unwrap();
    assert_eq!(last.signer(), halo_vault_log::RECOVERY_SIGNER);
    let new_public = new_keys.public();
    assert_eq!(
        last.body(),
        &EntryBody::Recover {
            user: s.bob_user.id,
            keys: PublicKeys {
                x25519: new_public.x25519,
                ed25519: new_public.ed25519,
            },
        }
    );
    assert_eq!(fresh.state.recovery, Some(s.recovery));

    // The old device was signed out by the approval.
    eventually("bob's old device signed out", || {
        s.bob.status() == ServerStatus::SignedOut
    });
}

#[test]
fn a_request_can_be_cancelled_and_holds_back_a_new_key_pair_meanwhile() {
    let s = scene();
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    assert_eq!(
        kind(bob_new.setup_key_pair("another".into())),
        ErrorKind::RecoveryRequestPending
    );
    assert_eq!(
        kind(bob_new.request_recovery("again".into())),
        ErrorKind::RecoveryRequestPending
    );
    bob_new.cancel_recovery_request().unwrap();
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.state, RecoveryRequestState::Cancelled);
    assert_eq!(
        bob_new.info().recovery_request,
        Some(RecoveryRequestState::Cancelled)
    );
    assert!(s.ada.recovery_requests().unwrap().is_empty());
    assert!(!bob_new.info().key_pair_unlocked);
    // The old key pair still opens with the old passphrase.
    bob_new.unlock_key_pair("bob's pw".into()).unwrap();
}

#[test]
fn no_request_means_no_status() {
    let s = scene();
    assert!(s.bob.recovery_request_status().unwrap().is_none());
    assert_eq!(kind(s.bob.cancel_recovery_request()), ErrorKind::NotFound);
}

#[test]
fn a_denial_reaches_the_requester() {
    let s = scene();
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let view = the_request_of(&s.ada, "bob");
    s.ada.deny_recovery_request(view.id).unwrap();
    eventually("bob told of the denial", || {
        d_new.listener.recovery_request.lock().unwrap().last()
            == Some(&RecoveryRequestState::Denied)
    });
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.state, RecoveryRequestState::Denied);
    assert!(!bob_new.info().key_pair_unlocked);
    // Nothing changed for the old device.
    assert_ne!(s.bob.status(), ServerStatus::SignedOut);
    // A new request can be made after a denial.
    bob_new.request_recovery("third".into()).unwrap();
}

#[test]
fn a_request_from_another_device_does_not_inherit_the_old_fingerprint() {
    let s = scene();
    let device = Device::new("Bob's new Mac");
    let bob = bob_asks(&s, &device);
    bob.stop_sync_for_tests();
    let first = the_request_of(&s.ada, "bob");
    s.ada.deny_recovery_request(first.id).unwrap();
    // This device missed the denial. A different device has since asked again.
    let other = Device::new("Bob's phone");
    let _other_account = bob_asks(&s, &other);
    let status = bob.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.state, RecoveryRequestState::Open);
    assert!(status.fingerprint.is_none());
    assert!(status.private_key.is_none());
    assert!(!bob.with_recovery(|m| m.has_requested_keys()));
}

#[test]
fn a_holder_cannot_approve_their_own_request() {
    let s = scene();
    let d_new = Device::new("Ada's new Mac");
    let ada_new = s.h.sign_in_as(&s.h.user, &d_new).account;
    ada_new.request_recovery("new one".into()).unwrap();
    let view = the_request_of(&s.ada, "ada");
    assert_eq!(
        kind(s.ada.approve_recovery_request(view.id)),
        ErrorKind::NotAllowed
    );
}

#[test]
fn an_escrow_that_does_not_match_the_log_is_refused_and_nothing_is_signed() {
    let s = scene();
    // The server swaps the team vault's escrowed VK for another key.
    let team_vault = vault_of(&s.team_core);
    let to = UserPublicKeys {
        x25519: s.recovery.x25519,
        ed25519: s.recovery.ed25519,
    };
    let forged = seal_escrow_vault_key(&to, team_vault, &VaultKey::generate()).unwrap();
    tamper(&s.h, move |conn| {
        conn.execute(
            "UPDATE vault_escrow SET sealed_vk = ?1 WHERE vault_id = ?2",
            rusqlite::params![forged, team_vault],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let team_log = log_len(&s.team_core);
    let view = the_request_of(&s.ada, "bob");
    let refused = s.ada.approve_recovery_request(view.id).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::EscrowMismatch, "{refused}");
    assert!(refused.to_string().contains("approved"), "{refused}");

    let members = s.ada.vault_members(s.team.id.clone()).unwrap();
    assert_eq!(members.refresh().unwrap().log.len(), team_log);
    eventually("bob's keys adopted", || bob_new.info().key_pair_unlocked);
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    let states: Vec<(String, RequestVaultState)> = status
        .vaults
        .iter()
        .map(|v| (v.vault_id.clone(), v.state))
        .collect();
    assert!(
        states.contains(&(team_vault.to_string(), RequestVaultState::WaitingForHolder)),
        "{states:?}"
    );
    assert_eq!(
        states
            .iter()
            .filter(|(_, st)| *st == RequestVaultState::Recovered)
            .count(),
        1,
        "{states:?}"
    );
}

#[test]
fn a_holder_unlocking_later_finishes_what_is_left() {
    let s = scene();
    s.ada.follow().holders.pause(true);
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let view = the_request_of(&s.ada, "bob");
    s.ada.approve_recovery_request(view.id).unwrap();
    eventually("bob's keys adopted", || bob_new.info().key_pair_unlocked);
    let waiting = bob_new.recovery_request_status().unwrap().unwrap();
    assert!(
        waiting
            .vaults
            .iter()
            .all(|v| v.state == RequestVaultState::WaitingForHolder),
        "{:?}",
        waiting.vaults
    );

    // ada unlocks on another device: its pass picks up both vaults.
    let d_other = Device::new("Ada's iPad");
    let ada_other = s.h.sign_in_as(&s.h.user, &d_other).account;
    ada_other.follow().pause_rotations(true);
    ada_other.unlock_key_pair(PASSPHRASE.into()).unwrap();
    eventually("both vaults recovered", || {
        bob_new
            .recovery_request_status()
            .unwrap()
            .unwrap()
            .vaults
            .iter()
            .all(|v| v.state == RequestVaultState::Recovered)
    });
    assert_eq!(
        d_other.listener.recovery_progress.lock().unwrap().last(),
        Some(&(2, 2))
    );
    drop(s);
}

#[test]
fn a_late_recovery_result_cannot_unlock_or_return_keys_after_lock_or_sign_out() {
    let h = Harness::new();
    let device = Device::new("Mac");
    let account = h.sign_in(&device).account;
    account.stop_sync_for_tests();
    for sign_out in [false, true] {
        let keys = UserKeyPair::generate();
        let expected = keys.public();
        let started = account.recovery_session().unwrap();
        account.with_recovery(|m| m.set_requested(Uuid::new_v4(), keys));
        // The network fetch is in flight. Its reply still matches the request.
        let error = if sign_out {
            account.sign_out_locally_for_tests();
            ErrorKind::SignedOut
        } else {
            account.lock_key_pair();
            ErrorKind::Locked
        };
        assert_eq!(
            kind(account.adopt_keys(&started, expected, expected)),
            error
        );
        assert_eq!(
            kind(account.with_current_recovery(&started, |m| {
                m.set_requested(Uuid::new_v4(), UserKeyPair::generate());
            })),
            error
        );
        assert!(!account.info().key_pair_unlocked);
        account.with_recovery(|m| {
            assert!(m.requested_public().is_none());
            assert!(m.take_adopted().is_none());
        });
    }
}

#[test]
fn keys_the_server_does_not_hold_are_never_adopted() {
    let s = scene();
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    // No stream: the approval is seen only by asking.
    bob_new.stop_sync_for_tests();
    let view = the_request_of(&s.ada, "bob");
    s.ada.approve_recovery_request(view.id).unwrap();
    // The server then serves other public keys than the ones asked for.
    let bob_id = s.bob_user.id;
    let other = UserKeyPair::generate().public();
    tamper(&s.h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
            rusqlite::params![other.x25519.to_vec(), other.ed25519.to_vec(), bob_id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(
        kind(bob_new.recovery_request_status()),
        ErrorKind::KeyChanged
    );
    assert!(!bob_new.info().key_pair_unlocked);
    // The requested keys are gone: asking again adopts and hands out nothing.
    let status = bob_new.recovery_request_status().unwrap().unwrap();
    assert_eq!(status.state, RecoveryRequestState::Approved);
    assert!(status.private_key.is_none());
    assert!(!bob_new.info().key_pair_unlocked);
}

/// The server swaps the keys of bob's open request (or his stored keys).
fn swap_request_keys(s: &Scene, keys: &UserKeyPair) {
    let (bob_id, p) = (s.bob_user.id, keys.public());
    tamper(&s.h, move |conn| {
        conn.execute(
            "UPDATE recovery_requests SET public_x25519 = ?1, public_ed25519 = ?2 \
             WHERE user_id = ?3 AND state = 'open'",
            rusqlite::params![p.x25519.to_vec(), p.ed25519.to_vec(), bob_id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
}

#[test]
fn an_approval_signs_only_the_keys_shown() {
    let s = scene();
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let team_log = log_len(&s.team_core);
    let view = the_request_of(&s.ada, "bob");

    // Not listed on this device: nothing to approve.
    let d_other = Device::new("Ada's iPad");
    let ada_other = s.h.sign_in_as(&s.h.user, &d_other).account;
    ada_other.follow().holders.pause(true);
    ada_other.unlock_key_pair(PASSPHRASE.into()).unwrap();
    assert_eq!(
        kind(ada_other.approve_recovery_request(view.id.clone())),
        ErrorKind::NotFound
    );

    // The identity in the list differs from the fresh response, even
    // though both the existing and requested public keys match.
    let id = Uuid::parse_str(&view.id).unwrap();
    s.ada.with_recovery(|m| {
        let mut shown = m.shown(id).unwrap();
        shown.user_id = Uuid::new_v4();
        m.set_shown([(id, shown)].into());
    });
    assert_eq!(
        kind(s.ada.approve_recovery_request(view.id.clone())),
        ErrorKind::KeyChanged
    );
    assert_eq!(the_request_of(&s.ada, "bob").id, view.id);

    // Shown with one fingerprint, then swapped for an attacker's keys.
    swap_request_keys(&s, &UserKeyPair::generate());
    assert_eq!(
        kind(s.ada.approve_recovery_request(view.id.clone())),
        ErrorKind::KeyChanged
    );
    // Nothing signed, nothing posted: the request is still open.
    assert_eq!(
        bob_new.recovery_request_status().unwrap().unwrap().state,
        RecoveryRequestState::Open
    );
    assert_eq!(the_request_of(&s.ada, "bob").id, view.id);
    let members = s.ada.vault_members(s.team.id.clone()).unwrap();
    assert_eq!(members.refresh().unwrap().log.len(), team_log);
    assert!(s
        .d_ada
        .listener
        .recovery_progress
        .lock()
        .unwrap()
        .is_empty());
}

#[test]
fn an_approval_needs_the_old_keys_this_device_pinned() {
    let s = scene();
    // The server claims other old keys for bob than the ones ada pinned
    // when she added him.
    let other = UserKeyPair::generate().public();
    let bob_id = s.bob_user.id;
    tamper(&s.h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
            rusqlite::params![other.x25519.to_vec(), other.ed25519.to_vec(), bob_id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let view = the_request_of(&s.ada, "bob");
    assert_eq!(
        kind(s.ada.approve_recovery_request(view.id)),
        ErrorKind::KeyChanged
    );
    assert_eq!(
        bob_new.recovery_request_status().unwrap().unwrap().state,
        RecoveryRequestState::Open
    );
}

#[test]
fn a_background_pass_reports_what_it_refuses() {
    let s = scene();
    let team_vault = vault_of(&s.team_core);
    let to = UserPublicKeys {
        x25519: s.recovery.x25519,
        ed25519: s.recovery.ed25519,
    };
    let forged = seal_escrow_vault_key(&to, team_vault, &VaultKey::generate()).unwrap();
    tamper(&s.h, move |conn| {
        conn.execute(
            "UPDATE vault_escrow SET sealed_vk = ?1 WHERE vault_id = ?2",
            rusqlite::params![forged, team_vault],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    s.ada.follow().holders.pause(true);
    let d_new = Device::new("Bob's new Mac");
    let bob_new = bob_asks(&s, &d_new);
    let view = the_request_of(&s.ada, "bob");
    s.ada.approve_recovery_request(view.id).unwrap();

    // Another of ada's devices unlocks: its pass recovers bob's own vault
    // and reports the team vault, once.
    let d_other = Device::new("Ada's iPad");
    let ada_other = s.h.sign_in_as(&s.h.user, &d_other).account;
    ada_other.follow().pause_rotations(true);
    ada_other.unlock_key_pair(PASSPHRASE.into()).unwrap();
    eventually("the refusal reported", || {
        !d_other.listener.regrant_refused.lock().unwrap().is_empty()
    });
    let refused = d_other.listener.regrant_refused.lock().unwrap().clone();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].0, team_vault.to_string());
    assert!(refused[0].1.contains("recovery copy"), "{refused:?}");
    eventually("bob's own vault recovered", || {
        bob_new
            .recovery_request_status()
            .unwrap()
            .unwrap()
            .vaults
            .iter()
            .any(|v| v.state == RequestVaultState::Recovered)
    });
    // The same refusal isn't told again by the next pass.
    ada_other.lock_key_pair();
    ada_other.unlock_key_pair(PASSPHRASE.into()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert_eq!(d_other.listener.regrant_refused.lock().unwrap().len(), 1);
}

#[test]
fn keychain_keys_the_server_no_longer_holds_are_forgotten() {
    let s = scene();
    // The right keys stay.
    let d_mac2 = Device::new("Bob's Mac 2");
    let signed = s.h.sign_in_as(&s.bob_user, &d_mac2);
    let right = signed.account.unlock_key_pair("bob's pw".into()).unwrap();
    signed.account.lock_key_pair();
    signed
        .account
        .resume(signed.refresh_token.clone(), Some(right.bytes.clone()))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(signed.account.info().key_pair_unlocked);

    // Keys from an earlier key pair (as after a recovery elsewhere) go.
    let stale = UserKeyPair::generate();
    signed
        .account
        .resume(
            signed.refresh_token.clone(),
            Some(stale.private_bytes().to_vec()),
        )
        .unwrap();
    eventually("the stale keys forgotten", || {
        !signed.account.info().key_pair_unlocked
    });
}
