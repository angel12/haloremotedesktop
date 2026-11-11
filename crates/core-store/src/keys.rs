//! The key material one member holds for a vault.

use std::collections::HashMap;

use halo_core_vault::{VaultKey, CAK_DERIVED_KEY_ID};
use uuid::Uuid;

/// Everything a device can decrypt with. A vault the app owns has the Vault
/// Key and the derived CAK; a shared-vault member has what their grant
/// opened: the VK, and then the CAK (all credentials), some Credential Keys
/// (a Selected scope) or neither, plus their Personal Key for overlays.
#[derive(Debug, Clone)]
pub struct VaultKeys {
    pub vk: VaultKey,
    pub key_id: u32,
    /// `(cak_key_id, CAK)`; id 1 is the CAK derived from the VK.
    pub cak: Option<(u32, VaultKey)>,
    /// A Selected scope: the CKs opened from the grant, by credential id.
    pub cks: HashMap<Uuid, VaultKey>,
    /// The Personal Key, which seals overlay records.
    pub pk: Option<VaultKey>,
}

impl VaultKeys {
    /// A Vault Key alone: no credential keys, no Personal Key.
    pub fn new(vk: VaultKey, key_id: u32) -> Self {
        Self {
            vk,
            key_id,
            cak: None,
            cks: HashMap::new(),
            pk: None,
        }
    }

    /// Adds the CAK derived from the VK (`cak_key_id` 1).
    #[must_use]
    pub fn with_derived_cak(self, cak: VaultKey) -> Self {
        self.with_cak(CAK_DERIVED_KEY_ID, cak)
    }

    #[must_use]
    pub fn with_cak(mut self, cak_key_id: u32, cak: VaultKey) -> Self {
        self.cak = Some((cak_key_id, cak));
        self
    }

    #[must_use]
    pub fn with_cks(mut self, cks: HashMap<Uuid, VaultKey>) -> Self {
        self.cks = cks;
        self
    }

    #[must_use]
    pub fn with_pk(mut self, pk: VaultKey) -> Self {
        self.pk = Some(pk);
        self
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use halo_core_model::{Credential, CredentialSecret, Node, SecretText, VaultSettings};
    use halo_core_vault::{derive_cak, Envelope, VaultError};
    use uuid::Uuid;

    use super::*;
    use crate::keyed_credential::KeyedFrame;
    use crate::{
        rules_for, InboxRow, RepoError, Repository, Store, RTYPE_CREDENTIAL, RTYPE_OVERLAY,
    };

    fn cred(name: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: "admin".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        }
    }

    fn full_keys(vk: &VaultKey, key_id: u32, vault: Uuid) -> VaultKeys {
        VaultKeys::new(vk.clone(), key_id).with_derived_cak(derive_cak(vk, vault))
    }

    fn repo(store: Store, keys: VaultKeys) -> Repository {
        Repository::with_keys(store, keys, true)
    }

    fn frame_of(r: &Repository, id: Uuid) -> (u32, Vec<u8>) {
        let row = r.store().get(id).unwrap().unwrap();
        let frame = KeyedFrame::parse(&row.envelope).unwrap();
        (frame.cak_key_id, frame.wrapped_ck.to_vec())
    }

    fn ck_of(r: &Repository, id: Uuid) -> VaultKey {
        let row = r.store().get(id).unwrap().unwrap();
        let frame = KeyedFrame::parse(&row.envelope).unwrap();
        r.credential_key(id, &frame).unwrap()
    }

    #[test]
    fn a_cak_holder_reads_and_writes_every_credential() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        let (a, b) = (cred("a"), cred("b"));
        owner.save_credential(&a, 1).unwrap();
        owner.save_credential(&b, 1).unwrap();
        let loaded = owner.load_credentials(2).unwrap();
        assert_eq!(loaded.credentials.len(), 2);
        assert_eq!(loaded.unreadable, 0);
        let mut edited = a.clone();
        edited.name = "a2".into();
        let ck = ck_of(&owner, a.id);
        owner.save_credential(&edited, 3).unwrap();
        assert_eq!(ck_of(&owner, a.id).as_bytes(), ck.as_bytes());
        assert_eq!(owner.load_credential(a.id).unwrap().unwrap().name, "a2");
    }

    #[test]
    fn a_ck_only_holder_reads_only_its_credentials() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        let (a, b) = (cred("a"), cred("b"));
        owner.save_credential(&a, 1).unwrap();
        owner.save_credential(&b, 1).unwrap();
        let cks = HashMap::from([(a.id, ck_of(&owner, a.id))]);
        let mut editor = repo(owner.into_store(), VaultKeys::new(vk, 1).with_cks(cks));
        let loaded = editor.load_credentials(2).unwrap();
        assert_eq!(loaded.credentials, vec![a.clone()]);
        assert_eq!((loaded.unreadable, loaded.quarantined), (1, 0));
        assert!(matches!(
            editor.load_credential(b.id),
            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(1)))
        ));
        // An edit outside the grant is refused, not clobbered.
        let before = editor.store().get(b.id).unwrap().unwrap();
        let mut edit_b = b.clone();
        edit_b.name = "x".into();
        assert!(editor.save_credential(&edit_b, 3).is_err());
        assert_eq!(editor.store().get(b.id).unwrap().unwrap(), before);
    }

    #[test]
    fn credential_keys_are_handed_out_for_live_keyed_credentials_only() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        let (a, b) = (cred("a"), cred("b"));
        owner.save_credential(&a, 1).unwrap();
        owner.save_credential(&b, 1).unwrap();
        let keys = owner.credential_keys(&[a.id, b.id]).unwrap();
        assert_eq!(keys[&a.id].as_bytes(), ck_of(&owner, a.id).as_bytes());
        assert_eq!(keys.len(), 2);
        assert!(matches!(
            owner.credential_keys(&[Uuid::new_v4()]),
            Err(RepoError::Unresealable(_))
        ));
        owner.delete_record(b.id, RTYPE_CREDENTIAL, 2).unwrap();
        assert!(matches!(
            owner.credential_keys(&[b.id]),
            Err(RepoError::Unresealable(id)) if id == b.id
        ));
        // A holder of one CK can hand out only that one.
        let cks = HashMap::from([(a.id, ck_of(&owner, a.id))]);
        let editor = repo(owner.into_store(), VaultKeys::new(vk, 1).with_cks(cks));
        assert!(editor.credential_keys(&[a.id]).is_ok());
    }

    #[test]
    fn a_ck_only_edit_keeps_the_ck_and_the_wrapped_frame() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        let a = cred("a");
        owner.save_credential(&a, 1).unwrap();
        let ck = ck_of(&owner, a.id);
        let frame = frame_of(&owner, a.id);
        let mut editor = repo(
            owner.into_store(),
            VaultKeys::new(vk.clone(), 1).with_cks(HashMap::from([(a.id, ck.clone())])),
        );
        let mut edited = a.clone();
        edited.username = "root".into();
        editor.save_credential(&edited, 2).unwrap();
        assert_eq!(frame_of(&editor, a.id), frame);
        assert_eq!(ck_of(&editor, a.id).as_bytes(), ck.as_bytes());
        assert_eq!(editor.load_credential(a.id).unwrap(), Some(edited.clone()));
        // The owner still reads the edited row through the CAK.
        let owner = repo(editor.into_store(), full_keys(&vk, 1, vault));
        assert_eq!(owner.load_credential(a.id).unwrap(), Some(edited));
    }

    #[test]
    fn creating_a_credential_without_the_cak_is_refused() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        for keys in [
            VaultKeys::new(vk.clone(), 1),
            VaultKeys::new(vk.clone(), 1)
                .with_cks(HashMap::from([(Uuid::new_v4(), VaultKey::generate())])),
        ] {
            let mut r = repo(Store::open_in_memory().unwrap(), keys);
            let c = cred("new");
            assert!(matches!(
                r.save_credential(&c, 1),
                Err(RepoError::NeedsAllCredentials)
            ));
            assert!(r.store().get(c.id).unwrap().is_none());
            assert!(r.store().outbox(10).unwrap().is_empty());
        }
        let _ = vault;
    }

    #[test]
    fn with_no_keys_every_credential_is_unreadable_but_other_records_open() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        owner.save_credential(&cred("a"), 1).unwrap();
        owner
            .save_node(&Node::new_folder("f", None, "V"), 1)
            .unwrap();
        let mut viewer = repo(owner.into_store(), VaultKeys::new(vk, 1));
        let loaded = viewer.load_credentials(2).unwrap();
        assert!(loaded.credentials.is_empty());
        assert_eq!((loaded.unreadable, loaded.quarantined), (1, 0));
        assert_eq!(viewer.load_tree(2).unwrap().tree.iter().count(), 1);
        assert!(viewer.store().quarantined().unwrap().is_empty());
    }

    #[test]
    fn a_frame_under_another_cak_id_needs_its_ck() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let a = cred("a");
        let mut owner = repo(
            Store::open_in_memory().unwrap(),
            VaultKeys::new(vk.clone(), 1).with_cak(2, VaultKey::generate()),
        );
        owner.save_credential(&a, 1).unwrap();
        assert_eq!(frame_of(&owner, a.id).0, 2);
        let ck = ck_of(&owner, a.id);
        // The derived CAK (id 1) doesn't match the frame's id.
        let derived = repo(owner.into_store(), full_keys(&vk, 1, vault));
        assert!(matches!(
            derived.load_credential(a.id),
            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(2)))
        ));
        let granted = repo(
            derived.into_store(),
            full_keys(&vk, 1, vault).with_cks(HashMap::from([(a.id, ck)])),
        );
        assert_eq!(granted.load_credential(a.id).unwrap(), Some(a));
    }

    #[test]
    fn a_stored_frame_gives_up_its_ck_to_the_cak_alone() {
        // A recovery holder has only the escrowed CAK and the server's copy
        // of the row: no repository of its own.
        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
        let a = cred("a");
        let mut owner = repo(
            Store::open_in_memory().unwrap(),
            VaultKeys::new(vk, 1).with_cak(2, cak.clone()),
        );
        owner.save_credential(&a, 1).unwrap();
        let envelope = owner.store().get(a.id).unwrap().unwrap().envelope;
        let ck = ck_of(&owner, a.id);
        let opened = crate::credential_key_from_envelope(&envelope, a.id, 2, &cak).unwrap();
        assert_eq!(opened.as_bytes(), ck.as_bytes());
        // Another CAK generation, another credential, another CAK, or bytes
        // that aren't a frame: nothing.
        assert_eq!(
            crate::credential_key_from_envelope(&envelope, a.id, 3, &cak).err(),
            Some(VaultError::CredentialKeyUnavailable(2))
        );
        assert!(crate::credential_key_from_envelope(&envelope, Uuid::new_v4(), 2, &cak).is_err());
        assert!(
            crate::credential_key_from_envelope(&envelope, a.id, 2, &VaultKey::generate()).is_err()
        );
        assert_eq!(
            crate::credential_key_from_envelope(&envelope[..3], a.id, 2, &cak).err(),
            Some(VaultError::Malformed)
        );
    }

    fn overlay_repo(vk: &VaultKey, pk: &VaultKey) -> Repository {
        repo(
            Store::open_in_memory().unwrap(),
            VaultKeys::new(vk.clone(), 1).with_pk(pk.clone()),
        )
    }

    #[test]
    fn an_overlay_is_sealed_under_the_personal_key_with_key_id_0() {
        let (vk, pk) = (VaultKey::generate(), VaultKey::generate());
        let mut r = overlay_repo(&vk, &pk);
        let host = Uuid::new_v4();
        let c = cred("mine");
        r.save_overlay(host, &c, 1).unwrap();
        assert_eq!(r.overlay_for_host(host).unwrap().unwrap().credential, c);
        assert_eq!(r.overlay_for_host(Uuid::new_v4()).unwrap(), None);
        assert_eq!(r.load_overlays().unwrap().len(), 1);
        let rows = r.store().list_by_type(RTYPE_OVERLAY).unwrap();
        assert_eq!(rows.len(), 1);
        assert_ne!(rows[0].id, host);
        assert_eq!(Envelope::from_bytes(&rows[0].envelope).unwrap().key_id, 0);
        assert_eq!(r.store().outbox(10).unwrap(), vec![rows[0].id]);
        // Neither the VK nor another personal key opens it.
        let other = repo(
            r.into_store(),
            VaultKeys::new(vk.clone(), 1).with_pk(VaultKey::generate()),
        );
        assert!(other.load_overlays().unwrap().is_empty());
        assert!(other.payload(&rows[0]).is_err());
        let none = repo(other.into_store(), VaultKeys::new(vk, 1));
        assert!(none.load_overlays().unwrap().is_empty());
        assert!(matches!(
            none.payload(&rows[0]),
            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(0)))
        ));
    }

    #[test]
    fn saving_an_overlay_again_replaces_it_and_delete_removes_it() {
        let (vk, pk) = (VaultKey::generate(), VaultKey::generate());
        let mut r = overlay_repo(&vk, &pk);
        let host = Uuid::new_v4();
        r.save_overlay(host, &cred("one"), 1).unwrap();
        let id = r.store().list_by_type(RTYPE_OVERLAY).unwrap()[0].id;
        r.save_overlay(host, &cred("two"), 2).unwrap();
        r.save_overlay(Uuid::new_v4(), &cred("other"), 3).unwrap();
        assert_eq!(r.store().list_by_type(RTYPE_OVERLAY).unwrap().len(), 2);
        assert_eq!(r.store().get(id).unwrap().unwrap().rtype, RTYPE_OVERLAY);
        assert_eq!(
            r.overlay_for_host(host).unwrap().unwrap().credential.name,
            "two"
        );
        r.delete_overlay(host, 4).unwrap();
        assert_eq!(r.overlay_for_host(host).unwrap(), None);
        assert_eq!(r.load_overlays().unwrap().len(), 1);
        r.delete_overlay(host, 5).unwrap();
        assert!(r.store().get(id).unwrap().unwrap().deleted);
    }

    #[test]
    fn overlay_ids_are_random_per_user_for_the_same_host() {
        let vk = VaultKey::generate();
        let host = Uuid::new_v4();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut r = overlay_repo(&vk, &VaultKey::generate());
            r.save_overlay(host, &cred("x"), 1).unwrap();
            ids.push(r.store().list_by_type(RTYPE_OVERLAY).unwrap()[0].id);
        }
        assert_ne!(ids[0], ids[1]);
        assert!(!ids.contains(&host));
    }

    #[test]
    fn saving_an_overlay_needs_the_personal_key() {
        let mut r = repo(
            Store::open_in_memory().unwrap(),
            VaultKeys::new(VaultKey::generate(), 1),
        );
        assert!(matches!(
            r.save_overlay(Uuid::new_v4(), &cred("x"), 1),
            Err(RepoError::NoPersonalKey)
        ));
    }

    #[test]
    fn overlays_sync_between_devices_of_the_same_user_and_replace_whole() {
        let (vk, pk) = (VaultKey::generate(), VaultKey::generate());
        let (mut a, mut b) = (overlay_repo(&vk, &pk), overlay_repo(&vk, &pk));
        assert_eq!(rules_for(RTYPE_OVERLAY).atomic, &[""]);
        let host = Uuid::new_v4();
        a.save_overlay(host, &cred("from a"), 1).unwrap();
        let row = a.store().list_by_type(RTYPE_OVERLAY).unwrap().remove(0);
        let inbox = |row: &crate::RecordRow, version: &[u8]| InboxRow {
            id: row.id,
            rtype: row.rtype.clone(),
            schema: row.schema,
            envelope: row.envelope.clone(),
            version: version.to_vec(),
        };
        b.store_mut().inbox_put(&inbox(&row, b"v1")).unwrap();
        let report = b.drain_inbox(2).unwrap();
        assert_eq!(report.changed, vec![row.id]);
        assert_eq!(
            b.overlay_for_host(host).unwrap().unwrap().credential.name,
            "from a"
        );
        // B edits (reusing A's record id), then A's newer edit arrives: whole-record merge.
        b.save_overlay(host, &cred("from b"), 3).unwrap();
        a.save_overlay(host, &cred("from a 2"), 9).unwrap();
        let newer = a.store().get(row.id).unwrap().unwrap();
        b.store_mut().inbox_put(&inbox(&newer, b"v2")).unwrap();
        b.drain_inbox(10).unwrap();
        let got = b.overlay_for_host(host).unwrap().unwrap().credential;
        assert_eq!(got.name, "from a 2");
        assert_eq!(b.load_overlays().unwrap().len(), 1);
    }

    /// A vault with one of each record type, a tombstone and an overlay.
    fn populated(
        vk: &VaultKey,
        vault: Uuid,
        pk: &VaultKey,
    ) -> (Repository, Credential, Credential) {
        let mut r = repo(
            Store::open_in_memory().unwrap(),
            full_keys(vk, 1, vault).with_pk(pk.clone()),
        );
        let (a, b) = (cred("a"), cred("b"));
        r.save_credential(&a, 1).unwrap();
        r.save_credential(&b, 1).unwrap();
        r.save_node(&Node::new_host("h", None, "V", "10.0.0.1"), 1)
            .unwrap();
        r.save_vault_settings(
            &VaultSettings {
                name: "Home".into(),
                moved_to: None,
            },
            1,
        )
        .unwrap();
        r.trust_host("h", 22, "ssh-ed25519", "SHA256:x", 1).unwrap();
        r.ack_insecure(
            "h",
            3389,
            halo_core_model::Protocol::Rdp,
            halo_core_model::InsecureKind::Unencrypted,
            1,
        )
        .unwrap();
        r.save_overlay(Uuid::new_v4(), &cred("overlay"), 1).unwrap();
        let gone = cred("gone");
        r.save_credential(&gone, 1).unwrap();
        r.delete_record(gone.id, RTYPE_CREDENTIAL, 2).unwrap();
        (r, a, b)
    }

    #[test]
    fn resealing_covers_every_live_non_overlay_record_and_opens_only_under_the_new_keys() {
        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
        let (old, a, b) = populated(&vk, vault, &pk);
        let live: Vec<_> = old
            .store()
            .all_records()
            .unwrap()
            .into_iter()
            .filter(|r| !r.deleted && r.rtype != RTYPE_OVERLAY)
            .collect();
        assert_eq!(live.len(), 6);
        let (vk2, cak2) = (VaultKey::generate(), VaultKey::generate());
        let new = VaultKeys::new(vk2.clone(), 2).with_cak(2, cak2.clone());
        let fresh_b = VaultKey::generate();
        let new_cks = HashMap::from([(b.id, fresh_b.clone())]);
        let old_ck_a = ck_of(&old, a.id);
        let resealed = old.reseal_for_rotation(&new, &new_cks).unwrap();
        assert_eq!(resealed.len(), live.len());
        assert!(resealed.iter().all(|r| r.rtype != RTYPE_OVERLAY));

        let mut target = Store::open_in_memory().unwrap();
        for r in &resealed {
            let src = live.iter().find(|l| l.id == r.id).unwrap();
            assert_eq!((&r.rtype, r.schema), (&src.rtype, src.schema.max(2)));
            assert_eq!(r.from_version, src.version);
            assert_ne!(r.envelope, src.envelope);
            target
                .put_remote(&crate::RecordRow {
                    id: r.id,
                    rtype: r.rtype.clone(),
                    schema: r.schema,
                    envelope: r.envelope.clone(),
                    deleted: false,
                    version: Some(b"v".to_vec()),
                })
                .unwrap();
        }
        // Under the new keys everything opens, content unchanged.
        let mut fresh = repo(target, new.clone());
        assert_eq!(fresh.load_credentials(3).unwrap().credentials.len(), 2);
        assert_eq!(fresh.load_credential(a.id).unwrap(), Some(a.clone()));
        assert_eq!(fresh.load_credential(b.id).unwrap(), Some(b.clone()));
        assert_eq!(fresh.load_tree(3).unwrap().tree.iter().count(), 1);
        assert_eq!(fresh.load_known_hosts(3).unwrap().len(), 1);
        assert_eq!(fresh.load_insecure_acks(3).unwrap().len(), 1);
        assert_eq!(fresh.load_vault_settings().unwrap().unwrap().name, "Home");
        // A kept CK stays; a replaced one is the fresh CK.
        assert_eq!(ck_of(&fresh, a.id).as_bytes(), old_ck_a.as_bytes());
        assert_eq!(ck_of(&fresh, b.id).as_bytes(), fresh_b.as_bytes());
        assert_eq!(frame_of(&fresh, a.id).0, 2);

        // The old keys open none of them, whether derived CAK, old CK or the old VK.
        let old_ck_b = ck_of(&old, b.id);
        let target = fresh.into_store();
        let mut stale = repo(
            target,
            full_keys(&vk, 1, vault)
                .with_cks(HashMap::from([(a.id, old_ck_a.clone()), (b.id, old_ck_b)])),
        );
        for r in &resealed {
            let row = stale.store().get(r.id).unwrap().unwrap();
            assert!(stale.payload(&row).is_err(), "{} opened", r.rtype);
        }
        assert_eq!(stale.load_credentials(4).unwrap().credentials.len(), 0);
        // Same VK id, but a CK-only holder of the unchanged CK can't open either (new inner key id).
        stale.set_keys(VaultKeys::new(vk2.clone(), 2));
        assert_eq!(stale.load_credentials(4).unwrap().unreadable, 2);
        assert_eq!(stale.load_vault_settings().unwrap().unwrap().name, "Home");
    }

    #[test]
    fn set_keys_swaps_to_the_rotated_material() {
        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
        let (mut r, a, _) = populated(&vk, vault, &pk);
        let new = VaultKeys::new(VaultKey::generate(), 2)
            .with_cak(2, VaultKey::generate())
            .with_pk(pk);
        let resealed = r.reseal_for_rotation(&new, &HashMap::new()).unwrap();
        let rows: Vec<_> = resealed
            .into_iter()
            .map(|x| crate::RecordRow {
                id: x.id,
                rtype: x.rtype,
                schema: x.schema,
                envelope: x.envelope,
                deleted: false,
                version: None,
            })
            .collect();
        r.store_mut().put_local_all(&rows, 5).unwrap();
        r.set_keys(new);
        assert_eq!(r.key_id(), 2);
        assert_eq!(r.load_credential(a.id).unwrap(), Some(a));
        assert_eq!(r.load_overlays().unwrap().len(), 1, "overlays survive");
    }

    #[test]
    fn resealing_needs_the_cak_on_both_sides_and_never_drops_a_record() {
        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
        let (old, _, _) = populated(&vk, vault, &pk);
        let no_cak = VaultKeys::new(VaultKey::generate(), 2);
        assert!(matches!(
            old.reseal_for_rotation(&no_cak, &HashMap::new()),
            Err(RepoError::NeedsAllCredentials)
        ));
        // A holder of a single CK can't reseal the credentials it can't read.
        let ck_only = repo(
            old.into_store(),
            VaultKeys::new(vk, 1).with_cks(HashMap::new()),
        );
        let new = VaultKeys::new(VaultKey::generate(), 2).with_cak(2, VaultKey::generate());
        assert!(matches!(
            ck_only.reseal_for_rotation(&new, &HashMap::new()),
            Err(RepoError::Unresealable(_))
        ));
    }

    #[test]
    fn resealing_refuses_unknown_and_newer_rows() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let new = VaultKeys::new(VaultKey::generate(), 2).with_cak(2, VaultKey::generate());
        for (rtype, schema) in [("mystery", 2), ("node", 99)] {
            let mut r = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
            let id = Uuid::new_v4();
            r.store_mut()
                .put_remote(&crate::RecordRow {
                    id,
                    rtype: rtype.into(),
                    schema,
                    envelope: vec![1, 2, 3],
                    deleted: false,
                    version: None,
                })
                .unwrap();
            assert!(matches!(
                r.reseal_for_rotation(&new, &HashMap::new()),
                Err(RepoError::Unresealable(bad)) if bad == id
            ));
        }
    }

    #[test]
    fn old_format_credentials_are_keyed_by_a_reseal() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut old = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
        let c = cred("legacy");
        old.save_credential(&c, 1).unwrap();
        assert_eq!(old.store().get(c.id).unwrap().unwrap().schema, 2);
        let new = full_keys(&VaultKey::generate(), 2, vault);
        let out = old.reseal_for_rotation(&new, &HashMap::new()).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].schema,
            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
        );
    }
    #[test]
    fn credentials_are_reframed_under_a_new_cak_keeping_their_cks() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        let (a, b) = (cred("a"), cred("b"));
        owner.save_credential(&a, 1).unwrap();
        owner.save_credential(&b, 1).unwrap();
        // An old-format one too.
        let mut legacy = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
        let c = cred("c");
        legacy.save_credential(&c, 1).unwrap();
        let row = legacy.store().get(c.id).unwrap().unwrap();
        owner.store_mut().put_remote(&row).unwrap();

        let (cak, derived) = (VaultKey::generate(), derive_cak(&vk, vault));
        let ck_a = ck_of(&owner, a.id);
        let rows = owner
            .reframed_credentials((1, &derived), (2, &cak))
            .unwrap();
        assert_eq!(rows.len(), 3);
        for row in &rows {
            owner.store_mut().put_remote(row).unwrap();
        }
        assert_eq!(owner.store().outbox_count().unwrap(), 2, "no new queueing");
        // The new CAK reads all three; the old frame is gone and the CK is kept.
        owner.set_keys(VaultKeys::new(vk.clone(), 1).with_cak(2, cak.clone()));
        for id in [a.id, b.id, c.id] {
            assert_eq!(frame_of(&owner, id).0, 2);
            assert!(owner.load_credential(id).unwrap().is_some());
        }
        assert_eq!(ck_of(&owner, a.id).as_bytes(), ck_a.as_bytes());
        // Nothing is left to do, and a repository without the CAK skips the rows.
        assert!(owner
            .reframed_credentials((1, &derived), (2, &cak))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn rekeying_locally_moves_every_readable_row_in_place_and_keeps_the_sync_state() {
        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
        let (mut r, a, b) = populated(&vk, vault, &pk);
        r.store_mut().set_version(a.id, Some(b"v1")).unwrap();
        let queued = r.store().outbox_count().unwrap();
        let old_ck_a = ck_of(&r, a.id);
        let overlay_before: Vec<_> = r
            .store()
            .all_records()
            .unwrap()
            .into_iter()
            .filter(|row| row.rtype == RTYPE_OVERLAY)
            .collect();

        let (vk2, cak2, fresh_b) = (
            VaultKey::generate(),
            VaultKey::generate(),
            VaultKey::generate(),
        );
        let new = VaultKeys::new(vk2, 2).with_cak(2, cak2).with_pk(pk.clone());
        let new_cks = HashMap::from([(b.id, fresh_b.clone())]);
        let moved = r
            .rekey_local(new, &new_cks, &[("grant", Some(b"new")), ("old", None)])
            .unwrap();
        assert_eq!(moved, 6, "every live record but the overlay");

        // The repository now holds the new keys and reads everything with them.
        assert_eq!(r.key_id(), 2);
        let loaded = r.load_credentials(3).unwrap();
        assert_eq!((loaded.credentials.len(), loaded.unreadable), (2, 0));
        assert_eq!(r.load_credential(a.id).unwrap(), Some(a.clone()));
        assert_eq!(r.load_tree(3).unwrap().tree.iter().count(), 1);
        assert_eq!(r.load_vault_settings().unwrap().unwrap().name, "Home");
        assert_eq!(ck_of(&r, a.id).as_bytes(), old_ck_a.as_bytes());
        assert_eq!(ck_of(&r, b.id).as_bytes(), fresh_b.as_bytes());
        assert_eq!(frame_of(&r, a.id).0, 2);
        // Versions and the outbox are as they were: an unsent edit is still
        // unsent (now under the new key), and the overlay was left alone.
        assert_eq!(
            r.store().get(a.id).unwrap().unwrap().version.as_deref(),
            Some(&b"v1"[..])
        );
        assert_eq!(r.store().outbox_count().unwrap(), queued);
        let overlay_after: Vec<_> = r
            .store()
            .all_records()
            .unwrap()
            .into_iter()
            .filter(|row| row.rtype == RTYPE_OVERLAY)
            .collect();
        assert_eq!(overlay_before, overlay_after);
        assert_eq!(r.load_overlays().unwrap().len(), 1);
        // The meta pairs went in with the rows.
        assert_eq!(r.store().meta_get("grant").unwrap().unwrap(), b"new");
    }

    #[test]
    fn a_ck_only_holder_rekeys_its_credentials_under_the_granted_keys_and_leaves_the_rest() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
        let (a, b) = (cred("a"), cred("b"));
        owner.save_credential(&a, 1).unwrap();
        owner.save_credential(&b, 1).unwrap();
        let cks = HashMap::from([(a.id, ck_of(&owner, a.id))]);
        let mut editor = repo(owner.into_store(), VaultKeys::new(vk, 1).with_cks(cks));
        let mut edited = a.clone();
        edited.name = "a (unsent)".into();
        editor.save_credential(&edited, 2).unwrap();
        let frame_a = frame_of(&editor, a.id);
        let b_row = editor.store().get(b.id).unwrap().unwrap();

        // The rotation gave a a fresh key; b is no longer shared (and wasn't readable).
        let fresh_a = VaultKey::generate();
        let new = VaultKeys::new(VaultKey::generate(), 2)
            .with_cks(HashMap::from([(a.id, fresh_a.clone())]));
        assert_eq!(editor.rekey_local(new, &HashMap::new(), &[]).unwrap(), 1);
        let loaded = editor.load_credentials(3).unwrap();
        assert_eq!(loaded.credentials.len(), 1);
        assert_eq!(loaded.credentials[0].name, "a (unsent)");
        assert_eq!(ck_of(&editor, a.id).as_bytes(), fresh_a.as_bytes());
        assert_eq!(frame_of(&editor, a.id), frame_a, "the stored frame is kept");
        assert_eq!(editor.store().get(b.id).unwrap().unwrap(), b_row);
        assert!(editor.store().outbox_count().unwrap() >= 1);
    }

    #[test]
    fn resealing_for_a_rotation_can_be_limited_to_some_records() {
        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
        let (r, a, _) = populated(&vk, vault, &pk);
        let new = VaultKeys::new(VaultKey::generate(), 2).with_cak(2, VaultKey::generate());
        let only = std::collections::HashSet::from([a.id, Uuid::new_v4()]);
        let some = r
            .reseal_records_for_rotation(&new, &HashMap::new(), Some(&only))
            .unwrap();
        assert_eq!(some.iter().map(|x| x.id).collect::<Vec<_>>(), vec![a.id]);
        let none = r
            .reseal_records_for_rotation(&new, &HashMap::new(), Some(&Default::default()))
            .unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn a_merge_keeps_the_servers_credential_key_not_ours() {
        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
        let keys = full_keys(&vk, 1, vault);
        let mut ours = repo(Store::open_in_memory().unwrap(), keys.clone());
        let mut theirs = repo(Store::open_in_memory().unwrap(), keys);
        let a = cred("a");
        ours.save_credential(&a, 1).unwrap();
        theirs.save_credential(&a, 1).unwrap();
        let server_row = theirs.store().get(a.id).unwrap().unwrap();
        // The same credential under two different keys, as after a rotation
        // that gave it a fresh one.
        assert_ne!(
            ck_of(&ours, a.id).as_bytes(),
            ck_of(&theirs, a.id).as_bytes()
        );
        let payload = theirs.payload(&server_row).unwrap();
        let merged = ours.seal_merged(&server_row, &payload).unwrap();
        ours.store_mut().put_remote(&merged).unwrap();
        assert_eq!(
            ck_of(&ours, a.id).as_bytes(),
            ck_of(&theirs, a.id).as_bytes()
        );
        assert_eq!(ours.load_credential(a.id).unwrap(), Some(a));
    }
}
