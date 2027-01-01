//! Two devices end to end through an in-process Halo server, driven only
//! through the FFI (`VaultRegistry`, `ServerAccount`, `HaloCore`), with the
//! sync driver running on its own (spec 2026-11-08 §7, `sync-http` row).
//! The iCloud side of a move uses the fake CloudKit zone of `sync_e2e`.

use std::sync::Arc;

use uuid::Uuid;

use crate::server_testing::{eventually, Device, Harness};
use crate::sync_e2e::{fetch, send, Server as CloudZone};
use crate::{
    HaloCore, Position, ServerAccount, ServerStatus, SyncEngine, VaultEntry, VaultKind, VaultState,
};

/// Signs both devices in; the Mac sets up the key pair and creates a
/// vault, the phone unlocks the key pair and attaches it.
struct TwoDevices {
    h: Harness,
    mac: Device,
    phone: Device,
    a: Arc<ServerAccount>,
    b: Arc<ServerAccount>,
    entry_a: VaultEntry,
    entry_b: VaultEntry,
    core_a: Arc<HaloCore>,
    core_b: Arc<HaloCore>,
    refresh_a: String,
}

fn two_devices() -> TwoDevices {
    let h = Harness::new();
    let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
    let signed = h.sign_in(&mac);
    let a = signed.account.clone();
    a.setup_key_pair("pw".into()).unwrap();
    let entry_a = a.create_vault("Team".into()).unwrap();
    let b = h.sign_in(&phone).account;
    b.unlock_key_pair("pw".into()).unwrap();
    let entry_b = b.attach_vault(entry_a.id.clone()).unwrap();
    let core_a = mac.registry.core(entry_a.id.clone()).unwrap();
    let core_b = phone.registry.core(entry_b.id.clone()).unwrap();
    eventually("the phone has the vault", || {
        core_b.vault_name().ok().flatten().as_deref() == Some("Team")
    });
    TwoDevices {
        h,
        mac,
        phone,
        a,
        b,
        entry_a,
        entry_b,
        core_a,
        core_b,
        refresh_a: signed.refresh_token,
    }
}

fn name_of(core: &HaloCore, id: &str) -> Option<String> {
    core.node(id.to_owned()).ok().map(|n| n.name)
}

#[test]
fn edits_sync_both_ways_and_concurrent_edits_merge() {
    let t = two_devices();
    let folder = t
        .core_a
        .create_folder(None, "Prod".into(), Position::End)
        .unwrap();
    eventually("to the phone", || name_of(&t.core_b, &folder).is_some());
    t.core_b
        .create_host(
            Some(folder.clone()),
            "db01".into(),
            "10.0.0.5".into(),
            vec![crate::ProtocolTag::Ssh],
            Position::End,
        )
        .unwrap();
    eventually("to the Mac", || {
        t.core_a.children(Some(folder.clone())).unwrap().len() == 1
    });

    // The same folder, edited on both devices at once: a rename on one and
    // a move into a new parent on the other. Both edits survive the merge.
    let parent = t
        .core_b
        .create_folder(None, "Datacenter".into(), Position::End)
        .unwrap();
    t.core_a
        .rename(folder.clone(), "Production".into())
        .unwrap();
    t.core_b
        .move_nodes(vec![folder.clone()], Some(parent.clone()), Position::End)
        .unwrap();
    let same = || {
        let (na, nb) = (t.core_a.node(folder.clone()), t.core_b.node(folder.clone()));
        matches!((na, nb), (Ok(x), Ok(y)) if x == y
            && x.name == "Production"
            && x.parent_id.as_deref() == Some(parent.as_str()))
    };
    eventually("converged", same);
    eventually("both synced", || {
        t.a.vault_status(t.entry_a.id.clone()) == Some(ServerStatus::Synced)
            && t.b.vault_status(t.entry_b.id.clone()) == Some(ServerStatus::Synced)
            && t.core_a.clone().sync().status().unwrap().pending == 0
            && t.core_b.clone().sync().status().unwrap().pending == 0
    });
}

#[test]
fn a_revoked_device_is_signed_out_its_vaults_lock_and_edits_wait() {
    let t = two_devices();
    let folder = t
        .core_a
        .create_folder(None, "Before".into(), Position::End)
        .unwrap();
    eventually("synced", || name_of(&t.core_b, &folder).is_some());
    // A sheet has captured the account but is still queued when the device is revoked.
    let attempt = t.b.begin_key_pair_unlock().unwrap();
    let device = Uuid::parse_str(&t.b.info().device_id).unwrap();
    t.h.admin(halo_server::admin::revoke_device(
        &t.h.server.state,
        &halo_server::audit::AuditActor::system(),
        device,
    ))
    .unwrap();
    eventually("signed out", || t.b.status() == ServerStatus::SignedOut);
    eventually("revoked vault locked", || {
        t.core_b.state() == VaultState::Locked
    });
    assert!(
        matches!(t.b.unlock_vault(t.entry_b.id.clone()), Err(e) if e.kind() == crate::ErrorKind::SignedOut)
    );
    assert_eq!(t.core_b.state(), VaultState::Locked);
    assert!(!attempt.is_current());
    assert!(*t.phone.listener.status.lock().unwrap() > 0);
    // The Mac is unaffected.
    assert_eq!(t.a.status(), ServerStatus::Synced);

    // Sign in again: the same account and vault; the key pair is unlocked again.
    let again = t.h.sign_in(&t.phone);
    assert!(Arc::ptr_eq(&again.account, &t.b));
    t.b.unlock_key_pair("pw".into()).unwrap();
    t.b.unlock_vault(t.entry_b.id.clone()).unwrap();
    t.core_b.rename(folder.clone(), "After".into()).unwrap();
    eventually("the edit arrives", || {
        name_of(&t.core_a, &folder).as_deref() == Some("After")
    });
}

#[test]
fn an_idle_device_is_signed_out_at_its_next_refresh() {
    let t = two_devices();
    t.h.server.clock.advance(31 * 86_400);
    t.a.sync_now();
    eventually("signed out", || t.a.status() == ServerStatus::SignedOut);
    assert_eq!(t.core_a.state(), VaultState::Locked);
    // Local data stays.
    assert_eq!(t.mac.registry.vaults().len(), 1);
}

#[test]
fn rotated_refresh_tokens_are_saved_before_use_and_survive_a_relaunch() {
    let mut t = two_devices();
    assert!(t.mac.listener.tokens.lock().unwrap().is_empty());
    // An hour later the access token has expired on the server: the next
    // call refreshes, and the new token reaches the Keychain first.
    t.h.server.clock.advance(2 * 3600);
    let folder = t
        .core_a
        .create_folder(None, "After an hour".into(), Position::End)
        .unwrap();
    eventually("refreshed and pushed", || {
        !t.mac.listener.tokens.lock().unwrap().is_empty() && name_of(&t.core_b, &folder).is_some()
    });
    let saved = t
        .mac
        .listener
        .tokens
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert_ne!(saved, t.refresh_a);

    // Relaunch with what the Keychain holds now.
    let account_id = t.a.info().account_id;
    let key = t.a.unlock_key_pair("pw".into()).unwrap();
    t.a.sign_out_locally_for_tests();
    t.mac.relaunch();
    let a = t.mac.registry.clone().server_account(account_id).unwrap();
    a.set_listener(Some(t.mac.listener.clone()));
    a.resume(saved, Some(key.bytes.clone())).unwrap();
    a.unlock_vault(t.entry_a.id.clone()).unwrap();
    eventually("synced after relaunch", || {
        a.status() == ServerStatus::Synced
    });
    let core = t.mac.registry.core(t.entry_a.id.clone()).unwrap();
    t.core_b.rename(folder.clone(), "Seen".into()).unwrap();
    eventually("pulled after relaunch", || {
        name_of(&core, &folder).as_deref() == Some("Seen")
    });
}

#[test]
fn a_deleted_vault_is_reported_gone() {
    let t = two_devices();
    let vault = Uuid::parse_str(&t.entry_a.id).unwrap();
    t.h.admin(halo_server::admin::delete_vault(
        &t.h.server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
    ))
    .unwrap();
    eventually("gone on both", || {
        t.mac.listener.gone.lock().unwrap().as_slice() == [t.entry_a.id.clone()]
            && t.phone.listener.gone.lock().unwrap().as_slice() == [t.entry_b.id.clone()]
    });
    assert_eq!(t.a.vault_status(t.entry_a.id.clone()), None);
    // The local copy stays until the app removes it.
    assert_eq!(t.core_a.state(), VaultState::Unlocked);
    t.mac.registry.remove(t.entry_a.id.clone(), true).unwrap();
}

/// One CloudKit sync round for a core: fetch, first-fetch decision, send.
fn icloud_round(sync: &SyncEngine, seen: &mut u64, zone: &mut CloudZone) {
    fetch(sync, seen, zone);
    sync.initial_fetch_done().unwrap();
    send(sync, zone);
}

#[test]
fn the_icloud_vault_moves_and_a_second_device_converts() {
    let h = Harness::new();
    let mut zone = CloudZone::default();
    let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));

    // The Mac's iCloud vault, joined by the phone.
    let entry_m = mac.registry.add_icloud().unwrap();
    let core_m = mac.registry.core(entry_m.id.clone()).unwrap();
    core_m.create_vault("pw".into()).unwrap();
    core_m.set_vault_name("Home".into()).unwrap();
    let prod = core_m
        .create_folder(None, "Prod".into(), Position::End)
        .unwrap();
    let sync_m = core_m.clone().sync();
    let mut seen_m = 0;
    sync_m.enable("icloud".into()).unwrap();
    icloud_round(&sync_m, &mut seen_m, &mut zone);
    icloud_round(&sync_m, &mut seen_m, &mut zone);
    let entry_p = phone.registry.add_icloud().unwrap();
    let core_p = phone.registry.core(entry_p.id.clone()).unwrap();
    let sync_p = core_p.clone().sync();
    let mut seen_p = 0;
    sync_p.enable("icloud".into()).unwrap();
    icloud_round(&sync_p, &mut seen_p, &mut zone);
    core_p.unlock_with_passphrase("pw".into()).unwrap();
    assert!(core_p.node(prod.clone()).is_ok());

    // The Mac moves it; the moved_to change goes out through iCloud.
    let a = h.sign_in(&mac).account;
    a.setup_key_pair("server pw".into()).unwrap();
    a.move_vault_to_server(entry_m.id.clone()).unwrap();
    icloud_round(&sync_m, &mut seen_m, &mut zone);
    let switched = a.finish_move_to_server(entry_m.id.clone()).unwrap();
    assert_eq!(switched.id, entry_m.id);
    assert!(matches!(switched.kind, VaultKind::Server { .. }));
    core_m.rename(prod.clone(), "Production".into()).unwrap();

    // The phone edits offline, then its next iCloud round sees the move.
    let lab = core_p
        .create_folder(None, "Phone lab".into(), Position::End)
        .unwrap();
    icloud_round(&sync_p, &mut seen_p, &mut zone);
    assert_eq!(sync_p.moved_to().unwrap(), Some(h.server.url()));
    assert!(
        !zone.records.contains_key(&lab),
        "nothing more goes to iCloud"
    );

    // Signing in on the phone converts its entry in place; its edit reaches the Mac.
    let b = h.sign_in(&phone).account;
    b.unlock_key_pair("server pw".into()).unwrap();
    // Recovery can replace the key pair without changing the session or locking it.
    core_p.lock();
    let stale = b.prepare_moved_vault(entry_p.id.clone()).unwrap();
    let replacement = halo_core_vault::UserKeyPair::generate();
    let public = replacement.public();
    b.with_recovery(|m| m.set_requested(Uuid::new_v4(), replacement));
    b.adopt_keys(&b.recovery_session().unwrap(), public, public)
        .unwrap();
    let result = b.commit_moved_vault(stale);
    assert!(matches!(
        phone.registry.entry(&entry_p.id).unwrap().kind,
        VaultKind::Icloud
    ));
    assert_eq!(sync_p.moved_to().unwrap(), Some(h.server.url()));
    assert!(matches!(result, Err(e) if e.kind() == crate::ErrorKind::KeyChanged));
    b.unlock_key_pair("server pw".into()).unwrap();
    // A concurrent sign-in owns the registry until the new session is installed.
    let replacing = phone
        .registry
        .begin_account_change(&b.info().account_id)
        .unwrap();
    assert!(matches!(b.resume(String::new(), None), Err(e) if e.kind() == crate::ErrorKind::InUse));
    let prepared = b.prepare_moved_vault(entry_p.id.clone()).unwrap();
    assert!(
        matches!(b.commit_moved_vault(prepared.clone()), Err(e) if e.kind() == crate::ErrorKind::InUse)
    );
    assert!(matches!(
        phone.registry.entry(&entry_p.id).unwrap().kind,
        VaultKind::Icloud
    ));
    drop(replacing);
    let converted = b.commit_moved_vault(prepared).unwrap();
    assert_eq!(converted.id, entry_p.id);
    assert!(matches!(converted.kind, VaultKind::Server { .. }));
    assert_eq!(sync_p.moved_to().unwrap(), None);
    eventually("merged both ways", || {
        name_of(&core_m, &lab).is_some() && name_of(&core_p, &prod).as_deref() == Some("Production")
    });
    assert_eq!(core_p.vault_name().unwrap().as_deref(), Some("Home"));
    assert!(core_m.has_icloud_copy().unwrap());
    assert!(!core_p.has_icloud_copy().unwrap());
    // Converting twice is refused (it is a server vault now).
    assert!(b.convert_moved_vault(entry_p.id.clone()).is_err());
}
