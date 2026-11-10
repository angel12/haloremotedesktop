//! End-to-end sync between several `HaloCore`s through an in-memory server
//! that behaves like a CloudKit zone: change tags, conflicts on stale tags,
//! `unknownItem`, and a change feed (spec 2026-11-01 §8).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use halo_core_model::{Credential, Node};
use halo_core_vault::KdfParams;
use uuid::Uuid;

use crate::sync::{
    AccountCheck, FetchOutcome, PauseReason, RemoteRecord, SyncEngine, SyncListener, SyncPhase,
    HEADER_RECORD_ID,
};
use crate::{CredentialInput, CredentialUpdate, HaloCore, Position, SecretInput, VaultState};

#[derive(Default)]
pub(crate) struct Server {
    seq: u64,
    /// id -> (record, change tag, seq of last change)
    pub(crate) records: BTreeMap<String, (RemoteRecord, u64, u64)>,
    /// id -> seq of deletion
    deleted: BTreeMap<String, u64>,
}

enum Saved {
    Ok(Vec<u8>),
    Conflict(RemoteRecord),
    Gone,
}

impl Server {
    fn tag(t: u64) -> Vec<u8> {
        format!("tag-{t}").into_bytes()
    }

    fn save(
        &mut self,
        id: &str,
        rtype: &str,
        schema: u32,
        env: &[u8],
        version: Option<&[u8]>,
    ) -> Saved {
        self.seq += 1;
        let current = self.records.get(id).map(|(r, t, _)| (r.clone(), *t));
        match (current, version) {
            (Some((server, t)), v) if v != Some(&Self::tag(t)[..]) => {
                self.seq -= 1;
                Saved::Conflict(server)
            }
            (None, Some(_)) => {
                self.seq -= 1;
                Saved::Gone
            }
            (current, _) => {
                let t = current.map(|(_, t)| t + 1).unwrap_or(1);
                let record = RemoteRecord {
                    id: id.to_owned(),
                    record_type: rtype.to_owned(),
                    schema,
                    version: Self::tag(t),
                    envelope: env.to_vec(),
                };
                self.records.insert(id.to_owned(), (record, t, self.seq));
                self.deleted.remove(id);
                Saved::Ok(Self::tag(t))
            }
        }
    }

    fn delete(&mut self, id: &str) {
        self.seq += 1;
        if self.records.remove(id).is_some() {
            self.deleted.insert(id.to_owned(), self.seq);
        }
    }

    fn changes_since(&self, seen: u64) -> (Vec<RemoteRecord>, Vec<String>, u64) {
        let mut saved: Vec<(u64, RemoteRecord)> = self
            .records
            .values()
            .filter(|(_, _, s)| *s > seen)
            .map(|(r, _, s)| (*s, r.clone()))
            .collect();
        saved.sort_by_key(|(s, _)| *s);
        let deleted = self
            .deleted
            .iter()
            .filter(|(_, s)| **s > seen)
            .map(|(id, _)| id.clone())
            .collect();
        (
            saved.into_iter().map(|(_, r)| r).collect(),
            deleted,
            self.seq,
        )
    }
}

/// What `CKSyncEngine` does on a fetch: changes since `seen`, applied.
pub(crate) fn fetch(sync: &SyncEngine, seen: &mut u64, server: &Server) {
    let (saved, deleted, seq) = server.changes_since(*seen);
    if !saved.is_empty() {
        sync.apply_remote(saved).unwrap();
    }
    if !deleted.is_empty() {
        sync.remote_deleted(deleted).unwrap();
    }
    *seen = seq;
}

/// What `CKSyncEngine` does on a send: every pending change, until settled.
pub(crate) fn send(sync: &SyncEngine, server: &mut Server) {
    for _round in 0..10 {
        let changes = sync.pending_changes(1000).unwrap();
        if changes.is_empty() {
            return;
        }
        let mut progressed = false;
        for change in changes {
            let id = change.id;
            if change.delete {
                // CKSyncEngine sends deletes itself; it never asks for a record.
                server.delete(&id);
                sync.delete_succeeded(id).unwrap();
                progressed = true;
                continue;
            }
            let Some(out) = sync.outgoing(id.clone()).unwrap() else {
                continue;
            };
            progressed = true;
            match server.save(
                &id,
                &out.record_type,
                out.schema,
                &out.envelope,
                out.version.as_deref(),
            ) {
                Saved::Ok(tag) => {
                    sync.push_succeeded(id, tag, out.generation).unwrap();
                }
                Saved::Conflict(current) => sync.resolve_conflict(id, current).unwrap(),
                Saved::Gone => sync.record_gone(id).unwrap(),
            }
        }
        if !progressed {
            return;
        }
    }
    panic!("sending never settled");
}

/// One device: a core plus the bits of `CKSyncEngine` the driver relies on.
struct Device {
    _dir: tempfile::TempDir,
    core: Arc<HaloCore>,
    sync: Arc<SyncEngine>,
    seen: u64,
}

impl Device {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let core = HaloCore::open_with_kdf(dir.path(), KdfParams::INSECURE_FOR_TESTS).unwrap();
        let sync = core.clone().sync();
        Self {
            _dir: dir,
            core,
            sync,
            seen: 0,
        }
    }

    fn with_vault(passphrase: &str) -> Self {
        let d = Self::new();
        d.core.create_vault(passphrase.into()).unwrap();
        d
    }

    fn dir(&self) -> &Path {
        self._dir.path()
    }

    fn fetch(&mut self, server: &Server) {
        fetch(&self.sync, &mut self.seen, server);
    }

    fn send(&mut self, server: &mut Server) {
        send(&self.sync, server);
    }

    /// One automatic sync: fetch, finish a first fetch, then send.
    fn sync_with(&mut self, server: &mut Server) {
        self.fetch(server);
        self.sync.initial_fetch_done().unwrap();
        self.send(server);
    }

    fn phase(&self) -> SyncPhase {
        self.sync.status().unwrap().phase
    }

    fn nodes(&self) -> BTreeMap<Uuid, Node> {
        self.core
            .read(|tree, _| Ok(tree.iter().map(|n| (n.id, n.clone())).collect()))
            .unwrap()
    }

    fn credentials(&self) -> BTreeMap<Uuid, Credential> {
        self.core.read(|_, creds| Ok((**creds).clone())).unwrap()
    }

    fn folder(&self, name: &str) -> String {
        self.core
            .create_folder(None, name.into(), Position::End)
            .unwrap()
    }
}

fn password(name: &str, pw: &str) -> CredentialInput {
    CredentialInput {
        name: name.into(),
        username: "admin".into(),
        domain: None,
        secret: SecretInput::Password {
            password: pw.into(),
        },
    }
}

fn record_ids(server: &Server) -> Vec<String> {
    server.records.keys().cloned().collect()
}

/// A Mac with data turns sync on; an iPhone joins.
fn mac_and_phone(server: &mut Server) -> (Device, Device) {
    let mut mac = Device::with_vault("pw");
    let prod = mac.folder("Prod");
    mac.core
        .create_host(
            Some(prod),
            "db01".into(),
            "10.99.4.21".into(),
            vec![crate::ProtocolTag::Ssh],
            Position::End,
        )
        .unwrap();
    mac.core
        .create_credential(password("admin", "hunter2"))
        .unwrap();
    mac.sync.enable("acct-1".into()).unwrap();
    mac.sync_with(server);
    assert_eq!(mac.phase(), SyncPhase::Active);

    let mut phone = Device::new();
    phone.sync.enable("acct-1".into()).unwrap();
    phone.sync_with(server);
    assert_eq!(phone.core.state(), VaultState::Locked);
    phone.core.unlock_with_passphrase("pw".into()).unwrap();
    (mac, phone)
}

#[test]
fn a_mac_uploads_its_vault_and_a_phone_joins_it() {
    let mut server = Server::default();
    let (mac, phone) = mac_and_phone(&mut server);
    assert!(server.records.contains_key(HEADER_RECORD_ID));
    assert_eq!(server.records.len(), 4, "header, folder, host, credential");
    assert_eq!(phone.nodes(), mac.nodes());
    assert_eq!(phone.credentials(), mac.credentials());
    assert_eq!(phone.sync.status().unwrap().pending, 0);
    assert_eq!(mac.sync.status().unwrap().pending, 0);
    let snaps = std::fs::read_dir(mac.dir().join("snapshots"))
        .unwrap()
        .count();
    assert_eq!(snaps, 1, "turning sync on snapshots the Mac first");
}

#[test]
fn offline_edits_on_both_devices_converge() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    let prod = mac
        .nodes()
        .values()
        .find(|n| n.name == "Prod")
        .unwrap()
        .id
        .to_string();
    let cred = mac.credentials().keys().next().unwrap().to_string();

    // Both offline: the Mac renames the folder and changes the password;
    // the phone sets the folder's notes and adds a folder.
    mac.core.rename(prod.clone(), "Production".into()).unwrap();
    mac.core
        .update_credential(
            cred.clone(),
            CredentialUpdate {
                name: None,
                username: None,
                domain: None,
                clear_domain: false,
                secret: Some(SecretInput::Password {
                    password: "correct horse".into(),
                }),
                kind: None,
            },
        )
        .unwrap();
    phone
        .core
        .write(|repo, tree, _, now| {
            let id = Uuid::parse_str(&prod).unwrap();
            let mut n = tree.get(id).unwrap().clone();
            n.notes = "racks 3-4".into();
            repo.save_node(&n, now).unwrap();
            tree.upsert(n);
            Ok(((), crate::ChangeSet::default()))
        })
        .unwrap();
    phone.folder("Lab");

    // The phone sends first; the Mac then hits a conflict and merges.
    phone.sync_with(&mut server);
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    mac.sync_with(&mut server);

    assert_eq!(mac.nodes(), phone.nodes());
    assert_eq!(mac.credentials(), phone.credentials());
    let folder = &mac.nodes()[&Uuid::parse_str(&prod).unwrap()];
    assert_eq!(
        (folder.name.as_str(), folder.notes.as_str()),
        ("Production", "racks 3-4")
    );
    assert!(mac.nodes().values().any(|n| n.name == "Lab"));
    assert_eq!(mac.sync.status().unwrap().pending, 0);
    assert_eq!(phone.sync.status().unwrap().pending, 0);
}

#[test]
fn a_locked_device_merges_what_arrived_when_it_unlocks() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    phone.core.lock();
    mac.folder("While locked");
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    assert_eq!(phone.core.state(), VaultState::Locked);
    phone.core.unlock_with_passphrase("pw".into()).unwrap();
    assert_eq!(phone.nodes(), mac.nodes());
}

#[test]
fn deletes_and_trash_reach_the_other_device() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    let lab = mac.folder("Lab");
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    mac.core.trash_nodes(vec![lab.clone()]).unwrap();
    mac.core.empty_trash().unwrap();
    mac.sync_with(&mut server);
    assert!(!server.records.contains_key(&lab));
    phone.sync_with(&mut server);
    assert_eq!(phone.nodes(), mac.nodes());
    assert!(!phone.nodes().contains_key(&Uuid::parse_str(&lab).unwrap()));
}

#[test]
fn a_device_with_another_vault_pauses_and_can_copy_its_items_in() {
    let mut server = Server::default();
    let (mut mac, _phone) = mac_and_phone(&mut server);
    let mut ipad = Device::with_vault("ipad-pw");
    let own = ipad.folder("iPad only");
    ipad.sync.enable("acct-1".into()).unwrap();
    ipad.fetch(&server);
    assert_eq!(
        ipad.sync.initial_fetch_done().unwrap(),
        FetchOutcome::DifferentVault
    );
    assert_eq!(
        ipad.phase(),
        SyncPhase::Paused {
            reason: PauseReason::DifferentVault
        }
    );
    assert!(
        ipad.sync.pending_changes(100).unwrap().is_empty(),
        "nothing uploads"
    );
    let before = record_ids(&server);
    ipad.send(&mut server);
    assert_eq!(record_ids(&server), before);

    assert_eq!(
        ipad.sync
            .copy_into_remote_vault("wrong".into(), false)
            .unwrap_err()
            .kind(),
        crate::ErrorKind::WrongPassphrase
    );
    let key = ipad
        .sync
        .copy_into_remote_vault("pw".into(), false)
        .unwrap();
    assert_eq!(key.bytes.len(), 32);
    assert_eq!(ipad.phase(), SyncPhase::Active);
    ipad.sync_with(&mut server);
    mac.sync_with(&mut server);
    assert_eq!(ipad.nodes(), mac.nodes());
    assert!(mac.nodes().contains_key(&Uuid::parse_str(&own).unwrap()));

    // The iPad now opens with the shared vault's passphrase.
    ipad.core.lock();
    ipad.core.unlock_with_passphrase("pw".into()).unwrap();
    let snaps = std::fs::read_dir(ipad.dir().join("snapshots"))
        .unwrap()
        .count();
    assert_eq!(snaps, 2, "one when sync was turned on, one before copying");
}

#[test]
fn a_device_can_switch_to_the_icloud_vault_instead() {
    let mut server = Server::default();
    let (mac, _phone) = mac_and_phone(&mut server);
    let mut ipad = Device::with_vault("ipad-pw");
    ipad.folder("iPad only");
    ipad.sync.enable("acct-1".into()).unwrap();
    ipad.sync_with(&mut server);
    ipad.sync.use_remote_vault().unwrap();
    assert_eq!(ipad.core.state(), VaultState::Locked);
    ipad.core.unlock_with_passphrase("pw".into()).unwrap();
    assert_eq!(ipad.nodes(), mac.nodes());
}

#[test]
fn two_devices_racing_into_an_empty_zone_never_mix_vaults() {
    let mut server = Server::default();
    let mut a = Device::with_vault("a");
    let mut b = Device::with_vault("b");
    a.folder("A");
    b.folder("B");
    a.sync.enable("acct".into()).unwrap();
    b.sync.enable("acct".into()).unwrap();
    a.fetch(&server);
    b.fetch(&server);
    assert_eq!(
        a.sync.initial_fetch_done().unwrap(),
        FetchOutcome::Uploading
    );
    assert_eq!(
        b.sync.initial_fetch_done().unwrap(),
        FetchOutcome::Uploading
    );
    // Only the header is offered until it is confirmed.
    let pending: Vec<String> = b
        .sync
        .pending_changes(100)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(pending, vec![HEADER_RECORD_ID]);
    a.send(&mut server);
    b.send(&mut server);
    assert_eq!(
        b.phase(),
        SyncPhase::Paused {
            reason: PauseReason::DifferentVault
        }
    );
    let b_nodes: Vec<String> = b.nodes().keys().map(Uuid::to_string).collect();
    assert!(b_nodes.iter().all(|id| !server.records.contains_key(id)));
}

#[test]
fn a_passphrase_change_reaches_the_other_device() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    mac.core
        .change_passphrase("pw".into(), "new-pw".into())
        .unwrap();
    mac.sync_with(&mut server);
    assert_eq!(
        server.records[HEADER_RECORD_ID].1, 2,
        "the new header uploaded"
    );
    assert!(mac.sync.status().unwrap().notice.is_none());
    phone.sync_with(&mut server);
    assert!(phone.sync.status().unwrap().notice.is_some());
    phone.core.lock();
    phone.core.unlock_with_passphrase("new-pw".into()).unwrap();

    // A locked device takes it on unlock.
    let mut ipad = Device::new();
    ipad.sync.enable("acct-1".into()).unwrap();
    ipad.sync_with(&mut server);
    ipad.core.unlock_with_passphrase("new-pw".into()).unwrap();
    assert_eq!(ipad.nodes(), mac.nodes());
}

#[test]
fn joining_an_empty_icloud_turns_sync_back_off() {
    let mut server = Server::default();
    let mut phone = Device::new();
    phone.sync.enable("acct-1".into()).unwrap();
    phone.fetch(&server);
    assert_eq!(
        phone.sync.initial_fetch_done().unwrap(),
        FetchOutcome::NoVaultInICloud
    );
    assert_eq!(phone.phase(), SyncPhase::Off);
    phone.send(&mut server);
    assert!(server.records.is_empty());
}

#[test]
fn another_account_pauses_until_confirmed() {
    let mut server = Server::default();
    let (mut mac, _phone) = mac_and_phone(&mut server);
    assert_eq!(
        mac.sync.account_changed(Some("acct-1".into())).unwrap(),
        AccountCheck::Same
    );
    assert_eq!(
        mac.sync.account_changed(None).unwrap(),
        AccountCheck::SignedOut
    );
    mac.folder("Offline");
    assert!(mac.sync.pending_changes(100).unwrap().is_empty());
    assert_eq!(
        mac.sync.account_changed(Some("acct-2".into())).unwrap(),
        AccountCheck::Different
    );
    assert_eq!(
        mac.phase(),
        SyncPhase::Paused {
            reason: PauseReason::AccountChanged
        }
    );
    // Back on the first account: fetch again, then carry on.
    mac.sync.account_changed(Some("acct-1".into())).unwrap();
    assert_eq!(mac.phase(), SyncPhase::AwaitingFirstFetch);
    mac.sync_with(&mut server);
    assert_eq!(mac.phase(), SyncPhase::Active);
    assert!(mac.sync.status().unwrap().pending == 0);

    // A confirmed new account starts over in its own (empty) zone.
    let mut other = Server::default();
    mac.sync.use_account("acct-2".into()).unwrap();
    mac.sync_with(&mut other);
    mac.sync_with(&mut other);
    assert_eq!(other.records.len(), server.records.len());
}

#[test]
fn a_deleted_zone_is_uploaded_again_only_when_asked() {
    let mut server = Server::default();
    let (mut mac, _phone) = mac_and_phone(&mut server);
    let count = server.records.len();
    let mut wiped = Server::default();
    mac.sync.zone_deleted().unwrap();
    mac.sync_with(&mut wiped);
    assert!(wiped.records.is_empty());
    mac.sync.upload_again().unwrap();
    mac.sync_with(&mut wiped);
    mac.sync_with(&mut wiped);
    assert_eq!(wiped.records.len(), count);
}

#[test]
fn listeners_may_call_back_in() {
    struct Reentrant {
        sync: Mutex<Option<Arc<SyncEngine>>>,
        calls: Mutex<u32>,
    }
    impl SyncListener for Reentrant {
        fn outbox_changed(&self) {
            let sync = self.sync.lock().unwrap().clone().unwrap();
            sync.pending_changes(10).unwrap();
            *self.calls.lock().unwrap() += 1;
        }
        fn status_changed(&self) {
            let sync = self.sync.lock().unwrap().clone().unwrap();
            sync.status().unwrap();
        }
    }
    let mac = Device::with_vault("pw");
    let listener = Arc::new(Reentrant {
        sync: Mutex::new(Some(mac.sync.clone())),
        calls: Mutex::new(0),
    });
    mac.sync.set_listener(Some(listener.clone()));
    mac.sync.enable("acct".into()).unwrap();
    mac.folder("Prod");
    assert!(*listener.calls.lock().unwrap() >= 1);
    mac.sync.set_listener(None);
}

#[test]
fn a_restored_backup_wins_over_newer_edits_and_waits_for_unlock() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    let prod = mac
        .nodes()
        .values()
        .find(|n| n.name == "Prod")
        .unwrap()
        .id
        .to_string();
    // A backup of the Mac now (a copy of its database file).
    let backup = mac.dir().join("backup.sqlite");
    mac.core
        .write(|repo, _, _, _| {
            repo.store().snapshot_to(mac.dir(), "backup").unwrap();
            Ok(((), crate::ChangeSet::default()))
        })
        .unwrap();
    std::fs::rename(mac.dir().join("halo-snapshot-backup.sqlite"), &backup).unwrap();

    mac.sync.save_engine_state(b"old-cursor".to_vec()).unwrap();
    phone
        .core
        .create_folder(None, "Cloud only".into(), Position::End)
        .unwrap();
    // Later, the phone renames the folder and the Mac syncs it.
    phone
        .core
        .rename(prod.clone(), "Renamed later".into())
        .unwrap();
    phone.sync_with(&mut server);
    mac.sync_with(&mut server);

    // The user restores the backup on the Mac; the vault locks.
    mac.core
        .restore_store_from(&backup, crate::halo_core::now_ms())
        .unwrap();
    mac.seen = 0;

    assert_eq!(mac.phase(), SyncPhase::AwaitingFirstFetch);
    assert_eq!(mac.sync.load_engine_state().unwrap(), None);
    assert_eq!(
        mac.sync
            .account_changed(Some("different-account".into()))
            .unwrap(),
        AccountCheck::Different
    );
    assert!(mac.sync.pending_changes(100).unwrap().is_empty());
    mac.sync.account_changed(Some("acct-1".into())).unwrap();
    mac.fetch(&server);
    mac.sync.initial_fetch_done().unwrap();
    assert!(
        mac.sync.pending_changes(100).unwrap().is_empty(),
        "nothing before unlock"
    );
    mac.core.unlock_with_passphrase("pw".into()).unwrap();
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    let id = Uuid::parse_str(&prod).unwrap();
    assert!(mac.nodes().values().any(|node| node.name == "Cloud only"));
    assert_eq!(mac.nodes()[&id].name, "Prod", "the restored name wins");
    assert_eq!(phone.nodes(), mac.nodes());
}

#[test]
fn token_schema_survives_sync_and_concurrent_edits() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    let id = mac
        .core
        .create_credential(CredentialInput {
            name: "token".into(),
            username: "halo@pve!test".into(),
            domain: None,
            secret: SecretInput::ApiToken {
                secret: "secret".into(),
            },
        })
        .unwrap();
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    // Keyed credentials sit at the keyed schema, which older builds also skip.
    assert_eq!(
        server.records[&id].0.schema,
        halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
    );
    assert_eq!(mac.credentials(), phone.credentials());
    for (device, name, username) in [
        (&mac, Some("renamed".to_owned()), None),
        (&phone, None, Some("other@pve!test".to_owned())),
    ] {
        device
            .core
            .update_credential(
                id.clone(),
                CredentialUpdate {
                    name,
                    username,
                    domain: None,
                    clear_domain: false,
                    secret: None,
                    kind: None,
                },
            )
            .unwrap();
    }
    phone.sync_with(&mut server);
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    mac.sync_with(&mut server);
    // Keyed credentials sit at the keyed schema, which older builds also skip.
    assert_eq!(
        server.records[&id].0.schema,
        halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
    );
    assert_eq!(mac.credentials(), phone.credentials());
    let credentials = mac.credentials();
    let token = &credentials[&Uuid::parse_str(&id).unwrap()];
    assert_eq!(token.name, "renamed");
    assert_eq!(token.username, "other@pve!test");
    assert!(matches!(&token.secret,
        halo_core_model::CredentialSecret::ApiToken { secret } if secret.expose() == "secret"));
}

#[test]
fn a_vault_moved_to_a_server_stops_icloud_sync_on_other_devices() {
    let mut server = Server::default();
    let (mut mac, mut phone) = mac_and_phone(&mut server);
    phone.core.lock();
    // The Mac moves the vault: its own move is in progress, then moved_to goes out.
    mac.core
        .save_move_progress(&crate::server_move::MoveProgress {
            url: "https://halo.example".into(),
            account_id: "a".into(),
            last_id: None,
            uploaded: true,
        })
        .unwrap();
    mac.core.set_moved_to("https://halo.example").unwrap();
    mac.sync_with(&mut server);
    mac.sync_with(&mut server);
    assert_eq!(mac.sync.moved_to().unwrap(), None, "its own change");

    // The locked phone holds the settings in its inbox; unlocking merges them.
    phone.sync_with(&mut server);
    assert_eq!(phone.sync.moved_to().unwrap(), None);
    phone.core.unlock_with_passphrase("pw".into()).unwrap();
    assert_eq!(
        phone.sync.moved_to().unwrap().as_deref(),
        Some("https://halo.example")
    );
    let notice = phone.sync.status().unwrap().notice.unwrap();
    assert!(notice.contains("moved to https://halo.example"), "{notice}");

    // From now on nothing goes to or comes from iCloud on the phone.
    phone.folder("Phone only");
    assert!(phone.sync.pending_changes(100).unwrap().is_empty());
    mac.folder("Mac only");
    mac.sync_with(&mut server);
    phone.sync_with(&mut server);
    assert!(!phone.nodes().values().any(|n| n.name == "Mac only"));
    assert!(!record_ids(&server).is_empty());
    // A rename keeps moved_to.
    phone.core.set_vault_name("Renamed".into()).unwrap();
    assert_eq!(
        phone.core.settings_moved_to().unwrap().as_deref(),
        Some("https://halo.example")
    );
}
