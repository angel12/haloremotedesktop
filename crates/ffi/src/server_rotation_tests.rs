//! Key rotation and rekeys end to end (spec §4.3, §5.3, §6.1, §6.3), against
//! the in-process server with three accounts: ada (Manager), bob and cy.
//! Rotations run by themselves here, as they do in the app.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use halo_core_store::{RecordRow, Repository, Store, VaultKeys};
use halo_core_vault::{derive_cak, VaultKey};
use halo_server_api::RecordOut;
use halo_vault_log::{replay, EntryBody};
use uuid::Uuid;

use crate::server_members_tests::{
    add_credential, all, credential_names, kind, selected, trio, Trio,
};
use crate::server_testing::eventually;
use crate::server_trust::test_vault;
use crate::server_trust_tests::{create_legacy_vault, sealed_vk_for, sql_err, tamper};
use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
use crate::{CredentialScope, ErrorKind, HaloCore, MemberRole, Position, TrustProblem};

/// Ada's vault with rotations switched on.
pub(crate) fn rotating_trio() -> Trio {
    let t = trio();
    t.ada.follow().pause_rotations(false);
    t
}

pub(crate) fn vault_of(t: &Trio) -> Uuid {
    t.ada_core.header_vault_id().unwrap()
}

/// Every record the server holds for the vault, as ada pulls them.
pub(crate) fn server_records(t: &Trio) -> Vec<RecordOut> {
    let vault = vault_of(t);
    t.ada
        .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
        .unwrap()
        .records
}

pub(crate) fn key_id_on_server(t: &Trio) -> u32 {
    t.ada.vault_summary(vault_of(t)).unwrap().grant.key_id
}

/// How many of the server's live non-overlay records `keys` can open.
pub(crate) fn readable_with(keys: &VaultKeys, records: &[RecordOut]) -> usize {
    let repo = Repository::with_keys(Store::open_in_memory().unwrap(), keys.clone(), true);
    records
        .iter()
        .filter(|r| !r.deleted && r.rtype != "overlay")
        .filter(|r| {
            let row = RecordRow {
                id: Uuid::parse_str(&r.id).unwrap(),
                rtype: r.rtype.clone(),
                schema: r.schema,
                envelope: r.envelope.as_bytes().to_vec(),
                deleted: false,
                version: None,
            };
            repo.payload(&row).is_ok()
        })
        .count()
}

pub(crate) fn live_records(records: &[RecordOut]) -> usize {
    records
        .iter()
        .filter(|r| !r.deleted && r.rtype != "overlay")
        .count()
}

/// What a member held before a rotation: their keys and the key of each credential.
pub(crate) fn keys_held(core: &HaloCore, credentials: &[&String]) -> VaultKeys {
    let ids: Vec<Uuid> = credentials
        .iter()
        .map(|id| Uuid::parse_str(id).unwrap())
        .collect();
    let cks = core
        .with_unlocked(|repo, _, _, _| Ok(repo.credential_keys(&ids).unwrap()))
        .unwrap();
    core.server_keys().unwrap().with_cks(cks)
}

pub(crate) fn wait_rotated(t: &Trio, key_id: u32) {
    eventually("the rotation ended", || {
        key_id_on_server(t) == key_id
            && !t.info().rotation_due
            && !t.ada.follow().is_rotating(vault_of(t))
    });
}

pub(crate) fn log_kinds(core: &HaloCore) -> Vec<&'static str> {
    core.stored_trust()
        .unwrap()
        .log
        .iter()
        .map(|e| e.body().kind_name())
        .collect()
}

pub(crate) fn folder(core: &HaloCore, name: &str) -> String {
    core.create_folder(None, name.into(), Position::End)
        .unwrap()
}

pub(crate) fn node_name(core: &HaloCore, id: &str) -> Option<String> {
    core.node(id.to_owned()).ok().map(|n| n.name)
}

#[test]
fn removing_a_member_rotates_the_keys_and_the_old_keys_open_nothing_new() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let (cy_entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    let bob_before = keys_held(&bob_core, &[&t.root, &t.db]);
    assert_eq!(bob_before.key_id, 1);
    let before = server_records(&t);
    assert_eq!(readable_with(&bob_before, &before), live_records(&before));

    t.m.remove(t.bob.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);

    // The log: the removal, then the rotation that follows it.
    assert_eq!(
        log_kinds(&t.ada_core),
        ["genesis", "add", "add", "remove", "rotate"]
    );
    let info = t.info();
    assert!(!info.rotation_due && !info.rotating);
    assert_eq!(info.members.len(), 2);

    // Everything on the server is under the new key: bob's old VK, CAK and
    // credential keys open none of it, ada's new keys open all of it.
    let after = server_records(&t);
    assert_eq!(live_records(&after), live_records(&before));
    assert!(after
        .iter()
        .filter(|r| r.rtype != "overlay")
        .all(|r| r.key_id == 2));
    assert_eq!(readable_with(&bob_before, &after), 0);
    let ada_now = t.ada_core.server_keys().unwrap();
    assert_eq!(ada_now.key_id, 2);
    assert_eq!(readable_with(&ada_now, &after), live_records(&after));

    // Progress was reported, ending with everything staged, and each device's
    // members screen was told.
    let progress = t.d_ada.listener.progress.lock().unwrap().clone();
    let total = u32::try_from(live_records(&before)).unwrap();
    assert_eq!(progress.first().unwrap(), &(t.entry.id.clone(), 0, total));
    assert_eq!(
        progress.last().unwrap(),
        &(t.entry.id.clone(), total, total)
    );
    assert!(!t.d_ada.listener.members_changed.lock().unwrap().is_empty());

    // Cy follows: new keys, still reads everything, and sync carries on.
    eventually("cy holds key 2", || cy_core.server_key_id() == Some(2));
    eventually("cy was told", || {
        t.d_cy
            .listener
            .members_changed
            .lock()
            .unwrap()
            .contains(&cy_entry.id)
    });
    assert_eq!(credential_names(&cy_core), ["db login", "root login"]);
    add_credential(&t.ada_core, "after");
    eventually("cy gets what ada adds under the new key", || {
        credential_names(&cy_core).contains(&"after".to_owned())
    });
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
    assert_eq!(cy_core.status().unwrap().quarantined, 0);
    // Bob is out, and his device was told.
    eventually("bob was told the vault is gone", || {
        !t.d_bob.listener.gone.lock().unwrap().is_empty()
    });
}

#[test]
fn a_record_pushed_during_staging_is_restaged_and_the_rotation_commits() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let hooked = Arc::new(AtomicUsize::new(0));
    let during = Arc::new(std::sync::Mutex::new(None));
    {
        // Between staging and the commit, bob pushes a new folder.
        let (bob_core, hooked, during) = (bob_core.clone(), hooked.clone(), during.clone());
        t.ada.follow().after_staging(move || {
            hooked.fetch_add(1, Ordering::SeqCst);
            *during.lock().unwrap() = Some(folder(&bob_core, "During"));
            eventually("bob's folder reached the server", || {
                bob_core.clone().sync().status().unwrap().pending == 0
            });
        });
    }
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);

    assert_eq!(hooked.load(Ordering::SeqCst), 1);
    let during = during.lock().unwrap().clone().unwrap();
    let after = server_records(&t);
    let folder_row = after.iter().find(|r| r.id == during).unwrap();
    assert_eq!(folder_row.key_id, 2, "the late record was re-keyed too");
    assert!(after.iter().all(|r| r.rtype == "overlay" || r.key_id == 2));
    let ada_now = t.ada_core.server_keys().unwrap();
    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
    eventually("ada sees it", || {
        node_name(&t.ada_core, &during).as_deref() == Some("During")
    });
    eventually("bob follows", || bob_core.server_key_id() == Some(2));
    assert_eq!(node_name(&bob_core, &during).as_deref(), Some("During"));
}

#[test]
fn a_credential_created_during_staging_gets_a_fresh_key_from_the_rotation() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    t.add(&t.cy, MemberRole::Editor, all()).unwrap();
    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    let created = Arc::new(std::sync::Mutex::new(None));
    {
        // Between staging and the commit, cy creates a credential under the
        // old keys: the commit is turned away and it is staged afterwards.
        let (cy_core, created) = (cy_core.clone(), created.clone());
        t.ada.follow().after_staging(move || {
            let id = add_credential(&cy_core, "during");
            eventually("cy's credential reached the server", || {
                cy_core.clone().sync().status().unwrap().pending == 0
            });
            let held = keys_held(&cy_core, &[&id]);
            *created.lock().unwrap() = Some((id, held));
        });
    }
    // Bob could read every credential, so every one needs a new key.
    t.m.remove(Trio::id(&t.bob)).unwrap();
    wait_rotated(&t, 2);

    let (id, held) = created.lock().unwrap().take().unwrap();
    let uuid = Uuid::parse_str(&id).unwrap();
    let after = server_records(&t);
    let row: Vec<RecordOut> = after.iter().filter(|r| r.id == id).cloned().collect();
    assert_eq!(row.len(), 1);
    assert_eq!(row[0].key_id, 2, "the late credential was re-keyed");
    let ada_now = t.ada_core.server_keys().unwrap();
    assert_eq!(readable_with(&ada_now, &row), 1);
    // The key it had before the rotation (which bob could have unwrapped
    // from the old copy) opens nothing, even next to the new Vault Key.
    let old_ck = held.cks[&uuid].clone();
    let with_old_ck = VaultKeys::new(ada_now.vk.clone(), 2)
        .with_cks(std::iter::once((uuid, old_ck.clone())).collect());
    assert_eq!(readable_with(&with_old_ck, &row), 0);
    let now_ck = t
        .ada_core
        .with_unlocked(|repo, _, _, _| Ok(repo.credential_keys(&[uuid]).unwrap()))
        .unwrap()
        .remove(&uuid)
        .unwrap();
    assert_ne!(now_ck.as_bytes(), old_ck.as_bytes());
    eventually("cy follows and still reads it", || {
        cy_core.server_key_id() == Some(2)
            && credential_names(&cy_core).contains(&"during".to_owned())
    });
}

#[test]
fn an_offline_member_catches_up_after_a_rotation_and_keeps_an_unsent_edit() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let lab = folder(&t.ada_core, "Lab");
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    eventually("bob has the folder", || {
        node_name(&bob_core, &lab).is_some()
    });
    let token = t
        .d_bob
        .listener
        .tokens
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap_or_else(|| t.bob_token.clone());
    let private = t.bob.keys_copy().unwrap().private_bytes().to_vec();

    // Bob goes offline (the app quits) and edits: the edit stays in his outbox.
    t.bob.sign_out_locally_for_tests();
    bob_core.rename(lab.clone(), "Lab (bob)".into()).unwrap();
    assert_eq!(bob_core.clone().sync().status().unwrap().pending, 1);
    assert_eq!(bob_core.server_key_id(), Some(1));

    // The vault is rotated meanwhile.
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);

    // Bob comes back: his first pull meets records under a key he lacks, so he
    // follows the rotation, reseals his edit under the new key and goes on.
    t.bob.resume(token, Some(private)).unwrap();
    eventually("bob holds key 2", || bob_core.server_key_id() == Some(2));
    eventually("bob's edit reached the server", || {
        bob_core.clone().sync().status().unwrap().pending == 0
            && node_name(&t.ada_core, &lab).as_deref() == Some("Lab (bob)")
    });
    let after = server_records(&t);
    assert!(after.iter().all(|r| r.rtype == "overlay" || r.key_id == 2));
    assert_eq!(
        readable_with(&bob_core.server_keys().unwrap(), &after),
        live_records(&after)
    );
    assert_eq!(credential_names(&bob_core), ["db login", "root login"]);
    let status = bob_core.status().unwrap();
    assert_eq!((status.quarantined, status.unreadable), (0, 0));
    assert!(t.d_bob.listener.trust.lock().unwrap().is_empty());
}

#[test]
fn a_ck_only_editors_unsent_credential_edit_survives_a_rotation_that_gives_it_a_fresh_key() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
        .unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let token = t
        .d_bob
        .listener
        .tokens
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap_or_else(|| t.bob_token.clone());
    let private = t.bob.keys_copy().unwrap().private_bytes().to_vec();
    let held = keys_held(&bob_core, &[&t.root]);

    // Offline, bob renames a credential he holds the key of.
    t.bob.sign_out_locally_for_tests();
    bob_core
        .update_credential(
            t.root.clone(),
            crate::CredentialUpdate {
                name: Some("root (bob)".into()),
                username: None,
                domain: None,
                clear_domain: false,
                secret: None,
                kind: None,
            },
        )
        .unwrap();
    assert_eq!(bob_core.clone().sync().status().unwrap().pending, 1);

    // Cy could read everything, so removing him gives every credential a new key.
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);
    t.bob.resume(token, Some(private)).unwrap();
    eventually("bob's edit reached the server", || {
        bob_core.clone().sync().status().unwrap().pending == 0
            && credential_names(&t.ada_core).contains(&"root (bob)".to_owned())
    });

    // Both of them read it under the keys of the rotation, and the key bob
    // held before opens nothing of it.
    let after = server_records(&t);
    let ada_now = t.ada_core.server_keys().unwrap();
    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
    let bob_now = bob_core.server_keys().unwrap();
    assert_eq!(bob_now.key_id, 2);
    assert_eq!(readable_with(&bob_now, &after), live_records(&after));
    assert_eq!(credential_names(&bob_core), ["db login", "root (bob)"]);
    assert_eq!(readable_with(&held, &after), 0);
    assert_eq!(bob_core.status().unwrap().unreadable, 0);
    assert_eq!(bob_core.status().unwrap().quarantined, 0);
}

#[test]
fn a_member_whose_vault_was_locked_during_a_rotation_moves_to_the_new_keys_when_it_opens() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    bob_core.lock();

    t.m.remove(t.cy.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);
    add_credential(&t.ada_core, "later");

    let handoff = t.bob.unlock_vault(bob_entry.id.clone()).unwrap();
    assert_eq!(bob_core.server_key_id(), Some(2));
    assert_eq!(
        handoff.bytes,
        bob_core.server_keys().unwrap().vk.as_bytes().to_vec(),
        "the vault key to keep is the new one"
    );
    eventually("bob reads everything", || {
        credential_names(&bob_core) == ["db login", "later", "root login"]
    });
    // And it reopens offline from the new cache.
    bob_core.lock();
    t.bob.unlock_vault(bob_entry.id).unwrap();
    assert_eq!(bob_core.server_key_id(), Some(2));
}

#[test]
fn a_departed_members_rotation_is_signed_by_a_manager_and_the_member_is_removed() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let bob_before = keys_held(&bob_core, &[&t.root, &t.db]);

    // A server administrator cuts bob off: no `remove` is signed yet.
    let vault = vault_of(&t);
    t.h.admin(halo_server::admin::remove_member(
        &t.h.server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
        t.bob.user_id(),
    ))
    .unwrap();
    eventually("ada signed the removal and rotated", || {
        key_id_on_server(&t) == 2
    });
    wait_rotated(&t, 2);
    assert_eq!(
        log_kinds(&t.ada_core),
        ["genesis", "add", "add", "remove", "rotate"]
    );
    let state = replay(vault, &t.ada_core.stored_trust().unwrap().log).unwrap();
    assert!(state.member(t.bob.user_id()).is_none());
    assert!(matches!(
        t.ada_core.stored_trust().unwrap().log[3].body(),
        EntryBody::Remove { user } if *user == t.bob.user_id()
    ));
    let after = server_records(&t);
    assert_eq!(readable_with(&bob_before, &after), 0);
    assert!(t.info().members.iter().all(|m| !m.departed));
    // The removal was signed on the server's word: the app is told, once.
    assert_eq!(
        t.d_ada.listener.admin_removed.lock().unwrap().clone(),
        [(t.entry.id.clone(), vec!["bob".to_owned()])]
    );
    assert!(t.d_bob.listener.admin_removed.lock().unwrap().is_empty());
}

/// The administrator's removal arrives while a rotation check is still under
/// way (one that looked before the removal and finds nothing due): the
/// trigger it brings isn't lost, and ada rotates once that check ends.
#[test]
fn a_departure_that_arrives_during_a_rotation_check_is_rotated_after_it() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let vault = vault_of(&t);
    // A check that already looked: no rotation is due by what it saw.
    let check = crate::server_rotation::claim_for_tests(&t.ada, vault);
    // The check before it tells the app it ended just after letting go.
    std::thread::sleep(Duration::from_millis(300));
    let heard = t.d_ada.listener.members_changed.lock().unwrap().len();

    t.h.admin(halo_server::admin::remove_member(
        &t.h.server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
        t.bob.user_id(),
    ))
    .unwrap();
    // Ada's follow pass ran and asked for a rotation, which the check held.
    eventually("ada followed the removal", || {
        t.d_ada.listener.members_changed.lock().unwrap().len() > heard
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(key_id_on_server(&t), 1, "nothing rotated during the check");

    drop(check);
    eventually("ada signed the removal and rotated", || {
        key_id_on_server(&t) == 2
    });
    wait_rotated(&t, 2);
    assert_eq!(
        log_kinds(&t.ada_core),
        ["genesis", "add", "add", "remove", "rotate"]
    );
}

/// The administrator's removal comes while ada's stream is down, so its
/// `members_changed` is lost (the server keeps no events for a closed
/// stream). When her stream is ready again she checks the vault anyway, and
/// signs the removal and rotates with nothing else to set it off.
#[test]
fn a_departure_while_the_stream_is_down_is_rotated_when_it_reconnects() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let vault = vault_of(&t);
    // Whatever the adds set going has ended.
    eventually("ada is idle", || !t.ada.follow().is_rotating(vault));
    std::thread::sleep(Duration::from_millis(300));

    t.ada.stop_sync_for_tests();
    t.h.admin(halo_server::admin::remove_member(
        &t.h.server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
        t.bob.user_id(),
    ))
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(key_id_on_server(&t), 1, "nothing rotated while offline");

    t.ada.restart_sync_for_tests();
    eventually("ada signed the removal and rotated", || {
        key_id_on_server(&t) == 2
    });
    wait_rotated(&t, 2);
    assert_eq!(
        log_kinds(&t.ada_core),
        ["genesis", "add", "add", "remove", "rotate"]
    );
    assert_eq!(
        t.d_ada.listener.admin_removed.lock().unwrap().clone(),
        [(t.entry.id.clone(), vec!["bob".to_owned()])]
    );
}

#[test]
fn narrowing_a_scope_rotates_and_gives_the_narrowed_member_no_new_keys() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
        .unwrap();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    let cy_before = keys_held(&cy_core, &[&t.root]);
    let bob_before = keys_held(&bob_core, &[&t.root, &t.db]);
    assert!(cy_before.cks.len() == 1 && bob_before.cks.len() == 2);

    // Cy loses the one credential he had: the keys rotate.
    t.m.set_credential_sharing(t.root.clone(), vec![t.bob.user_id().to_string()])
        .unwrap();
    assert_eq!(t.member(&t.cy).unwrap().scope, CredentialScope::None);
    wait_rotated(&t, 2);
    assert_eq!(
        log_kinds(&t.ada_core),
        ["genesis", "add", "add", "change", "rotate"]
    );

    // Cy's old VK, CAK-less keys and old credential key open nothing now.
    let after = server_records(&t);
    assert_eq!(readable_with(&cy_before, &after), 0);
    // Bob's Selected scope survives: new grant, credential keys in it, both
    // credentials readable. The one only cy shared had a fresh key; the one cy
    // never held kept its own.
    eventually("bob holds key 2", || bob_core.server_key_id() == Some(2));
    eventually("bob reads both credentials", || {
        credential_names(&bob_core) == ["db login", "root login"]
    });
    let bob_now = bob_core.server_keys().unwrap();
    assert_eq!(bob_now.cks.len(), 2);
    let (root, db) = (
        Uuid::parse_str(&t.root).unwrap(),
        Uuid::parse_str(&t.db).unwrap(),
    );
    assert_ne!(
        bob_now.cks[&root].as_bytes(),
        bob_before.cks[&root].as_bytes()
    );
    assert_eq!(bob_now.cks[&db].as_bytes(), bob_before.cks[&db].as_bytes());
    assert_eq!(readable_with(&bob_now, &after), live_records(&after));
    assert_eq!(bob_core.status().unwrap().unreadable, 0);
    // Cy holds the new vault key but no credential key.
    eventually("cy holds key 2", || cy_core.server_key_id() == Some(2));
    let cy_now = cy_core.server_keys().unwrap();
    assert!(cy_now.cak.is_none() && cy_now.cks.is_empty());
}

#[test]
fn leaving_the_derived_cak_rotates_first_and_the_new_member_cannot_read_credentials() {
    let t = trio();
    let h = &t.h;
    let ada = t.ada.user_id();
    let me = t.ada.keys_copy().unwrap();
    // A slice 2 vault: its CAK is derived from the vault key.
    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
    create_legacy_vault(h, vault, ada, sealed_vk_for(&t.ada, vault, &vk));
    let registry = t.ada.registry().unwrap();
    let entry = registry
        .add_server_entry(vault, &h.server.url(), &t.ada.account_id(), "Legacy")
        .unwrap();
    let core = registry.core(entry.id.clone()).unwrap();
    let (_, cache) = test_vault(&me, ada, vault);
    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
    core.create_server_vault(vault, derived.clone(), &cache, ada)
        .unwrap();
    add_credential(&core, "old login");
    core.set_meta(META_SERVER_GRANT, Some(&sealed_vk_for(&t.ada, vault, &vk)))
        .unwrap();
    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
        .unwrap();
    core.set_meta(crate::server_trust::META_SERVER_LOG, None)
        .unwrap();
    core.set_meta(crate::server_trust::META_SERVER_CHECKPOINT, None)
        .unwrap();
    core.clone()
        .sync()
        .enable_server(&t.ada.sync_label())
        .unwrap();
    t.ada.attach(&entry.id, &core).unwrap();
    eventually("the credential reached the server", || {
        core.clone().sync().status().unwrap().pending == 0
    });
    core.lock();
    // The owner's unlock posts the genesis (key 1, derived CAK 1).
    t.ada.unlock_vault(entry.id.clone()).unwrap();
    let m = t.ada.vault_members(entry.id.clone()).unwrap();
    assert_eq!(log_kinds(&core), ["genesis"]);
    let old_rows = {
        let page = t
            .ada
            .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
            .unwrap();
        page.records
    };
    assert_eq!(readable_with(&derived, &old_rows), live_records(&old_rows));

    // Scope All needs no new keys: a Viewer derives the CAK. No rotation.
    // (Cy joins as a Viewer with None instead, which does.)
    m.search_users("cy".into()).unwrap();
    m.add(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
        .unwrap();

    // The rotation came first: genesis, rotate, then the add.
    assert!(!m.list().unwrap().rotation_due);
    assert_eq!(log_kinds(&core), ["genesis", "rotate", "add"]);
    let state = replay(vault, &core.stored_trust().unwrap().log).unwrap();
    assert_eq!((state.key_id, state.cak_key_id), (2, 2));
    assert!(!m.list().unwrap().rotating);
    let new_keys = core.server_keys().unwrap();
    assert_eq!(new_keys.cak.as_ref().map(|(id, _)| *id), Some(2));
    let rows = t
        .ada
        .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
        .unwrap()
        .records;
    // Neither the old vault key nor the CAK it derives opens anything now.
    assert_eq!(readable_with(&derived, &rows), 0);
    assert_eq!(readable_with(&new_keys, &rows), live_records(&rows));
    // The credential has a fresh key of its own.
    assert_eq!(core.credentials().unwrap().len(), 1);

    // Cy holds the vault key and no credential key: the credential is
    // invisible to him, though his own copy of the vault key is current.
    let attached = t.cy.attach_vault(vault.to_string()).unwrap();
    let cy_core = t.d_cy.registry.core(attached.id).unwrap();
    eventually("cy has the vault", || cy_core.server_key_id() == Some(2));
    let cy_keys = cy_core.server_keys().unwrap();
    assert!(cy_keys.cak.is_none() && cy_keys.cks.is_empty());
    assert_eq!(credential_names(&cy_core), Vec::<String>::new());
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
    // The derived keys never open what is there, whoever holds the vault key.
    assert_eq!(
        readable_with(
            &cy_keys
                .clone()
                .with_derived_cak(derive_cak(&cy_keys.vk, vault)),
            &rows
        ),
        0
    );
}

#[test]
fn a_rotation_waits_for_another_open_rotation_and_runs_when_it_ends() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    let vault = vault_of(&t);
    t.info(); // refreshes the cached log
    let head = t.ada_core.stored_trust().unwrap().log.len() as u64 - 1;
    // Another Manager's rotation is open.
    let rotation = t
        .ada
        .call(|api, access| async move {
            api.start_rotation(
                &access,
                vault,
                &halo_server_api::StartRotationRequest {
                    new_key_id: 2,
                    base_seq: head,
                },
            )
            .await
        })
        .unwrap()
        .rotation_id;
    t.m.remove(t.bob.user_id().to_string()).unwrap();
    eventually("the rotation is waiting", || {
        t.ada.follow().is_rotating(vault)
    });
    std::thread::sleep(Duration::from_millis(700));
    assert!(t.ada.follow().is_rotating(vault), "still waiting");
    assert_eq!(key_id_on_server(&t), 1);
    assert!(t.info().rotating);

    // Their rotation ends (abandoned): ours goes through.
    t.ada
        .call(|api, access| async move { api.abandon_rotation(&access, vault, rotation).await })
        .unwrap();
    wait_rotated(&t, 2);
    assert_eq!(log_kinds(&t.ada_core).last(), Some(&"rotate"));
    // A rotation that is asked for while one is running here is refused (§6.3's
    // synchronous path), and one that isn't due does nothing.
    assert_eq!(key_id_on_server(&t), 2);
}

#[test]
fn a_due_rotation_starts_when_the_manager_unlocks_the_vault() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    // Rotations are paused: the removal is posted and nothing more.
    t.m.remove(t.bob.user_id().to_string()).unwrap();
    assert!(t.info().rotation_due);
    assert_eq!(key_id_on_server(&t), 1);

    t.ada.follow().pause_rotations(false);
    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    wait_rotated(&t, 2);
    assert_eq!(t.ada_core.server_key_id(), Some(2));
}

#[test]
fn a_member_who_is_not_a_manager_does_not_rotate() {
    let t = trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    // A rotation is due, and ada's own app is not running it.
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    assert!(t.info().rotation_due);

    // Bob sees the same due rotation but only a Manager acts on it.
    crate::server_rotation::rotate_if_due(&t.bob, &bob_core, &bob_entry.id);
    eventually("bob heard of the change", || {
        !t.d_bob.listener.members_changed.lock().unwrap().is_empty()
    });
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(key_id_on_server(&t), 1);
    assert!(!t.bob.follow().is_rotating(vault_of(&t)));
    let bob_m = t.bob.vault_members(bob_entry.id).unwrap();
    assert_eq!(
        kind(bob_m.rotate_vault(crate::server_members::RotationReason::Removed)),
        ErrorKind::NotAllowed
    );
}

#[test]
fn widening_a_scope_pulls_the_credential_that_was_hidden() {
    let t = rotating_trio();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    let keys = cy_core.server_keys().unwrap();
    assert_eq!(keys.cks.len(), 1);

    // Ada shares the other credential with him: on the same device it shows
    // without a new grant being opened by hand, the cursor having passed it.
    t.m.set_credential_sharing(t.db.clone(), vec![t.cy.user_id().to_string()])
        .unwrap();
    eventually("the new credential key arrived", || {
        cy_core.server_keys().unwrap().cks.len() == 2
    });
    eventually("the hidden credential is pulled", || {
        credential_names(&cy_core) == ["db login", "root login"]
    });
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
    assert_eq!(key_id_on_server(&t), 1, "widening rotates nothing");
    assert!(!t.info().rotation_due);
}

#[test]
fn a_failed_check_while_following_is_reported_as_a_trust_problem() {
    let t = rotating_trio();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    // Cy's device pinned other keys for ada than the ones she signs with.
    let path = t.d_cy.dir.path().join("pins.json");
    let mut file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let account = t.cy.account_id();
    file["accounts"][account.as_str()][t.ada.user_id().to_string()]["x25519"] =
        serde_json::to_value(halo_server_api::Blob(vec![9; 32])).unwrap();
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

    // Ada posts another entry: cy hears members_changed and refuses to follow.
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    eventually("cy reports the changed key", || {
        !t.d_cy.listener.trust.lock().unwrap().is_empty()
    });
    assert_eq!(
        t.d_cy.listener.trust.lock().unwrap()[0],
        (
            cy_entry.id,
            TrustProblem::KeyChanged {
                username: "ada".into()
            }
        )
    );
}

#[test]
fn a_pinned_key_that_changed_stops_a_rotation_until_that_member_is_removed() {
    let t = rotating_trio();
    t.ada.follow().pause_rotations(true);
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    // Cy's pinned keys on ada's device are replaced behind the app's back.
    let path = t.d_ada.dir.path().join("pins.json");
    let mut file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let account = t.ada.account_id();
    file["accounts"][account.as_str()][t.cy.user_id().to_string()]["x25519"] =
        serde_json::to_value(halo_server_api::Blob(vec![9; 32])).unwrap();
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

    t.m.remove(t.bob.user_id().to_string()).unwrap();
    // Nothing may be sealed to cy under that key: the rotation refuses.
    let err =
        t.m.rotate_vault(crate::server_members::RotationReason::Removed)
            .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::KeyChanged);
    assert_eq!(key_id_on_server(&t), 1);
    // Removing cy is the way out.
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    t.m.rotate_vault(crate::server_members::RotationReason::Removed)
        .unwrap();
    assert_eq!(key_id_on_server(&t), 2);
}

#[test]
fn a_rotation_that_is_not_due_does_nothing_and_one_in_progress_is_refused() {
    let t = trio();
    t.m.rotate_vault(crate::server_members::RotationReason::Removed)
        .unwrap();
    assert_eq!(key_id_on_server(&t), 1);
    assert_eq!(log_kinds(&t.ada_core), ["genesis"]);
    let guard_held = crate::server_rotation::hold_for_tests(&t.ada, vault_of(&t));
    assert!(t.info().rotating);
    let err =
        t.m.rotate_vault(crate::server_members::RotationReason::DerivedCak)
            .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Invalid);
    drop(guard_held);
    assert!(!t.info().rotating);
}

/// Runs `f` on another thread while the test holds `account`'s key lock for
/// `vault`: it must wait for the lock, and finish once it is released.
pub(crate) fn waits_for_the_key_lock<T: Send + 'static>(
    account: &crate::ServerAccount,
    vault: Uuid,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let key_lock = account.follow().key_lock(vault);
    let held = key_lock.lock().unwrap();
    let worker = std::thread::spawn(f);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!worker.is_finished(), "it didn't wait for the key lock");
    drop(held);
    worker.join().unwrap()
}

fn rename_credential(core: &HaloCore, id: &str, name: &str) {
    core.update_credential(
        id.to_owned(),
        crate::CredentialUpdate {
            name: Some(name.into()),
            username: None,
            domain: None,
            clear_domain: false,
            secret: None,
            kind: None,
        },
    )
    .unwrap();
}

/// A fetch that started before a rotation and is stored after it (the race
/// the key lock closes) can't move the vault's cache back: the grant stays on
/// the new generation and the checkpoint stays on the newest log entry.
#[test]
fn a_stale_refresh_racing_a_rekey_cannot_roll_the_vault_back() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let vault = vault_of(&t);
    let me = t.ada.keys_copy().unwrap();
    // The slow fetch: the verified grant and log as they were.
    let before = t.ada_core.stored_trust().unwrap();
    let stale = t
        .ada
        .fetch_trust(vault, &before, Some(&t.ada_core), &me)
        .unwrap();
    assert_eq!(stale.cache.grant.key_id, 1);

    t.m.remove(t.cy.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);
    let after = t.ada_core.stored_trust().unwrap();
    let checkpoint = after.checkpoint.unwrap();
    assert_eq!(after.grant.as_ref().unwrap().key_id, 2);
    assert!(checkpoint.seq > before.checkpoint.unwrap().seq);

    // Storing the slow answer now changes nothing.
    t.ada_core
        .save_trust_cache(&stale.cache, t.ada.user_id())
        .unwrap();
    let still = t.ada_core.stored_trust().unwrap();
    assert_eq!(still.grant.as_ref().unwrap().key_id, 2);
    assert_eq!(still.checkpoint, Some(checkpoint));
    assert_eq!(still.log, after.log);
    // The members screen, which fetches and stores, goes on working and the
    // checkpoint only ever moves forward.
    t.m.list().unwrap();
    let last = t.ada_core.stored_trust().unwrap().checkpoint.unwrap();
    assert!(last.seq >= checkpoint.seq);
}

#[test]
fn unlocking_fetches_and_stores_under_the_vault_key_lock() {
    let t = rotating_trio();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    cy_core.lock();
    let (cy, id) = (t.cy.clone(), entry.id.clone());
    waits_for_the_key_lock(&t.cy, vault_of(&t), move || cy.unlock_vault(id)).unwrap();
    assert_eq!(cy_core.state(), crate::VaultState::Unlocked);
}

/// A scope widened while the vault was locked is first seen by the unlock
/// (it fetches and stores the new grant before the vault opens): the pull
/// starts over then, or the credential hidden before would never arrive.
#[test]
fn a_widening_seen_first_by_unlock_pulls_the_hidden_credential() {
    let t = rotating_trio();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let (entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    cy_core.lock();
    t.m.set_credential_sharing(t.db.clone(), vec![t.cy.user_id().to_string()])
        .unwrap();
    // The locked vault ignores the event; it only follows once opened.
    std::thread::sleep(Duration::from_millis(300));
    t.cy.unlock_vault(entry.id).unwrap();
    eventually("the hidden credential is pulled", || {
        credential_names(&cy_core) == ["db login", "root login"]
    });
    assert_eq!(cy_core.server_keys().unwrap().cks.len(), 2);
    assert_eq!(cy_core.status().unwrap().unreadable, 0);
}

/// A Selected Editor's unsent edits of two credentials survive a rotation
/// that gives one of them a fresh key (the other keeps its key): both end up
/// readable by the Editor and by the Manager.
#[test]
fn a_selected_editors_pending_edits_survive_a_rotation_that_freshens_one_ck() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
        .unwrap();
    t.add(&t.cy, MemberRole::Viewer, selected(&[&t.root]))
        .unwrap();
    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let token = t
        .d_bob
        .listener
        .tokens
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap_or_else(|| t.bob_token.clone());
    let private = t.bob.keys_copy().unwrap().private_bytes().to_vec();
    let held = keys_held(&bob_core, &[&t.root, &t.db]);
    let (root, db) = (
        Uuid::parse_str(&t.root).unwrap(),
        Uuid::parse_str(&t.db).unwrap(),
    );

    // Offline, bob renames both credentials.
    t.bob.sign_out_locally_for_tests();
    rename_credential(&bob_core, &t.root, "root (bob)");
    rename_credential(&bob_core, &t.db, "db (bob)");
    assert_eq!(bob_core.clone().sync().status().unwrap().pending, 2);

    // Cy loses root: only root gets a new key.
    t.m.change(
        t.cy.user_id().to_string(),
        MemberRole::Viewer,
        CredentialScope::None,
    )
    .unwrap();
    wait_rotated(&t, 2);
    t.bob.resume(token, Some(private)).unwrap();
    eventually("both edits reached the server", || {
        bob_core.clone().sync().status().unwrap().pending == 0
            && credential_names(&t.ada_core) == ["db (bob)", "root (bob)"]
    });

    let after = server_records(&t);
    let now = bob_core.server_keys().unwrap();
    assert_eq!(now.key_id, 2);
    assert_ne!(
        now.cks[&root].as_bytes(),
        held.cks[&root].as_bytes(),
        "root's key is fresh"
    );
    assert_eq!(
        now.cks[&db].as_bytes(),
        held.cks[&db].as_bytes(),
        "db's key is kept"
    );
    let ada_now = t.ada_core.server_keys().unwrap();
    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
    assert_eq!(readable_with(&now, &after), live_records(&after));
    assert_eq!(credential_names(&bob_core), ["db (bob)", "root (bob)"]);
    assert_eq!(bob_core.status().unwrap().unreadable, 0);
    assert_eq!(bob_core.status().unwrap().quarantined, 0);
}

/// Records that name a key generation far beyond what the signed log reached
/// can't pause a vault for good: the follow pass finds the verified grant
/// doesn't hold that generation, reports `KeysMismatch` and the sync goes on
/// with the keys held (what it can't open stays aside).
#[test]
fn a_record_under_a_key_generation_that_cant_exist_does_not_pause_the_vault() {
    let t = rotating_trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let vault = vault_of(&t);
    let root = t.root.clone();
    tamper(&t.h, move |conn| {
        conn.execute(
            "UPDATE records SET key_id = 99 WHERE vault_id = ?1 AND id = ?2",
            rusqlite::params![vault, root],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    // A pull from the start meets the lie.
    assert_eq!(t.bob.with_driver(|d| d.repull(vault)), Some(true));
    eventually("bob reports the keys", || {
        !t.d_bob.listener.trust.lock().unwrap().is_empty()
    });
    assert_eq!(
        t.d_bob.listener.trust.lock().unwrap()[0],
        (entry.id, TrustProblem::KeysMismatch)
    );
    // The vault is not stuck: what ada adds next arrives, on the keys held.
    add_credential(&t.ada_core, "late login");
    eventually("the sync went on", || {
        credential_names(&bob_core).contains(&"late login".to_owned())
    });
    assert_eq!(bob_core.server_key_id(), Some(1));
    assert_eq!(bob_core.state(), crate::VaultState::Unlocked);
}
