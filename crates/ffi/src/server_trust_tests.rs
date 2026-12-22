//! The trust checks end to end, against the in-process server: a vault's
//! signed member list, pins and commitments (shared-vault spec §3, §4.4,
//! §4.5, §6.2). Each failure is a distinct error kind and leaves the vault
//! closed.

use std::sync::Arc;

use halo_core_store::VaultKeys;
use halo_core_vault::{derive_cak, seal_cak, seal_vault_key, VaultKey};
use halo_server_api::Blob;
use halo_vault_log::Checkpoint;
use uuid::Uuid;

use crate::server_testing::{eventually, Device, Harness};
use crate::server_trust::{
    encode_checkpoint, head_of, test_vault, PinStore, META_SERVER_CHECKPOINT, META_SERVER_LOG,
};
use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
use crate::sync_e2e::{fetch, send, Server as CloudZone};
use crate::{
    CredentialInput, ErrorKind, HaloCore, HaloError, SecretInput, ServerAccount, SyncEngine,
    VaultState,
};

fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
    r.err().expect("expected an error").kind()
}

fn add_credential(core: &HaloCore, name: &str) {
    core.create_credential(CredentialInput {
        name: name.into(),
        username: "root".into(),
        domain: None,
        secret: SecretInput::Password {
            password: "hunter2".into(),
        },
    })
    .unwrap();
}

fn credential_names(core: &HaloCore) -> Vec<String> {
    core.credentials()
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect()
}

/// The CAK generation the unlocked vault's repository holds.
/// The Personal Key the unlocked vault holds.
fn pk_of(core: &HaloCore) -> Option<Vec<u8>> {
    core.with_unlocked(|repo, _, _, _| Ok(repo.keys().pk.as_ref().map(|pk| pk.as_bytes().to_vec())))
        .unwrap()
}

fn cak_id(core: &HaloCore) -> Option<u32> {
    core.with_unlocked(|repo, _, _, _| Ok(repo.keys().cak.as_ref().map(|(id, _)| *id)))
        .unwrap()
}

/// Runs `f` on the server's database, as a hostile or broken server would.
pub(crate) fn tamper(
    h: &Harness,
    f: impl FnOnce(&rusqlite::Connection) -> Result<(), halo_server::StoreError> + Send + 'static,
) {
    h.admin(
        h.server
            .state
            .db()
            .run(move |conn| -> Result<(), halo_server::StoreError> { f(conn) }),
    )
    .unwrap();
}

pub(crate) fn sql_err(e: rusqlite::Error) -> halo_server::StoreError {
    halo_server::StoreError::from(e)
}

struct Two {
    h: Harness,
    mac: Device,
    phone: Device,
    a: Arc<ServerAccount>,
    b: Arc<ServerAccount>,
}

/// One user on two devices, both with the key pair unlocked.
fn two_devices() -> Two {
    let h = Harness::new();
    let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
    let a = h.sign_in(&mac).account;
    a.setup_key_pair("pw".into()).unwrap();
    let b = h.sign_in(&phone).account;
    b.unlock_key_pair("pw".into()).unwrap();
    Two {
        h,
        mac,
        phone,
        a,
        b,
    }
}

/// A slice 2 vault: a grant and no log.
pub(crate) fn create_legacy_vault(h: &Harness, vault: Uuid, owner: Uuid, wrapped_vk: Vec<u8>) {
    h.admin(
        h.server
            .state
            .db()
            .run(move |conn| -> Result<(), halo_server::StoreError> {
                let tx = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(sql_err)?;
                halo_server::store::create_vault(&tx, vault, owner, &wrapped_vk, 1_700_000_000)?;
                tx.commit().map_err(sql_err)?;
                Ok(())
            }),
    )
    .unwrap();
}

pub(crate) fn sealed_vk_for(a: &ServerAccount, vault: Uuid, vk: &VaultKey) -> Vec<u8> {
    let public = a.keys_copy().unwrap().public();
    seal_vault_key(&public, vault, a.user_id(), vk).unwrap()
}

#[test]
fn a_new_vault_is_signed_attached_unlocked_and_unlocked_offline() {
    let Two {
        h,
        mac,
        phone,
        a,
        b,
    } = two_devices();
    let entry = a.create_vault("Team".into()).unwrap();
    let core_a = mac.registry.core(entry.id.clone()).unwrap();
    // The vault's own repository uses the random CAK from the start.
    assert_eq!(cak_id(&core_a), Some(2));
    add_credential(&core_a, "root login");

    // The signed genesis and the grant are cached next to each other; the
    // creator's key is pinned, unverified.
    let stored = core_a.stored_trust().unwrap();
    assert_eq!(stored.log.len(), 1);
    assert_eq!(stored.checkpoint, head_of(&stored.log));
    let grant = stored.grant.unwrap();
    assert_eq!((grant.key_id, grant.cak_key_id), (1, 2));
    let pin = a.pins().unwrap().get(a.user_id()).unwrap().unwrap();
    assert!(!pin.verified && pin.first_seen > 0);
    assert!(mac.dir.path().join("pins.json").exists());

    // A second device verifies the log and reads the credential, framed under that CAK.
    let attached = b.attach_vault(entry.id.clone()).unwrap();
    let core_b = phone.registry.core(attached.id.clone()).unwrap();
    assert_eq!(cak_id(&core_b), Some(2));
    // Both devices derive the same Personal Key from the user's key pair; no
    // grant carries it.
    let vault_id = core_a.header_vault_id().unwrap();
    let derived = a.keys_copy().unwrap().personal_key(vault_id, a.user_id());
    assert_eq!(
        pk_of(&core_a).as_deref(),
        Some(derived.as_bytes().as_slice())
    );
    assert_eq!(pk_of(&core_b), pk_of(&core_a));
    eventually("the phone pulled", || {
        credential_names(&core_b) == ["root login"]
    });
    assert_eq!(core_b.status().unwrap().unreadable, 0);
    assert_eq!(
        core_b.stored_trust().unwrap().log,
        core_a.stored_trust().unwrap().log
    );

    // Unlock again online, then offline from the cache (the server is gone).
    core_b.lock();
    b.unlock_vault(attached.id.clone()).unwrap();
    assert_eq!(credential_names(&core_b), ["root login"]);
    core_b.lock();
    let crate::server_testing::Harness { server, rt, .. } = h;
    rt.block_on(server.stop());
    let key = b.unlock_vault(attached.id.clone()).unwrap();
    assert_eq!(key.bytes.len(), 32);
    assert_eq!(core_b.state(), VaultState::Unlocked);
    assert_eq!(credential_names(&core_b), ["root login"]);
    assert_eq!(cak_id(&core_b), Some(2));
    assert_eq!(
        core_b.stored_trust().unwrap().checkpoint,
        core_a.stored_trust().unwrap().checkpoint
    );
}

#[test]
fn keys_that_dont_match_the_signed_commitments_are_refused() {
    let t = two_devices();
    let entry = t.a.create_vault("Team".into()).unwrap();
    let vault = Uuid::parse_str(&entry.id).unwrap();
    let core_a = t.mac.registry.core(entry.id.clone()).unwrap();
    let me = t.a.keys_copy().unwrap();
    let pins = t.a.pins().unwrap();
    core_a.lock();

    // A cached grant with another vault key, or another CAK, sealed correctly
    // to the user: offline it is refused by the commitments.
    let good = core_a.stored_trust().unwrap().grant.unwrap();
    let mut swapped_vk = good.clone();
    swapped_vk.wrapped_vk = Blob(sealed_vk_for(&t.a, vault, &VaultKey::generate()));
    let mut swapped_cak = good.clone();
    swapped_cak.wrapped_cak = Some(Blob(
        seal_cak(&me.public(), vault, t.a.user_id(), &VaultKey::generate()).unwrap(),
    ));
    for bad in [swapped_vk, swapped_cak] {
        core_a
            .set_meta(META_SERVER_GRANT, Some(&serde_json::to_vec(&bad).unwrap()))
            .unwrap();
        assert_eq!(
            kind(core_a.unlock_with_grant(&me, &pins)),
            ErrorKind::KeysMismatch
        );
        assert_eq!(core_a.state(), VaultState::Locked);
    }
    core_a
        .set_meta(META_SERVER_GRANT, Some(&serde_json::to_vec(&good).unwrap()))
        .unwrap();
    core_a.unlock_with_grant(&me, &pins).unwrap();
    core_a.lock();

    // The server serves another vault key: unlocking refreshes from it and
    // refuses; so does a device attaching.
    let other_vk = sealed_vk_for(&t.a, vault, &VaultKey::generate());
    tamper(&t.h, move |conn| {
        conn.execute(
            "UPDATE grants SET wrapped_vk = ?1 WHERE vault_id = ?2",
            rusqlite::params![other_vk, vault],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(
        kind(t.a.unlock_vault(entry.id.clone())),
        ErrorKind::KeysMismatch
    );
    assert_eq!(core_a.state(), VaultState::Locked);
    assert_eq!(
        kind(t.b.attach_vault(entry.id.clone())),
        ErrorKind::KeysMismatch
    );
    assert!(t.phone.registry.vaults().is_empty());
    // Nothing the refused fetch saw was cached.
    assert_eq!(core_a.stored_trust().unwrap().grant.unwrap(), good);
}

#[test]
fn a_rolled_back_or_forked_member_list_is_refused() {
    let t = two_devices();
    let entry = t.a.create_vault("Team".into()).unwrap();
    let core_a = t.mac.registry.core(entry.id.clone()).unwrap();
    let me = t.a.keys_copy().unwrap();
    let pins = t.a.pins().unwrap();
    let head = head_of(&core_a.stored_trust().unwrap().log).unwrap();
    core_a.lock();

    // This device saw entry 5; the server's log ends at 0.
    for checkpoint in [
        Checkpoint {
            seq: 5,
            hash: [9; 32],
        },
        // Or has another entry 0.
        Checkpoint {
            seq: 0,
            hash: [9; 32],
        },
    ] {
        core_a
            .set_meta(
                META_SERVER_CHECKPOINT,
                Some(&encode_checkpoint(&checkpoint)),
            )
            .unwrap();
        assert_eq!(
            kind(t.a.unlock_vault(entry.id.clone())),
            ErrorKind::MemberLogMismatch
        );
        assert_eq!(
            kind(core_a.unlock_with_grant(&me, &pins)),
            ErrorKind::MemberLogMismatch
        );
        assert_eq!(core_a.state(), VaultState::Locked);
    }

    // A server whose entry 0 differs from the cached one (a forked log).
    core_a
        .set_meta(META_SERVER_CHECKPOINT, Some(&encode_checkpoint(&head)))
        .unwrap();
    let other = test_vault(&me, t.a.user_id(), Uuid::parse_str(&entry.id).unwrap()).1;
    core_a
        .set_meta(
            META_SERVER_LOG,
            Some(&crate::server_trust::encode_log(&other.log)),
        )
        .unwrap();
    assert_eq!(
        kind(t.a.unlock_vault(entry.id.clone())),
        ErrorKind::MemberLogMismatch
    );

    // Back to the truth: it opens, and a damaged checkpoint is not ignored.
    core_a
        .set_meta(
            META_SERVER_LOG,
            Some(&crate::server_trust::encode_log(&server_log(&t, &entry.id))),
        )
        .unwrap();
    t.a.unlock_vault(entry.id.clone()).unwrap();
    core_a.lock();
    core_a
        .set_meta(META_SERVER_CHECKPOINT, Some(b"short"))
        .unwrap();
    assert_eq!(kind(t.a.unlock_vault(entry.id)), ErrorKind::Corrupt);
}

/// The server's log for a vault, decoded.
fn server_log(t: &Two, vault: &str) -> Vec<halo_vault_log::LogEntry> {
    let vault = Uuid::parse_str(vault).unwrap();
    let reply =
        t.a.call(|api, access| async move { api.log(&access, vault, None).await })
            .unwrap();
    reply
        .entries
        .into_iter()
        .map(|b| halo_vault_log::LogEntry::from_bytes(b.as_bytes()).unwrap())
        .collect()
}

#[test]
fn a_changed_pinned_key_closes_the_vault_and_names_the_user() {
    let t = two_devices();
    let entry = t.a.create_vault("Team".into()).unwrap();
    let ada = t.a.user_id();
    // This device pinned other keys for that user earlier (say, from a search).
    let phone_pins = t.b.pins().unwrap();
    phone_pins
        .observe_all(
            &std::collections::BTreeMap::from([(
                ada,
                halo_vault_log::PublicKeys {
                    x25519: [7; 32],
                    ed25519: [8; 32],
                },
            )]),
            &std::collections::HashMap::from([(ada, "ada".to_owned())]),
        )
        .unwrap();
    let err = t.b.attach_vault(entry.id.clone()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::KeyChanged);
    assert!(err.to_string().contains("ada"), "{err}");
    assert!(t.phone.registry.vaults().is_empty());
    // The warning is stored in pins.json and survives a relaunch.
    let stored = PinStore::new(t.phone.dir.path(), &t.b.account_id())
        .get(ada)
        .unwrap()
        .unwrap();
    assert!(stored.changed.is_some());
    let text = std::fs::read_to_string(t.phone.dir.path().join("pins.json")).unwrap();
    assert!(text.contains("changed"));
    // The pinned keys are kept: it keeps failing.
    assert_eq!(kind(t.b.attach_vault(entry.id)), ErrorKind::KeyChanged);
}

#[test]
fn an_empty_log_is_a_legacy_vault_its_owner_starts_and_other_devices_verify() {
    let t = two_devices();
    let ada = t.a.user_id();
    let me = t.a.keys_copy().unwrap();
    // A slice 2 vault: the server has the grant and no log; the device has
    // the old cache (the bare sealed vault key) and credentials framed under
    // the derived CAK.
    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
    let wrapped = sealed_vk_for(&t.a, vault, &vk);
    create_legacy_vault(&t.h, vault, ada, wrapped.clone());
    let registry = t.a.registry().unwrap();
    let entry = registry
        .add_server_entry(vault, &t.h.server.url(), &t.a.account_id(), "Legacy")
        .unwrap();
    let core = registry.core(entry.id.clone()).unwrap();
    let (_, cache) = test_vault(&me, ada, vault);
    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
    core.create_server_vault(vault, derived, &cache, ada)
        .unwrap();
    add_credential(&core, "old login");
    core.set_meta(META_SERVER_GRANT, Some(&wrapped)).unwrap();
    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
        .unwrap();
    core.set_meta(META_SERVER_LOG, None).unwrap();
    core.set_meta(META_SERVER_CHECKPOINT, None).unwrap();
    core.clone()
        .sync()
        .enable_server(&t.a.sync_label())
        .unwrap();
    t.a.attach(&entry.id, &core).unwrap();
    assert_eq!(cak_id(&core), Some(1));
    let log_len =
        || {
            t.h.admin(t.h.server.state.db().run(
                move |conn| -> Result<u64, halo_server::StoreError> {
                    halo_server::store::log_len(conn, vault)
                },
            ))
            .unwrap()
        };
    assert_eq!(log_len(), 0);
    eventually("the credential reached the server", || {
        core.clone().sync().status().unwrap().pending == 0
    });
    core.lock();

    // Offline, with only the old cache, the vault can't be verified.
    assert_eq!(
        kind(core.unlock_with_grant(&me, &t.a.pins().unwrap())),
        ErrorKind::Invalid
    );
    // Online, the owner's first unlock signs and posts the genesis (key 1,
    // derived CAK 1) and opens the vault with it.
    t.a.unlock_vault(entry.id.clone()).unwrap();
    assert_eq!(log_len(), 1);
    assert_eq!(cak_id(&core), Some(1));
    assert_eq!(credential_names(&core), ["old login"]);
    let stored = core.stored_trust().unwrap();
    assert_eq!(stored.log.len(), 1);
    assert_eq!(stored.grant.unwrap().cak_key_id, 1);

    // The owner's other device verifies that genesis against the owner's key.
    let attached = t.b.attach_vault(vault.to_string()).unwrap();
    let core_b = t.phone.registry.core(attached.id).unwrap();
    assert_eq!(cak_id(&core_b), Some(1));
    eventually("the phone pulled", || {
        credential_names(&core_b) == ["old login"]
    });
    assert_eq!(log_len(), 1);

    // Two devices racing to start the log: the loser's genesis is refused
    // with log_conflict and the winner's is fetched and verified instead.
    let summary = t.b.vault_summary(vault).unwrap();
    let racing =
        t.b.start_log(vault, &summary, Some(&core_b), &t.b.keys_copy().unwrap())
            .unwrap();
    assert_eq!(racing, stored.log);
    assert_eq!(log_len(), 1);

    // Only the owner can start a log; anyone else is told to ask them.
    let mut not_mine = summary.clone();
    not_mine.owner_id = Uuid::new_v4();
    let err =
        t.b.start_log(vault, &not_mine, None, &t.b.keys_copy().unwrap())
            .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Invalid);
    assert!(err.to_string().contains("Ask its owner"), "{err}");
}

/// A server that hands the legacy owner a vault key that doesn't open the
/// vault's own data gets no genesis signed for it, and neither does a server
/// that merely filters or empties the first page: a device that is attaching
/// has nothing of its own to check the key against, so it refuses and asks
/// for the vault to be opened once on a device that has it.
#[test]
fn a_legacy_genesis_is_never_signed_for_a_key_only_the_server_vouched_for() {
    let t = two_devices();
    let ada = t.a.user_id();
    let refused = |vault: Uuid| {
        let err = t.a.attach_vault(vault.to_string()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Invalid);
        assert!(
            matches!(
                err,
                HaloError::Failed {
                    retryable: true,
                    ..
                }
            ),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains("Open this vault once on a device that already has it"),
            "{err}"
        );
        assert!(server_log(&t, &vault.to_string()).is_empty(), "no genesis");
    };

    // An empty first page: a vault with nothing in it yet, or one a server
    // hides the records of.
    let (empty, vk) = (Uuid::new_v4(), VaultKey::generate());
    create_legacy_vault(&t.h, empty, ada, sealed_vk_for(&t.a, empty, &vk));
    refused(empty);

    // A record sealed under some other key: the old check would have found
    // the key wrong; it is refused the same way, never signed for.
    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
    create_legacy_vault(&t.h, vault, ada, sealed_vk_for(&t.a, vault, &vk));
    let other = VaultKey::generate();
    let envelope = {
        let aad = halo_core_vault::RecordAad {
            record_id: Uuid::new_v4(),
            record_type: "node",
            schema_version: 2,
        };
        (
            aad.record_id,
            halo_core_vault::seal(&other, 1, &aad, b"{}").unwrap(),
        )
    };
    let push = halo_server_api::PushRequest {
        records: vec![halo_server_api::RecordIn {
            id: envelope.0.to_string(),
            rtype: "node".into(),
            schema: 2,
            base_seq: 0,
            envelope: Blob(envelope.1.to_bytes()),
            deleted: false,
            key_id: 1,
        }],
    };
    t.a.call(|api, access| {
        let push = push.clone();
        async move { api.push(&access, vault, &push).await }
    })
    .unwrap();
    refused(vault);

    // A device that has the vault can still check the key against it.
    let (me, registry) = (t.a.keys_copy().unwrap(), t.a.registry().unwrap());
    let entry = registry
        .add_server_entry(vault, &t.h.server.url(), &t.a.account_id(), "Legacy")
        .unwrap();
    let core = registry.core(entry.id).unwrap();
    let (_, cache) = test_vault(&me, ada, vault);
    let wrong = VaultKeys::new(VaultKey::generate(), 1);
    core.create_server_vault(vault, wrong, &cache, ada).unwrap();
    let summary = t.a.vault_summary(vault).unwrap();
    let err =
        t.a.start_log(vault, &summary, Some(&core), &me)
            .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::WrongVaultKey);
    assert!(server_log(&t, &vault.to_string()).is_empty());
}

/// A stale answer (one fetched before a newer one was stored) can't move the
/// trust cache back: the stored checkpoint never decreases, and a grant of an
/// older key generation than the repository holds is refused.
#[test]
fn the_trust_cache_never_moves_back() {
    let t = two_devices();
    // As below: no removal or rotation of the made-up member joins the log.
    t.a.follow().pause_rotations(true);
    let entry = t.a.create_vault("Team".into()).unwrap();
    let vault = Uuid::parse_str(&entry.id).unwrap();
    let core = t.mac.registry.core(entry.id.clone()).unwrap();
    let (me, ada) = (t.a.keys_copy().unwrap(), t.a.user_id());
    let old = core.stored_trust().unwrap();
    let old_cache = crate::server_trust::TrustCache {
        grant: old.grant.clone().unwrap(),
        log: old.log.clone(),
    };

    // The log grows by one entry and the device stores it.
    core.lock();
    let first = signed_add(&me, ada, &old.log, vault, 11);
    let appended = first.clone();
    tamper(&t.h, move |conn| {
        halo_server::store::append_log(
            conn,
            vault,
            &[appended],
            &halo_server::audit::AuditActor::system(),
            1_700_000_100,
        )?;
        Ok(())
    });
    t.a.unlock_vault(entry.id.clone()).unwrap();
    let newer = core.stored_trust().unwrap();
    assert_eq!(newer.checkpoint.unwrap().seq, 1);

    // A slow answer built from the shorter log arrives afterwards: ignored.
    core.save_trust_cache(&old_cache, ada).unwrap();
    let after = core.stored_trust().unwrap();
    assert_eq!(after.log, newer.log);
    assert_eq!(after.checkpoint, newer.checkpoint);
    // Locked as well.
    core.lock();
    core.save_trust_cache(&old_cache, ada).unwrap();
    assert_eq!(core.stored_trust().unwrap().checkpoint, newer.checkpoint);

    // Unlocked on key generation 2, a longer log under the generation-1 grant
    // is refused too.
    core.unlock_with_grant(&me, &t.a.pins().unwrap()).unwrap();
    let keys = core.server_keys().unwrap();
    core.adopt_server_keys(VaultKeys { key_id: 2, ..keys })
        .unwrap();
    let mut longer = newer.log.clone();
    longer.push(signed_add(&me, ada, &newer.log, vault, 12));
    let stale_grant = crate::server_trust::TrustCache {
        grant: old.grant.clone().unwrap(),
        log: longer,
    };
    core.save_trust_cache(&stale_grant, ada).unwrap();
    assert_eq!(core.stored_trust().unwrap().checkpoint, newer.checkpoint);
    // The same answer for the current generation is stored.
    let mut grant = old.grant.unwrap();
    grant.key_id = 2;
    core.save_trust_cache(
        &crate::server_trust::TrustCache {
            grant,
            log: stale_grant.log.clone(),
        },
        ada,
    )
    .unwrap();
    assert_eq!(core.stored_trust().unwrap().checkpoint.unwrap().seq, 2);
}

fn icloud_round(sync: &SyncEngine, seen: &mut u64, zone: &mut CloudZone) {
    fetch(sync, seen, zone);
    sync.initial_fetch_done().unwrap();
    send(sync, zone);
}

#[test]
fn credentials_stay_readable_through_move_to_server() {
    let h = Harness::new();
    let mut zone = CloudZone::default();
    let (mac, phone, ipad) = (
        Device::new("Mac"),
        Device::new("iPhone"),
        Device::new("iPad"),
    );

    // The Mac's iCloud vault, with a credential framed under the derived
    // CAK, joined by the phone.
    let entry_m = mac.registry.add_icloud().unwrap();
    let core_m = mac.registry.core(entry_m.id.clone()).unwrap();
    core_m.create_vault("pw".into()).unwrap();
    core_m.set_vault_name("Home".into()).unwrap();
    add_credential(&core_m, "root login");
    assert_eq!(cak_id(&core_m), Some(1));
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
    assert_eq!(credential_names(&core_p), ["root login"]);

    // The Mac moves it: the server's copy is under the new CAK, the local one
    // and iCloud's are as they were until the switch.
    let a = h.sign_in(&mac).account;
    a.setup_key_pair("server pw".into()).unwrap();
    a.move_vault_to_server(entry_m.id.clone()).unwrap();
    assert_eq!(cak_id(&core_m), Some(1));
    assert_eq!(credential_names(&core_m), ["root login"]);
    icloud_round(&sync_m, &mut seen_m, &mut zone);
    a.finish_move_to_server(entry_m.id.clone()).unwrap();
    assert!(core_m.has_icloud_copy().unwrap());
    // An unlocked vault takes the server's keys at once.
    assert_eq!(cak_id(&core_m), Some(2));
    assert_eq!(credential_names(&core_m), ["root login"]);
    assert_eq!(core_m.status().unwrap().unreadable, 0);
    let stored = core_m.stored_trust().unwrap();
    assert_eq!(stored.log.len(), 1);
    assert_eq!(stored.grant.unwrap().cak_key_id, 2);

    // The phone converts and reads it (and unlocked, takes the new keys).
    icloud_round(&sync_p, &mut seen_p, &mut zone);
    let b = h.sign_in(&phone).account;
    b.unlock_key_pair("server pw".into()).unwrap();
    b.convert_moved_vault(entry_p.id.clone()).unwrap();
    assert_eq!(cak_id(&core_p), Some(2));
    assert_eq!(credential_names(&core_p), ["root login"]);

    // A third device attaches the server vault: what the Mac uploaded is
    // readable, and later edits and new credentials pass both ways.
    let c = h.sign_in(&ipad).account;
    c.unlock_key_pair("server pw".into()).unwrap();
    let attached = c.attach_vault(entry_m.id.clone()).unwrap();
    let core_c = ipad.registry.core(attached.id).unwrap();
    assert_eq!(cak_id(&core_c), Some(2));
    eventually("the iPad pulled the credential", || {
        credential_names(&core_c) == ["root login"] && core_c.status().unwrap().unreadable == 0
    });
    add_credential(&core_c, "from the iPad");
    eventually("the Mac got it", || {
        credential_names(&core_m).len() == 2 && core_m.status().unwrap().unreadable == 0
    });
    assert_eq!(core_m.state(), VaultState::Unlocked);
}

/// A moved vault that was locked at the switch re-frames its credentials
/// when it next unlocks as a server vault.
#[test]
fn a_locked_moved_vault_is_reframed_at_its_next_unlock() {
    let dir = tempfile::tempdir().unwrap();
    let core = HaloCore::open_with_kdf(dir.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
        .unwrap();
    let info = core.create_vault("pw".into()).unwrap();
    add_credential(&core, "root login");
    core.lock();
    let vk = VaultKey::from_slice(&info.key.bytes).unwrap();
    // The server vault's keys: the same VK, a random CAK (generation 2).
    let keys = VaultKeys::new(vk, 1).with_cak(2, VaultKey::generate());
    let header = core.locked_header().unwrap();
    core.install_with(&header, move |_| keys, true).unwrap();
    assert_eq!(cak_id(&core), Some(2));
    assert_eq!(credential_names(&core), ["root login"]);
    assert_eq!(core.status().unwrap().unreadable, 0);
    // The vault key alone (a Local vault) reads it no more, which is why an
    // export re-frames: see `backup`.
    core.lock();
    core.unlock_with_key(info.key.bytes.clone()).unwrap();
    assert_eq!(credential_names(&core), Vec::<String>::new());
    assert_eq!(core.status().unwrap().unreadable, 1);
}

/// The next log entry of `vault`, an `add` of an unknown viewer signed by `me`
/// (the server's store doesn't check signatures; the device does).
pub(crate) fn signed_add(
    me: &halo_core_vault::UserKeyPair,
    signer: Uuid,
    log: &[halo_vault_log::LogEntry],
    vault: Uuid,
    seed: u8,
) -> halo_vault_log::LogEntry {
    use halo_vault_log::{EntryBody, PublicKeys, Role, Scope};
    let state = halo_vault_log::replay(vault, log).unwrap();
    let unsigned = state.next_entry(
        signer,
        1_700_000_100,
        EntryBody::Add {
            user: Uuid::from_u128(u128::from(seed)),
            keys: PublicKeys {
                x25519: [seed; 32],
                ed25519: [seed.wrapping_add(1); 32],
            },
            role: Role::Viewer,
            scope: Scope::None,
            ck_commits: Vec::new(),
            via_rules: Vec::new(),
        },
    );
    let message = unsigned.signing_message().unwrap();
    unsigned.into_signed(me.sign(&message)).unwrap()
}

#[test]
fn a_longer_log_extends_the_cache_and_a_shorter_or_forked_one_is_refused() {
    let t = two_devices();
    // The member added below isn't a user of the server, so the Mac's unlock
    // would sign their removal and rotate while the log is being rewritten.
    t.a.follow().pause_rotations(true);
    let entry = t.a.create_vault("Team".into()).unwrap();
    let vault = Uuid::parse_str(&entry.id).unwrap();
    let core_a = t.mac.registry.core(entry.id.clone()).unwrap();
    let (me, ada) = (t.a.keys_copy().unwrap(), t.a.user_id());
    let genesis = core_a.stored_trust().unwrap().log;
    core_a.lock();

    // A Manager added someone (entry 1): the next unlock fetches just the
    // new entry, verifies the whole log, pins the newcomer and moves the
    // checkpoint.
    let first = signed_add(&me, ada, &genesis, vault, 11);
    let appended = first.clone();
    tamper(&t.h, move |conn| {
        halo_server::store::append_log(
            conn,
            vault,
            &[appended],
            &halo_server::audit::AuditActor::system(),
            1_700_000_100,
        )?;
        Ok(())
    });
    t.a.unlock_vault(entry.id.clone()).unwrap();
    let stored = core_a.stored_trust().unwrap();
    assert_eq!(stored.log.len(), 2);
    assert_eq!(stored.checkpoint, head_of(&stored.log));
    assert_eq!(stored.checkpoint.unwrap().seq, 1);
    let newcomer =
        t.a.pins()
            .unwrap()
            .get(Uuid::from_u128(11))
            .unwrap()
            .unwrap();
    assert_eq!(newcomer.x25519.as_bytes(), &[11; 32]);
    core_a.lock();

    // The server's log is cut back to entry 0, which it still serves
    // unchanged: this device saw entry 1, so that is a rollback.
    let genesis_hash = genesis[0].hash().to_vec();
    tamper(&t.h, move |conn| {
        conn.execute(
            "DELETE FROM vault_log WHERE vault_id = ?1 AND seq = 1",
            rusqlite::params![vault],
        )
        .map_err(sql_err)?;
        conn.execute(
            "UPDATE vaults SET log_head_seq = 0, log_head_hash = ?2 WHERE id = ?1",
            rusqlite::params![vault, genesis_hash],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(
        kind(t.a.unlock_vault(entry.id.clone())),
        ErrorKind::MemberLogMismatch
    );
    // Offline the cache still opens (it is what this device verified).
    core_a.unlock_with_grant(&me, &t.a.pins().unwrap()).unwrap();
    core_a.lock();

    // Entry 1 comes back as a different entry: a fork.
    let forked = signed_add(&me, ada, &genesis, vault, 12);
    tamper(&t.h, move |conn| {
        halo_server::store::append_log(
            conn,
            vault,
            &[forked],
            &halo_server::audit::AuditActor::system(),
            1_700_000_100,
        )?;
        Ok(())
    });
    assert_eq!(
        kind(t.a.unlock_vault(entry.id.clone())),
        ErrorKind::MemberLogMismatch
    );
    assert_eq!(core_a.state(), VaultState::Locked);
    // A fresh device has no checkpoint and takes the forked log as it is
    // (signed by the Manager); only a device that saw the other one objects.
    t.b.attach_vault(entry.id).unwrap();
}
