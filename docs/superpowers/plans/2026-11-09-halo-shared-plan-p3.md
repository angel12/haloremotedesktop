# Halo Server Shared Vaults — Plan P3: the client

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** everything the Rust client does for shared vaults, up to the Swift boundary:
- vault key material (VK, CAK, granted CKs, the derived Personal Key) in `core-store`, with overlays and resealing for rotation;
- the shared-vault endpoints, `stale_key`, `forbidden` and the stream events in `sync-http`;
- membership-log verification, key pins and commitment checks before any server vault opens;
- the Swift-facing `VaultMembers`, rotation and rekey following, `VaultAccess` and Save for me in `ffi`;
- end-to-end scenarios, a lying server, and the Swift API record that Plan P4 builds on.

**Architecture:**
- **`core-store`'s `Repository` holds a `VaultKeys`** instead of a VK plus a derived CAK. A credential opens with the CAK when its frame's `cak_key_id` matches, else with a CK from the grant; anything else stays unreadable and untouched. Overlays live under the Personal Key with `key_id` 0.
- **The server's word is never enough.** `crates/ffi/src/server_trust.rs` fetches the membership log, replays it (`halo-vault-log`), checks the device's checkpoint, pins every member's keys per account, and opens the grant only if each key matches the log's commitment. The verified log, checkpoint and grant are cached in the vault database's meta, so a vault unlocks offline with the same checks.
- **The Personal Key is derived** on each device (`UserKeyPair::personal_key`, Plan P1). Nothing about it touches the network, so Save for me works offline.
- **Rotation** (`server_rotation.rs`) runs on its own thread per vault on a Manager's device. Every member follows `members_changed`, `rekeyed` and `stale_key` by verifying again and resealing local rows in place (`Repository::rekey_local`).

**Tech Stack:** UniFFI 0.32, rusqlite, `halo-vault-log` and `halo-core-vault` (Plan P1), the in-process server from Plan P2 for tests. No new third-party crates, so `ThirdPartyNotices.txt` doesn't change.

**Spec:** `docs/superpowers/specs/2026-11-09-halo-server-shared-vaults-design.md`, §3, §4.4–4.5, §6, §8 and the client rows of §9.

**Builds on:** Plans P1 and P2 (`docs/superpowers/plans/2026-11-09-halo-shared-plan-p1.md`, `…-p2.md`), applied first.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/shared-p3`, one task per commit, with the full gate re-run on every commit of P1–P3 after the review fixes were folded in.
- `cargo test --workspace` totals after each task: 1546, 1557, 1574, 1587, 1621, 1631 and 1636 (1530 before).
- An independent review found one critical issue: the server chose each member's Personal Key, so a lying server could hand a member a key it knew and read their saved sign-ins. The user chose to derive the key on the device instead, which removed it from the server in Plans P1 and P2 too.
- Its important findings were fixed inside their tasks:
  - the trust cache could move back to an older verified log; it now only moves forward, and adopting new keys writes the cache atomically with the rows (Tasks 3, 5);
  - a member whose scope widened didn't see records hidden earlier; widening now re-pulls from 0 (Task 5);
  - a legacy vault's owner could sign a genesis for a vault key only the server vouched for; a device with nothing of its own to check the key against now refuses and asks for the vault to be opened on a device that has it (Task 3);
  - a rotation could sign the rotating Manager's own removal; it never does (Task 5).
- **Not run:** the Swift app (Plan P4), and a real network between devices (every test uses the in-process server).

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check` (it must stay unchanged)
- **Known flaky tests:** `halo-session`'s `tests/proxmox.rs` compares wall-clock time and can fail on a loaded machine. If it alone fails, rerun it once.
- **The Swift app doesn't compile after Task 5.** `ServerAccountListener` gains required methods that Plan P4's Task 1 implements. Apply P3 and P4 together before building the app.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Secrets:** every key is a `VaultKey`, zeroized on drop. Nothing logs a key. Pins and caches hold public keys and sealed blobs only.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **The Personal Key is derived** on each device; there is no `wrapped_pk` and no personal-key endpoint (Tasks 1, 2, 6; the spec was updated).
- **A rollback or fork refuses the vault** rather than opening it read-only (Task 3).
- **Role and scope come from the replayed log,** not from the grant or `GET /members` (Task 3).
- **A changed key blocks a vault only if that user signed an entry;** otherwise the member is shown as Key changed (Task 3).
- **A non-owner can't open a legacy vault** until its owner's device has posted the genesis; the error is retryable (Task 3).
- **Backups of a server vault re-frame credentials under the derived CAK,** so the Local copy can read them (Task 3).
- **`reseal_for_rotation`** is the name of the spec's resealing step, because `reseal_all` already exists for copy and restore (Task 1).
- **The §6.3 rotation runs synchronously** on the caller's thread before the add or change that needs it; a rotation after a removal or narrowing runs in the background (Task 5).
- **Staging batches** are 200 records or 8 MiB, under the server's 16 MiB request cap (Task 5).
- **Fresh credential keys** go to every credential someone who lost access could read since the last rotate, worked out from the log, so a member added and removed in between counts (Task 5).
- **A forbidden push** drops the local change (or the record, if the server never had it), re-pulls, and calls `record_forbidden` (Task 6).
- **`ServerAccountListener` gains four required methods:** `members_changed`, `rotation_progress`, `vault_trust_problem` and `record_forbidden` (Tasks 5, 6).

## File Structure

| File | Responsibility |
|---|---|
| `crates/core-store/src/keys.rs` | `VaultKeys`, overlay records, `reseal_for_rotation`, `rekey_local` support |
| `crates/core-store/src/repository.rs` | `Repository::with_keys`, `set_keys`, credential reads by CAK or CK, `credential_keys`, `reframed_credentials` |
| `crates/sync-http/src/{api,driver,engine,loops}.rs` | the new endpoints, `stale_key`/`forbidden`/`holds_key`, `VaultEvent`, `keys_changed`, `repull` |
| `crates/ffi/src/server_trust.rs` | pins, log fetch and verification, grant opening, the trust cache, new vaults with a genesis |
| `crates/ffi/src/server_members.rs` | `VaultMembers` and its Swift-facing records |
| `crates/ffi/src/server_rotation.rs` | rotating on a Manager's device, following rekeys and member changes on every device |
| `crates/ffi/src/server_access.rs` | `VaultAccess`, Save for me, saved sign-ins |
| `crates/ffi/src/shared_e2e.rs`, `server_lying_tests.rs` | three-user scenarios and a lying server |
| `docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt` | the Swift API record Plan P4 builds on |

---

### Task 1: feat(store): hold shared-vault key material, overlays and resealing

**Files:**
- Modify `crates/core-model/src/credential.rs`
- Modify `crates/core-model/src/lib.rs`
- Modify `crates/core-store/src/apply.rs`
- Create `crates/core-store/src/keys.rs`
- Modify `crates/core-store/src/lib.rs`
- Modify `crates/core-store/src/repository.rs`
- Modify `crates/ffi/src/error.rs`

**Interfaces:**
- Consumes: `halo_core_vault::{VaultKey, commit_*}`, the existing `Repository`, `RecordStore` and credential framing.
- Produces (`halo_core_store`):
  - `VaultKeys { vk, key_id, cak: Option<(u32, VaultKey)>, cks: HashMap<Uuid, VaultKey>, pk: Option<VaultKey> }` with builders `new`, `with_derived_cak`, `with_cak(id, cak)`, `with_cks`, `with_pk`;
  - `Repository::with_keys(store, keys, key_verified)`, `set_keys`, `keys()`; a VK-only repository still writes the legacy unkeyed format;
  - overlays: `save_overlay(host_id, &Credential, now)`, `load_overlays`, `overlay_for_host`, `delete_overlay`; `OverlayEntry { host_id, credential }` in `core-model`; `RTYPE_OVERLAY`; random record ids per entry;
  - `reseal_for_rotation(&self, new: &VaultKeys, new_cks) -> Result<Vec<ResealedRecord { id, rtype, schema, from_version, envelope }>, RepoError>`;
  - `RepoError::{NeedsAllCredentials, NoPersonalKey, Unresealable(Uuid)}`.

**Tests:** a CAK holder, a CK-only holder and a holder of no keys; an overlay round trip under the PK; two users saving for the same host get different ids; reseal round trips (every record opens only under the new keys); a CK-only edit keeps the frame; creating a credential without the CAK is refused.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/core-model/src/credential.rs b/crates/core-model/src/credential.rs
index 6273b5217257e76694a077034390afeafa61cbf7..9b34b3d7c16146adfa32bf78642b0dab765f9a0d 100644
--- a/crates/core-model/src/credential.rs
+++ b/crates/core-model/src/credential.rs
@@ -12,6 +12,15 @@ pub struct Credential {
     pub secret: CredentialSecret,
 }
 
+/// A member's private sign-in for one host ("Save for me"). Stored as an
+/// overlay record sealed under the member's Personal Key, so no other member can read it.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct OverlayEntry {
+    /// The host (a node id) this sign-in is for.
+    pub host_id: Uuid,
+    pub credential: Credential,
+}
+
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 #[serde(tag = "kind", rename_all = "snake_case")]
 pub enum CredentialSecret {
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 179d54674c1ed18ff675d9b0dfb796f6d0d3fb0a..0b7341b7a6366026a528503120ca6345bfdf7fbe 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -44,7 +44,7 @@ pub const CREDENTIAL_KEYED_SCHEMA_VERSION: u32 = 6;
 /// schema is above its own `SCHEMA_VERSION` untouched.
 pub const VAULT_SETTINGS_SCHEMA_VERSION: u32 = 6;
 
-pub use credential::{Credential, CredentialSecret};
+pub use credential::{Credential, CredentialSecret, OverlayEntry};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
 pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
 pub use pin::pin_inherited;
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 17d522f872bffe2bfd1364ece6985c70c4f7cedf..8d54eaea86df4f08a3fdffcbdf82f02e10a9ae39 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -183,7 +183,7 @@ impl Repository {
         // which remove their inbox marker. A retry (or restart) finishes cleanup.
         let mut intent = report.clone();
         for entry in &entries {
-            if is_vault_record(&entry.rtype) || entry.rtype == RTYPE_DELETED_MARKER {
+            if is_synced_record(&entry.rtype) || entry.rtype == RTYPE_DELETED_MARKER {
                 intent.changed.push(entry.id);
                 intent.types.insert(if entry.rtype == RTYPE_DELETED_MARKER {
                     self.store()
@@ -207,7 +207,7 @@ impl Repository {
                         .insert(rtype.unwrap_or_else(|| RTYPE_NODE.to_owned()));
                     continue;
                 }
-                if !is_vault_record(&entry.rtype) {
+                if !is_synced_record(&entry.rtype) {
                     if entry.rtype == RTYPE_VAULT_HEADER {
                         continue;
                     }
@@ -522,7 +522,13 @@ impl Repository {
 /// The vault header's record type; the sync engine handles those rows.
 const RTYPE_VAULT_HEADER: &str = "vault_header";
 
-/// Records that belong to the vault (not the header).
+/// Records the sync engine merges: the vault's records and this member's overlays.
+fn is_synced_record(rtype: &str) -> bool {
+    is_vault_record(rtype) || rtype == crate::RTYPE_OVERLAY
+}
+
+/// Records that belong to the vault (not the header). Overlays are the
+/// member's own, so a vault copy or restore carries them over unchanged.
 fn is_vault_record(rtype: &str) -> bool {
     [
         RTYPE_NODE,
diff --git a/crates/core-store/src/keys.rs b/crates/core-store/src/keys.rs
new file mode 100644
index 0000000000000000000000000000000000000000..a746b0d5a836f22e1f41f5f0021ee304b18cef83
--- /dev/null
+++ b/crates/core-store/src/keys.rs
@@ -0,0 +1,546 @@
+//! The key material one member holds for a vault.
+
+use std::collections::HashMap;
+
+use halo_core_vault::{VaultKey, CAK_DERIVED_KEY_ID};
+use uuid::Uuid;
+
+/// Everything a device can decrypt with. A vault the app owns has the Vault
+/// Key and the derived CAK; a shared-vault member has what their grant
+/// opened: the VK, and then the CAK (all credentials), some Credential Keys
+/// (a Selected scope) or neither, plus their Personal Key for overlays.
+#[derive(Debug, Clone)]
+pub struct VaultKeys {
+    pub vk: VaultKey,
+    pub key_id: u32,
+    /// `(cak_key_id, CAK)`; id 1 is the CAK derived from the VK.
+    pub cak: Option<(u32, VaultKey)>,
+    /// A Selected scope: the CKs opened from the grant, by credential id.
+    pub cks: HashMap<Uuid, VaultKey>,
+    /// The Personal Key, which seals overlay records.
+    pub pk: Option<VaultKey>,
+}
+
+impl VaultKeys {
+    /// A Vault Key alone: no credential keys, no Personal Key.
+    pub fn new(vk: VaultKey, key_id: u32) -> Self {
+        Self {
+            vk,
+            key_id,
+            cak: None,
+            cks: HashMap::new(),
+            pk: None,
+        }
+    }
+
+    /// Adds the CAK derived from the VK (`cak_key_id` 1).
+    #[must_use]
+    pub fn with_derived_cak(self, cak: VaultKey) -> Self {
+        self.with_cak(CAK_DERIVED_KEY_ID, cak)
+    }
+
+    #[must_use]
+    pub fn with_cak(mut self, cak_key_id: u32, cak: VaultKey) -> Self {
+        self.cak = Some((cak_key_id, cak));
+        self
+    }
+
+    #[must_use]
+    pub fn with_cks(mut self, cks: HashMap<Uuid, VaultKey>) -> Self {
+        self.cks = cks;
+        self
+    }
+
+    #[must_use]
+    pub fn with_pk(mut self, pk: VaultKey) -> Self {
+        self.pk = Some(pk);
+        self
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use std::collections::HashMap;
+
+    use halo_core_model::{Credential, CredentialSecret, Node, SecretText, VaultSettings};
+    use halo_core_vault::{derive_cak, Envelope, VaultError};
+    use uuid::Uuid;
+
+    use super::*;
+    use crate::keyed_credential::KeyedFrame;
+    use crate::{
+        rules_for, InboxRow, RepoError, Repository, Store, RTYPE_CREDENTIAL, RTYPE_OVERLAY,
+    };
+
+    fn cred(name: &str) -> Credential {
+        Credential {
+            id: Uuid::new_v4(),
+            name: name.into(),
+            username: "admin".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new("pw"),
+            },
+        }
+    }
+
+    fn full_keys(vk: &VaultKey, key_id: u32, vault: Uuid) -> VaultKeys {
+        VaultKeys::new(vk.clone(), key_id).with_derived_cak(derive_cak(vk, vault))
+    }
+
+    fn repo(store: Store, keys: VaultKeys) -> Repository {
+        Repository::with_keys(store, keys, true)
+    }
+
+    fn frame_of(r: &Repository, id: Uuid) -> (u32, Vec<u8>) {
+        let row = r.store().get(id).unwrap().unwrap();
+        let frame = KeyedFrame::parse(&row.envelope).unwrap();
+        (frame.cak_key_id, frame.wrapped_ck.to_vec())
+    }
+
+    fn ck_of(r: &Repository, id: Uuid) -> VaultKey {
+        let row = r.store().get(id).unwrap().unwrap();
+        let frame = KeyedFrame::parse(&row.envelope).unwrap();
+        r.credential_key(id, &frame).unwrap()
+    }
+
+    #[test]
+    fn a_cak_holder_reads_and_writes_every_credential() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        let (a, b) = (cred("a"), cred("b"));
+        owner.save_credential(&a, 1).unwrap();
+        owner.save_credential(&b, 1).unwrap();
+        let loaded = owner.load_credentials(2).unwrap();
+        assert_eq!(loaded.credentials.len(), 2);
+        assert_eq!(loaded.unreadable, 0);
+        let mut edited = a.clone();
+        edited.name = "a2".into();
+        let ck = ck_of(&owner, a.id);
+        owner.save_credential(&edited, 3).unwrap();
+        assert_eq!(ck_of(&owner, a.id).as_bytes(), ck.as_bytes());
+        assert_eq!(owner.load_credential(a.id).unwrap().unwrap().name, "a2");
+    }
+
+    #[test]
+    fn a_ck_only_holder_reads_only_its_credentials() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        let (a, b) = (cred("a"), cred("b"));
+        owner.save_credential(&a, 1).unwrap();
+        owner.save_credential(&b, 1).unwrap();
+        let cks = HashMap::from([(a.id, ck_of(&owner, a.id))]);
+        let mut editor = repo(owner.into_store(), VaultKeys::new(vk, 1).with_cks(cks));
+        let loaded = editor.load_credentials(2).unwrap();
+        assert_eq!(loaded.credentials, vec![a.clone()]);
+        assert_eq!((loaded.unreadable, loaded.quarantined), (1, 0));
+        assert!(matches!(
+            editor.load_credential(b.id),
+            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(1)))
+        ));
+        // An edit outside the grant is refused, not clobbered.
+        let before = editor.store().get(b.id).unwrap().unwrap();
+        let mut edit_b = b.clone();
+        edit_b.name = "x".into();
+        assert!(editor.save_credential(&edit_b, 3).is_err());
+        assert_eq!(editor.store().get(b.id).unwrap().unwrap(), before);
+    }
+
+    #[test]
+    fn a_ck_only_edit_keeps_the_ck_and_the_wrapped_frame() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        let a = cred("a");
+        owner.save_credential(&a, 1).unwrap();
+        let ck = ck_of(&owner, a.id);
+        let frame = frame_of(&owner, a.id);
+        let mut editor = repo(
+            owner.into_store(),
+            VaultKeys::new(vk.clone(), 1).with_cks(HashMap::from([(a.id, ck.clone())])),
+        );
+        let mut edited = a.clone();
+        edited.username = "root".into();
+        editor.save_credential(&edited, 2).unwrap();
+        assert_eq!(frame_of(&editor, a.id), frame);
+        assert_eq!(ck_of(&editor, a.id).as_bytes(), ck.as_bytes());
+        assert_eq!(editor.load_credential(a.id).unwrap(), Some(edited.clone()));
+        // The owner still reads the edited row through the CAK.
+        let owner = repo(editor.into_store(), full_keys(&vk, 1, vault));
+        assert_eq!(owner.load_credential(a.id).unwrap(), Some(edited));
+    }
+
+    #[test]
+    fn creating_a_credential_without_the_cak_is_refused() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        for keys in [
+            VaultKeys::new(vk.clone(), 1),
+            VaultKeys::new(vk.clone(), 1)
+                .with_cks(HashMap::from([(Uuid::new_v4(), VaultKey::generate())])),
+        ] {
+            let mut r = repo(Store::open_in_memory().unwrap(), keys);
+            let c = cred("new");
+            assert!(matches!(
+                r.save_credential(&c, 1),
+                Err(RepoError::NeedsAllCredentials)
+            ));
+            assert!(r.store().get(c.id).unwrap().is_none());
+            assert!(r.store().outbox(10).unwrap().is_empty());
+        }
+        let _ = vault;
+    }
+
+    #[test]
+    fn with_no_keys_every_credential_is_unreadable_but_other_records_open() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        owner.save_credential(&cred("a"), 1).unwrap();
+        owner
+            .save_node(&Node::new_folder("f", None, "V"), 1)
+            .unwrap();
+        let mut viewer = repo(owner.into_store(), VaultKeys::new(vk, 1));
+        let loaded = viewer.load_credentials(2).unwrap();
+        assert!(loaded.credentials.is_empty());
+        assert_eq!((loaded.unreadable, loaded.quarantined), (1, 0));
+        assert_eq!(viewer.load_tree(2).unwrap().tree.iter().count(), 1);
+        assert!(viewer.store().quarantined().unwrap().is_empty());
+    }
+
+    #[test]
+    fn a_frame_under_another_cak_id_needs_its_ck() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let a = cred("a");
+        let mut owner = repo(
+            Store::open_in_memory().unwrap(),
+            VaultKeys::new(vk.clone(), 1).with_cak(2, VaultKey::generate()),
+        );
+        owner.save_credential(&a, 1).unwrap();
+        assert_eq!(frame_of(&owner, a.id).0, 2);
+        let ck = ck_of(&owner, a.id);
+        // The derived CAK (id 1) doesn't match the frame's id.
+        let derived = repo(owner.into_store(), full_keys(&vk, 1, vault));
+        assert!(matches!(
+            derived.load_credential(a.id),
+            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(2)))
+        ));
+        let granted = repo(
+            derived.into_store(),
+            full_keys(&vk, 1, vault).with_cks(HashMap::from([(a.id, ck)])),
+        );
+        assert_eq!(granted.load_credential(a.id).unwrap(), Some(a));
+    }
+
+    fn overlay_repo(vk: &VaultKey, pk: &VaultKey) -> Repository {
+        repo(
+            Store::open_in_memory().unwrap(),
+            VaultKeys::new(vk.clone(), 1).with_pk(pk.clone()),
+        )
+    }
+
+    #[test]
+    fn an_overlay_is_sealed_under_the_personal_key_with_key_id_0() {
+        let (vk, pk) = (VaultKey::generate(), VaultKey::generate());
+        let mut r = overlay_repo(&vk, &pk);
+        let host = Uuid::new_v4();
+        let c = cred("mine");
+        r.save_overlay(host, &c, 1).unwrap();
+        assert_eq!(r.overlay_for_host(host).unwrap().unwrap().credential, c);
+        assert_eq!(r.overlay_for_host(Uuid::new_v4()).unwrap(), None);
+        assert_eq!(r.load_overlays().unwrap().len(), 1);
+        let rows = r.store().list_by_type(RTYPE_OVERLAY).unwrap();
+        assert_eq!(rows.len(), 1);
+        assert_ne!(rows[0].id, host);
+        assert_eq!(Envelope::from_bytes(&rows[0].envelope).unwrap().key_id, 0);
+        assert_eq!(r.store().outbox(10).unwrap(), vec![rows[0].id]);
+        // Neither the VK nor another personal key opens it.
+        let other = repo(
+            r.into_store(),
+            VaultKeys::new(vk.clone(), 1).with_pk(VaultKey::generate()),
+        );
+        assert!(other.load_overlays().unwrap().is_empty());
+        assert!(other.payload(&rows[0]).is_err());
+        let none = repo(other.into_store(), VaultKeys::new(vk, 1));
+        assert!(none.load_overlays().unwrap().is_empty());
+        assert!(matches!(
+            none.payload(&rows[0]),
+            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(0)))
+        ));
+    }
+
+    #[test]
+    fn saving_an_overlay_again_replaces_it_and_delete_removes_it() {
+        let (vk, pk) = (VaultKey::generate(), VaultKey::generate());
+        let mut r = overlay_repo(&vk, &pk);
+        let host = Uuid::new_v4();
+        r.save_overlay(host, &cred("one"), 1).unwrap();
+        let id = r.store().list_by_type(RTYPE_OVERLAY).unwrap()[0].id;
+        r.save_overlay(host, &cred("two"), 2).unwrap();
+        r.save_overlay(Uuid::new_v4(), &cred("other"), 3).unwrap();
+        assert_eq!(r.store().list_by_type(RTYPE_OVERLAY).unwrap().len(), 2);
+        assert_eq!(r.store().get(id).unwrap().unwrap().rtype, RTYPE_OVERLAY);
+        assert_eq!(
+            r.overlay_for_host(host).unwrap().unwrap().credential.name,
+            "two"
+        );
+        r.delete_overlay(host, 4).unwrap();
+        assert_eq!(r.overlay_for_host(host).unwrap(), None);
+        assert_eq!(r.load_overlays().unwrap().len(), 1);
+        r.delete_overlay(host, 5).unwrap();
+        assert!(r.store().get(id).unwrap().unwrap().deleted);
+    }
+
+    #[test]
+    fn overlay_ids_are_random_per_user_for_the_same_host() {
+        let vk = VaultKey::generate();
+        let host = Uuid::new_v4();
+        let mut ids = Vec::new();
+        for _ in 0..2 {
+            let mut r = overlay_repo(&vk, &VaultKey::generate());
+            r.save_overlay(host, &cred("x"), 1).unwrap();
+            ids.push(r.store().list_by_type(RTYPE_OVERLAY).unwrap()[0].id);
+        }
+        assert_ne!(ids[0], ids[1]);
+        assert!(!ids.contains(&host));
+    }
+
+    #[test]
+    fn saving_an_overlay_needs_the_personal_key() {
+        let mut r = repo(
+            Store::open_in_memory().unwrap(),
+            VaultKeys::new(VaultKey::generate(), 1),
+        );
+        assert!(matches!(
+            r.save_overlay(Uuid::new_v4(), &cred("x"), 1),
+            Err(RepoError::NoPersonalKey)
+        ));
+    }
+
+    #[test]
+    fn overlays_sync_between_devices_of_the_same_user_and_replace_whole() {
+        let (vk, pk) = (VaultKey::generate(), VaultKey::generate());
+        let (mut a, mut b) = (overlay_repo(&vk, &pk), overlay_repo(&vk, &pk));
+        assert_eq!(rules_for(RTYPE_OVERLAY).atomic, &[""]);
+        let host = Uuid::new_v4();
+        a.save_overlay(host, &cred("from a"), 1).unwrap();
+        let row = a.store().list_by_type(RTYPE_OVERLAY).unwrap().remove(0);
+        let inbox = |row: &crate::RecordRow, version: &[u8]| InboxRow {
+            id: row.id,
+            rtype: row.rtype.clone(),
+            schema: row.schema,
+            envelope: row.envelope.clone(),
+            version: version.to_vec(),
+        };
+        b.store_mut().inbox_put(&inbox(&row, b"v1")).unwrap();
+        let report = b.drain_inbox(2).unwrap();
+        assert_eq!(report.changed, vec![row.id]);
+        assert_eq!(
+            b.overlay_for_host(host).unwrap().unwrap().credential.name,
+            "from a"
+        );
+        // B edits (reusing A's record id), then A's newer edit arrives: whole-record merge.
+        b.save_overlay(host, &cred("from b"), 3).unwrap();
+        a.save_overlay(host, &cred("from a 2"), 9).unwrap();
+        let newer = a.store().get(row.id).unwrap().unwrap();
+        b.store_mut().inbox_put(&inbox(&newer, b"v2")).unwrap();
+        b.drain_inbox(10).unwrap();
+        let got = b.overlay_for_host(host).unwrap().unwrap().credential;
+        assert_eq!(got.name, "from a 2");
+        assert_eq!(b.load_overlays().unwrap().len(), 1);
+    }
+
+    /// A vault with one of each record type, a tombstone and an overlay.
+    fn populated(
+        vk: &VaultKey,
+        vault: Uuid,
+        pk: &VaultKey,
+    ) -> (Repository, Credential, Credential) {
+        let mut r = repo(
+            Store::open_in_memory().unwrap(),
+            full_keys(vk, 1, vault).with_pk(pk.clone()),
+        );
+        let (a, b) = (cred("a"), cred("b"));
+        r.save_credential(&a, 1).unwrap();
+        r.save_credential(&b, 1).unwrap();
+        r.save_node(&Node::new_host("h", None, "V", "10.0.0.1"), 1)
+            .unwrap();
+        r.save_vault_settings(
+            &VaultSettings {
+                name: "Home".into(),
+                moved_to: None,
+            },
+            1,
+        )
+        .unwrap();
+        r.trust_host("h", 22, "ssh-ed25519", "SHA256:x", 1).unwrap();
+        r.ack_insecure(
+            "h",
+            3389,
+            halo_core_model::Protocol::Rdp,
+            halo_core_model::InsecureKind::Unencrypted,
+            1,
+        )
+        .unwrap();
+        r.save_overlay(Uuid::new_v4(), &cred("overlay"), 1).unwrap();
+        let gone = cred("gone");
+        r.save_credential(&gone, 1).unwrap();
+        r.delete_record(gone.id, RTYPE_CREDENTIAL, 2).unwrap();
+        (r, a, b)
+    }
+
+    #[test]
+    fn resealing_covers_every_live_non_overlay_record_and_opens_only_under_the_new_keys() {
+        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
+        let (old, a, b) = populated(&vk, vault, &pk);
+        let live: Vec<_> = old
+            .store()
+            .all_records()
+            .unwrap()
+            .into_iter()
+            .filter(|r| !r.deleted && r.rtype != RTYPE_OVERLAY)
+            .collect();
+        assert_eq!(live.len(), 6);
+        let (vk2, cak2) = (VaultKey::generate(), VaultKey::generate());
+        let new = VaultKeys::new(vk2.clone(), 2).with_cak(2, cak2.clone());
+        let fresh_b = VaultKey::generate();
+        let new_cks = HashMap::from([(b.id, fresh_b.clone())]);
+        let old_ck_a = ck_of(&old, a.id);
+        let resealed = old.reseal_for_rotation(&new, &new_cks).unwrap();
+        assert_eq!(resealed.len(), live.len());
+        assert!(resealed.iter().all(|r| r.rtype != RTYPE_OVERLAY));
+
+        let mut target = Store::open_in_memory().unwrap();
+        for r in &resealed {
+            let src = live.iter().find(|l| l.id == r.id).unwrap();
+            assert_eq!((&r.rtype, r.schema), (&src.rtype, src.schema.max(2)));
+            assert_eq!(r.from_version, src.version);
+            assert_ne!(r.envelope, src.envelope);
+            target
+                .put_remote(&crate::RecordRow {
+                    id: r.id,
+                    rtype: r.rtype.clone(),
+                    schema: r.schema,
+                    envelope: r.envelope.clone(),
+                    deleted: false,
+                    version: Some(b"v".to_vec()),
+                })
+                .unwrap();
+        }
+        // Under the new keys everything opens, content unchanged.
+        let mut fresh = repo(target, new.clone());
+        assert_eq!(fresh.load_credentials(3).unwrap().credentials.len(), 2);
+        assert_eq!(fresh.load_credential(a.id).unwrap(), Some(a.clone()));
+        assert_eq!(fresh.load_credential(b.id).unwrap(), Some(b.clone()));
+        assert_eq!(fresh.load_tree(3).unwrap().tree.iter().count(), 1);
+        assert_eq!(fresh.load_known_hosts(3).unwrap().len(), 1);
+        assert_eq!(fresh.load_insecure_acks(3).unwrap().len(), 1);
+        assert_eq!(fresh.load_vault_settings().unwrap().unwrap().name, "Home");
+        // A kept CK stays; a replaced one is the fresh CK.
+        assert_eq!(ck_of(&fresh, a.id).as_bytes(), old_ck_a.as_bytes());
+        assert_eq!(ck_of(&fresh, b.id).as_bytes(), fresh_b.as_bytes());
+        assert_eq!(frame_of(&fresh, a.id).0, 2);
+
+        // The old keys open none of them, whether derived CAK, old CK or the old VK.
+        let old_ck_b = ck_of(&old, b.id);
+        let target = fresh.into_store();
+        let mut stale = repo(
+            target,
+            full_keys(&vk, 1, vault)
+                .with_cks(HashMap::from([(a.id, old_ck_a.clone()), (b.id, old_ck_b)])),
+        );
+        for r in &resealed {
+            let row = stale.store().get(r.id).unwrap().unwrap();
+            assert!(stale.payload(&row).is_err(), "{} opened", r.rtype);
+        }
+        assert_eq!(stale.load_credentials(4).unwrap().credentials.len(), 0);
+        // Same VK id, but a CK-only holder of the unchanged CK can't open either (new inner key id).
+        stale.set_keys(VaultKeys::new(vk2.clone(), 2));
+        assert_eq!(stale.load_credentials(4).unwrap().unreadable, 2);
+        assert_eq!(stale.load_vault_settings().unwrap().unwrap().name, "Home");
+    }
+
+    #[test]
+    fn set_keys_swaps_to_the_rotated_material() {
+        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
+        let (mut r, a, _) = populated(&vk, vault, &pk);
+        let new = VaultKeys::new(VaultKey::generate(), 2)
+            .with_cak(2, VaultKey::generate())
+            .with_pk(pk);
+        let resealed = r.reseal_for_rotation(&new, &HashMap::new()).unwrap();
+        let rows: Vec<_> = resealed
+            .into_iter()
+            .map(|x| crate::RecordRow {
+                id: x.id,
+                rtype: x.rtype,
+                schema: x.schema,
+                envelope: x.envelope,
+                deleted: false,
+                version: None,
+            })
+            .collect();
+        r.store_mut().put_local_all(&rows, 5).unwrap();
+        r.set_keys(new);
+        assert_eq!(r.key_id(), 2);
+        assert_eq!(r.load_credential(a.id).unwrap(), Some(a));
+        assert_eq!(r.load_overlays().unwrap().len(), 1, "overlays survive");
+    }
+
+    #[test]
+    fn resealing_needs_the_cak_on_both_sides_and_never_drops_a_record() {
+        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
+        let (old, _, _) = populated(&vk, vault, &pk);
+        let no_cak = VaultKeys::new(VaultKey::generate(), 2);
+        assert!(matches!(
+            old.reseal_for_rotation(&no_cak, &HashMap::new()),
+            Err(RepoError::NeedsAllCredentials)
+        ));
+        // A holder of a single CK can't reseal the credentials it can't read.
+        let ck_only = repo(
+            old.into_store(),
+            VaultKeys::new(vk, 1).with_cks(HashMap::new()),
+        );
+        let new = VaultKeys::new(VaultKey::generate(), 2).with_cak(2, VaultKey::generate());
+        assert!(matches!(
+            ck_only.reseal_for_rotation(&new, &HashMap::new()),
+            Err(RepoError::Unresealable(_))
+        ));
+    }
+
+    #[test]
+    fn resealing_refuses_unknown_and_newer_rows() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let new = VaultKeys::new(VaultKey::generate(), 2).with_cak(2, VaultKey::generate());
+        for (rtype, schema) in [("mystery", 2), ("node", 99)] {
+            let mut r = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+            let id = Uuid::new_v4();
+            r.store_mut()
+                .put_remote(&crate::RecordRow {
+                    id,
+                    rtype: rtype.into(),
+                    schema,
+                    envelope: vec![1, 2, 3],
+                    deleted: false,
+                    version: None,
+                })
+                .unwrap();
+            assert!(matches!(
+                r.reseal_for_rotation(&new, &HashMap::new()),
+                Err(RepoError::Unresealable(bad)) if bad == id
+            ));
+        }
+    }
+
+    #[test]
+    fn old_format_credentials_are_keyed_by_a_reseal() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut old = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
+        let c = cred("legacy");
+        old.save_credential(&c, 1).unwrap();
+        assert_eq!(old.store().get(c.id).unwrap().unwrap().schema, 2);
+        let new = full_keys(&VaultKey::generate(), 2, vault);
+        let out = old.reseal_for_rotation(&new, &HashMap::new()).unwrap();
+        assert_eq!(out.len(), 1);
+        assert_eq!(
+            out[0].schema,
+            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+        );
+    }
+}
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index 02f582560bb473400b23a6e072b019fefd8c99fc..9586f582657b22efb48e7a8e23ea8d644260342a 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -3,6 +3,7 @@
 mod apply;
 mod error;
 mod keyed_credential;
+mod keys;
 mod records;
 mod repository;
 mod snapshot;
@@ -11,11 +12,12 @@ mod sync;
 
 pub use apply::{DrainReport, Merged, TRASH_DAYS};
 pub use error::StoreError;
+pub use keys::VaultKeys;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
     rules_for, LoadedCredentials, LoadedTree, MigrateReport, NewRecord, RepoError, Repository,
-    RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
-    RTYPE_VAULT_SETTINGS, VAULT_SETTINGS_RECORD_ID,
+    ResealedRecord, RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE,
+    RTYPE_OVERLAY, RTYPE_PINNED_CERT, RTYPE_VAULT_SETTINGS, VAULT_SETTINGS_RECORD_ID,
 };
 pub use snapshot::{
     check_backup, list_snapshots, prune_daily_snapshots, prune_snapshots, restore_snapshot,
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 32add66d59ead41094d36bae1e48d91e42fe03e6..cca5a80b09bad895d9f8f4b6d0694165202bce11 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,11 +1,13 @@
 use halo_core_model::{
-    node_schema, Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol,
-    Tree, VaultSettings, BASE_SCHEMA_VERSION, CREDENTIAL_KEYED_SCHEMA_VERSION, SCHEMA_VERSION,
-    VAULT_SETTINGS_SCHEMA_VERSION,
+    node_schema, Credential, InsecureAck, InsecureKind, KnownHost, Node, OverlayEntry, PinnedCert,
+    Protocol, Tree, VaultSettings, BASE_SCHEMA_VERSION, CREDENTIAL_KEYED_SCHEMA_VERSION,
+    SCHEMA_VERSION, VAULT_SETTINGS_SCHEMA_VERSION,
 };
 use halo_core_sync::{
     stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, SETTINGS_RULES, TRUST_RULES,
 };
+use std::collections::HashMap;
+
 use halo_core_vault::{
     open, seal, unwrap_credential_key, wrap_credential_key, Envelope, RecordAad, VaultError,
     VaultKey, CAK_DERIVED_KEY_ID,
@@ -17,6 +19,7 @@ use uuid::Uuid;
 use zeroize::Zeroizing;
 
 use crate::keyed_credential::{self, KeyedFrame};
+use crate::keys::VaultKeys;
 use crate::sync::{new_device_id, META_DEVICE_ID};
 use crate::{RecordRow, Store, StoreError};
 
@@ -26,6 +29,11 @@ pub const RTYPE_KNOWN_HOST: &str = "known_host";
 pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
 pub const RTYPE_PINNED_CERT: &str = "pinned_cert";
 pub const RTYPE_VAULT_SETTINGS: &str = "vault_settings";
+/// A member's private sign-in for a host, sealed under their Personal Key.
+pub const RTYPE_OVERLAY: &str = "overlay";
+
+/// The envelope `key_id` of every overlay (the Personal Key has no rotation).
+const OVERLAY_KEY_ID: u32 = 0;
 
 /// The one vault-settings record's fixed id. Every vault has its own store
 /// (and its own sync zone), so a constant is enough; it also makes two
@@ -41,6 +49,8 @@ pub fn rules_for(rtype: &str) -> &'static Rules {
         RTYPE_NODE => &NODE_RULES,
         RTYPE_CREDENTIAL => &CREDENTIAL_RULES,
         RTYPE_VAULT_SETTINGS => &SETTINGS_RULES,
+        // Only the owner writes an overlay: the newest copy wins whole.
+        RTYPE_OVERLAY => &TRUST_RULES,
         _ => &TRUST_RULES,
     }
 }
@@ -70,6 +80,27 @@ pub enum RepoError {
     Json(#[from] serde_json::Error),
     #[error("vault key does not match this store")]
     WrongVaultKey,
+    /// Creating a credential needs the Credentials-All Key to wrap its new key.
+    #[error("creating a credential needs access to all credentials")]
+    NeedsAllCredentials,
+    /// Overlays are sealed under the Personal Key, which this device doesn't hold.
+    #[error("no personal key")]
+    NoPersonalKey,
+    /// A live record that can't be re-encrypted for a rotation (unknown type,
+    /// newer schema, or sealed under a key this device lacks).
+    #[error("record {0} can't be re-encrypted")]
+    Unresealable(Uuid),
+}
+
+/// One record re-encrypted by [`Repository::reseal_for_rotation`], ready to stage.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct ResealedRecord {
+    pub id: Uuid,
+    pub rtype: String,
+    pub schema: u32,
+    /// The backend version of the stored row this was resealed from.
+    pub from_version: Option<Vec<u8>>,
+    pub envelope: Vec<u8>,
 }
 
 /// What one [`Repository::migrate_credentials`] batch did.
@@ -120,6 +151,9 @@ pub(crate) fn quarantine_reason(e: &RepoError) -> String {
         RepoError::Clock(_) => "clock exhausted".to_owned(),
         RepoError::Store(_) => "store".to_owned(),
         RepoError::WrongVaultKey => "wrong vault key".to_owned(),
+        RepoError::NeedsAllCredentials => "needs all credentials".to_owned(),
+        RepoError::NoPersonalKey => "no personal key".to_owned(),
+        RepoError::Unresealable(_) => "unresealable".to_owned(),
     }
 }
 
@@ -147,55 +181,76 @@ impl NewRecord<'_> {
 /// Encrypted persistence for model types. Requires an unlocked Vault Key.
 pub struct Repository {
     store: Store,
-    key: VaultKey,
-    key_id: u32,
+    /// Boxed: the key set is large and the repository sits inside enums.
+    keys: Box<VaultKeys>,
     /// True when the key was proven against the vault header (`VaultHeader::verify_key`).
     key_verified: bool,
-    /// The Credentials-All Key (id [`CAK_DERIVED_KEY_ID`]); without it keyed credentials can't be read or written.
-    cak: Option<VaultKey>,
+    /// Built from a bare Vault Key and no CAK yet: credentials are written in
+    /// the old unkeyed format. Any other constructor means keyed credentials only.
+    legacy_unkeyed: bool,
     pub(crate) clock: Clock,
 }
 
 impl Repository {
     /// The key was verified against the vault header, so every decrypt failure is corruption.
+    /// Credentials stay in the old format until [`Self::with_cak`].
     pub fn new_verified(store: Store, key: VaultKey, key_id: u32) -> Self {
-        Self::new(store, key, key_id, true)
+        Self::new(store, VaultKeys::new(key, key_id), true, true)
     }
 
     /// The key is unproven; a load where nothing decrypts is treated as a wrong key.
+    /// Credentials stay in the old format until [`Self::with_cak`].
     pub fn new_unverified(store: Store, key: VaultKey, key_id: u32) -> Self {
-        Self::new(store, key, key_id, false)
+        Self::new(store, VaultKeys::new(key, key_id), false, true)
     }
 
-    fn new(mut store: Store, key: VaultKey, key_id: u32, key_verified: bool) -> Self {
+    /// A repository over the full key material of a (shared) vault. Credentials
+    /// are keyed: creating one needs `keys.cak` ([`RepoError::NeedsAllCredentials`]).
+    pub fn with_keys(store: Store, keys: VaultKeys, key_verified: bool) -> Self {
+        Self::new(store, keys, key_verified, false)
+    }
+
+    fn new(mut store: Store, keys: VaultKeys, key_verified: bool, legacy_unkeyed: bool) -> Self {
         // A clock that can't be read or saved starts from zero with a fresh
         // device id: still correct, only less likely to win ties.
         let clock = load_clock(&mut store)
             .unwrap_or_else(|_| Clock::new(Uuid::new_v4().as_u128() as u32, Hlc::default()));
         Self {
             store,
-            key,
-            key_id,
+            keys: Box::new(keys),
             key_verified,
-            cak: None,
+            legacy_unkeyed,
             clock,
         }
     }
 
-    /// Supplies the Credentials-All Key (`derive_cak`), enabling the keyed credential format.
+    /// Supplies the derived Credentials-All Key (`derive_cak`, id
+    /// [`CAK_DERIVED_KEY_ID`]), enabling the keyed credential format.
     #[must_use]
     pub fn with_cak(mut self, cak: VaultKey) -> Self {
-        self.cak = Some(cak);
+        self.keys.cak = Some((CAK_DERIVED_KEY_ID, cak));
+        self.legacy_unkeyed = false;
         self
     }
 
+    /// Swaps the key material, e.g. after a rotation committed. Stored rows
+    /// must already be sealed under the new keys (see [`Self::reseal_for_rotation`]).
+    pub fn set_keys(&mut self, keys: VaultKeys) {
+        *self.keys = keys;
+        self.legacy_unkeyed = false;
+    }
+
+    pub fn keys(&self) -> &VaultKeys {
+        &self.keys
+    }
+
     pub fn key_id(&self) -> u32 {
-        self.key_id
+        self.keys.key_id
     }
 
     /// The vault key, to verify a header that arrived from another device.
     pub fn key(&self) -> &VaultKey {
-        &self.key
+        &self.keys.vk
     }
 
     /// A clock reading for a local edit, persisted so it never repeats.
@@ -566,75 +621,27 @@ impl Repository {
         Ok(Some(self.seal_payload(id, rtype, &Payload { r, c })?))
     }
 
-    /// Select the schema before sealing: it is authenticated as part of the AAD.
-    fn schema_for(rtype: &str, payload: &Payload) -> u32 {
-        match rtype {
-            RTYPE_NODE => Node::deserialize(&payload.r).map_or(SCHEMA_VERSION, |n| node_schema(&n)),
-            RTYPE_CREDENTIAL => {
-                Credential::deserialize(&payload.r).map_or(SCHEMA_VERSION, |c| match c.secret {
-                    halo_core_model::CredentialSecret::ApiToken { .. } => {
-                        halo_core_model::API_TOKEN_SCHEMA_VERSION
-                    }
-                    _ => BASE_SCHEMA_VERSION,
-                })
-            }
-            // A record naming a protocol an older app doesn't know is stamped
-            // past that app, which then leaves it alone instead of quarantining it.
-            RTYPE_PINNED_CERT => PinnedCert::deserialize(&payload.r)
-                .map_or(SCHEMA_VERSION, |c| protocol_schema(c.protocol)),
-            RTYPE_INSECURE_ACK => InsecureAck::deserialize(&payload.r)
-                .map_or(SCHEMA_VERSION, |a| protocol_schema(a.protocol)),
-            RTYPE_VAULT_SETTINGS => VAULT_SETTINGS_SCHEMA_VERSION,
-            _ => BASE_SCHEMA_VERSION,
-        }
-    }
-
     /// Seals a payload as a row at the schema it needs (no version; the store keeps the old one).
     ///
-    /// With a CAK set, credentials are written in the keyed format (see
-    /// `keyed_credential`), reusing the CK of the stored row when it is keyed.
+    /// Credentials are written in the keyed format (see `keyed_credential`),
+    /// reusing the CK of the stored row when it is keyed. With the CAK the CK
+    /// is wrapped afresh; with only that CK the stored frame is kept as it is.
+    /// A new credential without the CAK is [`RepoError::NeedsAllCredentials`].
+    /// Overlays are sealed under the Personal Key.
     pub fn seal_payload(
         &self,
         id: Uuid,
         rtype: &str,
         payload: &Payload,
     ) -> Result<RecordRow, RepoError> {
-        let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
-        let cak = self.cak.as_ref().filter(|_| rtype == RTYPE_CREDENTIAL);
-        let schema = if cak.is_some() {
-            CREDENTIAL_KEYED_SCHEMA_VERSION
-        } else {
-            Self::schema_for(rtype, payload)
-        };
-        let aad = RecordAad {
-            record_id: id,
-            record_type: rtype,
-            schema_version: schema,
-        };
-        let envelope = match cak {
-            None => seal(&self.key, self.key_id, &aad, &plaintext)?.to_bytes(),
-            Some(cak) => {
-                let ck = match self.stored_credential_key(id, cak) {
-                    Some(ck) => ck,
-                    None => VaultKey::generate(),
-                };
-                let wrapped = wrap_credential_key(cak, CAK_DERIVED_KEY_ID, id, &ck)?;
-                let inner = seal(&ck, self.key_id, &aad, &plaintext)?.to_bytes();
-                keyed_credential::encode(CAK_DERIVED_KEY_ID, &wrapped, &inner)?
-            }
-        };
-        Ok(RecordRow {
-            id,
-            rtype: rtype.to_owned(),
-            schema,
-            envelope,
-            deleted: false,
-            version: None,
-        })
+        let held = (rtype == RTYPE_CREDENTIAL && !self.legacy_unkeyed)
+            .then(|| self.stored_credential_key(id))
+            .flatten();
+        seal_row(&self.keys, self.legacy_unkeyed, id, rtype, payload, held)
     }
 
-    /// The CK of the stored keyed row for `id`, so edits keep one CK per credential.
-    fn stored_credential_key(&self, id: Uuid, cak: &VaultKey) -> Option<VaultKey> {
+    /// The CK (and its stored frame) of the keyed row for `id`, so edits keep one CK per credential.
+    fn stored_credential_key(&self, id: Uuid) -> Option<HeldCk> {
         let row = self.store.get(id).ok()??;
         if row.deleted
             || row.rtype != RTYPE_CREDENTIAL
@@ -643,37 +650,63 @@ impl Repository {
             return None;
         }
         let frame = KeyedFrame::parse(&row.envelope).ok()?;
-        if frame.cak_key_id != CAK_DERIVED_KEY_ID {
-            return None;
+        let ck = self.credential_key(id, &frame).ok()?;
+        Some(HeldCk {
+            ck,
+            frame: Some((frame.cak_key_id, frame.wrapped_ck.to_vec())),
+        })
+    }
+
+    /// Opens a keyed frame's CK: with our CAK when its id matches the frame's,
+    /// else with the CK we were granted for this credential.
+    pub(crate) fn credential_key(
+        &self,
+        id: Uuid,
+        frame: &KeyedFrame<'_>,
+    ) -> Result<VaultKey, RepoError> {
+        if let Some((cak_id, cak)) = &self.keys.cak {
+            if *cak_id == frame.cak_key_id {
+                return Ok(unwrap_credential_key(
+                    cak,
+                    frame.cak_key_id,
+                    id,
+                    frame.wrapped_ck,
+                )?);
+            }
+        }
+        match self.keys.cks.get(&id) {
+            Some(ck) => Ok(ck.clone()),
+            None => Err(VaultError::CredentialKeyUnavailable(frame.cak_key_id).into()),
         }
-        unwrap_credential_key(cak, frame.cak_key_id, id, frame.wrapped_ck).ok()
     }
 
     /// Opens a row into its record and clocks. Schema-1 rows have no clocks.
     ///
-    /// Keyed credentials need the CAK; without it (or for an unknown CAK id)
-    /// this fails with [`VaultError::CredentialKeyUnavailable`], which loads
-    /// count as unreadable rather than quarantining the row.
+    /// Keyed credentials need the CAK or their CK; without either this fails
+    /// with [`VaultError::CredentialKeyUnavailable`], which loads count as
+    /// unreadable rather than quarantining the row. Overlays need the Personal
+    /// Key and fail the same way (key id 0) without it.
     pub fn payload(&self, row: &RecordRow) -> Result<Payload, RepoError> {
         let aad = RecordAad {
             record_id: row.id,
             record_type: &row.rtype,
             schema_version: row.schema,
         };
-        let plaintext =
-            if row.rtype == RTYPE_CREDENTIAL && row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION {
-                let frame = KeyedFrame::parse(&row.envelope)?;
-                let cak = match &self.cak {
-                    Some(cak) if frame.cak_key_id == CAK_DERIVED_KEY_ID => cak,
-                    _ => return Err(VaultError::CredentialKeyUnavailable(frame.cak_key_id).into()),
-                };
-                let ck = unwrap_credential_key(cak, frame.cak_key_id, row.id, frame.wrapped_ck)?;
-                let inner = Envelope::from_bytes(frame.inner)?;
-                open(&ck, self.key_id, &aad, &inner)?
-            } else {
-                let envelope = Envelope::from_bytes(&row.envelope)?;
-                open(&self.key, self.key_id, &aad, &envelope)?
+        let plaintext = if row.rtype == RTYPE_OVERLAY {
+            let Some(pk) = &self.keys.pk else {
+                return Err(VaultError::CredentialKeyUnavailable(OVERLAY_KEY_ID).into());
             };
+            let envelope = Envelope::from_bytes(&row.envelope)?;
+            open(pk, OVERLAY_KEY_ID, &aad, &envelope)?
+        } else if row.rtype == RTYPE_CREDENTIAL && row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION {
+            let frame = KeyedFrame::parse(&row.envelope)?;
+            let ck = self.credential_key(row.id, &frame)?;
+            let inner = Envelope::from_bytes(frame.inner)?;
+            open(&ck, self.keys.key_id, &aad, &inner)?
+        } else {
+            let envelope = Envelope::from_bytes(&row.envelope)?;
+            open(&self.keys.vk, self.keys.key_id, &aad, &envelope)?
+        };
         if row.schema < 2 {
             Ok(Payload {
                 r: serde_json::from_slice(&plaintext)?,
@@ -684,6 +717,149 @@ impl Repository {
         }
     }
 
+    /// Saves the sign-in this member keeps for `host_id`. An existing entry for
+    /// the host is replaced; a new one gets a random record id (record ids are
+    /// shared by the whole vault, so they must not be guessable from the host).
+    /// Needs the Personal Key ([`RepoError::NoPersonalKey`]).
+    pub fn save_overlay(
+        &mut self,
+        host_id: Uuid,
+        credential: &Credential,
+        now_ms: i64,
+    ) -> Result<(), RepoError> {
+        if self.keys.pk.is_none() {
+            return Err(RepoError::NoPersonalKey);
+        }
+        let id = self
+            .overlays_for_host(host_id)?
+            .first()
+            .map_or_else(Uuid::new_v4, |(id, _)| *id);
+        let entry = OverlayEntry {
+            host_id,
+            credential: credential.clone(),
+        };
+        self.put(id, RTYPE_OVERLAY, &entry, now_ms)
+    }
+
+    /// Every sign-in this member saved. Empty without the Personal Key.
+    pub fn load_overlays(&self) -> Result<Vec<OverlayEntry>, RepoError> {
+        Ok(self
+            .overlay_rows()?
+            .into_iter()
+            .map(|(_, _, entry)| entry)
+            .collect())
+    }
+
+    /// The sign-in this member saved for `host_id`, if any.
+    pub fn overlay_for_host(&self, host_id: Uuid) -> Result<Option<OverlayEntry>, RepoError> {
+        Ok(self
+            .overlays_for_host(host_id)?
+            .into_iter()
+            .next()
+            .map(|(_, entry)| entry))
+    }
+
+    /// Deletes the sign-in saved for `host_id` (every entry for it, should two
+    /// devices have created one each). Nothing saved is not an error.
+    pub fn delete_overlay(&mut self, host_id: Uuid, now_ms: i64) -> Result<(), RepoError> {
+        for (id, _) in self.overlays_for_host(host_id)? {
+            self.delete_record(id, RTYPE_OVERLAY, now_ms)?;
+        }
+        Ok(())
+    }
+
+    /// The live overlay entries for a host, newest first, with their record ids.
+    fn overlays_for_host(&self, host_id: Uuid) -> Result<Vec<(Uuid, OverlayEntry)>, RepoError> {
+        Ok(self
+            .overlay_rows()?
+            .into_iter()
+            .filter(|(_, _, entry)| entry.host_id == host_id)
+            .map(|(id, _, entry)| (id, entry))
+            .collect())
+    }
+
+    /// Readable live overlays as `(record id, clock, entry)`, newest first. Rows
+    /// that can't be opened (no Personal Key, corrupt) are skipped.
+    fn overlay_rows(&self) -> Result<Vec<(Uuid, Hlc, OverlayEntry)>, RepoError> {
+        if self.keys.pk.is_none() {
+            return Ok(Vec::new());
+        }
+        let mut found = Vec::new();
+        for row in self.store.list_by_type(RTYPE_OVERLAY)? {
+            if row.deleted || row.schema > SCHEMA_VERSION {
+                continue;
+            }
+            let Ok(payload) = self.payload(&row) else {
+                continue;
+            };
+            let Ok(entry) = OverlayEntry::deserialize(&payload.r) else {
+                continue;
+            };
+            let at = payload.c.values().copied().max().unwrap_or_default();
+            found.push((row.id, at, entry));
+        }
+        found.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
+        Ok(found)
+    }
+
+    /// Re-encrypts every live non-overlay record for a rotation: under `new`'s
+    /// VK and key id, with credentials keyed under `new`'s CAK. A credential gets
+    /// its CK from `new_cks` when present (a fresh CK for what the departed
+    /// could read), else keeps its CK. Content and clocks are unchanged and the
+    /// store is not touched; stage the result, then [`Self::set_keys`] once the
+    /// commit lands. Overlays and tombstones are skipped.
+    ///
+    /// Needs the CAK in both key sets ([`RepoError::NeedsAllCredentials`] for
+    /// `new`), and fails with [`RepoError::Unresealable`] on a live record it
+    /// can't read or doesn't understand: rotating must never drop data.
+    pub fn reseal_for_rotation(
+        &self,
+        new: &VaultKeys,
+        new_cks: &HashMap<Uuid, VaultKey>,
+    ) -> Result<Vec<ResealedRecord>, RepoError> {
+        if new.cak.is_none() {
+            return Err(RepoError::NeedsAllCredentials);
+        }
+        let mut out = Vec::new();
+        for row in self.store.all_records()? {
+            if row.deleted || row.rtype == RTYPE_OVERLAY {
+                continue;
+            }
+            if row.schema > SCHEMA_VERSION || !is_resealable(&row.rtype) {
+                return Err(RepoError::Unresealable(row.id));
+            }
+            let payload = match self.payload(&row) {
+                Ok(p) => p,
+                Err(RepoError::Vault(
+                    VaultError::CredentialKeyUnavailable(_) | VaultError::UnsupportedVersion(_),
+                )) => return Err(RepoError::Unresealable(row.id)),
+                Err(e) => return Err(e),
+            };
+            let held = if row.rtype == RTYPE_CREDENTIAL {
+                let ck = match new_cks.get(&row.id) {
+                    Some(ck) => Some(ck.clone()),
+                    None if row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION => {
+                        let frame = KeyedFrame::parse(&row.envelope)?;
+                        Some(self.credential_key(row.id, &frame)?)
+                    }
+                    None => None,
+                };
+                ck.map(|ck| HeldCk { ck, frame: None })
+            } else {
+                None
+            };
+            let sealed = seal_row(new, false, row.id, &row.rtype, &payload, held)?;
+            out.push(ResealedRecord {
+                id: row.id,
+                rtype: row.rtype,
+                schema: sealed.schema,
+                from_version: row.version,
+                envelope: sealed.envelope,
+            });
+        }
+        Ok(out)
+    }
+
     /// Re-seals up to `limit` readable, live, old-format credentials into the keyed
     /// format and queues them for sync. The record and its clocks are unchanged.
     /// Call again until `remaining` is 0. Needs a CAK; idempotent.
@@ -692,7 +868,7 @@ impl Repository {
         now_ms: i64,
         limit: usize,
     ) -> Result<MigrateReport, RepoError> {
-        if self.cak.is_none() {
+        if self.keys.cak.is_none() {
             return Err(VaultError::CredentialKeyUnavailable(CAK_DERIVED_KEY_ID).into());
         }
         let mut pending = Vec::new();
@@ -720,6 +896,106 @@ impl Repository {
         Ok(T::deserialize(&payload.r)?)
     }
 }
+/// Select the schema before sealing: it is authenticated as part of the AAD.
+fn schema_for(rtype: &str, payload: &Payload) -> u32 {
+    match rtype {
+        RTYPE_NODE => Node::deserialize(&payload.r).map_or(SCHEMA_VERSION, |n| node_schema(&n)),
+        RTYPE_CREDENTIAL => {
+            Credential::deserialize(&payload.r).map_or(SCHEMA_VERSION, |c| match c.secret {
+                halo_core_model::CredentialSecret::ApiToken { .. } => {
+                    halo_core_model::API_TOKEN_SCHEMA_VERSION
+                }
+                _ => BASE_SCHEMA_VERSION,
+            })
+        }
+        // A record naming a protocol an older app doesn't know is stamped
+        // past that app, which then leaves it alone instead of quarantining it.
+        RTYPE_PINNED_CERT => PinnedCert::deserialize(&payload.r)
+            .map_or(SCHEMA_VERSION, |c| protocol_schema(c.protocol)),
+        RTYPE_INSECURE_ACK => InsecureAck::deserialize(&payload.r)
+            .map_or(SCHEMA_VERSION, |a| protocol_schema(a.protocol)),
+        RTYPE_VAULT_SETTINGS => VAULT_SETTINGS_SCHEMA_VERSION,
+        _ => BASE_SCHEMA_VERSION,
+    }
+}
+
+/// A credential's existing CK, and the wrapped copy a CK-only holder must keep.
+struct HeldCk {
+    ck: VaultKey,
+    /// The stored frame's `(cak_key_id, wrapped CK)`.
+    frame: Option<(u32, Vec<u8>)>,
+}
+
+/// Seals one record under `keys`. See [`Repository::seal_payload`]; `held` is
+/// the credential's CK when it already has one. `legacy_unkeyed` writes
+/// credentials in the old format under the VK.
+fn seal_row(
+    keys: &VaultKeys,
+    legacy_unkeyed: bool,
+    id: Uuid,
+    rtype: &str,
+    payload: &Payload,
+    held: Option<HeldCk>,
+) -> Result<RecordRow, RepoError> {
+    let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
+    let keyed = rtype == RTYPE_CREDENTIAL && !legacy_unkeyed;
+    let schema = if keyed {
+        CREDENTIAL_KEYED_SCHEMA_VERSION
+    } else {
+        schema_for(rtype, payload)
+    };
+    let aad = RecordAad {
+        record_id: id,
+        record_type: rtype,
+        schema_version: schema,
+    };
+    let envelope = if rtype == RTYPE_OVERLAY {
+        let pk = keys.pk.as_ref().ok_or(RepoError::NoPersonalKey)?;
+        seal(pk, OVERLAY_KEY_ID, &aad, &plaintext)?.to_bytes()
+    } else if keyed {
+        let (cak_key_id, wrapped, ck) = match (&keys.cak, held) {
+            (Some((cak_key_id, cak)), held) => {
+                let ck = held.map_or_else(VaultKey::generate, |h| h.ck);
+                let wrapped = wrap_credential_key(cak, *cak_key_id, id, &ck)?;
+                (*cak_key_id, wrapped, ck)
+            }
+            (
+                None,
+                Some(HeldCk {
+                    ck,
+                    frame: Some((cak_key_id, wrapped)),
+                }),
+            ) => (cak_key_id, wrapped, ck),
+            (None, _) => return Err(RepoError::NeedsAllCredentials),
+        };
+        let inner = seal(&ck, keys.key_id, &aad, &plaintext)?.to_bytes();
+        keyed_credential::encode(cak_key_id, &wrapped, &inner)?
+    } else {
+        seal(&keys.vk, keys.key_id, &aad, &plaintext)?.to_bytes()
+    };
+    Ok(RecordRow {
+        id,
+        rtype: rtype.to_owned(),
+        schema,
+        envelope,
+        deleted: false,
+        version: None,
+    })
+}
+
+/// The record types a rotation re-encrypts under the new Vault Key.
+fn is_resealable(rtype: &str) -> bool {
+    [
+        RTYPE_NODE,
+        RTYPE_CREDENTIAL,
+        RTYPE_KNOWN_HOST,
+        RTYPE_INSECURE_ACK,
+        RTYPE_PINNED_CERT,
+        RTYPE_VAULT_SETTINGS,
+    ]
+    .contains(&rtype)
+}
+
 /// The schema an app must have to know `protocol`.
 fn protocol_schema(protocol: Protocol) -> u32 {
     match protocol {
@@ -1675,7 +1951,7 @@ mod keyed_credential_tests {
         let row = r.store().get(id).unwrap().unwrap();
         let frame = KeyedFrame::parse(&row.envelope).unwrap();
         unwrap_credential_key(
-            r.cak.as_ref().unwrap(),
+            &r.keys.cak.as_ref().unwrap().1,
             frame.cak_key_id,
             id,
             frame.wrapped_ck,
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index 86f696a077d457b6138c6714b8a88a1ae937a5e7..34775baf954d037b71fb9286e30f82e3f4e540db 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -183,6 +183,12 @@ impl HaloError {
             RepoError::Json(_) => {
                 Self::new(ErrorKind::Corrupt, "A record couldn't be read.", false)
             }
+            // The app doesn't reach these until the shared-vault wiring lands.
+            RepoError::NeedsAllCredentials => {
+                Self::unexpected("This vault doesn't let you create credentials.")
+            }
+            RepoError::NoPersonalKey => Self::unexpected("This device has no personal key."),
+            RepoError::Unresealable(_) => Self::unexpected("A record couldn't be re-encrypted."),
         }
     }
 }
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/core-model/src/credential.rs crates/core-model/src/lib.rs crates/core-store/src/apply.rs crates/core-store/src/keys.rs crates/core-store/src/lib.rs crates/core-store/src/repository.rs crates/ffi/src/error.rs
git commit -m "$(cat <<'MSG'
feat(store): hold shared-vault key material, overlays and resealing

Repository now holds a VaultKeys set (VK and key id, an optional CAK with
its id, the Credential Keys granted under a Selected scope, and the
Personal Key) instead of a VK plus a derived CAK.

- Credentials open with the CAK when the frame's cak_key_id matches ours,
  else with a granted CK; otherwise they stay unreadable and untouched.
- An edit keeps the credential's CK. A holder of only that CK keeps the
  stored wrapped-CK frame as it is; creating a credential without the CAK
  is RepoError::NeedsAllCredentials. Repositories built from a bare VK
  (new_verified/new_unverified) still write the old unkeyed format until
  with_cak, so existing callers behave as before.
- Overlay records (rtype "overlay", payload { host_id, credential }) are
  sealed under the Personal Key with envelope key_id 0, merge as whole
  records (last writer wins) and sync like other records. Their record ids
  are random per entry, never derived from the host id. save_overlay,
  load_overlays, overlay_for_host and delete_overlay manage them.
- reseal_for_rotation re-encrypts every live non-overlay record (nodes,
  credentials, trust records, vault settings) under the new keys, taking
  fresh CKs from new_cks, and returns { id, rtype, schema, from_version,
  envelope } for staging. It refuses rather than drops a record it cannot
  read. set_keys swaps the keys once a rotation commits.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 2: feat(sync): call the shared-vault endpoints and handle rekeys

**Files:**
- Modify `crates/ffi/src/server_vault.rs`
- Modify `crates/sync-http/src/api.rs`
- Modify `crates/sync-http/src/driver.rs`
- Modify `crates/sync-http/src/engine.rs`
- Modify `crates/sync-http/src/error.rs`
- Modify `crates/sync-http/src/lib.rs`
- Modify `crates/sync-http/src/loops.rs`
- Modify `crates/sync-http/tests/common/mod.rs`
- Create `crates/sync-http/tests/shared.rs`

**Interfaces:**
- Consumes: Plan P2's wire types (`halo_server_api`).
- Produces (`halo_sync_http`):
  - `ApiClient::{users, log, members, append_log, leave, start_rotation, stage_records, commit_rotation, abandon_rotation}`; `ClientError::{log_head(), ids(), is_unavailable(), code()}`;
  - `Outgoing.key_id`; `Engine::{stale_key(id, server_key_id), forbidden(id), holds_key(key_id) -> bool}` (defaults: no-op, no-op, true); `PushReport` counts both;
  - `SyncObserver::vault_event(vault, VaultEvent::{MembersChanged, Rekeyed { key_id }, StaleKey { key_id }})`;
  - after `rekeyed` or `stale_key` a vault pauses pull and push until `holds_key`; `ServerSync::keys_changed(vault)` re-checks, resets the cursor to 0 and pulls first;
  - test helpers in `crates/sync-http/tests/common/mod.rs`: `Member` (signed entries, `create_vault`, `add_viewer`, rotation helpers) and `FakeEngine`.

**Tests:** every new call against the in-process server; `stale_key` and `forbidden` reported and the record kept pending; the pause after `rekeyed` and the resume with a pull from 0; `members_changed` before `rekeyed`.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index 157fe81cfecda57b01cc32f9d7818e3c31723ac8..c62ad93ce86b646e0b70e1bd9120419f3742f5fc 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -14,6 +14,7 @@ use std::sync::Arc;
 use halo_core_model::Tree;
 use halo_core_store::{sync_keys, Repository, Store};
 use halo_core_vault::{derive_cak, open_vault_key, UserKeyPair, VaultHeader, VaultKey};
+use halo_server_api::RTYPE_OVERLAY;
 use halo_sync_http::{Engine, EngineError, Incoming, Outgoing};
 use uuid::Uuid;
 
@@ -264,6 +265,7 @@ impl Engine for ServerEngine {
             .outgoing(id.to_owned())
             .map_err(engine_error)?
             .map(|o| Outgoing {
+                key_id: if o.record_type == RTYPE_OVERLAY { 0 } else { 1 },
                 id: o.id,
                 rtype: o.record_type,
                 schema: o.schema,
diff --git a/crates/sync-http/src/api.rs b/crates/sync-http/src/api.rs
index ff2750b145b2b4fd58186b444f1971e25a53f0d0..06c2de6be08d827ff5588be2da80b9112bf721ee 100644
--- a/crates/sync-http/src/api.rs
+++ b/crates/sync-http/src/api.rs
@@ -5,10 +5,12 @@
 use std::time::Duration;
 
 use halo_server_api::{
-    ApiError, ApiVersion, ChangePasswordRequest, ChangesResponse, CreateVaultRequest, DeviceRename,
-    ErrorCode, InviteInfo, KeyPair, PassphraseUpdate, PushRequest, PushResponse, RefreshRequest,
-    RefreshResponse, SignInRequest, SignInResponse, VaultList, VaultSummary, API_VERSION,
-    API_VERSION_HEADER,
+    ApiError, ApiVersion, AppendLogRequest, AppendLogResponse, ChangePasswordRequest,
+    ChangesResponse, CommitRotationRequest, CommitRotationResponse, CreateVaultRequest,
+    DeviceRename, ErrorCode, InviteInfo, KeyPair, LeaveRequest, LogResponse, MembersResponse,
+    PassphraseUpdate, PushRequest, PushResponse, RefreshRequest, RefreshResponse, SignInRequest,
+    SignInResponse, StageRequest, StartRotationRequest, StartRotationResponse, UsersResponse,
+    VaultList, VaultSummary, API_VERSION, API_VERSION_HEADER,
 };
 use http_body_util::{BodyExt, Full, Limited};
 use hyper::body::Bytes;
@@ -28,6 +30,20 @@ pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
 /// Largest reply accepted (a full `/changes` page is far smaller).
 const MAX_REPLY: usize = 64 * 1024 * 1024;
 
+/// Percent-encodes `value` for a query string (everything but unreserved
+/// characters, byte by byte).
+fn query_escape(value: &str) -> String {
+    let mut out = String::with_capacity(value.len());
+    for b in value.bytes() {
+        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
+            out.push(char::from(b));
+        } else {
+            out.push_str(&format!("%{b:02X}"));
+        }
+    }
+    out
+}
+
 /// Aborts the connection task when the request is dropped.
 struct AbortOnDrop(tokio::task::JoinHandle<()>);
 
@@ -326,4 +342,144 @@ impl ApiClient {
         )
         .await
     }
+
+    /// `GET /users?q=`: members of the server whose name starts with `query`
+    /// (case-insensitive, at most 50, only users who have a key pair).
+    pub async fn users(&self, access: &str, query: &str) -> Result<UsersResponse, ClientError> {
+        self.json(
+            Method::GET,
+            &format!("/users?q={}", query_escape(query)),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
+    /// `GET /vaults/{v}/log`: the membership log's signed entries, in order.
+    /// With `after`, only those with a `seq` above it.
+    pub async fn log(
+        &self,
+        access: &str,
+        vault: Uuid,
+        after: Option<u64>,
+    ) -> Result<LogResponse, ClientError> {
+        let route = match after {
+            Some(seq) => format!("/vaults/{vault}/log?after={seq}"),
+            None => format!("/vaults/{vault}/log"),
+        };
+        self.json(Method::GET, &route, Some(access), None::<&()>)
+            .await
+    }
+
+    /// `GET /vaults/{v}/members`.
+    pub async fn members(&self, access: &str, vault: Uuid) -> Result<MembersResponse, ClientError> {
+        self.json(
+            Method::GET,
+            &format!("/vaults/{vault}/members"),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
+    /// `POST /vaults/{v}/log`: appends one signed entry, with the new
+    /// member's sealed keys for an `add` or a widening `change`. A stale
+    /// entry is `log_conflict` ([`ClientError::log_head`] is the server's head).
+    pub async fn append_log(
+        &self,
+        access: &str,
+        vault: Uuid,
+        request: &AppendLogRequest,
+    ) -> Result<AppendLogResponse, ClientError> {
+        self.json(
+            Method::POST,
+            &format!("/vaults/{vault}/log"),
+            Some(access),
+            Some(request),
+        )
+        .await
+    }
+
+    /// `POST /vaults/{v}/leave`: the caller's own signed `remove`.
+    pub async fn leave(
+        &self,
+        access: &str,
+        vault: Uuid,
+        request: &LeaveRequest,
+    ) -> Result<(), ClientError> {
+        self.empty(
+            Method::POST,
+            &format!("/vaults/{vault}/leave"),
+            Some(access),
+            Some(request),
+        )
+        .await
+    }
+
+    /// `POST /vaults/{v}/rotations`: opens a staged key rotation.
+    pub async fn start_rotation(
+        &self,
+        access: &str,
+        vault: Uuid,
+        request: &StartRotationRequest,
+    ) -> Result<StartRotationResponse, ClientError> {
+        self.json(
+            Method::POST,
+            &format!("/vaults/{vault}/rotations"),
+            Some(access),
+            Some(request),
+        )
+        .await
+    }
+
+    /// `PUT /vaults/{v}/rotations/{r}/records`: stages resealed records.
+    pub async fn stage_records(
+        &self,
+        access: &str,
+        vault: Uuid,
+        rotation: Uuid,
+        request: &StageRequest,
+    ) -> Result<(), ClientError> {
+        self.empty(
+            Method::PUT,
+            &format!("/vaults/{vault}/rotations/{rotation}/records"),
+            Some(access),
+            Some(request),
+        )
+        .await
+    }
+
+    /// `POST /vaults/{v}/rotations/{r}/commit`. `changed_since_stage` carries
+    /// the stale ids ([`ClientError::ids`]).
+    pub async fn commit_rotation(
+        &self,
+        access: &str,
+        vault: Uuid,
+        rotation: Uuid,
+        request: &CommitRotationRequest,
+    ) -> Result<CommitRotationResponse, ClientError> {
+        self.json(
+            Method::POST,
+            &format!("/vaults/{vault}/rotations/{rotation}/commit"),
+            Some(access),
+            Some(request),
+        )
+        .await
+    }
+
+    /// `DELETE /vaults/{v}/rotations/{r}`: abandons the rotation.
+    pub async fn abandon_rotation(
+        &self,
+        access: &str,
+        vault: Uuid,
+        rotation: Uuid,
+    ) -> Result<(), ClientError> {
+        self.empty(
+            Method::DELETE,
+            &format!("/vaults/{vault}/rotations/{rotation}"),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
 }
diff --git a/crates/sync-http/src/driver.rs b/crates/sync-http/src/driver.rs
index ad58def954e44745ff21f6a7d167c7e7054825c8..bff7c80941ff902043d70e62ca0e059fd320718c 100644
--- a/crates/sync-http/src/driver.rs
+++ b/crates/sync-http/src/driver.rs
@@ -17,9 +17,9 @@ use tokio_tungstenite::tungstenite::client::IntoClientRequest;
 use tokio_tungstenite::tungstenite::Message;
 use uuid::Uuid;
 
-use crate::loops::{pull, push, SyncError};
+use crate::loops::{pull, push, reset_cursor, SyncError};
 use crate::transport::connect;
-use crate::{ClientError, Engine, Session};
+use crate::{ClientError, Engine, EngineError, Session};
 
 /// The waits the driver uses. [`Timing::default`] is the spec's; tests shorten them.
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
@@ -73,6 +73,21 @@ pub enum SyncState {
     },
 }
 
+/// A shared-vault event for one vault, from the stream or a push result.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum VaultEvent {
+    /// The member list or the log changed: refresh both.
+    MembersChanged,
+    /// The vault key was rotated to `key_id`. The vault's sync is paused
+    /// until the engine holds that key ([`Engine::holds_key`]; tell the
+    /// driver with [`ServerSync::keys_changed`]); then it pulls from 0.
+    /// The server sends `members_changed` before this when members changed.
+    Rekeyed { key_id: u32 },
+    /// A push was refused as sealed under an older key: the vault is at
+    /// `key_id`. Handled like [`VaultEvent::Rekeyed`].
+    StaleKey { key_id: u32 },
+}
+
 /// Receives state changes, on the sync runtime. Implementations must not block.
 pub trait SyncObserver: Send + Sync {
     /// The server-wide state (the stream, sign-in, the API version) changed.
@@ -81,6 +96,22 @@ pub trait SyncObserver: Send + Sync {
     /// The vault was deleted on the server or access to it was removed. Its
     /// worker has stopped; the local copy is untouched.
     fn vault_gone(&self, vault: Uuid);
+    /// A shared-vault event for `vault` (see [`VaultEvent`]). Delivered even
+    /// when the vault isn't added to this [`ServerSync`]. The default does
+    /// nothing.
+    fn vault_event(&self, vault: Uuid, event: VaultEvent) {
+        let _ = (vault, event);
+    }
+}
+
+/// See [`Shared::key_wait`].
+enum KeyWait {
+    /// Not waiting for a key.
+    None,
+    /// Waiting: the engine doesn't hold the needed key yet.
+    Waiting,
+    /// The key arrived: the cursor was reset, so pull before pushing.
+    Resumed,
 }
 
 struct Worker {
@@ -103,6 +134,9 @@ struct Shared {
     vault_states: Mutex<HashMap<Uuid, SyncState>>,
     /// Vaults reported gone: later pokes for them are ignored.
     gone: Mutex<Vec<Uuid>>,
+    /// Vaults waiting for a newer key generation (after `rekeyed` or a
+    /// `stale_key` result): the generation the engine must hold.
+    awaiting_key: Mutex<HashMap<Uuid, u32>>,
 }
 
 fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
@@ -155,6 +189,12 @@ impl Shared {
         }
     }
 
+    fn vault_event(&self, vault: Uuid, event: VaultEvent) {
+        if !lock(&self.gone).contains(&vault) {
+            self.observer.vault_event(vault, event);
+        }
+    }
+
     fn poke(&self, vault: Uuid) {
         if lock(&self.gone).contains(&vault) {
             return;
@@ -164,7 +204,41 @@ impl Shared {
         }
     }
 
+    /// Pauses `vault` until its engine holds `key_id`. With `poke` the worker
+    /// re-checks at once (the engine may hold the key already).
+    fn await_key(&self, vault: Uuid, key_id: u32, poke: bool) {
+        if !lock(&self.workers).contains_key(&vault) {
+            return;
+        }
+        lock(&self.awaiting_key)
+            .entry(vault)
+            .and_modify(|k| *k = (*k).max(key_id))
+            .or_insert(key_id);
+        if poke {
+            self.poke(vault);
+        }
+    }
+
+    /// Where `vault` stands in a key wait. Once the engine holds the key the
+    /// wait ends and the saved cursor is reset to 0.
+    fn key_wait(&self, vault: Uuid, engine: &dyn Engine) -> Result<KeyWait, EngineError> {
+        let Some(needed) = lock(&self.awaiting_key).get(&vault).copied() else {
+            return Ok(KeyWait::None);
+        };
+        if !engine.holds_key(needed) {
+            return Ok(KeyWait::Waiting);
+        }
+        reset_cursor(engine)?;
+        // A newer generation named meanwhile keeps the wait going.
+        let mut waiting = lock(&self.awaiting_key);
+        if waiting.get(&vault) == Some(&needed) {
+            waiting.remove(&vault);
+        }
+        Ok(KeyWait::Resumed)
+    }
+
     fn gone(&self, vault: Uuid) {
+        lock(&self.awaiting_key).remove(&vault);
         {
             let mut gone = lock(&self.gone);
             if gone.contains(&vault) {
@@ -213,17 +287,35 @@ impl Shared {
         if self.halted().is_some() {
             return true;
         }
+        // After a rekey nothing is pulled or pushed until the new key is held
+        // (records would be unreadable, pushes stale); then it all starts at 0.
+        let mut pulling = pulling;
+        match self.key_wait(vault, engine) {
+            Ok(KeyWait::Waiting) => return true,
+            Ok(KeyWait::Resumed) => pulling = true,
+            Ok(KeyWait::None) => {}
+            Err(e) => {
+                self.failed(vault, SyncError::Engine(e));
+                return false;
+            }
+        }
         self.set_vault_state(vault, SyncState::Syncing);
         let result = async {
             if pulling {
                 pull(&self.session, vault, engine).await?;
             }
-            push(&self.session, vault, engine).await?;
-            Ok::<(), SyncError>(())
+            push(&self.session, vault, engine).await
         }
         .await;
         match result {
-            Ok(()) => {
+            Ok(report) => {
+                if let Some(key_id) = report.stale_key_id {
+                    // Sealed under an old key: wait for the new one. No poke
+                    // here (an engine that already holds it would spin).
+                    self.observer
+                        .vault_event(vault, VaultEvent::StaleKey { key_id });
+                    self.await_key(vault, key_id, false);
+                }
                 self.set_vault_state(vault, SyncState::Synced);
                 true
             }
@@ -367,8 +459,15 @@ async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
             }
             StreamEvent::Changed { changed, .. } => shared.poke(changed),
             StreamEvent::VaultGone { vault_gone } => shared.gone(vault_gone),
-            // Shared-vault events; the client handles them with P3.
-            StreamEvent::MembersChanged { .. } | StreamEvent::Rekeyed { .. } => {}
+            StreamEvent::MembersChanged { members_changed } => {
+                shared.vault_event(members_changed, VaultEvent::MembersChanged)
+            }
+            StreamEvent::Rekeyed { rekeyed, key_id } => {
+                // Pause first: the observer may supply the key right away.
+                shared.await_key(rekeyed, key_id, false);
+                shared.vault_event(rekeyed, VaultEvent::Rekeyed { key_id });
+                shared.poke(rekeyed);
+            }
             StreamEvent::SignedOut { signed_out } => {
                 if signed_out == SignOutReason::InvalidToken {
                     // The access token expired (or was never accepted): renew it.
@@ -464,6 +563,7 @@ impl ServerSync {
             server_state: Mutex::new(SyncState::Syncing),
             vault_states: Mutex::new(HashMap::new()),
             gone: Mutex::new(Vec::new()),
+            awaiting_key: Mutex::new(HashMap::new()),
         });
         let stream = runtime.spawn(stream_loop(shared.clone()));
         ServerSync { shared, stream }
@@ -477,6 +577,7 @@ impl ServerSync {
     /// Adding a vault again replaces its engine.
     pub fn add_vault(&self, vault: Uuid, engine: Arc<dyn Engine>) {
         lock(&self.shared.gone).retain(|v| *v != vault);
+        lock(&self.shared.awaiting_key).remove(&vault);
         let pull = Arc::new(Notify::new());
         let push = Arc::new(Notify::new());
         let task = self.shared.runtime.spawn(vault_worker(
@@ -500,8 +601,20 @@ impl ServerSync {
         }
     }
 
+    /// The engine now holds new keys for `vault` (its grant was fetched and
+    /// opened): if the vault waits for a key generation ([`VaultEvent::Rekeyed`],
+    /// [`VaultEvent::StaleKey`]) and [`Engine::holds_key`] says it has it, the
+    /// vault's cursor is reset and it pulls from 0, then pushes. Harmless
+    /// when the vault isn't waiting.
+    pub fn keys_changed(&self, vault: Uuid) {
+        if lock(&self.shared.awaiting_key).contains_key(&vault) {
+            self.shared.poke(vault);
+        }
+    }
+
     /// Stops syncing `vault` (the local copy and its sync state stay).
     pub fn remove_vault(&self, vault: Uuid) {
+        lock(&self.shared.awaiting_key).remove(&vault);
         if let Some(w) = lock(&self.shared.workers).remove(&vault) {
             w.task.abort();
         }
diff --git a/crates/sync-http/src/engine.rs b/crates/sync-http/src/engine.rs
index 3a4d936a11bd55ff48f607480ad2dce6c74482c5..19c6c89131169601c0f80703082c63ed26919616 100644
--- a/crates/sync-http/src/engine.rs
+++ b/crates/sync-http/src/engine.rs
@@ -27,6 +27,10 @@ pub struct Outgoing {
     pub envelope: Vec<u8>,
     pub deleted: bool,
     pub generation: u64,
+    /// The key generation the envelope is sealed under (the vault's
+    /// `key_id`); 0 for a personal overlay record. The server answers
+    /// `stale_key` for a lower one and `forbidden` for a higher one.
+    pub key_id: u32,
 }
 
 /// An engine call failed (storage, a locked vault, ...). The loop stops and
@@ -61,6 +65,36 @@ pub trait Engine: Send + Sync {
     /// Starts over: forgets every server version and the saved state and
     /// queues every record (the server lost changes it had acknowledged).
     fn reset(&self) -> Result<(), EngineError>;
+
+    /// The server refused the push of `id` because it was sealed under an
+    /// older key generation: the vault is now at `server_key_id`. The record
+    /// stays pending and is not retried until the engine holds that key (the
+    /// driver pauses the vault, see [`Engine::holds_key`]). The default does
+    /// nothing.
+    fn stale_key(&self, id: &str, server_key_id: u32) -> Result<(), EngineError> {
+        let _ = (id, server_key_id);
+        Ok(())
+    }
+
+    /// The server refused the push of `id` because this member may not write
+    /// it any more (a role or scope change). The record stays pending; the
+    /// engine decides whether to revert it to the server's copy. The push
+    /// doesn't offer it again in the same call. The default does nothing.
+    fn forbidden(&self, id: &str) -> Result<(), EngineError> {
+        let _ = id;
+        Ok(())
+    }
+
+    /// True when the engine can seal and open records under vault key
+    /// generation `key_id` (or a newer one). After a `rekeyed` event or a
+    /// `stale_key` push result, the driver holds back the vault's pull and
+    /// push until this is true, re-checking whenever `ServerSync::keys_changed`
+    /// is called. The default is always true: an engine that doesn't track
+    /// key generations never pauses.
+    fn holds_key(&self, key_id: u32) -> bool {
+        let _ = key_id;
+        true
+    }
 }
 
 /// The engine `version` for a server `seq`.
diff --git a/crates/sync-http/src/error.rs b/crates/sync-http/src/error.rs
index e343c328d4086cb3c361b570394973bbf26f9ea8..c125315d5714c8c49f86aed3e16c3e68189d84b1 100644
--- a/crates/sync-http/src/error.rs
+++ b/crates/sync-http/src/error.rs
@@ -1,4 +1,4 @@
-use halo_server_api::{ApiError, ApiVersion, ErrorCode};
+use halo_server_api::{ApiError, ApiVersion, ErrorCode, LogHead};
 
 /// Why a call to the server failed. Messages never contain tokens,
 /// passwords or key material.
@@ -38,6 +38,28 @@ impl ClientError {
         }
     }
 
+    /// With `log_conflict`: the server's current log head.
+    pub fn log_head(&self) -> Option<&LogHead> {
+        match self {
+            ClientError::Api { error, .. } => error.log_head.as_deref(),
+            _ => None,
+        }
+    }
+
+    /// With `changed_since_stage`: the records that changed or are missing.
+    pub fn ids(&self) -> Option<&[String]> {
+        match self {
+            ClientError::Api { error, .. } => error.ids.as_deref(),
+            _ => None,
+        }
+    }
+
+    /// The server's database is busy (503 `unavailable`): worth retrying
+    /// with backoff, like a dropped connection.
+    pub fn is_unavailable(&self) -> bool {
+        self.code() == Some(ErrorCode::Unavailable)
+    }
+
     pub fn status(&self) -> Option<u16> {
         match self {
             ClientError::Api { status, .. } => Some(*status),
diff --git a/crates/sync-http/src/lib.rs b/crates/sync-http/src/lib.rs
index f1b672917f361873cb541ed0db7efb07f7b11e22..08ead0667e8d12baa0b5b00e40ee0ef1e2665533 100644
--- a/crates/sync-http/src/lib.rs
+++ b/crates/sync-http/src/lib.rs
@@ -15,7 +15,7 @@ mod url;
 
 pub use api::{ApiClient, REQUEST_TIMEOUT};
 pub use auth::{RefreshTiming, Session, TokenSink};
-pub use driver::{ServerSync, SyncObserver, SyncState, Timing};
+pub use driver::{ServerSync, SyncObserver, SyncState, Timing, VaultEvent};
 pub use engine::{
     seq_to_version, version_to_seq, Engine, EngineError, Incoming, Outgoing, ServerState,
 };
diff --git a/crates/sync-http/src/loops.rs b/crates/sync-http/src/loops.rs
index a7a356d4b5e5bd413a894830bd8b4b21e921c064..0364acb58fa5b4035d3c18137449245f98139909 100644
--- a/crates/sync-http/src/loops.rs
+++ b/crates/sync-http/src/loops.rs
@@ -56,6 +56,13 @@ pub struct PullReport {
 pub struct PushReport {
     pub sent: usize,
     pub conflicts: usize,
+    /// Records the server refused as sealed under an old key (they stay pending).
+    pub stale_key: usize,
+    /// The highest key generation the server named in a `stale_key` result.
+    pub stale_key_id: Option<u32>,
+    /// Records the server refused because this member may not write them
+    /// (they stay pending; the engine was told).
+    pub forbidden: usize,
 }
 
 fn incoming(r: &RecordOut) -> Incoming {
@@ -161,8 +168,10 @@ pub async fn pull(
 }
 
 /// Sends pending changes in batches of up to 200 until none are left (or after
-/// 20 rounds). Conflicts are merged through the engine and sent
-/// again in a later round.
+/// 20 rounds), each with its own `key_id`. Conflicts are merged through the
+/// engine and sent again in a later round. `stale_key` and `forbidden` results
+/// are reported to the engine ([`Engine::stale_key`], [`Engine::forbidden`])
+/// and counted in the report; those records stay pending.
 pub async fn push(
     session: &Session,
     vault: Uuid,
@@ -196,8 +205,7 @@ pub async fn push(
                 base_seq: version_to_seq(out.version.as_deref()),
                 envelope: out.envelope.into(),
                 deleted: out.deleted,
-                // Slice 3 key generations arrive with the shared-vault client.
-                key_id: 1,
+                key_id: out.key_id,
             });
         }
         if records.is_empty() {
@@ -225,9 +233,19 @@ pub async fn push(
                         engine.push_succeeded(&id, seq_to_version(seq), generation)?;
                     }
                 }
-                // The server sends these only to shared-vault clients; the
-                // record stays pending and is retried on the next push.
-                PushResult::StaleKey { .. } | PushResult::Forbidden { .. } => {}
+                // The record stays pending. It is left out of this call's
+                // later rounds so a refusal isn't offered again at once.
+                PushResult::StaleKey { id, key_id } => {
+                    report.stale_key += 1;
+                    report.stale_key_id = report.stale_key_id.max(Some(key_id));
+                    engine.stale_key(&id, key_id)?;
+                    skip.push(id);
+                }
+                PushResult::Forbidden { id } => {
+                    report.forbidden += 1;
+                    engine.forbidden(&id)?;
+                    skip.push(id);
+                }
                 PushResult::Conflict { id, server } => {
                     report.conflicts += 1;
                     let deleting = meta.get(&id).is_some_and(|m| m.1);
@@ -246,3 +264,12 @@ pub async fn push(
     }
     Ok(report)
 }
+
+/// Sets the saved cursor back to 0 (keeping the store epoch), so the next
+/// [`pull`] reads every record again: after a key rotation the server
+/// re-wrote them all under new keys.
+pub(crate) fn reset_cursor(engine: &dyn Engine) -> Result<(), EngineError> {
+    let mut state = ServerState::decode(engine.load_state()?.as_deref());
+    state.cursor = 0;
+    engine.save_state(state.encode())
+}
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
index 03133d67c185a52b3dc9399788cd7fe2bca8b26a..751ccc8a94fa60cce81d1988a08f564e68000190 100644
--- a/crates/sync-http/tests/common/mod.rs
+++ b/crates/sync-http/tests/common/mod.rs
@@ -8,12 +8,16 @@ use std::sync::{Arc, Mutex};
 use halo_core_vault::UserKeyPair;
 use halo_server::testing::{TestServer, TestUser};
 use halo_server_api::{
-    Blob, CreateVaultRequest, DeviceInfo, KeyPair, SignInRequest, SignInResponse,
+    AppendLogRequest, AppendLogResponse, Blob, CommitRotationRequest, CreateVaultRequest,
+    DeviceInfo, GrantKeys, KeyPair, SignInRequest, SignInResponse, StageRequest, StagedRecord,
+    StartRotationRequest,
 };
 use halo_sync_http::{
     ApiClient, Engine, EngineError, Incoming, Outgoing, ServerUrl, Session, TokenSink,
 };
-use halo_vault_log::{genesis_entry, PublicKeys};
+use halo_vault_log::{
+    genesis_entry, replay, EntryBody, LogEntry, LogState, PublicKeys, Role, Scope, UnsignedEntry,
+};
 use uuid::Uuid;
 
 #[derive(Default)]
@@ -44,6 +48,18 @@ pub struct Inner {
     pub generation: u64,
     pub conflicts: Vec<String>,
     pub fail: bool,
+    /// The `key_id` sent with pushed records (`None`: 1).
+    pub key_id: Option<u32>,
+    /// The newest key generation held (`None`: every one, so no pause).
+    pub held: Option<u32>,
+    /// `stale_key` reports: (id, the server's key_id).
+    pub stale: Vec<(String, u32)>,
+    pub forbidden: Vec<String>,
+    /// Every id given to `apply_remote`, in order.
+    pub applied: Vec<String>,
+    pub rtype: Option<String>,
+    /// Every state given to `save_state`, in order.
+    pub saved: Vec<Vec<u8>>,
 }
 
 /// Merges by keeping the local copy when it has unsent edits (and queuing
@@ -88,6 +104,25 @@ impl FakeEngine {
             .map(|r| r.envelope.clone())
     }
 
+    /// Seals pushed records under key generation `key_id`.
+    pub fn set_key_id(&self, key_id: u32) {
+        self.inner.lock().unwrap().key_id = Some(key_id);
+    }
+
+    /// Holds keys up to generation `key_id` (what `holds_key` answers from).
+    pub fn hold_key(&self, key_id: u32) {
+        self.inner.lock().unwrap().held = Some(key_id);
+    }
+
+    /// Pushes records as this `rtype` (default `node`).
+    pub fn set_rtype(&self, rtype: &str) {
+        self.inner.lock().unwrap().rtype = Some(rtype.to_owned());
+    }
+
+    pub fn applied(&self) -> Vec<String> {
+        self.inner.lock().unwrap().applied.clone()
+    }
+
     pub fn pending_count(&self) -> usize {
         self.inner.lock().unwrap().dirty.len()
     }
@@ -106,7 +141,9 @@ impl Engine for FakeEngine {
         Ok(self.inner.lock().unwrap().state.clone())
     }
     fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError> {
-        self.inner.lock().unwrap().state = Some(state);
+        let mut i = self.inner.lock().unwrap();
+        i.saved.push(state.clone());
+        i.state = Some(state);
         Ok(())
     }
     fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError> {
@@ -126,18 +163,20 @@ impl Engine for FakeEngine {
         };
         Ok(Some(Outgoing {
             id: id.to_owned(),
-            rtype: "node".into(),
+            rtype: i.rtype.clone().unwrap_or_else(|| "node".into()),
             schema: 2,
             version: r.version.clone(),
             envelope: r.envelope.clone(),
             deleted: r.deleted,
             generation: *g,
+            key_id: i.key_id.unwrap_or(1),
         }))
     }
     fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
         let mut i = self.inner.lock().unwrap();
         check(&i)?;
         for r in records {
+            i.applied.push(r.id.clone());
             if i.dirty.contains_key(&r.id) {
                 if let Some(local) = i.records.get_mut(&r.id) {
                     local.version = Some(r.version);
@@ -201,6 +240,21 @@ impl Engine for FakeEngine {
         }
         Ok(())
     }
+    fn stale_key(&self, id: &str, server_key_id: u32) -> Result<(), EngineError> {
+        self.inner
+            .lock()
+            .unwrap()
+            .stale
+            .push((id.to_owned(), server_key_id));
+        Ok(())
+    }
+    fn forbidden(&self, id: &str) -> Result<(), EngineError> {
+        self.inner.lock().unwrap().forbidden.push(id.to_owned());
+        Ok(())
+    }
+    fn holds_key(&self, key_id: u32) -> bool {
+        self.inner.lock().unwrap().held.is_none_or(|h| h >= key_id)
+    }
     fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
         let mut i = self.inner.lock().unwrap();
         i.conflicts.push(id.to_owned());
@@ -297,6 +351,7 @@ pub struct Observer {
     pub server: Mutex<Vec<halo_sync_http::SyncState>>,
     pub vaults: Mutex<Vec<(Uuid, halo_sync_http::SyncState)>>,
     pub gone: Mutex<Vec<Uuid>>,
+    pub events: Mutex<Vec<(Uuid, halo_sync_http::VaultEvent)>>,
 }
 
 impl halo_sync_http::SyncObserver for Observer {
@@ -309,9 +364,16 @@ impl halo_sync_http::SyncObserver for Observer {
     fn vault_gone(&self, vault: Uuid) {
         self.gone.lock().unwrap().push(vault);
     }
+    fn vault_event(&self, vault: Uuid, event: halo_sync_http::VaultEvent) {
+        self.events.lock().unwrap().push((vault, event));
+    }
 }
 
 impl Observer {
+    pub fn events(&self) -> Vec<halo_sync_http::VaultEvent> {
+        self.events.lock().unwrap().iter().map(|e| e.1).collect()
+    }
+
     pub fn last_server(&self) -> Option<halo_sync_http::SyncState> {
         self.server.lock().unwrap().last().cloned()
     }
@@ -411,3 +473,238 @@ impl Drop for Proxy {
         self.accept.abort();
     }
 }
+
+// ---- shared vaults: members with real signing keys ----
+
+/// The key pair the helpers derive for `user` (the same on every call).
+pub fn keys_for(user: Uuid) -> UserKeyPair {
+    UserKeyPair::from_private_bytes(&user.as_bytes().repeat(4)).unwrap()
+}
+
+pub fn log_keys(keys: &UserKeyPair) -> PublicKeys {
+    let public = keys.public();
+    PublicKeys {
+        x25519: public.x25519,
+        ed25519: public.ed25519,
+    }
+}
+
+/// A signed-in user with their key pair uploaded, who builds signed log
+/// entries and posts them through [`ApiClient`]. Sealed keys are dummy bytes:
+/// the server stores them without opening them.
+pub struct Member {
+    pub api: ApiClient,
+    pub resp: SignInResponse,
+    pub keys: UserKeyPair,
+}
+
+impl Member {
+    pub async fn new(server: &TestServer, name: &str) -> Member {
+        let user = server.add_user(name, "password-1").await;
+        let resp = sign_in(server, &user, "Mac").await;
+        let keys = keys_for(resp.user_id);
+        let public = keys.public();
+        let api = client(server);
+        api.put_key_pair(
+            &resp.access,
+            &KeyPair {
+                public_x25519: Blob(public.x25519.to_vec()),
+                public_ed25519: Blob(public.ed25519.to_vec()),
+                wrapped_by_passphrase: Blob(vec![3; 120]),
+                wrapped_by_recovery: Blob(vec![4; 120]),
+            },
+        )
+        .await
+        .unwrap();
+        Member { api, resp, keys }
+    }
+
+    pub fn id(&self) -> Uuid {
+        self.resp.user_id
+    }
+
+    pub fn access(&self) -> &str {
+        &self.resp.access
+    }
+
+    /// A session for this member's sign-in (for the loops and the driver).
+    pub fn session(&self, server: &TestServer) -> Arc<Session> {
+        Arc::new(Session::signed_in(
+            client(server),
+            &self.resp,
+            Arc::new(Sink::default()),
+        ))
+    }
+
+    /// The vault's state, replayed from the server's log.
+    pub async fn state(&self, vault: Uuid) -> LogState {
+        let log = self.api.log(self.access(), vault, None).await.unwrap();
+        let entries: Vec<LogEntry> = log
+            .entries
+            .iter()
+            .map(|b| LogEntry::from_bytes(b.as_bytes()).unwrap())
+            .collect();
+        replay(vault, &entries).unwrap()
+    }
+
+    pub fn sign(&self, unsigned: UnsignedEntry) -> LogEntry {
+        let signature = self.keys.sign(&unsigned.signing_message().unwrap());
+        unsigned.into_signed(signature).unwrap()
+    }
+
+    /// The entry for `body` that follows the server's log, signed by this member.
+    pub async fn entry(&self, vault: Uuid, body: EntryBody) -> LogEntry {
+        let state = self.state(vault).await;
+        self.sign(state.next_entry(self.id(), 1_700_000_100, body))
+    }
+
+    /// Creates a vault with a real genesis (`key_id` 1, `cak_key_id` 2).
+    pub async fn create_vault(&self) -> Uuid {
+        let id = Uuid::new_v4();
+        let genesis = self.sign(genesis_entry(
+            id,
+            1_700_000_000,
+            self.id(),
+            log_keys(&self.keys),
+            1,
+            [1; 32],
+            2,
+            [2; 32],
+        ));
+        self.api
+            .create_vault(
+                self.access(),
+                &CreateVaultRequest {
+                    id,
+                    genesis: blob(&genesis),
+                    wrapped_vk: Blob(vec![1; 32]),
+                    wrapped_cak: Blob(vec![2; 32]),
+                },
+            )
+            .await
+            .unwrap();
+        id
+    }
+
+    /// Adds `other` as a Viewer with scope All (a CAK is sealed for them).
+    pub async fn add_viewer(&self, vault: Uuid, other: &Member) -> AppendLogResponse {
+        let body = EntryBody::Add {
+            user: other.id(),
+            keys: log_keys(&other.keys),
+            role: Role::Viewer,
+            scope: Scope::All,
+            ck_commits: Vec::new(),
+        };
+        let entry = self.entry(vault, body).await;
+        self.api
+            .append_log(
+                self.access(),
+                vault,
+                &AppendLogRequest {
+                    entry: blob(&entry),
+                    grant: Some(GrantKeys {
+                        user_id: other.id(),
+                        wrapped_vk: Blob(vec![11; 48]),
+                        wrapped_cak: Some(Blob(vec![12; 48])),
+                        wrapped_cks: Vec::new(),
+                    }),
+                },
+            )
+            .await
+            .unwrap()
+    }
+
+    /// Opens a rotation to the next key generation on the current head.
+    pub async fn start_rotation(&self, vault: Uuid) -> Uuid {
+        let state = self.state(vault).await;
+        self.api
+            .start_rotation(
+                self.access(),
+                vault,
+                &StartRotationRequest {
+                    new_key_id: state.key_id + 1,
+                    base_seq: state.head_seq,
+                },
+            )
+            .await
+            .unwrap()
+            .rotation_id
+    }
+
+    /// Stages every live record as the server sent it (dummy new envelopes).
+    pub async fn stage_live(&self, vault: Uuid, rotation: Uuid) {
+        let live = self
+            .api
+            .changes(self.access(), vault, 0, 1000)
+            .await
+            .unwrap()
+            .records;
+        let records = live
+            .iter()
+            .filter(|r| !r.deleted)
+            .map(|r| StagedRecord {
+                id: r.id.clone(),
+                rtype: r.rtype.clone(),
+                schema: r.schema,
+                from_seq: r.seq,
+                envelope: Blob(vec![7; 8]),
+                deleted: false,
+            })
+            .collect();
+        self.api
+            .stage_records(self.access(), vault, rotation, &StageRequest { records })
+            .await
+            .unwrap();
+    }
+
+    /// The commit body: a signed `remove` for each of `remove`, then the
+    /// rotate, with a grant (VK and CAK) for every member left.
+    pub async fn commit_request(&self, vault: Uuid, remove: &[Uuid]) -> CommitRotationRequest {
+        let mut state = self.state(vault).await;
+        let mut bodies: Vec<EntryBody> = remove
+            .iter()
+            .map(|user| EntryBody::Remove { user: *user })
+            .collect();
+        bodies.push(EntryBody::Rotate {
+            key_id: state.key_id + 1,
+            vk_commit: [21; 32],
+            cak_key_id: state.cak_key_id + 1,
+            cak_commit: [22; 32],
+            members: Vec::new(),
+        });
+        let mut entries = Vec::new();
+        for body in bodies {
+            let entry = self.sign(state.next_entry(self.id(), 1_700_000_200, body));
+            state.apply(&entry).unwrap();
+            entries.push(blob(&entry));
+        }
+        let grants = state
+            .members
+            .keys()
+            .map(|user| GrantKeys {
+                user_id: *user,
+                wrapped_vk: Blob(vec![11; 48]),
+                wrapped_cak: Some(Blob(vec![12; 48])),
+                wrapped_cks: Vec::new(),
+            })
+            .collect();
+        CommitRotationRequest { entries, grants }
+    }
+
+    /// A whole rotation as the Manager (members must all have scope All):
+    /// start, stage, commit, removing `remove`. Returns the new key generation.
+    pub async fn rotate(&self, vault: Uuid, remove: &[Uuid]) -> u32 {
+        let rotation = self.start_rotation(vault).await;
+        self.stage_live(vault, rotation).await;
+        let request = self.commit_request(vault, remove).await;
+        self.api
+            .commit_rotation(self.access(), vault, rotation, &request)
+            .await
+            .unwrap()
+            .key_id
+    }
+}
+
+pub fn blob(entry: &LogEntry) -> Blob {
+    Blob(entry.to_bytes().to_vec())
+}
diff --git a/crates/sync-http/tests/shared.rs b/crates/sync-http/tests/shared.rs
new file mode 100644
index 0000000000000000000000000000000000000000..dd67c35a43a293008b86e3cadcc345c821fa6c4d
--- /dev/null
+++ b/crates/sync-http/tests/shared.rs
@@ -0,0 +1,551 @@
+//! The shared-vault client against the in-process server: every new
+//! [`ApiClient`] call and its typed errors, push `key_id`s, `stale_key` and
+//! `forbidden` reports, and the driver's handling of `members_changed` and
+//! `rekeyed`.
+
+mod common;
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use common::{eventually, quick, FakeEngine, Member, Observer};
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    Blob, ErrorCode, LeaveRequest, PushRequest, RecordIn, StartRotationRequest, API_VERSION,
+    API_VERSION_HEADER,
+};
+use halo_sync_http::{
+    pull, push, ApiClient, ClientError, ServerState, ServerSync, ServerUrl, SyncState, VaultEvent,
+};
+use halo_vault_log::EntryBody;
+use tokio::runtime::Handle;
+use uuid::Uuid;
+
+fn record(id: &str, key_id: u32) -> RecordIn {
+    RecordIn {
+        id: id.into(),
+        rtype: "node".into(),
+        schema: 2,
+        base_seq: 0,
+        envelope: Blob(vec![9; 8]),
+        deleted: false,
+        key_id,
+    }
+}
+
+async fn expect_code<T: std::fmt::Debug>(
+    result: Result<T, ClientError>,
+    code: ErrorCode,
+) -> ClientError {
+    let err = result.expect_err("the call should fail");
+    assert_eq!(err.code(), Some(code), "{err:?}");
+    err
+}
+
+#[tokio::test]
+async fn user_search_log_and_members() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let bea = Member::new(&server, "bea").await;
+    // No key pair: never listed.
+    server.add_user("bruno", "password-1").await;
+    let vault = ada.create_vault().await;
+
+    let found = ada.api.users(ada.access(), "BE").await.unwrap().users;
+    assert_eq!(found.len(), 1);
+    assert_eq!((found[0].id, found[0].username.as_str()), (bea.id(), "bea"));
+    assert_eq!(
+        found[0].public_ed25519.as_bytes(),
+        &bea.keys.public().ed25519[..]
+    );
+    // Reserved characters are escaped, not interpreted.
+    assert!(ada
+        .api
+        .users(ada.access(), "b&q=a/%")
+        .await
+        .unwrap()
+        .users
+        .is_empty());
+
+    let added = ada.add_viewer(vault, &bea).await;
+    assert!(!added.rotation_due);
+    let state = ada.state(vault).await;
+    assert_eq!(added.head.seq, state.head_seq);
+
+    let all = ada.api.log(ada.access(), vault, None).await.unwrap();
+    assert_eq!(all.entries.len(), 2);
+    let tail = ada
+        .api
+        .log(ada.access(), vault, Some(state.head_seq - 1))
+        .await
+        .unwrap();
+    assert_eq!(tail.entries, all.entries[1..]);
+    let none = ada
+        .api
+        .log(ada.access(), vault, Some(state.head_seq))
+        .await
+        .unwrap();
+    assert!(none.entries.is_empty());
+
+    let members = ada.api.members(ada.access(), vault).await.unwrap();
+    assert_eq!(members.key_id, 1);
+    assert!(!members.rotation_due);
+    let names: Vec<&str> = members
+        .members
+        .iter()
+        .map(|m| m.username.as_str())
+        .collect();
+    assert_eq!(names.len(), 2);
+    assert!(names.contains(&"ada") && names.contains(&"bea"));
+
+    // A user who isn't a member can't read any of it.
+    let cy = Member::new(&server, "cy").await;
+    expect_code(
+        cy.api.members(cy.access(), vault).await,
+        ErrorCode::NotFound,
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn a_stale_log_entry_is_a_conflict_with_the_servers_head() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let bea = Member::new(&server, "bea").await;
+    let cy = Member::new(&server, "cy").await;
+    let vault = ada.create_vault().await;
+    // Built on the head both entries share; the second is then stale.
+    let body = |m: &Member| EntryBody::Add {
+        user: m.id(),
+        keys: common::log_keys(&m.keys),
+        role: halo_vault_log::Role::Viewer,
+        scope: halo_vault_log::Scope::All,
+        ck_commits: Vec::new(),
+    };
+    let first = ada.entry(vault, body(&bea)).await;
+    let second = ada.entry(vault, body(&cy)).await;
+    let request =
+        |entry: &halo_vault_log::LogEntry, user: &Member| halo_server_api::AppendLogRequest {
+            entry: common::blob(entry),
+            grant: Some(halo_server_api::GrantKeys {
+                user_id: user.id(),
+                wrapped_vk: Blob(vec![11; 48]),
+                wrapped_cak: Some(Blob(vec![12; 48])),
+                wrapped_cks: Vec::new(),
+            }),
+        };
+    let head = ada
+        .api
+        .append_log(ada.access(), vault, &request(&first, &bea))
+        .await
+        .unwrap()
+        .head;
+    let err = expect_code(
+        ada.api
+            .append_log(ada.access(), vault, &request(&second, &cy))
+            .await,
+        ErrorCode::LogConflict,
+    )
+    .await;
+    assert_eq!(err.status(), Some(409));
+    assert_eq!(err.log_head(), Some(&head));
+    assert_eq!(err.ids(), None);
+}
+
+#[tokio::test]
+async fn leaving() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let bea = Member::new(&server, "bea").await;
+    let vault = ada.create_vault().await;
+    ada.add_viewer(vault, &bea).await;
+
+    let entry = bea.entry(vault, EntryBody::Remove { user: bea.id() }).await;
+    bea.api
+        .leave(
+            bea.access(),
+            vault,
+            &LeaveRequest {
+                entry: common::blob(&entry),
+            },
+        )
+        .await
+        .unwrap();
+    let members = ada.api.members(ada.access(), vault).await.unwrap();
+    assert_eq!(members.members.len(), 1);
+    assert!(members.rotation_due);
+    expect_code(
+        bea.api.members(bea.access(), vault).await,
+        ErrorCode::NotFound,
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn rotation_calls_and_their_errors() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let bea = Member::new(&server, "bea").await;
+    let cy = Member::new(&server, "cy").await;
+    let vault = ada.create_vault().await;
+    ada.add_viewer(vault, &bea).await;
+    ada.api
+        .push(
+            ada.access(),
+            vault,
+            &PushRequest {
+                records: vec![record("r1", 1), record("r2", 1)],
+            },
+        )
+        .await
+        .unwrap();
+
+    // Non-members get not_found from every rotation endpoint.
+    let state = ada.state(vault).await;
+    let start = StartRotationRequest {
+        new_key_id: 2,
+        base_seq: state.head_seq,
+    };
+    expect_code(
+        cy.api.start_rotation(cy.access(), vault, &start).await,
+        ErrorCode::NotFound,
+    )
+    .await;
+    expect_code(
+        cy.api
+            .abandon_rotation(cy.access(), vault, Uuid::new_v4())
+            .await,
+        ErrorCode::NotFound,
+    )
+    .await;
+
+    // One rotation at a time; deleting it frees the slot.
+    let first = ada.start_rotation(vault).await;
+    expect_code(
+        ada.api.start_rotation(ada.access(), vault, &start).await,
+        ErrorCode::RotationOpen,
+    )
+    .await;
+    ada.api
+        .abandon_rotation(ada.access(), vault, first)
+        .await
+        .unwrap();
+
+    // A record edited after it was staged: changed_since_stage names it.
+    let rotation = ada.start_rotation(vault).await;
+    ada.stage_live(vault, rotation).await;
+    let changes = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
+    let r1 = changes.records.iter().find(|r| r.id == "r1").unwrap();
+    let mut edit = record("r1", 1);
+    edit.base_seq = r1.seq;
+    ada.api
+        .push(
+            ada.access(),
+            vault,
+            &PushRequest {
+                records: vec![edit],
+            },
+        )
+        .await
+        .unwrap();
+    let request = ada.commit_request(vault, &[]).await;
+    let err = expect_code(
+        ada.api
+            .commit_rotation(ada.access(), vault, rotation, &request)
+            .await,
+        ErrorCode::ChangedSinceStage,
+    )
+    .await;
+    assert_eq!(err.ids(), Some(&["r1".to_owned()][..]));
+    assert_eq!(err.log_head(), None);
+
+    // Stage again from the new versions and commit: the key generation moves.
+    ada.stage_live(vault, rotation).await;
+    let done = ada
+        .api
+        .commit_rotation(ada.access(), vault, rotation, &request)
+        .await
+        .unwrap();
+    assert_eq!(done.key_id, 2);
+    assert_eq!(ada.state(vault).await.head_seq, done.head.seq);
+    let members = ada.api.members(ada.access(), vault).await.unwrap();
+    assert_eq!(members.key_id, 2);
+    // The old key generation is refused now that the vault is at 2.
+    let err = expect_code(
+        ada.api.start_rotation(ada.access(), vault, &start).await,
+        ErrorCode::BadRequest,
+    )
+    .await;
+    assert!(err.log_head().is_none());
+}
+
+#[tokio::test]
+async fn a_busy_database_is_unavailable() {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let url = format!("http://{}", listener.local_addr().unwrap());
+    tokio::spawn(async move {
+        while let Ok((mut socket, _)) = listener.accept().await {
+            let mut buf = vec![0u8; 4096];
+            let _ = socket.read(&mut buf).await;
+            let body = r#"{"code":"unavailable","message":"the database is busy"}"#;
+            let reply = format!(
+                "HTTP/1.1 503 Service Unavailable\r\n{API_VERSION_HEADER}: {API_VERSION}\r\n\
+                 Content-Type: application/json\r\nContent-Length: {}\r\n\
+                 Connection: close\r\n\r\n{body}",
+                body.len()
+            );
+            let _ = socket.write_all(reply.as_bytes()).await;
+        }
+    });
+    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+    let err = api.members("token", Uuid::new_v4()).await.unwrap_err();
+    assert!(err.is_unavailable());
+    assert_eq!(err.status(), Some(503));
+    // Not "offline": the server answered. The driver retries it with backoff
+    // like any other failed call.
+    assert!(!err.is_offline());
+}
+
+#[tokio::test]
+async fn pushes_carry_the_records_key_id_and_report_stale_keys() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    let mac = ada.session(&server);
+    let engine = FakeEngine::default();
+
+    engine.edit("r1", b"one");
+    let sent = push(&mac, vault, &engine).await.unwrap();
+    assert_eq!(sent.sent, 1);
+    let changes = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
+    assert_eq!(changes.records[0].key_id, 1);
+
+    assert_eq!(ada.rotate(vault, &[]).await, 2);
+
+    // Still sealed under key 1: refused, reported, and still pending.
+    engine.edit("r1", b"two");
+    let sent = push(&mac, vault, &engine).await.unwrap();
+    assert_eq!(
+        (sent.sent, sent.stale_key, sent.stale_key_id),
+        (0, 1, Some(2))
+    );
+    assert_eq!(engine.inner.lock().unwrap().stale, [("r1".to_owned(), 2)]);
+    assert_eq!(engine.pending_count(), 1);
+
+    // Under key 2 it goes through.
+    engine.set_key_id(2);
+    let sent = push(&mac, vault, &engine).await.unwrap();
+    assert_eq!((sent.sent, sent.stale_key), (1, 0));
+    let changes = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
+    assert_eq!(changes.records[0].key_id, 2);
+    assert_eq!(engine.pending_count(), 0);
+
+    // A key from the future is forbidden, reported once, and not offered
+    // again in the same call.
+    engine.set_key_id(9);
+    engine.edit("r1", b"three");
+    let sent = push(&mac, vault, &engine).await.unwrap();
+    assert_eq!((sent.sent, sent.forbidden), (0, 1));
+    assert_eq!(engine.inner.lock().unwrap().forbidden, ["r1"]);
+    assert_eq!(engine.pending_count(), 1);
+}
+
+#[tokio::test]
+async fn a_viewers_edit_is_reported_forbidden_and_stays_pending() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let bea = Member::new(&server, "bea").await;
+    let vault = ada.create_vault().await;
+    ada.add_viewer(vault, &bea).await;
+    let engine = FakeEngine::default();
+    engine.edit("r1", b"mine");
+    engine.edit("r2", b"mine too");
+
+    let sent = push(&bea.session(&server), vault, &engine).await.unwrap();
+    assert_eq!((sent.sent, sent.forbidden), (0, 2));
+    let reported = engine.inner.lock().unwrap().forbidden.clone();
+    assert_eq!(reported, ["r1", "r2"]);
+    assert_eq!(engine.pending_count(), 2);
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn members_changed_and_rekeyed_reach_the_observer_in_order() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let bea = Member::new(&server, "bea").await;
+    let vault = ada.create_vault().await;
+    ada.add_viewer(vault, &bea).await;
+
+    let observer = Arc::new(Observer::default());
+    let engine = Arc::new(FakeEngine::default());
+    engine.hold_key(1);
+    let sync = ServerSync::start(
+        &Handle::current(),
+        ada.session(&server),
+        observer.clone(),
+        quick(),
+    );
+    sync.add_vault(vault, engine.clone());
+    eventually("synced", || sync.state() == SyncState::Synced).await;
+    engine.edit("r1", b"one");
+    sync.local_change(vault);
+    eventually("r1 is on the server", || {
+        engine.pending_count() == 0 && sync.vault_state(vault) == Some(SyncState::Synced)
+    })
+    .await;
+
+    // Removing bea in the rotation: members_changed, then rekeyed.
+    assert_eq!(ada.rotate(vault, &[bea.id()]).await, 2);
+    eventually("the rekey", || {
+        observer
+            .events()
+            .contains(&VaultEvent::Rekeyed { key_id: 2 })
+    })
+    .await;
+    assert_eq!(
+        observer.events(),
+        [
+            VaultEvent::MembersChanged,
+            VaultEvent::Rekeyed { key_id: 2 }
+        ]
+    );
+    assert!(observer.events.lock().unwrap().iter().all(|e| e.0 == vault));
+
+    // A later add is a members_changed alone.
+    ada.add_viewer(vault, &bea).await;
+    eventually("members_changed", || observer.events().len() == 3).await;
+    assert_eq!(observer.events()[2], VaultEvent::MembersChanged);
+    sync.stop();
+}
+
+fn cursors(engine: &FakeEngine) -> Vec<u64> {
+    engine
+        .inner
+        .lock()
+        .unwrap()
+        .saved
+        .iter()
+        .map(|s| ServerState::decode(Some(s)).cursor)
+        .collect()
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_rekey_pauses_the_vault_until_the_keys_arrive_then_pulls_from_zero() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    let observer = Arc::new(Observer::default());
+    let engine = Arc::new(FakeEngine::default());
+    engine.hold_key(1);
+    let sync = ServerSync::start(
+        &Handle::current(),
+        ada.session(&server),
+        observer.clone(),
+        quick(),
+    );
+    sync.add_vault(vault, engine.clone());
+    eventually("synced", || sync.state() == SyncState::Synced).await;
+    engine.edit("r1", b"one");
+    sync.local_change(vault);
+    eventually("r1 pushed", || engine.pending_count() == 0).await;
+
+    // Another device rotates the key (the server always sends members_changed
+    // first).
+    assert_eq!(ada.rotate(vault, &[]).await, 2);
+    eventually("the rekey", || {
+        observer.events().last() == Some(&VaultEvent::Rekeyed { key_id: 2 })
+    })
+    .await;
+
+    // Our own push may have been pulled back; what matters is what follows.
+    let applied_before = engine.applied().len();
+
+    // The engine doesn't have key 2: edits wait, pulls too, however often poked.
+    engine.edit("r2", b"two");
+    sync.local_change(vault);
+    sync.sync_now(Some(vault));
+    sync.keys_changed(vault);
+    tokio::time::sleep(Duration::from_millis(600)).await;
+    let on_server = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
+    assert!(on_server.records.iter().all(|r| r.id != "r2"));
+    assert_eq!(engine.pending_count(), 1);
+    assert_eq!(engine.applied().len(), applied_before);
+
+    // The keys arrive: the cursor goes back to 0, everything is pulled, and
+    // the held-back edit goes out under the new key.
+    let saves_before = engine.inner.lock().unwrap().saved.len();
+    engine.set_key_id(2);
+    engine.hold_key(2);
+    sync.keys_changed(vault);
+    eventually("r2 is on the server", || {
+        engine.pending_count() == 0 && engine.applied()[applied_before..].contains(&"r1".to_owned())
+    })
+    .await;
+    let after = cursors(&engine).split_off(saves_before);
+    assert_eq!(after[0], 0, "the cursor was reset first: {after:?}");
+    assert!(*after.last().unwrap() > 0);
+    let on_server = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
+    let r2 = on_server.records.iter().find(|r| r.id == "r2").unwrap();
+    assert_eq!(r2.key_id, 2);
+    sync.stop();
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_stale_key_result_pauses_the_vault_like_a_rekey() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    assert_eq!(ada.rotate(vault, &[]).await, 2);
+
+    // This device missed the rekey: it is still on key 1.
+    let observer = Arc::new(Observer::default());
+    let engine = Arc::new(FakeEngine::default());
+    engine.hold_key(1);
+    engine.edit("r1", b"one");
+    let sync = ServerSync::start(
+        &Handle::current(),
+        ada.session(&server),
+        observer.clone(),
+        quick(),
+    );
+    sync.add_vault(vault, engine.clone());
+    eventually("the stale key", || {
+        observer.events() == [VaultEvent::StaleKey { key_id: 2 }]
+    })
+    .await;
+    assert_eq!(engine.inner.lock().unwrap().stale, [("r1".to_owned(), 2)]);
+
+    // Paused: nothing more goes out, however it is poked.
+    sync.local_change(vault);
+    sync.sync_now(Some(vault));
+    tokio::time::sleep(Duration::from_millis(600)).await;
+    assert_eq!(engine.inner.lock().unwrap().stale.len(), 1);
+    assert_eq!(engine.pending_count(), 1);
+
+    engine.set_key_id(2);
+    engine.hold_key(2);
+    sync.keys_changed(vault);
+    eventually("r1 is on the server", || engine.pending_count() == 0).await;
+    let on_server = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
+    assert_eq!(on_server.records[0].key_id, 2);
+    sync.stop();
+}
+
+#[tokio::test]
+async fn pulling_after_a_rotation_returns_the_resealed_records() {
+    // The plain loops keep working across a rotation (the key check lives in
+    // the driver): a pull from 0 yields every live record.
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    let mac = ada.session(&server);
+    let a = FakeEngine::default();
+    a.edit("r1", b"one");
+    push(&mac, vault, &a).await.unwrap();
+    ada.rotate(vault, &[]).await;
+    let b = FakeEngine::default();
+    let got = pull(&mac, vault, &b).await.unwrap();
+    assert_eq!(got.saved, 1);
+    assert_eq!(b.envelope("r1").unwrap(), vec![7; 8]);
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/ffi/src/server_vault.rs crates/sync-http/src/api.rs crates/sync-http/src/driver.rs crates/sync-http/src/engine.rs crates/sync-http/src/error.rs crates/sync-http/src/lib.rs crates/sync-http/src/loops.rs crates/sync-http/tests/common/mod.rs crates/sync-http/tests/shared.rs
git commit -m "$(cat <<'MSG'
feat(sync): call the shared-vault endpoints and handle rekeys

ApiClient gains users, log, members, append_log, leave,
start_rotation, stage_records, commit_rotation and abandon_rotation, and
ClientError gains log_head(), ids() and is_unavailable() for the typed
error bodies and the 503 case (retried with backoff like other transient
failures).

Pushes send each record's real key_id (Outgoing.key_id). stale_key and
forbidden results are reported to the engine (Engine::stale_key and
Engine::forbidden, default no-ops), counted in PushReport, and the record
stays pending but isn't offered again in the same push call.

The driver delivers members_changed, rekeyed and stale_key to the observer
as VaultEvent. After rekeyed or stale_key a vault's pull and push pause
until Engine::holds_key says the new key generation is held (re-checked on
ServerSync::keys_changed); then the cursor resets to 0 and it pulls first.
The ffi engine sends key_id 1 (0 for overlays) until the shared-vault
engine lands.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 3: feat(ffi): verify membership logs, pin keys and open signed grants

**Files:**
- Modify `crates/core-store/src/keys.rs`
- Modify `crates/core-store/src/repository.rs`
- Modify `crates/ffi/src/backup.rs`
- Modify `crates/ffi/src/error.rs`
- Modify `crates/ffi/src/halo_core.rs`
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/registry.rs`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_move.rs`
- Create `crates/ffi/src/server_trust.rs`
- Create `crates/ffi/src/server_trust_tests.rs`
- Modify `crates/ffi/src/server_vault.rs`
- Modify `crates/ffi/src/sync.rs`

**Interfaces:**
- Consumes: Tasks 1–2; `halo_vault_log::{replay, check_checkpoint, LogState}`; `UserKeyPair::personal_key`.
- Produces (`halo_ffi`, crate-internal unless noted):
  - `ServerAccount::pins() -> PinStore` (`observe_all`, `get`; `Pin { x25519, ed25519, verified, first_seen, username, changed }`) in `pins.json` per account;
  - `fetch_trust(vault, &StoredTrust, Option<&HaloCore>, &UserKeyPair) -> Fetched { verified, cache }`; `verify(&Who, entries, checkpoint, &Grant, names) -> Verified { state, keys, role, scope }`; `refuses_vault(&HaloError)`;
  - `HaloCore::{stored_trust, save_trust_cache, verified_from_cache, adopt_server_keys(VaultKeys), server_key_id, install_with}`; meta keys `server_grant`, `server_log`, `server_checkpoint`;
  - new server vaults and Move to Server: a random CAK (id 2) and a signed genesis; a legacy vault's owner posts a genesis (key 1, CAK 1);
  - Swift-facing: `ErrorKind::{KeyChanged, MemberLogMismatch, KeysMismatch}`.

**Tests:** a happy path (the PK equals the derived key, and a grant still carrying an old `wrapped_pk` gives the same PK); each refusal (commitment mismatch, rollback, fork, changed signer key); legacy migration from two devices, and no genesis signed for a key only the server vouched for; an offline unlock from the cache; the cache never moves back.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/core-store/src/keys.rs b/crates/core-store/src/keys.rs
index a746b0d5a836f22e1f41f5f0021ee304b18cef83..844a12fa16cfd3a72950593dffdef96e817588d2 100644
--- a/crates/core-store/src/keys.rs
+++ b/crates/core-store/src/keys.rs
@@ -543,4 +543,41 @@ mod tests {
             halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
         );
     }
+    #[test]
+    fn credentials_are_reframed_under_a_new_cak_keeping_their_cks() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        let (a, b) = (cred("a"), cred("b"));
+        owner.save_credential(&a, 1).unwrap();
+        owner.save_credential(&b, 1).unwrap();
+        // An old-format one too.
+        let mut legacy = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
+        let c = cred("c");
+        legacy.save_credential(&c, 1).unwrap();
+        let row = legacy.store().get(c.id).unwrap().unwrap();
+        owner.store_mut().put_remote(&row).unwrap();
+
+        let (cak, derived) = (VaultKey::generate(), derive_cak(&vk, vault));
+        let ck_a = ck_of(&owner, a.id);
+        let rows = owner
+            .reframed_credentials((1, &derived), (2, &cak))
+            .unwrap();
+        assert_eq!(rows.len(), 3);
+        for row in &rows {
+            owner.store_mut().put_remote(row).unwrap();
+        }
+        assert_eq!(owner.store().outbox_count().unwrap(), 2, "no new queueing");
+        // The new CAK reads all three; the old frame is gone and the CK is kept.
+        owner.set_keys(VaultKeys::new(vk.clone(), 1).with_cak(2, cak.clone()));
+        for id in [a.id, b.id, c.id] {
+            assert_eq!(frame_of(&owner, id).0, 2);
+            assert!(owner.load_credential(id).unwrap().is_some());
+        }
+        assert_eq!(ck_of(&owner, a.id).as_bytes(), ck_a.as_bytes());
+        // Nothing is left to do, and a repository without the CAK skips the rows.
+        assert!(owner
+            .reframed_credentials((1, &derived), (2, &cak))
+            .unwrap()
+            .is_empty());
+    }
 }
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index cca5a80b09bad895d9f8f4b6d0694165202bce11..11ad57f6f9097dcde568f0d9b7f8b3db120daf5e 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -860,6 +860,64 @@ impl Repository {
         Ok(out)
     }
 
+    /// The credentials that need re-framing under the CAK `to`: every live
+    /// credential not framed under `to`'s id gets its CK re-wrapped under
+    /// `to`, and an old-format one is sealed afresh into the keyed format.
+    /// CKs, ciphertexts, clocks and stored versions are unchanged, and the
+    /// store is not touched: write the rows with `Store::put_remote` (no
+    /// queueing) so peers still on the old CAK aren't sent frames they can't
+    /// read.
+    ///
+    /// A frame is opened with `from` when its id is `from`'s, else with the CK
+    /// we hold for that credential; any other (unreadable) row is skipped and
+    /// stays untouched. Move to Server and the first unlock of a moved vault
+    /// use this to leave the derived CAK (id 1) for the vault's random one.
+    pub fn reframed_credentials(
+        &self,
+        from: (u32, &VaultKey),
+        to: (u32, &VaultKey),
+    ) -> Result<Vec<RecordRow>, RepoError> {
+        let mut keys = (*self.keys).clone();
+        keys.cak = Some((to.0, to.1.clone()));
+        let mut out = Vec::new();
+        for row in self.store.list_by_type(RTYPE_CREDENTIAL)? {
+            if row.deleted || row.schema > SCHEMA_VERSION {
+                continue;
+            }
+            if row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION {
+                let Ok(frame) = KeyedFrame::parse(&row.envelope) else {
+                    continue;
+                };
+                if frame.cak_key_id == to.0 {
+                    continue;
+                }
+                let ck = if frame.cak_key_id == from.0 {
+                    match unwrap_credential_key(from.1, from.0, row.id, frame.wrapped_ck) {
+                        Ok(ck) => ck,
+                        Err(_) => continue,
+                    }
+                } else if let Some(ck) = self.keys.cks.get(&row.id) {
+                    ck.clone()
+                } else {
+                    continue;
+                };
+                let wrapped = wrap_credential_key(to.1, to.0, row.id, &ck)?;
+                let envelope = keyed_credential::encode(to.0, &wrapped, frame.inner)?;
+                out.push(RecordRow { envelope, ..row });
+            } else {
+                let Ok(payload) = self.payload(&row) else {
+                    continue;
+                };
+                let sealed = seal_row(&keys, false, row.id, RTYPE_CREDENTIAL, &payload, None)?;
+                out.push(RecordRow {
+                    version: row.version,
+                    ..sealed
+                });
+            }
+        }
+        Ok(out)
+    }
+
     /// Re-seals up to `limit` readable, live, old-format credentials into the keyed
     /// format and queues them for sync. The record and its clocks are unchanged.
     /// Call again until `remaining` is 0. Needs a CAK; idempotent.
diff --git a/crates/ffi/src/backup.rs b/crates/ffi/src/backup.rs
index 2bd80e619c636b36db0557c12fa4d27d18868373..21aa189435191b0ece9b6243489243f27cd2c989 100644
--- a/crates/ffi/src/backup.rs
+++ b/crates/ffi/src/backup.rs
@@ -17,12 +17,13 @@ use std::path::{Path, PathBuf};
 use halo_core_store::{
     check_backup, list_snapshots, prune_daily_snapshots, snapshot_stamp, sync_keys,
 };
-use halo_core_vault::VaultHeader;
+use halo_core_vault::{derive_cak, VaultHeader, CAK_DERIVED_KEY_ID};
 use zeroize::Zeroizing;
 
 use crate::error::{ErrorKind, HaloError};
 use crate::halo_core::{now_ms, HaloCore, Phase, META_HEADER};
 use crate::server_move::META_ICLOUD_COPY;
+use crate::server_trust::{META_SERVER_CHECKPOINT, META_SERVER_LOG};
 use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
 use crate::sync::{META_MOVED_TO, META_SERVER_MOVE};
 
@@ -134,9 +135,9 @@ fn stored_header(store: &halo_core_store::Store) -> Result<VaultHeader, HaloErro
 }
 
 /// `meta` a server vault's backup leaves out (with its sync phase set to
-/// off): the server account, its sync and engine state, the cached grant and
-/// any Move to Server progress. Added with Add Backup, the copy then doesn't
-/// offer to resume syncing.
+/// off): the server account, its sync and engine state, the cached grant, the
+/// verified member log and its checkpoint, and any Move to Server progress.
+/// Added with Add Backup, the copy then doesn't offer to resume syncing.
 const SERVER_ONLY_META: &[&str] = &[
     sync_keys::ACCOUNT,
     sync_keys::ENGINE_STATE,
@@ -147,6 +148,8 @@ const SERVER_ONLY_META: &[&str] = &[
     sync_keys::NOTICE,
     META_SERVER_GRANT,
     META_SERVER_USER,
+    META_SERVER_LOG,
+    META_SERVER_CHECKPOINT,
     META_SERVER_MOVE,
     META_MOVED_TO,
     META_ICLOUD_COPY,
@@ -293,11 +296,24 @@ impl HaloCore {
     ) -> Result<String, HaloError> {
         let passphrase = Zeroizing::new(passphrase);
         self.reject_live_path(Path::new(&path))?;
-        let (header, key, kdf) = {
+        let (header, key, kdf, reframed) = {
             let inner = self.lock_inner()?;
             match &inner.phase {
                 Phase::Unlocked { repo, header, .. } => {
-                    (header.clone(), repo.key().clone(), inner.kdf)
+                    // A shared vault's credentials are framed under its
+                    // random CAK, which a Local vault opened with the vault
+                    // key alone doesn't have: the copy gets them re-framed
+                    // under the derived CAK, as every Local vault has.
+                    let reframed = match &repo.keys().cak {
+                        Some((id, cak)) if *id != CAK_DERIVED_KEY_ID => repo
+                            .reframed_credentials(
+                                (*id, cak),
+                                (CAK_DERIVED_KEY_ID, &derive_cak(repo.key(), header.vault_id)),
+                            )
+                            .map_err(HaloError::from_repo)?,
+                        _ => Vec::new(),
+                    };
+                    (header.clone(), repo.key().clone(), inner.kdf, reframed)
                 }
                 Phase::Locked { .. } => {
                     return Err(HaloError::invalid("Unlock the vault to export it."))
@@ -331,7 +347,18 @@ impl HaloCore {
             changes.extend(SERVER_ONLY_META.iter().map(|key| (*key, None)));
             store
                 .copy_to_with_meta(Path::new(&path), &changes)
-                .map_err(HaloError::from_store)
+                .map_err(HaloError::from_store)?;
+            if reframed.is_empty() {
+                return Ok(());
+            }
+            let write = || -> Result<(), halo_core_store::StoreError> {
+                let mut copy = halo_core_store::Store::open(Path::new(&path))?;
+                reframed.iter().try_for_each(|row| copy.put_remote(row))
+            };
+            write().map_err(|e| {
+                let _ = std::fs::remove_file(&path);
+                HaloError::from_store(e)
+            })
         })?
         .ok_or_else(|| HaloError::invalid("There is no vault to back up yet."))?;
         Ok(recovery.display())
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index 34775baf954d037b71fb9286e30f82e3f4e540db..0888cb5df644bda20d83e3c09eb0a02e3a27894a 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -41,6 +41,17 @@ pub enum ErrorKind {
     KeyPairExists,
     /// The account has no key pair yet: set one up.
     NoKeyPair,
+    /// A member's key differs from the one this device pinned for them. The
+    /// message names them. Blocking: remove them and add them again after
+    /// checking their fingerprint.
+    KeyChanged,
+    /// The server's member list for a vault is older than, or differs from,
+    /// what this device already verified (a rollback or a fork), or isn't
+    /// validly signed. The vault stays closed until the server's log matches.
+    MemberLogMismatch,
+    /// The keys the server holds for this member don't match the commitments
+    /// in the vault's signed member list. The vault does not open.
+    KeysMismatch,
 }
 
 /// The only error type that crosses into Swift. `message` is user-presentable.
@@ -77,6 +88,33 @@ impl HaloError {
         Self::new(ErrorKind::NotFound, "That item no longer exists.", false)
     }
 
+    /// A pinned key changed. The username is in the message.
+    pub(crate) fn key_changed(username: &str) -> Self {
+        Self::new(
+            ErrorKind::KeyChanged,
+            format!(
+                "{username}'s key changed. Remove them and add them again after checking with them."
+            ),
+            false,
+        )
+    }
+
+    pub(crate) fn log_mismatch() -> Self {
+        Self::new(
+            ErrorKind::MemberLogMismatch,
+            "This server's member list for this vault doesn't match what this device saw before.",
+            false,
+        )
+    }
+
+    pub(crate) fn keys_mismatch() -> Self {
+        Self::new(
+            ErrorKind::KeysMismatch,
+            "This vault's keys don't match its signed member list.",
+            false,
+        )
+    }
+
     pub(crate) fn in_use(message: String) -> Self {
         Self::new(ErrorKind::InUse, message, false)
     }
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index 584c5e42c677f639914d2803d52c03df1497a7a6..dba76c4bdba6d6a116e51d9681248ac8851ae089 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -5,9 +5,10 @@ use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
 use std::time::{SystemTime, UNIX_EPOCH};
 
 use halo_core_model::{Credential, Tree, VaultSettings};
-use halo_core_store::{Repository, Store, SNAPSHOT_PREFIX};
+use halo_core_store::{Repository, Store, VaultKeys, SNAPSHOT_PREFIX};
 use halo_core_vault::{
     create_vault_with_id, derive_cak, KdfParams, RecoveryKey, VaultError, VaultHeader, VaultKey,
+    CAK_DERIVED_KEY_ID,
 };
 use uuid::Uuid;
 use zeroize::{Zeroize, Zeroizing};
@@ -173,6 +174,30 @@ pub(crate) fn migrate_credentials_best_effort(repo: &mut Repository, now: i64) -
     }
 }
 
+/// Re-frames the credentials still under the derived CAK (key id 1) under the
+/// repository's own CAK, for a vault that left the derived one (a moved
+/// vault's first open as a server vault). Rows are written without queueing:
+/// their content is unchanged, and peers still on the derived CAK mustn't
+/// be sent frames they can't read. Best effort: what isn't re-framed stays
+/// as it is (unreadable until the next open retries).
+pub(crate) fn reframe_from_derived(repo: &mut Repository, vault_id: Uuid) {
+    let Some((cak_id, cak)) = repo.keys().cak.clone() else {
+        return;
+    };
+    if cak_id == CAK_DERIVED_KEY_ID {
+        return;
+    }
+    let derived = derive_cak(repo.key(), vault_id);
+    let Ok(rows) = repo.reframed_credentials((CAK_DERIVED_KEY_ID, &derived), (cak_id, &cak)) else {
+        return;
+    };
+    for row in rows {
+        if repo.store_mut().put_remote(&row).is_err() {
+            return;
+        }
+    }
+}
+
 pub(crate) fn now_ms() -> i64 {
     SystemTime::now()
         .duration_since(UNIX_EPOCH)
@@ -324,6 +349,26 @@ impl HaloCore {
 
     /// Installs a key already verified against `header` and loads the tree.
     pub(crate) fn install(&self, header: &VaultHeader, key: VaultKey) -> Result<(), HaloError> {
+        self.install_with(
+            header,
+            move |current| {
+                let cak = derive_cak(&key, current.vault_id);
+                VaultKeys::new(key, current.key_id).with_derived_cak(cak)
+            },
+            false,
+        )
+    }
+
+    /// [`Self::install`] with the key material `keys` builds for the stored
+    /// header. A server vault (`server`) whose CAK isn't the derived one has
+    /// its credentials still framed under the derived CAK (a moved vault)
+    /// re-framed under it first, without queueing them for sync.
+    pub(crate) fn install_with(
+        &self,
+        header: &VaultHeader,
+        keys: impl FnOnce(&VaultHeader) -> VaultKeys,
+        server: bool,
+    ) -> Result<(), HaloError> {
         {
             let mut inner = self.lock_inner()?;
             let (store, current) = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
@@ -336,8 +381,10 @@ impl HaloCore {
                     return Err(HaloError::invalid("The vault changed while unlocking."));
                 }
             };
-            let cak = derive_cak(&key, current.vault_id);
-            let mut repo = Repository::new_verified(store, key, current.key_id).with_cak(cak);
+            let mut repo = Repository::with_keys(store, keys(&current), true);
+            if server {
+                reframe_from_derived(&mut repo, current.vault_id);
+            }
             let now = now_ms();
             let mut current = current;
             if let Err(e) = crate::sync::on_unlock(&mut repo, &mut current, now) {
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 0480468a674bd8a387cc925cf2d539799ba60e00..4001c993f8017fdcd6e3fa4cbb3f8ad058d67150 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -23,6 +23,9 @@ mod server_e2e;
 mod server_move;
 #[cfg(test)]
 mod server_testing;
+mod server_trust;
+#[cfg(test)]
+mod server_trust_tests;
 mod server_vault;
 mod session;
 mod sync;
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
index 4ba555ddbaf559d2a0d3c8ec16ed7fb6be653054..9052d54fb49f233bc6bd25ff9f6e8befda783def 100644
--- a/crates/ffi/src/registry.rs
+++ b/crates/ffi/src/registry.rs
@@ -1360,14 +1360,14 @@ mod tests {
     fn a_server_vaults_backup_opens_as_a_local_vault() {
         let src = tempfile::tempdir().unwrap();
         let core = HaloCore::open_with_kdf(src.path(), KDF).unwrap();
-        let vault_id = Uuid::new_v4();
-        core.create_server_vault(
+        let (vault_id, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let (keys, cache) = crate::server_trust::test_vault(
+            &halo_core_vault::UserKeyPair::generate(),
+            user,
             vault_id,
-            halo_core_vault::VaultKey::generate(),
-            b"sealed grant",
-            Uuid::new_v4(),
-        )
-        .unwrap();
+        );
+        core.create_server_vault(vault_id, keys, &cache, user)
+            .unwrap();
         add_credential(&core, "On the server");
         let backup = src.path().join("server.halobackup");
         let path = backup.to_str().unwrap().to_string();
@@ -1442,9 +1442,8 @@ mod tests {
             .unwrap();
         let core = reg.core(entry.id.clone()).unwrap();
         let keys = halo_core_vault::UserKeyPair::generate();
-        let vk = halo_core_vault::VaultKey::generate();
-        let grant = halo_core_vault::seal_vault_key(&keys.public(), vault_id, user, &vk).unwrap();
-        core.create_server_vault(vault_id, vk, &grant, user)
+        let (vault_keys, cache) = crate::server_trust::test_vault(&keys, user, vault_id);
+        core.create_server_vault(vault_id, vault_keys, &cache, user)
             .unwrap();
         add_credential(&core, "On the server");
         core.clone()
@@ -1477,6 +1476,11 @@ mod tests {
         let path = v.backup.to_str().unwrap().to_string();
         let grant = meta_of(&v.core, META_SERVER_GRANT);
         let user = meta_of(&v.core, META_SERVER_USER);
+        let (log, checkpoint) = (
+            meta_of(&v.core, "server_log"),
+            meta_of(&v.core, "server_checkpoint"),
+        );
+        assert!(log.is_some() && checkpoint.is_some());
         let account = meta_of(&v.core, sync_keys::ACCOUNT);
         assert!(grant.is_some() && user.is_some());
         let BackupAdd::AlreadyRegistered { existing_id } =
@@ -1496,9 +1500,12 @@ mod tests {
         );
         assert_eq!(meta_of(&v.core, META_SERVER_GRANT), grant);
         assert_eq!(meta_of(&v.core, META_SERVER_USER), user);
+        assert_eq!(meta_of(&v.core, "server_log"), log);
+        assert_eq!(meta_of(&v.core, "server_checkpoint"), checkpoint);
         assert_eq!(meta_of(&v.core, sync_keys::ACCOUNT), account);
         assert!(v.core.clone().sync().is_server_mode().unwrap());
-        v.core.unlock_with_grant(&v.keys).unwrap();
+        let pins = crate::server_trust::PinStore::new(v._dir.path(), "account");
+        v.core.unlock_with_grant(&v.keys, &pins).unwrap();
         assert_eq!(v.core.credentials().unwrap()[0].name, "On the server");
         assert!(v.core.clone().sync().is_server_mode().unwrap());
         assert_eq!(
@@ -1544,7 +1551,8 @@ mod tests {
             core.clone().sync().status().unwrap().phase,
             SyncPhase::AwaitingFirstFetch
         );
-        core.unlock_with_grant(&keys).unwrap();
+        let pins = crate::server_trust::PinStore::new(dir.path(), "account");
+        core.unlock_with_grant(&keys, &pins).unwrap();
         assert_eq!(core.credentials().unwrap()[0].name, "On the server");
     }
 
@@ -1558,9 +1566,11 @@ mod tests {
         use halo_core_store::sync_keys;
 
         let v = server_vault_with_backup();
-        let server_keys: [(&str, &[u8]); 6] = [
+        let server_keys: [(&str, &[u8]); 8] = [
             (META_SERVER_GRANT, b"old grant"),
             (META_SERVER_USER, b"old user"),
+            ("server_log", b"old log"),
+            ("server_checkpoint", b"old checkpoint"),
             ("server_move", b"{}"),
             ("server_icloud_copy", b"1"),
             (sync_keys::ACCOUNT, b"server:https://halo.test#account"),
@@ -1621,14 +1631,14 @@ mod tests {
 
         let src = tempfile::tempdir().unwrap();
         let core = HaloCore::open_with_kdf(src.path(), KDF).unwrap();
-        let vault_id = Uuid::new_v4();
-        core.create_server_vault(
+        let (vault_id, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let (keys, cache) = crate::server_trust::test_vault(
+            &halo_core_vault::UserKeyPair::generate(),
+            user,
             vault_id,
-            halo_core_vault::VaultKey::generate(),
-            b"sealed grant",
-            Uuid::new_v4(),
-        )
-        .unwrap();
+        );
+        core.create_server_vault(vault_id, keys, &cache, user)
+            .unwrap();
         add_credential(&core, "On the server");
         core.clone()
             .sync()
@@ -1675,6 +1685,8 @@ mod tests {
         for key in [
             META_SERVER_GRANT,
             META_SERVER_USER,
+            "server_log",
+            "server_checkpoint",
             "server_move",
             "server_icloud_copy",
             sync_keys::ACCOUNT,
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index de721b43f6e8c1154b9f78e8941f1a693c3f3e9d..7f163fd1e322325aa3868de78dee576be726d89f 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -9,7 +9,9 @@
 //! { "version": 1, "accounts": [{ account_id, url, username, user_id, device_id }] }
 //! ```
 //!
-//! `account_id` is the server's user id. Secrets never touch the disk here:
+//! `account_id` is the server's user id. The keys pinned for the account's
+//! members live in `pins.json` beside it (see [`crate::server_trust`]).
+//! Secrets never touch the disk here:
 //! the refresh token and the private key bytes are handed to Swift for the
 //! Keychain ([`ServerAccountListener::save_refresh_token`], [`KeyHandoff`])
 //! and given back on launch ([`ServerAccount::resume`]).
@@ -24,19 +26,15 @@ use std::io::Write;
 use std::path::{Path, PathBuf};
 use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
 
-use halo_core_vault::{
-    commit_cak, commit_vault_key, create_user_keys, open_vault_key, seal_cak, seal_vault_key,
-    RecoveryKey, UserKeyPair, UserPublicKeys, VaultKey,
-};
+use halo_core_store::VaultKeys;
+use halo_core_vault::{create_user_keys, RecoveryKey, UserKeyPair, UserPublicKeys, VaultKey};
 use halo_server_api::{
-    Blob, ChangePasswordRequest, CreateVaultRequest, DeviceInfo, ErrorCode, KeyPair,
-    PassphraseUpdate, SignInRequest, MAX_CHANGES_LIMIT,
+    Blob, ChangePasswordRequest, DeviceInfo, ErrorCode, KeyPair, PassphraseUpdate, SignInRequest,
 };
 use halo_sync_http::{
     ApiClient, ClientError, ServerSync, ServerUrl, Session, SyncObserver, SyncState, Timing,
     TokenSink,
 };
-use halo_vault_log::{genesis_entry, PublicKeys};
 use serde::{Deserialize, Serialize};
 use tokio::runtime::Runtime;
 use uuid::Uuid;
@@ -45,53 +43,9 @@ use zeroize::{Zeroize, Zeroizing};
 use crate::error::{ErrorKind, HaloError};
 use crate::halo_core::{HaloCore, KeyHandoff};
 use crate::registry::{VaultEntry, VaultRegistry};
+use crate::server_trust::{new_server_vault, refuses_vault, Fetched, StoredTrust, TrustCache};
 use crate::server_vault::ServerEngine;
 
-/// The `POST /vaults` body for a new server vault: a genesis signed by `keys`
-/// (the creator, key generation 1, credentials-all generation 2) and a fresh
-/// credentials-all key sealed to them next to the vault key `wrapped_vk`.
-///
-/// Until the shared-vault client lands nothing else uses the credentials-all
-/// key: the sealed copy on the server is the only one, which the creator can
-/// still open with their key pair.
-pub(crate) fn create_vault_request(
-    keys: &UserKeyPair,
-    user: Uuid,
-    vault: Uuid,
-    vk: &VaultKey,
-    wrapped_vk: Vec<u8>,
-) -> Result<CreateVaultRequest, HaloError> {
-    let public = keys.public();
-    let cak = VaultKey::generate();
-    let wrapped_cak = seal_cak(&public, vault, user, &cak).map_err(vault_error)?;
-    let now = std::time::SystemTime::now()
-        .duration_since(std::time::UNIX_EPOCH)
-        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
-    let unsigned = genesis_entry(
-        vault,
-        now,
-        user,
-        PublicKeys {
-            x25519: public.x25519,
-            ed25519: public.ed25519,
-        },
-        1,
-        commit_vault_key(vk, vault, 1),
-        2,
-        commit_cak(&cak, vault, 2),
-    );
-    let message = unsigned.signing_message().map_err(log_error)?;
-    let genesis = unsigned
-        .into_signed(keys.sign(&message))
-        .map_err(log_error)?;
-    Ok(CreateVaultRequest {
-        id: vault,
-        genesis: Blob(genesis.to_bytes().to_vec()),
-        wrapped_vk: Blob(wrapped_vk),
-        wrapped_cak: Blob(wrapped_cak),
-    })
-}
-
 /// The server-side record of `keys`' public halves, wrapped by placeholders:
 /// enough for the server to accept their genesis and list them.
 #[cfg(test)]
@@ -105,10 +59,6 @@ pub(crate) fn placeholder_key_pair(keys: &UserKeyPair) -> KeyPair {
     }
 }
 
-fn log_error(err: halo_vault_log::LogError) -> HaloError {
-    HaloError::invalid(&format!("Couldn't build the vault's membership log: {err}"))
-}
-
 const ACCOUNTS_FILE: &str = "servers.json";
 const ACCOUNTS_VERSION: u32 = 1;
 
@@ -425,31 +375,6 @@ pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
     }
 }
 
-/// True when the page is empty or at least one live record decrypts with
-/// `vk` (records sealed under per-credential keys don't count either way).
-fn first_page_opens(vk: &VaultKey, records: &[halo_server_api::RecordOut]) -> bool {
-    use halo_core_vault::{open, Envelope, RecordAad};
-    let mut tried = false;
-    for r in records.iter().filter(|r| !r.deleted) {
-        let (Ok(id), Ok(env)) = (
-            Uuid::parse_str(&r.id),
-            Envelope::from_bytes(r.envelope.as_bytes()),
-        ) else {
-            continue;
-        };
-        tried = true;
-        let aad = RecordAad {
-            record_id: id,
-            record_type: &r.rtype,
-            schema_version: r.schema,
-        };
-        if open(vk, env.key_id, &aad, &env).is_ok() {
-            return true;
-        }
-    }
-    !tried
-}
-
 fn vault_error(e: halo_core_vault::VaultError) -> HaloError {
     HaloError::from_vault(e)
 }
@@ -733,14 +658,6 @@ impl Shared {
         matches!(result, Ok(Ok(())) | Ok(Err(ClientError::SignedOut(_))))
     }
 
-    fn keys_public(&self) -> Result<UserPublicKeys, HaloError> {
-        lock(&self.inner)
-            .keys
-            .as_ref()
-            .map(UserKeyPair::public)
-            .ok_or_else(locked_keys)
-    }
-
     fn with_keys<R>(&self, f: impl FnOnce(&UserKeyPair) -> R) -> Result<R, HaloError> {
         let inner = lock(&self.inner);
         let keys = inner.keys.as_ref().ok_or_else(locked_keys)?;
@@ -865,10 +782,6 @@ impl ServerAccount {
         self.shared.registry()
     }
 
-    pub(crate) fn keys_public(&self) -> Result<UserPublicKeys, HaloError> {
-        self.shared.keys_public()
-    }
-
     pub(crate) fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
         self.shared.keys_copy()
     }
@@ -1149,24 +1062,32 @@ impl ServerAccount {
         Ok(out)
     }
 
-    /// Creates a server vault named `name` and registers it, unlocked and syncing.
+    /// Creates a server vault named `name` and registers it, unlocked and
+    /// syncing. It starts with a random credentials-all key (generation 2),
+    /// which the vault's own repository uses from the start, and a signed
+    /// genesis committing to both keys.
     pub fn create_vault(&self, name: String) -> Result<VaultEntry, HaloError> {
-        let public = self.shared.keys_public()?;
         let (vault, user) = (Uuid::new_v4(), self.shared.user_id());
-        let vk = VaultKey::generate();
-        let grant = seal_vault_key(&public, vault, user, &vk).map_err(vault_error)?;
-        let request =
-            create_vault_request(&self.shared.keys_copy()?, user, vault, &vk, grant.clone())?;
+        let me = self.shared.keys_copy()?;
+        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
+        let new = new_server_vault(&me, user, vault, &vk, &cak)?;
         self.shared.call(|api, access| {
-            let request = request.clone();
+            let request = new.request.clone();
             async move { api.create_vault(&access, &request).await }
         })?;
-        self.register(vault, vk, &grant, &name, true)
+        let keys = self.verified_keys_of(vault, &me, &new.cache)?;
+        self.register(vault, keys, &new.cache, &name, true)
     }
 
     /// Adds an existing server vault to this device (`list_vaults`), unlocked
     /// and syncing. Its name arrives with the first pull: call
     /// `VaultRegistry.set_cached_name` with `HaloCore.vault_name()` then.
+    ///
+    /// The vault's signed member list is fetched and verified, the members'
+    /// keys are pinned on this device, and the keys in the grant must match
+    /// the list's commitments: `KeyChanged`, `MemberLogMismatch` and
+    /// `KeysMismatch` refuse it. (A slice 2 vault with no list yet gets its
+    /// genesis from its owner here; anyone else is told to ask the owner.)
     pub fn attach_vault(&self, vault_id: String) -> Result<VaultEntry, HaloError> {
         let vault = Uuid::parse_str(&vault_id).map_err(|_| HaloError::not_found())?;
         let registry = self.shared.registry()?;
@@ -1176,49 +1097,38 @@ impl ServerAccount {
                 existing.name
             )));
         }
-        let list = self
-            .shared
-            .call(|api, access| async move { api.vaults(&access).await })?;
-        let summary = list
-            .vaults
-            .into_iter()
-            .find(|v| v.id == vault)
-            .ok_or_else(HaloError::not_found)?;
-        let grant = summary.grant.wrapped_vk.into_bytes();
-        let user = self.shared.user_id();
-        let vk = self
-            .shared
-            .with_keys(|keys| open_vault_key(keys, vault, user, &grant))?
-            .map_err(|_| {
-                HaloError::new(
-                    ErrorKind::WrongVaultKey,
-                    "Your server key doesn't open this vault.",
-                    false,
-                )
-            })?;
-        // Until grants are signed (slice 3) a new device trusts the server's
-        // grant. The cheap check: the key must open the vault's own records.
-        let page = self.shared.call(|api, access| async move {
-            api.changes(&access, vault, 0, MAX_CHANGES_LIMIT).await
-        })?;
-        if !first_page_opens(&vk, &page.records) {
-            return Err(HaloError::new(
-                ErrorKind::WrongVaultKey,
-                "The server's key for this vault doesn't open its records.",
-                false,
-            ));
-        }
-        self.register(vault, vk, &grant, "Halo", false)
-    }
-
-    /// Unlocks one of this account's vaults with the key pair (offline too).
-    /// Returns the vault key, which Swift may keep like any other vault's.
+        let me = self.shared.keys_copy()?;
+        let Fetched { verified, cache } =
+            self.fetch_trust(vault, &StoredTrust::default(), None, &me)?;
+        self.register(vault, verified.keys, &cache, "Halo", false)
+    }
+
+    /// Unlocks one of this account's vaults with the key pair. Returns the
+    /// vault key, which Swift may keep like any other vault's.
+    ///
+    /// Online it first refreshes the vault's grant and member list (verified
+    /// as for `attach_vault`, and the cache and checkpoint updated); a
+    /// failed check (`KeyChanged`, `MemberLogMismatch`, `KeysMismatch`,
+    /// `WrongVaultKey`) refuses the vault. When the server can't be reached
+    /// or the sign-in is gone, it unlocks from the cached grant and member
+    /// list, with the same checks. The first unlock of a slice 2 vault by its
+    /// owner posts the vault's genesis.
     pub fn unlock_vault(&self, entry_id: String) -> Result<KeyHandoff, HaloError> {
         let core = self.shared.registry()?.core(entry_id)?;
         // A copy, so no account lock is held while the core unlocks (its
         // outbox hook takes that lock).
-        let keys = self.shared.keys_copy()?;
-        core.unlock_with_grant(&keys)
+        let me = self.shared.keys_copy()?;
+        if core.state() == crate::VaultState::Locked {
+            self.refresh_trust(&core, &me)?;
+        }
+        let handoff = core.unlock_with_grant(&me, &self.pins()?)?;
+        if let (Some(vault), Some(driver)) = (
+            core.header_vault_id(),
+            lock(&self.shared.inner).sync.as_ref(),
+        ) {
+            driver.keys_changed(vault);
+        }
+        Ok(handoff)
     }
 }
 
@@ -1251,12 +1161,51 @@ impl ServerAccount {
             .unwrap_or_default()
     }
 
+    /// Fetches, verifies and caches a vault's grant and member list before
+    /// it unlocks. Failing checks propagate; any other failure (offline,
+    /// signed out) leaves the cache as it is.
+    pub(crate) fn refresh_trust(
+        &self,
+        core: &Arc<HaloCore>,
+        me: &UserKeyPair,
+    ) -> Result<(), HaloError> {
+        let Some(vault) = core.header_vault_id() else {
+            return Ok(());
+        };
+        let stored = core.stored_trust()?;
+        match self.fetch_trust(vault, &stored, Some(core), me) {
+            Ok(fetched) => core.save_trust_cache(&fetched.cache, self.shared.user_id()),
+            Err(e) if refuses_vault(&e) => Err(e),
+            // Offline and the like: the cache decides, with the same checks.
+            Err(_) => Ok(()),
+        }
+    }
+
+    /// The keys a freshly built cache opens to (so creating a vault takes the
+    /// same path as opening one, pins included).
+    fn verified_keys_of(
+        &self,
+        vault: Uuid,
+        me: &UserKeyPair,
+        cache: &TrustCache,
+    ) -> Result<VaultKeys, HaloError> {
+        let pins = self.pins()?;
+        let who = crate::server_trust::Who {
+            vault,
+            user: self.shared.user_id(),
+            me,
+            pins: &pins,
+        };
+        crate::server_trust::verify(&who, &cache.log, None, &cache.grant, &Default::default())
+            .map(|v| v.keys)
+    }
+
     /// Registers a vault, makes its core a server vault and starts syncing.
     fn register(
         &self,
         vault: Uuid,
-        vk: VaultKey,
-        grant: &[u8],
+        keys: VaultKeys,
+        cache: &TrustCache,
         name: &str,
         set_name: bool,
     ) -> Result<VaultEntry, HaloError> {
@@ -1265,7 +1214,7 @@ impl ServerAccount {
         let entry = registry.add_server_entry(vault, &url, &self.account_id(), name)?;
         let result = (|| {
             let core = registry.core(entry.id.clone())?;
-            core.create_server_vault(vault, vk, grant, self.shared.user_id())?;
+            core.create_server_vault(vault, keys, cache, self.shared.user_id())?;
             core.clone().sync().enable_server(&self.sync_label())?;
             if set_name {
                 core.set_vault_name(entry.name.clone())?;
@@ -1855,72 +1804,6 @@ mod tests {
             ErrorKind::SignedOut
         );
     }
-
-    #[test]
-    fn a_grant_that_doesnt_open_the_vaults_records_is_refused() {
-        let h = Harness::new();
-        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
-        let a = h.sign_in(&mac).account;
-        a.setup_key_pair("pw".into()).unwrap();
-        let entry = a.create_vault("Real".into()).unwrap();
-        let core = mac.registry.core(entry.id.clone()).unwrap();
-        core.create_folder(None, "Lab".into(), Position::End)
-            .unwrap();
-        // A second vault whose grant seals a different key, filled with the
-        // first vault's records (what a hostile server could serve).
-        let rows = core
-            .with_unlocked(|repo, _, _, _| {
-                repo.store().all_records().map_err(HaloError::from_store)
-            })
-            .unwrap();
-        let forged = Uuid::new_v4();
-        let public = a.shared.keys_public().unwrap();
-        let (user, other_vk) = (a.shared.user_id(), VaultKey::generate());
-        let grant = seal_vault_key(&public, forged, user, &other_vk).unwrap();
-        let request = create_vault_request(
-            &a.shared.keys_copy().unwrap(),
-            user,
-            forged,
-            &other_vk,
-            grant,
-        )
-        .unwrap();
-        a.shared
-            .call(|api, access| {
-                let request = request.clone();
-                async move { api.create_vault(&access, &request).await }
-            })
-            .unwrap();
-        let push = halo_server_api::PushRequest {
-            records: rows
-                .iter()
-                .map(|r| halo_server_api::RecordIn {
-                    id: r.id.to_string(),
-                    rtype: r.rtype.clone(),
-                    schema: r.schema,
-                    base_seq: 0,
-                    envelope: Blob(r.envelope.clone()),
-                    deleted: false,
-                    key_id: 1,
-                })
-                .collect(),
-        };
-        a.shared
-            .call(|api, access| {
-                let push = push.clone();
-                async move { api.push(&access, forged, &push).await }
-            })
-            .unwrap();
-        let b = h.sign_in(&phone).account;
-        b.unlock_key_pair("pw".into()).unwrap();
-        assert_eq!(
-            kind(b.attach_vault(forged.to_string())),
-            ErrorKind::WrongVaultKey
-        );
-        assert!(phone.registry.vaults().is_empty());
-        // The real one attaches.
-        assert!(b.attach_vault(entry.id).is_ok());
-    }
 }
 
 #[cfg(test)]
diff --git a/crates/ffi/src/server_move.rs b/crates/ffi/src/server_move.rs
index ea7f1415d00d5ec53614ca2b1d4e397d35f64a9d..f42cf3aab58ed98688024d8f56a8c60a8d866474 100644
--- a/crates/ffi/src/server_move.rs
+++ b/crates/ffi/src/server_move.rs
@@ -2,14 +2,20 @@
 //!
 //! On the moving device:
 //! 1. [`ServerAccount::move_vault_to_server`] creates the vault on the server
-//!    with the **same vault id** and the VK sealed to the user (a 409 for a
-//!    vault this user already owns means an earlier move was interrupted: it
-//!    resumes), uploads every record in batches of 200 (progress is saved, so
-//!    a new call resumes), then sets `moved_to` in the vault settings, which
-//!    the iCloud driver pushes like any edit.
+//!    with the **same vault id**, the same VK and a new random CAK (key 2),
+//!    with a signed genesis committing to both (a 409 for a vault this user
+//!    already owns means an earlier move was interrupted: it resumes), uploads
+//!    every record in batches of 200 (progress is saved, so a new call
+//!    resumes), then sets `moved_to` in the vault settings, which the iCloud
+//!    driver pushes like any edit. Credentials are uploaded **re-framed under
+//!    the new CAK** (their CKs are kept); the local copy keeps its derived-CAK
+//!    frames, which iCloud peers can still read, until the vault switches to
+//!    the server (step 2) or is next unlocked as a server vault.
 //! 2. Once that push went out, [`ServerAccount::finish_move_to_server`]
 //!    switches the engine to the server and the registry entry to
-//!    `VaultKind::Server` in place (same id, folder, tabs and selection). The
+//!    `VaultKind::Server` in place (same id, folder, tabs and selection); an
+//!    unlocked vault takes the new keys and re-frames its credentials (a
+//!    locked one does at its next unlock; this needs the key pair). The
 //!    iCloud data stays as a backup until "Delete iCloud Copy" (Swift and
 //!    CloudKit; [`HaloCore::has_icloud_copy`] says whether to offer it).
 //!
@@ -21,7 +27,8 @@
 use std::sync::Arc;
 
 use halo_core_store::RecordRow;
-use halo_core_vault::{open_vault_key, seal_vault_key, VaultKey};
+use halo_core_store::VaultKeys;
+use halo_core_vault::{derive_cak, open_vault_key, VaultKey, CAK_DERIVED_KEY_ID};
 use halo_server_api::{Blob, ErrorCode, PushRequest, PushResult, RecordIn, MAX_BATCH_RECORDS};
 use halo_sync_http::{ClientError, ServerUrl};
 use serde::{Deserialize, Serialize};
@@ -32,7 +39,8 @@ use crate::halo_core::{ChangeSet, HaloCore, Phase};
 use crate::registry::{VaultEntry, VaultKind};
 #[cfg(test)]
 use crate::server_account::placeholder_key_pair;
-use crate::server_account::{create_vault_request, from_client, ServerAccount};
+use crate::server_account::{from_client, ServerAccount};
+use crate::server_trust::{new_server_vault, FIRST_KEY_ID};
 use crate::sync::{META_MOVED_TO, META_SERVER_MOVE};
 
 /// Set on the device that moved the vault, until "Delete iCloud Copy".
@@ -67,12 +75,12 @@ fn st(e: halo_core_store::StoreError) -> HaloError {
 }
 
 impl HaloCore {
-    fn meta(&self, key: &str) -> Result<Option<Vec<u8>>, HaloError> {
+    pub(crate) fn meta(&self, key: &str) -> Result<Option<Vec<u8>>, HaloError> {
         self.with_vault_store(|store| store.meta_get(key).map_err(st))
             .map(Option::flatten)
     }
 
-    fn set_meta(&self, key: &str, value: Option<&[u8]>) -> Result<(), HaloError> {
+    pub(crate) fn set_meta(&self, key: &str, value: Option<&[u8]>) -> Result<(), HaloError> {
         let mut inner = self.lock_inner()?;
         let store = match &mut inner.phase {
             Phase::Locked { store, .. } => store,
@@ -149,7 +157,7 @@ impl HaloCore {
     }
 
     /// Proves `key` is this vault's (locked or unlocked).
-    fn verify_vault_key(&self, key: &VaultKey) -> Result<(), HaloError> {
+    pub(crate) fn verify_vault_key(&self, key: &VaultKey) -> Result<(), HaloError> {
         match &self.lock_inner()?.phase {
             Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => {
                 header.verify_key(key).map_err(HaloError::from_vault)
@@ -181,7 +189,7 @@ fn record_in(row: &RecordRow) -> RecordIn {
         base_seq: 0,
         envelope: Blob(row.envelope.clone()),
         deleted: false,
-        key_id: 1,
+        key_id: FIRST_KEY_ID,
     }
 }
 
@@ -198,24 +206,19 @@ impl ServerAccount {
         Ok((entry, core))
     }
 
-    /// Creates the vault on the server, or finds it there from an earlier
-    /// attempt (`vault_exists`: resume, once its grant is shown to open to
-    /// this vault's key). Returns true when resuming.
+    /// Creates the vault on the server (a genesis committing to `vk` and a new
+    /// random CAK), or finds it there from an earlier attempt (`vault_exists`:
+    /// resume, once its grant is shown to open to this vault's key). Returns
+    /// true when resuming.
     fn create_or_resume(
         &self,
         vault: Uuid,
-        grant: &[u8],
         vk: &VaultKey,
+        me: &halo_core_vault::UserKeyPair,
     ) -> Result<bool, HaloError> {
-        let request = create_vault_request(
-            &self.keys_copy()?,
-            self.user_id(),
-            vault,
-            vk,
-            grant.to_vec(),
-        )?;
+        let new = new_server_vault(me, self.user_id(), vault, vk, &VaultKey::generate())?;
         let created = self.call_raw(|api, access| {
-            let request = request.clone();
+            let request = new.request.clone();
             async move { api.create_vault(&access, &request).await }
         })?;
         let error = match created {
@@ -237,8 +240,7 @@ impl ServerAccount {
                             .ok_or_else(HaloError::not_found)?
                     }
                 };
-                let keys = self.keys_copy()?;
-                let same = open_vault_key(&keys, vault, self.user_id(), &existing)
+                let same = open_vault_key(me, vault, self.user_id(), &existing)
                     .is_ok_and(|k| k.as_bytes() == vk.as_bytes());
                 if same {
                     Ok(true)
@@ -261,14 +263,35 @@ impl ServerAccount {
         }
     }
 
+    /// Uploads the vault's records, credentials re-framed under `keys`' CAK
+    /// (in memory: the local rows are left as they are, see the module docs).
     fn upload(
         &self,
         core: &HaloCore,
         vault: Uuid,
+        keys: &VaultKeys,
         progress: &mut MoveProgress,
     ) -> Result<(u32, u32), HaloError> {
-        let mut rows =
-            core.with_unlocked(|repo, _, _, _| repo.store().all_records().map_err(st))?;
+        let (mut rows, reframed) = core.with_unlocked(|repo, _, _, _| {
+            let rows = repo.store().all_records().map_err(st)?;
+            let reframed = match &keys.cak {
+                Some((id, cak)) if *id != CAK_DERIVED_KEY_ID => repo
+                    .reframed_credentials(
+                        (CAK_DERIVED_KEY_ID, &derive_cak(repo.key(), vault)),
+                        (*id, cak),
+                    )
+                    .map_err(HaloError::from_repo)?,
+                _ => Vec::new(),
+            };
+            Ok((rows, reframed))
+        })?;
+        let mut by_id: std::collections::HashMap<Uuid, RecordRow> =
+            reframed.into_iter().map(|r| (r.id, r)).collect();
+        for row in &mut rows {
+            if let Some(new) = by_id.remove(&row.id) {
+                *row = new;
+            }
+        }
         rows.retain(|r| !r.deleted);
         rows.sort_by_key(|r| r.id.to_string());
         let total = rows.len() as u32;
@@ -364,6 +387,13 @@ impl ServerAccount {
                 true,
             ));
         }
+        // An unlocked vault takes the server keys now, so nothing it sends
+        // is framed under the derived CAK; a locked one does so at its unlock.
+        if core.state() == crate::VaultState::Unlocked {
+            let me = self.keys_copy()?;
+            let verified = core.verified_from_cache(&me, &self.pins()?)?;
+            core.adopt_server_keys(verified.keys)?;
+        }
         core.set_meta(META_ICLOUD_COPY, Some(b"1"))?;
         if last == FinishStep::MarkCopy {
             return Ok(entry);
@@ -453,10 +483,13 @@ impl ServerAccount {
             ..MoveProgress::default()
         });
         let vk = core.vault_key()?;
-        let user = self.user_id();
-        let grant = seal_vault_key(&self.keys_public()?, vault, user, &vk)
-            .map_err(HaloError::from_vault)?;
-        let resumed = self.create_or_resume(vault, &grant, &vk)?;
+        if core.server_key_id() != Some(FIRST_KEY_ID) {
+            return Err(HaloError::invalid(
+                "This vault's key was changed and can't move to a server.",
+            ));
+        }
+        let me = self.keys_copy()?;
+        let resumed = self.create_or_resume(vault, &vk, &me)?;
         drop(vk);
         if !resumed {
             // A fresh vault on the server: whatever an old attempt recorded is moot.
@@ -464,8 +497,10 @@ impl ServerAccount {
             progress.uploaded = false;
         }
         core.save_move_progress(&progress)?;
-        core.save_server_grant(&grant, user)?;
-        let (uploaded, total) = self.upload(&core, vault, &mut progress)?;
+        // What the server now holds, verified and cached (pins included).
+        let fetched = self.fetch_trust(vault, &core.stored_trust()?, Some(&core), &me)?;
+        core.save_trust_cache(&fetched.cache, self.user_id())?;
+        let (uploaded, total) = self.upload(&core, vault, &fetched.verified.keys, &mut progress)?;
         core.set_moved_to(&url)?;
         progress.uploaded = true;
         core.save_move_progress(&progress)?;
@@ -533,31 +568,12 @@ impl ServerAccount {
         let vault = core
             .header_vault_id()
             .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
-        let list = self.call(|api, access| async move { api.vaults(&access).await })?;
-        let summary = list
-            .vaults
-            .into_iter()
-            .find(|v| v.id == vault)
-            .ok_or_else(|| {
-                HaloError::new(
-                    ErrorKind::NotFound,
-                    "This vault isn't on the server for this account.",
-                    false,
-                )
-            })?;
-        let grant = summary.grant.wrapped_vk.into_bytes();
-        let user = self.user_id();
-        let keys = self.keys_copy()?;
-        let vk = open_vault_key(&keys, vault, user, &grant).map_err(|_| {
-            HaloError::new(
-                ErrorKind::WrongVaultKey,
-                "Your server key doesn't open this vault.",
-                false,
-            )
-        })?;
-        core.verify_vault_key(&vk)?;
-        drop(vk);
-        core.save_server_grant(&grant, user)?;
+        let me = self.keys_copy()?;
+        // The vault's member list and grant, verified; the key must be this
+        // vault's (its own header's check).
+        let fetched = self.fetch_trust(vault, &core.stored_trust()?, Some(&core), &me)?;
+        core.verify_vault_key(&fetched.verified.keys.vk)?;
+        core.save_trust_cache(&fetched.cache, self.user_id())?;
         core.clone().sync().enable_server(&self.sync_label())?;
         let switched = self.registry()?.switch_to_server(
             &entry.id,
@@ -565,7 +581,9 @@ impl ServerAccount {
             &self.account_id(),
         )?;
         if core.state() == crate::VaultState::Locked {
-            core.unlock_with_grant(&keys)?;
+            core.unlock_with_grant(&me, &self.pins()?)?;
+        } else {
+            core.adopt_server_keys(fetched.verified.keys)?;
         }
         self.attach(&entry.id, &core)?;
         Ok(switched)
@@ -697,16 +715,15 @@ mod tests {
         let (other_entry, other) = icloud_vault(&phone, 1);
         let other_id = other.header_vault_id().unwrap();
         let other_vk = VaultKey::generate();
-        let grant =
-            seal_vault_key(&b.keys_public().unwrap(), other_id, b.user_id(), &other_vk).unwrap();
-        let request = create_vault_request(
+        let request = new_server_vault(
             &b.keys_copy().unwrap(),
             b.user_id(),
             other_id,
             &other_vk,
-            grant,
+            &VaultKey::generate(),
         )
-        .unwrap();
+        .unwrap()
+        .request;
         b.call(|api, access| {
             let request = request.clone();
             async move { api.create_vault(&access, &request).await }
@@ -799,14 +816,7 @@ mod tests {
             .map(|r| r.id.to_string())
             .collect();
         ids.sort();
-        let grant = seal_vault_key(
-            &a.keys_public().unwrap(),
-            vault,
-            a.user_id(),
-            &core.vault_key().unwrap(),
-        )
-        .unwrap();
-        a.create_or_resume(vault, &grant, &core.vault_key().unwrap())
+        a.create_or_resume(vault, &core.vault_key().unwrap(), &a.keys_copy().unwrap())
             .unwrap();
         core.save_move_progress(&MoveProgress {
             url: h.server.url(),
@@ -857,14 +867,15 @@ mod tests {
         let bobs_keys = halo_core_vault::UserKeyPair::generate();
         h.admin(api.put_key_pair(&signed.access, &placeholder_key_pair(&bobs_keys)))
             .unwrap();
-        let request = create_vault_request(
+        let request = new_server_vault(
             &bobs_keys,
             signed.user_id,
             vault,
             &VaultKey::generate(),
-            vec![1; 80],
+            &VaultKey::generate(),
         )
-        .unwrap();
+        .unwrap()
+        .request;
         h.admin(api.create_vault(&signed.access, &request)).unwrap();
         let err = a.move_vault_to_server(entry.id.clone()).unwrap_err();
         assert_eq!(err.kind(), ErrorKind::Invalid);
diff --git a/crates/ffi/src/server_trust.rs b/crates/ffi/src/server_trust.rs
new file mode 100644
index 0000000000000000000000000000000000000000..e22deeeaee1fa467d870890060e1b908de88b34b
--- /dev/null
+++ b/crates/ffi/src/server_trust.rs
@@ -0,0 +1,1231 @@
+//! Trust in a server vault (shared-vault spec §3, §4.4, §4.5, §6.2).
+//!
+//! A device never takes the server's word for who may open a vault or which
+//! keys it uses. Opening a server vault means:
+//!
+//! 1. **The log.** `GET /log` (incrementally, from the entry this device last
+//!    verified) is merged with the cached verified log and replayed from the
+//!    genesis ([`halo_vault_log::replay`]). A log that is shorter than, or
+//!    differs from, the device's checkpoint is a rollback or a fork
+//!    ([`ErrorKind::MemberLogMismatch`]).
+//! 2. **Pins.** Every user in the log is pinned on first sight in
+//!    `pins.json`, but only once the whole open has verified (the grant's keys
+//!    included): a log that is refused pins nobody. A user whose keys differ
+//!    from their pin is "key changed"; when they signed an entry the vault
+//!    stays closed ([`ErrorKind::KeyChanged`]) and the change is recorded for
+//!    the users that already have a pin.
+//! 3. **The grant.** The sealed VK, CAK and CKs are opened with the user's key
+//!    pair and each is checked against the commitments in the replayed log
+//!    ([`ErrorKind::KeysMismatch`]). The member's role and scope come from
+//!    the log, never from the server's copy of the grant.
+//!
+//! The verified log (its entries' bytes) and the checkpoint are cached in the
+//! vault database's meta next to the cached grant, never synced, so a vault
+//! unlocks offline with the same checks.
+//!
+//! # Legacy vaults (§6.2)
+//!
+//! A vault whose log is empty predates shared vaults. Its owner's device signs
+//! and posts the genesis (key 1, the derived CAK as id 1) the first time it
+//! opens the vault online; a `log_conflict` means another of the owner's
+//! devices got there first, and its genesis is fetched and verified instead.
+//! Only the owner can do this, and only the owner can have such a vault (the
+//! server refuses `add` without a log). A non-owner who finds an empty log gets
+//! a retryable [`ErrorKind::Invalid`] ("ask the owner to open it once"): the
+//! vault can't be verified, so it isn't opened. The owner on a device that
+//! doesn't have the vault yet (an attach) gets a retryable `Invalid` too ("open
+//! it once on a device that already has it"): nothing but the vault's own
+//! records on this device can vouch for the Vault Key the server hands out, so
+//! no genesis is ever signed for a key only the server vouched for.
+//!
+//! # Pins
+//!
+//! `pins.json` sits beside `servers.json`, written atomically:
+//!
+//! ```text
+//! { "version": 1, "accounts": { "<account id>": { "<user id>": {
+//!     x25519, ed25519, verified, first_seen, username?, changed? } } } }
+//! ```
+//!
+//! `changed` holds the keys last seen when they differ from the pinned ones
+//! and is cleared when the pinned keys are seen again. Nothing here re-pins a
+//! changed user: the fix is to remove and re-add them.
+
+use std::collections::{BTreeMap, BTreeSet, HashMap};
+use std::fs;
+use std::io::Write;
+use std::path::{Path, PathBuf};
+use std::sync::Mutex;
+
+use halo_core_store::VaultKeys;
+use halo_core_vault::{
+    commit_cak, commit_credential_key, commit_vault_key, derive_cak, open_cak, open_credential_key,
+    open_vault_key, seal_cak, seal_vault_key, UserKeyPair, VaultKey, CAK_DERIVED_KEY_ID,
+};
+use halo_server_api::{
+    AppendLogRequest, Blob, CreateVaultRequest, ErrorCode, Grant, Role as WireRole,
+    Scope as WireScope, VaultSummary,
+};
+use halo_vault_log::{
+    check_checkpoint, genesis_entry, replay, Checkpoint, EntryBody, LogEntry, LogError, LogState,
+    PublicKeys, Role, Scope,
+};
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::HaloCore;
+use crate::server_account::{from_client, ServerAccount};
+
+/// Meta key: the verified log, each entry as `len (u32 BE) ‖ bytes`.
+pub(crate) const META_SERVER_LOG: &str = "server_log";
+/// Meta key: the newest verified entry, `seq (u64 BE) ‖ hash (32)`.
+pub(crate) const META_SERVER_CHECKPOINT: &str = "server_checkpoint";
+
+/// The CAK generation of a new server vault (1 is the derived one).
+pub(crate) const NEW_CAK_KEY_ID: u32 = 2;
+/// The VK generation of a new server vault.
+pub(crate) const FIRST_KEY_ID: u32 = 1;
+
+pub(crate) fn now_secs() -> i64 {
+    std::time::SystemTime::now()
+        .duration_since(std::time::UNIX_EPOCH)
+        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
+}
+
+// --- pins ------------------------------------------------------------------------
+
+const PINS_FILE: &str = "pins.json";
+const PINS_VERSION: u32 = 1;
+
+/// Serializes read-modify-write cycles on `pins.json` (every account shares it).
+static PINS_LOCK: Mutex<()> = Mutex::new(());
+
+/// A user's public keys as pinned.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub(crate) struct PinKeys {
+    pub x25519: Blob,
+    pub ed25519: Blob,
+}
+
+impl PinKeys {
+    fn of(keys: &PublicKeys) -> Self {
+        PinKeys {
+            x25519: Blob(keys.x25519.to_vec()),
+            ed25519: Blob(keys.ed25519.to_vec()),
+        }
+    }
+
+    fn matches(&self, keys: &PublicKeys) -> bool {
+        self.x25519.as_bytes() == keys.x25519 && self.ed25519.as_bytes() == keys.ed25519
+    }
+}
+
+/// One pinned user.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub(crate) struct Pin {
+    pub x25519: Blob,
+    pub ed25519: Blob,
+    /// Compared in person or by QR (set by the members screen).
+    #[serde(default)]
+    pub verified: bool,
+    /// Unix seconds.
+    pub first_seen: i64,
+    /// For messages; learned from `GET /members` or `GET /users`.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub username: Option<String>,
+    /// The keys last seen when they differ from the pinned ones.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub changed: Option<PinKeys>,
+}
+
+/// What a pin says about keys just seen.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub(crate) enum PinCheck {
+    /// First sight: pinned now.
+    New,
+    /// The pinned keys.
+    Match,
+    /// Other keys than the pinned ones.
+    Changed,
+}
+
+#[derive(Serialize, Deserialize)]
+struct PinsFile {
+    version: u32,
+    #[serde(default)]
+    accounts: BTreeMap<String, BTreeMap<Uuid, Pin>>,
+}
+
+/// The pins of one server account (a view of the shared `pins.json`).
+#[derive(Debug, Clone)]
+pub(crate) struct PinStore {
+    path: PathBuf,
+    account_id: String,
+}
+
+fn damaged() -> HaloError {
+    HaloError::new(
+        ErrorKind::Corrupt,
+        "Halo's list of pinned member keys is damaged.",
+        false,
+    )
+}
+
+impl PinStore {
+    pub(crate) fn new(root: &Path, account_id: &str) -> Self {
+        PinStore {
+            path: root.join(PINS_FILE),
+            account_id: account_id.to_owned(),
+        }
+    }
+
+    fn read(&self) -> Result<PinsFile, HaloError> {
+        let bytes = match fs::read(&self.path) {
+            Ok(b) => b,
+            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
+                return Ok(PinsFile {
+                    version: PINS_VERSION,
+                    accounts: BTreeMap::new(),
+                })
+            }
+            Err(e) => return Err(HaloError::io(e)),
+        };
+        let file: PinsFile = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
+        if file.version > PINS_VERSION {
+            return Err(HaloError::new(
+                ErrorKind::Corrupt,
+                "Halo's list of pinned member keys is from a newer version of Halo.",
+                false,
+            ));
+        }
+        Ok(file)
+    }
+
+    /// Atomic write: temp file, fsync, rename.
+    fn write(&self, file: &PinsFile) -> Result<(), HaloError> {
+        let bytes = serde_json::to_vec_pretty(file)
+            .map_err(|_| HaloError::unexpected("Couldn't save the pinned member keys."))?;
+        let tmp = self.path.with_extension("json.tmp");
+        let write = || -> std::io::Result<()> {
+            let mut f = fs::File::create(&tmp)?;
+            f.write_all(&bytes)?;
+            f.sync_all()?;
+            fs::rename(&tmp, &self.path)
+        };
+        write().map_err(|e| {
+            let _ = fs::remove_file(&tmp);
+            HaloError::io(e)
+        })
+    }
+
+    /// Pins each user on first sight and compares the rest, in one write.
+    /// `names` fills in usernames that aren't known yet. A user whose keys
+    /// differ keeps their pin and gets `changed`; when the pinned keys are
+    /// seen again `changed` is cleared.
+    pub(crate) fn observe_all(
+        &self,
+        seen: &BTreeMap<Uuid, PublicKeys>,
+        names: &HashMap<Uuid, String>,
+    ) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
+        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
+        let mut file = self.read()?;
+        let pins = file.accounts.entry(self.account_id.clone()).or_default();
+        let mut dirty = false;
+        let mut out = BTreeMap::new();
+        for (user, keys) in seen {
+            let check = match pins.get_mut(user) {
+                None => {
+                    pins.insert(
+                        *user,
+                        Pin {
+                            x25519: Blob(keys.x25519.to_vec()),
+                            ed25519: Blob(keys.ed25519.to_vec()),
+                            verified: false,
+                            first_seen: now_secs(),
+                            username: names.get(user).cloned(),
+                            changed: None,
+                        },
+                    );
+                    dirty = true;
+                    PinCheck::New
+                }
+                Some(pin) => {
+                    let pinned = PinKeys {
+                        x25519: pin.x25519.clone(),
+                        ed25519: pin.ed25519.clone(),
+                    };
+                    let check = if pinned.matches(keys) {
+                        if pin.changed.take().is_some() {
+                            dirty = true;
+                        }
+                        PinCheck::Match
+                    } else {
+                        let seen_now = PinKeys::of(keys);
+                        if pin.changed.as_ref() != Some(&seen_now) {
+                            pin.changed = Some(seen_now);
+                            dirty = true;
+                        }
+                        PinCheck::Changed
+                    };
+                    if pin.username.is_none() {
+                        if let Some(name) = names.get(user) {
+                            pin.username = Some(name.clone());
+                            dirty = true;
+                        }
+                    }
+                    check
+                }
+            };
+            out.insert(*user, check);
+        }
+        if dirty {
+            self.write(&file)?;
+        }
+        Ok(out)
+    }
+
+    /// What [`Self::observe_all`] would find, writing nothing: a user with no
+    /// pin is [`PinCheck::New`].
+    pub(crate) fn peek(
+        &self,
+        seen: &BTreeMap<Uuid, PublicKeys>,
+    ) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
+        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
+        let file = self.read()?;
+        let pins = file.accounts.get(&self.account_id);
+        Ok(seen
+            .iter()
+            .map(|(user, keys)| {
+                let check = match pins.and_then(|p| p.get(user)) {
+                    None => PinCheck::New,
+                    Some(pin) => {
+                        let pinned = PinKeys {
+                            x25519: pin.x25519.clone(),
+                            ed25519: pin.ed25519.clone(),
+                        };
+                        if pinned.matches(keys) {
+                            PinCheck::Match
+                        } else {
+                            PinCheck::Changed
+                        }
+                    }
+                };
+                (*user, check)
+            })
+            .collect())
+    }
+
+    pub(crate) fn get(&self, user: Uuid) -> Result<Option<Pin>, HaloError> {
+        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
+        Ok(self
+            .read()?
+            .accounts
+            .get(&self.account_id)
+            .and_then(|pins| pins.get(&user).cloned()))
+    }
+
+    /// True when some of `users` have no pin yet, or a pin without a username.
+    fn lacks_names(&self, users: &BTreeSet<Uuid>) -> Result<bool, HaloError> {
+        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
+        let file = self.read()?;
+        let pins = file.accounts.get(&self.account_id);
+        Ok(users.iter().any(|u| {
+            pins.and_then(|p| p.get(u))
+                .is_none_or(|pin| pin.username.is_none())
+        }))
+    }
+}
+
+// --- the cached log --------------------------------------------------------------
+
+/// What a vault database holds of the trust state (`None`/empty before the
+/// first verified open).
+#[derive(Debug, Default)]
+pub(crate) struct StoredTrust {
+    /// The grant as the server last gave it (`None` for a slice 2 cache,
+    /// which held the bare sealed vault key).
+    pub grant: Option<Grant>,
+    /// The verified log, entries `0..=head`.
+    pub log: Vec<LogEntry>,
+    pub checkpoint: Option<Checkpoint>,
+}
+
+impl StoredTrust {
+    /// The log entries, if they are a gap-free log from the genesis.
+    fn contiguous_log(&self) -> &[LogEntry] {
+        let ok = self
+            .log
+            .iter()
+            .enumerate()
+            .all(|(i, e)| e.seq() == i as u64);
+        if ok {
+            &self.log
+        } else {
+            &[]
+        }
+    }
+}
+
+/// A verified grant and log, to be cached.
+#[derive(Debug, Clone)]
+pub(crate) struct TrustCache {
+    pub grant: Grant,
+    pub log: Vec<LogEntry>,
+}
+
+pub(crate) fn encode_log(entries: &[LogEntry]) -> Vec<u8> {
+    let mut out = Vec::new();
+    for entry in entries {
+        let bytes = entry.to_bytes();
+        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
+        out.extend_from_slice(bytes);
+    }
+    out
+}
+
+pub(crate) fn decode_log(mut bytes: &[u8]) -> Option<Vec<LogEntry>> {
+    let mut out = Vec::new();
+    while !bytes.is_empty() {
+        let len = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
+        let body = bytes.get(4..4 + len)?;
+        out.push(LogEntry::from_bytes(body).ok()?);
+        bytes = &bytes[4 + len..];
+    }
+    Some(out)
+}
+
+pub(crate) fn encode_checkpoint(cp: &Checkpoint) -> Vec<u8> {
+    let mut out = cp.seq.to_be_bytes().to_vec();
+    out.extend_from_slice(&cp.hash);
+    out
+}
+
+pub(crate) fn decode_checkpoint(bytes: &[u8]) -> Option<Checkpoint> {
+    if bytes.len() != 40 {
+        return None;
+    }
+    Some(Checkpoint {
+        seq: u64::from_be_bytes(bytes[..8].try_into().ok()?),
+        hash: bytes[8..].try_into().ok()?,
+    })
+}
+
+pub(crate) fn head_of(log: &[LogEntry]) -> Option<Checkpoint> {
+    log.last().map(|e| Checkpoint {
+        seq: e.seq(),
+        hash: e.hash(),
+    })
+}
+
+// --- verification ----------------------------------------------------------------
+
+/// A log and grant that passed every check. `state`, `role` and `scope` are
+/// read by the members and access calls that build on this (tests only today).
+#[cfg_attr(not(test), allow(dead_code))]
+pub(crate) struct Verified {
+    pub state: LogState,
+    /// What the grant opens: the VK, and by the member's scope in the log the
+    /// CAK or the CKs, plus the Personal Key, derived on this device from the
+    /// key pair (a server never supplies it).
+    pub keys: VaultKeys,
+    pub role: Role,
+    pub scope: Scope,
+}
+
+fn log_error(e: LogError) -> HaloError {
+    match e {
+        LogError::UnsupportedVersion => HaloError::new(
+            ErrorKind::UpdateRequired,
+            "Update Halo to open this vault.",
+            false,
+        ),
+        _ => HaloError::log_mismatch(),
+    }
+}
+
+/// The newest keys each user has in the log, and everyone who signed.
+fn keys_in_log(entries: &[LogEntry]) -> (BTreeMap<Uuid, PublicKeys>, BTreeSet<Uuid>) {
+    let mut keys = BTreeMap::new();
+    let mut signers = BTreeSet::new();
+    for entry in entries {
+        signers.insert(entry.signer());
+        match entry.body() {
+            EntryBody::Genesis {
+                creator, keys: k, ..
+            } => {
+                keys.insert(*creator, *k);
+            }
+            EntryBody::Add { user, keys: k, .. } => {
+                keys.insert(*user, *k);
+            }
+            _ => {}
+        }
+    }
+    (keys, signers)
+}
+
+/// Whose vault is being opened, and where their pins are.
+#[derive(Clone, Copy)]
+pub(crate) struct Who<'a> {
+    pub vault: Uuid,
+    pub user: Uuid,
+    pub me: &'a UserKeyPair,
+    pub pins: &'a PinStore,
+}
+
+/// Every check of an open, offline: replay, checkpoint, pins, grant.
+/// `names` are usernames to store with new pins.
+pub(crate) fn verify(
+    who: &Who<'_>,
+    entries: &[LogEntry],
+    checkpoint: Option<Checkpoint>,
+    grant: &Grant,
+    names: &HashMap<Uuid, String>,
+) -> Result<Verified, HaloError> {
+    let Who {
+        vault,
+        user,
+        me,
+        pins,
+    } = *who;
+    let state = replay(vault, entries).map_err(log_error)?;
+    if let Some(cp) = checkpoint {
+        check_checkpoint(entries, cp).map_err(|_| HaloError::log_mismatch())?;
+    }
+
+    let (seen, signers) = keys_in_log(entries);
+    let checks = pins.peek(&seen)?;
+    let blocking = checks
+        .iter()
+        .find(|(u, c)| **c == PinCheck::Changed && signers.contains(u))
+        .map(|(u, _)| *u);
+    if let Some(changed) = blocking {
+        // The warning is kept (those users already have a pin); nobody is
+        // pinned from a log that isn't accepted.
+        let known: BTreeMap<Uuid, PublicKeys> = checks
+            .iter()
+            .filter(|(_, c)| **c == PinCheck::Changed)
+            .map(|(u, _)| (*u, seen[u]))
+            .collect();
+        pins.observe_all(&known, names)?;
+        let name = pins
+            .get(changed)?
+            .and_then(|p| p.username)
+            .or_else(|| names.get(&changed).cloned())
+            .unwrap_or_else(|| format!("A member ({changed})"));
+        return Err(HaloError::key_changed(&name));
+    }
+
+    let member = state.member(user).ok_or_else(HaloError::log_mismatch)?;
+    let mine = me.public();
+    if member.keys.x25519 != mine.x25519 || member.keys.ed25519 != mine.ed25519 {
+        // The log lists this user under other keys than the key pair on hand.
+        return Err(HaloError::new(
+            ErrorKind::WrongVaultKey,
+            "Your server key doesn't open this vault.",
+            false,
+        ));
+    }
+    let keys = open_grant(vault, user, me, &state, member, grant)?;
+    // Everything checked out: only now are the log's members pinned (first
+    // sight) or compared and flagged (a non-signer whose key changed).
+    pins.observe_all(&seen, names)?;
+    Ok(Verified {
+        role: member.role,
+        scope: member.scope.clone(),
+        keys,
+        state,
+    })
+}
+
+/// Opens `grant` and accepts each key only if it matches the log's commitment.
+fn open_grant(
+    vault: Uuid,
+    user: Uuid,
+    me: &UserKeyPair,
+    state: &LogState,
+    member: &halo_vault_log::Member,
+    grant: &Grant,
+) -> Result<VaultKeys, HaloError> {
+    if grant.key_id != state.key_id {
+        return Err(HaloError::keys_mismatch());
+    }
+    let vk = open_vault_key(me, vault, user, grant.wrapped_vk.as_bytes()).map_err(|_| {
+        HaloError::new(
+            ErrorKind::WrongVaultKey,
+            "Your server key doesn't open this vault.",
+            false,
+        )
+    })?;
+    if commit_vault_key(&vk, vault, state.key_id) != state.vk_commit {
+        return Err(HaloError::keys_mismatch());
+    }
+    let mut keys = VaultKeys::new(vk, state.key_id);
+
+    match &member.scope {
+        Scope::All => {
+            let cak = if state.cak_key_id == CAK_DERIVED_KEY_ID {
+                derive_cak(&keys.vk, vault)
+            } else {
+                if grant.cak_key_id != state.cak_key_id {
+                    return Err(HaloError::keys_mismatch());
+                }
+                let sealed = grant
+                    .wrapped_cak
+                    .as_ref()
+                    .ok_or_else(HaloError::keys_mismatch)?;
+                open_cak(me, vault, user, sealed.as_bytes())
+                    .map_err(|_| HaloError::keys_mismatch())?
+            };
+            if commit_cak(&cak, vault, state.cak_key_id) != state.cak_commit {
+                return Err(HaloError::keys_mismatch());
+            }
+            keys = keys.with_cak(state.cak_key_id, cak);
+        }
+        Scope::Selected(ids) => {
+            // Exactly the chosen credentials' keys, each as committed.
+            if grant.wrapped_cks.len() != ids.len() {
+                return Err(HaloError::keys_mismatch());
+            }
+            let mut cks = HashMap::new();
+            for id in ids {
+                let sealed = grant
+                    .wrapped_cks
+                    .iter()
+                    .find(|s| s.credential_id == *id)
+                    .ok_or_else(HaloError::keys_mismatch)?;
+                let ck = open_credential_key(me, vault, user, *id, sealed.sealed.as_bytes())
+                    .map_err(|_| HaloError::keys_mismatch())?;
+                let committed = member
+                    .ck_commits
+                    .iter()
+                    .find(|c| c.credential_id == *id)
+                    .ok_or_else(HaloError::keys_mismatch)?;
+                if commit_credential_key(&ck, vault, *id) != committed.commitment {
+                    return Err(HaloError::keys_mismatch());
+                }
+                cks.insert(*id, ck);
+            }
+            keys = keys.with_cks(cks);
+        }
+        Scope::None => {}
+    }
+
+    // The Personal Key is derived here, from this member's own key pair.
+    Ok(keys.with_pk(me.personal_key(vault, user)))
+}
+
+/// True for the failures that must refuse a vault rather than fall back to
+/// what this device cached (a network or sign-in problem does fall back).
+pub(crate) fn refuses_vault(e: &HaloError) -> bool {
+    matches!(
+        e.kind(),
+        ErrorKind::KeyChanged
+            | ErrorKind::MemberLogMismatch
+            | ErrorKind::KeysMismatch
+            | ErrorKind::WrongVaultKey
+            | ErrorKind::Corrupt
+            | ErrorKind::UpdateRequired
+    )
+}
+
+// --- a new vault -----------------------------------------------------------------
+
+/// What creating a server vault sends and caches.
+pub(crate) struct NewServerVault {
+    pub request: CreateVaultRequest,
+    /// The creator's grant and the one-entry log, as the server will serve them.
+    pub cache: TrustCache,
+}
+
+/// A new server vault: a genesis signed by `me` committing to `vk` (key 1) and
+/// the random `cak` (CAK key 2), and both keys sealed to the creator.
+pub(crate) fn new_server_vault(
+    me: &UserKeyPair,
+    user: Uuid,
+    vault: Uuid,
+    vk: &VaultKey,
+    cak: &VaultKey,
+) -> Result<NewServerVault, HaloError> {
+    let public = me.public();
+    let wrapped_vk = seal_vault_key(&public, vault, user, vk).map_err(HaloError::from_vault)?;
+    let wrapped_cak = seal_cak(&public, vault, user, cak).map_err(HaloError::from_vault)?;
+    let genesis = sign_genesis(
+        me,
+        vault,
+        user,
+        commit_vault_key(vk, vault, FIRST_KEY_ID),
+        NEW_CAK_KEY_ID,
+        commit_cak(cak, vault, NEW_CAK_KEY_ID),
+    )?;
+    let grant = Grant {
+        role: WireRole::Manager,
+        scope: WireScope::All,
+        key_id: FIRST_KEY_ID,
+        cak_key_id: NEW_CAK_KEY_ID,
+        wrapped_vk: Blob(wrapped_vk.clone()),
+        wrapped_cak: Some(Blob(wrapped_cak.clone())),
+        wrapped_cks: Vec::new(),
+    };
+    Ok(NewServerVault {
+        request: CreateVaultRequest {
+            id: vault,
+            genesis: Blob(genesis.to_bytes().to_vec()),
+            wrapped_vk: Blob(wrapped_vk),
+            wrapped_cak: Blob(wrapped_cak),
+        },
+        cache: TrustCache {
+            grant,
+            log: vec![genesis],
+        },
+    })
+}
+
+fn sign_genesis(
+    me: &UserKeyPair,
+    vault: Uuid,
+    user: Uuid,
+    vk_commit: [u8; 32],
+    cak_key_id: u32,
+    cak_commit: [u8; 32],
+) -> Result<LogEntry, HaloError> {
+    let public = me.public();
+    let unsigned = genesis_entry(
+        vault,
+        now_secs(),
+        user,
+        PublicKeys {
+            x25519: public.x25519,
+            ed25519: public.ed25519,
+        },
+        FIRST_KEY_ID,
+        vk_commit,
+        cak_key_id,
+        cak_commit,
+    );
+    let sign_failed = |e: LogError| {
+        HaloError::invalid(&format!("Couldn't build the vault's membership log: {e}"))
+    };
+    let message = unsigned.signing_message().map_err(sign_failed)?;
+    unsigned.into_signed(me.sign(&message)).map_err(sign_failed)
+}
+
+// --- fetching ----------------------------------------------------------------------
+
+/// A fetched, verified vault, ready to cache and open.
+pub(crate) struct Fetched {
+    pub verified: Verified,
+    pub cache: TrustCache,
+}
+
+fn decode_entries(blobs: Vec<Blob>) -> Result<Vec<LogEntry>, HaloError> {
+    blobs
+        .into_iter()
+        .map(|b| LogEntry::from_bytes(b.as_bytes()).map_err(log_error))
+        .collect()
+}
+
+impl ServerAccount {
+    pub(crate) fn pins(&self) -> Result<PinStore, HaloError> {
+        Ok(PinStore::new(self.registry()?.root(), &self.account_id()))
+    }
+
+    pub(crate) fn vault_summary(&self, vault: Uuid) -> Result<VaultSummary, HaloError> {
+        self.call(|api, access| async move { api.vaults(&access).await })?
+            .vaults
+            .into_iter()
+            .find(|v| v.id == vault)
+            .ok_or_else(HaloError::not_found)
+    }
+
+    /// The server's log merged with `stored`'s verified one. Asks from the
+    /// last verified entry itself, which the server must still serve
+    /// unchanged: a missing or different entry is a rollback or a fork.
+    fn fetch_log(&self, vault: Uuid, stored: &StoredTrust) -> Result<Vec<LogEntry>, HaloError> {
+        let base = stored.contiguous_log();
+        let after = base.last().and_then(|e| e.seq().checked_sub(1));
+        let reply = self.call(|api, access| async move { api.log(&access, vault, after).await })?;
+        let fetched = decode_entries(reply.entries)?;
+        let Some(last) = base.last() else {
+            return Ok(fetched);
+        };
+        match fetched.first() {
+            Some(first) if first.seq() == last.seq() && first.hash() == last.hash() => {
+                let mut merged = base[..base.len() - 1].to_vec();
+                merged.extend(fetched);
+                Ok(merged)
+            }
+            _ => Err(HaloError::log_mismatch()),
+        }
+    }
+
+    /// Usernames for users the pins don't name yet (best effort).
+    fn member_names(
+        &self,
+        vault: Uuid,
+        entries: &[LogEntry],
+        pins: &PinStore,
+    ) -> HashMap<Uuid, String> {
+        let (seen, _) = keys_in_log(entries);
+        let users: BTreeSet<Uuid> = seen.keys().copied().collect();
+        if !pins.lacks_names(&users).unwrap_or(false) {
+            return HashMap::new();
+        }
+        self.call(|api, access| async move { api.members(&access, vault).await })
+            .map(|m| {
+                m.members
+                    .into_iter()
+                    .filter(|m| !m.username.is_empty())
+                    .map(|m| (m.user_id, m.username))
+                    .collect()
+            })
+            .unwrap_or_default()
+    }
+
+    /// Legacy vault (§6.2): the owner signs and posts the genesis for the VK
+    /// the server hands out (checked against the vault's own data first) and
+    /// the derived CAK. Returns the log, which is another device's genesis on
+    /// a `log_conflict`.
+    pub(crate) fn start_log(
+        &self,
+        vault: Uuid,
+        summary: &VaultSummary,
+        core: Option<&HaloCore>,
+        me: &UserKeyPair,
+    ) -> Result<Vec<LogEntry>, HaloError> {
+        let user = self.user_id();
+        if summary.owner_id != user {
+            return Err(HaloError::new(
+                ErrorKind::Invalid,
+                "This vault's member list isn't set up yet. Ask its owner to open it once.",
+                true,
+            ));
+        }
+        let grant = &summary.grant;
+        let wrong_key = || {
+            HaloError::new(
+                ErrorKind::WrongVaultKey,
+                "Your server key doesn't open this vault.",
+                false,
+            )
+        };
+        let vk = open_vault_key(me, vault, user, grant.wrapped_vk.as_bytes())
+            .map_err(|_| wrong_key())?;
+        // Nothing signed vouches for this key yet: only a device that already
+        // has the vault can check it against the vault's own data. A device
+        // that is attaching can't, and the first page of records proves
+        // nothing (a server can filter it or leave it empty), so it never
+        // signs a genesis for a key only the server vouched for.
+        let Some(core) = core else {
+            return Err(HaloError::new(
+                ErrorKind::Invalid,
+                "Open this vault once on a device that already has it, then try again.",
+                true,
+            ));
+        };
+        core.verify_vault_key(&vk).map_err(|_| wrong_key())?;
+        if grant.key_id != FIRST_KEY_ID {
+            return Err(HaloError::keys_mismatch());
+        }
+        let derived = derive_cak(&vk, vault);
+        let genesis = sign_genesis(
+            me,
+            vault,
+            user,
+            commit_vault_key(&vk, vault, FIRST_KEY_ID),
+            CAK_DERIVED_KEY_ID,
+            commit_cak(&derived, vault, CAK_DERIVED_KEY_ID),
+        )?;
+        let request = AppendLogRequest {
+            entry: Blob(genesis.to_bytes().to_vec()),
+            grant: None,
+        };
+        let posted = self.call_raw(|api, access| {
+            let request = request.clone();
+            async move { api.append_log(&access, vault, &request).await }
+        })?;
+        match posted {
+            Ok(_) => Ok(vec![genesis]),
+            Err(e) if e.code() == Some(ErrorCode::LogConflict) => {
+                let reply =
+                    self.call(|api, access| async move { api.log(&access, vault, None).await })?;
+                let entries = decode_entries(reply.entries)?;
+                if entries.is_empty() {
+                    return Err(HaloError::unexpected(
+                        "The server's member list for this vault is changing. Try again.",
+                    ));
+                }
+                Ok(entries)
+            }
+            Err(e) => Err(from_client(e, &self.host())),
+        }
+    }
+
+    /// Fetches the vault's grant and log, verifies them against `stored`
+    /// (the checkpoint and the cached log) and the pins, and returns what to
+    /// cache. Posts the genesis of a legacy vault we own. `core` is the vault
+    /// when it exists on this device. Nothing is written to the vault here.
+    pub(crate) fn fetch_trust(
+        &self,
+        vault: Uuid,
+        stored: &StoredTrust,
+        core: Option<&HaloCore>,
+        me: &UserKeyPair,
+    ) -> Result<Fetched, HaloError> {
+        let user = self.user_id();
+        let pins = self.pins()?;
+        let mut mismatch = None;
+        // The log and the grant are read in two requests; a rotation between
+        // them shows as a key id mismatch, which a second read settles.
+        for _ in 0..2 {
+            let summary = self.vault_summary(vault)?;
+            let mut entries = self.fetch_log(vault, stored)?;
+            if entries.is_empty() {
+                entries = self.start_log(vault, &summary, core, me)?;
+            }
+            let names = self.member_names(vault, &entries, &pins);
+            let who = Who {
+                vault,
+                user,
+                me,
+                pins: &pins,
+            };
+            match verify(&who, &entries, stored.checkpoint, &summary.grant, &names) {
+                Ok(verified) => {
+                    return Ok(Fetched {
+                        verified,
+                        cache: TrustCache {
+                            grant: summary.grant,
+                            log: entries,
+                        },
+                    })
+                }
+                Err(e) if e.kind() == ErrorKind::KeysMismatch => mismatch = Some(e),
+                Err(e) => return Err(e),
+            }
+        }
+        Err(mismatch.unwrap_or_else(HaloError::keys_mismatch))
+    }
+}
+
+/// A creator's keys and cache for a vault, for tests that need a server
+/// vault without a server.
+#[cfg(test)]
+pub(crate) fn test_vault(me: &UserKeyPair, user: Uuid, vault: Uuid) -> (VaultKeys, TrustCache) {
+    let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
+    let new = new_server_vault(me, user, vault, &vk, &cak).unwrap();
+    (
+        VaultKeys::new(vk, FIRST_KEY_ID).with_cak(NEW_CAK_KEY_ID, cak),
+        new.cache,
+    )
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn keys(n: u8) -> PublicKeys {
+        PublicKeys {
+            x25519: [n; 32],
+            ed25519: [n + 1; 32],
+        }
+    }
+
+    #[test]
+    fn pins_are_made_on_first_sight_and_a_mismatch_is_kept() {
+        let dir = tempfile::tempdir().unwrap();
+        let store = PinStore::new(dir.path(), "acct");
+        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
+        let seen = BTreeMap::from([(a, keys(1)), (b, keys(3))]);
+        let names = HashMap::from([(a, "ada".to_owned())]);
+        let first = store.observe_all(&seen, &names).unwrap();
+        assert_eq!(first[&a], PinCheck::New);
+        assert_eq!(
+            store.get(a).unwrap().unwrap().username.as_deref(),
+            Some("ada")
+        );
+        assert!(!store.get(a).unwrap().unwrap().verified);
+        assert_eq!(store.get(b).unwrap().unwrap().username, None);
+        // Same keys: a match, and a name arrives later.
+        let names = HashMap::from([(b, "bea".to_owned())]);
+        let again = store.observe_all(&seen, &names).unwrap();
+        assert_eq!(again[&a], PinCheck::Match);
+        assert_eq!(
+            store.get(b).unwrap().unwrap().username.as_deref(),
+            Some("bea")
+        );
+        // Other keys: changed, stored, pin kept; the pinned keys clear it.
+        let other = BTreeMap::from([(a, keys(9))]);
+        assert_eq!(
+            store.observe_all(&other, &HashMap::new()).unwrap()[&a],
+            PinCheck::Changed
+        );
+        let pin = store.get(a).unwrap().unwrap();
+        assert_eq!(pin.x25519.as_bytes(), &[1; 32]);
+        assert_eq!(pin.changed, Some(PinKeys::of(&keys(9))));
+        assert_eq!(
+            store.observe_all(&seen, &HashMap::new()).unwrap()[&a],
+            PinCheck::Match
+        );
+        assert_eq!(store.get(a).unwrap().unwrap().changed, None);
+        // Pins are per account and the file is readable JSON.
+        let other_account = PinStore::new(dir.path(), "other");
+        assert_eq!(other_account.get(a).unwrap(), None);
+        let text = fs::read_to_string(dir.path().join(PINS_FILE)).unwrap();
+        assert!(text.contains("\"version\": 1") && text.contains("\"acct\""));
+        assert!(!dir.path().join("pins.json.tmp").exists());
+    }
+
+    #[test]
+    fn a_damaged_pins_file_is_refused_not_ignored() {
+        let dir = tempfile::tempdir().unwrap();
+        fs::write(dir.path().join(PINS_FILE), b"{ nope").unwrap();
+        let store = PinStore::new(dir.path(), "acct");
+        let err = store.get(Uuid::new_v4()).unwrap_err();
+        assert_eq!(err.kind(), ErrorKind::Corrupt);
+        fs::write(dir.path().join(PINS_FILE), br#"{"version": 9}"#).unwrap();
+        assert_eq!(
+            store.get(Uuid::new_v4()).unwrap_err().kind(),
+            ErrorKind::Corrupt
+        );
+    }
+
+    #[test]
+    fn the_cached_log_and_checkpoint_round_trip() {
+        let me = UserKeyPair::generate();
+        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let new = new_server_vault(
+            &me,
+            user,
+            vault,
+            &VaultKey::generate(),
+            &VaultKey::generate(),
+        )
+        .unwrap();
+        let bytes = encode_log(&new.cache.log);
+        let back = decode_log(&bytes).unwrap();
+        assert_eq!(back, new.cache.log);
+        assert!(decode_log(&bytes[..bytes.len() - 1]).is_none());
+        assert!(decode_log(&[0, 0]).is_none());
+        let cp = head_of(&back).unwrap();
+        assert_eq!(decode_checkpoint(&encode_checkpoint(&cp)), Some(cp));
+        assert_eq!(decode_checkpoint(&[1, 2, 3]), None);
+    }
+
+    /// The creator's own grant verifies, and each check has its error.
+    #[test]
+    fn verify_opens_the_creators_grant_and_refuses_each_kind_of_lie() {
+        let dir = tempfile::tempdir().unwrap();
+        let pins = PinStore::new(dir.path(), "acct");
+        let me = UserKeyPair::generate();
+        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
+        let new = new_server_vault(&me, user, vault, &vk, &cak).unwrap();
+        let names = HashMap::new();
+        let who = Who {
+            vault,
+            user,
+            me: &me,
+            pins: &pins,
+        };
+        let run =
+            |grant: &Grant, cp: Option<Checkpoint>| verify(&who, &new.cache.log, cp, grant, &names);
+        let ok = run(&new.cache.grant, None).unwrap();
+        assert_eq!(
+            (ok.state.key_id, ok.state.cak_key_id, ok.state.head_seq),
+            (1, 2, 0)
+        );
+        assert_eq!(ok.keys.vk.as_bytes(), vk.as_bytes());
+        assert_eq!(ok.keys.cak.as_ref().unwrap().0, 2);
+        assert_eq!(ok.keys.cak.as_ref().unwrap().1.as_bytes(), cak.as_bytes());
+        assert_eq!((ok.role, ok.scope), (Role::Manager, Scope::All));
+        // The Personal Key is derived from the key pair, not read from the grant.
+        let derived = me.personal_key(vault, user);
+        assert_eq!(ok.keys.pk.as_ref().unwrap().as_bytes(), derived.as_bytes());
+        // A grant of the old format, carrying a sealed Personal Key of the
+        // server's choosing, parses with the field ignored.
+        let mut old = serde_json::to_value(&new.cache.grant).unwrap();
+        old["wrapped_pk"] = serde_json::json!("BA");
+        let old: Grant = serde_json::from_value(old).unwrap();
+        let ok = run(&old, None).unwrap();
+        assert_eq!(ok.keys.pk.as_ref().unwrap().as_bytes(), derived.as_bytes());
+
+        // A VK of the server's choosing, sealed correctly to the user.
+        let mut swapped = new.cache.grant.clone();
+        swapped.wrapped_vk =
+            Blob(seal_vault_key(&me.public(), vault, user, &VaultKey::generate()).unwrap());
+        assert_eq!(
+            run(&swapped, None).err().unwrap().kind(),
+            ErrorKind::KeysMismatch
+        );
+        // Likewise the CAK, a missing CAK, and the wrong key generation.
+        let mut swapped = new.cache.grant.clone();
+        swapped.wrapped_cak = Some(Blob(
+            seal_cak(&me.public(), vault, user, &VaultKey::generate()).unwrap(),
+        ));
+        assert_eq!(
+            run(&swapped, None).err().unwrap().kind(),
+            ErrorKind::KeysMismatch
+        );
+        let mut missing = new.cache.grant.clone();
+        missing.wrapped_cak = None;
+        assert_eq!(
+            run(&missing, None).err().unwrap().kind(),
+            ErrorKind::KeysMismatch
+        );
+        let mut stale = new.cache.grant.clone();
+        stale.key_id = 2;
+        assert_eq!(
+            run(&stale, None).err().unwrap().kind(),
+            ErrorKind::KeysMismatch
+        );
+        // A grant sealed to someone else doesn't open at all.
+        let mut foreign = new.cache.grant.clone();
+        foreign.wrapped_vk =
+            Blob(seal_vault_key(&UserKeyPair::generate().public(), vault, user, &vk).unwrap());
+        assert_eq!(
+            run(&foreign, None).err().unwrap().kind(),
+            ErrorKind::WrongVaultKey
+        );
+
+        // Rollback and fork against a checkpoint.
+        let head = head_of(&new.cache.log).unwrap();
+        assert!(run(&new.cache.grant, Some(head)).is_ok());
+        let ahead = Checkpoint {
+            seq: 4,
+            hash: [7; 32],
+        };
+        assert_eq!(
+            run(&new.cache.grant, Some(ahead)).err().unwrap().kind(),
+            ErrorKind::MemberLogMismatch
+        );
+        let forked = Checkpoint {
+            seq: 0,
+            hash: [7; 32],
+        };
+        assert_eq!(
+            run(&new.cache.grant, Some(forked)).err().unwrap().kind(),
+            ErrorKind::MemberLogMismatch
+        );
+        // Someone else's key pair isn't this log's member.
+        let stranger = UserKeyPair::generate();
+        let other = Who {
+            me: &stranger,
+            ..who
+        };
+        assert_eq!(
+            verify(&other, &new.cache.log, None, &new.cache.grant, &names)
+                .err()
+                .unwrap()
+                .kind(),
+            ErrorKind::WrongVaultKey
+        );
+        // An empty or foreign log.
+        assert_eq!(
+            verify(&who, &[], None, &new.cache.grant, &names)
+                .err()
+                .unwrap()
+                .kind(),
+            ErrorKind::MemberLogMismatch
+        );
+        let elsewhere = Who {
+            vault: Uuid::new_v4(),
+            ..who
+        };
+        assert_eq!(
+            verify(&elsewhere, &new.cache.log, None, &new.cache.grant, &names)
+                .err()
+                .unwrap()
+                .kind(),
+            ErrorKind::MemberLogMismatch
+        );
+    }
+
+    /// Nobody is pinned from a log that fails a check: a first-sight log
+    /// whose commitments don't match the grant leaves `pins.json` alone.
+    #[test]
+    fn a_log_that_fails_verification_pins_nobody() {
+        let dir = tempfile::tempdir().unwrap();
+        let pins = PinStore::new(dir.path(), "acct");
+        let me = UserKeyPair::generate();
+        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let new = new_server_vault(
+            &me,
+            user,
+            vault,
+            &VaultKey::generate(),
+            &VaultKey::generate(),
+        )
+        .unwrap();
+        let who = Who {
+            vault,
+            user,
+            me: &me,
+            pins: &pins,
+        };
+        let names = HashMap::from([(user, "ada".to_owned())]);
+        // A VK the log doesn't commit to, sealed correctly.
+        let mut bogus = new.cache.grant.clone();
+        bogus.wrapped_vk =
+            Blob(seal_vault_key(&me.public(), vault, user, &VaultKey::generate()).unwrap());
+        let err = verify(&who, &new.cache.log, None, &bogus, &names)
+            .err()
+            .unwrap();
+        assert_eq!(err.kind(), ErrorKind::KeysMismatch);
+        assert_eq!(pins.get(user).unwrap(), None);
+        assert!(!dir.path().join(PINS_FILE).exists(), "nothing was written");
+        // Other failures after the pin check used to pin too.
+        let stranger = UserKeyPair::generate();
+        let other = Who {
+            me: &stranger,
+            ..who
+        };
+        assert!(verify(&other, &new.cache.log, None, &new.cache.grant, &names).is_err());
+        assert!(!dir.path().join(PINS_FILE).exists());
+        // The good grant pins.
+        verify(&who, &new.cache.log, None, &new.cache.grant, &names).unwrap();
+        assert!(pins.get(user).unwrap().is_some());
+    }
+
+    #[test]
+    fn a_changed_key_of_a_signer_closes_the_vault_naming_them() {
+        let dir = tempfile::tempdir().unwrap();
+        let pins = PinStore::new(dir.path(), "acct");
+        let me = UserKeyPair::generate();
+        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let new = new_server_vault(
+            &me,
+            user,
+            vault,
+            &VaultKey::generate(),
+            &VaultKey::generate(),
+        )
+        .unwrap();
+        // This device pinned someone else's keys for that user id, named "ada".
+        pins.observe_all(
+            &BTreeMap::from([(user, keys(5))]),
+            &HashMap::from([(user, "ada".to_owned())]),
+        )
+        .unwrap();
+        let who = Who {
+            vault,
+            user,
+            me: &me,
+            pins: &pins,
+        };
+        let err = verify(
+            &who,
+            &new.cache.log,
+            None,
+            &new.cache.grant,
+            &HashMap::new(),
+        )
+        .err()
+        .unwrap();
+        assert_eq!(err.kind(), ErrorKind::KeyChanged);
+        assert!(err.to_string().contains("ada"), "{err}");
+        // The warning is stored.
+        assert!(pins.get(user).unwrap().unwrap().changed.is_some());
+    }
+}
diff --git a/crates/ffi/src/server_trust_tests.rs b/crates/ffi/src/server_trust_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..7f22309079d153cd3b5806e63901bb83337f1877
--- /dev/null
+++ b/crates/ffi/src/server_trust_tests.rs
@@ -0,0 +1,821 @@
+//! The trust checks end to end, against the in-process server: a vault's
+//! signed member list, pins and commitments (shared-vault spec §3, §4.4,
+//! §4.5, §6.2). Each failure is a distinct error kind and leaves the vault
+//! closed.
+
+use std::sync::Arc;
+
+use halo_core_store::VaultKeys;
+use halo_core_vault::{derive_cak, seal_cak, seal_vault_key, VaultKey};
+use halo_server_api::Blob;
+use halo_vault_log::Checkpoint;
+use uuid::Uuid;
+
+use crate::server_testing::{eventually, Device, Harness};
+use crate::server_trust::{
+    encode_checkpoint, head_of, test_vault, PinStore, META_SERVER_CHECKPOINT, META_SERVER_LOG,
+};
+use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
+use crate::sync_e2e::{fetch, send, Server as CloudZone};
+use crate::{
+    CredentialInput, ErrorKind, HaloCore, HaloError, SecretInput, ServerAccount, SyncEngine,
+    VaultState,
+};
+
+fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
+    r.err().expect("expected an error").kind()
+}
+
+fn add_credential(core: &HaloCore, name: &str) {
+    core.create_credential(CredentialInput {
+        name: name.into(),
+        username: "root".into(),
+        domain: None,
+        secret: SecretInput::Password {
+            password: "hunter2".into(),
+        },
+    })
+    .unwrap();
+}
+
+fn credential_names(core: &HaloCore) -> Vec<String> {
+    core.credentials()
+        .unwrap()
+        .into_iter()
+        .map(|c| c.name)
+        .collect()
+}
+
+/// The CAK generation the unlocked vault's repository holds.
+/// The Personal Key the unlocked vault holds.
+fn pk_of(core: &HaloCore) -> Option<Vec<u8>> {
+    core.with_unlocked(|repo, _, _, _| Ok(repo.keys().pk.as_ref().map(|pk| pk.as_bytes().to_vec())))
+        .unwrap()
+}
+
+fn cak_id(core: &HaloCore) -> Option<u32> {
+    core.with_unlocked(|repo, _, _, _| Ok(repo.keys().cak.as_ref().map(|(id, _)| *id)))
+        .unwrap()
+}
+
+/// Runs `f` on the server's database, as a hostile or broken server would.
+fn tamper(
+    h: &Harness,
+    f: impl FnOnce(&rusqlite::Connection) -> Result<(), halo_server::StoreError> + Send + 'static,
+) {
+    h.admin(
+        h.server
+            .state
+            .db()
+            .run(move |conn| -> Result<(), halo_server::StoreError> { f(conn) }),
+    )
+    .unwrap();
+}
+
+fn sql_err(e: rusqlite::Error) -> halo_server::StoreError {
+    halo_server::StoreError::from(e)
+}
+
+struct Two {
+    h: Harness,
+    mac: Device,
+    phone: Device,
+    a: Arc<ServerAccount>,
+    b: Arc<ServerAccount>,
+}
+
+/// One user on two devices, both with the key pair unlocked.
+fn two_devices() -> Two {
+    let h = Harness::new();
+    let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+    let a = h.sign_in(&mac).account;
+    a.setup_key_pair("pw".into()).unwrap();
+    let b = h.sign_in(&phone).account;
+    b.unlock_key_pair("pw".into()).unwrap();
+    Two {
+        h,
+        mac,
+        phone,
+        a,
+        b,
+    }
+}
+
+/// A slice 2 vault: a grant and no log.
+fn create_legacy_vault(h: &Harness, vault: Uuid, owner: Uuid, wrapped_vk: Vec<u8>) {
+    h.admin(
+        h.server
+            .state
+            .db()
+            .run(move |conn| -> Result<(), halo_server::StoreError> {
+                let tx = conn.transaction().map_err(sql_err)?;
+                halo_server::store::create_vault(&tx, vault, owner, &wrapped_vk, 1_700_000_000)?;
+                tx.commit().map_err(sql_err)?;
+                Ok(())
+            }),
+    )
+    .unwrap();
+}
+
+fn sealed_vk_for(a: &ServerAccount, vault: Uuid, vk: &VaultKey) -> Vec<u8> {
+    let public = a.keys_copy().unwrap().public();
+    seal_vault_key(&public, vault, a.user_id(), vk).unwrap()
+}
+
+#[test]
+fn a_new_vault_is_signed_attached_unlocked_and_unlocked_offline() {
+    let Two {
+        h,
+        mac,
+        phone,
+        a,
+        b,
+    } = two_devices();
+    let entry = a.create_vault("Team".into()).unwrap();
+    let core_a = mac.registry.core(entry.id.clone()).unwrap();
+    // The vault's own repository uses the random CAK from the start.
+    assert_eq!(cak_id(&core_a), Some(2));
+    add_credential(&core_a, "root login");
+
+    // The signed genesis and the grant are cached next to each other; the
+    // creator's key is pinned, unverified.
+    let stored = core_a.stored_trust().unwrap();
+    assert_eq!(stored.log.len(), 1);
+    assert_eq!(stored.checkpoint, head_of(&stored.log));
+    let grant = stored.grant.unwrap();
+    assert_eq!((grant.key_id, grant.cak_key_id), (1, 2));
+    let pin = a.pins().unwrap().get(a.user_id()).unwrap().unwrap();
+    assert!(!pin.verified && pin.first_seen > 0);
+    assert!(mac.dir.path().join("pins.json").exists());
+
+    // A second device verifies the log and reads the credential, framed under that CAK.
+    let attached = b.attach_vault(entry.id.clone()).unwrap();
+    let core_b = phone.registry.core(attached.id.clone()).unwrap();
+    assert_eq!(cak_id(&core_b), Some(2));
+    // Both devices derive the same Personal Key from the user's key pair; no
+    // grant carries it.
+    let vault_id = core_a.header_vault_id().unwrap();
+    let derived = a.keys_copy().unwrap().personal_key(vault_id, a.user_id());
+    assert_eq!(
+        pk_of(&core_a).as_deref(),
+        Some(derived.as_bytes().as_slice())
+    );
+    assert_eq!(pk_of(&core_b), pk_of(&core_a));
+    eventually("the phone pulled", || {
+        credential_names(&core_b) == ["root login"]
+    });
+    assert_eq!(core_b.status().unwrap().unreadable, 0);
+    assert_eq!(
+        core_b.stored_trust().unwrap().log,
+        core_a.stored_trust().unwrap().log
+    );
+
+    // Unlock again online, then offline from the cache (the server is gone).
+    core_b.lock();
+    b.unlock_vault(attached.id.clone()).unwrap();
+    assert_eq!(credential_names(&core_b), ["root login"]);
+    core_b.lock();
+    let crate::server_testing::Harness { server, rt, .. } = h;
+    rt.block_on(server.stop());
+    let key = b.unlock_vault(attached.id.clone()).unwrap();
+    assert_eq!(key.bytes.len(), 32);
+    assert_eq!(core_b.state(), VaultState::Unlocked);
+    assert_eq!(credential_names(&core_b), ["root login"]);
+    assert_eq!(cak_id(&core_b), Some(2));
+    assert_eq!(
+        core_b.stored_trust().unwrap().checkpoint,
+        core_a.stored_trust().unwrap().checkpoint
+    );
+}
+
+#[test]
+fn keys_that_dont_match_the_signed_commitments_are_refused() {
+    let t = two_devices();
+    let entry = t.a.create_vault("Team".into()).unwrap();
+    let vault = Uuid::parse_str(&entry.id).unwrap();
+    let core_a = t.mac.registry.core(entry.id.clone()).unwrap();
+    let me = t.a.keys_copy().unwrap();
+    let pins = t.a.pins().unwrap();
+    core_a.lock();
+
+    // A cached grant with another vault key, or another CAK, sealed correctly
+    // to the user: offline it is refused by the commitments.
+    let good = core_a.stored_trust().unwrap().grant.unwrap();
+    let mut swapped_vk = good.clone();
+    swapped_vk.wrapped_vk = Blob(sealed_vk_for(&t.a, vault, &VaultKey::generate()));
+    let mut swapped_cak = good.clone();
+    swapped_cak.wrapped_cak = Some(Blob(
+        seal_cak(&me.public(), vault, t.a.user_id(), &VaultKey::generate()).unwrap(),
+    ));
+    for bad in [swapped_vk, swapped_cak] {
+        core_a
+            .set_meta(META_SERVER_GRANT, Some(&serde_json::to_vec(&bad).unwrap()))
+            .unwrap();
+        assert_eq!(
+            kind(core_a.unlock_with_grant(&me, &pins)),
+            ErrorKind::KeysMismatch
+        );
+        assert_eq!(core_a.state(), VaultState::Locked);
+    }
+    core_a
+        .set_meta(META_SERVER_GRANT, Some(&serde_json::to_vec(&good).unwrap()))
+        .unwrap();
+    core_a.unlock_with_grant(&me, &pins).unwrap();
+    core_a.lock();
+
+    // The server serves another vault key: unlocking refreshes from it and
+    // refuses; so does a device attaching.
+    let other_vk = sealed_vk_for(&t.a, vault, &VaultKey::generate());
+    tamper(&t.h, move |conn| {
+        conn.execute(
+            "UPDATE grants SET wrapped_vk = ?1 WHERE vault_id = ?2",
+            rusqlite::params![other_vk, vault],
+        )
+        .map_err(sql_err)?;
+        Ok(())
+    });
+    assert_eq!(
+        kind(t.a.unlock_vault(entry.id.clone())),
+        ErrorKind::KeysMismatch
+    );
+    assert_eq!(core_a.state(), VaultState::Locked);
+    assert_eq!(
+        kind(t.b.attach_vault(entry.id.clone())),
+        ErrorKind::KeysMismatch
+    );
+    assert!(t.phone.registry.vaults().is_empty());
+    // Nothing the refused fetch saw was cached.
+    assert_eq!(core_a.stored_trust().unwrap().grant.unwrap(), good);
+}
+
+#[test]
+fn a_rolled_back_or_forked_member_list_is_refused() {
+    let t = two_devices();
+    let entry = t.a.create_vault("Team".into()).unwrap();
+    let core_a = t.mac.registry.core(entry.id.clone()).unwrap();
+    let me = t.a.keys_copy().unwrap();
+    let pins = t.a.pins().unwrap();
+    let head = head_of(&core_a.stored_trust().unwrap().log).unwrap();
+    core_a.lock();
+
+    // This device saw entry 5; the server's log ends at 0.
+    for checkpoint in [
+        Checkpoint {
+            seq: 5,
+            hash: [9; 32],
+        },
+        // Or has another entry 0.
+        Checkpoint {
+            seq: 0,
+            hash: [9; 32],
+        },
+    ] {
+        core_a
+            .set_meta(
+                META_SERVER_CHECKPOINT,
+                Some(&encode_checkpoint(&checkpoint)),
+            )
+            .unwrap();
+        assert_eq!(
+            kind(t.a.unlock_vault(entry.id.clone())),
+            ErrorKind::MemberLogMismatch
+        );
+        assert_eq!(
+            kind(core_a.unlock_with_grant(&me, &pins)),
+            ErrorKind::MemberLogMismatch
+        );
+        assert_eq!(core_a.state(), VaultState::Locked);
+    }
+
+    // A server whose entry 0 differs from the cached one (a forked log).
+    core_a
+        .set_meta(META_SERVER_CHECKPOINT, Some(&encode_checkpoint(&head)))
+        .unwrap();
+    let other = test_vault(&me, t.a.user_id(), Uuid::parse_str(&entry.id).unwrap()).1;
+    core_a
+        .set_meta(
+            META_SERVER_LOG,
+            Some(&crate::server_trust::encode_log(&other.log)),
+        )
+        .unwrap();
+    assert_eq!(
+        kind(t.a.unlock_vault(entry.id.clone())),
+        ErrorKind::MemberLogMismatch
+    );
+
+    // Back to the truth: it opens, and a damaged checkpoint is not ignored.
+    core_a
+        .set_meta(
+            META_SERVER_LOG,
+            Some(&crate::server_trust::encode_log(&server_log(&t, &entry.id))),
+        )
+        .unwrap();
+    t.a.unlock_vault(entry.id.clone()).unwrap();
+    core_a.lock();
+    core_a
+        .set_meta(META_SERVER_CHECKPOINT, Some(b"short"))
+        .unwrap();
+    assert_eq!(kind(t.a.unlock_vault(entry.id)), ErrorKind::Corrupt);
+}
+
+/// The server's log for a vault, decoded.
+fn server_log(t: &Two, vault: &str) -> Vec<halo_vault_log::LogEntry> {
+    let vault = Uuid::parse_str(vault).unwrap();
+    let reply =
+        t.a.call(|api, access| async move { api.log(&access, vault, None).await })
+            .unwrap();
+    reply
+        .entries
+        .into_iter()
+        .map(|b| halo_vault_log::LogEntry::from_bytes(b.as_bytes()).unwrap())
+        .collect()
+}
+
+#[test]
+fn a_changed_pinned_key_closes_the_vault_and_names_the_user() {
+    let t = two_devices();
+    let entry = t.a.create_vault("Team".into()).unwrap();
+    let ada = t.a.user_id();
+    // This device pinned other keys for that user earlier (say, from a search).
+    let phone_pins = t.b.pins().unwrap();
+    phone_pins
+        .observe_all(
+            &std::collections::BTreeMap::from([(
+                ada,
+                halo_vault_log::PublicKeys {
+                    x25519: [7; 32],
+                    ed25519: [8; 32],
+                },
+            )]),
+            &std::collections::HashMap::from([(ada, "ada".to_owned())]),
+        )
+        .unwrap();
+    let err = t.b.attach_vault(entry.id.clone()).unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::KeyChanged);
+    assert!(err.to_string().contains("ada"), "{err}");
+    assert!(t.phone.registry.vaults().is_empty());
+    // The warning is stored in pins.json and survives a relaunch.
+    let stored = PinStore::new(t.phone.dir.path(), &t.b.account_id())
+        .get(ada)
+        .unwrap()
+        .unwrap();
+    assert!(stored.changed.is_some());
+    let text = std::fs::read_to_string(t.phone.dir.path().join("pins.json")).unwrap();
+    assert!(text.contains("changed"));
+    // The pinned keys are kept: it keeps failing.
+    assert_eq!(kind(t.b.attach_vault(entry.id)), ErrorKind::KeyChanged);
+}
+
+#[test]
+fn an_empty_log_is_a_legacy_vault_its_owner_starts_and_other_devices_verify() {
+    let t = two_devices();
+    let ada = t.a.user_id();
+    let me = t.a.keys_copy().unwrap();
+    // A slice 2 vault: the server has the grant and no log; the device has
+    // the old cache (the bare sealed vault key) and credentials framed under
+    // the derived CAK.
+    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
+    let wrapped = sealed_vk_for(&t.a, vault, &vk);
+    create_legacy_vault(&t.h, vault, ada, wrapped.clone());
+    let registry = t.a.registry().unwrap();
+    let entry = registry
+        .add_server_entry(vault, &t.h.server.url(), &t.a.account_id(), "Legacy")
+        .unwrap();
+    let core = registry.core(entry.id.clone()).unwrap();
+    let (_, cache) = test_vault(&me, ada, vault);
+    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
+    core.create_server_vault(vault, derived, &cache, ada)
+        .unwrap();
+    add_credential(&core, "old login");
+    core.set_meta(META_SERVER_GRANT, Some(&wrapped)).unwrap();
+    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
+        .unwrap();
+    core.set_meta(META_SERVER_LOG, None).unwrap();
+    core.set_meta(META_SERVER_CHECKPOINT, None).unwrap();
+    core.clone()
+        .sync()
+        .enable_server(&t.a.sync_label())
+        .unwrap();
+    t.a.attach(&entry.id, &core).unwrap();
+    assert_eq!(cak_id(&core), Some(1));
+    let log_len =
+        || {
+            t.h.admin(t.h.server.state.db().run(
+                move |conn| -> Result<u64, halo_server::StoreError> {
+                    halo_server::store::log_len(conn, vault)
+                },
+            ))
+            .unwrap()
+        };
+    assert_eq!(log_len(), 0);
+    eventually("the credential reached the server", || {
+        core.clone().sync().status().unwrap().pending == 0
+    });
+    core.lock();
+
+    // Offline, with only the old cache, the vault can't be verified.
+    assert_eq!(
+        kind(core.unlock_with_grant(&me, &t.a.pins().unwrap())),
+        ErrorKind::Invalid
+    );
+    // Online, the owner's first unlock signs and posts the genesis (key 1,
+    // derived CAK 1) and opens the vault with it.
+    t.a.unlock_vault(entry.id.clone()).unwrap();
+    assert_eq!(log_len(), 1);
+    assert_eq!(cak_id(&core), Some(1));
+    assert_eq!(credential_names(&core), ["old login"]);
+    let stored = core.stored_trust().unwrap();
+    assert_eq!(stored.log.len(), 1);
+    assert_eq!(stored.grant.unwrap().cak_key_id, 1);
+
+    // The owner's other device verifies that genesis against the owner's key.
+    let attached = t.b.attach_vault(vault.to_string()).unwrap();
+    let core_b = t.phone.registry.core(attached.id).unwrap();
+    assert_eq!(cak_id(&core_b), Some(1));
+    eventually("the phone pulled", || {
+        credential_names(&core_b) == ["old login"]
+    });
+    assert_eq!(log_len(), 1);
+
+    // Two devices racing to start the log: the loser's genesis is refused
+    // with log_conflict and the winner's is fetched and verified instead.
+    let summary = t.b.vault_summary(vault).unwrap();
+    let racing =
+        t.b.start_log(vault, &summary, Some(&core_b), &t.b.keys_copy().unwrap())
+            .unwrap();
+    assert_eq!(racing, stored.log);
+    assert_eq!(log_len(), 1);
+
+    // Only the owner can start a log; anyone else is told to ask them.
+    let mut not_mine = summary.clone();
+    not_mine.owner_id = Uuid::new_v4();
+    let err =
+        t.b.start_log(vault, &not_mine, None, &t.b.keys_copy().unwrap())
+            .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::Invalid);
+    assert!(err.to_string().contains("Ask its owner"), "{err}");
+}
+
+/// A server that hands the legacy owner a vault key that doesn't open the
+/// vault's own data gets no genesis signed for it, and neither does a server
+/// that merely filters or empties the first page: a device that is attaching
+/// has nothing of its own to check the key against, so it refuses and asks
+/// for the vault to be opened once on a device that has it.
+#[test]
+fn a_legacy_genesis_is_never_signed_for_a_key_only_the_server_vouched_for() {
+    let t = two_devices();
+    let ada = t.a.user_id();
+    let refused = |vault: Uuid| {
+        let err = t.a.attach_vault(vault.to_string()).unwrap_err();
+        assert_eq!(err.kind(), ErrorKind::Invalid);
+        assert!(
+            matches!(
+                err,
+                HaloError::Failed {
+                    retryable: true,
+                    ..
+                }
+            ),
+            "{err}"
+        );
+        assert!(
+            err.to_string()
+                .contains("Open this vault once on a device that already has it"),
+            "{err}"
+        );
+        assert!(server_log(&t, &vault.to_string()).is_empty(), "no genesis");
+    };
+
+    // An empty first page: a vault with nothing in it yet, or one a server
+    // hides the records of.
+    let (empty, vk) = (Uuid::new_v4(), VaultKey::generate());
+    create_legacy_vault(&t.h, empty, ada, sealed_vk_for(&t.a, empty, &vk));
+    refused(empty);
+
+    // A record sealed under some other key: the old check would have found
+    // the key wrong; it is refused the same way, never signed for.
+    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
+    create_legacy_vault(&t.h, vault, ada, sealed_vk_for(&t.a, vault, &vk));
+    let other = VaultKey::generate();
+    let envelope = {
+        let aad = halo_core_vault::RecordAad {
+            record_id: Uuid::new_v4(),
+            record_type: "node",
+            schema_version: 2,
+        };
+        (
+            aad.record_id,
+            halo_core_vault::seal(&other, 1, &aad, b"{}").unwrap(),
+        )
+    };
+    let push = halo_server_api::PushRequest {
+        records: vec![halo_server_api::RecordIn {
+            id: envelope.0.to_string(),
+            rtype: "node".into(),
+            schema: 2,
+            base_seq: 0,
+            envelope: Blob(envelope.1.to_bytes()),
+            deleted: false,
+            key_id: 1,
+        }],
+    };
+    t.a.call(|api, access| {
+        let push = push.clone();
+        async move { api.push(&access, vault, &push).await }
+    })
+    .unwrap();
+    refused(vault);
+
+    // A device that has the vault can still check the key against it.
+    let (me, registry) = (t.a.keys_copy().unwrap(), t.a.registry().unwrap());
+    let entry = registry
+        .add_server_entry(vault, &t.h.server.url(), &t.a.account_id(), "Legacy")
+        .unwrap();
+    let core = registry.core(entry.id).unwrap();
+    let (_, cache) = test_vault(&me, ada, vault);
+    let wrong = VaultKeys::new(VaultKey::generate(), 1);
+    core.create_server_vault(vault, wrong, &cache, ada).unwrap();
+    let summary = t.a.vault_summary(vault).unwrap();
+    let err =
+        t.a.start_log(vault, &summary, Some(&core), &me)
+            .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::WrongVaultKey);
+    assert!(server_log(&t, &vault.to_string()).is_empty());
+}
+
+/// A stale answer (one fetched before a newer one was stored) can't move the
+/// trust cache back: the stored checkpoint never decreases, and a grant of an
+/// older key generation than the repository holds is refused.
+#[test]
+fn the_trust_cache_never_moves_back() {
+    let t = two_devices();
+    let entry = t.a.create_vault("Team".into()).unwrap();
+    let vault = Uuid::parse_str(&entry.id).unwrap();
+    let core = t.mac.registry.core(entry.id.clone()).unwrap();
+    let (me, ada) = (t.a.keys_copy().unwrap(), t.a.user_id());
+    let old = core.stored_trust().unwrap();
+    let old_cache = crate::server_trust::TrustCache {
+        grant: old.grant.clone().unwrap(),
+        log: old.log.clone(),
+    };
+
+    // The log grows by one entry and the device stores it.
+    core.lock();
+    let first = signed_add(&me, ada, &old.log, vault, 11);
+    let appended = first.clone();
+    tamper(&t.h, move |conn| {
+        halo_server::store::append_log(conn, vault, &[appended], 1_700_000_100)?;
+        Ok(())
+    });
+    t.a.unlock_vault(entry.id.clone()).unwrap();
+    let newer = core.stored_trust().unwrap();
+    assert_eq!(newer.checkpoint.unwrap().seq, 1);
+
+    // A slow answer built from the shorter log arrives afterwards: ignored.
+    core.save_trust_cache(&old_cache, ada).unwrap();
+    let after = core.stored_trust().unwrap();
+    assert_eq!(after.log, newer.log);
+    assert_eq!(after.checkpoint, newer.checkpoint);
+    // Locked as well.
+    core.lock();
+    core.save_trust_cache(&old_cache, ada).unwrap();
+    assert_eq!(core.stored_trust().unwrap().checkpoint, newer.checkpoint);
+
+    // Unlocked on key generation 2, a longer log under the generation-1 grant
+    // is refused too.
+    core.unlock_with_grant(&me, &t.a.pins().unwrap()).unwrap();
+    let keys = core
+        .with_unlocked(|repo, _, _, _| Ok(repo.keys().clone()))
+        .unwrap();
+    core.adopt_server_keys(VaultKeys { key_id: 2, ..keys })
+        .unwrap();
+    let mut longer = newer.log.clone();
+    longer.push(signed_add(&me, ada, &newer.log, vault, 12));
+    let stale_grant = crate::server_trust::TrustCache {
+        grant: old.grant.clone().unwrap(),
+        log: longer,
+    };
+    core.save_trust_cache(&stale_grant, ada).unwrap();
+    assert_eq!(core.stored_trust().unwrap().checkpoint, newer.checkpoint);
+    // The same answer for the current generation is stored.
+    let mut grant = old.grant.unwrap();
+    grant.key_id = 2;
+    core.save_trust_cache(
+        &crate::server_trust::TrustCache {
+            grant,
+            log: stale_grant.log.clone(),
+        },
+        ada,
+    )
+    .unwrap();
+    assert_eq!(core.stored_trust().unwrap().checkpoint.unwrap().seq, 2);
+}
+
+fn icloud_round(sync: &SyncEngine, seen: &mut u64, zone: &mut CloudZone) {
+    fetch(sync, seen, zone);
+    sync.initial_fetch_done().unwrap();
+    send(sync, zone);
+}
+
+#[test]
+fn credentials_stay_readable_through_move_to_server() {
+    let h = Harness::new();
+    let mut zone = CloudZone::default();
+    let (mac, phone, ipad) = (
+        Device::new("Mac"),
+        Device::new("iPhone"),
+        Device::new("iPad"),
+    );
+
+    // The Mac's iCloud vault, with a credential framed under the derived
+    // CAK, joined by the phone.
+    let entry_m = mac.registry.add_icloud().unwrap();
+    let core_m = mac.registry.core(entry_m.id.clone()).unwrap();
+    core_m.create_vault("pw".into()).unwrap();
+    core_m.set_vault_name("Home".into()).unwrap();
+    add_credential(&core_m, "root login");
+    assert_eq!(cak_id(&core_m), Some(1));
+    let sync_m = core_m.clone().sync();
+    let mut seen_m = 0;
+    sync_m.enable("icloud".into()).unwrap();
+    icloud_round(&sync_m, &mut seen_m, &mut zone);
+    icloud_round(&sync_m, &mut seen_m, &mut zone);
+    let entry_p = phone.registry.add_icloud().unwrap();
+    let core_p = phone.registry.core(entry_p.id.clone()).unwrap();
+    let sync_p = core_p.clone().sync();
+    let mut seen_p = 0;
+    sync_p.enable("icloud".into()).unwrap();
+    icloud_round(&sync_p, &mut seen_p, &mut zone);
+    core_p.unlock_with_passphrase("pw".into()).unwrap();
+    assert_eq!(credential_names(&core_p), ["root login"]);
+
+    // The Mac moves it: the server's copy is under the new CAK, the local one
+    // and iCloud's are as they were until the switch.
+    let a = h.sign_in(&mac).account;
+    a.setup_key_pair("server pw".into()).unwrap();
+    a.move_vault_to_server(entry_m.id.clone()).unwrap();
+    assert_eq!(cak_id(&core_m), Some(1));
+    assert_eq!(credential_names(&core_m), ["root login"]);
+    icloud_round(&sync_m, &mut seen_m, &mut zone);
+    a.finish_move_to_server(entry_m.id.clone()).unwrap();
+    assert!(core_m.has_icloud_copy().unwrap());
+    // An unlocked vault takes the server's keys at once.
+    assert_eq!(cak_id(&core_m), Some(2));
+    assert_eq!(credential_names(&core_m), ["root login"]);
+    assert_eq!(core_m.status().unwrap().unreadable, 0);
+    let stored = core_m.stored_trust().unwrap();
+    assert_eq!(stored.log.len(), 1);
+    assert_eq!(stored.grant.unwrap().cak_key_id, 2);
+
+    // The phone converts and reads it (and unlocked, takes the new keys).
+    icloud_round(&sync_p, &mut seen_p, &mut zone);
+    let b = h.sign_in(&phone).account;
+    b.unlock_key_pair("server pw".into()).unwrap();
+    b.convert_moved_vault(entry_p.id.clone()).unwrap();
+    assert_eq!(cak_id(&core_p), Some(2));
+    assert_eq!(credential_names(&core_p), ["root login"]);
+
+    // A third device attaches the server vault: what the Mac uploaded is
+    // readable, and later edits and new credentials pass both ways.
+    let c = h.sign_in(&ipad).account;
+    c.unlock_key_pair("server pw".into()).unwrap();
+    let attached = c.attach_vault(entry_m.id.clone()).unwrap();
+    let core_c = ipad.registry.core(attached.id).unwrap();
+    assert_eq!(cak_id(&core_c), Some(2));
+    eventually("the iPad pulled the credential", || {
+        credential_names(&core_c) == ["root login"] && core_c.status().unwrap().unreadable == 0
+    });
+    add_credential(&core_c, "from the iPad");
+    eventually("the Mac got it", || {
+        credential_names(&core_m).len() == 2 && core_m.status().unwrap().unreadable == 0
+    });
+    assert_eq!(core_m.state(), VaultState::Unlocked);
+}
+
+/// A moved vault that was locked at the switch re-frames its credentials
+/// when it next unlocks as a server vault.
+#[test]
+fn a_locked_moved_vault_is_reframed_at_its_next_unlock() {
+    let dir = tempfile::tempdir().unwrap();
+    let core = HaloCore::open_with_kdf(dir.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
+        .unwrap();
+    let info = core.create_vault("pw".into()).unwrap();
+    add_credential(&core, "root login");
+    core.lock();
+    let vk = VaultKey::from_slice(&info.key.bytes).unwrap();
+    // The server vault's keys: the same VK, a random CAK (generation 2).
+    let keys = VaultKeys::new(vk, 1).with_cak(2, VaultKey::generate());
+    let header = core.locked_header().unwrap();
+    core.install_with(&header, move |_| keys, true).unwrap();
+    assert_eq!(cak_id(&core), Some(2));
+    assert_eq!(credential_names(&core), ["root login"]);
+    assert_eq!(core.status().unwrap().unreadable, 0);
+    // The vault key alone (a Local vault) reads it no more, which is why an
+    // export re-frames: see `backup`.
+    core.lock();
+    core.unlock_with_key(info.key.bytes.clone()).unwrap();
+    assert_eq!(credential_names(&core), Vec::<String>::new());
+    assert_eq!(core.status().unwrap().unreadable, 1);
+}
+
+/// The next log entry of `vault`, an `add` of an unknown viewer signed by `me`
+/// (the server's store doesn't check signatures; the device does).
+fn signed_add(
+    me: &halo_core_vault::UserKeyPair,
+    signer: Uuid,
+    log: &[halo_vault_log::LogEntry],
+    vault: Uuid,
+    seed: u8,
+) -> halo_vault_log::LogEntry {
+    use halo_vault_log::{EntryBody, PublicKeys, Role, Scope};
+    let state = halo_vault_log::replay(vault, log).unwrap();
+    let unsigned = state.next_entry(
+        signer,
+        1_700_000_100,
+        EntryBody::Add {
+            user: Uuid::from_u128(u128::from(seed)),
+            keys: PublicKeys {
+                x25519: [seed; 32],
+                ed25519: [seed.wrapping_add(1); 32],
+            },
+            role: Role::Viewer,
+            scope: Scope::None,
+            ck_commits: Vec::new(),
+        },
+    );
+    let message = unsigned.signing_message().unwrap();
+    unsigned.into_signed(me.sign(&message)).unwrap()
+}
+
+#[test]
+fn a_longer_log_extends_the_cache_and_a_shorter_or_forked_one_is_refused() {
+    let t = two_devices();
+    let entry = t.a.create_vault("Team".into()).unwrap();
+    let vault = Uuid::parse_str(&entry.id).unwrap();
+    let core_a = t.mac.registry.core(entry.id.clone()).unwrap();
+    let (me, ada) = (t.a.keys_copy().unwrap(), t.a.user_id());
+    let genesis = core_a.stored_trust().unwrap().log;
+    core_a.lock();
+
+    // A Manager added someone (entry 1): the next unlock fetches just the
+    // new entry, verifies the whole log, pins the newcomer and moves the
+    // checkpoint.
+    let first = signed_add(&me, ada, &genesis, vault, 11);
+    let appended = first.clone();
+    tamper(&t.h, move |conn| {
+        halo_server::store::append_log(conn, vault, &[appended], 1_700_000_100)?;
+        Ok(())
+    });
+    t.a.unlock_vault(entry.id.clone()).unwrap();
+    let stored = core_a.stored_trust().unwrap();
+    assert_eq!(stored.log.len(), 2);
+    assert_eq!(stored.checkpoint, head_of(&stored.log));
+    assert_eq!(stored.checkpoint.unwrap().seq, 1);
+    let newcomer =
+        t.a.pins()
+            .unwrap()
+            .get(Uuid::from_u128(11))
+            .unwrap()
+            .unwrap();
+    assert_eq!(newcomer.x25519.as_bytes(), &[11; 32]);
+    core_a.lock();
+
+    // The server's log is cut back to entry 0, which it still serves
+    // unchanged: this device saw entry 1, so that is a rollback.
+    let genesis_hash = genesis[0].hash().to_vec();
+    tamper(&t.h, move |conn| {
+        conn.execute(
+            "DELETE FROM vault_log WHERE vault_id = ?1 AND seq = 1",
+            rusqlite::params![vault],
+        )
+        .map_err(sql_err)?;
+        conn.execute(
+            "UPDATE vaults SET log_head_seq = 0, log_head_hash = ?2 WHERE id = ?1",
+            rusqlite::params![vault, genesis_hash],
+        )
+        .map_err(sql_err)?;
+        Ok(())
+    });
+    assert_eq!(
+        kind(t.a.unlock_vault(entry.id.clone())),
+        ErrorKind::MemberLogMismatch
+    );
+    // Offline the cache still opens (it is what this device verified).
+    core_a.unlock_with_grant(&me, &t.a.pins().unwrap()).unwrap();
+    core_a.lock();
+
+    // Entry 1 comes back as a different entry: a fork.
+    let forked = signed_add(&me, ada, &genesis, vault, 12);
+    tamper(&t.h, move |conn| {
+        halo_server::store::append_log(conn, vault, &[forked], 1_700_000_100)?;
+        Ok(())
+    });
+    assert_eq!(
+        kind(t.a.unlock_vault(entry.id.clone())),
+        ErrorKind::MemberLogMismatch
+    );
+    assert_eq!(core_a.state(), VaultState::Locked);
+    // A fresh device has no checkpoint and takes the forked log as it is
+    // (signed by the Manager); only a device that saw the other one objects.
+    assert!(t.b.attach_vault(entry.id).is_ok());
+}
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index c62ad93ce86b646e0b70e1bd9120419f3742f5fc..c84cd5c589a6b5e83b67090627abcddd706baa65 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -1,9 +1,11 @@
 //! Server vaults inside one core (spec 2026-11-08 §5.2): no passphrase
-//! header; the vault key comes from the user's grant, sealed to their X25519
-//! key. The grant is cached in the vault's own database (it is sealed, so
-//! that is safe), which lets a server vault unlock offline. The local header
-//! only carries the key check ([`VaultHeader::for_server_vault`]), or is the
-//! old iCloud header for a moved vault.
+//! header; the keys come from the user's grant, sealed to their X25519 key.
+//! The grant (as the server's JSON), the verified membership log and its
+//! checkpoint are cached in the vault's own database (the grant is sealed, so
+//! that is safe), which lets a server vault unlock offline with the same
+//! checks ([`crate::server_trust`]). The local header only carries the key
+//! check ([`VaultHeader::for_server_vault`]), or is the old iCloud header for
+//! a moved vault.
 //!
 //! [`ServerEngine`] adapts the passive [`SyncEngine`] to `halo-sync-http`'s
 //! [`Engine`] trait. Server vaults never send or take the vault header record.
@@ -12,20 +14,27 @@ use std::collections::BTreeMap;
 use std::sync::Arc;
 
 use halo_core_model::Tree;
-use halo_core_store::{sync_keys, Repository, Store};
-use halo_core_vault::{derive_cak, open_vault_key, UserKeyPair, VaultHeader, VaultKey};
-use halo_server_api::RTYPE_OVERLAY;
+use halo_core_store::{sync_keys, Repository, Store, VaultKeys};
+use halo_core_vault::{UserKeyPair, VaultHeader, VaultKey};
+use halo_server_api::{Grant, RTYPE_OVERLAY};
 use halo_sync_http::{Engine, EngineError, Incoming, Outgoing};
 use uuid::Uuid;
 
 use crate::error::HaloError;
 use crate::halo_core::{ChangeSet, CoreStatus, HaloCore, KeyHandoff, Phase, META_HEADER};
 use crate::server_move::META_ICLOUD_COPY;
+use crate::server_trust::{
+    decode_checkpoint, decode_log, encode_checkpoint, encode_log, head_of, verify, PinStore,
+    StoredTrust, TrustCache, Verified, Who, META_SERVER_CHECKPOINT, META_SERVER_LOG,
+};
 use crate::sync::{RemoteRecord, SyncEngine, HEADER_RECORD_ID, RTYPE_VAULT_HEADER};
 use crate::sync::{META_SERVER_MOVE, SERVER_ACCOUNT_PREFIX};
 use halo_core_store::sync_keys::ACCOUNT as META_ACCOUNT;
 
-/// The vault key sealed to this user (the grant's `wrapped_vk`).
+/// The user's grant as the server's JSON ([`Grant`]): the sealed VK, CAK and
+/// CKs (the Personal Key is derived, never stored). (Slice 2 cached the bare
+/// sealed VK here; such a cache reads as no grant and is replaced at the next
+/// online open.)
 pub(crate) const META_SERVER_GRANT: &str = "server_grant";
 /// The user id the grant is sealed for (its associated data).
 pub(crate) const META_SERVER_USER: &str = "server_user";
@@ -46,10 +55,13 @@ fn st(e: halo_core_store::StoreError) -> HaloError {
 }
 
 /// A server vault's own state, kept across a restore into it: the cached
-/// grant, the user it is sealed for, and the `server:` sync account.
+/// grant, the user it is sealed for, the verified log and checkpoint (a
+/// restore must not roll the checkpoint back), and the `server:` sync account.
 pub(crate) struct ServerState {
     grant: Option<Vec<u8>>,
     user: Option<Vec<u8>>,
+    log: Option<Vec<u8>>,
+    checkpoint: Option<Vec<u8>>,
     account: Vec<u8>,
 }
 
@@ -63,6 +75,8 @@ pub(crate) fn server_state_of(live: &Store) -> Option<ServerState> {
     Some(ServerState {
         grant: live.meta_get(META_SERVER_GRANT).ok()?,
         user: live.meta_get(META_SERVER_USER).ok()?,
+        log: live.meta_get(META_SERVER_LOG).ok()?,
+        checkpoint: live.meta_get(META_SERVER_CHECKPOINT).ok()?,
         account,
     })
 }
@@ -89,6 +103,8 @@ pub(crate) fn settle_restored_server_state(
         Some(state) => {
             set(staged, META_SERVER_GRANT, state.grant.as_deref())?;
             set(staged, META_SERVER_USER, state.user.as_deref())?;
+            set(staged, META_SERVER_LOG, state.log.as_deref())?;
+            set(staged, META_SERVER_CHECKPOINT, state.checkpoint.as_deref())?;
             staged.meta_set(META_ACCOUNT, &state.account)?;
             staged.meta_set(sync_keys::PHASE, sync_keys::PHASE_AWAITING)?;
         }
@@ -96,6 +112,8 @@ pub(crate) fn settle_restored_server_state(
             for key in [
                 META_SERVER_GRANT,
                 META_SERVER_USER,
+                META_SERVER_LOG,
+                META_SERVER_CHECKPOINT,
                 META_SERVER_MOVE,
                 META_ICLOUD_COPY,
             ] {
@@ -115,18 +133,18 @@ pub(crate) fn settle_restored_server_state(
 
 impl HaloCore {
     /// Makes this empty core a server vault: a key-check header for
-    /// `vault_id`, the cached grant, and the vault unlocked with `key`.
-    /// For a new server vault and for attaching an existing one (its records
-    /// arrive with the first pull).
+    /// `vault_id`, the verified `cache` (grant and log) and the vault unlocked
+    /// with `keys`. For a new server vault and for attaching an existing one
+    /// (its records arrive with the first pull).
     pub(crate) fn create_server_vault(
         &self,
         vault_id: Uuid,
-        key: VaultKey,
-        grant: &[u8],
+        keys: VaultKeys,
+        cache: &TrustCache,
         user_id: Uuid,
     ) -> Result<(), HaloError> {
         let header =
-            VaultHeader::for_server_vault(vault_id, &key).map_err(HaloError::from_vault)?;
+            VaultHeader::for_server_vault(vault_id, &keys.vk).map_err(HaloError::from_vault)?;
         {
             let mut inner = self.lock_inner()?;
             let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
@@ -136,16 +154,13 @@ impl HaloCore {
                     return Err(HaloError::invalid("A vault already exists."));
                 }
             };
-            let written = store
-                .meta_set(META_SERVER_GRANT, grant)
-                .and_then(|_| store.meta_set(META_SERVER_USER, user_id.as_bytes()))
+            let written = write_trust_cache(&mut store, cache, user_id)
                 .and_then(|_| store.meta_set(META_HEADER, &header.to_json()));
             if let Err(e) = written {
                 inner.phase = Phase::NoVault { store };
                 return Err(st(e));
             }
-            let cak = derive_cak(&key, vault_id);
-            let repo = Repository::new_verified(store, key, header.key_id).with_cak(cak);
+            let repo = Repository::with_keys(store, keys, true);
             inner.phase = Phase::Unlocked {
                 repo,
                 header,
@@ -162,49 +177,146 @@ impl HaloCore {
         Ok(())
     }
 
-    /// Caches the grant of an existing vault (Move to Server, converting a moved vault).
-    pub(crate) fn save_server_grant(&self, grant: &[u8], user_id: Uuid) -> Result<(), HaloError> {
+    /// Caches a verified grant and log in the vault's database (Move to
+    /// Server, converting a moved vault, every online open). The checkpoint
+    /// becomes the log's head.
+    ///
+    /// The trust cache never moves back: a cache whose log head is below the
+    /// stored checkpoint, or whose key generation is below the one the
+    /// unlocked repository holds, is a stale answer that lost a race with a
+    /// newer one (a fetch started before a rekey, say), and is refused as an
+    /// `Ok` no-op. The check is made under the core's lock, next to the write.
+    pub(crate) fn save_trust_cache(
+        &self,
+        cache: &TrustCache,
+        user_id: Uuid,
+    ) -> Result<(), HaloError> {
         let mut inner = self.lock_inner()?;
-        let store = match &mut inner.phase {
-            Phase::Locked { store, .. } => store,
-            Phase::Unlocked { repo, .. } => repo.store_mut(),
+        let (store, key_id) = match &mut inner.phase {
+            Phase::Locked { store, .. } => (store, None),
+            Phase::Unlocked { repo, .. } => {
+                let key_id = repo.key_id();
+                (repo.store_mut(), Some(key_id))
+            }
             _ => return Err(HaloError::invalid("No vault exists yet.")),
         };
-        store.meta_set(META_SERVER_GRANT, grant).map_err(st)?;
-        store
-            .meta_set(META_SERVER_USER, user_id.as_bytes())
-            .map_err(st)
+        if cache_regresses(store, key_id, cache).map_err(st)? {
+            return Ok(());
+        }
+        write_trust_cache(store, cache, user_id).map_err(st)
     }
 
-    /// Opens the cached grant with the user's key pair and unlocks. Works
-    /// offline. Returns the vault key so Swift may keep it like any other.
-    pub(crate) fn unlock_with_grant(&self, keys: &UserKeyPair) -> Result<KeyHandoff, HaloError> {
-        let header = self.locked_header()?;
-        let (grant, user) = {
-            let inner = self.lock_inner()?;
-            let Phase::Locked { store, .. } = &inner.phase else {
-                return Err(HaloError::invalid("The vault is already unlocked."));
+    /// What this vault's database holds of the trust state. Damaged parts
+    /// read as absent (the next online open replaces them) except that a
+    /// damaged checkpoint is kept as an error: dropping it would drop the
+    /// rollback check.
+    pub(crate) fn stored_trust(&self) -> Result<StoredTrust, HaloError> {
+        self.with_vault_store(|store| {
+            let grant = store
+                .meta_get(META_SERVER_GRANT)
+                .map_err(st)?
+                .and_then(|b| serde_json::from_slice::<Grant>(&b).ok());
+            let log = store
+                .meta_get(META_SERVER_LOG)
+                .map_err(st)?
+                .and_then(|b| decode_log(&b))
+                .unwrap_or_default();
+            let checkpoint = match store.meta_get(META_SERVER_CHECKPOINT).map_err(st)? {
+                Some(b) => Some(decode_checkpoint(&b).ok_or_else(|| {
+                    HaloError::new(
+                        crate::ErrorKind::Corrupt,
+                        "This device's record of the vault's member list is damaged.",
+                        false,
+                    )
+                })?),
+                None => None,
             };
-            (
-                store.meta_get(META_SERVER_GRANT).map_err(st)?,
-                store.meta_get(META_SERVER_USER).map_err(st)?,
-            )
-        };
-        let (Some(grant), Some(user)) = (grant, user) else {
-            return Err(HaloError::invalid(
-                "This vault has no server key yet. Sign in to the server again.",
+            Ok(StoredTrust {
+                grant,
+                log,
+                checkpoint,
+            })
+        })?
+        .ok_or_else(|| HaloError::invalid("No vault exists yet."))
+    }
+
+    /// The cached grant and log, verified offline with `me` and the pins:
+    /// everything an online open checks (replay, checkpoint, pins,
+    /// commitments).
+    pub(crate) fn verified_from_cache(
+        &self,
+        me: &UserKeyPair,
+        pins: &PinStore,
+    ) -> Result<Verified, HaloError> {
+        let vault = self
+            .header_vault_id()
+            .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
+        let stored = self.stored_trust()?;
+        let user = self
+            .with_vault_store(|store| store.meta_get(META_SERVER_USER).map_err(st))?
+            .flatten()
+            .and_then(|b| Uuid::from_slice(&b).ok());
+        let (Some(grant), Some(user), false) = (stored.grant, user, stored.log.is_empty()) else {
+            return Err(HaloError::new(
+                crate::ErrorKind::Invalid,
+                "This vault needs its member list from the server. Connect and sign in again.",
+                true,
             ));
         };
-        let user = Uuid::from_slice(&user).map_err(|_| HaloError::invalid("Bad server user."))?;
-        let key = open_vault_key(keys, header.vault_id, user, &grant).map_err(|_| {
-            HaloError::new(
-                crate::ErrorKind::WrongVaultKey,
-                "Your server key doesn't open this vault.",
-                false,
-            )
-        })?;
-        header.verify_key(&key).map_err(HaloError::from_vault)?;
-        self.handoff_and_install(&header, key)
+        let who = Who {
+            vault,
+            user,
+            me,
+            pins,
+        };
+        verify(
+            &who,
+            &stored.log,
+            stored.checkpoint,
+            &grant,
+            &Default::default(),
+        )
+    }
+
+    /// Verifies the cached grant and log and unlocks. Works offline. Returns
+    /// the vault key so Swift may keep it like any other.
+    pub(crate) fn unlock_with_grant(
+        &self,
+        me: &UserKeyPair,
+        pins: &PinStore,
+    ) -> Result<KeyHandoff, HaloError> {
+        let header = self.locked_header()?;
+        let verified = self.verified_from_cache(me, pins)?;
+        header
+            .verify_key(&verified.keys.vk)
+            .map_err(HaloError::from_vault)?;
+        let handoff = KeyHandoff {
+            bytes: verified.keys.vk.as_bytes().to_vec(),
+        };
+        let keys = verified.keys;
+        self.install_with(&header, move |_| keys, true)?;
+        Ok(handoff)
+    }
+
+    /// An unlocked vault takes `keys` (the verified keys of the server
+    /// vault it just became): credentials under the derived CAK are re-framed
+    /// under the vault's CAK. A locked vault does the same when it unlocks.
+    pub(crate) fn adopt_server_keys(&self, keys: VaultKeys) -> Result<(), HaloError> {
+        let mut inner = self.lock_inner()?;
+        if let Phase::Unlocked { repo, header, .. } = &mut inner.phase {
+            repo.set_keys(keys);
+            crate::halo_core::reframe_from_derived(repo, header.vault_id);
+        }
+        Ok(())
+    }
+
+    /// The unlocked vault's key generation (what its records are sealed
+    /// under); `None` when locked.
+    pub(crate) fn server_key_id(&self) -> Option<u32> {
+        match &self.lock_inner().ok()?.phase {
+            Phase::Unlocked { repo, .. } => Some(repo.key_id()),
+            _ => None,
+        }
     }
 
     /// The unlocked vault's key, to seal it for the server.
@@ -222,6 +334,41 @@ impl HaloCore {
     }
 }
 
+fn write_trust_cache(
+    store: &mut Store,
+    cache: &TrustCache,
+    user: Uuid,
+) -> Result<(), halo_core_store::StoreError> {
+    let grant = serde_json::to_vec(&cache.grant).unwrap_or_default();
+    store.meta_set(META_SERVER_LOG, &encode_log(&cache.log))?;
+    if let Some(head) = head_of(&cache.log) {
+        store.meta_set(META_SERVER_CHECKPOINT, &encode_checkpoint(&head))?;
+    }
+    store.meta_set(META_SERVER_GRANT, &grant)?;
+    store.meta_set(META_SERVER_USER, user.as_bytes())
+}
+
+/// True when writing `cache` would move the trust state back: its log head is
+/// below the stored checkpoint, or its grant is of a lower key generation than
+/// `key_id`, the one the repository holds (`None` while locked).
+pub(crate) fn cache_regresses(
+    store: &Store,
+    key_id: Option<u32>,
+    cache: &TrustCache,
+) -> Result<bool, halo_core_store::StoreError> {
+    if key_id.is_some_and(|held| cache.grant.key_id < held) {
+        return Ok(true);
+    }
+    let stored = store
+        .meta_get(META_SERVER_CHECKPOINT)?
+        .and_then(|b| decode_checkpoint(&b));
+    Ok(match (stored, head_of(&cache.log)) {
+        (Some(cp), Some(head)) => head.seq < cp.seq,
+        (Some(_), None) => true,
+        (None, _) => false,
+    })
+}
+
 fn engine_error(e: HaloError) -> EngineError {
     EngineError(e.to_string())
 }
@@ -260,12 +407,19 @@ impl Engine for ServerEngine {
         if id == HEADER_RECORD_ID {
             return Ok(None);
         }
+        // Overlays are sealed under the Personal Key (generation 0); every
+        // other record under the vault key generation the repository holds.
+        let key_id = self.sync.core().server_key_id();
         Ok(self
             .sync
             .outgoing(id.to_owned())
             .map_err(engine_error)?
             .map(|o| Outgoing {
-                key_id: if o.record_type == RTYPE_OVERLAY { 0 } else { 1 },
+                key_id: if o.record_type == RTYPE_OVERLAY {
+                    0
+                } else {
+                    key_id.unwrap_or(1)
+                },
                 id: o.id,
                 rtype: o.record_type,
                 schema: o.schema,
@@ -332,6 +486,13 @@ impl Engine for ServerEngine {
         self.sync.restart_server().map_err(engine_error)
     }
 
+    fn holds_key(&self, key_id: u32) -> bool {
+        self.sync
+            .core()
+            .server_key_id()
+            .is_some_and(|held| held >= key_id)
+    }
+
     fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
         if is_header(id, &server.rtype) {
             return Ok(());
@@ -354,9 +515,10 @@ impl Engine for ServerEngine {
 #[cfg(test)]
 mod tests {
     use super::*;
-    use crate::server_account::{create_vault_request, placeholder_key_pair};
+    use crate::server_account::placeholder_key_pair;
+    use crate::server_trust::{new_server_vault, test_vault};
     use crate::{ErrorKind, Position, VaultState};
-    use halo_core_vault::{seal_vault_key, KdfParams};
+    use halo_core_vault::{open_vault_key, KdfParams};
     use halo_server::testing::TestServer;
     use halo_server_api::{DeviceInfo, SignInRequest};
     use halo_sync_http::{pull, push, ApiClient, ServerUrl, Session, TokenSink};
@@ -365,25 +527,29 @@ mod tests {
         HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
     }
 
+    fn pins(dir: &std::path::Path) -> PinStore {
+        PinStore::new(dir, "account")
+    }
+
     fn server_core(
         keys: &UserKeyPair,
         vault: Uuid,
         user: Uuid,
-        vk: &VaultKey,
-    ) -> (tempfile::TempDir, Arc<HaloCore>, Vec<u8>) {
+    ) -> (tempfile::TempDir, Arc<HaloCore>, VaultKeys, TrustCache) {
         let dir = tempfile::tempdir().unwrap();
         let core = open(dir.path());
-        let grant = seal_vault_key(&keys.public(), vault, user, vk).unwrap();
-        core.create_server_vault(vault, vk.clone(), &grant, user)
+        let (vault_keys, cache) = test_vault(keys, user, vault);
+        core.create_server_vault(vault, vault_keys.clone(), &cache, user)
             .unwrap();
-        (dir, core, grant)
+        (dir, core, vault_keys, cache)
     }
 
     #[test]
     fn a_server_vault_unlocks_from_its_cached_grant_only() {
         let keys = UserKeyPair::generate();
-        let (vault, user, vk) = (Uuid::new_v4(), Uuid::new_v4(), VaultKey::generate());
-        let (dir, core, _) = server_core(&keys, vault, user, &vk);
+        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let (dir, core, vault_keys, cache) = server_core(&keys, vault, user);
+        let vk = vault_keys.vk.clone();
         assert_eq!(core.state(), VaultState::Unlocked);
         assert_eq!(core.header_vault_id(), Some(vault));
         core.create_folder(None, "Servers".into(), Position::End)
@@ -391,24 +557,25 @@ mod tests {
         core.lock();
         let refused = core.unlock_with_passphrase("anything".into()).unwrap_err();
         assert_eq!(refused.kind(), ErrorKind::Invalid);
+        let pins = pins(dir.path());
         assert_eq!(
-            core.unlock_with_grant(&UserKeyPair::generate())
+            core.unlock_with_grant(&UserKeyPair::generate(), &pins)
                 .unwrap_err()
                 .kind(),
             ErrorKind::WrongVaultKey
         );
-        let handoff = core.unlock_with_grant(&keys).unwrap();
+        let handoff = core.unlock_with_grant(&keys, &pins).unwrap();
         assert_eq!(handoff.bytes, vk.as_bytes().to_vec());
         assert_eq!(core.children(None).unwrap().len(), 1);
         drop(core);
         // From disk, offline.
         let again = open(dir.path());
         assert_eq!(again.state(), VaultState::Locked);
-        again.unlock_with_grant(&keys).unwrap();
+        again.unlock_with_grant(&keys, &pins).unwrap();
         assert_eq!(again.vault_key().unwrap().as_bytes(), vk.as_bytes());
         // A second create is refused.
         assert!(again
-            .create_server_vault(vault, vk.clone(), &[1], user)
+            .create_server_vault(vault, vault_keys, &cache, user)
             .is_err());
     }
 
@@ -457,6 +624,30 @@ mod tests {
         assert!(engine.reset().is_err());
     }
 
+    #[test]
+    fn the_engine_sends_the_repositorys_key_id_and_knows_which_keys_it_holds() {
+        let keys = UserKeyPair::generate();
+        let (_dir, core, vault_keys, _) = server_core(&keys, Uuid::new_v4(), Uuid::new_v4());
+        let sync = core.clone().sync();
+        sync.enable_server("test#ada").unwrap();
+        let folder = core.create_folder(None, "A".into(), Position::End).unwrap();
+        let engine = ServerEngine { sync };
+        assert_eq!(engine.outgoing(&folder).unwrap().unwrap().key_id, 1);
+        assert!(engine.holds_key(1));
+        assert!(!engine.holds_key(2), "a newer generation isn't held yet");
+        // After a rotation the repository holds the next generation.
+        core.adopt_server_keys(VaultKeys {
+            key_id: 2,
+            ..vault_keys
+        })
+        .unwrap();
+        assert!(engine.holds_key(2));
+        assert_eq!(engine.outgoing(&folder).unwrap().unwrap().key_id, 2);
+        // A locked vault holds nothing.
+        core.lock();
+        assert!(!engine.holds_key(1));
+    }
+
     struct NoSink;
     impl TokenSink for NoSink {
         fn save_refresh_token(&self, _: &str) -> Result<(), String> {
@@ -486,13 +677,23 @@ mod tests {
         };
         let (mac, phone) = (sign_in("Mac"), sign_in("iPhone"));
         let keys = UserKeyPair::generate();
-        let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
-        let (_da, a, grant) = server_core(&keys, vault, ada.id, &vk);
+        let vault = Uuid::new_v4();
+        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
+        let new = new_server_vault(&keys, ada.id, vault, &vk, &cak).unwrap();
+        let da = tempfile::tempdir().unwrap();
+        let a = open(da.path());
+        a.create_server_vault(
+            vault,
+            VaultKeys::new(vk, 1).with_cak(2, cak),
+            &new.cache,
+            ada.id,
+        )
+        .unwrap();
         let access = rt.block_on(mac.access()).unwrap();
         rt.block_on(api.put_key_pair(&access, &placeholder_key_pair(&keys)))
             .unwrap();
-        let request = create_vault_request(&keys, ada.id, vault, &vk, grant).unwrap();
-        rt.block_on(api.create_vault(&access, &request)).unwrap();
+        rt.block_on(api.create_vault(&access, &new.request))
+            .unwrap();
         let sa = a.clone().sync();
         sa.enable_server("test#ada").unwrap();
         let folder = a.create_folder(None, "Lab".into(), Position::End).unwrap();
@@ -502,12 +703,27 @@ mod tests {
         // The phone opens the grant from GET /vaults.
         let access = rt.block_on(phone.access()).unwrap();
         let list = rt.block_on(api.vaults(&access)).unwrap();
-        let wrapped = list.vaults[0].grant.wrapped_vk.as_bytes().to_vec();
-        let opened = open_vault_key(&keys, vault, ada.id, &wrapped).unwrap();
+        let grant = list.vaults[0].grant.clone();
+        let opened = open_vault_key(&keys, vault, ada.id, grant.wrapped_vk.as_bytes()).unwrap();
+        let opened_cak = halo_core_vault::open_cak(
+            &keys,
+            vault,
+            ada.id,
+            grant.wrapped_cak.as_ref().unwrap().as_bytes(),
+        )
+        .unwrap();
         let db = tempfile::tempdir().unwrap();
         let b = open(db.path());
-        b.create_server_vault(vault, opened, &wrapped, ada.id)
-            .unwrap();
+        b.create_server_vault(
+            vault,
+            VaultKeys::new(opened, 1).with_cak(2, opened_cak),
+            &TrustCache {
+                grant,
+                log: new.cache.log.clone(),
+            },
+            ada.id,
+        )
+        .unwrap();
         let sb = b.clone().sync();
         sb.enable_server("test#ada").unwrap();
         let eb = ServerEngine { sync: sb };
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
index 77029712eb95833def2304b28f3c6c31ded3b7bf..54a83ad50f324adce4e70fc8c3cd6a78309b077e 100644
--- a/crates/ffi/src/sync.rs
+++ b/crates/ffi/src/sync.rs
@@ -689,6 +689,11 @@ pub struct SyncEngine {
 }
 
 impl SyncEngine {
+    /// The core this engine syncs.
+    pub(crate) fn core(&self) -> &Arc<HaloCore> {
+        &self.core
+    }
+
     /// Runs `f` under the core lock, then notifies (lock released).
     fn with<R>(
         &self,
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/core-store/src/keys.rs crates/core-store/src/repository.rs crates/ffi/src/backup.rs crates/ffi/src/error.rs crates/ffi/src/halo_core.rs crates/ffi/src/lib.rs crates/ffi/src/registry.rs crates/ffi/src/server_account.rs crates/ffi/src/server_move.rs crates/ffi/src/server_trust.rs crates/ffi/src/server_trust_tests.rs crates/ffi/src/server_vault.rs crates/ffi/src/sync.rs
git commit -m "$(cat <<'MSG'
feat(ffi): verify membership logs, pin keys and open signed grants

A server vault no longer opens on the server's word. Opening one fetches
the membership log (incrementally from the last verified entry, which the
server must still serve unchanged), replays it, checks the device's
checkpoint, pins every member's keys in pins.json (atomic writes, per
account), and opens the grant only if the VK, CAK and CKs match the log's
commitments. The role and scope come from the log. The verified log, the
checkpoint and the grant (now the server's Grant JSON) are cached in the
vault database's meta, never synced, so a vault unlocks offline with the
same checks.

New error kinds KeyChanged (the username is in the message),
MemberLogMismatch (rollback, fork or bad signature) and KeysMismatch.
Online failures that aren't verification failures fall back to the cache.

New vaults and Move to Server get a random CAK (key 2) and a genesis
committing to both keys; the repository is built with real VaultKeys.
Move to Server uploads credentials re-framed under the new CAK (CKs kept);
the local rows are re-framed without queueing when the vault takes the
server keys (finish, convert, or its next unlock). A legacy vault's owner
posts the genesis (key 1, derived CAK 1) on first unlock; a log_conflict
fetches the other device's. Backups of a server vault re-frame credentials
under the derived CAK so the Local copy can read them.

ServerEngine sends the repository's key id and implements holds_key.
core-store gains Repository::reframed_credentials.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 4: feat(ffi): manage vault members, roles, scopes and fingerprints

**Files:**
- Modify `crates/core-store/src/keys.rs`
- Modify `crates/core-store/src/repository.rs`
- Modify `crates/ffi/src/error.rs`
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_account.rs`
- Create `crates/ffi/src/server_members.rs`
- Create `crates/ffi/src/server_members_tests.rs`
- Modify `crates/ffi/src/server_testing.rs`
- Modify `crates/ffi/src/server_trust.rs`
- Modify `crates/ffi/src/server_trust_tests.rs`

**Interfaces:**
- Consumes: Task 3's `fetch_trust`, `PinStore`; `Repository::credential_keys(&[Uuid])` (added here).
- Produces (Swift-facing, names fixed for Plan P4): `MemberRole`, `CredentialScope::{All, None, Selected { credential_ids }}`, `KeyTrust::{New, Verified, KeyChanged}`, `FingerprintInfo { digits, qr_payload }`, `MemberInfo`, `MembersInfo { members, my_role, rotation_due, rotating }`, `UserCandidate`, `CredentialChoice`; `ServerAccount::vault_members(entry_id) -> VaultMembers` with `list`, `search_users`, `add`, `change`, `remove`, `leave`, `my_fingerprint`, `mark_verified`, `verify_qr`, `credentials`, `credential_sharing`, `set_credential_sharing`; `ErrorKind::{LastManager, NotAllowed}`; `PinStore::set_verified -> SetVerified::{Done, NoPin, Changed}`.
- Rotation hook for Task 5: `VaultMembers::rotate_vault(&self, reason: RotationReason)`, `RotationReason::{DerivedCak, Narrowed, Removed}`; in this task DerivedCak fails and the others do nothing.

**Tests:** three accounts against the in-process server: add, change, remove and leave; Manager forces scope All; last-Manager refusals; a changed pin refuses add and change; `verify_qr` match and mismatch; credential sharing round trip.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/core-store/src/keys.rs b/crates/core-store/src/keys.rs
index 844a12fa16cfd3a72950593dffdef96e817588d2..61ef2923d3b4008fe8ab0c4c0ae92ce12d959d3c 100644
--- a/crates/core-store/src/keys.rs
+++ b/crates/core-store/src/keys.rs
@@ -146,6 +146,31 @@ mod tests {
         assert_eq!(editor.store().get(b.id).unwrap().unwrap(), before);
     }
 
+    #[test]
+    fn credential_keys_are_handed_out_for_live_keyed_credentials_only() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        let (a, b) = (cred("a"), cred("b"));
+        owner.save_credential(&a, 1).unwrap();
+        owner.save_credential(&b, 1).unwrap();
+        let keys = owner.credential_keys(&[a.id, b.id]).unwrap();
+        assert_eq!(keys[&a.id].as_bytes(), ck_of(&owner, a.id).as_bytes());
+        assert_eq!(keys.len(), 2);
+        assert!(matches!(
+            owner.credential_keys(&[Uuid::new_v4()]),
+            Err(RepoError::Unresealable(_))
+        ));
+        owner.delete_record(b.id, RTYPE_CREDENTIAL, 2).unwrap();
+        assert!(matches!(
+            owner.credential_keys(&[b.id]),
+            Err(RepoError::Unresealable(id)) if id == b.id
+        ));
+        // A holder of one CK can hand out only that one.
+        let cks = HashMap::from([(a.id, ck_of(&owner, a.id))]);
+        let editor = repo(owner.into_store(), VaultKeys::new(vk, 1).with_cks(cks));
+        assert!(editor.credential_keys(&[a.id]).is_ok());
+    }
+
     #[test]
     fn a_ck_only_edit_keeps_the_ck_and_the_wrapped_frame() {
         let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 11ad57f6f9097dcde568f0d9b7f8b3db120daf5e..428c4a315c290b192f7cf021a7add4791c8ef9ac 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -657,6 +657,22 @@ impl Repository {
         })
     }
 
+    /// The Credential Key of each live keyed credential in `ids`, to seal to a
+    /// member with a Selected scope and to commit to in the log. Each is
+    /// opened as when reading the credential: with our CAK, or the CK we were
+    /// granted. A credential that is missing, deleted, in the old unkeyed
+    /// format or unreadable with our keys is [`RepoError::Unresealable`].
+    pub fn credential_keys(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, VaultKey>, RepoError> {
+        let mut out = HashMap::new();
+        for id in ids {
+            let held = self
+                .stored_credential_key(*id)
+                .ok_or(RepoError::Unresealable(*id))?;
+            out.insert(*id, held.ck);
+        }
+        Ok(out)
+    }
+
     /// Opens a keyed frame's CK: with our CAK when its id matches the frame's,
     /// else with the CK we were granted for this credential.
     pub(crate) fn credential_key(
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index 0888cb5df644bda20d83e3c09eb0a02e3a27894a..e7c006ddd068944d58b95e8d104a0397add21c1c 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -52,6 +52,12 @@ pub enum ErrorKind {
     /// The keys the server holds for this member don't match the commitments
     /// in the vault's signed member list. The vault does not open.
     KeysMismatch,
+    /// The change would leave the vault without a Manager (removing, demoting
+    /// or leaving as the only one). Make someone else a Manager first.
+    LastManager,
+    /// This member's role doesn't allow that (the server or the vault's
+    /// access rules refused it).
+    NotAllowed,
 }
 
 /// The only error type that crosses into Swift. `message` is user-presentable.
@@ -115,6 +121,18 @@ impl HaloError {
         )
     }
 
+    pub(crate) fn last_manager() -> Self {
+        Self::new(
+            ErrorKind::LastManager,
+            "A vault needs at least one Manager. Make someone else a Manager first.",
+            false,
+        )
+    }
+
+    pub(crate) fn not_allowed(message: &str) -> Self {
+        Self::new(ErrorKind::NotAllowed, message, false)
+    }
+
     pub(crate) fn in_use(message: String) -> Self {
         Self::new(ErrorKind::InUse, message, false)
     }
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 4001c993f8017fdcd6e3fa4cbb3f8ad058d67150..24a7d2c4caa3eb37c76682acfed3b3b683459b36 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -20,6 +20,9 @@ mod registry;
 mod server_account;
 #[cfg(test)]
 mod server_e2e;
+mod server_members;
+#[cfg(test)]
+mod server_members_tests;
 mod server_move;
 #[cfg(test)]
 mod server_testing;
@@ -56,6 +59,10 @@ pub use server_account::{
     server_invite_info, KeyPairSetup, ServerAccount, ServerAccountInfo, ServerAccountListener,
     ServerInvite, ServerSignIn, ServerSignedIn, ServerStatus, ServerVaultInfo,
 };
+pub use server_members::{
+    CredentialChoice, CredentialScope, FingerprintInfo, KeyTrust, MemberInfo, MemberRole,
+    MembersInfo, UserCandidate, VaultMembers,
+};
 pub use server_move::ServerMoveProgress;
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 7f163fd1e322325aa3868de78dee576be726d89f..0965f54579f4863b6da49971ecd927b6b0345177 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -367,9 +367,29 @@ pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
             ErrorCode::WeakPassword | ErrorCode::BadRequest => {
                 HaloError::new(K::Invalid, error.message, false)
             }
-            ErrorCode::NotFound | ErrorCode::InviteInvalid => {
+            ErrorCode::NotFound | ErrorCode::InviteInvalid | ErrorCode::NotAMember => {
                 HaloError::new(K::NotFound, error.message, false)
             }
+            ErrorCode::Forbidden => {
+                HaloError::not_allowed("Your role in this vault doesn't allow that.")
+            }
+            ErrorCode::LastManager => HaloError::last_manager(),
+            ErrorCode::RotationRequired => HaloError::new(
+                K::Invalid,
+                "This vault's keys must be rotated before that change.",
+                false,
+            ),
+            ErrorCode::LogConflict => HaloError::new(
+                K::Unexpected,
+                "The vault's member list changed meanwhile. Try again.",
+                true,
+            ),
+            // The server's keys for the person differ from the ones signed.
+            ErrorCode::KeyMismatch => HaloError::new(
+                K::KeyChanged,
+                "That person's key differs from the one the server holds. Look them up again.",
+                false,
+            ),
             _ => HaloError::new(K::Unexpected, error.message, true),
         },
     }
@@ -757,6 +777,13 @@ impl ServerAccount {
         self.shared.account_id()
     }
 
+    /// Another handle on the same account, for objects that outlive a call.
+    pub(crate) fn handle(&self) -> Arc<ServerAccount> {
+        Arc::new(ServerAccount {
+            shared: self.shared.clone(),
+        })
+    }
+
     /// Stops syncing a vault that is about to be removed or locked for good.
     pub(crate) fn detach(&self, core: &Arc<HaloCore>) {
         self.shared.detach(core);
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
new file mode 100644
index 0000000000000000000000000000000000000000..acf82eff67187e1cbb1f0ac2521428bfcfa9426f
--- /dev/null
+++ b/crates/ffi/src/server_members.rs
@@ -0,0 +1,972 @@
+//! Managing a shared vault's members from the app (shared-vault spec §2,
+//! §4.4, §6.1, §6.3, §7): who is in the vault, their role and scope, and the
+//! fingerprints used to check that the keys belong to the people they name.
+//!
+//! [`VaultMembers`] is what the Members screen holds. Every call that reads or
+//! changes the member list first fetches the vault's signed log and grant and
+//! verifies them as opening the vault does ([`ServerAccount::fetch_trust`]:
+//! checkpoint, pins, commitments), so what it shows and signs is never just
+//! the server's word. The members and their keys come from the verified log;
+//! the server's `GET /members` only adds usernames and which members are
+//! *departed* (an administrator cut them off; a Manager's app signs their
+//! `remove` in the next rotation).
+//!
+//! # Changing members
+//!
+//! `add`, `change`, `remove`, `leave` and `set_credential_sharing` sign one
+//! entry on top of the verified head and post it. A `log_conflict` (another
+//! Manager appended first) is retried once from a fresh fetch.
+//!
+//! - **Add** needs the person's keys: from their pin, which a
+//!   [`VaultMembers::search_users`] made, refreshed from the server first. A
+//!   pin whose keys changed refuses ([`ErrorKind::KeyChanged`]); nothing is
+//!   sealed to them.
+//! - **Sealing** comes from the unlocked vault's current keys: the VK always,
+//!   the CAK for scope All once it is no longer derived, and each chosen
+//!   credential's key for a Selected scope (opened from the credential's own
+//!   frame). The entry commits to the credential keys.
+//! - **Rotations** are [`VaultMembers::rotate_vault`]'s job (a hook that the
+//!   rotation task implements). Narrowing a scope and removing a member only
+//!   post the entry (the server marks the rotation due) and then ask the hook;
+//!   leaving the derived CAK (§6.3) must rotate *before* the first Selected or
+//!   None member, so the hook's failure stops that change.
+
+use std::collections::{BTreeMap, HashMap};
+use std::sync::Arc;
+
+use halo_core_store::{RepoError, VaultKeys};
+use halo_core_vault::{
+    commit_credential_key, fingerprint, seal_cak, seal_credential_key, seal_vault_key, Fingerprint,
+    UserKeyPair, UserPublicKeys, CAK_DERIVED_KEY_ID,
+};
+use halo_server_api::{
+    AppendLogRequest, Blob, ErrorCode, GrantKeys, LeaveRequest, SealedCk, UserOut,
+};
+use halo_vault_log::{
+    CkCommitment, EntryBody, LogEntry, LogState, PublicKeys, Role, Scope, UnsignedEntry,
+};
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::HaloCore;
+use crate::server_account::{from_client, ServerAccount};
+use crate::server_trust::{now_secs, Fetched, Pin, PinCheck, PinStore, SetVerified};
+
+// --- Swift-facing types ----------------------------------------------------------
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum MemberRole {
+    Viewer,
+    Editor,
+    Manager,
+}
+
+/// Which credentials a member can read.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
+pub enum CredentialScope {
+    All,
+    None,
+    /// Exactly these credentials (ids from `VaultMembers::credentials`).
+    Selected {
+        credential_ids: Vec<String>,
+    },
+}
+
+/// What this device knows about a person's keys.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum KeyTrust {
+    /// Pinned on first sight, not compared in person yet.
+    New,
+    /// Compared in person or by QR.
+    Verified,
+    /// The keys differ from the ones pinned: blocking.
+    KeyChanged,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct FingerprintInfo {
+    /// Six groups of five digits, "12345 67890 ...".
+    pub digits: String,
+    /// What the QR code holds (`halo-fp:<user id>:<hex>`).
+    pub qr_payload: String,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct MemberInfo {
+    pub user_id: String,
+    pub username: String,
+    pub role: MemberRole,
+    pub scope: CredentialScope,
+    pub trust: KeyTrust,
+    pub fingerprint: FingerprintInfo,
+    pub is_me: bool,
+    /// An administrator cut this member off; their removal is pending.
+    pub departed: bool,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct MembersInfo {
+    pub members: Vec<MemberInfo>,
+    pub my_role: MemberRole,
+    /// The server wants the vault's keys rotated (someone was removed or
+    /// narrowed).
+    pub rotation_due: bool,
+    /// This device is rotating the vault's keys now (always false until the
+    /// rotation task lands).
+    pub rotating: bool,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct UserCandidate {
+    pub user_id: String,
+    pub username: String,
+    pub trust: KeyTrust,
+    pub fingerprint: FingerprintInfo,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct CredentialChoice {
+    pub id: String,
+    pub name: String,
+}
+
+fn role_out(role: Role) -> MemberRole {
+    match role {
+        Role::Viewer => MemberRole::Viewer,
+        Role::Editor => MemberRole::Editor,
+        Role::Manager => MemberRole::Manager,
+    }
+}
+
+fn role_in(role: MemberRole) -> Role {
+    match role {
+        MemberRole::Viewer => Role::Viewer,
+        MemberRole::Editor => Role::Editor,
+        MemberRole::Manager => Role::Manager,
+    }
+}
+
+fn scope_out(scope: &Scope) -> CredentialScope {
+    match scope {
+        Scope::All => CredentialScope::All,
+        Scope::None => CredentialScope::None,
+        Scope::Selected(ids) => CredentialScope::Selected {
+            credential_ids: ids.iter().map(Uuid::to_string).collect(),
+        },
+    }
+}
+
+/// The log's scope for what the app chose: ids parsed, sorted and de-duplicated
+/// (the log's canonical form).
+fn scope_in(scope: CredentialScope) -> Result<Scope, HaloError> {
+    Ok(match scope {
+        CredentialScope::All => Scope::All,
+        CredentialScope::None => Scope::None,
+        CredentialScope::Selected { credential_ids } => {
+            let mut ids = credential_ids
+                .iter()
+                .map(|id| Uuid::parse_str(id).map_err(|_| HaloError::not_found()))
+                .collect::<Result<Vec<_>, _>>()?;
+            ids.sort();
+            ids.dedup();
+            Scope::Selected(ids)
+        }
+    })
+}
+
+fn parse_user(id: &str) -> Result<Uuid, HaloError> {
+    Uuid::parse_str(id).map_err(|_| HaloError::not_found())
+}
+
+fn fingerprint_info(user: Uuid, keys: &UserPublicKeys) -> FingerprintInfo {
+    let fp: Fingerprint = fingerprint(keys);
+    FingerprintInfo {
+        digits: fp.display(),
+        qr_payload: fp.qr_payload(user),
+    }
+}
+
+fn public_of(keys: &PublicKeys) -> UserPublicKeys {
+    UserPublicKeys {
+        x25519: keys.x25519,
+        ed25519: keys.ed25519,
+    }
+}
+
+fn trust_of(pin: Option<&Pin>) -> KeyTrust {
+    match pin {
+        Some(p) if p.changed.is_some() => KeyTrust::KeyChanged,
+        Some(p) if p.verified => KeyTrust::Verified,
+        _ => KeyTrust::New,
+    }
+}
+
+// --- the object ------------------------------------------------------------------
+
+/// The members screen of one server vault. Get it from
+/// `ServerAccount.vault_members(entry_id)`; the vault must be unlocked for
+/// every call but `my_fingerprint`, `mark_verified`, `verify_qr` and
+/// `search_users`. Calls block on the network and verify the vault's log
+/// first, so they fail like opening the vault does (`KeyChanged`,
+/// `MemberLogMismatch`, `KeysMismatch`, or `ServerUnreachable` offline).
+#[derive(uniffi::Object)]
+pub struct VaultMembers {
+    account: Arc<ServerAccount>,
+    core: Arc<HaloCore>,
+    vault: Uuid,
+    me: UserPublicKeys,
+}
+
+#[uniffi::export]
+impl ServerAccount {
+    /// The members screen of the server vault `entry_id`. Needs the account's
+    /// key pair unlocked.
+    pub fn vault_members(&self, entry_id: String) -> Result<Arc<VaultMembers>, HaloError> {
+        let registry = self.registry()?;
+        if !registry
+            .server_entries(&self.account_id())
+            .iter()
+            .any(|e| e.id == entry_id)
+        {
+            return Err(HaloError::not_found());
+        }
+        let core = registry.core(entry_id)?;
+        let vault = core.header_vault_id().ok_or_else(HaloError::not_found)?;
+        let me = self.keys_copy()?.public();
+        Ok(Arc::new(VaultMembers {
+            account: self.handle(),
+            core,
+            vault,
+            me,
+        }))
+    }
+}
+
+/// A verified view of the vault to build one change from.
+pub(crate) struct Fresh {
+    state: LogState,
+    /// The unlocked vault's keys.
+    keys: VaultKeys,
+    me: UserKeyPair,
+    pins: PinStore,
+}
+
+/// Why [`VaultMembers::rotate_vault`] is asked to rotate.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub(crate) enum RotationReason {
+    /// §6.3: the CAK is still the derived one and the next change gives
+    /// someone Selected or None. Must finish *before* that change.
+    DerivedCak,
+    /// A member's scope was just narrowed (the server set `rotation_due`).
+    Narrowed,
+    /// A member was just removed (the server set `rotation_due`).
+    Removed,
+}
+
+/// What to post for a change.
+#[derive(Clone)]
+pub(crate) enum Posting {
+    Append(AppendLogRequest),
+    Leave(LeaveRequest),
+}
+
+/// One attempt of a change, built from a fresh, verified vault.
+pub(crate) enum Step {
+    /// Post this, then ask for the rotation if there is a reason.
+    Post(Posting, Option<RotationReason>),
+    /// The vault already is as asked.
+    Nothing,
+    /// Something changed under us (a rotation ran): build again from a fresh fetch.
+    Again,
+}
+
+fn sign(me: &UserKeyPair, unsigned: UnsignedEntry) -> Result<LogEntry, HaloError> {
+    let failed = |e| HaloError::invalid(&format!("Couldn't sign the member list entry: {e}"));
+    let message = unsigned.signing_message().map_err(failed)?;
+    unsigned.into_signed(me.sign(&message)).map_err(failed)
+}
+
+fn only_manager(state: &LogState, user: Uuid) -> bool {
+    state.is_manager(user)
+        && state
+            .members
+            .iter()
+            .all(|(id, m)| *id == user || m.role != Role::Manager)
+}
+
+fn stale() -> HaloError {
+    HaloError::new(
+        ErrorKind::Invalid,
+        "The vault's keys changed meanwhile. Try again.",
+        true,
+    )
+}
+
+impl VaultMembers {
+    /// Fetches and verifies the log and grant, caches them, and pairs them
+    /// with the unlocked vault's keys.
+    fn refresh(&self) -> Result<Fresh, HaloError> {
+        let keys = self
+            .core
+            .with_unlocked(|repo, _, _, _| Ok(repo.keys().clone()))?;
+        let me = self.account.keys_copy()?;
+        let stored = self.core.stored_trust()?;
+        let Fetched { verified, cache } =
+            self.account
+                .fetch_trust(self.vault, &stored, Some(&self.core), &me)?;
+        self.core.save_trust_cache(&cache, self.account.user_id())?;
+        if keys.key_id != verified.state.key_id {
+            return Err(stale());
+        }
+        Ok(Fresh {
+            state: verified.state,
+            keys,
+            me,
+            pins: self.account.pins()?,
+        })
+    }
+
+    fn my_id(&self) -> Uuid {
+        self.account.user_id()
+    }
+
+    fn require_manager(&self, fresh: &Fresh) -> Result<(), HaloError> {
+        if fresh.state.is_manager(self.my_id()) {
+            Ok(())
+        } else {
+            Err(HaloError::not_allowed("Only a Manager can do that."))
+        }
+    }
+
+    /// The rotation hook (rotation task). Called with the reason a rotation
+    /// is wanted.
+    ///
+    /// - `DerivedCak` runs *before* a change and must leave the vault with a
+    ///   random CAK, or fail: the change then isn't made.
+    /// - `Narrowed` and `Removed` run after the entry is posted, when the
+    ///   server already has `rotation_due`; the caller ignores an error (the
+    ///   rotation is retried at the next open).
+    ///
+    /// Until rotation lands it refuses the first and does nothing for the
+    /// others.
+    pub(crate) fn rotate_vault(&self, reason: RotationReason) -> Result<(), HaloError> {
+        match reason {
+            RotationReason::DerivedCak => Err(HaloError::new(
+                ErrorKind::Unexpected,
+                "Key rotation isn't available yet, so this vault can't be shared with limited access.",
+                false,
+            )),
+            RotationReason::Narrowed | RotationReason::Removed => Ok(()),
+        }
+    }
+
+    /// Builds a change from a fresh, verified vault and posts it. A
+    /// `log_conflict` is retried once, and so is a rotation that ran first
+    /// ([`Step::Again`]), each from a fresh fetch. Returns whether an entry
+    /// was posted.
+    pub(crate) fn mutate(
+        &self,
+        build: impl Fn(&Fresh) -> Result<Step, HaloError>,
+    ) -> Result<bool, HaloError> {
+        let (mut conflicts, mut again) = (0, 0);
+        loop {
+            let fresh = self.refresh()?;
+            match build(&fresh)? {
+                Step::Nothing => return Ok(false),
+                Step::Again => {
+                    again += 1;
+                    if again > 1 {
+                        return Err(stale());
+                    }
+                }
+                Step::Post(posting, then) => {
+                    if self.post(&posting)? {
+                        if let Some(reason) = then {
+                            // Posted: a rotation failing now is retried at the next open.
+                            let _ = self.rotate_vault(reason);
+                        }
+                        return Ok(true);
+                    }
+                    conflicts += 1;
+                    if conflicts > 1 {
+                        return Err(HaloError::new(
+                            ErrorKind::Unexpected,
+                            "The member list keeps changing. Try again.",
+                            true,
+                        ));
+                    }
+                }
+            }
+        }
+    }
+
+    /// Posts; false on `log_conflict`.
+    fn post(&self, posting: &Posting) -> Result<bool, HaloError> {
+        let vault = self.vault;
+        let sent = self.account.call_raw(|api, access| {
+            let posting = posting.clone();
+            async move {
+                match posting {
+                    Posting::Append(r) => api.append_log(&access, vault, &r).await.map(|_| ()),
+                    Posting::Leave(r) => api.leave(&access, vault, &r).await,
+                }
+            }
+        })?;
+        match sent {
+            Ok(()) => Ok(true),
+            Err(e) if e.code() == Some(ErrorCode::LogConflict) => Ok(false),
+            Err(e) => Err(from_client(e, &self.account.host())),
+        }
+    }
+
+    /// The keys to seal to `user` for an add: their pin, refreshed from a
+    /// search by the name the pin holds. A changed pin refuses.
+    fn candidate_keys(&self, pins: &PinStore, user: Uuid) -> Result<PublicKeys, HaloError> {
+        let pin = pins
+            .get(user)?
+            .ok_or_else(|| HaloError::invalid("Look this person up first."))?;
+        if let Some(name) = pin.username.clone() {
+            let found = self
+                .account
+                .call(|api, access| {
+                    let name = name.clone();
+                    async move { api.users(&access, &name).await }
+                })?
+                .users
+                .into_iter()
+                .find(|u| u.id == user);
+            // Not found (disabled, or beyond the first results): the pin
+            // stands, and the server checks the keys against its own.
+            if let Some(u) = found {
+                self.observe(&[u])?;
+            }
+        }
+        let pin = pins
+            .get(user)?
+            .ok_or_else(|| HaloError::invalid("Look this person up first."))?;
+        if pin.changed.is_some() {
+            return Err(HaloError::key_changed(
+                pin.username.as_deref().unwrap_or("This person"),
+            ));
+        }
+        Ok(PublicKeys {
+            x25519: pin
+                .x25519
+                .as_bytes()
+                .try_into()
+                .map_err(|_| HaloError::not_found())?,
+            ed25519: pin
+                .ed25519
+                .as_bytes()
+                .try_into()
+                .map_err(|_| HaloError::not_found())?,
+        })
+    }
+
+    /// Pins (or compares) search results, and returns each result's check.
+    fn observe(&self, users: &[UserOut]) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
+        let mut seen = BTreeMap::new();
+        let mut names = HashMap::new();
+        for u in users {
+            let Ok(keys) = UserPublicKeys::from_slices(
+                u.public_x25519.as_bytes(),
+                u.public_ed25519.as_bytes(),
+            ) else {
+                continue;
+            };
+            seen.insert(
+                u.id,
+                PublicKeys {
+                    x25519: keys.x25519,
+                    ed25519: keys.ed25519,
+                },
+            );
+            names.insert(u.id, u.username.clone());
+        }
+        self.account.pins()?.observe_all(&seen, &names)
+    }
+
+    /// The sealed keys and credential-key commitments for `user` (with
+    /// `keys`) holding `scope`, from the unlocked vault's current keys.
+    fn seal_for(
+        &self,
+        fresh: &Fresh,
+        user: Uuid,
+        keys: &PublicKeys,
+        scope: &Scope,
+    ) -> Result<(GrantKeys, Vec<CkCommitment>), HaloError> {
+        let to = public_of(keys);
+        let vault = self.vault;
+        let wrapped_vk =
+            seal_vault_key(&to, vault, user, &fresh.keys.vk).map_err(HaloError::from_vault)?;
+        let mut grant = GrantKeys {
+            user_id: user,
+            wrapped_vk: Blob(wrapped_vk),
+            wrapped_cak: None,
+            wrapped_cks: Vec::new(),
+        };
+        let mut commits = Vec::new();
+        match scope {
+            Scope::All => {
+                if fresh.state.cak_key_id != CAK_DERIVED_KEY_ID {
+                    let (_, cak) = fresh
+                        .keys
+                        .cak
+                        .as_ref()
+                        .filter(|(id, _)| *id == fresh.state.cak_key_id)
+                        .ok_or_else(stale)?;
+                    let sealed = seal_cak(&to, vault, user, cak).map_err(HaloError::from_vault)?;
+                    grant.wrapped_cak = Some(Blob(sealed));
+                }
+            }
+            Scope::None => {}
+            Scope::Selected(ids) => {
+                let cks = self.core.with_unlocked(|repo, _, _, _| {
+                    repo.credential_keys(ids).map_err(|e| match e {
+                        RepoError::Unresealable(_) => HaloError::invalid(
+                            "One of those credentials can't be shared. Pick from the vault's credentials.",
+                        ),
+                        other => HaloError::from_repo(other),
+                    })
+                })?;
+                for id in ids {
+                    let ck = &cks[id];
+                    let sealed = seal_credential_key(&to, vault, user, *id, ck)
+                        .map_err(HaloError::from_vault)?;
+                    grant.wrapped_cks.push(SealedCk {
+                        credential_id: *id,
+                        sealed: Blob(sealed),
+                    });
+                    commits.push(CkCommitment {
+                        credential_id: *id,
+                        commitment: commit_credential_key(ck, vault, *id),
+                    });
+                }
+            }
+        }
+        Ok((grant, commits))
+    }
+
+    /// An `add` (`adding`) or a `change` of `user` to `role` and `scope`,
+    /// with the keys that scope needs sealed to `keys`.
+    fn grant_step(
+        &self,
+        fresh: &Fresh,
+        user: Uuid,
+        keys: PublicKeys,
+        role: Role,
+        scope: Scope,
+        adding: bool,
+    ) -> Result<Step, HaloError> {
+        // A Manager always holds every credential.
+        let scope = if role == Role::Manager {
+            Scope::All
+        } else {
+            scope
+        };
+        if fresh.state.cak_key_id == CAK_DERIVED_KEY_ID && scope != Scope::All {
+            // §6.3: everyone with the VK can derive this CAK.
+            self.rotate_vault(RotationReason::DerivedCak)?;
+            return Ok(Step::Again);
+        }
+        let narrowed = !adding
+            && fresh
+                .state
+                .member(user)
+                .is_some_and(|m| m.scope.narrowed_by(&scope));
+        let (grant, ck_commits) = self.seal_for(fresh, user, &keys, &scope)?;
+        let body = if adding {
+            EntryBody::Add {
+                user,
+                keys,
+                role,
+                scope,
+                ck_commits,
+            }
+        } else {
+            EntryBody::Change {
+                user,
+                role,
+                scope,
+                ck_commits,
+            }
+        };
+        let entry = sign(
+            &fresh.me,
+            fresh.state.next_entry(self.my_id(), now_secs(), body),
+        )?;
+        Ok(Step::Post(
+            Posting::Append(AppendLogRequest {
+                entry: Blob(entry.to_bytes().to_vec()),
+                grant: Some(grant),
+            }),
+            narrowed.then_some(RotationReason::Narrowed),
+        ))
+    }
+
+    pub(crate) fn change_step(
+        &self,
+        fresh: &Fresh,
+        user: Uuid,
+        role: Role,
+        scope: &Scope,
+    ) -> Result<Step, HaloError> {
+        self.require_manager(fresh)?;
+        let member = fresh.state.member(user).ok_or_else(HaloError::not_found)?;
+        if let Some(pin) = fresh.pins.get(user)? {
+            if pin.changed.is_some() {
+                return Err(HaloError::key_changed(
+                    pin.username.as_deref().unwrap_or("This person"),
+                ));
+            }
+        }
+        if role != Role::Manager && only_manager(&fresh.state, user) {
+            return Err(HaloError::last_manager());
+        }
+        let wanted = if role == Role::Manager {
+            &Scope::All
+        } else {
+            scope
+        };
+        if member.role == role && member.scope == *wanted {
+            return Ok(Step::Nothing);
+        }
+        self.grant_step(fresh, user, member.keys, role, wanted.clone(), false)
+    }
+
+    fn change_to(&self, user: Uuid, role: Role, scope: &Scope) -> Result<bool, HaloError> {
+        self.mutate(|fresh| self.change_step(fresh, user, role, scope))
+    }
+}
+
+#[uniffi::export]
+impl VaultMembers {
+    /// The vault's members with their trust state, as verified now.
+    pub fn list(&self) -> Result<MembersInfo, HaloError> {
+        let fresh = self.refresh()?;
+        let vault = self.vault;
+        let listed = self
+            .account
+            .call(|api, access| async move { api.members(&access, vault).await })?;
+        let names: HashMap<Uuid, (String, bool)> = listed
+            .members
+            .into_iter()
+            .map(|m| (m.user_id, (m.username, m.admin_removed)))
+            .collect();
+        let me = self.my_id();
+        let mut members = Vec::new();
+        for (id, member) in &fresh.state.members {
+            let pin = fresh.pins.get(*id)?;
+            let (served, departed) = names.get(id).cloned().unwrap_or_default();
+            let username = if served.is_empty() {
+                pin.as_ref()
+                    .and_then(|p| p.username.clone())
+                    .unwrap_or_default()
+            } else {
+                served
+            };
+            members.push(MemberInfo {
+                user_id: id.to_string(),
+                username,
+                role: role_out(member.role),
+                scope: scope_out(&member.scope),
+                trust: if *id == me {
+                    KeyTrust::Verified
+                } else {
+                    trust_of(pin.as_ref())
+                },
+                fingerprint: fingerprint_info(*id, &public_of(&member.keys)),
+                is_me: *id == me,
+                departed,
+            });
+        }
+        members.sort_by(|a, b| {
+            a.username
+                .to_lowercase()
+                .cmp(&b.username.to_lowercase())
+                .then(a.user_id.cmp(&b.user_id))
+        });
+        let my_role = fresh
+            .state
+            .member(me)
+            .map(|m| role_out(m.role))
+            .ok_or_else(HaloError::log_mismatch)?;
+        Ok(MembersInfo {
+            members,
+            my_role,
+            rotation_due: listed.rotation_due,
+            rotating: false,
+        })
+    }
+
+    /// Users whose names start with `query` (not you), pinned on first sight.
+    /// A person whose keys differ from their pin shows as `KeyChanged`.
+    pub fn search_users(&self, query: String) -> Result<Vec<UserCandidate>, HaloError> {
+        let query = query.trim().to_owned();
+        if query.is_empty() {
+            return Ok(Vec::new());
+        }
+        let found = self
+            .account
+            .call(|api, access| {
+                let query = query.clone();
+                async move { api.users(&access, &query).await }
+            })?
+            .users;
+        let users: Vec<UserOut> = found.into_iter().filter(|u| u.id != self.my_id()).collect();
+        let checks = self.observe(&users)?;
+        let pins = self.account.pins()?;
+        let mut out = Vec::new();
+        for u in users {
+            let Some(check) = checks.get(&u.id) else {
+                continue;
+            };
+            let Ok(keys) = UserPublicKeys::from_slices(
+                u.public_x25519.as_bytes(),
+                u.public_ed25519.as_bytes(),
+            ) else {
+                continue;
+            };
+            let trust = match check {
+                PinCheck::Changed => KeyTrust::KeyChanged,
+                PinCheck::New => KeyTrust::New,
+                PinCheck::Match => trust_of(pins.get(u.id)?.as_ref()),
+            };
+            out.push(UserCandidate {
+                user_id: u.id.to_string(),
+                username: u.username,
+                trust,
+                fingerprint: fingerprint_info(u.id, &keys),
+            });
+        }
+        Ok(out)
+    }
+
+    /// Adds `user_id` (look them up with `search_users` first) as `role` with
+    /// `scope`, sealing the keys that scope needs. A Manager always gets scope
+    /// All. `KeyChanged` refuses a person whose keys changed;
+    /// `NotAllowed` is for non-Managers.
+    pub fn add(
+        &self,
+        user_id: String,
+        role: MemberRole,
+        scope: CredentialScope,
+    ) -> Result<(), HaloError> {
+        let user = parse_user(&user_id)?;
+        let (role, scope) = (role_in(role), scope_in(scope)?);
+        self.mutate(|fresh| {
+            self.require_manager(fresh)?;
+            if fresh.state.member(user).is_some() {
+                return Err(HaloError::invalid("That person is already a member."));
+            }
+            let keys = self.candidate_keys(&fresh.pins, user)?;
+            self.grant_step(fresh, user, keys, role, scope.clone(), true)
+        })?;
+        Ok(())
+    }
+
+    /// Changes a member's role and scope. Narrowing the scope cuts access at
+    /// once and asks for a key rotation. Demoting the only Manager is
+    /// `LastManager`.
+    pub fn change(
+        &self,
+        user_id: String,
+        role: MemberRole,
+        scope: CredentialScope,
+    ) -> Result<(), HaloError> {
+        let user = parse_user(&user_id)?;
+        self.change_to(user, role_in(role), &scope_in(scope)?)?;
+        Ok(())
+    }
+
+    /// Removes a member and asks for a key rotation.
+    pub fn remove(&self, user_id: String) -> Result<(), HaloError> {
+        let user = parse_user(&user_id)?;
+        if user == self.my_id() {
+            return Err(HaloError::invalid("Use Leave Vault to remove yourself."));
+        }
+        self.mutate(|fresh| {
+            self.require_manager(fresh)?;
+            if fresh.state.member(user).is_none() {
+                return Err(HaloError::not_found());
+            }
+            let entry = sign(
+                &fresh.me,
+                fresh
+                    .state
+                    .next_entry(self.my_id(), now_secs(), EntryBody::Remove { user }),
+            )?;
+            Ok(Step::Post(
+                Posting::Append(AppendLogRequest {
+                    entry: Blob(entry.to_bytes().to_vec()),
+                    grant: None,
+                }),
+                Some(RotationReason::Removed),
+            ))
+        })?;
+        Ok(())
+    }
+
+    /// Leaves the vault (signs your own removal). The only Manager can't
+    /// (`LastManager`). The server then tells this device the vault is gone.
+    pub fn leave(&self) -> Result<(), HaloError> {
+        let me = self.my_id();
+        self.mutate(|fresh| {
+            if only_manager(&fresh.state, me) {
+                return Err(HaloError::last_manager());
+            }
+            let entry = sign(
+                &fresh.me,
+                fresh
+                    .state
+                    .next_entry(me, now_secs(), EntryBody::Remove { user: me }),
+            )?;
+            Ok(Step::Post(
+                Posting::Leave(LeaveRequest {
+                    entry: Blob(entry.to_bytes().to_vec()),
+                }),
+                None,
+            ))
+        })?;
+        Ok(())
+    }
+
+    /// Your own fingerprint, for the other person to compare.
+    pub fn my_fingerprint(&self) -> FingerprintInfo {
+        fingerprint_info(self.my_id(), &self.me)
+    }
+
+    /// Marks a person's pinned key as compared in person. `KeyChanged` if
+    /// their key changed; `NotFound` if this device has no pin for them.
+    pub fn mark_verified(&self, user_id: String) -> Result<(), HaloError> {
+        let user = parse_user(&user_id)?;
+        let pins = self.account.pins()?;
+        match pins.set_verified(user, true)? {
+            SetVerified::Done => Ok(()),
+            SetVerified::NoPin => Err(HaloError::not_found()),
+            SetVerified::Changed => Err(HaloError::key_changed(
+                pins.get(user)?
+                    .and_then(|p| p.username)
+                    .as_deref()
+                    .unwrap_or("This person"),
+            )),
+        }
+    }
+
+    /// A scanned QR code: true (and the person is marked verified) when it
+    /// matches the key pinned for them, false when it doesn't or they have
+    /// no unchanged pin. `Invalid` when it isn't a Halo fingerprint code.
+    pub fn verify_qr(&self, payload: String) -> Result<bool, HaloError> {
+        let (user, scanned) = Fingerprint::parse_qr(payload.trim())
+            .ok_or_else(|| HaloError::invalid("That isn't a Halo fingerprint code."))?;
+        let pins = self.account.pins()?;
+        let Some(pin) = pins.get(user)? else {
+            return Ok(false);
+        };
+        let Ok(pinned) = UserPublicKeys::from_slices(pin.x25519.as_bytes(), pin.ed25519.as_bytes())
+        else {
+            return Ok(false);
+        };
+        if fingerprint(&pinned) != scanned {
+            return Ok(false);
+        }
+        Ok(pins.set_verified(user, true)? == SetVerified::Done)
+    }
+
+    /// The vault's credentials by name, for the scope picker.
+    pub fn credentials(&self) -> Result<Vec<CredentialChoice>, HaloError> {
+        self.core.with_unlocked(|_, _, credentials, _| {
+            let mut out: Vec<CredentialChoice> = credentials
+                .values()
+                .map(|c| CredentialChoice {
+                    id: c.id.to_string(),
+                    name: c.name.clone(),
+                })
+                .collect();
+            out.sort_by(|a, b| {
+                a.name
+                    .to_lowercase()
+                    .cmp(&b.name.to_lowercase())
+                    .then(a.id.cmp(&b.id))
+            });
+            Ok(out)
+        })
+    }
+
+    /// The members with a Selected scope that holds the credential.
+    pub fn credential_sharing(&self, credential_id: String) -> Result<Vec<String>, HaloError> {
+        let id = Uuid::parse_str(&credential_id).map_err(|_| HaloError::not_found())?;
+        let fresh = self.refresh()?;
+        Ok(fresh
+            .state
+            .members
+            .iter()
+            .filter(|(_, m)| matches!(&m.scope, Scope::Selected(ids) if ids.contains(&id)))
+            .map(|(user, _)| user.to_string())
+            .collect())
+    }
+
+    /// Makes `user_ids` the members with a Selected (or no) scope who hold
+    /// the credential, posting one `change` entry per member affected: those
+    /// added get its key, those dropped lose it (a narrowing, so a rotation
+    /// follows). Members who read every credential always hold it and are
+    /// left alone; anyone else listed must be a member.
+    pub fn set_credential_sharing(
+        &self,
+        credential_id: String,
+        user_ids: Vec<String>,
+    ) -> Result<(), HaloError> {
+        let id = Uuid::parse_str(&credential_id).map_err(|_| HaloError::not_found())?;
+        let wanted = user_ids
+            .iter()
+            .map(|u| parse_user(u))
+            .collect::<Result<Vec<_>, _>>()?;
+        let fresh = self.refresh()?;
+        self.require_manager(&fresh)?;
+        self.core.with_unlocked(|repo, _, _, _| {
+            repo.credential_keys(&[id])
+                .map(|_| ())
+                .map_err(|_| HaloError::not_found())
+        })?;
+        if let Some(stranger) = wanted.iter().find(|u| fresh.state.member(**u).is_none()) {
+            return Err(HaloError::invalid(&format!(
+                "{stranger} isn't a member of this vault."
+            )));
+        }
+        let limited: Vec<(Uuid, Role)> = fresh
+            .state
+            .members
+            .iter()
+            .filter(|(_, m)| !matches!(m.scope, Scope::All))
+            .map(|(u, m)| (*u, m.role))
+            .collect();
+        for (user, role) in limited {
+            let hold = wanted.contains(&user);
+            self.mutate(|fresh| {
+                let Some(member) = fresh.state.member(user) else {
+                    return Ok(Step::Nothing);
+                };
+                let mut ids = match &member.scope {
+                    Scope::Selected(ids) => ids.clone(),
+                    Scope::None | Scope::All => Vec::new(),
+                };
+                if hold == ids.contains(&id) || matches!(member.scope, Scope::All) {
+                    return Ok(Step::Nothing);
+                }
+                if hold {
+                    ids.push(id);
+                    ids.sort();
+                } else {
+                    ids.retain(|c| *c != id);
+                }
+                let scope = if ids.is_empty() {
+                    Scope::None
+                } else {
+                    Scope::Selected(ids)
+                };
+                self.change_step(fresh, user, role, &scope)
+            })?;
+        }
+        Ok(())
+    }
+}
diff --git a/crates/ffi/src/server_members_tests.rs b/crates/ffi/src/server_members_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..988c7a36bc3e80bcc63adb9b54699ebc6250a3f1
--- /dev/null
+++ b/crates/ffi/src/server_members_tests.rs
@@ -0,0 +1,696 @@
+//! Managing a shared vault's members end to end, against the in-process
+//! server with three accounts: ada (who creates the vault and manages it),
+//! bob and cy.
+
+use std::cell::Cell;
+use std::collections::{BTreeMap, HashMap};
+use std::sync::Arc;
+
+use halo_core_store::VaultKeys;
+use halo_core_vault::{derive_cak, fingerprint, UserKeyPair, VaultKey};
+use halo_server_api::{ApiError, ErrorCode};
+use halo_sync_http::ClientError;
+use uuid::Uuid;
+
+use crate::server_account::from_client;
+use crate::server_members::{Step, VaultMembers};
+use crate::server_testing::{eventually, Device, Harness};
+use crate::server_trust::test_vault;
+use crate::server_trust_tests::{create_legacy_vault, sealed_vk_for};
+use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
+use crate::{
+    CredentialInput, CredentialScope, ErrorKind, HaloCore, HaloError, KeyTrust, MemberRole,
+    MembersInfo, SecretInput, ServerAccount, VaultEntry,
+};
+
+fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
+    r.err().expect("expected an error").kind()
+}
+
+fn add_credential(core: &HaloCore, name: &str) -> String {
+    core.create_credential(CredentialInput {
+        name: name.into(),
+        username: "root".into(),
+        domain: None,
+        secret: SecretInput::Password {
+            password: "hunter2".into(),
+        },
+    })
+    .unwrap()
+}
+
+fn credential_names(core: &HaloCore) -> Vec<String> {
+    core.credentials()
+        .unwrap()
+        .into_iter()
+        .map(|c| c.name)
+        .collect()
+}
+
+struct Trio {
+    h: Harness,
+    entry: VaultEntry,
+    ada: Arc<ServerAccount>,
+    bob: Arc<ServerAccount>,
+    cy: Arc<ServerAccount>,
+    cy_user: halo_server::testing::TestUser,
+    d_ada: Device,
+    d_bob: Device,
+    d_cy: Device,
+    ada_core: Arc<HaloCore>,
+    /// Ada's members screen.
+    m: Arc<VaultMembers>,
+    root: String,
+    db: String,
+}
+
+fn account_of(
+    h: &Harness,
+    user: &halo_server::testing::TestUser,
+    device: &Device,
+) -> Arc<ServerAccount> {
+    let account = h.sign_in_as(user, device).account;
+    account.setup_key_pair("pw".into()).unwrap();
+    account
+}
+
+/// Ada's vault "Team" with two credentials; bob and cy have key pairs.
+fn trio() -> Trio {
+    let h = Harness::new();
+    let (bob_u, cy_u) = (h.add_user("bob"), h.add_user("cy"));
+    let (d_ada, d_bob, d_cy) = (
+        Device::new("Mac"),
+        Device::new("Bob's Mac"),
+        Device::new("Cy's Mac"),
+    );
+    let ada = account_of(&h, &h.user, &d_ada);
+    let bob = account_of(&h, &bob_u, &d_bob);
+    let cy = account_of(&h, &cy_u, &d_cy);
+    let entry = ada.create_vault("Team".into()).unwrap();
+    let ada_core = d_ada.registry.core(entry.id.clone()).unwrap();
+    let root = add_credential(&ada_core, "root login");
+    let db = add_credential(&ada_core, "db login");
+    let m = ada.vault_members(entry.id.clone()).unwrap();
+    Trio {
+        h,
+        entry,
+        ada,
+        bob,
+        cy,
+        cy_user: cy_u,
+        d_ada,
+        d_bob,
+        d_cy,
+        ada_core,
+        m,
+        root,
+        db,
+    }
+}
+
+impl Trio {
+    fn id(account: &ServerAccount) -> String {
+        account.user_id().to_string()
+    }
+
+    /// Ada looks the person up and adds them.
+    fn add(
+        &self,
+        who: &ServerAccount,
+        role: MemberRole,
+        scope: CredentialScope,
+    ) -> Result<(), HaloError> {
+        let name = if who.user_id() == self.bob.user_id() {
+            "bob"
+        } else {
+            "cy"
+        };
+        self.m.search_users(name.into())?;
+        self.m.add(Self::id(who), role, scope)
+    }
+
+    fn info(&self) -> MembersInfo {
+        self.m.list().unwrap()
+    }
+
+    fn member(&self, who: &ServerAccount) -> Option<crate::MemberInfo> {
+        let id = Self::id(who);
+        self.info().members.into_iter().find(|m| m.user_id == id)
+    }
+
+    fn log_len(&self) -> usize {
+        self.ada_core.stored_trust().unwrap().log.len()
+    }
+
+    /// The person attaches the vault and waits for its records.
+    fn attach(
+        &self,
+        who: &ServerAccount,
+        device: &Device,
+        names: &[&str],
+    ) -> (VaultEntry, Arc<HaloCore>) {
+        let entry = who.attach_vault(self.entry.id.clone()).unwrap();
+        let core = device.registry.core(entry.id.clone()).unwrap();
+        eventually("the records arrived", || credential_names(&core) == names);
+        (entry, core)
+    }
+}
+
+fn all() -> CredentialScope {
+    CredentialScope::All
+}
+
+fn selected(ids: &[&String]) -> CredentialScope {
+    CredentialScope::Selected {
+        credential_ids: ids.iter().map(|s| (*s).clone()).collect(),
+    }
+}
+
+#[test]
+fn searching_pins_people_and_leaves_out_the_searcher() {
+    let t = trio();
+    assert!(t.m.search_users("  ".into()).unwrap().is_empty());
+    assert!(
+        t.m.search_users("a".into()).unwrap().is_empty(),
+        "ada is not offered to ada"
+    );
+    let found = t.m.search_users("B".into()).unwrap();
+    assert_eq!(found.len(), 1);
+    let bob = &found[0];
+    assert_eq!((bob.username.as_str(), bob.trust), ("bob", KeyTrust::New));
+    assert_eq!(bob.user_id, Trio::id(&t.bob));
+    assert_eq!(bob.fingerprint.digits.split(' ').count(), 6);
+    assert!(bob
+        .fingerprint
+        .qr_payload
+        .starts_with(&format!("halo-fp:{}:", bob.user_id)));
+    // Pinned on first sight, unverified, with the name for later messages.
+    let pin = t.ada.pins().unwrap().get(t.bob.user_id()).unwrap().unwrap();
+    assert!(!pin.verified);
+    assert_eq!(pin.username.as_deref(), Some("bob"));
+    // The same keys again are still "New" until compared.
+    assert_eq!(
+        t.m.search_users("bo".into()).unwrap()[0].trust,
+        KeyTrust::New
+    );
+    // My own fingerprint is the one others see for me.
+    let mine = t.m.my_fingerprint();
+    assert_eq!(mine.digits.split(' ').count(), 6);
+    assert!(mine.qr_payload.contains(&Trio::id(&t.ada)));
+}
+
+#[test]
+fn a_viewer_is_added_listed_verified_and_cannot_manage() {
+    let t = trio();
+    let before = t.info();
+    assert_eq!(before.my_role, MemberRole::Manager);
+    assert_eq!(before.members.len(), 1);
+    assert!(before.members[0].is_me && before.members[0].trust == KeyTrust::Verified);
+    assert!(!before.rotation_due && !before.rotating);
+
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    assert_eq!(
+        kind(t.add(&t.bob, MemberRole::Editor, all())),
+        ErrorKind::Invalid
+    );
+    let info = t.info();
+    assert_eq!(info.members.len(), 2);
+    let bob = t.member(&t.bob).unwrap();
+    assert_eq!(
+        (
+            bob.username.as_str(),
+            bob.role,
+            &bob.scope,
+            bob.trust,
+            bob.is_me,
+            bob.departed
+        ),
+        (
+            "bob",
+            MemberRole::Viewer,
+            &CredentialScope::All,
+            KeyTrust::New,
+            false,
+            false
+        )
+    );
+    assert!(!info.rotation_due);
+
+    // Bob opens the vault (verifying the log with ada's entry) and reads it.
+    let (entry, core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let bob_m = t.bob.vault_members(entry.id).unwrap();
+    let theirs = bob_m.list().unwrap();
+    assert_eq!(theirs.my_role, MemberRole::Viewer);
+    assert_eq!(theirs.members.len(), 2);
+    assert!(theirs
+        .members
+        .iter()
+        .any(|m| m.is_me && m.username == "bob"));
+    assert!(core.status().unwrap().unreadable == 0);
+    // A Viewer can't manage anyone.
+    let cy_id = Trio::id(&t.cy);
+    bob_m.search_users("cy".into()).unwrap();
+    assert_eq!(
+        kind(bob_m.add(cy_id.clone(), MemberRole::Viewer, all())),
+        ErrorKind::NotAllowed
+    );
+    assert_eq!(kind(bob_m.remove(Trio::id(&t.ada))), ErrorKind::NotAllowed);
+    assert_eq!(
+        kind(bob_m.change(Trio::id(&t.ada), MemberRole::Viewer, all())),
+        ErrorKind::NotAllowed
+    );
+    assert_eq!(t.log_len(), 2);
+
+    // Verifying: a QR of bob's own key marks him; another key doesn't.
+    let bobs_qr = bob_m.my_fingerprint().qr_payload;
+    let other = fingerprint(&UserKeyPair::generate().public()).qr_payload(t.bob.user_id());
+    assert!(!t.m.verify_qr(other).unwrap());
+    assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::New);
+    let stranger = fingerprint(&UserKeyPair::generate().public()).qr_payload(Uuid::new_v4());
+    assert!(!t.m.verify_qr(stranger).unwrap());
+    assert_eq!(kind(t.m.verify_qr("nonsense".into())), ErrorKind::Invalid);
+    assert!(t.m.verify_qr(bobs_qr).unwrap());
+    assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::Verified);
+    // Marking by hand, and for someone this device never saw.
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    t.m.mark_verified(Trio::id(&t.cy)).unwrap();
+    assert_eq!(t.member(&t.cy).unwrap().trust, KeyTrust::Verified);
+    assert_eq!(
+        kind(t.m.mark_verified(Uuid::new_v4().to_string())),
+        ErrorKind::NotFound
+    );
+    assert_eq!(kind(t.m.mark_verified("nope".into())), ErrorKind::NotFound);
+}
+
+#[test]
+fn a_selected_scope_holds_only_the_chosen_credentials_and_sharing_edits_it() {
+    let t = trio();
+    let choices = t.m.credentials().unwrap();
+    assert_eq!(
+        choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
+        ["db login", "root login"]
+    );
+    assert_eq!(choices[1].id, t.root);
+
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root, &t.root]))
+        .unwrap();
+    let cy = t.member(&t.cy).unwrap();
+    assert_eq!(cy.scope, selected(&[&t.root]));
+    // Cy's vault holds one credential: the server never serves the other.
+    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    assert_eq!(cy_core.status().unwrap().unreadable, 0);
+    assert_eq!(
+        t.m.credential_sharing(t.root.clone()).unwrap(),
+        [Trio::id(&t.cy)]
+    );
+    assert!(t.m.credential_sharing(t.db.clone()).unwrap().is_empty());
+
+    // Sharing the other one grants cy its key; the next unlock reads both.
+    t.m.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy), Trio::id(&t.ada)])
+        .unwrap();
+    assert_eq!(
+        t.m.credential_sharing(t.db.clone()).unwrap(),
+        [Trio::id(&t.cy)]
+    );
+    let mut both = vec![t.root.clone(), t.db.clone()];
+    both.sort();
+    match t.member(&t.cy).unwrap().scope {
+        CredentialScope::Selected { mut credential_ids } => {
+            credential_ids.sort();
+            assert_eq!(credential_ids, both);
+        }
+        other => panic!("{other:?}"),
+    }
+    assert!(!t.info().rotation_due);
+    // A device that attaches now gets both keys with its grant. (The first
+    // device's cursor is past the hidden record: re-pulling after a widening is
+    // the members_changed handling of the rotation task.)
+    let d_cy2 = Device::new("Cy's iPhone");
+    let cy2 = t.h.sign_in_as(&t.cy_user, &d_cy2).account;
+    cy2.unlock_key_pair("pw".into()).unwrap();
+    let second = cy2.attach_vault(t.entry.id.clone()).unwrap();
+    let second_core = d_cy2.registry.core(second.id).unwrap();
+    eventually("the second device reads both", || {
+        credential_names(&second_core) == ["db login", "root login"]
+    });
+    // Sharing again is a no-op: no new entry.
+    let len = t.log_len();
+    t.m.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy)])
+        .unwrap();
+    assert_eq!(t.log_len(), len);
+
+    // Dropping one narrows cy's scope, which makes a rotation due.
+    t.m.set_credential_sharing(t.root.clone(), vec![]).unwrap();
+    assert_eq!(t.member(&t.cy).unwrap().scope, selected(&[&t.db]));
+    assert!(t.info().rotation_due);
+    // Dropping the last one leaves scope None.
+    t.m.set_credential_sharing(t.db.clone(), vec![]).unwrap();
+    assert_eq!(t.member(&t.cy).unwrap().scope, CredentialScope::None);
+
+    // A member with no scope can be given one credential.
+    t.m.set_credential_sharing(t.root.clone(), vec![Trio::id(&t.cy)])
+        .unwrap();
+    assert_eq!(t.member(&t.cy).unwrap().scope, selected(&[&t.root]));
+
+    // Strangers and unknown credentials are refused.
+    assert_eq!(
+        kind(t.m.set_credential_sharing(t.root.clone(), vec![Trio::id(&t.bob)])),
+        ErrorKind::Invalid
+    );
+    assert_eq!(
+        kind(t.m.set_credential_sharing(Uuid::new_v4().to_string(), vec![])),
+        ErrorKind::NotFound
+    );
+    assert_eq!(
+        kind(t.add(
+            &t.bob,
+            MemberRole::Viewer,
+            selected(&[&Uuid::new_v4().to_string()])
+        )),
+        ErrorKind::Invalid
+    );
+    assert_eq!(
+        t.m.credential_sharing("nope".into()).unwrap_err().kind(),
+        ErrorKind::NotFound
+    );
+}
+
+#[test]
+fn roles_and_scopes_change_and_the_last_manager_stays() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let bob_id = Trio::id(&t.bob);
+    t.m.change(bob_id.clone(), MemberRole::Editor, all())
+        .unwrap();
+    assert_eq!(t.member(&t.bob).unwrap().role, MemberRole::Editor);
+    // Asking for what is already so posts nothing.
+    let len = t.log_len();
+    t.m.change(bob_id.clone(), MemberRole::Editor, all())
+        .unwrap();
+    assert_eq!(t.log_len(), len);
+    // A Manager always holds everything.
+    t.m.change(bob_id.clone(), MemberRole::Manager, CredentialScope::None)
+        .unwrap();
+    let bob = t.member(&t.bob).unwrap();
+    assert_eq!(
+        (bob.role, bob.scope),
+        (MemberRole::Manager, CredentialScope::All)
+    );
+    // A role change alone needs no rotation; narrowing the scope does.
+    t.m.change(bob_id.clone(), MemberRole::Viewer, all())
+        .unwrap();
+    assert!(!t.info().rotation_due);
+    t.m.change(bob_id.clone(), MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    assert!(t.info().rotation_due);
+    t.m.change(bob_id.clone(), MemberRole::Viewer, all())
+        .unwrap();
+    assert_eq!(t.member(&t.bob).unwrap().scope, CredentialScope::All);
+
+    // Ada is the only Manager: she can't demote herself, leave or be removed.
+    let ada_id = Trio::id(&t.ada);
+    assert_eq!(
+        kind(t.m.change(ada_id.clone(), MemberRole::Editor, all())),
+        ErrorKind::LastManager
+    );
+    assert_eq!(kind(t.m.leave()), ErrorKind::LastManager);
+    assert_eq!(kind(t.m.remove(ada_id)), ErrorKind::Invalid);
+    // Not a member, nor an id.
+    assert_eq!(
+        kind(t.m.change(Trio::id(&t.cy), MemberRole::Viewer, all())),
+        ErrorKind::NotFound
+    );
+    assert_eq!(
+        kind(t.m.change("x".into(), MemberRole::Viewer, all())),
+        ErrorKind::NotFound
+    );
+    // With a second Manager she can step down.
+    t.m.change(bob_id, MemberRole::Manager, all()).unwrap();
+    t.m.change(Trio::id(&t.ada), MemberRole::Editor, all())
+        .unwrap();
+    assert_eq!(t.m.list().unwrap().my_role, MemberRole::Editor);
+}
+
+#[test]
+fn removing_and_leaving_end_membership() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
+    let cy_m = t.cy.vault_members(cy_entry.id.clone()).unwrap();
+    assert_eq!(t.info().members.len(), 3);
+
+    t.m.remove(Trio::id(&t.bob)).unwrap();
+    assert!(t.member(&t.bob).is_none());
+    assert!(t.info().rotation_due);
+    assert_eq!(kind(t.m.remove(Trio::id(&t.bob))), ErrorKind::NotFound);
+    assert_eq!(kind(t.m.remove(Trio::id(&t.ada))), ErrorKind::Invalid);
+
+    // A member leaves with their own signed removal.
+    cy_m.leave().unwrap();
+    assert_eq!(t.info().members.len(), 1);
+    eventually("cy was told the vault is gone", || {
+        t.d_cy.listener.gone.lock().unwrap().contains(&cy_entry.id)
+    });
+    assert!(t.info().members[0].is_me);
+}
+
+#[test]
+fn a_changed_key_refuses_to_add_and_to_verify() {
+    let t = trio();
+    // This device pinned other keys for cy earlier.
+    let other = UserKeyPair::generate().public();
+    let seen = BTreeMap::from([(
+        t.cy.user_id(),
+        halo_vault_log::PublicKeys {
+            x25519: other.x25519,
+            ed25519: other.ed25519,
+        },
+    )]);
+    t.ada
+        .pins()
+        .unwrap()
+        .observe_all(&seen, &HashMap::from([(t.cy.user_id(), "cy".to_owned())]))
+        .unwrap();
+    assert_eq!(
+        t.m.search_users("cy".into()).unwrap()[0].trust,
+        KeyTrust::KeyChanged
+    );
+
+    let err =
+        t.m.add(Trio::id(&t.cy), MemberRole::Viewer, all())
+            .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::KeyChanged);
+    assert!(err.to_string().contains("cy"), "{err}");
+    assert_eq!(t.log_len(), 1, "nothing was signed");
+    assert!(t.member(&t.cy).is_none());
+    assert_eq!(
+        kind(t.m.mark_verified(Trio::id(&t.cy))),
+        ErrorKind::KeyChanged
+    );
+    // Even a scan of cy's real key doesn't verify the pinned one.
+    let real = t.cy.keys_copy().unwrap().public();
+    assert!(!t
+        .m
+        .verify_qr(fingerprint(&real).qr_payload(t.cy.user_id()))
+        .unwrap());
+    // Someone never looked up can't be added either.
+    assert_eq!(
+        kind(t.m.add(Uuid::new_v4().to_string(), MemberRole::Viewer, all())),
+        ErrorKind::Invalid
+    );
+}
+
+#[test]
+fn a_changed_key_of_a_member_shows_in_the_list_and_blocks_changes() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    // Bob's pinned keys on this device are replaced behind the app's back.
+    let mut file: serde_json::Value =
+        serde_json::from_slice(&std::fs::read(t.d_ada.dir.path().join("pins.json")).unwrap())
+            .unwrap();
+    let account = t.ada.account_id();
+    let bob_pin = &mut file["accounts"][account.as_str()][Trio::id(&t.bob)];
+    bob_pin["x25519"] = serde_json::to_value(halo_server_api::Blob(vec![9; 32])).unwrap();
+    std::fs::write(
+        t.d_ada.dir.path().join("pins.json"),
+        serde_json::to_vec(&file).unwrap(),
+    )
+    .unwrap();
+    // Bob never signed an entry, so the vault stays open and shows the warning.
+    assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::KeyChanged);
+    assert_eq!(
+        kind(t.m.change(Trio::id(&t.bob), MemberRole::Editor, all())),
+        ErrorKind::KeyChanged
+    );
+    // Removing them is the way out.
+    t.m.remove(Trio::id(&t.bob)).unwrap();
+}
+
+#[test]
+fn a_derived_cak_vault_cannot_give_limited_access_without_a_rotation() {
+    let t = trio();
+    let h = &t.h;
+    let ada = t.ada.user_id();
+    let me = t.ada.keys_copy().unwrap();
+    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
+    create_legacy_vault(h, vault, ada, sealed_vk_for(&t.ada, vault, &vk));
+    let registry = t.ada.registry().unwrap();
+    let entry = registry
+        .add_server_entry(vault, &h.server.url(), &t.ada.account_id(), "Legacy")
+        .unwrap();
+    let core = registry.core(entry.id.clone()).unwrap();
+    let (_, cache) = test_vault(&me, ada, vault);
+    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
+    core.create_server_vault(vault, derived, &cache, ada)
+        .unwrap();
+    add_credential(&core, "old login");
+    core.set_meta(META_SERVER_GRANT, Some(&sealed_vk_for(&t.ada, vault, &vk)))
+        .unwrap();
+    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
+        .unwrap();
+    core.set_meta(crate::server_trust::META_SERVER_LOG, None)
+        .unwrap();
+    core.set_meta(crate::server_trust::META_SERVER_CHECKPOINT, None)
+        .unwrap();
+    core.clone()
+        .sync()
+        .enable_server(&t.ada.sync_label())
+        .unwrap();
+    t.ada.attach(&entry.id, &core).unwrap();
+    eventually("the credential reached the server", || {
+        core.clone().sync().status().unwrap().pending == 0
+    });
+    core.lock();
+    // The owner's unlock posts the genesis (key 1, derived CAK 1).
+    t.ada.unlock_vault(entry.id.clone()).unwrap();
+    let m = t.ada.vault_members(entry.id.clone()).unwrap();
+    assert_eq!(core.stored_trust().unwrap().log.len(), 1);
+
+    // Everyone with the VK can derive this CAK, so limited scopes wait for
+    // a rotation: the change isn't made.
+    m.search_users("cy".into()).unwrap();
+    let err = m
+        .add(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
+        .unwrap_err();
+    assert!(err.to_string().contains("rotation"), "{err}");
+    let err = m.add(
+        Trio::id(&t.cy),
+        MemberRole::Editor,
+        selected(&[&"x".to_owned()]),
+    );
+    assert!(err.is_err());
+    assert_eq!(core.stored_trust().unwrap().log.len(), 1);
+    // Scope All needs no CAK of its own: the viewer derives it.
+    m.add(Trio::id(&t.cy), MemberRole::Viewer, all()).unwrap();
+    assert_eq!(m.list().unwrap().members.len(), 2);
+    let attached = t.cy.attach_vault(vault.to_string()).unwrap();
+    let cy_core = t.d_cy.registry.core(attached.id).unwrap();
+    eventually("cy reads it", || {
+        credential_names(&cy_core) == ["old login"]
+    });
+    // Narrowing cy to None would need the rotation too.
+    assert!(m
+        .change(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
+        .is_err());
+}
+
+#[test]
+fn a_log_conflict_is_retried_once() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (bob, cy) = (Trio::id(&t.bob), t.cy.user_id());
+    let all_scope = halo_vault_log::Scope::All;
+
+    // Another Manager appends between our fetch and our post: the stale
+    // entry is refused (log_conflict) and rebuilt from a fresh fetch.
+    let calls = Cell::new(0);
+    let posted =
+        t.m.mutate(|fresh| {
+            calls.set(calls.get() + 1);
+            let step =
+                t.m.change_step(fresh, cy, halo_vault_log::Role::Editor, &all_scope)?;
+            if calls.get() == 1 {
+                t.m.change(bob.clone(), MemberRole::Editor, all()).unwrap();
+            }
+            Ok(step)
+        })
+        .unwrap();
+    assert!(posted);
+    assert_eq!(calls.get(), 2);
+    assert_eq!(t.member(&t.cy).unwrap().role, MemberRole::Editor);
+    assert_eq!(t.member(&t.bob).unwrap().role, MemberRole::Editor);
+
+    // Twice in a row is reported, retryable.
+    let calls = Cell::new(0);
+    let err =
+        t.m.mutate(|fresh| {
+            calls.set(calls.get() + 1);
+            let step =
+                t.m.change_step(fresh, cy, halo_vault_log::Role::Viewer, &all_scope)?;
+            let role = if calls.get() % 2 == 1 {
+                MemberRole::Viewer
+            } else {
+                MemberRole::Editor
+            };
+            t.m.change(bob.clone(), role, all()).unwrap();
+            Ok(step)
+        })
+        .unwrap_err();
+    assert_eq!(calls.get(), 2);
+    assert_eq!(err.kind(), ErrorKind::Unexpected);
+    assert!(matches!(
+        err,
+        HaloError::Failed {
+            retryable: true,
+            ..
+        }
+    ));
+    // A step with nothing to do posts nothing.
+    assert!(!t.m.mutate(|_| Ok(Step::Nothing)).unwrap());
+}
+
+#[test]
+fn a_locked_vault_or_account_cannot_manage_members() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    t.ada_core.lock();
+    assert_eq!(kind(t.m.list()), ErrorKind::Locked);
+    assert_eq!(kind(t.m.credentials()), ErrorKind::Locked);
+    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
+    assert_eq!(t.m.list().unwrap().members.len(), 2);
+    assert_eq!(
+        kind(t.ada.vault_members("nope".into())),
+        ErrorKind::NotFound
+    );
+    assert_eq!(
+        kind(t.bob.vault_members(t.entry.id.clone())),
+        ErrorKind::NotFound
+    );
+    t.ada.lock_key_pair();
+    assert!(t.ada.vault_members(t.entry.id.clone()).is_err());
+}
+
+#[test]
+fn server_refusals_have_their_own_kinds() {
+    let api = |code| ClientError::Api {
+        status: 409,
+        error: ApiError::new(code, "no"),
+    };
+    let map = |code| from_client(api(code), "host").kind();
+    assert_eq!(map(ErrorCode::Forbidden), ErrorKind::NotAllowed);
+    assert_eq!(map(ErrorCode::LastManager), ErrorKind::LastManager);
+    assert_eq!(map(ErrorCode::KeyMismatch), ErrorKind::KeyChanged);
+    assert_eq!(map(ErrorCode::RotationRequired), ErrorKind::Invalid);
+    assert_eq!(map(ErrorCode::NotAMember), ErrorKind::NotFound);
+    let conflict = from_client(api(ErrorCode::LogConflict), "host");
+    assert!(matches!(
+        conflict,
+        HaloError::Failed {
+            kind: ErrorKind::Unexpected,
+            retryable: true,
+            ..
+        }
+    ));
+}
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
index 39e509e6192da2a520618d7e722ace871f408268..c68a6006c086ece449f9701b094544d290be27b9 100644
--- a/crates/ffi/src/server_testing.rs
+++ b/crates/ffi/src/server_testing.rs
@@ -27,16 +27,37 @@ impl Harness {
     }
 
     pub(crate) fn sign_in_form(&self, device: &str) -> ServerSignIn {
+        self.sign_in_form_for(&self.user, device)
+    }
+
+    pub(crate) fn sign_in_form_for(&self, user: &TestUser, device: &str) -> ServerSignIn {
         ServerSignIn {
             url: self.server.url(),
-            username: "ada".into(),
-            password: "password-1".into(),
-            totp: self.server.totp(&self.user),
+            username: user.username.clone(),
+            password: user.password.clone(),
+            totp: self.server.totp(user),
             device_name: device.into(),
             platform: "test".into(),
         }
     }
 
+    /// Another user of the server.
+    pub(crate) fn add_user(&self, username: &str) -> TestUser {
+        self.rt
+            .block_on(self.server.add_user(username, "password-1"))
+    }
+
+    /// `user` signs in on `device`.
+    pub(crate) fn sign_in_as(&self, user: &TestUser, device: &Device) -> ServerSignedIn {
+        let signed = device
+            .registry
+            .clone()
+            .sign_in_to_server(self.sign_in_form_for(user, &device.name))
+            .unwrap();
+        signed.account.set_listener(Some(device.listener.clone()));
+        signed
+    }
+
     pub(crate) fn sign_in(&self, device: &Device) -> ServerSignedIn {
         let signed = device
             .registry
diff --git a/crates/ffi/src/server_trust.rs b/crates/ffi/src/server_trust.rs
index e22deeeaee1fa467d870890060e1b908de88b34b..07b58b40d11ca70cef45dd2a115719ecebdf32c7 100644
--- a/crates/ffi/src/server_trust.rs
+++ b/crates/ffi/src/server_trust.rs
@@ -150,6 +150,16 @@ pub(crate) enum PinCheck {
     Changed,
 }
 
+/// What [`PinStore::set_verified`] did.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub(crate) enum SetVerified {
+    Done,
+    /// This device has no pin for the user.
+    NoPin,
+    /// The user's keys changed since they were pinned.
+    Changed,
+}
+
 #[derive(Serialize, Deserialize)]
 struct PinsFile {
     version: u32,
@@ -325,6 +335,33 @@ impl PinStore {
             .and_then(|pins| pins.get(&user).cloned()))
     }
 
+    /// Marks a pinned user as verified (or not). Nothing changes for a user
+    /// with no pin, or whose keys changed: they can't be verified, only
+    /// removed and added again.
+    pub(crate) fn set_verified(
+        &self,
+        user: Uuid,
+        verified: bool,
+    ) -> Result<SetVerified, HaloError> {
+        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
+        let mut file = self.read()?;
+        let Some(pin) = file
+            .accounts
+            .get_mut(&self.account_id)
+            .and_then(|pins| pins.get_mut(&user))
+        else {
+            return Ok(SetVerified::NoPin);
+        };
+        if pin.changed.is_some() {
+            return Ok(SetVerified::Changed);
+        }
+        if pin.verified != verified {
+            pin.verified = verified;
+            self.write(&file)?;
+        }
+        Ok(SetVerified::Done)
+    }
+
     /// True when some of `users` have no pin yet, or a pin without a username.
     fn lacks_names(&self, users: &BTreeSet<Uuid>) -> Result<bool, HaloError> {
         let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
@@ -977,6 +1014,29 @@ mod tests {
         assert!(!dir.path().join("pins.json.tmp").exists());
     }
 
+    #[test]
+    fn verified_is_set_only_on_an_unchanged_pin() {
+        let dir = tempfile::tempdir().unwrap();
+        let store = PinStore::new(dir.path(), "acct");
+        let a = Uuid::new_v4();
+        assert_eq!(store.set_verified(a, true).unwrap(), SetVerified::NoPin);
+        let seen = BTreeMap::from([(a, keys(1))]);
+        store.observe_all(&seen, &HashMap::new()).unwrap();
+        assert_eq!(store.set_verified(a, true).unwrap(), SetVerified::Done);
+        assert!(store.get(a).unwrap().unwrap().verified);
+        // Seen again, it stays verified; other keys block any further marking.
+        store.observe_all(&seen, &HashMap::new()).unwrap();
+        assert!(store.get(a).unwrap().unwrap().verified);
+        store
+            .observe_all(&BTreeMap::from([(a, keys(9))]), &HashMap::new())
+            .unwrap();
+        assert_eq!(store.set_verified(a, true).unwrap(), SetVerified::Changed);
+        assert_eq!(store.set_verified(a, false).unwrap(), SetVerified::Changed);
+        store.observe_all(&seen, &HashMap::new()).unwrap();
+        assert_eq!(store.set_verified(a, false).unwrap(), SetVerified::Done);
+        assert!(!store.get(a).unwrap().unwrap().verified);
+    }
+
     #[test]
     fn a_damaged_pins_file_is_refused_not_ignored() {
         let dir = tempfile::tempdir().unwrap();
diff --git a/crates/ffi/src/server_trust_tests.rs b/crates/ffi/src/server_trust_tests.rs
index 7f22309079d153cd3b5806e63901bb83337f1877..1c5dc9d5be9e7913d72ce7ce458a2cf75358ff91 100644
--- a/crates/ffi/src/server_trust_tests.rs
+++ b/crates/ffi/src/server_trust_tests.rs
@@ -102,7 +102,7 @@ fn two_devices() -> Two {
 }
 
 /// A slice 2 vault: a grant and no log.
-fn create_legacy_vault(h: &Harness, vault: Uuid, owner: Uuid, wrapped_vk: Vec<u8>) {
+pub(crate) fn create_legacy_vault(h: &Harness, vault: Uuid, owner: Uuid, wrapped_vk: Vec<u8>) {
     h.admin(
         h.server
             .state
@@ -117,7 +117,7 @@ fn create_legacy_vault(h: &Harness, vault: Uuid, owner: Uuid, wrapped_vk: Vec<u8
     .unwrap();
 }
 
-fn sealed_vk_for(a: &ServerAccount, vault: Uuid, vk: &VaultKey) -> Vec<u8> {
+pub(crate) fn sealed_vk_for(a: &ServerAccount, vault: Uuid, vk: &VaultKey) -> Vec<u8> {
     let public = a.keys_copy().unwrap().public();
     seal_vault_key(&public, vault, a.user_id(), vk).unwrap()
 }
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/core-store/src/keys.rs crates/core-store/src/repository.rs crates/ffi/src/error.rs crates/ffi/src/lib.rs crates/ffi/src/server_account.rs crates/ffi/src/server_members.rs crates/ffi/src/server_members_tests.rs crates/ffi/src/server_testing.rs crates/ffi/src/server_trust.rs crates/ffi/src/server_trust_tests.rs
git commit -m "$(cat <<'MSG'
feat(ffi): manage vault members, roles, scopes and fingerprints

Adds the Swift-facing VaultMembers object (ServerAccount.vault_members) with
list, search_users, add, change, remove, leave, my_fingerprint, mark_verified,
verify_qr, credentials, credential_sharing and set_credential_sharing, and the
MemberRole, CredentialScope, KeyTrust, FingerprintInfo, MemberInfo,
MembersInfo, UserCandidate and CredentialChoice types.

Every call first fetches and verifies the log and grant (fetch_trust) and
caches them. MembersInfo merges the verified log (roles, scopes, keys) with
GET /members (usernames, departed = admin_removed) and the pins (trust). Add
and change seal from the unlocked vault's current keys: the VK, the CAK for
scope All once it is not derived, and the chosen credentials' CKs, which
Repository::credential_keys now hands out. A changed pin refuses to add or
change (KeyChanged). log_conflict is retried once after refetching.

Also: PinStore::set_verified, ErrorKind::{LastManager, NotAllowed}, and server
codes forbidden, last_manager, rotation_required, log_conflict, key_mismatch
and not_a_member mapped in from_client.

Rotation hook (Task 5 implements it):
  VaultMembers::rotate_vault(&self, reason: RotationReason) -> Result<(), HaloError>
  RotationReason::{DerivedCak, Narrowed, Removed}
DerivedCak runs before an add or change to Selected/None while the CAK is
derived (spec 6.3) and currently fails with "Key rotation isn't available
yet", so that change is not made. Narrowed and Removed run after the entry is
posted (the server already set rotation_due); they do nothing for now and a
failure is ignored. MembersInfo.rotating is false until Task 5.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 5: feat(ffi): rotate shared-vault keys and follow rekeys

**Files:**
- Modify `crates/core-store/src/apply.rs`
- Modify `crates/core-store/src/keys.rs`
- Modify `crates/core-store/src/repository.rs`
- Modify `crates/core-store/src/sync.rs`
- Modify `crates/ffi/src/error.rs`
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_members.rs`
- Modify `crates/ffi/src/server_members_tests.rs`
- Create `crates/ffi/src/server_rotation.rs`
- Create `crates/ffi/src/server_rotation_tests.rs`
- Modify `crates/ffi/src/server_testing.rs`
- Modify `crates/ffi/src/server_trust_tests.rs`
- Modify `crates/ffi/src/server_vault.rs`
- Modify `crates/sync-http/src/driver.rs`
- Modify `crates/sync-http/src/loops.rs`
- Modify `crates/sync-http/tests/shared.rs`

**Interfaces:**
- Consumes: Tasks 1–4; `ApiClient` rotation calls; `VaultMembers::rotate_vault`.
- Produces:
  - rotation on a Manager's device (`server_rotation.rs`): new VK and CAK, fresh CKs from the log since the last rotate, signed removes for departed members, staging in batches of 200 records or 8 MiB, commit with fresh grants, retries on `changed_since_stage` (5) and `rotation_open` (backoff);
  - following on every device: `members_changed`, `rekeyed`, `stale_key` and a pull's `SyncError::NewKey` re-verify, then `Repository::rekey_local` reseals rows in place in one transaction with the cache; widening re-pulls; `ServerSync::repull(vault)`;
  - Swift-facing, **required**: `ServerAccountListener.members_changed(entry_id)`, `rotation_progress(entry_id, done, total)`, `vault_trust_problem(entry_id, TrustProblem::{KeyChanged { username }, LogMismatch, KeysMismatch})`; `MembersInfo.rotating`;
  - test hooks `Follow::pause_rotations`, `after_staging`.

**Tests:** removal then rotation (the removed user's old keys open none of the new records); a push during staging; an offline member catching up; the §6.3 path; widening re-pulls hidden records; a locked vault opens on cached keys then moves; a rotation never signs the Manager's own removal.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 8d54eaea86df4f08a3fdffcbdf82f02e10a9ae39..8a451d3e335c198739e850f7c5134718b02ddf74 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -156,7 +156,7 @@ impl Repository {
                 Merged::Changed
             });
         }
-        let mut row = self.seal_payload(remote.id, &remote.rtype, &merged)?;
+        let mut row = self.seal_merged(&remote_row, &merged)?;
         row.version = Some(remote.version.clone());
         self.store_mut().put_remote(&row)?;
         self.store_mut().requeue(remote.id, now_ms)?;
diff --git a/crates/core-store/src/keys.rs b/crates/core-store/src/keys.rs
index 61ef2923d3b4008fe8ab0c4c0ae92ce12d959d3c..aaa191efca7c8f0e6aa5ab436c8adf6fc87d0195 100644
--- a/crates/core-store/src/keys.rs
+++ b/crates/core-store/src/keys.rs
@@ -605,4 +605,132 @@ mod tests {
             .unwrap()
             .is_empty());
     }
+
+    #[test]
+    fn rekeying_locally_moves_every_readable_row_in_place_and_keeps_the_sync_state() {
+        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
+        let (mut r, a, b) = populated(&vk, vault, &pk);
+        r.store_mut().set_version(a.id, Some(b"v1")).unwrap();
+        let queued = r.store().outbox_count().unwrap();
+        let old_ck_a = ck_of(&r, a.id);
+        let overlay_before: Vec<_> = r
+            .store()
+            .all_records()
+            .unwrap()
+            .into_iter()
+            .filter(|row| row.rtype == RTYPE_OVERLAY)
+            .collect();
+
+        let (vk2, cak2, fresh_b) = (
+            VaultKey::generate(),
+            VaultKey::generate(),
+            VaultKey::generate(),
+        );
+        let new = VaultKeys::new(vk2, 2).with_cak(2, cak2).with_pk(pk.clone());
+        let new_cks = HashMap::from([(b.id, fresh_b.clone())]);
+        let moved = r
+            .rekey_local(new, &new_cks, &[("grant", Some(b"new")), ("old", None)])
+            .unwrap();
+        assert_eq!(moved, 6, "every live record but the overlay");
+
+        // The repository now holds the new keys and reads everything with them.
+        assert_eq!(r.key_id(), 2);
+        let loaded = r.load_credentials(3).unwrap();
+        assert_eq!((loaded.credentials.len(), loaded.unreadable), (2, 0));
+        assert_eq!(r.load_credential(a.id).unwrap(), Some(a.clone()));
+        assert_eq!(r.load_tree(3).unwrap().tree.iter().count(), 1);
+        assert_eq!(r.load_vault_settings().unwrap().unwrap().name, "Home");
+        assert_eq!(ck_of(&r, a.id).as_bytes(), old_ck_a.as_bytes());
+        assert_eq!(ck_of(&r, b.id).as_bytes(), fresh_b.as_bytes());
+        assert_eq!(frame_of(&r, a.id).0, 2);
+        // Versions and the outbox are as they were: an unsent edit is still
+        // unsent (now under the new key), and the overlay was left alone.
+        assert_eq!(
+            r.store().get(a.id).unwrap().unwrap().version.as_deref(),
+            Some(&b"v1"[..])
+        );
+        assert_eq!(r.store().outbox_count().unwrap(), queued);
+        let overlay_after: Vec<_> = r
+            .store()
+            .all_records()
+            .unwrap()
+            .into_iter()
+            .filter(|row| row.rtype == RTYPE_OVERLAY)
+            .collect();
+        assert_eq!(overlay_before, overlay_after);
+        assert_eq!(r.load_overlays().unwrap().len(), 1);
+        // The meta pairs went in with the rows.
+        assert_eq!(r.store().meta_get("grant").unwrap().unwrap(), b"new");
+    }
+
+    #[test]
+    fn a_ck_only_holder_rekeys_its_credentials_under_the_granted_keys_and_leaves_the_rest() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let mut owner = repo(Store::open_in_memory().unwrap(), full_keys(&vk, 1, vault));
+        let (a, b) = (cred("a"), cred("b"));
+        owner.save_credential(&a, 1).unwrap();
+        owner.save_credential(&b, 1).unwrap();
+        let cks = HashMap::from([(a.id, ck_of(&owner, a.id))]);
+        let mut editor = repo(owner.into_store(), VaultKeys::new(vk, 1).with_cks(cks));
+        let mut edited = a.clone();
+        edited.name = "a (unsent)".into();
+        editor.save_credential(&edited, 2).unwrap();
+        let frame_a = frame_of(&editor, a.id);
+        let b_row = editor.store().get(b.id).unwrap().unwrap();
+
+        // The rotation gave a a fresh key; b is no longer shared (and wasn't readable).
+        let fresh_a = VaultKey::generate();
+        let new = VaultKeys::new(VaultKey::generate(), 2)
+            .with_cks(HashMap::from([(a.id, fresh_a.clone())]));
+        assert_eq!(editor.rekey_local(new, &HashMap::new(), &[]).unwrap(), 1);
+        let loaded = editor.load_credentials(3).unwrap();
+        assert_eq!(loaded.credentials.len(), 1);
+        assert_eq!(loaded.credentials[0].name, "a (unsent)");
+        assert_eq!(ck_of(&editor, a.id).as_bytes(), fresh_a.as_bytes());
+        assert_eq!(frame_of(&editor, a.id), frame_a, "the stored frame is kept");
+        assert_eq!(editor.store().get(b.id).unwrap().unwrap(), b_row);
+        assert!(editor.store().outbox_count().unwrap() >= 1);
+    }
+
+    #[test]
+    fn resealing_for_a_rotation_can_be_limited_to_some_records() {
+        let (vk, vault, pk) = (VaultKey::generate(), Uuid::new_v4(), VaultKey::generate());
+        let (r, a, _) = populated(&vk, vault, &pk);
+        let new = VaultKeys::new(VaultKey::generate(), 2).with_cak(2, VaultKey::generate());
+        let only = std::collections::HashSet::from([a.id, Uuid::new_v4()]);
+        let some = r
+            .reseal_records_for_rotation(&new, &HashMap::new(), Some(&only))
+            .unwrap();
+        assert_eq!(some.iter().map(|x| x.id).collect::<Vec<_>>(), vec![a.id]);
+        let none = r
+            .reseal_records_for_rotation(&new, &HashMap::new(), Some(&Default::default()))
+            .unwrap();
+        assert!(none.is_empty());
+    }
+
+    #[test]
+    fn a_merge_keeps_the_servers_credential_key_not_ours() {
+        let (vk, vault) = (VaultKey::generate(), Uuid::new_v4());
+        let keys = full_keys(&vk, 1, vault);
+        let mut ours = repo(Store::open_in_memory().unwrap(), keys.clone());
+        let mut theirs = repo(Store::open_in_memory().unwrap(), keys);
+        let a = cred("a");
+        ours.save_credential(&a, 1).unwrap();
+        theirs.save_credential(&a, 1).unwrap();
+        let server_row = theirs.store().get(a.id).unwrap().unwrap();
+        // The same credential under two different keys, as after a rotation
+        // that gave it a fresh one.
+        assert_ne!(
+            ck_of(&ours, a.id).as_bytes(),
+            ck_of(&theirs, a.id).as_bytes()
+        );
+        let payload = theirs.payload(&server_row).unwrap();
+        let merged = ours.seal_merged(&server_row, &payload).unwrap();
+        ours.store_mut().put_remote(&merged).unwrap();
+        assert_eq!(
+            ck_of(&ours, a.id).as_bytes(),
+            ck_of(&theirs, a.id).as_bytes()
+        );
+        assert_eq!(ours.load_credential(a.id).unwrap(), Some(a));
+    }
 }
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 428c4a315c290b192f7cf021a7add4791c8ef9ac..4d2040bc5dbf40407770fcdb3e6c2740108895b6 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -6,7 +6,7 @@ use halo_core_model::{
 use halo_core_sync::{
     stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, SETTINGS_RULES, TRUST_RULES,
 };
-use std::collections::HashMap;
+use std::collections::{HashMap, HashSet};
 
 use halo_core_vault::{
     open, seal, unwrap_credential_key, wrap_credential_key, Envelope, RecordAad, VaultError,
@@ -234,7 +234,8 @@ impl Repository {
     }
 
     /// Swaps the key material, e.g. after a rotation committed. Stored rows
-    /// must already be sealed under the new keys (see [`Self::reseal_for_rotation`]).
+    /// must already be sealed under the new keys (see [`Self::rekey_local`], which
+    /// does both).
     pub fn set_keys(&mut self, keys: VaultKeys) {
         *self.keys = keys;
         self.legacy_unkeyed = false;
@@ -643,6 +644,11 @@ impl Repository {
     /// The CK (and its stored frame) of the keyed row for `id`, so edits keep one CK per credential.
     fn stored_credential_key(&self, id: Uuid) -> Option<HeldCk> {
         let row = self.store.get(id).ok()??;
+        self.held_credential_key(&row)
+    }
+
+    /// The CK (and frame) of a keyed credential `row`, when we can open it.
+    fn held_credential_key(&self, row: &RecordRow) -> Option<HeldCk> {
         if row.deleted
             || row.rtype != RTYPE_CREDENTIAL
             || row.schema != CREDENTIAL_KEYED_SCHEMA_VERSION
@@ -650,13 +656,38 @@ impl Repository {
             return None;
         }
         let frame = KeyedFrame::parse(&row.envelope).ok()?;
-        let ck = self.credential_key(id, &frame).ok()?;
+        let ck = self.credential_key(row.id, &frame).ok()?;
         Some(HeldCk {
             ck,
             frame: Some((frame.cak_key_id, frame.wrapped_ck.to_vec())),
         })
     }
 
+    /// [`Self::seal_payload`] for a merge of a local edit into the server's
+    /// copy `server`: a credential keeps the CK (and frame) of the server's
+    /// copy, which the other members hold, rather than ours. After a rotation
+    /// the two can differ (the server's has a fresh CK).
+    pub(crate) fn seal_merged(
+        &self,
+        server: &RecordRow,
+        payload: &Payload,
+    ) -> Result<RecordRow, RepoError> {
+        let held = (server.rtype == RTYPE_CREDENTIAL && !self.legacy_unkeyed)
+            .then(|| {
+                self.held_credential_key(server)
+                    .or_else(|| self.stored_credential_key(server.id))
+            })
+            .flatten();
+        seal_row(
+            &self.keys,
+            self.legacy_unkeyed,
+            server.id,
+            &server.rtype,
+            payload,
+            held,
+        )
+    }
+
     /// The Credential Key of each live keyed credential in `ids`, to seal to a
     /// member with a Selected scope and to commit to in the log. Each is
     /// opened as when reading the credential: with our CAK, or the CK we were
@@ -822,7 +853,7 @@ impl Repository {
     /// VK and key id, with credentials keyed under `new`'s CAK. A credential gets
     /// its CK from `new_cks` when present (a fresh CK for what the departed
     /// could read), else keeps its CK. Content and clocks are unchanged and the
-    /// store is not touched; stage the result, then [`Self::set_keys`] once the
+    /// store is not touched; stage the result, then [`Self::rekey_local`] once the
     /// commit lands. Overlays and tombstones are skipped.
     ///
     /// Needs the CAK in both key sets ([`RepoError::NeedsAllCredentials`] for
@@ -832,13 +863,28 @@ impl Repository {
         &self,
         new: &VaultKeys,
         new_cks: &HashMap<Uuid, VaultKey>,
+    ) -> Result<Vec<ResealedRecord>, RepoError> {
+        self.reseal_records_for_rotation(new, new_cks, None)
+    }
+
+    /// [`Self::reseal_for_rotation`] for the records in `only` (every one when
+    /// `None`): the restage after the server reports records that changed
+    /// since they were staged. Ids that aren't live records here are left out.
+    pub fn reseal_records_for_rotation(
+        &self,
+        new: &VaultKeys,
+        new_cks: &HashMap<Uuid, VaultKey>,
+        only: Option<&HashSet<Uuid>>,
     ) -> Result<Vec<ResealedRecord>, RepoError> {
         if new.cak.is_none() {
             return Err(RepoError::NeedsAllCredentials);
         }
         let mut out = Vec::new();
         for row in self.store.all_records()? {
-            if row.deleted || row.rtype == RTYPE_OVERLAY {
+            if row.deleted
+                || row.rtype == RTYPE_OVERLAY
+                || only.is_some_and(|ids| !ids.contains(&row.id))
+            {
                 continue;
             }
             if row.schema > SCHEMA_VERSION || !is_resealable(&row.rtype) {
@@ -876,6 +922,78 @@ impl Repository {
         Ok(out)
     }
 
+    /// Moves every stored record to the new keys after a rotation committed
+    /// (ours, or another Manager's that this member now follows), and installs
+    /// them, in one transaction together with `meta` (the new grant and log
+    /// the vault reopens from, and the like): a crash leaves either the old
+    /// keys with the old rows or the new keys with the new rows.
+    ///
+    /// Each live non-overlay record this device can read is re-encrypted under
+    /// `new`, keeping its content, clocks, server version and place in the
+    /// outbox, so an edit that hasn't been sent is sealed under the new key
+    /// too. Credentials keep their CK (a CK from `new_cks`, else from `new`'s
+    /// grant, else the one they have); with no CAK in `new` a credential keeps
+    /// its stored frame, as a CK-only holder's edit does. Rows this device can't
+    /// read (what it lost access to, a newer schema, an unknown type) stay
+    /// untouched and unreadable. The next pull replaces the rest with the
+    /// server's copies, which are under the new keys.
+    ///
+    /// Returns how many records were re-encrypted.
+    pub fn rekey_local(
+        &mut self,
+        new: VaultKeys,
+        new_cks: &HashMap<Uuid, VaultKey>,
+        meta: &[(&str, Option<&[u8]>)],
+    ) -> Result<usize, RepoError> {
+        let mut rows = Vec::new();
+        for row in self.store.all_records()? {
+            if row.deleted
+                || row.rtype == RTYPE_OVERLAY
+                || row.schema > SCHEMA_VERSION
+                || !is_resealable(&row.rtype)
+            {
+                continue;
+            }
+            let Ok(payload) = self.payload(&row) else {
+                continue;
+            };
+            let held = if row.rtype == RTYPE_CREDENTIAL {
+                let old = self.held_credential_key(&row);
+                let granted = new_cks.get(&row.id).or_else(|| new.cks.get(&row.id));
+                match (&new.cak, granted, old) {
+                    // With the CAK a credential is framed afresh under it. An
+                    // old-format one has no CK yet and gets a fresh one.
+                    (Some(_), granted, old) => granted
+                        .cloned()
+                        .or_else(|| old.map(|h| h.ck))
+                        .map(|ck| HeldCk { ck, frame: None }),
+                    // Without it the stored frame stays, and the CK we were
+                    // granted seals the content.
+                    (None, Some(ck), Some(old)) => Some(HeldCk {
+                        ck: ck.clone(),
+                        frame: old.frame,
+                    }),
+                    // Not readable under the new keys: left as it is.
+                    (None, _, _) => continue,
+                }
+            } else {
+                None
+            };
+            let sealed = seal_row(&new, false, row.id, &row.rtype, &payload, held)?;
+            rows.push(RecordRow {
+                id: row.id,
+                rtype: row.rtype,
+                schema: sealed.schema,
+                envelope: sealed.envelope,
+                deleted: false,
+                version: row.version,
+            });
+        }
+        self.store.replace_rows_and_meta(&rows, meta)?;
+        self.set_keys(new);
+        Ok(rows.len())
+    }
+
     /// The credentials that need re-framing under the CAK `to`: every live
     /// credential not framed under `to`'s id gets its CK re-wrapped under
     /// `to`, and an old-format one is sealed afresh into the keyed format.
diff --git a/crates/core-store/src/sync.rs b/crates/core-store/src/sync.rs
index e81ed0c17439f6f52fe665c05ff015ad549329cb..fb2f61d424ff36146603eec1e54207c2735588f1 100644
--- a/crates/core-store/src/sync.rs
+++ b/crates/core-store/src/sync.rs
@@ -307,6 +307,36 @@ impl Store {
         Ok(())
     }
 
+    /// Overwrites the given records in place (their stored version and place
+    /// in the outbox untouched: nothing is queued or dequeued) and applies
+    /// `meta` pairs (`Some` sets, `None` deletes), all in one transaction.
+    /// After a key rotation: the same content under new keys.
+    pub fn replace_rows_and_meta(
+        &mut self,
+        rows: &[RecordRow],
+        meta: &[(&str, Option<&[u8]>)],
+    ) -> Result<(), StoreError> {
+        let tx = self.conn.transaction()?;
+        for row in rows {
+            tx.execute(
+                &format!(
+                    "INSERT OR REPLACE INTO records ({RECORD_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
+                ),
+                params![
+                    row.id,
+                    row.rtype,
+                    row.schema,
+                    row.envelope,
+                    row.deleted,
+                    row.version
+                ],
+            )?;
+        }
+        apply_meta(&tx, meta)?;
+        tx.commit()?;
+        Ok(())
+    }
+
     /// Adds or replaces a waiting remote record; later arrivals sort last.
     pub fn inbox_put(&mut self, row: &InboxRow) -> Result<(), StoreError> {
         self.conn.execute(
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index e7c006ddd068944d58b95e8d104a0397add21c1c..c0c8375513c04661e52126cd9d645b1808657aaa 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -71,6 +71,10 @@ pub enum HaloError {
     },
 }
 
+/// What follows the username in a [`HaloError::key_changed`] message.
+const KEY_CHANGED_TAIL: &str =
+    "'s key changed. Remove them and add them again after checking with them.";
+
 impl HaloError {
     pub(crate) fn new(kind: ErrorKind, message: impl Into<String>, retryable: bool) -> Self {
         Self::Failed {
@@ -98,13 +102,23 @@ impl HaloError {
     pub(crate) fn key_changed(username: &str) -> Self {
         Self::new(
             ErrorKind::KeyChanged,
-            format!(
-                "{username}'s key changed. Remove them and add them again after checking with them."
-            ),
+            format!("{username}{KEY_CHANGED_TAIL}"),
             false,
         )
     }
 
+    /// The username a [`Self::key_changed`] error names.
+    pub(crate) fn key_changed_username(&self) -> Option<String> {
+        match self {
+            Self::Failed {
+                kind: ErrorKind::KeyChanged,
+                message,
+                ..
+            } => message.strip_suffix(KEY_CHANGED_TAIL).map(str::to_owned),
+            Self::Failed { .. } => None,
+        }
+    }
+
     pub(crate) fn log_mismatch() -> Self {
         Self::new(
             ErrorKind::MemberLogMismatch,
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 24a7d2c4caa3eb37c76682acfed3b3b683459b36..9df2b03ef647bb832d990604e4ad81218af37615 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -24,6 +24,9 @@ mod server_members;
 #[cfg(test)]
 mod server_members_tests;
 mod server_move;
+mod server_rotation;
+#[cfg(test)]
+mod server_rotation_tests;
 #[cfg(test)]
 mod server_testing;
 mod server_trust;
@@ -64,6 +67,7 @@ pub use server_members::{
     MembersInfo, UserCandidate, VaultMembers,
 };
 pub use server_move::ServerMoveProgress;
+pub use server_rotation::TrustProblem;
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 0965f54579f4863b6da49971ecd927b6b0345177..4b2aa8460eaabf63b5fb7e2287d4faeebeb16555 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -33,7 +33,7 @@ use halo_server_api::{
 };
 use halo_sync_http::{
     ApiClient, ClientError, ServerSync, ServerUrl, Session, SyncObserver, SyncState, Timing,
-    TokenSink,
+    TokenSink, VaultEvent,
 };
 use serde::{Deserialize, Serialize};
 use tokio::runtime::Runtime;
@@ -43,8 +43,9 @@ use zeroize::{Zeroize, Zeroizing};
 use crate::error::{ErrorKind, HaloError};
 use crate::halo_core::{HaloCore, KeyHandoff};
 use crate::registry::{VaultEntry, VaultRegistry};
+use crate::server_rotation::{Follow, TrustProblem};
 use crate::server_trust::{new_server_vault, refuses_vault, Fetched, StoredTrust, TrustCache};
-use crate::server_vault::ServerEngine;
+use crate::server_vault::{EngineHooks, ServerEngine};
 
 /// The server-side record of `keys`' public halves, wrapped by placeholders:
 /// enough for the server to accept their genesis and list them.
@@ -295,6 +296,18 @@ pub trait ServerAccountListener: Send + Sync {
     /// The vault was deleted on the server or access to it was removed:
     /// offer an export, then remove the local copy.
     fn vault_gone(&self, entry_id: String);
+    /// The vault's members, roles or scopes may have changed (a member list
+    /// event arrived and was verified, or a rotation ended): reload
+    /// `VaultMembers.list()`.
+    fn members_changed(&self, entry_id: String);
+    /// A key rotation this device runs (as a Manager) staged `done` of `total`
+    /// records. `total` is 0 until the records are counted; `done == total`
+    /// once everything was staged, just before the commit.
+    fn rotation_progress(&self, entry_id: String, done: u32, total: u32);
+    /// Following the vault's member list or keys failed a check: the vault
+    /// stays as it was (a re-keyed vault keeps waiting for its new keys) and
+    /// the app should show the blocking notice for `problem`.
+    fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem);
 }
 
 // --- errors ----------------------------------------------------------------------
@@ -421,6 +434,8 @@ struct Shared {
     inner: Mutex<Inner>,
     listener: Mutex<Option<Arc<dyn ServerAccountListener>>>,
     timing: Timing,
+    /// Rotations and rekeys in flight (see [`crate::server_rotation`]).
+    follow: Follow,
 }
 
 /// A signed-in (or signed-out) account on one server. Get it from the
@@ -505,6 +520,17 @@ impl SyncObserver for Observer {
             l.vault_gone(entry);
         }
     }
+
+    fn vault_event(&self, vault: Uuid, event: VaultEvent) {
+        let Some(shared) = self.shared.upgrade() else {
+            return;
+        };
+        crate::server_rotation::follow_in_background(
+            Arc::new(ServerAccount { shared }),
+            vault,
+            event,
+        );
+    }
 }
 
 impl Shared {
@@ -594,8 +620,16 @@ impl Shared {
         let Some(driver) = inner.sync.as_ref() else {
             return Ok(());
         };
-        driver.add_vault(vault, Arc::new(ServerEngine { sync }));
         let weak = Arc::downgrade(self);
+        let ignored_key = {
+            let weak = weak.clone();
+            Arc::new(move |key_id: u32| {
+                weak.upgrade()
+                    .is_some_and(|shared| shared.follow.ignores(vault, key_id))
+            })
+        };
+        let hooks = EngineHooks { ignored_key };
+        driver.add_vault(vault, Arc::new(ServerEngine::new(sync).with_hooks(hooks)));
         core.set_server_hook(Some(Arc::new(move || {
             if let Some(shared) = weak.upgrade() {
                 if let Some(driver) = lock(&shared.inner).sync.as_ref() {
@@ -759,6 +793,7 @@ impl ServerAccount {
                 }),
                 listener: Mutex::new(None),
                 timing,
+                follow: Follow::default(),
             }),
         }))
     }
@@ -817,6 +852,64 @@ impl ServerAccount {
         self.shared.attach_sync(entry_id, core)
     }
 
+    pub(crate) fn listener(&self) -> Option<Arc<dyn ServerAccountListener>> {
+        self.shared.listener()
+    }
+
+    pub(crate) fn timing(&self) -> Timing {
+        self.shared.timing
+    }
+
+    /// The rotations and rekeys in flight.
+    pub(crate) fn follow(&self) -> &Follow {
+        &self.shared.follow
+    }
+
+    pub(crate) fn entry_for_vault(&self, vault: Uuid) -> Option<String> {
+        self.shared.entry_for_vault(vault)
+    }
+
+    /// True while the vault syncs through a running driver: background work
+    /// for it ends when it doesn't (signed out, detached, gone).
+    pub(crate) fn is_syncing(&self, vault: Uuid) -> bool {
+        let inner = lock(&self.shared.inner);
+        inner
+            .sync
+            .as_ref()
+            .is_some_and(|d| d.vaults().contains(&vault))
+    }
+
+    /// Runs `f` with the sync driver, when there is one.
+    pub(crate) fn with_driver<R>(&self, f: impl FnOnce(&ServerSync) -> R) -> Option<R> {
+        lock(&self.shared.inner).sync.as_ref().map(f)
+    }
+
+    /// Pulls the vault now, on the calling thread (a Manager catching up
+    /// before a rotation).
+    pub(crate) fn pull_vault(&self, core: &Arc<HaloCore>) -> Result<(), HaloError> {
+        use halo_sync_http::SyncError;
+        let vault = core.header_vault_id().ok_or_else(HaloError::not_found)?;
+        let session = self.shared.session()?;
+        let engine = ServerEngine::new(core.clone().sync());
+        match block_on(halo_sync_http::pull(&session, vault, &engine))? {
+            Ok(_) => Ok(()),
+            Err(SyncError::Client(e)) => Err(from_client(e, &self.host())),
+            Err(SyncError::VaultGone) => Err(HaloError::not_found()),
+            Err(SyncError::NewKey { .. }) => Err(HaloError::new(
+                ErrorKind::Invalid,
+                "The vault's keys changed meanwhile. Try again.",
+                true,
+            )),
+            Err(SyncError::Engine(e)) => Err(HaloError::unexpected(&e.to_string())),
+        }
+    }
+
+    /// The account key pair became available: vaults that couldn't follow a
+    /// rekey without it try again.
+    fn keys_ready(&self) {
+        crate::server_rotation::resume_parked(&self.handle());
+    }
+
     /// An authenticated call; errors mapped for Swift.
     pub(crate) fn call<T, F, Fut>(&self, f: F) -> Result<T, HaloError>
     where
@@ -883,6 +976,7 @@ impl ServerAccount {
             let keys = UserKeyPair::from_private_bytes(&bytes)
                 .map_err(|_| HaloError::invalid("A server key is 64 bytes."))?;
             lock(&self.shared.inner).keys = Some(keys);
+            self.keys_ready();
         }
         if self.shared.session().is_ok() {
             return Ok(());
@@ -955,9 +1049,11 @@ impl ServerAccount {
             Err(e) => return Err(from_client(e, &host)),
         }
         let recovery_code = new.recovery_key.display();
+        let private_key = self.shared.set_keys(new.keys);
+        self.keys_ready();
         Ok(KeyPairSetup {
             recovery_code,
-            private_key: self.shared.set_keys(new.keys),
+            private_key,
         })
     }
 
@@ -972,7 +1068,9 @@ impl ServerAccount {
             &public,
         )
         .map_err(vault_error)?;
-        Ok(self.shared.set_keys(keys))
+        let handoff = self.shared.set_keys(keys);
+        self.keys_ready();
+        Ok(handoff)
     }
 
     /// "Use Recovery Key instead". Slow.
@@ -987,7 +1085,9 @@ impl ServerAccount {
             &public,
         )
         .map_err(vault_error)?;
-        Ok(self.shared.set_keys(keys))
+        let handoff = self.shared.set_keys(keys);
+        self.keys_ready();
+        Ok(handoff)
     }
 
     /// Re-wraps the private keys under a new Halo passphrase (the old one
@@ -1054,7 +1154,8 @@ impl ServerAccount {
     /// on drop) and nothing else. Sync keeps running and unlocked vaults stay
     /// as they are; opening a vault from its grant, creating or attaching one
     /// needs `unlock_key_pair` (or `resume` with the Keychain's private key)
-    /// again. Cheap; safe anywhere.
+    /// again, and so does following a vault's rekey or member change (it waits
+    /// for the key pair). Cheap; safe anywhere.
     pub fn lock_key_pair(&self) {
         let keys = lock(&self.shared.inner).keys.take();
         drop(keys);
@@ -1139,22 +1240,51 @@ impl ServerAccount {
     /// `WrongVaultKey`) refuses the vault. When the server can't be reached
     /// or the sign-in is gone, it unlocks from the cached grant and member
     /// list, with the same checks. The first unlock of a slice 2 vault by its
-    /// owner posts the vault's genesis.
+    /// owner posts the vault's genesis. A vault that was re-keyed while it was
+    /// locked opens and moves to the new keys (the returned key is the new
+    /// one). A Manager's unlock starts a rotation in the background when one
+    /// is due (`rotation_progress`, `MembersInfo.rotating`).
     pub fn unlock_vault(&self, entry_id: String) -> Result<KeyHandoff, HaloError> {
-        let core = self.shared.registry()?.core(entry_id)?;
+        let core = self.shared.registry()?.core(entry_id.clone())?;
         // A copy, so no account lock is held while the core unlocks (its
         // outbox hook takes that lock).
         let me = self.shared.keys_copy()?;
-        if core.state() == crate::VaultState::Locked {
-            self.refresh_trust(&core, &me)?;
-        }
-        let handoff = core.unlock_with_grant(&me, &self.pins()?)?;
-        if let (Some(vault), Some(driver)) = (
-            core.header_vault_id(),
-            lock(&self.shared.inner).sync.as_ref(),
-        ) {
+        let pins = self.pins()?;
+        let rotated = if core.state() == crate::VaultState::Locked {
+            self.refresh_locked(&core, &me, &pins)?
+        } else {
+            None
+        };
+        let vault = core.header_vault_id();
+        let key_lock = vault.map(|v| self.shared.follow.key_lock(v));
+        let handoff = {
+            // The vault opens and moves to its newest keys with nothing else
+            // storing a grant or log meanwhile.
+            let _held = key_lock.as_ref().map(|l| lock(l));
+            let mut handoff = core.unlock_with_grant(&me, &pins)?;
+            if let Some(fetched) = rotated {
+                // Re-keyed while this device had the vault locked: it opened
+                // with the keys it last cached, and now moves to the new ones.
+                let vk = fetched.verified.keys.vk.as_bytes().to_vec();
+                core.adopt_rekey(
+                    fetched.verified.keys,
+                    &HashMap::new(),
+                    &fetched.cache,
+                    self.shared.user_id(),
+                )?;
+                handoff = KeyHandoff { bytes: vk };
+            }
+            if let Some(vault) = vault {
+                // A grant that widened while the vault was locked (stored by
+                // `refresh_locked` above) shows records the cursor passed.
+                self.settle_coverage(&core, vault);
+            }
+            handoff
+        };
+        if let (Some(vault), Some(driver)) = (vault, lock(&self.shared.inner).sync.as_ref()) {
             driver.keys_changed(vault);
         }
+        crate::server_rotation::rotate_if_due(&self.handle(), &core, &entry_id);
         Ok(handoff)
     }
 }
@@ -1188,24 +1318,40 @@ impl ServerAccount {
             .unwrap_or_default()
     }
 
-    /// Fetches, verifies and caches a vault's grant and member list before
-    /// it unlocks. Failing checks propagate; any other failure (offline,
-    /// signed out) leaves the cache as it is.
-    pub(crate) fn refresh_trust(
+    /// The locked vault's refresh of its cached grant and member list before
+    /// it opens. Failing checks propagate; any other failure (offline, signed
+    /// out) leaves the cache as it is. A vault that was re-keyed since its
+    /// cache was written is not cached yet. Its records, header and cache
+    /// still belong together under the old keys, so it opens with them first,
+    /// and the caller moves it to the returned new state
+    /// ([`HaloCore::adopt_rekey`]).
+    fn refresh_locked(
         &self,
         core: &Arc<HaloCore>,
         me: &UserKeyPair,
-    ) -> Result<(), HaloError> {
+        pins: &crate::server_trust::PinStore,
+    ) -> Result<Option<Fetched>, HaloError> {
         let Some(vault) = core.header_vault_id() else {
-            return Ok(());
+            return Ok(None);
         };
+        // Fetching and storing are one step: a slower fetch can't be stored
+        // over what another path stored since.
+        let key_lock = self.shared.follow.key_lock(vault);
+        let _held = lock(&key_lock);
         let stored = core.stored_trust()?;
-        match self.fetch_trust(vault, &stored, Some(core), me) {
-            Ok(fetched) => core.save_trust_cache(&fetched.cache, self.shared.user_id()),
-            Err(e) if refuses_vault(&e) => Err(e),
+        let fetched = match self.fetch_trust(vault, &stored, Some(core), me) {
+            Ok(fetched) => fetched,
+            Err(e) if refuses_vault(&e) => return Err(e),
             // Offline and the like: the cache decides, with the same checks.
-            Err(_) => Ok(()),
+            Err(_) => return Ok(None),
+        };
+        if let Ok(cached) = core.verified_from_cache(me, pins) {
+            if fetched.verified.state.key_id > cached.state.key_id {
+                return Ok(Some(fetched));
+            }
         }
+        core.save_trust_cache(&fetched.cache, self.shared.user_id())?;
+        Ok(None)
     }
 
     /// The keys a freshly built cache opens to (so creating a vault takes the
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
index acf82eff67187e1cbb1f0ac2521428bfcfa9426f..f920c04278ae18a8b6ac1662e3689fb92be58e31 100644
--- a/crates/ffi/src/server_members.rs
+++ b/crates/ffi/src/server_members.rs
@@ -6,7 +6,10 @@
 //! changes the member list first fetches the vault's signed log and grant and
 //! verifies them as opening the vault does ([`ServerAccount::fetch_trust`]:
 //! checkpoint, pins, commitments), so what it shows and signs is never just
-//! the server's word. The members and their keys come from the verified log;
+//! the server's word. The fetch and the storing of its result run under the
+//! vault's key lock, and the keys the grant opens to are adopted (a wider
+//! grant re-pulls, [`crate::server_rotation::Coverage`]) whichever path sees
+//! them first. The members and their keys come from the verified log;
 //! the server's `GET /members` only adds usernames and which members are
 //! *departed* (an administrator cut them off; a Manager's app signs their
 //! `remove` in the next rotation).
@@ -25,11 +28,11 @@
 //!   the CAK for scope All once it is no longer derived, and each chosen
 //!   credential's key for a Selected scope (opened from the credential's own
 //!   frame). The entry commits to the credential keys.
-//! - **Rotations** are [`VaultMembers::rotate_vault`]'s job (a hook that the
-//!   rotation task implements). Narrowing a scope and removing a member only
-//!   post the entry (the server marks the rotation due) and then ask the hook;
-//!   leaving the derived CAK (§6.3) must rotate *before* the first Selected or
-//!   None member, so the hook's failure stops that change.
+//! - **Rotations** are [`crate::server_rotation`]'s job. Narrowing a scope and
+//!   removing a member only post the entry (the server marks the rotation due)
+//!   and then start a rotation in the background; leaving the derived CAK
+//!   (§6.3) rotates *before* the first Selected or None member and the change
+//!   is made once that rotation is done, so a rotation that fails stops it.
 
 use std::collections::{BTreeMap, HashMap};
 use std::sync::Arc;
@@ -111,8 +114,8 @@ pub struct MembersInfo {
     /// The server wants the vault's keys rotated (someone was removed or
     /// narrowed).
     pub rotation_due: bool,
-    /// This device is rotating the vault's keys now (always false until the
-    /// rotation task lands).
+    /// This device is rotating the vault's keys now (`rotation_progress` tells
+    /// how far it is).
     pub rotating: bool,
 }
 
@@ -186,7 +189,7 @@ fn fingerprint_info(user: Uuid, keys: &UserPublicKeys) -> FingerprintInfo {
     }
 }
 
-fn public_of(keys: &PublicKeys) -> UserPublicKeys {
+pub(crate) fn public_of(keys: &PublicKeys) -> UserPublicKeys {
     UserPublicKeys {
         x25519: keys.x25519,
         ed25519: keys.ed25519,
@@ -211,9 +214,10 @@ fn trust_of(pin: Option<&Pin>) -> KeyTrust {
 /// `MemberLogMismatch`, `KeysMismatch`, or `ServerUnreachable` offline).
 #[derive(uniffi::Object)]
 pub struct VaultMembers {
-    account: Arc<ServerAccount>,
-    core: Arc<HaloCore>,
-    vault: Uuid,
+    pub(crate) account: Arc<ServerAccount>,
+    pub(crate) core: Arc<HaloCore>,
+    pub(crate) entry_id: String,
+    pub(crate) vault: Uuid,
     me: UserPublicKeys,
 }
 
@@ -230,12 +234,13 @@ impl ServerAccount {
         {
             return Err(HaloError::not_found());
         }
-        let core = registry.core(entry_id)?;
+        let core = registry.core(entry_id.clone())?;
         let vault = core.header_vault_id().ok_or_else(HaloError::not_found)?;
         let me = self.keys_copy()?.public();
         Ok(Arc::new(VaultMembers {
             account: self.handle(),
             core,
+            entry_id,
             vault,
             me,
         }))
@@ -244,14 +249,14 @@ impl ServerAccount {
 
 /// A verified view of the vault to build one change from.
 pub(crate) struct Fresh {
-    state: LogState,
+    pub(crate) state: LogState,
     /// The unlocked vault's keys.
-    keys: VaultKeys,
-    me: UserKeyPair,
-    pins: PinStore,
+    pub(crate) keys: VaultKeys,
+    pub(crate) me: UserKeyPair,
+    pub(crate) pins: PinStore,
 }
 
-/// Why [`VaultMembers::rotate_vault`] is asked to rotate.
+/// Why a rotation is wanted ([`VaultMembers::rotate_vault`]).
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
 pub(crate) enum RotationReason {
     /// §6.3: the CAK is still the derived one and the next change gives
@@ -280,7 +285,7 @@ pub(crate) enum Step {
     Again,
 }
 
-fn sign(me: &UserKeyPair, unsigned: UnsignedEntry) -> Result<LogEntry, HaloError> {
+pub(crate) fn sign(me: &UserKeyPair, unsigned: UnsignedEntry) -> Result<LogEntry, HaloError> {
     let failed = |e| HaloError::invalid(&format!("Couldn't sign the member list entry: {e}"));
     let message = unsigned.signing_message().map_err(failed)?;
     unsigned.into_signed(me.sign(&message)).map_err(failed)
@@ -304,33 +309,48 @@ fn stale() -> HaloError {
 
 impl VaultMembers {
     /// Fetches and verifies the log and grant, caches them, and pairs them
-    /// with the unlocked vault's keys.
+    /// with the unlocked vault's keys. A vault whose keys fall behind the
+    /// log's (another Manager rotated and this device hasn't followed yet) is
+    /// "try again".
     fn refresh(&self) -> Result<Fresh, HaloError> {
-        let keys = self
-            .core
-            .with_unlocked(|repo, _, _, _| Ok(repo.keys().clone()))?;
+        let fresh = self.refresh_unchecked()?;
+        if fresh.keys.key_id != fresh.state.key_id {
+            return Err(stale());
+        }
+        Ok(fresh)
+    }
+
+    /// [`Self::refresh`] without the check that this device holds the log's
+    /// current keys.
+    pub(crate) fn refresh_unchecked(&self) -> Result<Fresh, HaloError> {
         let me = self.account.keys_copy()?;
+        // Fetching and storing are one step under the vault's key lock: a
+        // slower fetch can't be stored over what a rekey stored meanwhile.
+        let key_lock = self.account.follow().key_lock(self.vault);
+        let _held = key_lock.lock().unwrap_or_else(|e| e.into_inner());
         let stored = self.core.stored_trust()?;
         let Fetched { verified, cache } =
             self.account
                 .fetch_trust(self.vault, &stored, Some(&self.core), &me)?;
-        self.core.save_trust_cache(&cache, self.account.user_id())?;
-        if keys.key_id != verified.state.key_id {
-            return Err(stale());
-        }
+        // The keys of the vault's own generation are stored (a widened or
+        // narrowed grant included, and a wider one re-pulls); a newer
+        // generation stays uncached until this device follows it (its rows
+        // and cache move together, `HaloCore::adopt_rekey`).
+        self.account
+            .adopt_current(&self.core, self.vault, verified.keys, &cache)?;
         Ok(Fresh {
             state: verified.state,
-            keys,
+            keys: self.core.server_keys()?,
             me,
             pins: self.account.pins()?,
         })
     }
 
-    fn my_id(&self) -> Uuid {
+    pub(crate) fn my_id(&self) -> Uuid {
         self.account.user_id()
     }
 
-    fn require_manager(&self, fresh: &Fresh) -> Result<(), HaloError> {
+    pub(crate) fn require_manager(&self, fresh: &Fresh) -> Result<(), HaloError> {
         if fresh.state.is_manager(self.my_id()) {
             Ok(())
         } else {
@@ -338,26 +358,15 @@ impl VaultMembers {
         }
     }
 
-    /// The rotation hook (rotation task). Called with the reason a rotation
-    /// is wanted.
+    /// Rotates the vault's keys now and returns when it is done
+    /// ([`crate::server_rotation`]). `DerivedCak` (§6.3) runs *before* a
+    /// change and must leave the vault with a random CAK, or fail: the change
+    /// then isn't made. The others are for a rotation that is already due.
     ///
-    /// - `DerivedCak` runs *before* a change and must leave the vault with a
-    ///   random CAK, or fail: the change then isn't made.
-    /// - `Narrowed` and `Removed` run after the entry is posted, when the
-    ///   server already has `rotation_due`; the caller ignores an error (the
-    ///   rotation is retried at the next open).
-    ///
-    /// Until rotation lands it refuses the first and does nothing for the
-    /// others.
+    /// Fails (retryable) while a rotation of this vault is running on this
+    /// device or another Manager's is open.
     pub(crate) fn rotate_vault(&self, reason: RotationReason) -> Result<(), HaloError> {
-        match reason {
-            RotationReason::DerivedCak => Err(HaloError::new(
-                ErrorKind::Unexpected,
-                "Key rotation isn't available yet, so this vault can't be shared with limited access.",
-                false,
-            )),
-            RotationReason::Narrowed | RotationReason::Removed => Ok(()),
-        }
+        crate::server_rotation::rotate_now(self, reason)
     }
 
     /// Builds a change from a fresh, verified vault and posts it. A
@@ -381,9 +390,13 @@ impl VaultMembers {
                 }
                 Step::Post(posting, then) => {
                     if self.post(&posting)? {
-                        if let Some(reason) = then {
-                            // Posted: a rotation failing now is retried at the next open.
-                            let _ = self.rotate_vault(reason);
+                        if then.is_some() {
+                            // Posted: the server wants the keys rotated. It runs in
+                            // the background and is retried at the next open if it fails.
+                            crate::server_rotation::rotate_in_background(
+                                &self.account,
+                                &self.entry_id,
+                            );
                         }
                         return Ok(true);
                     }
@@ -643,7 +656,8 @@ impl VaultMembers {
 impl VaultMembers {
     /// The vault's members with their trust state, as verified now.
     pub fn list(&self) -> Result<MembersInfo, HaloError> {
-        let fresh = self.refresh()?;
+        // Reading only: fine while this device is a step behind a rotation.
+        let fresh = self.refresh_unchecked()?;
         let vault = self.vault;
         let listed = self
             .account
@@ -695,7 +709,7 @@ impl VaultMembers {
             members,
             my_role,
             rotation_due: listed.rotation_due,
-            rotating: false,
+            rotating: self.account.follow().is_rotating(self.vault),
         })
     }
 
@@ -896,7 +910,7 @@ impl VaultMembers {
     /// The members with a Selected scope that holds the credential.
     pub fn credential_sharing(&self, credential_id: String) -> Result<Vec<String>, HaloError> {
         let id = Uuid::parse_str(&credential_id).map_err(|_| HaloError::not_found())?;
-        let fresh = self.refresh()?;
+        let fresh = self.refresh_unchecked()?;
         Ok(fresh
             .state
             .members
diff --git a/crates/ffi/src/server_members_tests.rs b/crates/ffi/src/server_members_tests.rs
index 988c7a36bc3e80bcc63adb9b54699ebc6250a3f1..129e1e3b8ad78d3e538981c7426ac126d50f8c83 100644
--- a/crates/ffi/src/server_members_tests.rs
+++ b/crates/ffi/src/server_members_tests.rs
@@ -6,8 +6,7 @@ use std::cell::Cell;
 use std::collections::{BTreeMap, HashMap};
 use std::sync::Arc;
 
-use halo_core_store::VaultKeys;
-use halo_core_vault::{derive_cak, fingerprint, UserKeyPair, VaultKey};
+use halo_core_vault::{fingerprint, UserKeyPair};
 use halo_server_api::{ApiError, ErrorCode};
 use halo_sync_http::ClientError;
 use uuid::Uuid;
@@ -15,19 +14,16 @@ use uuid::Uuid;
 use crate::server_account::from_client;
 use crate::server_members::{Step, VaultMembers};
 use crate::server_testing::{eventually, Device, Harness};
-use crate::server_trust::test_vault;
-use crate::server_trust_tests::{create_legacy_vault, sealed_vk_for};
-use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
 use crate::{
     CredentialInput, CredentialScope, ErrorKind, HaloCore, HaloError, KeyTrust, MemberRole,
     MembersInfo, SecretInput, ServerAccount, VaultEntry,
 };
 
-fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
+pub(crate) fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
     r.err().expect("expected an error").kind()
 }
 
-fn add_credential(core: &HaloCore, name: &str) -> String {
+pub(crate) fn add_credential(core: &HaloCore, name: &str) -> String {
     core.create_credential(CredentialInput {
         name: name.into(),
         username: "root".into(),
@@ -39,7 +35,7 @@ fn add_credential(core: &HaloCore, name: &str) -> String {
     .unwrap()
 }
 
-fn credential_names(core: &HaloCore) -> Vec<String> {
+pub(crate) fn credential_names(core: &HaloCore) -> Vec<String> {
     core.credentials()
         .unwrap()
         .into_iter()
@@ -47,24 +43,28 @@ fn credential_names(core: &HaloCore) -> Vec<String> {
         .collect()
 }
 
-struct Trio {
-    h: Harness,
-    entry: VaultEntry,
-    ada: Arc<ServerAccount>,
-    bob: Arc<ServerAccount>,
-    cy: Arc<ServerAccount>,
-    cy_user: halo_server::testing::TestUser,
-    d_ada: Device,
-    d_bob: Device,
-    d_cy: Device,
-    ada_core: Arc<HaloCore>,
+pub(crate) struct Trio {
+    pub(crate) h: Harness,
+    pub(crate) entry: VaultEntry,
+    pub(crate) ada: Arc<ServerAccount>,
+    pub(crate) bob: Arc<ServerAccount>,
+    pub(crate) cy: Arc<ServerAccount>,
+    pub(crate) cy_user: halo_server::testing::TestUser,
+    /// The refresh token bob signed in with (before any rotation).
+    pub(crate) bob_token: String,
+    /// The refresh token cy signed in with (before any rotation).
+    pub(crate) cy_token: String,
+    pub(crate) d_ada: Device,
+    pub(crate) d_bob: Device,
+    pub(crate) d_cy: Device,
+    pub(crate) ada_core: Arc<HaloCore>,
     /// Ada's members screen.
-    m: Arc<VaultMembers>,
-    root: String,
-    db: String,
+    pub(crate) m: Arc<VaultMembers>,
+    pub(crate) root: String,
+    pub(crate) db: String,
 }
 
-fn account_of(
+pub(crate) fn account_of(
     h: &Harness,
     user: &halo_server::testing::TestUser,
     device: &Device,
@@ -75,7 +75,7 @@ fn account_of(
 }
 
 /// Ada's vault "Team" with two credentials; bob and cy have key pairs.
-fn trio() -> Trio {
+pub(crate) fn trio() -> Trio {
     let h = Harness::new();
     let (bob_u, cy_u) = (h.add_user("bob"), h.add_user("cy"));
     let (d_ada, d_bob, d_cy) = (
@@ -84,8 +84,17 @@ fn trio() -> Trio {
         Device::new("Cy's Mac"),
     );
     let ada = account_of(&h, &h.user, &d_ada);
-    let bob = account_of(&h, &bob_u, &d_bob);
-    let cy = account_of(&h, &cy_u, &d_cy);
+    // Rotations don't start by themselves here, so a test can look at what a
+    // change leaves behind; `server_rotation_tests` lets them run.
+    ada.follow().pause_rotations(true);
+    let bob_signed = h.sign_in_as(&bob_u, &d_bob);
+    let bob_token = bob_signed.refresh_token.clone();
+    let bob = bob_signed.account;
+    bob.setup_key_pair("pw".into()).unwrap();
+    let cy_signed = h.sign_in_as(&cy_u, &d_cy);
+    let cy_token = cy_signed.refresh_token.clone();
+    let cy = cy_signed.account;
+    cy.setup_key_pair("pw".into()).unwrap();
     let entry = ada.create_vault("Team".into()).unwrap();
     let ada_core = d_ada.registry.core(entry.id.clone()).unwrap();
     let root = add_credential(&ada_core, "root login");
@@ -98,6 +107,8 @@ fn trio() -> Trio {
         bob,
         cy,
         cy_user: cy_u,
+        bob_token,
+        cy_token,
         d_ada,
         d_bob,
         d_cy,
@@ -109,12 +120,12 @@ fn trio() -> Trio {
 }
 
 impl Trio {
-    fn id(account: &ServerAccount) -> String {
+    pub(crate) fn id(account: &ServerAccount) -> String {
         account.user_id().to_string()
     }
 
     /// Ada looks the person up and adds them.
-    fn add(
+    pub(crate) fn add(
         &self,
         who: &ServerAccount,
         role: MemberRole,
@@ -129,21 +140,21 @@ impl Trio {
         self.m.add(Self::id(who), role, scope)
     }
 
-    fn info(&self) -> MembersInfo {
+    pub(crate) fn info(&self) -> MembersInfo {
         self.m.list().unwrap()
     }
 
-    fn member(&self, who: &ServerAccount) -> Option<crate::MemberInfo> {
+    pub(crate) fn member(&self, who: &ServerAccount) -> Option<crate::MemberInfo> {
         let id = Self::id(who);
         self.info().members.into_iter().find(|m| m.user_id == id)
     }
 
-    fn log_len(&self) -> usize {
+    pub(crate) fn log_len(&self) -> usize {
         self.ada_core.stored_trust().unwrap().log.len()
     }
 
     /// The person attaches the vault and waits for its records.
-    fn attach(
+    pub(crate) fn attach(
         &self,
         who: &ServerAccount,
         device: &Device,
@@ -156,11 +167,11 @@ impl Trio {
     }
 }
 
-fn all() -> CredentialScope {
+pub(crate) fn all() -> CredentialScope {
     CredentialScope::All
 }
 
-fn selected(ids: &[&String]) -> CredentialScope {
+pub(crate) fn selected(ids: &[&String]) -> CredentialScope {
     CredentialScope::Selected {
         credential_ids: ids.iter().map(|s| (*s).clone()).collect(),
     }
@@ -323,8 +334,7 @@ fn a_selected_scope_holds_only_the_chosen_credentials_and_sharing_edits_it() {
     }
     assert!(!t.info().rotation_due);
     // A device that attaches now gets both keys with its grant. (The first
-    // device's cursor is past the hidden record: re-pulling after a widening is
-    // the members_changed handling of the rotation task.)
+    // device follows the widening by itself: server_rotation_tests.)
     let d_cy2 = Device::new("Cy's iPhone");
     let cy2 = t.h.sign_in_as(&t.cy_user, &d_cy2).account;
     cy2.unlock_key_pair("pw".into()).unwrap();
@@ -527,74 +537,6 @@ fn a_changed_key_of_a_member_shows_in_the_list_and_blocks_changes() {
     t.m.remove(Trio::id(&t.bob)).unwrap();
 }
 
-#[test]
-fn a_derived_cak_vault_cannot_give_limited_access_without_a_rotation() {
-    let t = trio();
-    let h = &t.h;
-    let ada = t.ada.user_id();
-    let me = t.ada.keys_copy().unwrap();
-    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
-    create_legacy_vault(h, vault, ada, sealed_vk_for(&t.ada, vault, &vk));
-    let registry = t.ada.registry().unwrap();
-    let entry = registry
-        .add_server_entry(vault, &h.server.url(), &t.ada.account_id(), "Legacy")
-        .unwrap();
-    let core = registry.core(entry.id.clone()).unwrap();
-    let (_, cache) = test_vault(&me, ada, vault);
-    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
-    core.create_server_vault(vault, derived, &cache, ada)
-        .unwrap();
-    add_credential(&core, "old login");
-    core.set_meta(META_SERVER_GRANT, Some(&sealed_vk_for(&t.ada, vault, &vk)))
-        .unwrap();
-    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
-        .unwrap();
-    core.set_meta(crate::server_trust::META_SERVER_LOG, None)
-        .unwrap();
-    core.set_meta(crate::server_trust::META_SERVER_CHECKPOINT, None)
-        .unwrap();
-    core.clone()
-        .sync()
-        .enable_server(&t.ada.sync_label())
-        .unwrap();
-    t.ada.attach(&entry.id, &core).unwrap();
-    eventually("the credential reached the server", || {
-        core.clone().sync().status().unwrap().pending == 0
-    });
-    core.lock();
-    // The owner's unlock posts the genesis (key 1, derived CAK 1).
-    t.ada.unlock_vault(entry.id.clone()).unwrap();
-    let m = t.ada.vault_members(entry.id.clone()).unwrap();
-    assert_eq!(core.stored_trust().unwrap().log.len(), 1);
-
-    // Everyone with the VK can derive this CAK, so limited scopes wait for
-    // a rotation: the change isn't made.
-    m.search_users("cy".into()).unwrap();
-    let err = m
-        .add(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
-        .unwrap_err();
-    assert!(err.to_string().contains("rotation"), "{err}");
-    let err = m.add(
-        Trio::id(&t.cy),
-        MemberRole::Editor,
-        selected(&[&"x".to_owned()]),
-    );
-    assert!(err.is_err());
-    assert_eq!(core.stored_trust().unwrap().log.len(), 1);
-    // Scope All needs no CAK of its own: the viewer derives it.
-    m.add(Trio::id(&t.cy), MemberRole::Viewer, all()).unwrap();
-    assert_eq!(m.list().unwrap().members.len(), 2);
-    let attached = t.cy.attach_vault(vault.to_string()).unwrap();
-    let cy_core = t.d_cy.registry.core(attached.id).unwrap();
-    eventually("cy reads it", || {
-        credential_names(&cy_core) == ["old login"]
-    });
-    // Narrowing cy to None would need the rotation too.
-    assert!(m
-        .change(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
-        .is_err());
-}
-
 #[test]
 fn a_log_conflict_is_retried_once() {
     let t = trio();
@@ -694,3 +636,42 @@ fn server_refusals_have_their_own_kinds() {
         }
     ));
 }
+
+#[test]
+fn the_members_screen_fetches_and_stores_under_the_key_lock() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let m = t.m.clone();
+    let vault = t.ada_core.header_vault_id().unwrap();
+    let info =
+        crate::server_rotation_tests::waits_for_the_key_lock(&t.ada, vault, move || m.list())
+            .unwrap();
+    assert_eq!(info.members.len(), 2);
+}
+
+/// A grant that widened is first seen by the members screen when the device
+/// didn't hear of the change live: the screen adopts the wider keys and the
+/// pull starts over, or the credential hidden before would never arrive.
+#[test]
+fn a_widening_seen_first_by_list_pulls_the_hidden_credential() {
+    let t = trio();
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    let (entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    let private = t.cy.keys_copy().unwrap().private_bytes().to_vec();
+    // The device isn't listening while ada shares the other credential.
+    t.cy.sign_out_locally_for_tests();
+    t.m.set_credential_sharing(t.db.clone(), vec![Trio::id(&t.cy)])
+        .unwrap();
+    t.cy.resume(t.cy_token.clone(), Some(private)).unwrap();
+    assert_eq!(cy_core.server_keys().unwrap().cks.len(), 1);
+    assert_eq!(credential_names(&cy_core), ["root login"]);
+
+    let screen = t.cy.vault_members(entry.id).unwrap();
+    assert_eq!(screen.list().unwrap().my_role, MemberRole::Editor);
+    assert_eq!(cy_core.server_keys().unwrap().cks.len(), 2);
+    eventually("the hidden credential is pulled", || {
+        credential_names(&cy_core) == ["db login", "root login"]
+    });
+    assert_eq!(cy_core.status().unwrap().unreadable, 0);
+}
diff --git a/crates/ffi/src/server_rotation.rs b/crates/ffi/src/server_rotation.rs
new file mode 100644
index 0000000000000000000000000000000000000000..87456b3dbe97af5a3a9fa3225a923c393a46b38b
--- /dev/null
+++ b/crates/ffi/src/server_rotation.rs
@@ -0,0 +1,1529 @@
+//! Rotating a shared vault's keys and following another member's rotation
+//! (shared-vault spec §4.3, §5.3, §6.1, §6.3, §8).
+//!
+//! # Rotating (a Manager)
+//!
+//! A Manager's app that has the vault unlocked rotates when the server says
+//! `rotation_due` or an administrator cut someone off (a *departed* member),
+//! on unlock, when the member list changes, and right after the Manager
+//! removed or narrowed someone. The work runs on its own thread, one
+//! rotation per vault at a time, and reports through the listener
+//! (`rotation_progress`, then `members_changed` when it ends).
+//!
+//! 1. A new random Vault Key and CAK. A credential gets a new key (CK) when
+//!    anyone who could read it lost access since the last rotation (a removed
+//!    or departed member, or a narrowed scope; every credential when an
+//!    All-scope reader left or the CAK is still the derived one, §6.3); the
+//!    other CKs are kept and re-wrapped under the new CAK. The log since the
+//!    last `rotate` says who could read what, so a member who was added and
+//!    removed in between counts too.
+//! 2. `POST /rotations`, every live record re-encrypted
+//!    ([`halo_core_store::Repository::reseal_records_for_rotation`]) and staged in batches
+//!    of at most 200 records and 8 MiB (the server's own cap is 16 MiB of
+//!    request body; envelopes travel base64-encoded).
+//! 3. `commit` with a signed `remove` for every departed member (the server
+//!    names them; never the signer themselves, whatever it says: that claim is
+//!    reported as `LogMismatch`), the `rotate`
+//!    entry (it commits to the new keys and to each Selected member's CKs) and
+//!    a fresh grant for everyone left. The Manager seals nothing to a member
+//!    whose pinned key changed: the rotation then stops with `KeyChanged` until
+//!    that member is removed.
+//! 4. `changed_since_stage` (a record was pushed meanwhile): pull, reseal and
+//!    stage those records again (those that no longer exist are unstaged) and
+//!    commit again, up to 5 times; then the rotation is abandoned and retried
+//!    at the next trigger. `rotation_open` (another Manager is rotating): wait
+//!    with backoff, up to 75 minutes (an open rotation is abandoned after an
+//!    hour), then give up until the next trigger.
+//! 5. After the commit the log and grant are fetched and verified again, and
+//!    the vault moves to its new keys ([`HaloCore::adopt_rekey`]) under the
+//!    vault's *key lock*, which the follow handler below also takes, so the two
+//!    never move the vault at once. Sync then resumes (pull from 0).
+//!
+//! The §6.3 rotation (a legacy vault leaving the derived CAK) is the same
+//! rotation with nobody removed. It runs on the caller's thread *before* the
+//! `add` or `change` that needs it, and that change is posted afterwards from
+//! a fresh fetch, rather than riding in the commit: one code path serves the
+//! `add` as well, which a commit can't carry.
+//!
+//! # Following (every member)
+//!
+//! `members_changed`, `rekeyed` and a `stale_key` push result (or a pull that
+//! finds records under a key generation this device lacks, which is how a
+//! device that was offline for a rotation notices) start a pass on a thread:
+//! fetch and verify the log and grant (pins, checkpoint, commitments), then
+//!
+//! - **a newer key generation:** every record moves to the new keys, with the
+//!   header's key check and the cache, in one transaction
+//!   ([`HaloCore::adopt_rekey`]; the old Vault Key lives only inside that
+//!   call, so unsent edits are resealed under the new key before they go
+//!   out). The vault resumes and pulls from 0, since every `seq` is new;
+//! - **the same generation, other keys:** the member's grant changed (a
+//!   credential key added or taken away): the keys are swapped
+//!   ([`HaloCore::update_server_keys`]);
+//! - **a widened scope:** the pull restarts from 0, because the server
+//!   held back the newly visible credentials and the cursor already passed
+//!   them. Whichever path first sees a wider grant does this (this pass, an
+//!   unlock, the members screen): each compares the
+//!   credentials the adopted keys cover with the [`Coverage`] stored with the
+//!   vault, the one the cursor last advanced under, and `repull`s when it
+//!   grew. Only a widening does this: a role change or a narrowing shows
+//!   nothing new, and a full re-pull of a large vault isn't free.
+//! - **a key generation that can't exist:** records (or a refused push) that
+//!   name a generation above the one the verified log reached would pause the
+//!   vault for good. The pass reports `vault_trust_problem(KeysMismatch)` and
+//!   the sync resumes with the keys held ([`Follow::ignores`]); what it can't
+//!   open is left aside as unreadable.
+//!
+//! Every fetch that is stored (this pass, an unlock, the members screen) runs
+//! under the vault's key lock, and
+//! [`HaloCore::save_trust_cache`] refuses anything that would move the stored
+//! checkpoint or key generation back, so a slow answer can't undo a rekey.
+//! Retries between passes wait with the lock released.
+//!
+//! The listener hears `members_changed`; a failed check is
+//! `vault_trust_problem` and the vault keeps waiting for keys it can trust. A
+//! pass that fails for lack of the network is retried with backoff; one that
+//! fails for lack of the account's key pair waits for it.
+
+use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
+#[cfg(test)]
+use std::sync::atomic::{AtomicBool, Ordering};
+use std::sync::{Arc, Mutex, MutexGuard};
+use std::time::{Duration, Instant};
+
+use halo_core_store::VaultKeys;
+use halo_core_vault::{
+    commit_cak, commit_credential_key, commit_vault_key, seal_cak, seal_credential_key,
+    seal_vault_key, VaultKey, CAK_DERIVED_KEY_ID,
+};
+use halo_server_api::{
+    Blob, CommitRotationRequest, ErrorCode, GrantKeys, SealedCk, StageRequest, StagedRecord,
+    StartRotationRequest, MAX_BATCH_RECORDS,
+};
+use halo_sync_http::{version_to_seq, VaultEvent};
+use halo_vault_log::{
+    replay, CkCommitment, EntryBody, LogEntry, LogError, LogState, MemberCks, Role, Scope,
+};
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::HaloCore;
+use crate::server_account::{from_client, ServerAccount};
+use crate::server_members::{public_of, sign, Fresh, RotationReason, VaultMembers};
+use crate::server_trust::{now_secs, Fetched};
+use crate::VaultState;
+
+/// Commit tries when records keep changing under the staging (spec §6.1).
+const MAX_COMMIT_TRIES: usize = 5;
+/// Envelope bytes per staging request: half the server's 16 MiB body limit,
+/// since the envelopes are base64-encoded inside JSON.
+const BATCH_BYTES: usize = 8 * 1024 * 1024;
+/// How long a background rotation waits for another Manager's open rotation:
+/// the server abandons one an hour after its last request.
+const OPEN_WAIT: Duration = Duration::from_secs(75 * 60);
+
+/// Why the app should show a blocking notice for a vault.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
+pub enum TrustProblem {
+    /// A member's key differs from the one this device pinned for them.
+    KeyChanged { username: String },
+    /// The server's member list is older than, differs from, or isn't validly
+    /// signed against what this device verified before.
+    LogMismatch,
+    /// The keys the server holds for this member don't match the commitments
+    /// in the signed member list.
+    KeysMismatch,
+}
+
+impl TrustProblem {
+    /// The problem a failed check is, if it is one.
+    pub(crate) fn of(e: &HaloError) -> Option<TrustProblem> {
+        match e.kind() {
+            ErrorKind::KeyChanged => Some(TrustProblem::KeyChanged {
+                username: e.key_changed_username().unwrap_or_default(),
+            }),
+            ErrorKind::MemberLogMismatch => Some(TrustProblem::LogMismatch),
+            ErrorKind::KeysMismatch => Some(TrustProblem::KeysMismatch),
+            _ => None,
+        }
+    }
+}
+
+fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
+}
+
+/// What an account keeps about rotations and rekeys in flight.
+#[derive(Default)]
+pub(crate) struct Follow {
+    /// Vaults with a rotation thread or call under way: at most one each.
+    busy: Mutex<HashSet<Uuid>>,
+    /// Vaults this device is rotating (or waiting to rotate) now: the busy
+    /// ones whose rotation turned out to be due.
+    running: Mutex<HashSet<Uuid>>,
+    /// Vaults with a follow pass waiting to start (events in between are
+    /// answered by that pass).
+    queued: Mutex<HashSet<Uuid>>,
+    /// Vaults whose follow pass needs the account's key pair, which was locked.
+    parked: Mutex<HashSet<Uuid>>,
+    /// Held while a vault's grant and log are fetched and stored or its keys
+    /// move, so that a rotation's own adoption, a follow pass, an unlock and
+    /// the members screen never overlap (a stale fetch can't be stored over
+    /// a newer one). Never held across a sleep.
+    key_locks: Mutex<HashMap<Uuid, Arc<Mutex<()>>>>,
+    /// The key generation each vault's sync waits for (the newest a `rekeyed`
+    /// event or a `stale_key` push named), until a follow pass has judged it.
+    needed: Mutex<HashMap<Uuid, u32>>,
+    /// Vaults whose records named a key generation the verified log never
+    /// reached, with the newest generation the log did reach: records above
+    /// it are not waited for ([`Follow::ignores`]).
+    ignored: Mutex<HashMap<Uuid, u32>>,
+    /// Tests that look at the members between a change and its rotation.
+    #[cfg(test)]
+    paused: AtomicBool,
+    /// Tests that change the vault between staging and committing (once).
+    #[cfg(test)]
+    after_staging: Mutex<Option<Box<dyn FnOnce() + Send>>>,
+}
+
+impl Follow {
+    /// This device is rotating the vault's keys now (`MembersInfo.rotating`).
+    pub(crate) fn is_rotating(&self, vault: Uuid) -> bool {
+        lock(&self.running).contains(&vault)
+    }
+
+    pub(crate) fn key_lock(&self, vault: Uuid) -> Arc<Mutex<()>> {
+        lock(&self.key_locks).entry(vault).or_default().clone()
+    }
+
+    /// True when records sealed under key generation `key_id` are not waited
+    /// for: a follow pass found that the vault's signed log never got that
+    /// far, so the generation can't be had however long the sync waits.
+    pub(crate) fn ignores(&self, vault: Uuid, key_id: u32) -> bool {
+        lock(&self.ignored)
+            .get(&vault)
+            .is_some_and(|ceiling| key_id > *ceiling)
+    }
+
+    /// Stops automatic rotations (tests that assert the state before one).
+    #[cfg(test)]
+    pub(crate) fn pause_rotations(&self, paused: bool) {
+        self.paused.store(paused, Ordering::SeqCst);
+    }
+
+    /// Runs `hook` once, after the first staging pass and before its commit.
+    #[cfg(test)]
+    pub(crate) fn after_staging(&self, hook: impl FnOnce() + Send + 'static) {
+        *lock(&self.after_staging) = Some(Box::new(hook));
+    }
+
+    fn paused(&self) -> bool {
+        #[cfg(test)]
+        {
+            self.paused.load(Ordering::SeqCst)
+        }
+        #[cfg(not(test))]
+        {
+            false
+        }
+    }
+}
+
+/// Claims a vault's rotation for as long as it lives, and un-marks it as
+/// running at the end.
+pub(crate) struct RotationGuard {
+    account: Arc<ServerAccount>,
+    vault: Uuid,
+}
+
+impl Drop for RotationGuard {
+    fn drop(&mut self) {
+        lock(&self.account.follow().running).remove(&self.vault);
+        lock(&self.account.follow().busy).remove(&self.vault);
+    }
+}
+
+fn begin(account: &Arc<ServerAccount>, vault: Uuid) -> Option<RotationGuard> {
+    lock(&account.follow().busy)
+        .insert(vault)
+        .then(|| RotationGuard {
+            account: account.clone(),
+            vault,
+        })
+}
+
+/// Marks the vault as rotating until the guard drops (tests).
+#[cfg(test)]
+pub(crate) fn hold_for_tests(account: &Arc<ServerAccount>, vault: Uuid) -> RotationGuard {
+    let guard = begin(account, vault).expect("no rotation was running");
+    lock(&account.follow().running).insert(vault);
+    guard
+}
+
+fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
+    std::thread::Builder::new()
+        .name(name.to_owned())
+        .spawn(work)
+        .is_ok()
+}
+
+fn already_rotating() -> HaloError {
+    HaloError::new(
+        ErrorKind::Invalid,
+        "This vault's keys are being rotated. Try again in a moment.",
+        true,
+    )
+}
+
+// --- starting rotations --------------------------------------------------------------
+
+/// Rotates in the background if this device's account is a Manager of the
+/// vault (as the verified, cached member list says) and the vault is unlocked.
+/// The rotation itself checks that one is due.
+pub(crate) fn rotate_if_due(account: &Arc<ServerAccount>, core: &Arc<HaloCore>, entry_id: &str) {
+    let Some(vault) = core.header_vault_id() else {
+        return;
+    };
+    let manager = core
+        .stored_trust()
+        .ok()
+        .and_then(|t| replay(vault, &t.log).ok())
+        .is_some_and(|state| state.is_manager(account.user_id()));
+    if manager {
+        rotate_in_background(account, entry_id);
+    }
+}
+
+/// Starts a rotation of the vault on a new thread unless one is running.
+/// Nothing happens when no rotation is due.
+pub(crate) fn rotate_in_background(account: &Arc<ServerAccount>, entry_id: &str) {
+    if account.follow().paused() {
+        return;
+    }
+    let Some(vault) = account
+        .registry()
+        .ok()
+        .and_then(|r| r.core(entry_id.to_owned()).ok())
+        .and_then(|c| c.header_vault_id())
+    else {
+        return;
+    };
+    let Some(guard) = begin(account, vault) else {
+        return;
+    };
+    let (account, entry_id) = (account.clone(), entry_id.to_owned());
+    let started = spawn("halo-rotation", move || {
+        rotate_when_due(&account, &entry_id, vault);
+        drop(guard);
+        // The vault is no longer rotating: the members screen refreshes.
+        if let Some(l) = account.listener() {
+            l.members_changed(entry_id);
+        }
+    });
+    debug_assert!(started, "the rotation thread starts");
+}
+
+/// The background rotation: tries until it is done, not needed, or hopeless.
+fn rotate_when_due(account: &Arc<ServerAccount>, entry_id: &str, vault: Uuid) {
+    let Ok(members) = account.vault_members(entry_id.to_owned()) else {
+        return;
+    };
+    let timing = account.timing();
+    let deadline = Instant::now() + OPEN_WAIT;
+    let mut delay = timing.backoff_initial;
+    let mut conflicts = 0;
+    loop {
+        match members.rotate_once(false) {
+            Ok(Attempt::Rotated | Attempt::NotNeeded) => return,
+            // The log moved, or this device is a step behind another
+            // Manager's rotation: look again, a few times.
+            Ok(Attempt::Conflict | Attempt::Behind) => {
+                conflicts += 1;
+                if conflicts > MAX_COMMIT_TRIES {
+                    return;
+                }
+            }
+            Ok(Attempt::Open) => {}
+            Err(e) => {
+                if let Some(problem) = TrustProblem::of(&e) {
+                    if let Some(l) = account.listener() {
+                        l.vault_trust_problem(entry_id.to_owned(), problem);
+                    }
+                }
+                if !is_retryable(&e) {
+                    return;
+                }
+            }
+        }
+        if !account.is_syncing(vault) || Instant::now() >= deadline {
+            return;
+        }
+        std::thread::sleep(delay);
+        delay = (delay * 2).min(timing.backoff_max);
+    }
+}
+
+fn is_retryable(e: &HaloError) -> bool {
+    matches!(
+        e,
+        HaloError::Failed {
+            retryable: true,
+            ..
+        }
+    )
+}
+
+/// [`VaultMembers::rotate_vault`]: one rotation on this thread.
+pub(crate) fn rotate_now(members: &VaultMembers, reason: RotationReason) -> Result<(), HaloError> {
+    let _guard = begin(&members.account, members.vault).ok_or_else(already_rotating)?;
+    let derived = reason == RotationReason::DerivedCak;
+    let mut conflicts = 0;
+    loop {
+        match members.rotate_once(derived)? {
+            Attempt::Rotated | Attempt::NotNeeded => return Ok(()),
+            Attempt::Open => {
+                return Err(HaloError::new(
+                    ErrorKind::Invalid,
+                    "Another Manager is rotating this vault's keys. Try again in a moment.",
+                    true,
+                ))
+            }
+            Attempt::Conflict | Attempt::Behind => {
+                conflicts += 1;
+                if conflicts > 2 {
+                    return Err(HaloError::new(
+                        ErrorKind::Unexpected,
+                        "The vault keeps changing. Try again.",
+                        true,
+                    ));
+                }
+                std::thread::sleep(members.account.timing().backoff_initial);
+            }
+        }
+    }
+}
+
+// --- the rotation ---------------------------------------------------------------------
+
+/// How a rotation attempt ended without an error.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub(crate) enum Attempt {
+    /// The vault is on new keys.
+    Rotated,
+    /// Nothing is due (another Manager rotated first).
+    NotNeeded,
+    /// This device holds keys older than the log's: its follow pass comes first.
+    Behind,
+    /// The member list changed under the rotation (`log_conflict`).
+    Conflict,
+    /// Another rotation is open (`rotation_open`).
+    Open,
+}
+
+/// Who could read what since the log's last `rotate`.
+#[derive(Debug, Default, PartialEq, Eq)]
+struct Exposure {
+    /// Members who had scope All at some point.
+    all: BTreeSet<Uuid>,
+    /// The credentials each member had a Selected scope for at some point.
+    selected: BTreeMap<Uuid, BTreeSet<Uuid>>,
+}
+
+impl Exposure {
+    fn note(&mut self, state: &LogState) {
+        for (user, member) in &state.members {
+            match &member.scope {
+                Scope::All => {
+                    self.all.insert(*user);
+                }
+                Scope::Selected(ids) => {
+                    self.selected.entry(*user).or_default().extend(ids);
+                }
+                Scope::None => {}
+            }
+        }
+    }
+}
+
+/// The exposure from the log's last `rotate` (or genesis) through `entries`
+/// and then `pending`, the entries about to be committed.
+fn exposure(vault: Uuid, log: &[LogEntry], pending: &[LogEntry]) -> Result<Exposure, LogError> {
+    if log.is_empty() {
+        return Err(LogError::Empty);
+    }
+    let epoch = log
+        .iter()
+        .rposition(|e| matches!(e.body(), EntryBody::Rotate { .. }))
+        .unwrap_or(0);
+    let mut state = replay(vault, &log[..=epoch])?;
+    let mut seen = Exposure::default();
+    seen.note(&state);
+    for entry in log[epoch + 1..].iter().chain(pending) {
+        state.apply(entry)?;
+        seen.note(&state);
+    }
+    Ok(seen)
+}
+
+/// The credentials that need a new key: those somebody who could read them
+/// can't any more in `after`, and all of them when an All reader went (or
+/// `everyone`: the CAK is the derived one, which anyone with the VK derives).
+fn tainted(seen: &Exposure, after: &LogState, everyone: bool) -> Taint {
+    let all_reader_left = seen
+        .all
+        .iter()
+        .any(|u| !matches!(after.member(*u).map(|m| &m.scope), Some(Scope::All)));
+    if everyone || all_reader_left {
+        return Taint::Everything;
+    }
+    let mut ids = BTreeSet::new();
+    for (user, held) in &seen.selected {
+        for id in held {
+            if !after.member(*user).is_some_and(|m| m.scope.covers(*id)) {
+                ids.insert(*id);
+            }
+        }
+    }
+    Taint::Only(ids)
+}
+
+#[derive(Debug, PartialEq, Eq)]
+enum Taint {
+    Everything,
+    Only(BTreeSet<Uuid>),
+}
+
+impl Taint {
+    fn covers(&self, id: &Uuid) -> bool {
+        match self {
+            Taint::Everything => true,
+            Taint::Only(ids) => ids.contains(id),
+        }
+    }
+}
+
+/// The members the server reports as cut off by an administrator, checked
+/// against the verified member list.
+#[derive(Debug, PartialEq, Eq)]
+struct Departed {
+    /// Members of the signed list a Manager may sign the removal of.
+    users: Vec<Uuid>,
+    /// The server says the signer themselves was cut off: never signed.
+    claims_me: bool,
+}
+
+impl Departed {
+    fn of(listed: &[halo_server_api::MemberOut], state: &LogState, me: Uuid) -> Departed {
+        let claimed: Vec<Uuid> = listed
+            .iter()
+            .filter(|m| m.admin_removed && state.members.contains_key(&m.user_id))
+            .map(|m| m.user_id)
+            .collect();
+        Departed {
+            claims_me: claimed.contains(&me),
+            users: claimed.into_iter().filter(|u| *u != me).collect(),
+        }
+    }
+}
+
+/// Everything a rotation sends, built before the first request.
+struct Plan {
+    /// The `remove`s and then the `rotate`.
+    entries: Vec<LogEntry>,
+    new_keys: VaultKeys,
+    /// Every credential's key after the rotation (fresh or kept).
+    cks: HashMap<Uuid, VaultKey>,
+    grants: Vec<GrantKeys>,
+}
+
+fn log_failed(e: LogError) -> HaloError {
+    HaloError::unexpected(&format!("The member list can't take this rotation: {e}"))
+}
+
+impl VaultMembers {
+    fn progress(&self, done: usize, total: usize) {
+        if let Some(l) = self.account.listener() {
+            l.rotation_progress(
+                self.entry_id.clone(),
+                u32::try_from(done).unwrap_or(u32::MAX),
+                u32::try_from(total).unwrap_or(u32::MAX),
+            );
+        }
+    }
+
+    /// One rotation attempt, if one is due (or `derived`: the §6.3 rotation
+    /// out of the derived CAK, which isn't due by the server's reckoning).
+    pub(crate) fn rotate_once(&self, derived: bool) -> Result<Attempt, HaloError> {
+        let fresh = self.refresh_unchecked()?;
+        self.require_manager(&fresh)?;
+        if fresh.keys.key_id != fresh.state.key_id {
+            return Ok(Attempt::Behind);
+        }
+        let vault = self.vault;
+        let listed = self
+            .account
+            .call(|api, access| async move { api.members(&access, vault).await })?;
+        // Who the server says an administrator cut off, among the members the
+        // signed list has. The server's word alone never removes the one
+        // signing: it claiming this Manager is departed, while the verified
+        // list has them as a member, is reported and otherwise ignored.
+        let Departed { users, claims_me } =
+            Departed::of(&listed.members, &fresh.state, self.my_id());
+        if claims_me {
+            if let Some(l) = self.account.listener() {
+                l.vault_trust_problem(self.entry_id.clone(), TrustProblem::LogMismatch);
+            }
+        }
+        let departed = users;
+        if !departed.is_empty() {
+            if let Some(l) = self.account.listener() {
+                l.members_changed(self.entry_id.clone());
+            }
+        }
+        let due = if derived {
+            fresh.state.cak_key_id == CAK_DERIVED_KEY_ID
+        } else {
+            listed.rotation_due || !departed.is_empty()
+        };
+        if !due {
+            return Ok(Attempt::NotNeeded);
+        }
+        // Until the caller's guard drops this vault counts as being rotated.
+        lock(&self.account.follow().running).insert(vault);
+        // Catch up first, so what is staged is mostly what the server holds.
+        // Offline, the first request below fails the same way.
+        let _ = self.account.pull_vault(&self.core);
+        let plan = self.plan(&fresh, &departed)?;
+        self.run(&fresh, &plan)
+    }
+
+    fn plan(&self, fresh: &Fresh, departed: &[Uuid]) -> Result<Plan, HaloError> {
+        let (vault, me_id) = (self.vault, self.my_id());
+        let state = &fresh.state;
+        let now = now_secs();
+
+        // A signed `remove` for everyone an administrator cut off.
+        let mut after = state.clone();
+        let mut entries = Vec::new();
+        // Never the signer's own, whatever the caller passed.
+        for user in departed.iter().filter(|u| **u != me_id) {
+            let entry = sign(
+                &fresh.me,
+                after.next_entry(me_id, now, EntryBody::Remove { user: *user }),
+            )?;
+            after.apply(&entry).map_err(|e| match e {
+                LogError::NoManager => HaloError::last_manager(),
+                other => log_failed(other),
+            })?;
+            entries.push(entry);
+        }
+
+        // Nobody may be sealed to under a key that isn't the one pinned.
+        for user in after.members.keys().filter(|u| **u != me_id) {
+            if let Some(pin) = fresh.pins.get(*user)? {
+                if pin.changed.is_some() {
+                    return Err(HaloError::key_changed(
+                        pin.username.as_deref().unwrap_or("A member"),
+                    ));
+                }
+            }
+        }
+
+        // Which credentials need a new key.
+        let log = self.core.stored_trust()?.log;
+        let seen = exposure(vault, &log, &entries).map_err(log_failed)?;
+        let taint = tainted(&seen, &after, state.cak_key_id == CAK_DERIVED_KEY_ID);
+        let mut ids: BTreeSet<Uuid> = self
+            .core
+            .with_unlocked(|_, _, credentials, _| Ok(credentials.keys().copied().collect()))?;
+        // A Selected scope may still name a credential that was deleted: it
+        // gets a key nobody uses, so the entry and the grant stay whole.
+        for member in after.members.values() {
+            if let Scope::Selected(chosen) = &member.scope {
+                ids.extend(chosen);
+            }
+        }
+        let held = self.core.with_unlocked(|repo, _, _, _| {
+            Ok(ids
+                .iter()
+                .filter_map(|id| {
+                    let ck = repo.credential_keys(&[*id]).ok()?.remove(id)?;
+                    Some((*id, ck))
+                })
+                .collect::<HashMap<Uuid, VaultKey>>())
+        })?;
+        let cks: HashMap<Uuid, VaultKey> = ids
+            .iter()
+            .map(|id| {
+                let keep = if taint.covers(id) { None } else { held.get(id) };
+                (*id, keep.cloned().unwrap_or_else(VaultKey::generate))
+            })
+            .collect();
+
+        // The new keys, committed to by the `rotate`.
+        let (key_id, cak_id) = (state.key_id + 1, state.cak_key_id + 1);
+        let (new_vk, new_cak) = (VaultKey::generate(), VaultKey::generate());
+        let selected: Vec<MemberCks> = after
+            .members
+            .iter()
+            .filter_map(|(user, member)| match &member.scope {
+                Scope::Selected(chosen) => Some(MemberCks {
+                    user: *user,
+                    ck_commits: chosen
+                        .iter()
+                        .map(|id| CkCommitment {
+                            credential_id: *id,
+                            commitment: commit_credential_key(&cks[id], vault, *id),
+                        })
+                        .collect(),
+                }),
+                _ => None,
+            })
+            .collect();
+        let rotate = sign(
+            &fresh.me,
+            after.next_entry(
+                me_id,
+                now,
+                EntryBody::Rotate {
+                    key_id,
+                    vk_commit: commit_vault_key(&new_vk, vault, key_id),
+                    cak_key_id: cak_id,
+                    cak_commit: commit_cak(&new_cak, vault, cak_id),
+                    members: selected,
+                },
+            ),
+        )?;
+        after.apply(&rotate).map_err(log_failed)?;
+        entries.push(rotate);
+
+        // A fresh grant for each remaining member.
+        let mut grants = Vec::new();
+        for (user, member) in &after.members {
+            let to = public_of(&member.keys);
+            let wrapped_vk =
+                seal_vault_key(&to, vault, *user, &new_vk).map_err(HaloError::from_vault)?;
+            let mut grant = GrantKeys {
+                user_id: *user,
+                wrapped_vk: Blob(wrapped_vk),
+                wrapped_cak: None,
+                wrapped_cks: Vec::new(),
+            };
+            match &member.scope {
+                Scope::All => {
+                    let sealed =
+                        seal_cak(&to, vault, *user, &new_cak).map_err(HaloError::from_vault)?;
+                    grant.wrapped_cak = Some(Blob(sealed));
+                }
+                Scope::Selected(chosen) => {
+                    for id in chosen {
+                        let sealed = seal_credential_key(&to, vault, *user, *id, &cks[id])
+                            .map_err(HaloError::from_vault)?;
+                        grant.wrapped_cks.push(SealedCk {
+                            credential_id: *id,
+                            sealed: Blob(sealed),
+                        });
+                    }
+                }
+                Scope::None => {}
+            }
+            grants.push(grant);
+        }
+
+        let mut new_keys = VaultKeys::new(new_vk, key_id).with_cak(cak_id, new_cak);
+        new_keys.pk = fresh.keys.pk.clone();
+        Ok(Plan {
+            entries,
+            new_keys,
+            cks,
+            grants,
+        })
+    }
+
+    /// Opens the rotation, stages and commits it; abandons it on any failure.
+    fn run(&self, fresh: &Fresh, plan: &Plan) -> Result<Attempt, HaloError> {
+        let (vault, host) = (self.vault, self.account.host());
+        let request = StartRotationRequest {
+            new_key_id: plan.new_keys.key_id,
+            base_seq: fresh.state.head_seq,
+        };
+        let started = self.account.call_raw(|api, access| {
+            let request = request.clone();
+            async move { api.start_rotation(&access, vault, &request).await }
+        })?;
+        let rotation = match started {
+            Ok(started) => started.rotation_id,
+            Err(e) if e.code() == Some(ErrorCode::RotationOpen) => return Ok(Attempt::Open),
+            Err(e) if e.code() == Some(ErrorCode::LogConflict) => return Ok(Attempt::Conflict),
+            Err(e) => return Err(from_client(e, &host)),
+        };
+        let result = self.stage_and_commit(plan, rotation);
+        if !matches!(result, Ok(Attempt::Rotated)) {
+            // Best effort: an open rotation of ours would turn the next try
+            // away for an hour.
+            let _ = self.account.call_raw(|api, access| async move {
+                api.abandon_rotation(&access, vault, rotation).await
+            });
+        }
+        result
+    }
+
+    fn stage_and_commit(&self, plan: &Plan, rotation: Uuid) -> Result<Attempt, HaloError> {
+        let (vault, host) = (self.vault, self.account.host());
+        let mut only: Option<HashSet<Uuid>> = None;
+        let (mut done, mut total) = (0, 0);
+        for attempt in 0..MAX_COMMIT_TRIES {
+            let sealed = self.core.with_unlocked(|repo, _, _, _| {
+                repo.reseal_records_for_rotation(&plan.new_keys, &plan.cks, only.as_ref())
+                    .map_err(HaloError::from_repo)
+            })?;
+            // Only records the server has can be staged: one that was never
+            // pushed goes out later, under the new key.
+            let mut records: Vec<StagedRecord> = sealed
+                .iter()
+                .filter_map(|r| {
+                    let from_seq = version_to_seq(r.from_version.as_deref());
+                    (from_seq > 0).then(|| StagedRecord {
+                        id: r.id.to_string(),
+                        rtype: r.rtype.clone(),
+                        schema: r.schema,
+                        from_seq,
+                        envelope: Blob(r.envelope.clone()),
+                        deleted: false,
+                    })
+                })
+                .collect();
+            // Records the server named that are gone here: drop their copies.
+            if let Some(ids) = &only {
+                let kept: HashSet<Uuid> = sealed.iter().map(|r| r.id).collect();
+                records.extend(
+                    ids.iter()
+                        .filter(|id| !kept.contains(id))
+                        .map(|id| StagedRecord {
+                            id: id.to_string(),
+                            rtype: "node".into(),
+                            schema: 1,
+                            from_seq: 0,
+                            envelope: Blob(Vec::new()),
+                            deleted: true,
+                        }),
+                );
+            }
+            if attempt == 0 {
+                total = records.len();
+                self.progress(0, total);
+            }
+
+            let mut changed: Option<Vec<String>> = None;
+            for batch in batches(records) {
+                let staged = batch.len();
+                let request = StageRequest { records: batch };
+                let sent = self.account.call_raw(|api, access| {
+                    let request = request.clone();
+                    async move { api.stage_records(&access, vault, rotation, &request).await }
+                })?;
+                match sent {
+                    Ok(()) => {
+                        if attempt == 0 {
+                            done += staged;
+                            self.progress(done, total);
+                        }
+                    }
+                    Err(e) if e.code() == Some(ErrorCode::ChangedSinceStage) => {
+                        changed = Some(e.ids().map(<[String]>::to_vec).unwrap_or_default());
+                        break;
+                    }
+                    Err(e) => return Err(from_client(e, &host)),
+                }
+            }
+            #[cfg(test)]
+            if let Some(hook) = lock(&self.account.follow().after_staging).take() {
+                hook();
+            }
+            if changed.is_none() {
+                // Nothing may move this vault between the commit and its
+                // adoption but this thread.
+                let key_lock = self.account.follow().key_lock(vault);
+                let _held = lock(&key_lock);
+                let request = CommitRotationRequest {
+                    entries: plan
+                        .entries
+                        .iter()
+                        .map(|e| Blob(e.to_bytes().to_vec()))
+                        .collect(),
+                    grants: plan.grants.clone(),
+                };
+                let sent = self.account.call_raw(|api, access| {
+                    let request = request.clone();
+                    async move {
+                        api.commit_rotation(&access, vault, rotation, &request)
+                            .await
+                    }
+                })?;
+                match sent {
+                    Ok(_) => {
+                        self.progress(total, total);
+                        self.adopt(plan);
+                        return Ok(Attempt::Rotated);
+                    }
+                    Err(e) if e.code() == Some(ErrorCode::ChangedSinceStage) => {
+                        changed = Some(e.ids().map(<[String]>::to_vec).unwrap_or_default());
+                    }
+                    Err(e) if e.code() == Some(ErrorCode::LogConflict) => {
+                        return Ok(Attempt::Conflict)
+                    }
+                    Err(e) => return Err(from_client(e, &host)),
+                }
+            }
+            // Records were pushed (or deleted) meanwhile: pull them, then
+            // stage those again.
+            let _ = self.account.pull_vault(&self.core);
+            only = Some(
+                changed
+                    .unwrap_or_default()
+                    .iter()
+                    .filter_map(|id| Uuid::parse_str(id).ok())
+                    .collect(),
+            );
+        }
+        Err(HaloError::new(
+            ErrorKind::Unexpected,
+            "The vault kept changing while its keys were being rotated. This is tried again later.",
+            true,
+        ))
+    }
+
+    /// The commit landed: fetch and verify what the server now holds, and move
+    /// this device to it (with the fresh credential keys this rotation chose,
+    /// which an All-scope grant doesn't carry). Failing here leaves the vault
+    /// on its old keys for the follow pass the server's `rekeyed` starts.
+    fn adopt(&self, plan: &Plan) {
+        let (vault, user) = (self.vault, self.account.user_id());
+        let adopted = (|| {
+            let me = self.account.keys_copy()?;
+            let stored = self.core.stored_trust()?;
+            let Fetched { verified, cache } =
+                self.account
+                    .fetch_trust(vault, &stored, Some(&self.core), &me)?;
+            if verified.state.key_id != plan.new_keys.key_id {
+                // Another rotation followed at once: the follow pass takes it.
+                return Ok(false);
+            }
+            self.core
+                .adopt_rekey(verified.keys, &plan.cks, &cache, user)?;
+            Ok::<_, HaloError>(true)
+        })();
+        match adopted {
+            Ok(true) => {
+                self.account.with_driver(|d| {
+                    d.repull(vault);
+                    d.keys_changed(vault);
+                });
+            }
+            Ok(false) => {}
+            Err(e) => {
+                if let (Some(problem), Some(l)) = (TrustProblem::of(&e), self.account.listener()) {
+                    l.vault_trust_problem(self.entry_id.clone(), problem);
+                }
+            }
+        }
+    }
+}
+
+/// Splits records into staging requests of at most 200 records and
+/// [`BATCH_BYTES`] of envelopes (a record bigger than that goes alone).
+fn batches(records: Vec<StagedRecord>) -> Vec<Vec<StagedRecord>> {
+    let mut out: Vec<Vec<StagedRecord>> = Vec::new();
+    let mut bytes = 0;
+    for record in records {
+        let size = record.envelope.len();
+        let fits = out
+            .last()
+            .is_some_and(|b| b.len() < MAX_BATCH_RECORDS && bytes + size <= BATCH_BYTES);
+        if !fits {
+            out.push(Vec::new());
+            bytes = 0;
+        }
+        bytes += size;
+        if let Some(batch) = out.last_mut() {
+            batch.push(record);
+        }
+    }
+    out
+}
+
+// --- following ------------------------------------------------------------------------
+
+/// A shared-vault event arrived for `vault`: follow it on a thread (the
+/// observer runs on the sync runtime and mustn't block). Events that arrive
+/// before the pass starts are answered by that same pass.
+pub(crate) fn follow_in_background(account: Arc<ServerAccount>, vault: Uuid, event: VaultEvent) {
+    if let VaultEvent::Rekeyed { key_id } | VaultEvent::StaleKey { key_id } = event {
+        let follow = account.follow();
+        lock(&follow.needed)
+            .entry(vault)
+            .and_modify(|k| *k = (*k).max(key_id))
+            .or_insert(key_id);
+    }
+    if !lock(&account.follow().queued).insert(vault) {
+        return;
+    }
+    let queued = account.clone();
+    if !spawn("halo-follow", move || follow(&account, vault)) {
+        lock(&queued.follow().queued).remove(&vault);
+    }
+}
+
+/// Follow passes that waited for the account's key pair run now.
+pub(crate) fn resume_parked(account: &Arc<ServerAccount>) {
+    let parked: Vec<Uuid> = lock(&account.follow().parked).drain().collect();
+    for vault in parked {
+        follow_in_background(account.clone(), vault, VaultEvent::MembersChanged);
+    }
+}
+
+fn follow(account: &Arc<ServerAccount>, vault: Uuid) {
+    lock(&account.follow().queued).remove(&vault);
+    let Some(entry_id) = account.entry_for_vault(vault) else {
+        return;
+    };
+    let key_lock = account.follow().key_lock(vault);
+    let timing = account.timing();
+    let mut delay = timing.backoff_initial;
+    loop {
+        let needed = lock(&account.follow().needed).remove(&vault);
+        // The lock is held for one pass only, never while waiting to retry.
+        let result = {
+            let _held = lock(&key_lock);
+            follow_once(account, vault, &entry_id, needed)
+        };
+        let Err(e) = result else {
+            return;
+        };
+        if let Some(n) = needed {
+            // Not judged: the next pass does it.
+            lock(&account.follow().needed)
+                .entry(vault)
+                .and_modify(|k| *k = (*k).max(n))
+                .or_insert(n);
+        }
+        if let Some(problem) = TrustProblem::of(&e) {
+            if let Some(l) = account.listener() {
+                l.vault_trust_problem(entry_id, problem);
+            }
+            return;
+        }
+        if e.kind() == ErrorKind::Locked {
+            lock(&account.follow().parked).insert(vault);
+            return;
+        }
+        if !is_retryable(&e) || !account.is_syncing(vault) {
+            return;
+        }
+        std::thread::sleep(delay);
+        delay = (delay * 2).min(timing.backoff_max);
+    }
+}
+
+/// Whether two sets of keys are the same keys.
+fn same_keys(a: &VaultKeys, b: &VaultKeys) -> bool {
+    let same = |x: &VaultKey, y: &VaultKey| x.as_bytes() == y.as_bytes();
+    let cak = match (&a.cak, &b.cak) {
+        (None, None) => true,
+        (Some((i, x)), Some((j, y))) => i == j && same(x, y),
+        _ => false,
+    };
+    let pk = match (&a.pk, &b.pk) {
+        (None, None) => true,
+        (Some(x), Some(y)) => same(x, y),
+        _ => false,
+    };
+    a.key_id == b.key_id
+        && same(&a.vk, &b.vk)
+        && cak
+        && pk
+        && a.cks.len() == b.cks.len()
+        && a.cks
+            .iter()
+            .all(|(id, x)| b.cks.get(id).is_some_and(|y| same(x, y)))
+}
+
+/// One follow pass (see the module docs), with the vault's key lock held.
+/// `needed` is the key generation a `rekeyed` event or a `stale_key` push
+/// named, if any.
+fn follow_once(
+    account: &Arc<ServerAccount>,
+    vault: Uuid,
+    entry_id: &str,
+    needed: Option<u32>,
+) -> Result<(), HaloError> {
+    let core = account.registry()?.core(entry_id.to_owned())?;
+    if core.state() != VaultState::Unlocked {
+        // A locked vault follows when it is opened (`ServerAccount::unlock_vault`).
+        return Ok(());
+    }
+    let me = account.keys_copy()?;
+    let user = account.user_id();
+    let stored = core.stored_trust()?;
+    let Fetched {
+        verified, cache, ..
+    } = account.fetch_trust(vault, &stored, Some(&core), &me)?;
+    let held = core.server_keys()?;
+    let role = verified.role;
+    let keys = verified.keys;
+    let generation = keys.key_id;
+    let rekeyed = generation > held.key_id;
+    if rekeyed {
+        core.adopt_rekey(keys, &HashMap::new(), &cache, user)?;
+        account.settle_coverage(&core, vault);
+    } else {
+        // The same generation (or, against the checkpoint, a lie about an
+        // older one: refused): stored, with the keys swapped if the grant
+        // changed, and a widened scope re-pulled.
+        account.adopt_current(&core, vault, keys, &cache)?;
+    }
+
+    // Records under a generation the verified log never reached (a server
+    // naming a key that can't exist) would pause the vault for good: the
+    // problem is reported and the sync resumes with the keys held, the
+    // records it can't open left aside.
+    let bogus = needed.is_some_and(|n| n > generation);
+    let repeat = {
+        let mut ignored = lock(&account.follow().ignored);
+        if bogus {
+            ignored.insert(vault, generation) == Some(generation)
+        } else {
+            if ignored.get(&vault).is_some_and(|c| generation > *c) {
+                ignored.remove(&vault);
+            }
+            false
+        }
+    };
+    account.with_driver(|d| {
+        if rekeyed {
+            // Every `seq` is new after a rotation.
+            d.repull(vault);
+        }
+        // Resumes a vault paused for keys it holds now (or, for a bogus
+        // generation, ignores). A repeat of the same lie isn't resumed at
+        // once, so a server can't spin the sync: it goes on at its next turn.
+        if !repeat {
+            d.keys_changed(vault);
+        }
+    });
+    if let Some(l) = account.listener() {
+        l.members_changed(entry_id.to_owned());
+        if bogus {
+            l.vault_trust_problem(entry_id.to_owned(), TrustProblem::KeysMismatch);
+        }
+    }
+    if role == Role::Manager {
+        rotate_in_background(account, entry_id);
+    }
+    Ok(())
+}
+
+// --- what the cursor has covered --------------------------------------------------------
+
+/// Meta key: the [`Coverage`] the vault's sync cursor last advanced under.
+pub(crate) const META_SERVER_COVERAGE: &str = "server_coverage";
+
+/// Which credentials a member's keys can read: the CAK (every credential) or
+/// the chosen credentials' keys. The server holds back what a member can't
+/// read, so the sync cursor moves past it; when the coverage grows, the
+/// cursor starts over (`ServerSync::repull`), whichever path first saw the
+/// wider grant.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct Coverage {
+    pub(crate) cak: bool,
+    pub(crate) cks: BTreeSet<Uuid>,
+}
+
+impl Coverage {
+    pub(crate) fn of(keys: &VaultKeys) -> Self {
+        Coverage {
+            cak: keys.cak.is_some(),
+            cks: keys.cks.keys().copied().collect(),
+        }
+    }
+
+    /// `1 | 0` for the CAK, then each credential id (16 bytes, sorted).
+    pub(crate) fn encode(&self) -> Vec<u8> {
+        let mut out = vec![u8::from(self.cak)];
+        for id in &self.cks {
+            out.extend_from_slice(id.as_bytes());
+        }
+        out
+    }
+
+    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
+        let (flag, rest) = bytes.split_first()?;
+        if *flag > 1 || rest.len() % 16 != 0 {
+            return None;
+        }
+        Some(Coverage {
+            cak: *flag == 1,
+            cks: rest
+                .chunks(16)
+                .filter_map(|c| Uuid::from_slice(c).ok())
+                .collect(),
+        })
+    }
+
+    /// True when everything `other` reads is read by `self` too.
+    pub(crate) fn covers(&self, other: &Coverage) -> bool {
+        self.cak || (!other.cak && other.cks.is_subset(&self.cks))
+    }
+}
+
+impl ServerAccount {
+    /// Compares what the unlocked vault's keys cover now with what the sync
+    /// cursor last advanced under (stored with the vault). Wider coverage
+    /// re-pulls from the start and stores the new coverage once the driver
+    /// has taken the request (without a running driver it is asked again at
+    /// the next refresh); the same or narrower coverage is just stored. Call
+    /// after any verified refresh has been adopted, with the key lock held.
+    pub(crate) fn settle_coverage(&self, core: &HaloCore, vault: Uuid) {
+        let Ok(keys) = core.server_keys() else {
+            return;
+        };
+        let now = Coverage::of(&keys);
+        let before = core
+            .with_vault_store(|store| {
+                store
+                    .meta_get(META_SERVER_COVERAGE)
+                    .map_err(HaloError::from_store)
+            })
+            .ok()
+            .flatten()
+            .flatten()
+            .and_then(|b| Coverage::decode(&b));
+        let settled = match before {
+            Some(before) if before == now => return,
+            Some(before) if !before.covers(&now) => {
+                self.with_driver(|d| d.repull(vault)).unwrap_or(false)
+            }
+            // Nothing stored yet, or a narrowing: nothing new to see.
+            _ => true,
+        };
+        if settled {
+            let _ = core.set_meta(META_SERVER_COVERAGE, Some(&now.encode()));
+        }
+    }
+
+    /// Moves the unlocked vault to a verified fetch of its own key generation
+    /// (`keys` and `cache` from [`ServerAccount::fetch_trust`]; the caller
+    /// holds the vault's key lock): the same keys are just cached, other keys
+    /// of the same generation (a credential key added or taken away) replace
+    /// the held ones, and the coverage is settled. A newer generation isn't
+    /// touched ([`Adopted::Newer`]): the follow pass takes it with the rows.
+    pub(crate) fn adopt_current(
+        &self,
+        core: &HaloCore,
+        vault: Uuid,
+        keys: VaultKeys,
+        cache: &crate::server_trust::TrustCache,
+    ) -> Result<Adopted, HaloError> {
+        let held = core.server_keys()?;
+        if keys.key_id < held.key_id {
+            return Err(HaloError::log_mismatch());
+        }
+        if keys.key_id > held.key_id {
+            return Ok(Adopted::Newer);
+        }
+        let user = self.user_id();
+        if same_keys(&held, &keys) {
+            core.save_trust_cache(cache, user)?;
+        } else {
+            core.update_server_keys(keys, cache, user)?;
+        }
+        self.settle_coverage(core, vault);
+        Ok(Adopted::Current)
+    }
+}
+
+/// What [`ServerAccount::adopt_current`] did.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub(crate) enum Adopted {
+    /// The keys are the vault's current generation and were stored.
+    Current,
+    /// The server is on a newer generation than this device holds.
+    Newer,
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use halo_core_vault::UserKeyPair;
+    use halo_vault_log::{genesis_entry, PublicKeys};
+
+    fn key_pair() -> (UserKeyPair, PublicKeys) {
+        let keys = UserKeyPair::generate();
+        let p = keys.public();
+        (
+            keys,
+            PublicKeys {
+                x25519: p.x25519,
+                ed25519: p.ed25519,
+            },
+        )
+    }
+
+    fn signed(keys: &UserKeyPair, unsigned: halo_vault_log::UnsignedEntry) -> LogEntry {
+        let message = unsigned.signing_message().unwrap();
+        unsigned.into_signed(keys.sign(&message)).unwrap()
+    }
+
+    /// ada (Manager) adds bob (Selected {a}), then widens him to {a, b}.
+    fn log_of(vault: Uuid, ada: Uuid, bob: Uuid) -> (Vec<LogEntry>, UserKeyPair) {
+        let (ada_keys, ada_pub) = key_pair();
+        let (_, bob_pub) = key_pair();
+        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
+        let commit = |id: Uuid| CkCommitment {
+            credential_id: id,
+            commitment: [id.as_u128() as u8; 32],
+        };
+        let genesis = signed(
+            &ada_keys,
+            genesis_entry(vault, 0, ada, ada_pub, 1, [1; 32], 2, [2; 32]),
+        );
+        let mut state = replay(vault, std::slice::from_ref(&genesis)).unwrap();
+        let mut log = vec![genesis];
+        for body in [
+            EntryBody::Add {
+                user: bob,
+                keys: bob_pub,
+                role: Role::Editor,
+                scope: Scope::Selected(vec![a]),
+                ck_commits: vec![commit(a)],
+            },
+            EntryBody::Change {
+                user: bob,
+                role: Role::Editor,
+                scope: Scope::Selected(vec![a, b]),
+                ck_commits: vec![commit(a), commit(b)],
+            },
+        ] {
+            let entry = signed(&ada_keys, state.next_entry(ada, 0, body));
+            state.apply(&entry).unwrap();
+            log.push(entry);
+        }
+        (log, ada_keys)
+    }
+
+    #[test]
+    fn exposure_follows_the_log_since_the_last_rotation() {
+        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
+        let (log, ada_keys) = log_of(vault, ada, bob);
+        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
+        let seen = exposure(vault, &log, &[]).unwrap();
+        assert_eq!(seen.all, BTreeSet::from([ada]));
+        assert_eq!(seen.selected[&bob], BTreeSet::from([a, b]));
+
+        // Bob is removed by an entry about to be committed: his credentials
+        // are tainted, and nobody else's.
+        let state = replay(vault, &log).unwrap();
+        let remove = signed(
+            &ada_keys,
+            state.next_entry(ada, 0, EntryBody::Remove { user: bob }),
+        );
+        let mut after = state.clone();
+        after.apply(&remove).unwrap();
+        let seen = exposure(vault, &log, std::slice::from_ref(&remove)).unwrap();
+        assert_eq!(
+            tainted(&seen, &after, false),
+            Taint::Only(BTreeSet::from([a, b]))
+        );
+        // Still a member with the same scope: nothing is tainted.
+        let seen = exposure(vault, &log, &[]).unwrap();
+        assert_eq!(tainted(&seen, &state, false), Taint::Only(BTreeSet::new()));
+        // The derived CAK taints everything, whoever stays.
+        assert_eq!(tainted(&seen, &state, true), Taint::Everything);
+    }
+
+    #[test]
+    fn a_departed_all_reader_taints_every_credential() {
+        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
+        let (ada_keys, ada_pub) = key_pair();
+        let (_, bob_pub) = key_pair();
+        let genesis = signed(
+            &ada_keys,
+            genesis_entry(vault, 0, ada, ada_pub, 1, [1; 32], 2, [2; 32]),
+        );
+        let mut state = replay(vault, std::slice::from_ref(&genesis)).unwrap();
+        let add = signed(
+            &ada_keys,
+            state.next_entry(
+                ada,
+                0,
+                EntryBody::Add {
+                    user: bob,
+                    keys: bob_pub,
+                    role: Role::Viewer,
+                    scope: Scope::All,
+                    ck_commits: vec![],
+                },
+            ),
+        );
+        state.apply(&add).unwrap();
+        let log = vec![genesis, add];
+        let remove = signed(
+            &ada_keys,
+            state.next_entry(ada, 0, EntryBody::Remove { user: bob }),
+        );
+        let mut after = state.clone();
+        after.apply(&remove).unwrap();
+        let seen = exposure(vault, &log, std::slice::from_ref(&remove)).unwrap();
+        assert_eq!(tainted(&seen, &after, false), Taint::Everything);
+        // A narrowing counts the same as a removal.
+        let narrow = signed(
+            &ada_keys,
+            state.next_entry(
+                ada,
+                0,
+                EntryBody::Change {
+                    user: bob,
+                    role: Role::Viewer,
+                    scope: Scope::None,
+                    ck_commits: vec![],
+                },
+            ),
+        );
+        let mut narrowed = state.clone();
+        narrowed.apply(&narrow).unwrap();
+        let mut log = log;
+        log.push(narrow);
+        let seen = exposure(vault, &log, &[]).unwrap();
+        assert_eq!(tainted(&seen, &narrowed, false), Taint::Everything);
+    }
+
+    fn listed(user: Uuid, admin_removed: bool) -> halo_server_api::MemberOut {
+        halo_server_api::MemberOut {
+            user_id: user,
+            username: "x".into(),
+            role: halo_server_api::Role::Viewer,
+            scope: halo_server_api::Scope::All,
+            admin_removed,
+            added_at: 0,
+        }
+    }
+
+    /// The server's `admin_removed` is a claim: it names only members of the
+    /// signed list, and never the signer.
+    #[test]
+    fn a_server_claim_that_the_signer_was_cut_off_names_nobody() {
+        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
+        let (log, _) = log_of(vault, ada, bob);
+        let state = replay(vault, &log).unwrap();
+        let stranger = Uuid::new_v4();
+        let members = [
+            listed(ada, true),
+            listed(bob, true),
+            listed(stranger, true),
+            listed(Uuid::new_v4(), false),
+        ];
+        // Ada signs: she is never in the list of who to remove, but the
+        // claim is noticed; bob is a real member, a stranger isn't.
+        assert_eq!(
+            Departed::of(&members, &state, ada),
+            Departed {
+                users: vec![bob],
+                claims_me: true
+            }
+        );
+        // Marking only another member is the real administrator path.
+        assert_eq!(
+            Departed::of(&[listed(bob, true), listed(ada, false)], &state, ada),
+            Departed {
+                users: vec![bob],
+                claims_me: false
+            }
+        );
+        assert_eq!(
+            Departed::of(&[listed(ada, true)], &state, ada),
+            Departed {
+                users: vec![],
+                claims_me: true
+            }
+        );
+    }
+
+    /// Even if a caller named the signer, a rotation never signs their own
+    /// removal; the other departed member's is signed.
+    #[test]
+    fn a_rotation_never_signs_the_managers_own_removal() {
+        use crate::server_members_tests::{all, trio};
+        let t = trio();
+        t.add(&t.bob, crate::MemberRole::Editor, all()).unwrap();
+        let fresh = t.m.refresh_unchecked().unwrap();
+        let (ada, bob) = (t.ada.user_id(), t.bob.user_id());
+        let plan = t.m.plan(&fresh, &[ada, bob]).unwrap();
+        let kinds: Vec<_> = plan.entries.iter().map(|e| e.body().kind_name()).collect();
+        assert_eq!(kinds, ["remove", "rotate"]);
+        assert!(matches!(
+            plan.entries[0].body(),
+            EntryBody::Remove { user } if *user == bob
+        ));
+        // Only ada is left in the new grants, and ada is still a member.
+        assert_eq!(plan.grants.len(), 1);
+        assert_eq!(plan.grants[0].user_id, ada);
+        let none = t.m.plan(&fresh, &[ada]).unwrap();
+        assert_eq!(none.entries.len(), 1, "just the rotate");
+    }
+
+    #[test]
+    fn coverage_round_trips_and_orders_by_what_it_reads() {
+        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
+        let selected = |ids: &[Uuid]| Coverage {
+            cak: false,
+            cks: ids.iter().copied().collect(),
+        };
+        let all = Coverage {
+            cak: true,
+            cks: BTreeSet::new(),
+        };
+        for c in [&all, &selected(&[]), &selected(&[a, b])] {
+            assert_eq!(Coverage::decode(&c.encode()).as_ref(), Some(c));
+        }
+        assert_eq!(Coverage::decode(&[]), None);
+        assert_eq!(Coverage::decode(&[2]), None);
+        assert_eq!(Coverage::decode(&[0, 1, 2, 3]), None);
+        assert!(all.covers(&selected(&[a])));
+        assert!(!selected(&[a, b]).covers(&all));
+        assert!(selected(&[a, b]).covers(&selected(&[a])));
+        assert!(!selected(&[a]).covers(&selected(&[a, b])));
+        assert!(selected(&[a]).covers(&selected(&[])));
+    }
+
+    fn staged(id: usize, bytes: usize) -> StagedRecord {
+        StagedRecord {
+            id: format!("r{id}"),
+            rtype: "node".into(),
+            schema: 2,
+            from_seq: 1,
+            envelope: Blob(vec![0; bytes]),
+            deleted: false,
+        }
+    }
+
+    #[test]
+    fn staging_batches_respect_the_record_and_byte_limits() {
+        assert!(batches(Vec::new()).is_empty());
+        let many: Vec<_> = (0..450).map(|i| staged(i, 10)).collect();
+        let sizes: Vec<usize> = batches(many).iter().map(Vec::len).collect();
+        assert_eq!(sizes, [200, 200, 50]);
+
+        let big = BATCH_BYTES / 2 + 1;
+        let sizes: Vec<usize> = batches(vec![staged(0, big), staged(1, big), staged(2, 5)])
+            .iter()
+            .map(Vec::len)
+            .collect();
+        assert_eq!(sizes, [1, 2], "the second big one starts a new batch");
+        // One record over the limit still goes, alone.
+        let sizes: Vec<usize> = batches(vec![staged(0, BATCH_BYTES + 1), staged(1, 5)])
+            .iter()
+            .map(Vec::len)
+            .collect();
+        assert_eq!(sizes, [1, 1]);
+    }
+}
diff --git a/crates/ffi/src/server_rotation_tests.rs b/crates/ffi/src/server_rotation_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..9c09a03bd03d11d5abc9d8d2490c97d2d7d06e6c
--- /dev/null
+++ b/crates/ffi/src/server_rotation_tests.rs
@@ -0,0 +1,932 @@
+//! Key rotation and rekeys end to end (spec §4.3, §5.3, §6.1, §6.3), against
+//! the in-process server with three accounts: ada (Manager), bob and cy.
+//! Rotations run by themselves here, as they do in the app.
+
+use std::sync::atomic::{AtomicUsize, Ordering};
+use std::sync::Arc;
+use std::time::Duration;
+
+use halo_core_store::{RecordRow, Repository, Store, VaultKeys};
+use halo_core_vault::{derive_cak, VaultKey};
+use halo_server_api::RecordOut;
+use halo_vault_log::{replay, EntryBody};
+use uuid::Uuid;
+
+use crate::server_members_tests::{
+    add_credential, all, credential_names, kind, selected, trio, Trio,
+};
+use crate::server_testing::eventually;
+use crate::server_trust::test_vault;
+use crate::server_trust_tests::{create_legacy_vault, sealed_vk_for, sql_err, tamper};
+use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
+use crate::{CredentialScope, ErrorKind, HaloCore, MemberRole, Position, TrustProblem};
+
+/// Ada's vault with rotations switched on.
+fn rotating_trio() -> Trio {
+    let t = trio();
+    t.ada.follow().pause_rotations(false);
+    t
+}
+
+fn vault_of(t: &Trio) -> Uuid {
+    t.ada_core.header_vault_id().unwrap()
+}
+
+/// Every record the server holds for the vault, as ada pulls them.
+fn server_records(t: &Trio) -> Vec<RecordOut> {
+    let vault = vault_of(t);
+    t.ada
+        .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
+        .unwrap()
+        .records
+}
+
+fn key_id_on_server(t: &Trio) -> u32 {
+    t.ada.vault_summary(vault_of(t)).unwrap().grant.key_id
+}
+
+/// How many of the server's live non-overlay records `keys` can open.
+fn readable_with(keys: &VaultKeys, records: &[RecordOut]) -> usize {
+    let repo = Repository::with_keys(Store::open_in_memory().unwrap(), keys.clone(), true);
+    records
+        .iter()
+        .filter(|r| !r.deleted && r.rtype != "overlay")
+        .filter(|r| {
+            let row = RecordRow {
+                id: Uuid::parse_str(&r.id).unwrap(),
+                rtype: r.rtype.clone(),
+                schema: r.schema,
+                envelope: r.envelope.as_bytes().to_vec(),
+                deleted: false,
+                version: None,
+            };
+            repo.payload(&row).is_ok()
+        })
+        .count()
+}
+
+fn live_records(records: &[RecordOut]) -> usize {
+    records
+        .iter()
+        .filter(|r| !r.deleted && r.rtype != "overlay")
+        .count()
+}
+
+/// What a member held before a rotation: their keys and the key of each credential.
+fn keys_held(core: &HaloCore, credentials: &[&String]) -> VaultKeys {
+    let ids: Vec<Uuid> = credentials
+        .iter()
+        .map(|id| Uuid::parse_str(id).unwrap())
+        .collect();
+    let cks = core
+        .with_unlocked(|repo, _, _, _| Ok(repo.credential_keys(&ids).unwrap()))
+        .unwrap();
+    core.server_keys().unwrap().with_cks(cks)
+}
+
+fn wait_rotated(t: &Trio, key_id: u32) {
+    eventually("the rotation ended", || {
+        key_id_on_server(t) == key_id
+            && !t.info().rotation_due
+            && !t.ada.follow().is_rotating(vault_of(t))
+    });
+}
+
+fn log_kinds(core: &HaloCore) -> Vec<&'static str> {
+    core.stored_trust()
+        .unwrap()
+        .log
+        .iter()
+        .map(|e| e.body().kind_name())
+        .collect()
+}
+
+fn folder(core: &HaloCore, name: &str) -> String {
+    core.create_folder(None, name.into(), Position::End)
+        .unwrap()
+}
+
+fn node_name(core: &HaloCore, id: &str) -> Option<String> {
+    core.node(id.to_owned()).ok().map(|n| n.name)
+}
+
+#[test]
+fn removing_a_member_rotates_the_keys_and_the_old_keys_open_nothing_new() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let (cy_entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
+    let bob_before = keys_held(&bob_core, &[&t.root, &t.db]);
+    assert_eq!(bob_before.key_id, 1);
+    let before = server_records(&t);
+    assert_eq!(readable_with(&bob_before, &before), live_records(&before));
+
+    t.m.remove(t.bob.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+
+    // The log: the removal, then the rotation that follows it.
+    assert_eq!(
+        log_kinds(&t.ada_core),
+        ["genesis", "add", "add", "remove", "rotate"]
+    );
+    let info = t.info();
+    assert!(!info.rotation_due && !info.rotating);
+    assert_eq!(info.members.len(), 2);
+
+    // Everything on the server is under the new key: bob's old VK, CAK and
+    // credential keys open none of it, ada's new keys open all of it.
+    let after = server_records(&t);
+    assert_eq!(live_records(&after), live_records(&before));
+    assert!(after
+        .iter()
+        .filter(|r| r.rtype != "overlay")
+        .all(|r| r.key_id == 2));
+    assert_eq!(readable_with(&bob_before, &after), 0);
+    let ada_now = t.ada_core.server_keys().unwrap();
+    assert_eq!(ada_now.key_id, 2);
+    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
+
+    // Progress was reported, ending with everything staged, and each device's
+    // members screen was told.
+    let progress = t.d_ada.listener.progress.lock().unwrap().clone();
+    let total = u32::try_from(live_records(&before)).unwrap();
+    assert_eq!(progress.first().unwrap(), &(t.entry.id.clone(), 0, total));
+    assert_eq!(
+        progress.last().unwrap(),
+        &(t.entry.id.clone(), total, total)
+    );
+    assert!(!t.d_ada.listener.members_changed.lock().unwrap().is_empty());
+
+    // Cy follows: new keys, still reads everything, and sync carries on.
+    eventually("cy holds key 2", || cy_core.server_key_id() == Some(2));
+    eventually("cy was told", || {
+        t.d_cy
+            .listener
+            .members_changed
+            .lock()
+            .unwrap()
+            .contains(&cy_entry.id)
+    });
+    assert_eq!(credential_names(&cy_core), ["db login", "root login"]);
+    add_credential(&t.ada_core, "after");
+    eventually("cy gets what ada adds under the new key", || {
+        credential_names(&cy_core).contains(&"after".to_owned())
+    });
+    assert_eq!(cy_core.status().unwrap().unreadable, 0);
+    assert_eq!(cy_core.status().unwrap().quarantined, 0);
+    // Bob is out, and his device was told.
+    eventually("bob was told the vault is gone", || {
+        !t.d_bob.listener.gone.lock().unwrap().is_empty()
+    });
+}
+
+#[test]
+fn a_record_pushed_during_staging_is_restaged_and_the_rotation_commits() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let hooked = Arc::new(AtomicUsize::new(0));
+    let during = Arc::new(std::sync::Mutex::new(None));
+    {
+        // Between staging and the commit, bob pushes a new folder.
+        let (bob_core, hooked, during) = (bob_core.clone(), hooked.clone(), during.clone());
+        t.ada.follow().after_staging(move || {
+            hooked.fetch_add(1, Ordering::SeqCst);
+            *during.lock().unwrap() = Some(folder(&bob_core, "During"));
+            eventually("bob's folder reached the server", || {
+                bob_core.clone().sync().status().unwrap().pending == 0
+            });
+        });
+    }
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+
+    assert_eq!(hooked.load(Ordering::SeqCst), 1);
+    let during = during.lock().unwrap().clone().unwrap();
+    let after = server_records(&t);
+    let folder_row = after.iter().find(|r| r.id == during).unwrap();
+    assert_eq!(folder_row.key_id, 2, "the late record was re-keyed too");
+    assert!(after.iter().all(|r| r.rtype == "overlay" || r.key_id == 2));
+    let ada_now = t.ada_core.server_keys().unwrap();
+    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
+    eventually("ada sees it", || {
+        node_name(&t.ada_core, &during).as_deref() == Some("During")
+    });
+    eventually("bob follows", || bob_core.server_key_id() == Some(2));
+    assert_eq!(node_name(&bob_core, &during).as_deref(), Some("During"));
+}
+
+#[test]
+fn an_offline_member_catches_up_after_a_rotation_and_keeps_an_unsent_edit() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let lab = folder(&t.ada_core, "Lab");
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    eventually("bob has the folder", || {
+        node_name(&bob_core, &lab).is_some()
+    });
+    let token = t
+        .d_bob
+        .listener
+        .tokens
+        .lock()
+        .unwrap()
+        .last()
+        .cloned()
+        .unwrap_or_else(|| t.bob_token.clone());
+    let private = t.bob.keys_copy().unwrap().private_bytes().to_vec();
+
+    // Bob goes offline (the app quits) and edits: the edit stays in his outbox.
+    t.bob.sign_out_locally_for_tests();
+    bob_core.rename(lab.clone(), "Lab (bob)".into()).unwrap();
+    assert_eq!(bob_core.clone().sync().status().unwrap().pending, 1);
+    assert_eq!(bob_core.server_key_id(), Some(1));
+
+    // The vault is rotated meanwhile.
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+
+    // Bob comes back: his first pull meets records under a key he lacks, so he
+    // follows the rotation, reseals his edit under the new key and goes on.
+    t.bob.resume(token, Some(private)).unwrap();
+    eventually("bob holds key 2", || bob_core.server_key_id() == Some(2));
+    eventually("bob's edit reached the server", || {
+        bob_core.clone().sync().status().unwrap().pending == 0
+            && node_name(&t.ada_core, &lab).as_deref() == Some("Lab (bob)")
+    });
+    let after = server_records(&t);
+    assert!(after.iter().all(|r| r.rtype == "overlay" || r.key_id == 2));
+    assert_eq!(
+        readable_with(&bob_core.server_keys().unwrap(), &after),
+        live_records(&after)
+    );
+    assert_eq!(credential_names(&bob_core), ["db login", "root login"]);
+    let status = bob_core.status().unwrap();
+    assert_eq!((status.quarantined, status.unreadable), (0, 0));
+    assert!(t.d_bob.listener.trust.lock().unwrap().is_empty());
+}
+
+#[test]
+fn a_ck_only_editors_unsent_credential_edit_survives_a_rotation_that_gives_it_a_fresh_key() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
+        .unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let token = t
+        .d_bob
+        .listener
+        .tokens
+        .lock()
+        .unwrap()
+        .last()
+        .cloned()
+        .unwrap_or_else(|| t.bob_token.clone());
+    let private = t.bob.keys_copy().unwrap().private_bytes().to_vec();
+    let held = keys_held(&bob_core, &[&t.root]);
+
+    // Offline, bob renames a credential he holds the key of.
+    t.bob.sign_out_locally_for_tests();
+    bob_core
+        .update_credential(
+            t.root.clone(),
+            crate::CredentialUpdate {
+                name: Some("root (bob)".into()),
+                username: None,
+                domain: None,
+                clear_domain: false,
+                secret: None,
+                kind: None,
+            },
+        )
+        .unwrap();
+    assert_eq!(bob_core.clone().sync().status().unwrap().pending, 1);
+
+    // Cy could read everything, so removing him gives every credential a new key.
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+    t.bob.resume(token, Some(private)).unwrap();
+    eventually("bob's edit reached the server", || {
+        bob_core.clone().sync().status().unwrap().pending == 0
+            && credential_names(&t.ada_core).contains(&"root (bob)".to_owned())
+    });
+
+    // Both of them read it under the keys of the rotation, and the key bob
+    // held before opens nothing of it.
+    let after = server_records(&t);
+    let ada_now = t.ada_core.server_keys().unwrap();
+    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
+    let bob_now = bob_core.server_keys().unwrap();
+    assert_eq!(bob_now.key_id, 2);
+    assert_eq!(readable_with(&bob_now, &after), live_records(&after));
+    assert_eq!(credential_names(&bob_core), ["db login", "root (bob)"]);
+    assert_eq!(readable_with(&held, &after), 0);
+    assert_eq!(bob_core.status().unwrap().unreadable, 0);
+    assert_eq!(bob_core.status().unwrap().quarantined, 0);
+}
+
+#[test]
+fn a_member_whose_vault_was_locked_during_a_rotation_moves_to_the_new_keys_when_it_opens() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    bob_core.lock();
+
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+    add_credential(&t.ada_core, "later");
+
+    let handoff = t.bob.unlock_vault(bob_entry.id.clone()).unwrap();
+    assert_eq!(bob_core.server_key_id(), Some(2));
+    assert_eq!(
+        handoff.bytes,
+        bob_core.server_keys().unwrap().vk.as_bytes().to_vec(),
+        "the vault key to keep is the new one"
+    );
+    eventually("bob reads everything", || {
+        credential_names(&bob_core) == ["db login", "later", "root login"]
+    });
+    // And it reopens offline from the new cache.
+    bob_core.lock();
+    t.bob.unlock_vault(bob_entry.id).unwrap();
+    assert_eq!(bob_core.server_key_id(), Some(2));
+}
+
+#[test]
+fn a_departed_members_rotation_is_signed_by_a_manager_and_the_member_is_removed() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let bob_before = keys_held(&bob_core, &[&t.root, &t.db]);
+
+    // A server administrator cuts bob off: no `remove` is signed yet.
+    let vault = vault_of(&t);
+    t.h.admin(halo_server::admin::remove_member(
+        &t.h.server.state,
+        vault,
+        t.bob.user_id(),
+    ))
+    .unwrap();
+    eventually("ada signed the removal and rotated", || {
+        key_id_on_server(&t) == 2
+    });
+    wait_rotated(&t, 2);
+    assert_eq!(
+        log_kinds(&t.ada_core),
+        ["genesis", "add", "add", "remove", "rotate"]
+    );
+    let state = replay(vault, &t.ada_core.stored_trust().unwrap().log).unwrap();
+    assert!(state.member(t.bob.user_id()).is_none());
+    assert!(matches!(
+        t.ada_core.stored_trust().unwrap().log[3].body(),
+        EntryBody::Remove { user } if *user == t.bob.user_id()
+    ));
+    let after = server_records(&t);
+    assert_eq!(readable_with(&bob_before, &after), 0);
+    assert!(t.info().members.iter().all(|m| !m.departed));
+}
+
+#[test]
+fn narrowing_a_scope_rotates_and_gives_the_narrowed_member_no_new_keys() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
+        .unwrap();
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    let cy_before = keys_held(&cy_core, &[&t.root]);
+    let bob_before = keys_held(&bob_core, &[&t.root, &t.db]);
+    assert!(cy_before.cks.len() == 1 && bob_before.cks.len() == 2);
+
+    // Cy loses the one credential he had: the keys rotate.
+    t.m.set_credential_sharing(t.root.clone(), vec![t.bob.user_id().to_string()])
+        .unwrap();
+    assert_eq!(t.member(&t.cy).unwrap().scope, CredentialScope::None);
+    wait_rotated(&t, 2);
+    assert_eq!(
+        log_kinds(&t.ada_core),
+        ["genesis", "add", "add", "change", "rotate"]
+    );
+
+    // Cy's old VK, CAK-less keys and old credential key open nothing now.
+    let after = server_records(&t);
+    assert_eq!(readable_with(&cy_before, &after), 0);
+    // Bob's Selected scope survives: new grant, credential keys in it, both
+    // credentials readable. The one only cy shared had a fresh key; the one cy
+    // never held kept its own.
+    eventually("bob holds key 2", || bob_core.server_key_id() == Some(2));
+    eventually("bob reads both credentials", || {
+        credential_names(&bob_core) == ["db login", "root login"]
+    });
+    let bob_now = bob_core.server_keys().unwrap();
+    assert_eq!(bob_now.cks.len(), 2);
+    let (root, db) = (
+        Uuid::parse_str(&t.root).unwrap(),
+        Uuid::parse_str(&t.db).unwrap(),
+    );
+    assert_ne!(
+        bob_now.cks[&root].as_bytes(),
+        bob_before.cks[&root].as_bytes()
+    );
+    assert_eq!(bob_now.cks[&db].as_bytes(), bob_before.cks[&db].as_bytes());
+    assert_eq!(readable_with(&bob_now, &after), live_records(&after));
+    assert_eq!(bob_core.status().unwrap().unreadable, 0);
+    // Cy holds the new vault key but no credential key.
+    eventually("cy holds key 2", || cy_core.server_key_id() == Some(2));
+    let cy_now = cy_core.server_keys().unwrap();
+    assert!(cy_now.cak.is_none() && cy_now.cks.is_empty());
+}
+
+#[test]
+fn leaving_the_derived_cak_rotates_first_and_the_new_member_cannot_read_credentials() {
+    let t = trio();
+    let h = &t.h;
+    let ada = t.ada.user_id();
+    let me = t.ada.keys_copy().unwrap();
+    // A slice 2 vault: its CAK is derived from the vault key.
+    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
+    create_legacy_vault(h, vault, ada, sealed_vk_for(&t.ada, vault, &vk));
+    let registry = t.ada.registry().unwrap();
+    let entry = registry
+        .add_server_entry(vault, &h.server.url(), &t.ada.account_id(), "Legacy")
+        .unwrap();
+    let core = registry.core(entry.id.clone()).unwrap();
+    let (_, cache) = test_vault(&me, ada, vault);
+    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
+    core.create_server_vault(vault, derived.clone(), &cache, ada)
+        .unwrap();
+    add_credential(&core, "old login");
+    core.set_meta(META_SERVER_GRANT, Some(&sealed_vk_for(&t.ada, vault, &vk)))
+        .unwrap();
+    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
+        .unwrap();
+    core.set_meta(crate::server_trust::META_SERVER_LOG, None)
+        .unwrap();
+    core.set_meta(crate::server_trust::META_SERVER_CHECKPOINT, None)
+        .unwrap();
+    core.clone()
+        .sync()
+        .enable_server(&t.ada.sync_label())
+        .unwrap();
+    t.ada.attach(&entry.id, &core).unwrap();
+    eventually("the credential reached the server", || {
+        core.clone().sync().status().unwrap().pending == 0
+    });
+    core.lock();
+    // The owner's unlock posts the genesis (key 1, derived CAK 1).
+    t.ada.unlock_vault(entry.id.clone()).unwrap();
+    let m = t.ada.vault_members(entry.id.clone()).unwrap();
+    assert_eq!(log_kinds(&core), ["genesis"]);
+    let old_rows = {
+        let page = t
+            .ada
+            .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
+            .unwrap();
+        page.records
+    };
+    assert_eq!(readable_with(&derived, &old_rows), live_records(&old_rows));
+
+    // Scope All needs no new keys: a Viewer derives the CAK. No rotation.
+    // (Cy joins as a Viewer with None instead, which does.)
+    m.search_users("cy".into()).unwrap();
+    m.add(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+
+    // The rotation came first: genesis, rotate, then the add.
+    assert!(!m.list().unwrap().rotation_due);
+    assert_eq!(log_kinds(&core), ["genesis", "rotate", "add"]);
+    let state = replay(vault, &core.stored_trust().unwrap().log).unwrap();
+    assert_eq!((state.key_id, state.cak_key_id), (2, 2));
+    assert!(!m.list().unwrap().rotating);
+    let new_keys = core.server_keys().unwrap();
+    assert_eq!(new_keys.cak.as_ref().map(|(id, _)| *id), Some(2));
+    let rows = t
+        .ada
+        .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
+        .unwrap()
+        .records;
+    // Neither the old vault key nor the CAK it derives opens anything now.
+    assert_eq!(readable_with(&derived, &rows), 0);
+    assert_eq!(readable_with(&new_keys, &rows), live_records(&rows));
+    // The credential has a fresh key of its own.
+    assert_eq!(core.credentials().unwrap().len(), 1);
+
+    // Cy holds the vault key and no credential key: the credential is
+    // invisible to him, though his own copy of the vault key is current.
+    let attached = t.cy.attach_vault(vault.to_string()).unwrap();
+    let cy_core = t.d_cy.registry.core(attached.id).unwrap();
+    eventually("cy has the vault", || cy_core.server_key_id() == Some(2));
+    let cy_keys = cy_core.server_keys().unwrap();
+    assert!(cy_keys.cak.is_none() && cy_keys.cks.is_empty());
+    assert_eq!(credential_names(&cy_core), Vec::<String>::new());
+    assert_eq!(cy_core.status().unwrap().unreadable, 0);
+    // The derived keys never open what is there, whoever holds the vault key.
+    assert_eq!(
+        readable_with(
+            &cy_keys
+                .clone()
+                .with_derived_cak(derive_cak(&cy_keys.vk, vault)),
+            &rows
+        ),
+        0
+    );
+}
+
+#[test]
+fn a_rotation_waits_for_another_open_rotation_and_runs_when_it_ends() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    let vault = vault_of(&t);
+    t.info(); // refreshes the cached log
+    let head = t.ada_core.stored_trust().unwrap().log.len() as u64 - 1;
+    // Another Manager's rotation is open.
+    let rotation = t
+        .ada
+        .call(|api, access| async move {
+            api.start_rotation(
+                &access,
+                vault,
+                &halo_server_api::StartRotationRequest {
+                    new_key_id: 2,
+                    base_seq: head,
+                },
+            )
+            .await
+        })
+        .unwrap()
+        .rotation_id;
+    t.m.remove(t.bob.user_id().to_string()).unwrap();
+    eventually("the rotation is waiting", || {
+        t.ada.follow().is_rotating(vault)
+    });
+    std::thread::sleep(Duration::from_millis(700));
+    assert!(t.ada.follow().is_rotating(vault), "still waiting");
+    assert_eq!(key_id_on_server(&t), 1);
+    assert!(t.info().rotating);
+
+    // Their rotation ends (abandoned): ours goes through.
+    t.ada
+        .call(|api, access| async move { api.abandon_rotation(&access, vault, rotation).await })
+        .unwrap();
+    wait_rotated(&t, 2);
+    assert_eq!(log_kinds(&t.ada_core).last(), Some(&"rotate"));
+    // A rotation that is asked for while one is running here is refused (§6.3's
+    // synchronous path), and one that isn't due does nothing.
+    assert_eq!(key_id_on_server(&t), 2);
+}
+
+#[test]
+fn a_due_rotation_starts_when_the_manager_unlocks_the_vault() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    // Rotations are paused: the removal is posted and nothing more.
+    t.m.remove(t.bob.user_id().to_string()).unwrap();
+    assert!(t.info().rotation_due);
+    assert_eq!(key_id_on_server(&t), 1);
+
+    t.ada.follow().pause_rotations(false);
+    t.ada_core.lock();
+    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
+    wait_rotated(&t, 2);
+    assert_eq!(t.ada_core.server_key_id(), Some(2));
+}
+
+#[test]
+fn a_member_who_is_not_a_manager_does_not_rotate() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (bob_entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    // A rotation is due, and ada's own app is not running it.
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    assert!(t.info().rotation_due);
+
+    // Bob sees the same due rotation but only a Manager acts on it.
+    crate::server_rotation::rotate_if_due(&t.bob, &bob_core, &bob_entry.id);
+    eventually("bob heard of the change", || {
+        !t.d_bob.listener.members_changed.lock().unwrap().is_empty()
+    });
+    std::thread::sleep(Duration::from_millis(400));
+    assert_eq!(key_id_on_server(&t), 1);
+    assert!(!t.bob.follow().is_rotating(vault_of(&t)));
+    let bob_m = t.bob.vault_members(bob_entry.id).unwrap();
+    assert_eq!(
+        kind(bob_m.rotate_vault(crate::server_members::RotationReason::Removed)),
+        ErrorKind::NotAllowed
+    );
+}
+
+#[test]
+fn widening_a_scope_pulls_the_credential_that_was_hidden() {
+    let t = rotating_trio();
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    let (_, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    let keys = cy_core.server_keys().unwrap();
+    assert_eq!(keys.cks.len(), 1);
+
+    // Ada shares the other credential with him: on the same device it shows
+    // without a new grant being opened by hand, the cursor having passed it.
+    t.m.set_credential_sharing(t.db.clone(), vec![t.cy.user_id().to_string()])
+        .unwrap();
+    eventually("the new credential key arrived", || {
+        cy_core.server_keys().unwrap().cks.len() == 2
+    });
+    eventually("the hidden credential is pulled", || {
+        credential_names(&cy_core) == ["db login", "root login"]
+    });
+    assert_eq!(cy_core.status().unwrap().unreadable, 0);
+    assert_eq!(key_id_on_server(&t), 1, "widening rotates nothing");
+    assert!(!t.info().rotation_due);
+}
+
+#[test]
+fn a_failed_check_while_following_is_reported_as_a_trust_problem() {
+    let t = rotating_trio();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
+    // Cy's device pinned other keys for ada than the ones she signs with.
+    let path = t.d_cy.dir.path().join("pins.json");
+    let mut file: serde_json::Value =
+        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
+    let account = t.cy.account_id();
+    file["accounts"][account.as_str()][t.ada.user_id().to_string()]["x25519"] =
+        serde_json::to_value(halo_server_api::Blob(vec![9; 32])).unwrap();
+    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
+
+    // Ada posts another entry: cy hears members_changed and refuses to follow.
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    eventually("cy reports the changed key", || {
+        !t.d_cy.listener.trust.lock().unwrap().is_empty()
+    });
+    assert_eq!(
+        t.d_cy.listener.trust.lock().unwrap()[0],
+        (
+            cy_entry.id,
+            TrustProblem::KeyChanged {
+                username: "ada".into()
+            }
+        )
+    );
+}
+
+#[test]
+fn a_pinned_key_that_changed_stops_a_rotation_until_that_member_is_removed() {
+    let t = rotating_trio();
+    t.ada.follow().pause_rotations(true);
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    // Cy's pinned keys on ada's device are replaced behind the app's back.
+    let path = t.d_ada.dir.path().join("pins.json");
+    let mut file: serde_json::Value =
+        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
+    let account = t.ada.account_id();
+    file["accounts"][account.as_str()][t.cy.user_id().to_string()]["x25519"] =
+        serde_json::to_value(halo_server_api::Blob(vec![9; 32])).unwrap();
+    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
+
+    t.m.remove(t.bob.user_id().to_string()).unwrap();
+    // Nothing may be sealed to cy under that key: the rotation refuses.
+    let err =
+        t.m.rotate_vault(crate::server_members::RotationReason::Removed)
+            .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::KeyChanged);
+    assert_eq!(key_id_on_server(&t), 1);
+    // Removing cy is the way out.
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    t.m.rotate_vault(crate::server_members::RotationReason::Removed)
+        .unwrap();
+    assert_eq!(key_id_on_server(&t), 2);
+}
+
+#[test]
+fn a_rotation_that_is_not_due_does_nothing_and_one_in_progress_is_refused() {
+    let t = trio();
+    t.m.rotate_vault(crate::server_members::RotationReason::Removed)
+        .unwrap();
+    assert_eq!(key_id_on_server(&t), 1);
+    assert_eq!(log_kinds(&t.ada_core), ["genesis"]);
+    let guard_held = crate::server_rotation::hold_for_tests(&t.ada, vault_of(&t));
+    assert!(t.info().rotating);
+    let err =
+        t.m.rotate_vault(crate::server_members::RotationReason::DerivedCak)
+            .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::Invalid);
+    drop(guard_held);
+    assert!(!t.info().rotating);
+}
+
+/// Runs `f` on another thread while the test holds `account`'s key lock for
+/// `vault`: it must wait for the lock, and finish once it is released.
+pub(crate) fn waits_for_the_key_lock<T: Send + 'static>(
+    account: &crate::ServerAccount,
+    vault: Uuid,
+    f: impl FnOnce() -> T + Send + 'static,
+) -> T {
+    let key_lock = account.follow().key_lock(vault);
+    let held = key_lock.lock().unwrap();
+    let worker = std::thread::spawn(f);
+    std::thread::sleep(Duration::from_millis(400));
+    assert!(!worker.is_finished(), "it didn't wait for the key lock");
+    drop(held);
+    worker.join().unwrap()
+}
+
+fn rename_credential(core: &HaloCore, id: &str, name: &str) {
+    core.update_credential(
+        id.to_owned(),
+        crate::CredentialUpdate {
+            name: Some(name.into()),
+            username: None,
+            domain: None,
+            clear_domain: false,
+            secret: None,
+            kind: None,
+        },
+    )
+    .unwrap();
+}
+
+/// A fetch that started before a rotation and is stored after it (the race
+/// the key lock closes) can't move the vault's cache back: the grant stays on
+/// the new generation and the checkpoint stays on the newest log entry.
+#[test]
+fn a_stale_refresh_racing_a_rekey_cannot_roll_the_vault_back() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let vault = vault_of(&t);
+    let me = t.ada.keys_copy().unwrap();
+    // The slow fetch: the verified grant and log as they were.
+    let before = t.ada_core.stored_trust().unwrap();
+    let stale = t
+        .ada
+        .fetch_trust(vault, &before, Some(&t.ada_core), &me)
+        .unwrap();
+    assert_eq!(stale.cache.grant.key_id, 1);
+
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+    let after = t.ada_core.stored_trust().unwrap();
+    let checkpoint = after.checkpoint.unwrap();
+    assert_eq!(after.grant.as_ref().unwrap().key_id, 2);
+    assert!(checkpoint.seq > before.checkpoint.unwrap().seq);
+
+    // Storing the slow answer now changes nothing.
+    t.ada_core
+        .save_trust_cache(&stale.cache, t.ada.user_id())
+        .unwrap();
+    let still = t.ada_core.stored_trust().unwrap();
+    assert_eq!(still.grant.as_ref().unwrap().key_id, 2);
+    assert_eq!(still.checkpoint, Some(checkpoint));
+    assert_eq!(still.log, after.log);
+    // The members screen, which fetches and stores, goes on working and the
+    // checkpoint only ever moves forward.
+    t.m.list().unwrap();
+    let last = t.ada_core.stored_trust().unwrap().checkpoint.unwrap();
+    assert!(last.seq >= checkpoint.seq);
+}
+
+#[test]
+fn unlocking_fetches_and_stores_under_the_vault_key_lock() {
+    let t = rotating_trio();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
+    cy_core.lock();
+    let (cy, id) = (t.cy.clone(), entry.id.clone());
+    waits_for_the_key_lock(&t.cy, vault_of(&t), move || cy.unlock_vault(id)).unwrap();
+    assert_eq!(cy_core.state(), crate::VaultState::Unlocked);
+}
+
+/// A scope widened while the vault was locked is first seen by the unlock
+/// (it fetches and stores the new grant before the vault opens): the pull
+/// starts over then, or the credential hidden before would never arrive.
+#[test]
+fn a_widening_seen_first_by_unlock_pulls_the_hidden_credential() {
+    let t = rotating_trio();
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    let (entry, cy_core) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    cy_core.lock();
+    t.m.set_credential_sharing(t.db.clone(), vec![t.cy.user_id().to_string()])
+        .unwrap();
+    // The locked vault ignores the event; it only follows once opened.
+    std::thread::sleep(Duration::from_millis(300));
+    t.cy.unlock_vault(entry.id).unwrap();
+    eventually("the hidden credential is pulled", || {
+        credential_names(&cy_core) == ["db login", "root login"]
+    });
+    assert_eq!(cy_core.server_keys().unwrap().cks.len(), 2);
+    assert_eq!(cy_core.status().unwrap().unreadable, 0);
+}
+
+/// A Selected Editor's unsent edits of two credentials survive a rotation
+/// that gives one of them a fresh key (the other keeps its key): both end up
+/// readable by the Editor and by the Manager.
+#[test]
+fn a_selected_editors_pending_edits_survive_a_rotation_that_freshens_one_ck() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
+        .unwrap();
+    t.add(&t.cy, MemberRole::Viewer, selected(&[&t.root]))
+        .unwrap();
+    let (_, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let token = t
+        .d_bob
+        .listener
+        .tokens
+        .lock()
+        .unwrap()
+        .last()
+        .cloned()
+        .unwrap_or_else(|| t.bob_token.clone());
+    let private = t.bob.keys_copy().unwrap().private_bytes().to_vec();
+    let held = keys_held(&bob_core, &[&t.root, &t.db]);
+    let (root, db) = (
+        Uuid::parse_str(&t.root).unwrap(),
+        Uuid::parse_str(&t.db).unwrap(),
+    );
+
+    // Offline, bob renames both credentials.
+    t.bob.sign_out_locally_for_tests();
+    rename_credential(&bob_core, &t.root, "root (bob)");
+    rename_credential(&bob_core, &t.db, "db (bob)");
+    assert_eq!(bob_core.clone().sync().status().unwrap().pending, 2);
+
+    // Cy loses root: only root gets a new key.
+    t.m.change(
+        t.cy.user_id().to_string(),
+        MemberRole::Viewer,
+        CredentialScope::None,
+    )
+    .unwrap();
+    wait_rotated(&t, 2);
+    t.bob.resume(token, Some(private)).unwrap();
+    eventually("both edits reached the server", || {
+        bob_core.clone().sync().status().unwrap().pending == 0
+            && credential_names(&t.ada_core) == ["db (bob)", "root (bob)"]
+    });
+
+    let after = server_records(&t);
+    let now = bob_core.server_keys().unwrap();
+    assert_eq!(now.key_id, 2);
+    assert_ne!(
+        now.cks[&root].as_bytes(),
+        held.cks[&root].as_bytes(),
+        "root's key is fresh"
+    );
+    assert_eq!(
+        now.cks[&db].as_bytes(),
+        held.cks[&db].as_bytes(),
+        "db's key is kept"
+    );
+    let ada_now = t.ada_core.server_keys().unwrap();
+    assert_eq!(readable_with(&ada_now, &after), live_records(&after));
+    assert_eq!(readable_with(&now, &after), live_records(&after));
+    assert_eq!(credential_names(&bob_core), ["db (bob)", "root (bob)"]);
+    assert_eq!(bob_core.status().unwrap().unreadable, 0);
+    assert_eq!(bob_core.status().unwrap().quarantined, 0);
+}
+
+/// Records that name a key generation far beyond what the signed log reached
+/// can't pause a vault for good: the follow pass finds the verified grant
+/// doesn't hold that generation, reports `KeysMismatch` and the sync goes on
+/// with the keys held (what it can't open stays aside).
+#[test]
+fn a_record_under_a_key_generation_that_cant_exist_does_not_pause_the_vault() {
+    let t = rotating_trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let (entry, bob_core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let vault = vault_of(&t);
+    let root = t.root.clone();
+    tamper(&t.h, move |conn| {
+        conn.execute(
+            "UPDATE records SET key_id = 99 WHERE vault_id = ?1 AND id = ?2",
+            rusqlite::params![vault, root],
+        )
+        .map_err(sql_err)?;
+        Ok(())
+    });
+    // A pull from the start meets the lie.
+    assert_eq!(t.bob.with_driver(|d| d.repull(vault)), Some(true));
+    eventually("bob reports the keys", || {
+        !t.d_bob.listener.trust.lock().unwrap().is_empty()
+    });
+    assert_eq!(
+        t.d_bob.listener.trust.lock().unwrap()[0],
+        (entry.id, TrustProblem::KeysMismatch)
+    );
+    // The vault is not stuck: what ada adds next arrives, on the keys held.
+    add_credential(&t.ada_core, "late login");
+    eventually("the sync went on", || {
+        credential_names(&bob_core).contains(&"late login".to_owned())
+    });
+    assert_eq!(bob_core.server_key_id(), Some(1));
+    assert_eq!(bob_core.state(), crate::VaultState::Unlocked);
+}
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
index c68a6006c086ece449f9701b094544d290be27b9..2fb76be7cc50bd25ca3707b45a4af2b8fb25f7c6 100644
--- a/crates/ffi/src/server_testing.rs
+++ b/crates/ffi/src/server_testing.rs
@@ -9,7 +9,7 @@ use halo_core_vault::KdfParams;
 use halo_server::testing::{TestServer, TestUser};
 use halo_sync_http::Timing;
 
-use crate::{ServerAccountListener, ServerSignIn, ServerSignedIn, VaultRegistry};
+use crate::{ServerAccountListener, ServerSignIn, ServerSignedIn, TrustProblem, VaultRegistry};
 
 pub(crate) struct Harness {
     pub(crate) server: TestServer,
@@ -80,6 +80,10 @@ pub(crate) struct Recorder {
     pub(crate) status: Mutex<u32>,
     pub(crate) vault_status: Mutex<Vec<String>>,
     pub(crate) gone: Mutex<Vec<String>>,
+    pub(crate) members_changed: Mutex<Vec<String>>,
+    /// `(entry id, done, total)` in the order reported.
+    pub(crate) progress: Mutex<Vec<(String, u32, u32)>>,
+    pub(crate) trust: Mutex<Vec<(String, TrustProblem)>>,
 }
 
 impl ServerAccountListener for Recorder {
@@ -96,6 +100,15 @@ impl ServerAccountListener for Recorder {
     fn vault_gone(&self, entry_id: String) {
         self.gone.lock().unwrap().push(entry_id);
     }
+    fn members_changed(&self, entry_id: String) {
+        self.members_changed.lock().unwrap().push(entry_id);
+    }
+    fn rotation_progress(&self, entry_id: String, done: u32, total: u32) {
+        self.progress.lock().unwrap().push((entry_id, done, total));
+    }
+    fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem) {
+        self.trust.lock().unwrap().push((entry_id, problem));
+    }
 }
 
 pub(crate) struct Device {
diff --git a/crates/ffi/src/server_trust_tests.rs b/crates/ffi/src/server_trust_tests.rs
index 1c5dc9d5be9e7913d72ce7ce458a2cf75358ff91..25d33a77add723ee1322880964fb84cb56df6fe5 100644
--- a/crates/ffi/src/server_trust_tests.rs
+++ b/crates/ffi/src/server_trust_tests.rs
@@ -59,7 +59,7 @@ fn cak_id(core: &HaloCore) -> Option<u32> {
 }
 
 /// Runs `f` on the server's database, as a hostile or broken server would.
-fn tamper(
+pub(crate) fn tamper(
     h: &Harness,
     f: impl FnOnce(&rusqlite::Connection) -> Result<(), halo_server::StoreError> + Send + 'static,
 ) {
@@ -72,7 +72,7 @@ fn tamper(
     .unwrap();
 }
 
-fn sql_err(e: rusqlite::Error) -> halo_server::StoreError {
+pub(crate) fn sql_err(e: rusqlite::Error) -> halo_server::StoreError {
     halo_server::StoreError::from(e)
 }
 
@@ -584,9 +584,7 @@ fn the_trust_cache_never_moves_back() {
     // Unlocked on key generation 2, a longer log under the generation-1 grant
     // is refused too.
     core.unlock_with_grant(&me, &t.a.pins().unwrap()).unwrap();
-    let keys = core
-        .with_unlocked(|repo, _, _, _| Ok(repo.keys().clone()))
-        .unwrap();
+    let keys = core.server_keys().unwrap();
     core.adopt_server_keys(VaultKeys { key_id: 2, ..keys })
         .unwrap();
     let mut longer = newer.log.clone();
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index c84cd5c589a6b5e83b67090627abcddd706baa65..d577d63d359a292addd842ff28c87b60fefbe3c2 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -10,7 +10,7 @@
 //! [`ServerEngine`] adapts the passive [`SyncEngine`] to `halo-sync-http`'s
 //! [`Engine`] trait. Server vaults never send or take the vault header record.
 
-use std::collections::BTreeMap;
+use std::collections::{BTreeMap, HashMap};
 use std::sync::Arc;
 
 use halo_core_model::Tree;
@@ -23,6 +23,7 @@ use uuid::Uuid;
 use crate::error::HaloError;
 use crate::halo_core::{ChangeSet, CoreStatus, HaloCore, KeyHandoff, Phase, META_HEADER};
 use crate::server_move::META_ICLOUD_COPY;
+use crate::server_rotation::{Coverage, META_SERVER_COVERAGE};
 use crate::server_trust::{
     decode_checkpoint, decode_log, encode_checkpoint, encode_log, head_of, verify, PinStore,
     StoredTrust, TrustCache, Verified, Who, META_SERVER_CHECKPOINT, META_SERVER_LOG,
@@ -106,6 +107,8 @@ pub(crate) fn settle_restored_server_state(
             set(staged, META_SERVER_LOG, state.log.as_deref())?;
             set(staged, META_SERVER_CHECKPOINT, state.checkpoint.as_deref())?;
             staged.meta_set(META_ACCOUNT, &state.account)?;
+            // The sync starts over, so what the old cursor covered is moot.
+            staged.meta_remove(META_SERVER_COVERAGE)?;
             staged.meta_set(sync_keys::PHASE, sync_keys::PHASE_AWAITING)?;
         }
         None => {
@@ -114,6 +117,7 @@ pub(crate) fn settle_restored_server_state(
                 META_SERVER_USER,
                 META_SERVER_LOG,
                 META_SERVER_CHECKPOINT,
+                META_SERVER_COVERAGE,
                 META_SERVER_MOVE,
                 META_ICLOUD_COPY,
             ] {
@@ -155,7 +159,8 @@ impl HaloCore {
                 }
             };
             let written = write_trust_cache(&mut store, cache, user_id)
-                .and_then(|_| store.meta_set(META_HEADER, &header.to_json()));
+                .and_then(|_| store.meta_set(META_HEADER, &header.to_json()))
+                .and_then(|_| store.meta_set(META_SERVER_COVERAGE, &Coverage::of(&keys).encode()));
             if let Err(e) = written {
                 inner.phase = Phase::NoVault { store };
                 return Err(st(e));
@@ -179,7 +184,8 @@ impl HaloCore {
 
     /// Caches a verified grant and log in the vault's database (Move to
     /// Server, converting a moved vault, every online open). The checkpoint
-    /// becomes the log's head.
+    /// becomes the log's head, in the same transaction as the log, grant and
+    /// user.
     ///
     /// The trust cache never moves back: a cache whose log head is below the
     /// stored checkpoint, or whose key generation is below the one the
@@ -310,6 +316,76 @@ impl HaloCore {
         Ok(())
     }
 
+    /// The unlocked vault moves to `keys` after a rotation (this device's own,
+    /// or another Manager's): every readable record is re-encrypted under the
+    /// new keys in place (an unsent edit included, still queued), the key
+    /// check of the local header follows the new Vault Key, and the verified
+    /// `cache` (the new grant and log the vault reopens from) is stored, all
+    /// in one transaction ([`Repository::rekey_local`]). `new_cks` are fresh
+    /// credential keys to use (a rotation's own); the rest keep theirs.
+    ///
+    /// Sync resumes through `ServerSync::keys_changed`, which pulls from 0.
+    pub(crate) fn adopt_rekey(
+        &self,
+        keys: VaultKeys,
+        new_cks: &HashMap<Uuid, VaultKey>,
+        cache: &TrustCache,
+        user: Uuid,
+    ) -> Result<(), HaloError> {
+        let mut inner = self.lock_inner()?;
+        let Phase::Unlocked { repo, header, .. } = &mut inner.phase else {
+            return Err(HaloError::locked());
+        };
+        // Only ever forward: a rekey that another thread already applied (or
+        // an older one) leaves the vault, its keys and its cache as they are.
+        let held = repo.key_id();
+        if keys.key_id <= held
+            || cache_regresses(repo.store_mut(), Some(held), cache).map_err(st)?
+        {
+            return Ok(());
+        }
+        let next = VaultHeader::for_server_vault(header.vault_id, &keys.vk)
+            .map_err(HaloError::from_vault)?;
+        let mut meta = trust_cache_meta(cache, user);
+        meta.push((META_HEADER, next.to_json()));
+        meta.push((META_SERVER_COVERAGE, Coverage::of(&keys).encode()));
+        let pairs: Vec<(&str, Option<&[u8]>)> = meta
+            .iter()
+            .map(|(key, value)| (*key, Some(value.as_slice())))
+            .collect();
+        repo.rekey_local(keys, new_cks, &pairs)
+            .map_err(HaloError::from_repo)?;
+        *header = next;
+        Ok(())
+    }
+
+    /// The unlocked vault takes `keys` of the same generation (the member's
+    /// grant changed: a credential key added or taken away) and stores the
+    /// verified `cache`. Records are untouched.
+    pub(crate) fn update_server_keys(
+        &self,
+        keys: VaultKeys,
+        cache: &TrustCache,
+        user: Uuid,
+    ) -> Result<(), HaloError> {
+        let mut inner = self.lock_inner()?;
+        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+            return Err(HaloError::locked());
+        };
+        let key_id = repo.key_id();
+        if cache_regresses(repo.store_mut(), Some(key_id), cache).map_err(st)? {
+            return Ok(());
+        }
+        write_trust_cache(repo.store_mut(), cache, user).map_err(st)?;
+        repo.set_keys(keys);
+        Ok(())
+    }
+
+    /// The key material of the unlocked vault.
+    pub(crate) fn server_keys(&self) -> Result<VaultKeys, HaloError> {
+        self.with_unlocked(|repo, _, _, _| Ok(repo.keys().clone()))
+    }
+
     /// The unlocked vault's key generation (what its records are sealed
     /// under); `None` when locked.
     pub(crate) fn server_key_id(&self) -> Option<u32> {
@@ -334,18 +410,34 @@ impl HaloCore {
     }
 }
 
-fn write_trust_cache(
+/// The meta pairs that cache a verified grant and log (see
+/// [`HaloCore::save_trust_cache`]): the log, its checkpoint (the log's head),
+/// the grant and the user it is sealed for.
+fn trust_cache_meta(cache: &TrustCache, user: Uuid) -> Vec<(&'static str, Vec<u8>)> {
+    let mut meta = vec![(META_SERVER_LOG, encode_log(&cache.log))];
+    if let Some(head) = head_of(&cache.log) {
+        meta.push((META_SERVER_CHECKPOINT, encode_checkpoint(&head)));
+    }
+    meta.push((
+        META_SERVER_GRANT,
+        serde_json::to_vec(&cache.grant).unwrap_or_default(),
+    ));
+    meta.push((META_SERVER_USER, user.as_bytes().to_vec()));
+    meta
+}
+
+/// Writes the log, checkpoint, grant and user in one transaction.
+pub(crate) fn write_trust_cache(
     store: &mut Store,
     cache: &TrustCache,
     user: Uuid,
 ) -> Result<(), halo_core_store::StoreError> {
-    let grant = serde_json::to_vec(&cache.grant).unwrap_or_default();
-    store.meta_set(META_SERVER_LOG, &encode_log(&cache.log))?;
-    if let Some(head) = head_of(&cache.log) {
-        store.meta_set(META_SERVER_CHECKPOINT, &encode_checkpoint(&head))?;
-    }
-    store.meta_set(META_SERVER_GRANT, &grant)?;
-    store.meta_set(META_SERVER_USER, user.as_bytes())
+    let meta = trust_cache_meta(cache, user);
+    let pairs: Vec<(&str, Option<&[u8]>)> = meta
+        .iter()
+        .map(|(key, value)| (*key, Some(value.as_slice())))
+        .collect();
+    store.replace_rows_and_meta(&[], &pairs)
 }
 
 /// True when writing `cache` would move the trust state back: its log head is
@@ -380,6 +472,26 @@ fn is_header(id: &str, rtype: &str) -> bool {
 /// The sync engine of one server vault, as `halo-sync-http` drives it.
 pub(crate) struct ServerEngine {
     pub(crate) sync: Arc<SyncEngine>,
+    hooks: Option<EngineHooks>,
+}
+
+/// What the account wants to hear from a vault's engine.
+#[derive(Clone)]
+pub(crate) struct EngineHooks {
+    /// True for a key generation the vault's sync doesn't wait for: records
+    /// under it can't be had (the verified log never reached it).
+    pub(crate) ignored_key: Arc<dyn Fn(u32) -> bool + Send + Sync>,
+}
+
+impl ServerEngine {
+    pub(crate) fn new(sync: Arc<SyncEngine>) -> Self {
+        Self { sync, hooks: None }
+    }
+
+    pub(crate) fn with_hooks(mut self, hooks: EngineHooks) -> Self {
+        self.hooks = Some(hooks);
+        self
+    }
 }
 
 impl Engine for ServerEngine {
@@ -491,6 +603,10 @@ impl Engine for ServerEngine {
             .core()
             .server_key_id()
             .is_some_and(|held| held >= key_id)
+            || self
+                .hooks
+                .as_ref()
+                .is_some_and(|hooks| (hooks.ignored_key)(key_id))
     }
 
     fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
@@ -590,7 +706,7 @@ mod tests {
         sync.enable_server("http://localhost:8080#ada").unwrap();
         assert!(sync.is_server_mode().unwrap());
         assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
-        let engine = ServerEngine { sync: sync.clone() };
+        let engine = ServerEngine::new(sync.clone());
         let pending = engine.pending(100, &[]).unwrap();
         assert!(pending.contains(&folder));
         assert!(!pending.contains(&HEADER_RECORD_ID.to_owned()));
@@ -631,7 +747,7 @@ mod tests {
         let sync = core.clone().sync();
         sync.enable_server("test#ada").unwrap();
         let folder = core.create_folder(None, "A".into(), Position::End).unwrap();
-        let engine = ServerEngine { sync };
+        let engine = ServerEngine::new(sync);
         assert_eq!(engine.outgoing(&folder).unwrap().unwrap().key_id, 1);
         assert!(engine.holds_key(1));
         assert!(!engine.holds_key(2), "a newer generation isn't held yet");
@@ -697,7 +813,7 @@ mod tests {
         let sa = a.clone().sync();
         sa.enable_server("test#ada").unwrap();
         let folder = a.create_folder(None, "Lab".into(), Position::End).unwrap();
-        let ea = ServerEngine { sync: sa };
+        let ea = ServerEngine::new(sa);
         rt.block_on(push(&mac, vault, &ea)).unwrap();
 
         // The phone opens the grant from GET /vaults.
@@ -726,7 +842,7 @@ mod tests {
         .unwrap();
         let sb = b.clone().sync();
         sb.enable_server("test#ada").unwrap();
-        let eb = ServerEngine { sync: sb };
+        let eb = ServerEngine::new(sb);
         rt.block_on(pull(&phone, vault, &eb)).unwrap();
         rt.block_on(push(&phone, vault, &eb)).unwrap();
         assert_eq!(b.node(folder.clone()).unwrap().name, "Lab");
diff --git a/crates/sync-http/src/driver.rs b/crates/sync-http/src/driver.rs
index bff7c80941ff902043d70e62ca0e059fd320718c..1cfd1a5bd243af9f423e17185ffdec2929a09b1b 100644
--- a/crates/sync-http/src/driver.rs
+++ b/crates/sync-http/src/driver.rs
@@ -3,7 +3,7 @@
 //! 5 min) and polling every 60 s while it is down, and per vault a worker
 //! that pulls on pokes and pushes after 1 s without local edits.
 
-use std::collections::HashMap;
+use std::collections::{HashMap, HashSet};
 use std::sync::{Arc, Mutex, MutexGuard};
 use std::time::Duration;
 
@@ -137,6 +137,8 @@ struct Shared {
     /// Vaults waiting for a newer key generation (after `rekeyed` or a
     /// `stale_key` result): the generation the engine must hold.
     awaiting_key: Mutex<HashMap<Uuid, u32>>,
+    /// Vaults whose next pull starts from cursor 0 ([`ServerSync::repull`]).
+    repull: Mutex<HashSet<Uuid>>,
 }
 
 fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
@@ -257,6 +259,13 @@ impl Shared {
     fn failed(&self, vault: Uuid, e: SyncError) {
         match e {
             SyncError::VaultGone => self.gone(vault),
+            SyncError::NewKey { key_id } => {
+                // Records under a key the engine lacks: pause like after a
+                // `rekeyed` event, and let the observer fetch the new keys.
+                self.await_key(vault, key_id, false);
+                self.observer
+                    .vault_event(vault, VaultEvent::Rekeyed { key_id });
+            }
             SyncError::Client(ClientError::SignedOut(_)) => self.halt(SyncState::SignedOut),
             SyncError::Client(ClientError::UpdateRequired(server)) => {
                 self.halt(SyncState::UpdateRequired { server })
@@ -299,6 +308,16 @@ impl Shared {
                 return false;
             }
         }
+        // Asked to start over (records hidden before became visible): the
+        // worker is the only writer of the cursor, so it resets it here.
+        if lock(&self.repull).remove(&vault) {
+            if let Err(e) = reset_cursor(engine) {
+                self.failed(vault, SyncError::Engine(e));
+                lock(&self.repull).insert(vault);
+                return false;
+            }
+            pulling = true;
+        }
         self.set_vault_state(vault, SyncState::Syncing);
         let result = async {
             if pulling {
@@ -320,8 +339,10 @@ impl Shared {
                 true
             }
             Err(e) => {
+                let rekeyed = matches!(e, SyncError::NewKey { .. });
                 self.failed(vault, e);
-                self.halted().is_some() || lock(&self.gone).contains(&vault)
+                // A re-keyed vault waits for its keys: no backoff retries.
+                rekeyed || self.halted().is_some() || lock(&self.gone).contains(&vault)
             }
         }
     }
@@ -564,6 +585,7 @@ impl ServerSync {
             vault_states: Mutex::new(HashMap::new()),
             gone: Mutex::new(Vec::new()),
             awaiting_key: Mutex::new(HashMap::new()),
+            repull: Mutex::new(HashSet::new()),
         });
         let stream = runtime.spawn(stream_loop(shared.clone()));
         ServerSync { shared, stream }
@@ -612,6 +634,20 @@ impl ServerSync {
         }
     }
 
+    /// Pulls `vault` again from cursor 0, then pushes: records the server held
+    /// back before (a member's scope widened) are served now, and a cursor
+    /// past them would never see them. Does nothing, and returns false, for a
+    /// vault that isn't added (the request can't be kept); true once it is.
+    pub fn repull(&self, vault: Uuid) -> bool {
+        if lock(&self.shared.workers).contains_key(&vault) {
+            lock(&self.shared.repull).insert(vault);
+            self.shared.poke(vault);
+            true
+        } else {
+            false
+        }
+    }
+
     /// Stops syncing `vault` (the local copy and its sync state stay).
     pub fn remove_vault(&self, vault: Uuid) {
         lock(&self.shared.awaiting_key).remove(&vault);
diff --git a/crates/sync-http/src/loops.rs b/crates/sync-http/src/loops.rs
index 0364acb58fa5b4035d3c18137449245f98139909..ef3bbe5e75f0e330db2274915bd507e27d256e2d 100644
--- a/crates/sync-http/src/loops.rs
+++ b/crates/sync-http/src/loops.rs
@@ -28,6 +28,11 @@ pub enum SyncError {
     /// The vault was deleted on the server or this user lost access.
     #[error("the vault is no longer on the server")]
     VaultGone,
+    /// The page holds records sealed under key generation `key_id`, which
+    /// the engine doesn't hold ([`Engine::holds_key`]): the vault was rotated
+    /// while this device was away. Nothing of the page was applied.
+    #[error("the vault was re-keyed (key generation {key_id})")]
+    NewKey { key_id: u32 },
 }
 
 impl SyncError {
@@ -146,6 +151,18 @@ pub async fn pull(
                 }
             }
         }
+        // A rotation re-wrote every record under a new key while this device
+        // was away (or a stream event was missed): applying them would only
+        // quarantine what the engine can't open. Overlays carry key 0.
+        let needed = page
+            .records
+            .iter()
+            .filter(|r| !r.deleted && r.key_id != 0)
+            .map(|r| r.key_id)
+            .max();
+        if let Some(key_id) = needed.filter(|k| !engine.holds_key(*k)) {
+            return Err(SyncError::NewKey { key_id });
+        }
         let (gone, live): (Vec<&RecordOut>, Vec<&RecordOut>) =
             page.records.iter().partition(|r| r.deleted);
         if !live.is_empty() {
diff --git a/crates/sync-http/tests/shared.rs b/crates/sync-http/tests/shared.rs
index dd67c35a43a293008b86e3cadcc345c821fa6c4d..35579c1e7ea5f5154823b56ca2a67f7343d55fd7 100644
--- a/crates/sync-http/tests/shared.rs
+++ b/crates/sync-http/tests/shared.rs
@@ -15,7 +15,8 @@ use halo_server_api::{
     API_VERSION_HEADER,
 };
 use halo_sync_http::{
-    pull, push, ApiClient, ClientError, ServerState, ServerSync, ServerUrl, SyncState, VaultEvent,
+    pull, push, ApiClient, ClientError, ServerState, ServerSync, ServerUrl, SyncError, SyncState,
+    VaultEvent,
 };
 use halo_vault_log::EntryBody;
 use tokio::runtime::Handle;
@@ -549,3 +550,100 @@ async fn pulling_after_a_rotation_returns_the_resealed_records() {
     assert_eq!(got.saved, 1);
     assert_eq!(b.envelope("r1").unwrap(), vec![7; 8]);
 }
+
+#[tokio::test]
+async fn a_pull_stops_at_records_under_a_key_the_engine_lacks() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    let mac = ada.session(&server);
+    let a = FakeEngine::default();
+    a.edit("r1", b"one");
+    push(&mac, vault, &a).await.unwrap();
+    assert_eq!(ada.rotate(vault, &[]).await, 2);
+
+    // A device still on key 1 must not apply what it can't open.
+    let b = FakeEngine::default();
+    b.hold_key(1);
+    assert_eq!(
+        pull(&mac, vault, &b).await.unwrap_err(),
+        SyncError::NewKey { key_id: 2 }
+    );
+    assert!(b.applied().is_empty());
+    assert!(
+        cursors(&b).iter().all(|c| *c == 0),
+        "the cursor didn't move"
+    );
+    b.hold_key(2);
+    assert_eq!(pull(&mac, vault, &b).await.unwrap().saved, 1);
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_device_that_missed_the_rekey_hears_of_it_from_its_first_pull() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    let mac = ada.session(&server);
+    let a = FakeEngine::default();
+    a.edit("r1", b"one");
+    push(&mac, vault, &a).await.unwrap();
+    assert_eq!(ada.rotate(vault, &[]).await, 2);
+
+    // Offline during the rotation, this device starts up on key 1.
+    let observer = Arc::new(Observer::default());
+    let engine = Arc::new(FakeEngine::default());
+    engine.hold_key(1);
+    let sync = ServerSync::start(
+        &Handle::current(),
+        ada.session(&server),
+        observer.clone(),
+        quick(),
+    );
+    sync.add_vault(vault, engine.clone());
+    eventually("told of the rekey", || {
+        observer
+            .events()
+            .contains(&VaultEvent::Rekeyed { key_id: 2 })
+    })
+    .await;
+    tokio::time::sleep(Duration::from_millis(400)).await;
+    assert!(
+        engine.applied().is_empty(),
+        "nothing applied under old keys"
+    );
+
+    engine.set_key_id(2);
+    engine.hold_key(2);
+    sync.keys_changed(vault);
+    eventually("the records arrive", || {
+        engine.applied().contains(&"r1".to_owned())
+    })
+    .await;
+    sync.stop();
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_repull_starts_again_from_cursor_zero() {
+    let server = TestServer::start().await;
+    let ada = Member::new(&server, "ada").await;
+    let vault = ada.create_vault().await;
+    let mac = ada.session(&server);
+    let a = FakeEngine::default();
+    a.edit("r1", b"one");
+    push(&mac, vault, &a).await.unwrap();
+
+    let observer = Arc::new(Observer::default());
+    let engine = Arc::new(FakeEngine::default());
+    let sync = ServerSync::start(&Handle::current(), mac.clone(), observer, quick());
+    sync.add_vault(vault, engine.clone());
+    eventually("r1 arrived", || engine.applied() == ["r1"]).await;
+    let saves = engine.inner.lock().unwrap().saved.len();
+
+    sync.repull(vault);
+    eventually("pulled again", || engine.applied() == ["r1", "r1"]).await;
+    let after = cursors(&engine).split_off(saves);
+    assert_eq!(after[0], 0, "the cursor was reset first: {after:?}");
+    // A vault that isn't added is ignored.
+    sync.repull(Uuid::new_v4());
+    sync.stop();
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/core-store/src/apply.rs crates/core-store/src/keys.rs crates/core-store/src/repository.rs crates/core-store/src/sync.rs crates/ffi/src/error.rs crates/ffi/src/lib.rs crates/ffi/src/server_account.rs crates/ffi/src/server_members.rs crates/ffi/src/server_members_tests.rs crates/ffi/src/server_rotation.rs crates/ffi/src/server_rotation_tests.rs crates/ffi/src/server_testing.rs crates/ffi/src/server_trust_tests.rs crates/ffi/src/server_vault.rs crates/sync-http/src/driver.rs crates/sync-http/src/loops.rs crates/sync-http/tests/shared.rs
git commit -m "$(cat <<'MSG'
feat(ffi): rotate shared-vault keys and follow rekeys

A Manager's app now rotates a shared vault's keys, and every member's app
follows a rotation, a member change or a stale key.

Rotating (server_rotation.rs): a new random VK and CAK; a new credential key
for each credential someone who lost access could read (worked out from the
log since the last rotate, so a member added and removed in between counts;
everything for an All reader or the derived CAK); a signed remove for every
admin-removed member; staging in batches (200 records, 8 MiB); a commit with
the remove entries, the rotate entry and a fresh grant per member. A
changed_since_stage commit pulls, reseals and restages those records, up to
5 tries; rotation_open waits with backoff. It runs on its own thread, one
per vault, when a Manager unlocks a vault, sees members_changed, or just
removed or narrowed someone. Leaving the derived CAK (6.3) rotates on the
caller's thread before the add or change that needs it.

Following: members_changed, rekeyed and stale_key (and a pull that meets
records under a key generation the device lacks, which is how a device that
was offline notices) verify the log and grant again, then move to the new
keys (Repository::rekey_local re-seals every readable row in place, unsent
edits included, with the header key check and the cache in one transaction),
swap changed credential keys, or re-pull from 0 when the member's scope
widened. A vault locked during a rotation opens with its cached keys and
then moves.

Also: sync-http reports SyncError::NewKey from a pull and gains
ServerSync::repull; a merge keeps the server copy's credential key;
ServerAccountListener gains members_changed, rotation_progress and
vault_trust_problem (TrustProblem).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 6: feat(ffi): add Save for me and report each vault's access

**Files:**
- Modify `crates/ffi/src/credentials.rs`
- Modify `crates/ffi/src/error.rs`
- Modify `crates/ffi/src/graphical.rs`
- Modify `crates/ffi/src/halo_core.rs`
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/pikvm.rs`
- Modify `crates/ffi/src/proxmox.rs`
- Modify `crates/ffi/src/rdp.rs`
- Modify `crates/ffi/src/registry.rs`
- Create `crates/ffi/src/server_access.rs`
- Create `crates/ffi/src/server_access_tests.rs`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_members.rs`
- Modify `crates/ffi/src/server_testing.rs`
- Modify `crates/ffi/src/server_vault.rs`
- Modify `crates/ffi/src/session.rs`
- Modify `crates/ffi/src/sync.rs`
- Modify `crates/ffi/src/sync_e2e.rs`

**Interfaces:**
- Consumes: Tasks 1–5; `UserKeyPair::personal_key`.
- Produces (Swift-facing): `VaultAccess { role, scope, can_edit, can_create_credentials }`, `HaloCore::access() -> Option<VaultAccess>` (None outside server vaults); `SavedSignIn { host_id, host_name, username }`; `HaloCore::{save_for_me(host_id, CredentialInput), saved_sign_ins(), delete_saved_sign_in(host_id)}`; **required** `ServerAccountListener.record_forbidden(entry_id, record_id)`.
- Internals: a `Creds` view with the overlay fallback in the five credential resolvers; `ServerEngine::with_hooks` gains `forbidden`; `RepoError::{NeedsAllCredentials, NoPersonalKey}` map to `NotAllowed`.

**Tests:** the resolution order (own or inherited, then overlay, then prompt); saved sign-ins across three devices of one user share one derived PK; Save for me works offline; overlays never visible to another member; a forbidden push reverts and notifies; access for each role and scope.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/credentials.rs b/crates/ffi/src/credentials.rs
index b739dbb7185231d14acbd1240bc0c7b9cbbf075c..7c8739b1cbed41c4154d62ebf912217bffe084c3 100644
--- a/crates/ffi/src/credentials.rs
+++ b/crates/ffi/src/credentials.rs
@@ -114,6 +114,23 @@ impl SecretInput {
     }
 }
 
+impl CredentialInput {
+    /// The credential this form describes, with a new id.
+    pub(crate) fn into_credential(self) -> Result<Credential, HaloError> {
+        let mut credential = Credential {
+            id: Uuid::new_v4(),
+            name: clean(&self.name, "Enter a name.")?,
+            username: self.username.trim().to_owned(),
+            domain: clean_domain(self.domain),
+            secret: self.secret.into_secret()?,
+        };
+        if matches!(credential.secret, CredentialSecret::ApiToken { .. }) {
+            credential.domain = None;
+        }
+        Ok(credential)
+    }
+}
+
 fn clean_domain(domain: Option<String>) -> Option<String> {
     domain
         .map(|d| d.trim().to_owned())
@@ -261,16 +278,7 @@ impl HaloCore {
     }
 
     pub fn create_credential(&self, input: CredentialInput) -> Result<String, HaloError> {
-        let mut credential = Credential {
-            id: Uuid::new_v4(),
-            name: clean(&input.name, "Enter a name.")?,
-            username: input.username.trim().to_owned(),
-            domain: clean_domain(input.domain),
-            secret: input.secret.into_secret()?,
-        };
-        if matches!(credential.secret, CredentialSecret::ApiToken { .. }) {
-            credential.domain = None;
-        }
+        let credential = input.into_credential()?;
         self.write(move |repo, _, credentials, now| {
             repo.save_credential(&credential, now)
                 .map_err(HaloError::from_repo)?;
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index c0c8375513c04661e52126cd9d645b1808657aaa..89451ccb75d85a79f3b501deadcae4d9180fc0b0 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -253,11 +253,12 @@ impl HaloError {
             RepoError::Json(_) => {
                 Self::new(ErrorKind::Corrupt, "A record couldn't be read.", false)
             }
-            // The app doesn't reach these until the shared-vault wiring lands.
             RepoError::NeedsAllCredentials => {
-                Self::unexpected("This vault doesn't let you create credentials.")
+                Self::not_allowed("Your access to this vault doesn't let you create credentials.")
             }
-            RepoError::NoPersonalKey => Self::unexpected("This device has no personal key."),
+            RepoError::NoPersonalKey => Self::not_allowed(
+                "Your personal key for this vault isn't available on this device.",
+            ),
             RepoError::Unresealable(_) => Self::unexpected("A record couldn't be re-encrypted."),
         }
     }
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index 52a3b74219b3771daf262e18a9725afb0e3b6a55..0f6ccb30095909611aab36f55fc8e6bae915fedf 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -12,7 +12,7 @@ use uuid::Uuid;
 use zeroize::Zeroizing;
 
 use crate::error::HaloError;
-use crate::halo_core::{ChangeSet, HaloCore};
+use crate::halo_core::{ChangeSet, Creds, HaloCore};
 use crate::pikvm::{resolve_pikvm, PiKvmEnv};
 use crate::proxmox::{resolve_proxmox, PowerActionRecord, ProxmoxEnv};
 use crate::rdp::{resolve_rdp, RdpEnv};
@@ -256,7 +256,7 @@ pub(crate) fn vnc_credential(c: &Credential) -> Option<VncCredential> {
 /// Resolves one VNC or Screen Sharing connection. Runs under the core lock.
 fn resolve_target(
     tree: &Tree,
-    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    credentials: &Creds<'_>,
     host: Uuid,
     endpoint: Uuid,
 ) -> Result<(VncTarget, Protocol), HaloError> {
@@ -304,7 +304,9 @@ fn resolve_target(
             kind,
             sign_in,
             view_only,
-            credential: cred.and_then(vnc_credential),
+            credential: cred
+                .and_then(vnc_credential)
+                .or_else(|| credentials.overlay(host).as_ref().and_then(vnc_credential)),
             save: SaveOffer {
                 can_save: true,
                 replaces: is_password(own),
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index dba76c4bdba6d6a116e51d9681248ac8851ae089..fbf73c77bf46b6d6be1a2a4fdc86573caae6964e 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -101,6 +101,41 @@ pub(crate) enum Phase {
     Swapping,
 }
 
+/// The credentials a read sees: the vault's own (those this device can
+/// decrypt; an unreadable one is simply absent) and, behind them, the member's
+/// private "Save for me" sign-ins ([`Creds::overlay`]). Derefs to the map of
+/// the vault's own credentials.
+pub(crate) struct Creds<'a> {
+    shared: &'a BTreeMap<Uuid, Credential>,
+    repo: Option<&'a Repository>,
+}
+
+impl<'a> Creds<'a> {
+    /// A view with no overlays (a plain map of credentials), for tests.
+    #[cfg(test)]
+    pub(crate) fn of(shared: &'a BTreeMap<Uuid, Credential>) -> Self {
+        Self { shared, repo: None }
+    }
+
+    /// The member's saved sign-in for `host`, if they saved one and the vault
+    /// holds their Personal Key (derived when the vault opens). Read on demand,
+    /// so it is always current.
+    pub(crate) fn overlay(&self, host: Uuid) -> Option<Credential> {
+        self.repo?
+            .overlay_for_host(host)
+            .ok()
+            .flatten()
+            .map(|entry| entry.credential)
+    }
+}
+
+impl std::ops::Deref for Creds<'_> {
+    type Target = BTreeMap<Uuid, Credential>;
+    fn deref(&self) -> &Self::Target {
+        self.shared
+    }
+}
+
 pub(crate) struct Inner {
     pub(crate) phase: Phase,
     pub(crate) kdf: KdfParams,
@@ -124,6 +159,8 @@ pub struct HaloCore {
     /// Told when the outbox may have new entries, for server vaults: the
     /// Rust sync driver pushes them (Swift's listener may be set too).
     pub(crate) server_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
+    /// The member's role and scope as last read from the cached member log.
+    pub(crate) access_memo: Mutex<crate::server_access::AccessMemo>,
 }
 
 /// The header changed while a slow header update was running; retryable.
@@ -232,6 +269,7 @@ impl HaloCore {
             sync_listener: Mutex::new(None),
             proxmox_seen: Mutex::new(HashMap::new()),
             server_hook: Mutex::new(None),
+            access_memo: Mutex::default(),
         }))
     }
 
@@ -456,12 +494,21 @@ impl HaloCore {
     /// `HaloCore` (that would deadlock).
     pub(crate) fn read<R>(
         &self,
-        f: impl FnOnce(&Tree, &BTreeMap<Uuid, Credential>) -> Result<R, HaloError>,
+        f: impl FnOnce(&Tree, &Creds<'_>) -> Result<R, HaloError>,
     ) -> Result<R, HaloError> {
         match &self.lock_inner()?.phase {
             Phase::Unlocked {
-                tree, credentials, ..
-            } => f(tree, credentials),
+                tree,
+                credentials,
+                repo,
+                ..
+            } => f(
+                tree,
+                &Creds {
+                    shared: credentials,
+                    repo: Some(repo),
+                },
+            ),
             _ => Err(HaloError::locked()),
         }
     }
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 9df2b03ef647bb832d990604e4ad81218af37615..4eef65ae631dcfd1e4ec21a0705706338d279d73 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -17,6 +17,9 @@ mod pikvm;
 mod proxmox;
 mod rdp;
 mod registry;
+mod server_access;
+#[cfg(test)]
+mod server_access_tests;
 mod server_account;
 #[cfg(test)]
 mod server_e2e;
@@ -58,6 +61,7 @@ pub use keys::SshPublicKeyInfo;
 pub use pikvm::pikvm_untypable_characters;
 pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, ServerCertificate};
 pub use registry::{BackupAdd, VaultEntry, VaultKind, VaultRegistry};
+pub use server_access::{SavedSignIn, VaultAccess};
 pub use server_account::{
     server_invite_info, KeyPairSetup, ServerAccount, ServerAccountInfo, ServerAccountListener,
     ServerInvite, ServerSignIn, ServerSignedIn, ServerStatus, ServerVaultInfo,
diff --git a/crates/ffi/src/pikvm.rs b/crates/ffi/src/pikvm.rs
index 223f043b43147ade858f486dec14de5a1c99e807..427f971906a274e57839b889ec872f90aa7164e8 100644
--- a/crates/ffi/src/pikvm.rs
+++ b/crates/ffi/src/pikvm.rs
@@ -4,7 +4,7 @@
 
 use std::sync::{Arc, Weak};
 
-use halo_core_model::{CredRef, Credential, EffectiveSettings, Protocol, Tree};
+use halo_core_model::{CredRef, EffectiveSettings, Protocol, Tree};
 use halo_proto_pikvm::input::{normalize_newlines, untypable};
 use halo_proto_ssh::Typed;
 use halo_session as hs;
@@ -13,7 +13,7 @@ use uuid::Uuid;
 
 use crate::error::HaloError;
 use crate::graphical::vnc_credential;
-use crate::halo_core::{ChangeSet, HaloCore};
+use crate::halo_core::{ChangeSet, Creds, HaloCore};
 use crate::rdp::{find_pin, store_pin};
 use crate::session::{env_error, is_password, openable, own_credential, save_typed};
 
@@ -21,7 +21,7 @@ use crate::session::{env_error, is_password, openable, own_credential, save_type
 /// RDP, the web login is the resolved credential, inherited or not.
 pub(crate) fn resolve_pikvm(
     tree: &Tree,
-    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    credentials: &Creds<'_>,
     host: Uuid,
     endpoint: Uuid,
 ) -> Result<hs::PiKvmTarget, HaloError> {
@@ -34,7 +34,8 @@ pub(crate) fn resolve_pikvm(
     let credential = match eff.credential.value {
         CredRef::Saved(id) => credentials.get(&id).and_then(vnc_credential),
         _ => None,
-    };
+    }
+    .or_else(|| credentials.overlay(host).as_ref().and_then(vnc_credential));
     let own = own_credential(eff.credential.origin, eff.credential.value)
         .and_then(|id| credentials.get(&id));
     Ok(hs::PiKvmTarget {
@@ -115,7 +116,7 @@ pub fn pikvm_untypable_characters(text: String) -> Vec<String> {
 #[cfg(test)]
 mod tests {
     use halo_core_model::{
-        CredentialSecret, Endpoint, Inheritable, Node, ProtocolSettings, SecretText,
+        Credential, CredentialSecret, Endpoint, Inheritable, Node, ProtocolSettings, SecretText,
     };
 
     use super::*;
diff --git a/crates/ffi/src/proxmox.rs b/crates/ffi/src/proxmox.rs
index 1ca55bb94db868bca9ef3e13e669d05fbeaedfdb..48e972077f7f80a673e3647e304ec87c14483f68 100644
--- a/crates/ffi/src/proxmox.rs
+++ b/crates/ffi/src/proxmox.rs
@@ -20,7 +20,7 @@ use halo_session::{EnvError, SaveOffer};
 use uuid::Uuid;
 
 use crate::error::{ErrorKind, HaloError};
-use crate::halo_core::{ChangeSet, HaloCore};
+use crate::halo_core::{ChangeSet, Creds, HaloCore};
 use crate::inspector::GuestKindRecord;
 use crate::rdp::{find_pin, store_pin};
 use crate::session::{
@@ -151,7 +151,7 @@ fn api_token(c: &Credential) -> Option<ApiToken> {
 /// token is the resolved credential, inherited or not.
 pub(crate) fn resolve_proxmox(
     tree: &Tree,
-    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    credentials: &Creds<'_>,
     host: Uuid,
     endpoint: Uuid,
 ) -> Result<hs::ProxmoxTarget, HaloError> {
@@ -162,7 +162,8 @@ pub(crate) fn resolve_proxmox(
     let token = match eff.credential.value {
         CredRef::Saved(id) => credentials.get(&id).and_then(api_token),
         _ => None,
-    };
+    }
+    .or_else(|| credentials.overlay(host).as_ref().and_then(api_token));
     let own = own_credential(eff.credential.origin, eff.credential.value)
         .and_then(|id| credentials.get(&id));
     Ok(hs::ProxmoxTarget {
@@ -543,7 +544,9 @@ mod tests {
                 repo.save_node(&node, now).unwrap();
                 tree.upsert(node);
                 assert_eq!(
-                    resolve_proxmox(tree, creds, host, endpoint)?.save.replaces,
+                    resolve_proxmox(tree, &Creds::of(creds), host, endpoint)?
+                        .save
+                        .replaces,
                     matches!(sharing, "exclusive" | "endpoint"),
                     "{sharing}"
                 );
diff --git a/crates/ffi/src/rdp.rs b/crates/ffi/src/rdp.rs
index 9936c18e2a89110f1675cccce56d91f9fab59359..c803efc06869fc6bbccec4edcf9677ba1ce31ac8 100644
--- a/crates/ffi/src/rdp.rs
+++ b/crates/ffi/src/rdp.rs
@@ -14,7 +14,7 @@ use uuid::Uuid;
 use zeroize::Zeroizing;
 
 use crate::error::HaloError;
-use crate::halo_core::{ChangeSet, HaloCore};
+use crate::halo_core::{ChangeSet, Creds, HaloCore};
 use crate::session::{env_error, is_password, openable, own_credential, save_typed};
 
 fn rdp_credential(c: &Credential) -> Option<hs::RdpCredential> {
@@ -32,7 +32,7 @@ fn rdp_credential(c: &Credential) -> Option<hs::RdpCredential> {
 /// Runs under the core lock.
 pub(crate) fn resolve_rdp(
     tree: &Tree,
-    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    credentials: &Creds<'_>,
     host: Uuid,
     endpoint: Uuid,
     phone: bool,
@@ -46,7 +46,8 @@ pub(crate) fn resolve_rdp(
     let credential = match eff.credential.value {
         CredRef::Saved(id) => credentials.get(&id).and_then(rdp_credential),
         _ => None,
-    };
+    }
+    .or_else(|| credentials.overlay(host).as_ref().and_then(rdp_credential));
     let own = own_credential(eff.credential.origin, eff.credential.value)
         .and_then(|id| credentials.get(&id));
     let resolution = if phone {
@@ -207,13 +208,13 @@ mod tests {
         tree.upsert(node);
         let creds = std::collections::BTreeMap::new();
 
-        let t = resolve_rdp(&tree, &creds, host, endpoint, false).unwrap();
+        let t = resolve_rdp(&tree, &Creds::of(&creds), host, endpoint, false).unwrap();
         assert_eq!(
             (t.fixed_size, t.follow_window),
             (None, true),
             "Fit window elsewhere"
         );
-        let t = resolve_rdp(&tree, &creds, host, endpoint, true).unwrap();
+        let t = resolve_rdp(&tree, &Creds::of(&creds), host, endpoint, true).unwrap();
         assert_eq!((t.fixed_size, t.follow_window), (Some((1920, 1080)), false));
     }
 
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
index 9052d54fb49f233bc6bd25ff9f6e8befda783def..aa7215ff47294ed284b02ce6acffabcb5e08bcd0 100644
--- a/crates/ffi/src/registry.rs
+++ b/crates/ffi/src/registry.rs
@@ -1867,7 +1867,7 @@ mod tests {
     }
 
     fn snapshot(core: &HaloCore) -> (Tree, BTreeMap<Uuid, Credential>) {
-        core.read(|t, c| Ok((t.clone(), c.clone()))).unwrap()
+        core.read(|t, c| Ok((t.clone(), (**c).clone()))).unwrap()
     }
 
     /// The values a host's endpoints connect with: settings and the secret
diff --git a/crates/ffi/src/server_access.rs b/crates/ffi/src/server_access.rs
new file mode 100644
index 0000000000000000000000000000000000000000..65da3c42a29c39ec92a4ebd7ce2761c6c552204b
--- /dev/null
+++ b/crates/ffi/src/server_access.rs
@@ -0,0 +1,218 @@
+//! What a member may do in a shared vault, and "Save for me" (shared-vault
+//! spec §2, §6.1, §7).
+//!
+//! # Access
+//!
+//! [`HaloCore::access`] reads the member's role and credential scope from the
+//! member log this device cached (verified when it was stored, and replayed
+//! here), so it works offline and follows every verified change. It is `None`
+//! for iCloud and local vaults, where the person can do everything. A server
+//! vault whose cached log can't be replayed reads as view-only with no
+//! credentials: the server enforces the same table, so this only affects what
+//! the app offers.
+//!
+//! # Save for me
+//!
+//! A member who can't read the credential a computer needs keeps their own
+//! sign-in for it: an `overlay` record `{ host_id, credential }` sealed under
+//! their Personal Key, which only they can read (the server serves it to its
+//! owner alone). The Personal Key is derived, never stored or sent:
+//! HKDF-SHA256 of the member's X25519 secret, with the vault and user ids
+//! ([`halo_core_vault::UserKeyPair::personal_key`]). Every device of the
+//! person derives the same key when it opens the vault (with the keys the
+//! verified grant opens to), so a server can't supply another one, and saved
+//! sign-ins work whenever the vault is unlocked, offline included.
+//!
+//! Connecting resolves a computer's sign-in in this order: its own or
+//! inherited credential if this device can decrypt it (one it can't is just
+//! absent, never an error), then the member's overlay for the computer, then
+//! the usual "needs a credential" prompt.
+
+use halo_vault_log::{replay, LogEntry, Role, Scope};
+use uuid::Uuid;
+
+use crate::credentials::CredentialInput;
+use crate::error::HaloError;
+use crate::halo_core::{ChangeSet, HaloCore};
+use crate::server_members::{role_out, scope_out, CredentialScope, MemberRole};
+use crate::server_trust::META_SERVER_CHECKPOINT;
+use crate::server_vault::META_SERVER_USER;
+use crate::tree::parse_id;
+
+/// The member's role and scope in a shared vault, and what that lets the app
+/// offer. Returned by [`HaloCore::access`].
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct VaultAccess {
+    pub role: MemberRole,
+    pub scope: CredentialScope,
+    /// Editor or Manager: create, change and delete computers and folders.
+    pub can_edit: bool,
+    /// Editor or Manager with scope All: create and delete shared credentials.
+    pub can_create_credentials: bool,
+}
+
+/// One sign-in the member saved for themselves.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct SavedSignIn {
+    pub host_id: String,
+    /// The computer's name in the vault.
+    pub host_name: String,
+    pub username: String,
+}
+
+/// What a member's access was last computed from (the user and the log's
+/// head), so `access()` replays the log only when it changed.
+#[derive(Default)]
+pub(crate) struct AccessMemo(Option<(Vec<u8>, VaultAccess)>);
+
+fn access_of(vault: Uuid, user: Uuid, log: &[LogEntry]) -> VaultAccess {
+    let member = replay(vault, log)
+        .ok()
+        .and_then(|state| state.members.get(&user).cloned());
+    let (role, scope) = member.map_or((Role::Viewer, Scope::None), |m| (m.role, m.scope));
+    let can_edit = role != Role::Viewer;
+    VaultAccess {
+        role: role_out(role),
+        can_edit,
+        can_create_credentials: can_edit && scope == Scope::All,
+        scope: scope_out(&scope),
+    }
+}
+
+impl HaloCore {
+    /// Saved sign-ins are for shared server vaults; the Personal Key itself
+    /// is derived when the vault opens.
+    fn require_server_vault(&self) -> Result<(), HaloError> {
+        if self.is_server_vault() {
+            Ok(())
+        } else {
+            Err(HaloError::invalid(
+                "Saved sign-ins are for vaults shared on a server.",
+            ))
+        }
+    }
+
+    fn is_server_vault(&self) -> bool {
+        self.with_vault_store(|store| {
+            store
+                .meta_get(META_SERVER_USER)
+                .map_err(HaloError::from_store)
+        })
+        .ok()
+        .flatten()
+        .flatten()
+        .is_some()
+    }
+}
+
+#[uniffi::export]
+impl HaloCore {
+    /// The member's role and credential scope in this vault, and what they
+    /// allow. `None` unless the vault is shared on a server (full access).
+    /// Works offline.
+    pub fn access(&self) -> Option<VaultAccess> {
+        let vault = self.header_vault_id()?;
+        let (user, head) = self
+            .with_vault_store(|store| {
+                Ok((
+                    store
+                        .meta_get(META_SERVER_USER)
+                        .map_err(HaloError::from_store)?,
+                    store
+                        .meta_get(META_SERVER_CHECKPOINT)
+                        .map_err(HaloError::from_store)?,
+                ))
+            })
+            .ok()??;
+        let user = Uuid::from_slice(&user?).ok()?;
+        let key = head.map(|head| [user.as_bytes().as_slice(), head.as_slice()].concat());
+        let mut memo = self.access_memo.lock().unwrap_or_else(|e| e.into_inner());
+        if let (Some(key), Some((known, access))) = (&key, &memo.0) {
+            if key == known {
+                return Some(access.clone());
+            }
+        }
+        let log = self.stored_trust().map(|t| t.log).unwrap_or_default();
+        let access = access_of(vault, user, &log);
+        memo.0 = key.map(|key| (key, access.clone()));
+        Some(access)
+    }
+
+    /// Keeps `credential` as the member's own sign-in for the computer
+    /// `host_id` in this shared vault (spec §6.1 "Save for me"). Only this
+    /// member can read it; connecting uses it when the computer's own
+    /// credential isn't readable. Replaces an earlier one for the computer.
+    ///
+    /// The member's Personal Key is derived on this device when the vault
+    /// opens, so this works offline. `NotFound` for an unknown computer,
+    /// `Invalid` outside a server vault.
+    pub fn save_for_me(
+        &self,
+        host_id: String,
+        credential: CredentialInput,
+    ) -> Result<(), HaloError> {
+        let host = parse_id(&host_id)?;
+        let credential = credential.into_credential()?;
+        self.require_server_vault()?;
+        self.write(move |repo, tree, _, now| {
+            if !tree.is_live(host) || tree.get(host).and_then(|n| n.as_host()).is_none() {
+                return Err(HaloError::not_found());
+            }
+            repo.save_overlay(host, &credential, now)
+                .map_err(HaloError::from_repo)?;
+            Ok((
+                (),
+                ChangeSet {
+                    nodes: vec![host_id],
+                    ..ChangeSet::default()
+                },
+            ))
+        })
+    }
+
+    /// The sign-ins this member saved, by computer name. Empty when none, or
+    /// when the vault holds no Personal Key (it is derived when the vault opens).
+    pub fn saved_sign_ins(&self) -> Result<Vec<SavedSignIn>, HaloError> {
+        self.with_unlocked(|repo, tree, _, _| {
+            let mut seen = std::collections::HashSet::new();
+            let mut rows: Vec<SavedSignIn> = repo
+                .load_overlays()
+                .map_err(HaloError::from_repo)?
+                .into_iter()
+                // Newest first: an older entry for the same computer is hidden.
+                .filter(|entry| seen.insert(entry.host_id))
+                .map(|entry| SavedSignIn {
+                    host_id: entry.host_id.to_string(),
+                    host_name: tree
+                        .get(entry.host_id)
+                        .map_or_else(|| "Removed computer".to_owned(), |n| n.name.clone()),
+                    username: entry.credential.username,
+                })
+                .collect();
+            rows.sort_by(|a, b| {
+                a.host_name
+                    .to_lowercase()
+                    .cmp(&b.host_name.to_lowercase())
+                    .then(a.host_id.cmp(&b.host_id))
+            });
+            Ok(rows)
+        })
+    }
+
+    /// Forgets the member's saved sign-in for `host_id`. Nothing saved is not
+    /// an error.
+    pub fn delete_saved_sign_in(&self, host_id: String) -> Result<(), HaloError> {
+        let host = parse_id(&host_id)?;
+        self.write(move |repo, _, _, now| {
+            repo.delete_overlay(host, now)
+                .map_err(HaloError::from_repo)?;
+            Ok((
+                (),
+                ChangeSet {
+                    nodes: vec![host_id],
+                    ..ChangeSet::default()
+                },
+            ))
+        })
+    }
+}
diff --git a/crates/ffi/src/server_access_tests.rs b/crates/ffi/src/server_access_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..1f9ec8a7d1d45d574baa2b0fff60745c73d9bf7b
--- /dev/null
+++ b/crates/ffi/src/server_access_tests.rs
@@ -0,0 +1,588 @@
+//! Access and "Save for me" (shared-vault spec §2, §6.1, §7): what each role
+//! and scope can do, saved sign-ins across devices and members, how connecting
+//! picks a sign-in, and what happens to a change the server refuses.
+
+use std::collections::BTreeMap;
+use std::sync::Arc;
+
+use halo_core_model::Credential;
+use halo_core_store::{RepoError, VaultKeys, RTYPE_OVERLAY};
+use halo_core_vault::{UserKeyPair, VaultKey};
+use uuid::Uuid;
+
+use crate::halo_core::Creds;
+use crate::server_members_tests::{add_credential, all, kind, selected, trio, Trio};
+use crate::server_testing::{eventually, Device};
+use crate::server_trust::{test_vault, PinStore};
+use crate::sync::RemoteRecord;
+use crate::{
+    CredChoice, CredentialInput, CredentialScope, ErrorKind, HaloCore, HaloError, MemberRole,
+    Position, ProtocolTag, SecretInput, Target, VaultAccess,
+};
+
+fn form(user: &str) -> CredentialInput {
+    CredentialInput {
+        name: format!("{user}'s sign-in"),
+        username: user.into(),
+        domain: None,
+        secret: SecretInput::Password {
+            password: "pw".into(),
+        },
+    }
+}
+
+/// A Remote Desktop computer `name` (in `parent`), as `(host, endpoint)`.
+fn rdp_host(core: &HaloCore, parent: Option<String>, name: &str) -> (String, Uuid) {
+    let host = core
+        .create_host(
+            parent,
+            name.into(),
+            "10.0.0.1".into(),
+            vec![ProtocolTag::Rdp],
+            Position::End,
+        )
+        .unwrap();
+    (host.clone(), endpoint_of(core, &host))
+}
+
+fn endpoint_of(core: &HaloCore, host: &str) -> Uuid {
+    let host = Uuid::parse_str(host).unwrap();
+    core.read(|tree, _| {
+        Ok(*tree
+            .get(host)
+            .unwrap()
+            .as_host()
+            .unwrap()
+            .endpoints
+            .keys()
+            .next()
+            .unwrap())
+    })
+    .unwrap()
+}
+
+/// The user name connecting to the computer would sign in with, as the core
+/// resolves it; `None` when it would prompt.
+fn sign_in_user(core: &HaloCore, host: &str, endpoint: Uuid) -> Option<String> {
+    let host = Uuid::parse_str(host).unwrap();
+    core.read(|tree, creds| crate::rdp::resolve_rdp(tree, creds, host, endpoint, false))
+        .unwrap()
+        .credential
+        .map(|c| c.username)
+}
+
+fn use_credential(core: &HaloCore, target: Target, credential: &str) {
+    core.set_credential(
+        target,
+        CredChoice::Saved {
+            id: credential.into(),
+        },
+    )
+    .unwrap();
+}
+
+fn node_target(id: &str) -> Target {
+    Target::Node { id: id.into() }
+}
+
+fn wait_for_node(core: &HaloCore, id: &str) {
+    eventually("the computer arrived", || core.node(id.into()).is_ok());
+}
+
+fn saved(core: &HaloCore) -> Vec<(String, String)> {
+    core.saved_sign_ins()
+        .unwrap()
+        .into_iter()
+        .map(|s| (s.host_name, s.username))
+        .collect()
+}
+
+fn pushed(core: &Arc<HaloCore>) {
+    let sync = core.clone().sync();
+    eventually("the changes were sent", || {
+        sync.pending_changes(10).unwrap().is_empty()
+    });
+}
+
+fn overlay_rows(core: &HaloCore) -> usize {
+    core.with_vault_store(|store| Ok(store.list_by_type(RTYPE_OVERLAY).unwrap().len()))
+        .unwrap()
+        .unwrap()
+}
+
+fn access(role: MemberRole, scope: CredentialScope, edit: bool, create: bool) -> VaultAccess {
+    VaultAccess {
+        role,
+        scope,
+        can_edit: edit,
+        can_create_credentials: create,
+    }
+}
+
+#[test]
+fn access_follows_each_role_and_scope_and_a_plain_vault_has_none() {
+    let plain = tempfile::tempdir().unwrap();
+    let core =
+        HaloCore::open_with_kdf(plain.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
+            .unwrap();
+    core.create_vault("pw".into()).unwrap();
+    assert_eq!(core.access(), None);
+    assert_eq!(
+        kind(core.save_for_me(Uuid::new_v4().to_string(), form("x"))),
+        ErrorKind::Invalid
+    );
+
+    let t = trio();
+    assert_eq!(
+        t.ada_core.access(),
+        Some(access(
+            MemberRole::Manager,
+            CredentialScope::All,
+            true,
+            true
+        ))
+    );
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
+    let (_, cy) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    assert_eq!(
+        bob.access(),
+        Some(access(
+            MemberRole::Viewer,
+            CredentialScope::None,
+            false,
+            false
+        ))
+    );
+    assert_eq!(
+        cy.access(),
+        Some(access(
+            MemberRole::Editor,
+            selected(&[&t.root]),
+            true,
+            false
+        ))
+    );
+    // A Viewer with every credential can't create one; an Editor with every
+    // credential can. The devices follow the changes by themselves.
+    t.m.change(Trio::id(&t.bob), MemberRole::Viewer, all())
+        .unwrap();
+    t.m.change(Trio::id(&t.cy), MemberRole::Editor, all())
+        .unwrap();
+    eventually("cy follows to scope All", || {
+        cy.access() == Some(access(MemberRole::Editor, all(), true, true))
+    });
+    eventually("bob follows to scope All", || {
+        bob.access() == Some(access(MemberRole::Viewer, all(), false, false))
+    });
+    // Offline, even locked: the cached log answers.
+    bob.lock();
+    assert_eq!(bob.access().unwrap().role, MemberRole::Viewer);
+}
+
+#[test]
+fn a_member_without_the_credential_key_cannot_create_credentials() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Editor, CredentialScope::None)
+        .unwrap();
+    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
+    let (_, cy) = t.attach(&t.cy, &t.d_cy, &["root login"]);
+    for core in [&bob, &cy] {
+        let refused = core
+            .create_credential(form("new"))
+            .expect_err("no credential key");
+        assert_eq!(refused.kind(), ErrorKind::NotAllowed);
+    }
+    assert_eq!(
+        HaloError::from_repo(RepoError::NeedsAllCredentials).kind(),
+        ErrorKind::NotAllowed
+    );
+    assert_eq!(
+        HaloError::from_repo(RepoError::NoPersonalKey).kind(),
+        ErrorKind::NotAllowed
+    );
+    // Editing a computer is still fine.
+    assert!(bob
+        .create_folder(None, "Mine".into(), Position::End)
+        .is_ok());
+}
+
+#[test]
+fn connecting_picks_the_own_credential_then_an_inherited_one_then_the_saved_sign_in() {
+    let t = trio();
+    let ada = &t.ada_core;
+    let folder = ada
+        .create_folder(None, "Prod".into(), Position::End)
+        .unwrap();
+    let (own, own_ep) = rdp_host(ada, None, "own");
+    let (inherits, inherits_ep) = rdp_host(ada, Some(folder.clone()), "inherits");
+    let (none, none_ep) = rdp_host(ada, None, "none");
+    use_credential(ada, node_target(&own), &t.root);
+    use_credential(ada, node_target(&folder), &t.db);
+    // Nothing yet: the prompt (no credential).
+    assert_eq!(sign_in_user(ada, &none, none_ep), None);
+    assert_eq!(sign_in_user(ada, &own, own_ep).as_deref(), Some("root"));
+    assert_eq!(
+        sign_in_user(ada, &inherits, inherits_ep).as_deref(),
+        Some("root")
+    );
+
+    // A saved sign-in fills in only where nothing else resolves.
+    for host in [&own, &inherits, &none] {
+        ada.save_for_me(host.clone(), form("ada-saved")).unwrap();
+    }
+    assert_eq!(sign_in_user(ada, &own, own_ep).as_deref(), Some("root"));
+    assert_eq!(
+        sign_in_user(ada, &inherits, inherits_ep).as_deref(),
+        Some("root"),
+        "an inherited credential also beats the saved sign-in"
+    );
+    assert_eq!(
+        sign_in_user(ada, &none, none_ep).as_deref(),
+        Some("ada-saved")
+    );
+    pushed(ada);
+
+    // Bob can't read the shared credentials: for him the saved sign-in is the
+    // only one, and without one he is asked, not given an error.
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
+    wait_for_node(&bob, &inherits);
+    wait_for_node(&bob, &own);
+    assert_eq!(sign_in_user(&bob, &own, own_ep), None);
+    assert_eq!(sign_in_user(&bob, &inherits, inherits_ep), None);
+    bob.save_for_me(own.clone(), form("bob-saved")).unwrap();
+    assert_eq!(
+        sign_in_user(&bob, &own, own_ep).as_deref(),
+        Some("bob-saved")
+    );
+    assert_eq!(sign_in_user(&bob, &inherits, inherits_ep), None);
+    // The other member's saved sign-ins don't show.
+    assert_eq!(saved(&bob), [("own".to_owned(), "bob-saved".to_owned())]);
+}
+
+/// Sign-ins are tried in order even when a shared credential is served but
+/// this device holds no key for it (a row it can't decrypt is just absent).
+#[test]
+fn an_unreadable_shared_credential_falls_through_to_the_saved_sign_in() {
+    let dir = tempfile::tempdir().unwrap();
+    let core = HaloCore::open_with_kdf(dir.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
+        .unwrap();
+    let (me, user, vault) = (UserKeyPair::generate(), Uuid::new_v4(), Uuid::new_v4());
+    let (keys, cache) = test_vault(&me, user, vault);
+    let pk = VaultKey::generate();
+    core.create_server_vault(vault, keys.clone().with_pk(pk.clone()), &cache, user)
+        .unwrap();
+    let credential = add_credential(&core, "shared");
+    let (host, endpoint) = rdp_host(&core, None, "pc");
+    use_credential(&core, node_target(&host), &credential);
+    core.save_for_me(host.clone(), form("mine")).unwrap();
+    assert_eq!(
+        sign_in_user(&core, &host, endpoint).as_deref(),
+        Some("root")
+    );
+
+    // The same vault on a device that holds the vault key but not the
+    // credential access key.
+    core.lock();
+    let header = core.locked_header().unwrap();
+    let narrowed = VaultKeys::new(keys.vk.clone(), keys.key_id).with_pk(pk);
+    core.install_with(&header, move |_| narrowed, true).unwrap();
+    assert_eq!(core.status().unwrap().unreadable, 1);
+    assert!(core.credentials().unwrap().is_empty());
+    assert_eq!(
+        sign_in_user(&core, &host, endpoint).as_deref(),
+        Some("mine")
+    );
+
+    // Without the Personal Key either, it is the prompt.
+    core.lock();
+    let header = core.locked_header().unwrap();
+    let bare = VaultKeys::new(keys.vk, keys.key_id);
+    core.install_with(&header, move |_| bare, true).unwrap();
+    assert_eq!(sign_in_user(&core, &host, endpoint), None);
+    assert!(core.saved_sign_ins().unwrap().is_empty());
+}
+
+#[test]
+fn saved_sign_ins_are_listed_replaced_and_deleted() {
+    let t = trio();
+    let core = &t.ada_core;
+    let (zed, _) = rdp_host(core, None, "Zed");
+    let (alpha, _) = rdp_host(core, None, "alpha");
+    let folder = core
+        .create_folder(None, "Dir".into(), Position::End)
+        .unwrap();
+    assert!(core.saved_sign_ins().unwrap().is_empty());
+
+    core.save_for_me(zed.clone(), form("one")).unwrap();
+    core.save_for_me(alpha.clone(), form("two")).unwrap();
+    core.save_for_me(zed.clone(), form("three")).unwrap();
+    assert_eq!(
+        saved(core),
+        [
+            ("alpha".to_owned(), "two".to_owned()),
+            ("Zed".to_owned(), "three".to_owned())
+        ],
+        "sorted by name; saving again replaces"
+    );
+    assert_eq!(overlay_rows(core), 2);
+    assert_eq!(
+        kind(core.save_for_me(folder, form("x"))),
+        ErrorKind::NotFound
+    );
+    assert_eq!(
+        kind(core.save_for_me(Uuid::new_v4().to_string(), form("x"))),
+        ErrorKind::NotFound
+    );
+    assert_eq!(
+        kind(core.save_for_me("nope".into(), form("x"))),
+        ErrorKind::Invalid
+    );
+
+    core.delete_saved_sign_in(zed.clone()).unwrap();
+    core.delete_saved_sign_in(zed).unwrap();
+    assert_eq!(saved(core), [("alpha".to_owned(), "two".to_owned())]);
+    // A computer in the Trash keeps its entry, which can still be deleted;
+    // a removed one reads as such.
+    core.trash_nodes(vec![alpha.clone()]).unwrap();
+    assert_eq!(core.saved_sign_ins().unwrap().len(), 1);
+    core.delete_saved_sign_in(alpha).unwrap();
+    assert!(core.saved_sign_ins().unwrap().is_empty());
+}
+
+#[test]
+fn two_members_saving_for_the_same_computer_do_not_collide_or_see_each_other() {
+    let t = trio();
+    let (host, endpoint) = rdp_host(&t.ada_core, None, "shared host");
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
+    let (_, cy) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
+    wait_for_node(&bob, &host);
+    wait_for_node(&cy, &host);
+
+    t.ada_core
+        .save_for_me(host.clone(), form("ada-saved"))
+        .unwrap();
+    bob.save_for_me(host.clone(), form("bob-saved")).unwrap();
+    pushed(&t.ada_core);
+    pushed(&bob);
+    // Everyone still reads their own, and only theirs.
+    assert_eq!(
+        sign_in_user(&t.ada_core, &host, endpoint).as_deref(),
+        Some("ada-saved")
+    );
+    assert_eq!(
+        sign_in_user(&bob, &host, endpoint).as_deref(),
+        Some("bob-saved")
+    );
+    // The overlay ids are random per member, never the computer's id.
+    let ids = |core: &HaloCore| -> Vec<Uuid> {
+        core.with_vault_store(|store| {
+            Ok(store
+                .list_by_type(RTYPE_OVERLAY)
+                .unwrap()
+                .into_iter()
+                .map(|r| r.id)
+                .collect())
+        })
+        .unwrap()
+        .unwrap()
+    };
+    let (ada_ids, bob_ids) = (ids(&t.ada_core), ids(&bob));
+    assert_eq!((ada_ids.len(), bob_ids.len()), (1, 1));
+    assert_ne!(ada_ids, bob_ids);
+    assert_ne!(ada_ids[0].to_string(), host);
+    assert_ne!(bob_ids[0].to_string(), host);
+
+    // Cy gets everything the server will give him, and no overlay.
+    // Two poll intervals: cy has pulled what the server will give him.
+    std::thread::sleep(std::time::Duration::from_millis(700));
+    assert_eq!(overlay_rows(&cy), 0);
+    assert!(cy.saved_sign_ins().unwrap().is_empty());
+    assert_eq!(sign_in_user(&cy, &host, endpoint), None);
+
+    // Were a server to serve ada's overlay to bob anyway, it opens to nothing:
+    // it is sealed under a key bob doesn't hold.
+    let row = t
+        .ada_core
+        .with_vault_store(|store| Ok(store.get(ada_ids[0]).unwrap().unwrap()))
+        .unwrap()
+        .unwrap();
+    bob.clone()
+        .sync()
+        .apply_remote(vec![RemoteRecord {
+            id: row.id.to_string(),
+            record_type: RTYPE_OVERLAY.into(),
+            schema: row.schema,
+            version: vec![0; 8],
+            envelope: row.envelope,
+        }])
+        .unwrap();
+    assert_eq!(
+        saved(&bob),
+        [("shared host".to_owned(), "bob-saved".to_owned())]
+    );
+    assert_eq!(
+        sign_in_user(&bob, &host, endpoint).as_deref(),
+        Some("bob-saved")
+    );
+}
+
+/// Every device of one person derives the same Personal Key when it opens the
+/// vault, with no server round trip for it, so the saved sign-ins travel.
+#[test]
+fn saved_sign_ins_cross_devices_and_the_personal_key_is_derived() {
+    let t = trio();
+    let (host, endpoint) = rdp_host(&t.ada_core, None, "pc");
+    let vault = t.ada_core.header_vault_id().unwrap();
+    let derived = |account: &crate::ServerAccount| {
+        account
+            .keys_copy()
+            .unwrap()
+            .personal_key(vault, account.user_id())
+    };
+    let other = Device::new("Ada's iPhone");
+    let ada2 = t.h.sign_in_as(&t.h.user, &other).account;
+    ada2.unlock_key_pair("pw".into()).unwrap();
+    let entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
+    let second = other.registry.core(entry.id).unwrap();
+    wait_for_node(&second, &host);
+    // Both hold it before anything was saved, and it is the derived one.
+    let first_pk = t.ada_core.server_keys().unwrap().pk.unwrap();
+    assert_eq!(first_pk.as_bytes(), derived(&t.ada).as_bytes());
+    assert_eq!(
+        second.server_keys().unwrap().pk.unwrap().as_bytes(),
+        first_pk.as_bytes()
+    );
+
+    t.ada_core
+        .save_for_me(host.clone(), form("ada-saved"))
+        .unwrap();
+    pushed(&t.ada_core);
+    eventually("the second device reads the saved sign-in", || {
+        sign_in_user(&second, &host, endpoint).as_deref() == Some("ada-saved")
+    });
+
+    // A third device gets the same key and reads it too.
+    let third = Device::new("Ada's iPad");
+    let ada3 = t.h.sign_in_as(&t.h.user, &third).account;
+    ada3.unlock_key_pair("pw".into()).unwrap();
+    let entry = ada3.attach_vault(t.entry.id.clone()).unwrap();
+    let core3 = third.registry.core(entry.id).unwrap();
+    wait_for_node(&core3, &host);
+    assert_eq!(
+        core3.server_keys().unwrap().pk.unwrap().as_bytes(),
+        first_pk.as_bytes()
+    );
+    eventually("the third device reads it", || {
+        sign_in_user(&core3, &host, endpoint).as_deref() == Some("ada-saved")
+    });
+    // A locked device reopens from its cache with the key (derived again).
+    core3.lock();
+    let me = ada3.keys_copy().unwrap();
+    let pins: PinStore = ada3.pins().unwrap();
+    core3.unlock_with_grant(&me, &pins).unwrap();
+    assert_eq!(
+        core3.server_keys().unwrap().pk.unwrap().as_bytes(),
+        first_pk.as_bytes()
+    );
+    assert_eq!(saved(&core3), [("pc".to_owned(), "ada-saved".to_owned())]);
+    core3.save_for_me(host.clone(), form("ada-ipad")).unwrap();
+    assert_eq!(saved(&core3), [("pc".to_owned(), "ada-ipad".to_owned())]);
+    pushed(&core3);
+    eventually("the others get the replacement", || {
+        saved(&t.ada_core) == [("pc".to_owned(), "ada-ipad".to_owned())]
+    });
+}
+
+/// The Personal Key is derived from the key pair, so Save for me needs no
+/// server: with the server gone, a vault opened from its cache still saves.
+/// Another member's key differs.
+#[test]
+fn save_for_me_works_offline_and_each_member_has_their_own_key() {
+    let t = trio();
+    let (host, endpoint) = rdp_host(&t.ada_core, None, "pc");
+    let vault = t.ada_core.header_vault_id().unwrap();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let (_, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    assert_ne!(
+        bob.server_keys().unwrap().pk.unwrap().as_bytes(),
+        t.ada_core.server_keys().unwrap().pk.unwrap().as_bytes()
+    );
+
+    // Offline from the cache, even after a lock.
+    t.ada_core.lock();
+    let crate::server_testing::Harness { server, rt, .. } = t.h;
+    rt.block_on(server.stop());
+    let me = t.ada.keys_copy().unwrap();
+    t.ada_core
+        .unlock_with_grant(&me, &t.ada.pins().unwrap())
+        .unwrap();
+    assert_eq!(
+        t.ada_core.server_keys().unwrap().pk.unwrap().as_bytes(),
+        me.personal_key(vault, t.ada.user_id()).as_bytes()
+    );
+    t.ada_core
+        .save_for_me(host.clone(), form("offline"))
+        .unwrap();
+    assert_eq!(
+        saved(&t.ada_core),
+        [("pc".to_owned(), "offline".to_owned())]
+    );
+    assert_eq!(
+        sign_in_user(&t.ada_core, &host, endpoint).as_deref(),
+        Some("offline")
+    );
+}
+
+#[test]
+fn a_change_the_server_refuses_is_reverted_and_reported() {
+    let t = trio();
+    let folder = t
+        .ada_core
+        .create_folder(None, "Prod".into(), Position::End)
+        .unwrap();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    wait_for_node(&bob, &folder);
+    let seen = |what: &str| {
+        t.d_bob
+            .listener
+            .forbidden
+            .lock()
+            .unwrap()
+            .iter()
+            .any(|(e, id)| *e == entry.id && id == what)
+    };
+
+    // A Viewer's edit of a record the server holds goes back to the server's copy...
+    bob.rename(folder.clone(), "Hacked".into()).unwrap();
+    eventually("the rename was refused and reported", || seen(&folder));
+    eventually("the server's name came back", || {
+        bob.node(folder.clone()).is_ok_and(|n| n.name == "Prod")
+    });
+    // ...and a record the server never had is dropped.
+    let mine = bob
+        .create_folder(None, "Mine".into(), Position::End)
+        .unwrap();
+    eventually("the new folder was refused and reported", || seen(&mine));
+    assert_eq!(kind(bob.node(mine)), ErrorKind::NotFound);
+    // Nothing is left to send, and what ada has is untouched.
+    pushed(&bob);
+    assert_eq!(t.ada_core.node(folder).unwrap().name, "Prod");
+}
+
+#[test]
+fn a_plain_credential_map_has_no_saved_sign_ins() {
+    let map: BTreeMap<Uuid, Credential> = BTreeMap::new();
+    assert!(Creds::of(&map).overlay(Uuid::new_v4()).is_none());
+}
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 4b2aa8460eaabf63b5fb7e2287d4faeebeb16555..6d30b9f2a4df993bafdd7a77386e28e906cc5316 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -308,6 +308,12 @@ pub trait ServerAccountListener: Send + Sync {
     /// stays as it was (a re-keyed vault keeps waiting for its new keys) and
     /// the app should show the blocking notice for `problem`.
     fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem);
+    /// The server refused to store a change this member made to a record
+    /// (`record_id`, a node, credential or trust record id) because their
+    /// role or credential scope doesn't allow it. The local copy was already
+    /// put back to the server's (or dropped, when the server never had it):
+    /// reload the lists and tell the person their change wasn't kept.
+    fn record_forbidden(&self, entry_id: String, record_id: String);
 }
 
 // --- errors ----------------------------------------------------------------------
@@ -426,7 +432,7 @@ struct Inner {
     vault_entries: HashMap<Uuid, String>,
 }
 
-struct Shared {
+pub(crate) struct Shared {
     registry: Weak<VaultRegistry>,
     root: PathBuf,
     url: ServerUrl,
@@ -621,6 +627,22 @@ impl Shared {
             return Ok(());
         };
         let weak = Arc::downgrade(self);
+        let forbidden = {
+            let (weak, entry) = (weak.clone(), entry_id.to_owned());
+            Arc::new(move |record: &str| {
+                let Some(shared) = weak.upgrade() else {
+                    return;
+                };
+                if let Some(l) = shared.listener() {
+                    l.record_forbidden(entry.clone(), record.to_owned());
+                }
+                // The server's copy comes back with a pull from the start.
+                let inner = lock(&shared.inner);
+                if let Some(driver) = inner.sync.as_ref() {
+                    driver.repull(vault);
+                }
+            })
+        };
         let ignored_key = {
             let weak = weak.clone();
             Arc::new(move |key_id: u32| {
@@ -628,7 +650,10 @@ impl Shared {
                     .is_some_and(|shared| shared.follow.ignores(vault, key_id))
             })
         };
-        let hooks = EngineHooks { ignored_key };
+        let hooks = EngineHooks {
+            forbidden,
+            ignored_key,
+        };
         driver.add_vault(vault, Arc::new(ServerEngine::new(sync).with_hooks(hooks)));
         core.set_server_hook(Some(Arc::new(move || {
             if let Some(shared) = weak.upgrade() {
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
index f920c04278ae18a8b6ac1662e3689fb92be58e31..644ea27bebd513a3a685fa2fcbcdc0273d456d88 100644
--- a/crates/ffi/src/server_members.rs
+++ b/crates/ffi/src/server_members.rs
@@ -133,7 +133,7 @@ pub struct CredentialChoice {
     pub name: String,
 }
 
-fn role_out(role: Role) -> MemberRole {
+pub(crate) fn role_out(role: Role) -> MemberRole {
     match role {
         Role::Viewer => MemberRole::Viewer,
         Role::Editor => MemberRole::Editor,
@@ -149,7 +149,7 @@ fn role_in(role: MemberRole) -> Role {
     }
 }
 
-fn scope_out(scope: &Scope) -> CredentialScope {
+pub(crate) fn scope_out(scope: &Scope) -> CredentialScope {
     match scope {
         Scope::All => CredentialScope::All,
         Scope::None => CredentialScope::None,
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
index 2fb76be7cc50bd25ca3707b45a4af2b8fb25f7c6..1e1813b8e1d6a1cc7431553fdb9a6571f454211b 100644
--- a/crates/ffi/src/server_testing.rs
+++ b/crates/ffi/src/server_testing.rs
@@ -84,6 +84,8 @@ pub(crate) struct Recorder {
     /// `(entry id, done, total)` in the order reported.
     pub(crate) progress: Mutex<Vec<(String, u32, u32)>>,
     pub(crate) trust: Mutex<Vec<(String, TrustProblem)>>,
+    /// `(entry id, record id)` of each refused change.
+    pub(crate) forbidden: Mutex<Vec<(String, String)>>,
 }
 
 impl ServerAccountListener for Recorder {
@@ -109,6 +111,9 @@ impl ServerAccountListener for Recorder {
     fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem) {
         self.trust.lock().unwrap().push((entry_id, problem));
     }
+    fn record_forbidden(&self, entry_id: String, record_id: String) {
+        self.forbidden.lock().unwrap().push((entry_id, record_id));
+    }
 }
 
 pub(crate) struct Device {
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index d577d63d359a292addd842ff28c87b60fefbe3c2..55b8ba0b51951359b2c19b48895b3b24975e8bab 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -478,6 +478,9 @@ pub(crate) struct ServerEngine {
 /// What the account wants to hear from a vault's engine.
 #[derive(Clone)]
 pub(crate) struct EngineHooks {
+    /// The server refused to store this record from this member, and the
+    /// local copy was reverted.
+    pub(crate) forbidden: Arc<dyn Fn(&str) + Send + Sync>,
     /// True for a key generation the vault's sync doesn't wait for: records
     /// under it can't be had (the verified log never reached it).
     pub(crate) ignored_key: Arc<dyn Fn(u32) -> bool + Send + Sync>,
@@ -520,26 +523,26 @@ impl Engine for ServerEngine {
             return Ok(None);
         }
         // Overlays are sealed under the Personal Key (generation 0); every
-        // other record under the vault key generation the repository holds.
-        let key_id = self.sync.core().server_key_id();
-        Ok(self
+        // other record under the vault key generation the repository holds,
+        // read with the envelope under one lock.
+        let (outgoing, key_id) = self
             .sync
-            .outgoing(id.to_owned())
-            .map_err(engine_error)?
-            .map(|o| Outgoing {
-                key_id: if o.record_type == RTYPE_OVERLAY {
-                    0
-                } else {
-                    key_id.unwrap_or(1)
-                },
-                id: o.id,
-                rtype: o.record_type,
-                schema: o.schema,
-                version: o.version,
-                envelope: o.envelope,
-                deleted: o.deleted,
-                generation: o.generation,
-            }))
+            .outgoing_keyed(id.to_owned())
+            .map_err(engine_error)?;
+        Ok(outgoing.map(|o| Outgoing {
+            key_id: if o.record_type == RTYPE_OVERLAY {
+                0
+            } else {
+                key_id.unwrap_or(1)
+            },
+            id: o.id,
+            rtype: o.record_type,
+            schema: o.schema,
+            version: o.version,
+            envelope: o.envelope,
+            deleted: o.deleted,
+            generation: o.generation,
+        }))
     }
 
     fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
@@ -598,6 +601,24 @@ impl Engine for ServerEngine {
         self.sync.restart_server().map_err(engine_error)
     }
 
+    /// The member may not write `id` (their role or scope changed, or they
+    /// edited a vault they can only view): the local copy goes back to the
+    /// server's. A record the server never had is dropped; for one it has, the
+    /// edit is discarded and the driver pulls again, which brings the server's
+    /// copy back.
+    fn forbidden(&self, id: &str) -> Result<(), EngineError> {
+        if self
+            .sync
+            .discard_pending(id.to_owned())
+            .map_err(engine_error)?
+        {
+            if let Some(hooks) = &self.hooks {
+                (hooks.forbidden)(id);
+            }
+        }
+        Ok(())
+    }
+
     fn holds_key(&self, key_id: u32) -> bool {
         self.sync
             .core()
@@ -759,6 +780,10 @@ mod tests {
         .unwrap();
         assert!(engine.holds_key(2));
         assert_eq!(engine.outgoing(&folder).unwrap().unwrap().key_id, 2);
+        // The envelope and the generation it goes out under are read together.
+        let (record, key_id) = engine.sync.outgoing_keyed(folder.clone()).unwrap();
+        assert!(record.is_some());
+        assert_eq!(key_id, Some(2));
         // A locked vault holds nothing.
         core.lock();
         assert!(!engine.holds_key(1));
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index 96db997a10635b3349d1ad935fe740fe33f2805f..0380d1554962c8a0b89c5969cb2e071633560057 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -11,7 +11,7 @@ use uuid::Uuid;
 use zeroize::Zeroizing;
 
 use crate::error::{ErrorKind, HaloError};
-use crate::halo_core::{ChangeSet, HaloCore};
+use crate::halo_core::{ChangeSet, Creds, HaloCore};
 use crate::tree::{parse_id, update_node};
 
 #[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
@@ -600,7 +600,7 @@ pub(crate) fn openable(
 /// Resolves one SSH connection into a session target. Runs under the core lock.
 fn resolve_target(
     tree: &Tree,
-    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    credentials: &Creds<'_>,
     host: Uuid,
     endpoint: Uuid,
 ) -> Result<SshTarget, HaloError> {
@@ -620,7 +620,12 @@ fn resolve_target(
         term: ssh.term_type.value.clone(),
         keepalive_secs: ssh.keepalive_secs.value,
         initial_command: ssh.initial_command.value.clone(),
-        credential: cred.and_then(saved_credential),
+        credential: cred.and_then(saved_credential).or_else(|| {
+            credentials
+                .overlay(host)
+                .as_ref()
+                .and_then(saved_credential)
+        }),
         save_password: SaveOffer {
             can_save: true,
             replaces: is_password(own),
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
index 54a83ad50f324adce4e70fc8c3cd6a78309b077e..9f9614459c79b9143fd42a46943950b48ae68692 100644
--- a/crates/ffi/src/sync.rs
+++ b/crates/ffi/src/sync.rs
@@ -1036,51 +1036,7 @@ impl SyncEngine {
 
     /// The record to send for `id`, or `None` when it no longer needs sending.
     pub fn outgoing(&self, id: String) -> Result<Option<OutgoingRecord>, HaloError> {
-        self.with(|inner, _| {
-            let header = local_header(&inner.phase).cloned();
-            let store = store_of(&mut inner.phase)?;
-            let phase = phase_of(store).map_err(st)?;
-            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() || moved_away(store)? {
-                return Ok((None, Effects::default()));
-            }
-            if id == HEADER_RECORD_ID {
-                let ready = matches!(phase, SyncPhase::UploadingHeader | SyncPhase::Active)
-                    && header_dirty(store).map_err(st)?;
-                let record = match header {
-                    Some(h) if ready => Some(OutgoingRecord {
-                        id,
-                        record_type: RTYPE_VAULT_HEADER.to_owned(),
-                        schema: 1,
-                        version: store.meta_get(META_HEADER_VERSION).map_err(st)?,
-                        envelope: h.to_json(),
-                        deleted: false,
-                        generation: header_generation(store).map_err(st)?,
-                    }),
-                    _ => None,
-                };
-                return Ok((record, Effects::default()));
-            }
-            if phase != SyncPhase::Active {
-                return Ok((None, Effects::default()));
-            }
-            let uuid = parse_id(&id)?;
-            let entry = store.outbox_entry(uuid).map_err(st)?;
-            let record = match (entry, store.get(uuid).map_err(st)?) {
-                (Some(e), Some(row)) if !e.flagged && !store.in_inbox(uuid).map_err(st)? => {
-                    Some(OutgoingRecord {
-                        id,
-                        record_type: row.rtype,
-                        schema: row.schema,
-                        version: row.version,
-                        envelope: row.envelope,
-                        deleted: row.deleted,
-                        generation: e.generation,
-                    })
-                }
-                _ => None,
-            };
-            Ok((record, Effects::default()))
-        })
+        self.outgoing_keyed(id).map(|(record, _)| record)
     }
 
     /// Records fetched from the server. Merged now if the vault is unlocked,
@@ -1269,6 +1225,40 @@ impl SyncEngine {
         })
     }
 
+    /// The server refused to store `id` from this member (`forbidden`): the
+    /// unsent local change to it is discarded. The record leaves the vault
+    /// here (and the lists are told); for one the server has, the next pull
+    /// from the start brings the server's copy back. Returns false, and does
+    /// nothing, when `id` has no unsent change (it was already replaced).
+    pub(crate) fn discard_pending(&self, id: String) -> Result<bool, HaloError> {
+        self.with(|inner, _| {
+            let uuid = parse_id(&id)?;
+            let store = store_of(&mut inner.phase)?;
+            if store.outbox_entry(uuid).map_err(st)?.is_none() {
+                return Ok((false, Effects::default()));
+            }
+            store.remove_record(uuid).map_err(st)?;
+            let mut fx = Effects::status();
+            if let Phase::Unlocked {
+                repo,
+                tree,
+                credentials,
+                status,
+                ..
+            } = &mut inner.phase
+            {
+                reload(repo, tree, credentials, status, now_ms())?;
+                fx.change = Some(ChangeSet {
+                    nodes: vec![id],
+                    structure: true,
+                    credentials: true,
+                    vault: false,
+                });
+            }
+            Ok((true, fx))
+        })
+    }
+
     /// The server doesn't know `id` (`unknownItem`): send it as new.
     pub fn record_gone(&self, id: String) -> Result<(), HaloError> {
         self.with(|inner, _| {
@@ -1584,6 +1574,76 @@ impl SyncEngine {
     }
 }
 
+impl SyncEngine {
+    /// [`Self::outgoing`] with the key generation the repository holds, read
+    /// under the same lock as the envelope (a rekey between two reads would
+    /// label an envelope with a generation it isn't sealed under). `None`
+    /// while the vault is locked.
+    pub(crate) fn outgoing_keyed(
+        &self,
+        id: String,
+    ) -> Result<(Option<OutgoingRecord>, Option<u32>), HaloError> {
+        self.with(|inner, _| {
+            let key_id = match &inner.phase {
+                Phase::Unlocked { repo, .. } => Some(repo.key_id()),
+                _ => None,
+            };
+            let (record, fx) = outgoing_row(inner, id)?;
+            Ok(((record, key_id), fx))
+        })
+    }
+}
+
+/// The record to send for `id` (see [`SyncEngine::outgoing`]).
+fn outgoing_row(
+    inner: &mut Inner,
+    id: String,
+) -> Result<(Option<OutgoingRecord>, Effects), HaloError> {
+    let header = local_header(&inner.phase).cloned();
+    let store = store_of(&mut inner.phase)?;
+    let phase = phase_of(store).map_err(st)?;
+    if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() || moved_away(store)? {
+        return Ok((None, Effects::default()));
+    }
+    if id == HEADER_RECORD_ID {
+        let ready = matches!(phase, SyncPhase::UploadingHeader | SyncPhase::Active)
+            && header_dirty(store).map_err(st)?;
+        let record = match header {
+            Some(h) if ready => Some(OutgoingRecord {
+                id,
+                record_type: RTYPE_VAULT_HEADER.to_owned(),
+                schema: 1,
+                version: store.meta_get(META_HEADER_VERSION).map_err(st)?,
+                envelope: h.to_json(),
+                deleted: false,
+                generation: header_generation(store).map_err(st)?,
+            }),
+            _ => None,
+        };
+        return Ok((record, Effects::default()));
+    }
+    if phase != SyncPhase::Active {
+        return Ok((None, Effects::default()));
+    }
+    let uuid = parse_id(&id)?;
+    let entry = store.outbox_entry(uuid).map_err(st)?;
+    let record = match (entry, store.get(uuid).map_err(st)?) {
+        (Some(e), Some(row)) if !e.flagged && !store.in_inbox(uuid).map_err(st)? => {
+            Some(OutgoingRecord {
+                id,
+                record_type: row.rtype,
+                schema: row.schema,
+                version: row.version,
+                envelope: row.envelope,
+                deleted: row.deleted,
+                generation: e.generation,
+            })
+        }
+        _ => None,
+    };
+    Ok((record, Effects::default()))
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
diff --git a/crates/ffi/src/sync_e2e.rs b/crates/ffi/src/sync_e2e.rs
index 2718d6366c0caee5a7a999bb0b9ffb0b422222ef..1c6effed72adba8acec85019a7c8843950bdcfc6 100644
--- a/crates/ffi/src/sync_e2e.rs
+++ b/crates/ffi/src/sync_e2e.rs
@@ -211,7 +211,7 @@ impl Device {
     }
 
     fn credentials(&self) -> BTreeMap<Uuid, Credential> {
-        self.core.read(|_, creds| Ok(creds.clone())).unwrap()
+        self.core.read(|_, creds| Ok((**creds).clone())).unwrap()
     }
 
     fn folder(&self, name: &str) -> String {
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/ffi/src/credentials.rs crates/ffi/src/error.rs crates/ffi/src/graphical.rs crates/ffi/src/halo_core.rs crates/ffi/src/lib.rs crates/ffi/src/pikvm.rs crates/ffi/src/proxmox.rs crates/ffi/src/rdp.rs crates/ffi/src/registry.rs crates/ffi/src/server_access.rs crates/ffi/src/server_access_tests.rs crates/ffi/src/server_account.rs crates/ffi/src/server_members.rs crates/ffi/src/server_testing.rs crates/ffi/src/server_vault.rs crates/ffi/src/session.rs crates/ffi/src/sync.rs crates/ffi/src/sync_e2e.rs
git commit -m "$(cat <<'MSG'
feat(ffi): add Save for me and report each vault's access

HaloCore::access() reads the member's role and scope from the cached member
log (None outside server vaults) and says what the app may offer.
save_for_me, saved_sign_ins and delete_saved_sign_in keep a member's own
sign-in per computer as an overlay under their Personal Key, which every device derives
from the member's key pair when the vault opens (nothing is fetched or
stored on the server, so saving works offline).

Connecting resolves the computer's own or inherited credential, then the
overlay, then the prompt; an unreadable shared credential is just absent.
HaloCore::read now passes a Creds view (derefs to the credential map) so the
five resolvers can reach the overlay.

A push answered forbidden reverts the local record (dropped when the server
never had it, otherwise re-pulled) and calls the new required listener method
ServerAccountListener.record_forbidden(entry_id, record_id). Creating a
credential without the CAK and a missing Personal Key map to NotAllowed.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 7: test(ffi): add shared-vault scenarios, a lying server, and the Swift API record

**Files:**
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_access_tests.rs`
- Create `crates/ffi/src/server_lying_tests.rs`
- Modify `crates/ffi/src/server_rotation_tests.rs`
- Modify `crates/ffi/src/server_trust_tests.rs`
- Create `crates/ffi/src/shared_e2e.rs`
- Create `docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt`

**Interfaces:**
- Consumes: everything above.
- Produces: `crates/ffi/src/shared_e2e.rs`, `crates/ffi/src/server_lying_tests.rs` (a `Liar` that rewrites the in-process server's store), and `docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt`, the Swift API record Plan P4 builds on. No production code changes.

**Tests:** ada (Manager), bob (Editor, Selected) and cy (Viewer, None) through the public FFI: sharing, what each scope sees, Save for me, a Selected edit, removal and rotation, bob following the rekey, an offline catch-up. The lying server: a swapped VK in a grant, an add signed by a non-Manager or with a forged key, a dropped remove, replaced public keys in `/users` and in the log, each refused with the right `ErrorKind` and `TrustProblem`.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 4eef65ae631dcfd1e4ec21a0705706338d279d73..22fedf4b6e20c9670dd9966d1078daddcc1a13a6 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -23,6 +23,8 @@ mod server_access_tests;
 mod server_account;
 #[cfg(test)]
 mod server_e2e;
+#[cfg(test)]
+mod server_lying_tests;
 mod server_members;
 #[cfg(test)]
 mod server_members_tests;
@@ -37,6 +39,8 @@ mod server_trust;
 mod server_trust_tests;
 mod server_vault;
 mod session;
+#[cfg(test)]
+mod shared_e2e;
 mod sync;
 #[cfg(test)]
 mod sync_e2e;
diff --git a/crates/ffi/src/server_access_tests.rs b/crates/ffi/src/server_access_tests.rs
index 1f9ec8a7d1d45d574baa2b0fff60745c73d9bf7b..d9b2c27386656ac61b54738fd6743a7d88a03011 100644
--- a/crates/ffi/src/server_access_tests.rs
+++ b/crates/ffi/src/server_access_tests.rs
@@ -20,7 +20,7 @@ use crate::{
     Position, ProtocolTag, SecretInput, Target, VaultAccess,
 };
 
-fn form(user: &str) -> CredentialInput {
+pub(crate) fn form(user: &str) -> CredentialInput {
     CredentialInput {
         name: format!("{user}'s sign-in"),
         username: user.into(),
@@ -32,7 +32,7 @@ fn form(user: &str) -> CredentialInput {
 }
 
 /// A Remote Desktop computer `name` (in `parent`), as `(host, endpoint)`.
-fn rdp_host(core: &HaloCore, parent: Option<String>, name: &str) -> (String, Uuid) {
+pub(crate) fn rdp_host(core: &HaloCore, parent: Option<String>, name: &str) -> (String, Uuid) {
     let host = core
         .create_host(
             parent,
@@ -63,7 +63,7 @@ fn endpoint_of(core: &HaloCore, host: &str) -> Uuid {
 
 /// The user name connecting to the computer would sign in with, as the core
 /// resolves it; `None` when it would prompt.
-fn sign_in_user(core: &HaloCore, host: &str, endpoint: Uuid) -> Option<String> {
+pub(crate) fn sign_in_user(core: &HaloCore, host: &str, endpoint: Uuid) -> Option<String> {
     let host = Uuid::parse_str(host).unwrap();
     core.read(|tree, creds| crate::rdp::resolve_rdp(tree, creds, host, endpoint, false))
         .unwrap()
@@ -85,11 +85,11 @@ fn node_target(id: &str) -> Target {
     Target::Node { id: id.into() }
 }
 
-fn wait_for_node(core: &HaloCore, id: &str) {
+pub(crate) fn wait_for_node(core: &HaloCore, id: &str) {
     eventually("the computer arrived", || core.node(id.into()).is_ok());
 }
 
-fn saved(core: &HaloCore) -> Vec<(String, String)> {
+pub(crate) fn saved(core: &HaloCore) -> Vec<(String, String)> {
     core.saved_sign_ins()
         .unwrap()
         .into_iter()
@@ -97,7 +97,7 @@ fn saved(core: &HaloCore) -> Vec<(String, String)> {
         .collect()
 }
 
-fn pushed(core: &Arc<HaloCore>) {
+pub(crate) fn pushed(core: &Arc<HaloCore>) {
     let sync = core.clone().sync();
     eventually("the changes were sent", || {
         sync.pending_changes(10).unwrap().is_empty()
diff --git a/crates/ffi/src/server_lying_tests.rs b/crates/ffi/src/server_lying_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..5ed6f5ac862a98c2eab80094907b5644a5c909dc
--- /dev/null
+++ b/crates/ffi/src/server_lying_tests.rs
@@ -0,0 +1,299 @@
+//! A lying server. The in-process server's database is rewritten behind the
+//! app's back (what a hostile or compromised operator could do, since the
+//! server never holds a key or a signature that the clients rely on), and a
+//! device must refuse each lie with its own error kind, report it to the
+//! listener as a `TrustProblem` when it was following live, and keep what it
+//! had already verified.
+//!
+//! The harness is `Liar`: each lie is a direct write to the server's SQLite
+//! store through the test server's own handle (`TestServer::state.db()`),
+//! plus a poke of the real stream hub so devices follow at once. Nothing in
+//! the server crate is changed or gated for this, and no proxy sits between
+//! client and server, so the client talks to the real HTTP API throughout.
+//!
+//! Already covered exactly elsewhere, so not repeated here:
+//! - a sealed VK or CAK swapped in a cached or served grant, on unlock and
+//!   on attach (`server_trust_tests::keys_that_dont_match_...`);
+//! - a rolled back or forked log at unlock (`server_trust_tests::a_rolled_back_or_forked_...`
+//!   and `a_longer_log_extends_the_cache_...`);
+//! - a pinned key that no longer matches, set on the device
+//!   (`server_trust_tests::a_changed_pinned_key_...`, `server_members_tests`,
+//!   `server_rotation_tests::a_failed_check_while_following_...`).
+
+use halo_core_vault::{UserKeyPair, VaultKey};
+use halo_vault_log::LogEntry;
+use uuid::Uuid;
+
+use crate::server_members_tests::{all, kind, trio, Trio};
+use crate::server_testing::{eventually, Harness};
+use crate::server_trust::test_vault;
+use crate::server_trust_tests::{sealed_vk_for, signed_add, sql_err, tamper};
+use crate::{ErrorKind, HaloCore, KeyTrust, MemberRole, TrustProblem};
+
+/// The ways a server can lie, each one a write to its database.
+struct Liar<'a> {
+    h: &'a Harness,
+    vault: Uuid,
+}
+
+impl Liar<'_> {
+    /// Another sealed vault key (correctly sealed to the member) in their grant.
+    fn swap_grant_vk(&self, member: Uuid, sealed: Vec<u8>) {
+        let vault = self.vault;
+        tamper(self.h, move |conn| {
+            conn.execute(
+                "UPDATE grants SET wrapped_vk = ?1 WHERE vault_id = ?2 AND user_id = ?3",
+                rusqlite::params![sealed, vault, member],
+            )
+            .map_err(sql_err)?;
+            Ok(())
+        });
+    }
+
+    /// Appends entries to the log without any check of who signed them.
+    fn inject(&self, entries: Vec<LogEntry>) {
+        let vault = self.vault;
+        tamper(self.h, move |conn| {
+            halo_server::store::append_log(conn, vault, &entries, 1_700_000_100)?;
+            Ok(())
+        });
+    }
+
+    /// Serves the log only up to `keep` (drops what came after, such as a `remove`).
+    fn cut_log(&self, keep: &LogEntry) {
+        let (vault, seq, hash) = (self.vault, keep.seq(), keep.hash().to_vec());
+        tamper(self.h, move |conn| {
+            conn.execute(
+                "DELETE FROM vault_log WHERE vault_id = ?1 AND seq > ?2",
+                rusqlite::params![vault, i64::try_from(seq).unwrap()],
+            )
+            .map_err(sql_err)?;
+            conn.execute(
+                "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
+                rusqlite::params![vault, i64::try_from(seq).unwrap(), hash],
+            )
+            .map_err(sql_err)?;
+            Ok(())
+        });
+    }
+
+    /// Throws the whole log away and serves another one.
+    fn replace_log(&self, entries: Vec<LogEntry>) {
+        let vault = self.vault;
+        tamper(self.h, move |conn| {
+            conn.execute(
+                "DELETE FROM vault_log WHERE vault_id = ?1",
+                rusqlite::params![vault],
+            )
+            .map_err(sql_err)?;
+            conn.execute(
+                "UPDATE vaults SET log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
+                rusqlite::params![vault],
+            )
+            .map_err(sql_err)?;
+            halo_server::store::append_log(conn, vault, &entries, 1_700_000_100)?;
+            Ok(())
+        });
+    }
+
+    /// Serves other public keys for a user (in `/users`, which feeds searches).
+    fn replace_user_keys(&self, user: Uuid, keys: &halo_core_vault::UserPublicKeys) {
+        let (x, e) = (keys.x25519.to_vec(), keys.ed25519.to_vec());
+        tamper(self.h, move |conn| {
+            conn.execute(
+                "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
+                rusqlite::params![x, e, user],
+            )
+            .map_err(sql_err)?;
+            Ok(())
+        });
+    }
+
+    /// Tells the members' open streams the member list changed, as the
+    /// server does after a real change; devices then refetch and verify.
+    fn poke(&self, members: &[Uuid]) {
+        self.h.server.state.members_changed(self.vault, members);
+    }
+}
+
+fn liar(t: &Trio) -> Liar<'_> {
+    Liar {
+        h: &t.h,
+        vault: t.ada_core.header_vault_id().unwrap(),
+    }
+}
+
+fn log_of(core: &HaloCore) -> Vec<LogEntry> {
+    core.stored_trust().unwrap().log
+}
+
+fn problems(device: &crate::server_testing::Device) -> Vec<(String, TrustProblem)> {
+    device.listener.trust.lock().unwrap().clone()
+}
+
+#[test]
+fn a_swapped_vault_key_in_a_grant_is_reported_by_a_device_that_follows_live() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let held = bob.server_keys().unwrap();
+    let lie = liar(&t);
+    lie.swap_grant_vk(
+        t.bob.user_id(),
+        sealed_vk_for(&t.bob, lie.vault, &VaultKey::generate()),
+    );
+    lie.poke(&[t.bob.user_id()]);
+    eventually("bob reports the keys", || !problems(&t.d_bob).is_empty());
+    assert_eq!(problems(&t.d_bob), [(entry.id, TrustProblem::KeysMismatch)]);
+    // He keeps the keys he verified, and the vault keeps working on them.
+    let now = bob.server_keys().unwrap();
+    assert_eq!(now.vk.as_bytes(), held.vk.as_bytes());
+    assert_eq!(bob.state(), crate::VaultState::Unlocked);
+    assert_eq!(
+        crate::server_members_tests::credential_names(&bob),
+        ["db login", "root login"]
+    );
+}
+
+#[test]
+fn an_entry_signed_by_a_non_manager_or_a_forged_key_is_refused() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (entry, cy) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
+    let good = log_of(&cy);
+    assert_eq!(good.len(), 3);
+    let lie = liar(&t);
+    let (ada, bob) = (t.ada.user_id(), t.bob.user_id());
+
+    // An `add` signed by bob, a member who is not a Manager.
+    lie.inject(vec![signed_add(
+        &t.bob.keys_copy().unwrap(),
+        bob,
+        &good,
+        lie.vault,
+        21,
+    )]);
+    lie.poke(&[t.cy.user_id()]);
+    eventually("cy reports it", || problems(&t.d_cy).len() == 1);
+    assert_eq!(
+        problems(&t.d_cy)[0],
+        (entry.id.clone(), TrustProblem::LogMismatch)
+    );
+    cy.lock();
+    assert_eq!(
+        kind(t.cy.unlock_vault(entry.id.clone())),
+        ErrorKind::MemberLogMismatch
+    );
+    // The truth again: the device opens the vault and follows once more.
+    lie.cut_log(&good[2]);
+    t.cy.unlock_vault(entry.id.clone()).unwrap();
+
+    // An `add` that claims to be ada's but is signed with another key.
+    let attacker = UserKeyPair::generate();
+    lie.inject(vec![signed_add(&attacker, ada, &good, lie.vault, 22)]);
+    lie.poke(&[t.cy.user_id()]);
+    eventually("cy reports the forgery", || problems(&t.d_cy).len() == 2);
+    assert_eq!(problems(&t.d_cy)[1].1, TrustProblem::LogMismatch);
+    cy.lock();
+    assert_eq!(
+        kind(t.cy.unlock_vault(entry.id.clone())),
+        ErrorKind::MemberLogMismatch
+    );
+    // Neither entry was cached or pinned, and the truth still opens the vault.
+    assert_eq!(log_of(&cy).len(), 3);
+    assert!(t
+        .cy
+        .pins()
+        .unwrap()
+        .get(Uuid::from_u128(21))
+        .unwrap()
+        .is_none());
+    lie.cut_log(&good[2]);
+    t.cy.unlock_vault(entry.id).unwrap();
+    assert_eq!(
+        crate::server_members_tests::credential_names(&cy),
+        ["db login", "root login"]
+    );
+}
+
+#[test]
+fn a_dropped_remove_is_caught_by_a_device_that_saw_it() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
+    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let before = log_of(&t.ada_core);
+    assert_eq!(before.len(), 3);
+
+    // Ada removes cy and bob's device sees the removal.
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    eventually("bob saw the remove", || {
+        log_of(&bob).last().map(|e| e.body().kind_name()) == Some("remove")
+    });
+    let seen = log_of(&bob);
+    assert_eq!(seen.len(), 4);
+
+    // The server now serves the log as it was before: cy is a member again.
+    let lie = liar(&t);
+    lie.cut_log(&before[2]);
+    lie.poke(&[t.bob.user_id()]);
+    eventually("bob reports the rollback", || {
+        !problems(&t.d_bob).is_empty()
+    });
+    assert_eq!(
+        problems(&t.d_bob),
+        [(entry.id.clone(), TrustProblem::LogMismatch)]
+    );
+    bob.lock();
+    assert_eq!(
+        kind(t.bob.unlock_vault(entry.id)),
+        ErrorKind::MemberLogMismatch
+    );
+    // What bob verified stays: the removal is still in his cache.
+    assert_eq!(log_of(&bob), seen);
+    assert_eq!(bob.state(), crate::VaultState::Locked);
+}
+
+#[test]
+fn a_replaced_public_key_for_a_known_user_is_refused_in_users_and_in_the_log() {
+    let t = trio();
+    let lie = liar(&t);
+
+    // /users: ada looked cy up, so her device pinned cy's key. The server
+    // now serves another key for cy: the search says so and adding refuses.
+    assert_eq!(
+        t.m.search_users("cy".into()).unwrap()[0].trust,
+        KeyTrust::New
+    );
+    let other = UserKeyPair::generate().public();
+    lie.replace_user_keys(t.cy.user_id(), &other);
+    assert_eq!(
+        t.m.search_users("cy".into()).unwrap()[0].trust,
+        KeyTrust::KeyChanged
+    );
+    let err =
+        t.m.add(Trio::id(&t.cy), MemberRole::Viewer, all())
+            .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::KeyChanged);
+    assert!(err.to_string().contains("cy"), "{err}");
+    assert_eq!(t.log_len(), 1, "nothing was signed");
+
+    // The log: bob pinned ada's keys from her signed log, then set the vault
+    // up afresh (no checkpoint). The server serves a log that says ada is
+    // someone with another key: attaching refuses and names her.
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let (entry, _bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    t.d_bob.registry.remove(entry.id.clone(), true).unwrap();
+    let forged = test_vault(&UserKeyPair::generate(), t.ada.user_id(), lie.vault)
+        .1
+        .log;
+    lie.replace_log(forged);
+    let err = t.bob.attach_vault(t.entry.id.clone()).unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::KeyChanged);
+    assert!(err.to_string().contains("ada"), "{err}");
+    assert!(t.d_bob.registry.vaults().is_empty());
+    // The warning is kept: bob's pin of ada is marked changed.
+    let pin = t.bob.pins().unwrap().get(t.ada.user_id()).unwrap().unwrap();
+    assert!(pin.changed.is_some());
+}
diff --git a/crates/ffi/src/server_rotation_tests.rs b/crates/ffi/src/server_rotation_tests.rs
index 9c09a03bd03d11d5abc9d8d2490c97d2d7d06e6c..914b7b77f44d67eb395be76303d1d20e2932cd51 100644
--- a/crates/ffi/src/server_rotation_tests.rs
+++ b/crates/ffi/src/server_rotation_tests.rs
@@ -22,18 +22,18 @@ use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
 use crate::{CredentialScope, ErrorKind, HaloCore, MemberRole, Position, TrustProblem};
 
 /// Ada's vault with rotations switched on.
-fn rotating_trio() -> Trio {
+pub(crate) fn rotating_trio() -> Trio {
     let t = trio();
     t.ada.follow().pause_rotations(false);
     t
 }
 
-fn vault_of(t: &Trio) -> Uuid {
+pub(crate) fn vault_of(t: &Trio) -> Uuid {
     t.ada_core.header_vault_id().unwrap()
 }
 
 /// Every record the server holds for the vault, as ada pulls them.
-fn server_records(t: &Trio) -> Vec<RecordOut> {
+pub(crate) fn server_records(t: &Trio) -> Vec<RecordOut> {
     let vault = vault_of(t);
     t.ada
         .call(|api, access| async move { api.changes(&access, vault, 0, 500).await })
@@ -41,12 +41,12 @@ fn server_records(t: &Trio) -> Vec<RecordOut> {
         .records
 }
 
-fn key_id_on_server(t: &Trio) -> u32 {
+pub(crate) fn key_id_on_server(t: &Trio) -> u32 {
     t.ada.vault_summary(vault_of(t)).unwrap().grant.key_id
 }
 
 /// How many of the server's live non-overlay records `keys` can open.
-fn readable_with(keys: &VaultKeys, records: &[RecordOut]) -> usize {
+pub(crate) fn readable_with(keys: &VaultKeys, records: &[RecordOut]) -> usize {
     let repo = Repository::with_keys(Store::open_in_memory().unwrap(), keys.clone(), true);
     records
         .iter()
@@ -65,7 +65,7 @@ fn readable_with(keys: &VaultKeys, records: &[RecordOut]) -> usize {
         .count()
 }
 
-fn live_records(records: &[RecordOut]) -> usize {
+pub(crate) fn live_records(records: &[RecordOut]) -> usize {
     records
         .iter()
         .filter(|r| !r.deleted && r.rtype != "overlay")
@@ -73,7 +73,7 @@ fn live_records(records: &[RecordOut]) -> usize {
 }
 
 /// What a member held before a rotation: their keys and the key of each credential.
-fn keys_held(core: &HaloCore, credentials: &[&String]) -> VaultKeys {
+pub(crate) fn keys_held(core: &HaloCore, credentials: &[&String]) -> VaultKeys {
     let ids: Vec<Uuid> = credentials
         .iter()
         .map(|id| Uuid::parse_str(id).unwrap())
@@ -84,7 +84,7 @@ fn keys_held(core: &HaloCore, credentials: &[&String]) -> VaultKeys {
     core.server_keys().unwrap().with_cks(cks)
 }
 
-fn wait_rotated(t: &Trio, key_id: u32) {
+pub(crate) fn wait_rotated(t: &Trio, key_id: u32) {
     eventually("the rotation ended", || {
         key_id_on_server(t) == key_id
             && !t.info().rotation_due
@@ -101,12 +101,12 @@ fn log_kinds(core: &HaloCore) -> Vec<&'static str> {
         .collect()
 }
 
-fn folder(core: &HaloCore, name: &str) -> String {
+pub(crate) fn folder(core: &HaloCore, name: &str) -> String {
     core.create_folder(None, name.into(), Position::End)
         .unwrap()
 }
 
-fn node_name(core: &HaloCore, id: &str) -> Option<String> {
+pub(crate) fn node_name(core: &HaloCore, id: &str) -> Option<String> {
     core.node(id.to_owned()).ok().map(|n| n.name)
 }
 
diff --git a/crates/ffi/src/server_trust_tests.rs b/crates/ffi/src/server_trust_tests.rs
index 25d33a77add723ee1322880964fb84cb56df6fe5..9934d48c304eced746e27825bc7a7420cfa2532c 100644
--- a/crates/ffi/src/server_trust_tests.rs
+++ b/crates/ffi/src/server_trust_tests.rs
@@ -718,7 +718,7 @@ fn a_locked_moved_vault_is_reframed_at_its_next_unlock() {
 
 /// The next log entry of `vault`, an `add` of an unknown viewer signed by `me`
 /// (the server's store doesn't check signatures; the device does).
-fn signed_add(
+pub(crate) fn signed_add(
     me: &halo_core_vault::UserKeyPair,
     signer: Uuid,
     log: &[halo_vault_log::LogEntry],
diff --git a/crates/ffi/src/shared_e2e.rs b/crates/ffi/src/shared_e2e.rs
new file mode 100644
index 0000000000000000000000000000000000000000..28bcf6e0c9a75fe5cae3622b9cd7504045f56f08
--- /dev/null
+++ b/crates/ffi/src/shared_e2e.rs
@@ -0,0 +1,207 @@
+//! The shared-vault story end to end, as the app lives it: three people
+//! (ada the Manager, bob an Editor limited to one credential, cy a Viewer
+//! with no credentials) and one extra device, all through the public FFI
+//! objects against the in-process server, with rotations running by
+//! themselves (shared-vault spec §2, §6, §9).
+
+use crate::server_access_tests::{form, pushed, rdp_host, saved, sign_in_user, wait_for_node};
+use crate::server_members_tests::{add_credential, credential_names, kind, selected};
+use crate::server_rotation_tests::{
+    folder, key_id_on_server, live_records, node_name, readable_with, rotating_trio,
+    server_records, wait_rotated,
+};
+use crate::server_testing::{eventually, Device};
+use crate::{
+    CredentialScope, CredentialUpdate, ErrorKind, HaloCore, KeyTrust, MemberRole, VaultState,
+};
+
+fn username_of(core: &HaloCore, credential: &str) -> String {
+    core.credentials()
+        .unwrap()
+        .into_iter()
+        .find(|c| c.id == credential)
+        .map(|c| c.username)
+        .unwrap_or_default()
+}
+
+fn rename_credential(core: &HaloCore, id: &str, username: &str) {
+    core.update_credential(
+        id.to_owned(),
+        CredentialUpdate {
+            name: None,
+            username: Some(username.into()),
+            domain: None,
+            clear_domain: false,
+            secret: None,
+            kind: None,
+        },
+    )
+    .unwrap();
+}
+
+#[test]
+fn three_people_share_a_vault_and_a_removal_rotates_it() {
+    let t = rotating_trio();
+
+    // Ada's vault: a folder, two computers, and a sign-in for the first.
+    let prod = folder(&t.ada_core, "Prod");
+    let (web, web_ep) = rdp_host(&t.ada_core, Some(prod.clone()), "web01");
+    let (db, _) = rdp_host(&t.ada_core, Some(prod.clone()), "db01");
+    t.ada_core
+        .set_credential(
+            crate::Target::Node { id: web.clone() },
+            crate::CredChoice::Saved { id: t.root.clone() },
+        )
+        .unwrap();
+    pushed(&t.ada_core);
+
+    // She looks bob and cy up (that pins their keys, with a warning until
+    // she compares fingerprints), then adds them.
+    let found = t.m.search_users("b".into()).unwrap();
+    assert_eq!(found.len(), 1);
+    assert_eq!(found[0].username, "bob");
+    assert_eq!(found[0].trust, KeyTrust::New);
+    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root]))
+        .unwrap();
+    t.add(&t.cy, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    assert_eq!(t.info().members.len(), 3);
+
+    // Each signs in, attaches, and sees what their scope allows: bob the one
+    // credential, cy none; both the whole tree.
+    let (bob_entry, bob) = t.attach(&t.bob, &t.d_bob, &["root login"]);
+    let (cy_entry, cy) = t.attach(&t.cy, &t.d_cy, &[]);
+    for core in [&bob, &cy] {
+        wait_for_node(core, &web);
+        wait_for_node(core, &db);
+        assert_eq!(core.state(), VaultState::Unlocked);
+    }
+    let bob_access = bob.access().unwrap();
+    assert_eq!(bob_access.role, MemberRole::Editor);
+    assert!(bob_access.can_edit && !bob_access.can_create_credentials);
+    let cy_access = cy.access().unwrap();
+    assert_eq!(cy_access.role, MemberRole::Viewer);
+    assert!(!cy_access.can_edit && !cy_access.can_create_credentials);
+    assert_eq!(sign_in_user(&bob, &web, web_ep).as_deref(), Some("root"));
+    assert_eq!(sign_in_user(&cy, &web, web_ep), None);
+
+    // Ada's second device joins now and goes offline before the removal.
+    let phone = Device::new("Ada's iPhone");
+    let signed = t.h.sign_in_as(&t.h.user, &phone);
+    let (token, ada2) = (signed.refresh_token, signed.account);
+    ada2.unlock_key_pair("pw".into()).unwrap();
+    let phone_entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
+    let phone_core = phone.registry.core(phone_entry.id).unwrap();
+    eventually("the phone has everything", || {
+        credential_names(&phone_core) == ["db login", "root login"]
+    });
+    let private = ada2.keys_copy().unwrap().private_bytes().to_vec();
+    ada2.sign_out_locally_for_tests();
+
+    // Cy can't use the shared sign-in but saves one of their own, which only
+    // cy ever sees.
+    cy.save_for_me(web.clone(), form("cy-saved")).unwrap();
+    assert_eq!(sign_in_user(&cy, &web, web_ep).as_deref(), Some("cy-saved"));
+    pushed(&cy);
+    assert_eq!(saved(&cy), [("web01".to_owned(), "cy-saved".to_owned())]);
+    assert!(saved(&bob).is_empty());
+    assert!(saved(&t.ada_core).is_empty());
+    assert_eq!(sign_in_user(&bob, &web, web_ep).as_deref(), Some("root"));
+
+    // Bob edits the credential he was given; ada sees it. The other one is
+    // not his to touch.
+    rename_credential(&bob, &t.root, "administrator");
+    pushed(&bob);
+    eventually("ada sees bob's edit", || {
+        username_of(&t.ada_core, &t.root) == "administrator"
+    });
+    assert_eq!(
+        kind(bob.update_credential(
+            t.db.clone(),
+            CredentialUpdate {
+                name: Some("mine".into()),
+                username: None,
+                domain: None,
+                clear_domain: false,
+                secret: None,
+                kind: None,
+            },
+        )),
+        ErrorKind::NotFound
+    );
+
+    // Ada removes cy. The vault is rotated by itself, from the one device
+    // that is online; cy's device is told and everything is under key 2.
+    let before = live_records(&server_records(&t));
+    let cy_keys_before = cy.server_keys().unwrap();
+    let bob_pk = bob.server_keys().unwrap().pk.unwrap();
+    t.m.remove(t.cy.user_id().to_string()).unwrap();
+    wait_rotated(&t, 2);
+    assert_eq!(key_id_on_server(&t), 2);
+    eventually("cy's vault is gone", || {
+        t.d_cy.listener.gone.lock().unwrap().contains(&cy_entry.id)
+    });
+    assert_eq!(t.cy.vault_status(cy_entry.id), None);
+    assert_eq!(t.info().members.len(), 2);
+    let after = server_records(&t);
+    assert_eq!(live_records(&after), before);
+    assert_eq!(readable_with(&cy_keys_before, &after), 0);
+    let progress = t.d_ada.listener.progress.lock().unwrap().clone();
+    assert_eq!(progress.last().unwrap().1, progress.last().unwrap().2);
+    assert!(t.d_ada.listener.trust.lock().unwrap().is_empty());
+
+    // Bob follows the rekey without doing anything, and keeps working under
+    // the new key: his edit and a computer ada adds both cross.
+    eventually("bob holds key 2", || bob.server_key_id() == Some(2));
+    eventually("bob was told", || {
+        t.d_bob
+            .listener
+            .members_changed
+            .lock()
+            .unwrap()
+            .contains(&bob_entry.id)
+    });
+    assert_eq!(credential_names(&bob), ["root login"]);
+    rename_credential(&bob, &t.root, "admin2");
+    let (cache, _) = rdp_host(&bob, Some(prod.clone()), "cache01");
+    pushed(&bob);
+    eventually("ada gets bob's new work under key 2", || {
+        username_of(&t.ada_core, &t.root) == "admin2" && node_name(&t.ada_core, &cache).is_some()
+    });
+    let (queue, _) = rdp_host(&t.ada_core, Some(prod), "queue01");
+    eventually("bob gets ada's computer", || {
+        node_name(&bob, &queue).is_some()
+    });
+    assert_eq!(bob.status().unwrap().unreadable, 0);
+    assert!(t.d_bob.listener.trust.lock().unwrap().is_empty());
+    // The Personal Key is derived, so a rotation leaves it as it was and a
+    // saved sign-in made after it is sealed under the same key.
+    assert_eq!(
+        bob.server_keys().unwrap().pk.unwrap().as_bytes(),
+        bob_pk.as_bytes()
+    );
+    bob.save_for_me(web.clone(), form("bob-saved")).unwrap();
+    assert_eq!(saved(&bob), [("web01".to_owned(), "bob-saved".to_owned())]);
+    add_credential(&t.ada_core, "after");
+    // Bob still has just his one credential: the new one is ada's alone.
+    assert_eq!(credential_names(&bob), ["root login"]);
+
+    // The offline phone comes back, follows the rotation and catches up.
+    ada2.resume(token, Some(private)).unwrap();
+    eventually("the phone holds key 2", || {
+        phone_core.server_key_id() == Some(2)
+    });
+    eventually("the phone caught up", || {
+        node_name(&phone_core, &queue).is_some()
+            && username_of(&phone_core, &t.root) == "admin2"
+            && credential_names(&phone_core) == ["after", "db login", "root login"]
+    });
+    assert_eq!(phone_core.status().unwrap().unreadable, 0);
+    assert!(phone.listener.trust.lock().unwrap().is_empty());
+    // Two devices of one person hold the same derived Personal Key.
+    assert_eq!(
+        phone_core.server_keys().unwrap().pk.unwrap().as_bytes(),
+        t.ada_core.server_keys().unwrap().pk.unwrap().as_bytes()
+    );
+    assert_eq!(key_id_on_server(&t), 2);
+}
diff --git a/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt b/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
new file mode 100644
index 0000000000000000000000000000000000000000..bed872e3ec3b62f329a674034d638e270fd12424
--- /dev/null
+++ b/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
@@ -0,0 +1,185 @@
+# Swift API added by the shared-vault client FFI (slice 3, plan P3, tasks 3-6), on the final slice 2 API
+#   (see 2026-11-08-halo-ffi-server-swift-api.txt for everything before).
+# Generated: `cargo build --locked -p halo-ffi --lib` (debug host build), then
+#   `cargo run --locked -p halo-ffi --bin uniffi-bindgen -- generate --library target/debug/libhalo_ffi.dylib
+#   --language swift --out-dir <dir>` (the command scripts/build-xcframework.sh runs, on the release build),
+#   then grepped for the new declarations. Line numbers are those of that generated halo_ffi.swift (14357 lines).
+#
+# THE APP DOES NOT COMPILE until app/Halo/Core/ServerStore.swift `ServerBridge` (a ServerAccountListener) gets the
+# FOUR new REQUIRED listener methods: membersChanged, rotationProgress, vaultTrustProblem, recordForbidden
+# (the protocol has no default implementations). Switches over ErrorKind need the five new cases.
+#
+# Not generated Swift: semantics the app relies on.
+# Threads and blocking
+# - Every VaultMembers call except myFingerprint() / markVerified / verifyQr (and searchUsers, which still asks the
+#   server) blocks on the network: it fetches and verifies the vault's member log first. Call them from background
+#   tasks, never the main thread. myFingerprint, markVerified and verifyQr are local and cheap; HaloCore.access(),
+#   savedSignIns() and deleteSavedSignIn() are local too (HaloCore calls take the vault's lock briefly).
+# - HaloCore.saveForMe is local and works offline: the member's Personal Key is derived on the device from the
+#   unlocked key pair (HKDF of the X25519 secret with the vault and user ids) when the vault opens, never
+#   fetched from or stored on the server.
+# - Changing a member can run a key rotation. add/change that leaves the derived key (§6.3, an older vault) run it
+#   on the calling thread before posting and can take a while on a big vault (progress is reported). Narrowing a
+#   scope and remove() rotate in the background after they return. Callers must not call add or change on the
+#   main thread: §6.3 rotates on the caller's thread, so the call can take a while (the narrowing and removal
+#   rotations run on Halo's own thread and never block the caller).
+# - ServerAccountListener callbacks arrive on Halo's sync thread (or a short-lived follow/rotation thread of Halo's)
+#   with no lock held. Don't call blocking ServerAccount / VaultMembers / HaloCore methods inside a callback
+#   (blocking ServerAccount calls fail with kind .unexpected); hop to a Task first. Callbacks for one vault are not
+#   ordered against callbacks of another.
+# Shared vaults (members)
+# - ServerAccount.vaultMembers(entryId:) -> VaultMembers needs the account's key pair unlocked (.locked otherwise)
+#   and a server vault entry. Every call but the local ones needs the vault unlocked.
+# - Roles: Viewer reads; Editor reads and edits what the scope allows; Manager manages members and always has
+#   scope All. Scope: .all, .none (computers only, no credentials), .selected(credentialIds:) (those credentials only).
+# - add(userId:role:scope:) wants the person looked up first with searchUsers (that pins their keys on this device);
+#   an unknown user id is .invalid. Show the pin state before adding (KeyTrust.new: "compare fingerprints").
+#   Adding does NOT require the pin to be .verified (trust on first use): .new and .verified are both added, and
+#   only .keyChanged refuses. Comparing fingerprints is up to the person, so the app should encourage it for
+#   anyone who will read credentials, but must not block the add on it.
+# - trust (KeyTrust): .new (pinned on first sight, not compared), .verified (compared by QR/digits via
+#   markVerified or a matching verifyQr), .keyChanged (the server now serves other keys than the ones pinned: show a
+#   red warning; add/change/markVerified refuse with .keyChanged until the person is removed).
+# - FingerprintInfo.digits is six groups of five digits for reading out; qrPayload ("halo-fp:<user id>:<hex>") is
+#   what a QR code carries. verifyQr returns true (and marks the person verified) when the scan matches the key
+#   pinned for that user, false when it doesn't match or the user has no unchanged pin; .invalid if the text isn't a
+#   Halo fingerprint code.
+# - MembersInfo.rotationDue: the server wants a rotation (someone was removed or narrowed); rotating: this device
+#   is rotating now. MemberInfo.departed: removed by an administrator on the server and still to be signed out by
+#   a Manager's device; isMe marks the current user.
+# - credentials() / credentialSharing(credentialId:) / setCredentialSharing(credentialId:userIds:) are the
+#   "Share this credential" screen: sharing posts one change entry per member affected; un-sharing is a narrowing
+#   (rotation follows). Members with scope All are never listed or changed.
+# - leave() signs your own removal; afterwards the server reports vaultGone for this device (offer export, then
+#   registry.remove). The only Manager can't leave (.lastManager).
+# Access and Save for me
+# - HaloCore.access() -> VaultAccess? is nil for a vault that isn't a shared server vault (full access). Otherwise
+#   canEdit / canCreateCredentials drive the UI (a Viewer can't edit; only a member with credential scope .all can
+#   create credentials). It answers offline from the cached log. Calls that the role forbids are still refused by
+#   Rust: creating a credential without the credential key throws .notAllowed.
+# - saveForMe(hostId:credential:) keeps a sign-in only this member can read for one computer (an "overlay"
+#   sealed under the member's Personal Key, which every device of the member derives itself). Connecting
+#   resolves in this order: the computer's own or inherited credential if readable, else the saved sign-in for
+#   that computer, else the usual prompt. It replaces an earlier one for the computer. savedSignIns() lists them; deleteSavedSignIn(hostId:)
+#   forgets one (nothing saved is not an error). Overlays sync like records and are invisible to other members.
+#   Errors: .invalid (not a server vault), .notFound (unknown computer), .notAllowed.
+# Listener order and meaning (ServerAccountListener, the four new REQUIRED methods)
+# - membersChanged(entryId:): reload VaultMembers.list() and HaloCore.access(). It fires after a verified refetch
+#   of the log and grant on every member's device (a member list event or a rekey; a rekey sends both events, so it may
+#   fire more than once), and on the Manager's device when its own rotation ends.
+# - rotationProgress(entryId:done:total:): only on the device that is rotating (a Manager's). Starts at (0, total)
+#   (total counts the live records; 0 until counted), rises as batches are staged, and ends at (total, total) just
+#   before the commit. Order on that device: rotationProgress ..., then membersChanged when it ends. Other members
+#   only hear membersChanged.
+# - vaultTrustProblem(entryId:problem:): a check failed while following the vault live (the vault is NOT closed:
+#   it keeps the keys it had verified and keeps waiting for keys it can trust). Show a blocking notice, and do not
+#   offer to continue until the person has dealt with it. TrustProblem:
+#     .keyChanged(username:) "<name>'s key changed" (a member who signed the log, or one the Manager would seal
+#       to, has other keys than the pinned ones),
+#     .logMismatch "the server's member list was rolled back, forked or is not validly signed",
+#     .keysMismatch "the keys the server holds for you don't match the signed member list".
+#   It is not repeated until the next event; opening the vault later throws the same case as an error
+#   (below), so the notice must also be reachable from the error path.
+#   Two more causes of these notices: .keysMismatch also when the server's records name a key generation the
+#   signed member list never reached (the vault does not stay paused: sync goes on with the keys it has, and the
+#   records it can't open stay aside), and .logMismatch on a Manager's device when the server claims that
+#   Manager was cut off by an administrator while the signed list still has them as a member (their own removal
+#   is never signed on the server's word; membersChanged fires when it names someone else, whose removal a
+#   Manager's device does sign).
+# - recordForbidden(entryId:recordId:): the server refused a change the member made to a record (their role or
+#   scope doesn't allow it). The local copy was already put back to the server's (or dropped) and sync repulls:
+#   reload lists and say "You no longer have permission to edit this" (the slice 2 error table).
+# - Existing: vaultGone(entryId:) also fires for a removed member and for the member who left.
+# Errors (HaloError kinds), by call
+# - Opening a server vault (unlockVault, attachVault, and every VaultMembers call, which verifies first):
+#   .keyChanged (message names the person), .memberLogMismatch (rollback / fork / forged or non-Manager entry),
+#   .keysMismatch (keys that don't match the signed commitments), plus the slice 2 errors. These three REFUSE the
+#   vault: it stays locked (attach: not added); show the blocking notice. They never succeed on a retry unless the
+#   server's data changes. Offline, the cached grant and log are used, and are checked the same way.
+# - attachVault of an older vault (one with no member list yet) is refused with a retryable .invalid ("Open this
+#   vault once on a device that already has it, then try again."): only a device that already has the vault can
+#   check the server's key against it, and that device's owner opens it once to start the member list.
+# - add / change: .notAllowed (not a Manager), .keyChanged, .lastManager (demoting the only Manager),
+#   .invalid (unknown user, a rotation still needed, a rotation already running), .serverUnreachable.
+#   A concurrent change by another Manager (log conflict) is retried once by Rust, then thrown as .unexpected
+#   (retryable) - tell the person to try again.
+# - remove: .notAllowed, .lastManager. leave: .lastManager. markVerified: .keyChanged, .notFound (no pin).
+# - HaloCore credential / member edits: creating a credential without the credential key is .notAllowed.
+# - searchUsers: .keyChanged is not thrown; a changed key shows as KeyTrust.keyChanged on the candidate.
+# What the app must show
+# - A members screen with role, scope, trust (and the fingerprint / QR for comparing) per person; the Manager's
+#   add (search first), change and remove, with "this will rotate the vault's keys" on a narrowing or removal and a
+#   progress bar from rotationProgress; a leave button; a per-credential "share with" picker.
+# - The blocking notices for the three TrustProblem cases, and the same text when opening throws the matching
+#   ErrorKind. A removed person's device gets vaultGone.
+# - VaultAccess in the editors (hide edit / create-credential for Viewers; credential creation for non-.all scopes),
+#   the saved-sign-in list ("Saved for me", delete), and recordForbidden's "no longer have permission" notice.
+# - Keys: a Manager's removal rotates by itself in the background while the app has the vault unlocked; a member
+#   whose device was offline for a rotation catches up on its own at the next connection (no UI beyond status).
+# ErrorKind (enum, changed: the last five cases are new):
+9456: public enum ErrorKind: Equatable, Hashable {
+9516:     case noKeyPair                 (last slice 2 case)
+9522:     case keyChanged
+9528:     case memberLogMismatch
+9533:     case keysMismatch
+9538:     case lastManager
+9543:     case notAllowed
+#
+# ServerAccountListener (foreign protocol; implement in Swift; four new REQUIRED methods):
+3044: public protocol ServerAccountListener: AnyObject, Sendable {
+3073:     func membersChanged(entryId: String)
+3080:     func rotationProgress(entryId: String, done: UInt32, total: UInt32)
+3087:     func vaultTrustProblem(entryId: String, problem: TrustProblem)
+3096:     func recordForbidden(entryId: String, recordId: String)
+# (ServerAccountListenerImpl, the Rust-side proxy class, gains the same four at 3213, 3227, 3243, 3260.)
+#
+# ServerAccount addition:
+2553:     func vaultMembers(entryId: String) throws  -> VaultMembers
+2914: open func vaultMembers(entryId: String)throws  -> VaultMembers  {
+#
+# HaloCore additions (existing class):
+1379:     func access()  -> VaultAccess?
+1385:     func deleteSavedSignIn(hostId: String) throws
+1398:     func saveForMe(hostId: String, credential: CredentialInput) throws
+1404:     func savedSignIns() throws  -> [SavedSignIn]
+2038: open func access() -> VaultAccess?
+2051: open func deleteSavedSignIn(hostId: String)throws
+2071: open func saveForMe(hostId: String, credential: CredentialInput)throws
+2085: open func savedSignIns()throws  -> [SavedSignIn]
+#
+# VaultMembers (new object; protocol then class):
+4674: public protocol VaultMembersProtocol: AnyObject, Sendable {
+    func add(userId: String, role: MemberRole, scope: CredentialScope) throws
+    func change(userId: String, role: MemberRole, scope: CredentialScope) throws
+    func credentialSharing(credentialId: String) throws  -> [String]
+    func credentials() throws  -> [CredentialChoice]
+    func leave() throws
+    func list() throws  -> MembersInfo
+    func markVerified(userId: String) throws
+    func myFingerprint()  -> FingerprintInfo
+    func remove(userId: String) throws
+    func searchUsers(query: String) throws  -> [UserCandidate]
+    func setCredentialSharing(credentialId: String, userIds: [String]) throws
+    func verifyQr(payload: String) throws  -> Bool
+4759: open class VaultMembers: VaultMembersProtocol, @unchecked Sendable {
+#
+# Records:
+5873: public struct CredentialChoice: Equatable, Hashable { id: String; name: String }
+6285: public struct FingerprintInfo: Equatable, Hashable { digits: String; qrPayload: String }
+6930: public struct MemberInfo: Equatable, Hashable {
+          userId: String; username: String; role: MemberRole; scope: CredentialScope; trust: KeyTrust;
+          fingerprint: FingerprintInfo; isMe: Bool; departed: Bool }
+7014: public struct MembersInfo: Equatable, Hashable {
+          members: [MemberInfo]; myRole: MemberRole; rotationDue: Bool; rotating: Bool }
+7606: public struct SavedSignIn: Equatable, Hashable { hostId: String; hostName: String; username: String }
+8520: public struct UserCandidate: Equatable, Hashable { userId: String; username: String; trust: KeyTrust;
+          fingerprint: FingerprintInfo }
+8586: public struct VaultAccess: Equatable, Hashable { role: MemberRole; scope: CredentialScope; canEdit: Bool;
+          canCreateCredentials: Bool }
+#
+# Enums:
+9377: public enum CredentialScope: Equatable, Hashable { case all; case none; case selected(credentialIds: [String]) }
+10629: public enum KeyTrust: Equatable, Hashable { case new; case verified; case keyChanged }
+10711: public enum MemberRole: Equatable, Hashable { case viewer; case editor; case manager }
+12517: public enum TrustProblem: Equatable, Hashable { case keyChanged(username: String); case logMismatch;
+          case keysMismatch }
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/ffi/src/lib.rs crates/ffi/src/server_access_tests.rs crates/ffi/src/server_lying_tests.rs crates/ffi/src/server_rotation_tests.rs crates/ffi/src/server_trust_tests.rs crates/ffi/src/shared_e2e.rs docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
git commit -m "$(cat <<'MSG'
test(ffi): add shared-vault scenarios, a lying server, and the Swift API record

- shared_e2e: ada (Manager), bob (Editor, Selected) and cy (Viewer, None)
  through the public FFI objects: search and add, attach, what each scope
  sees, Save for me, a Selected-credential edit, removal and rotation, bob
  following the rekey, and an offline device catching up.
- server_lying_tests: a `Liar` that rewrites the in-process server's SQLite
  store (and pokes the real stream hub); the client must refuse a swapped
  VK in a grant while following live, an add signed by a non-Manager or
  with a forged key, a dropped remove, and replaced public keys in /users
  and in the log, with the right ErrorKind and TrustProblem. No production
  code changes; earlier tests' helpers are made pub(crate) for reuse.
- docs: the Swift API record for slice 3 (declarations, semantics, listener
  order, errors, the ServerBridge methods P4 must add).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```
