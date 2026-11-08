# Halo Multiple Vaults — Plan I1: Rust core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Everything in Rust for several vaults side by side:
- per-credential keys in every vault: a Credentials-All Key (CAK) derived from the Vault Key, one Credential Key (CK) per credential, the keyed credential format, and migration of existing credentials on unlock;
- the synced `vault_settings` record holding the vault's name;
- one shared session runtime instead of one per vault;
- the `VaultRegistry`: `vaults.json`, one `HaloCore` per vault folder, the upgrade move of an existing install, Local and iCloud entries, and adding vaults from backups;
- copy and move of folders and computers between vaults, with credentials, inherited values and trust records carried along;
- the Swift API record for Plan I2.

Plan I2 builds the SwiftUI side: `AppStore` / `VaultStore`, one Face ID prompt for every vault, sidebar sections, the add / remove / restore flows, and the copy and move UI.

**Architecture:**
- **`core-vault`:** `derive_cak(vk, vault_id)` is HKDF-SHA256 over the VK, salted with the vault id. `wrap_credential_key` / `unwrap_credential_key` seal a CK under the CAK with the credential id and `cak_key_id` bound in.
- **`core-store`:** a keyed credential row is `cak_key_id ‖ wrapped CK ‖ envelope under the CK` at schema 6. `Repository::with_cak` turns it on; `payload()` reads both formats, so merge, reseal and load work across them. `migrate_credentials` re-seals old rows without touching clocks or content. `vault_settings` is a fixed-id record merged field by field.
- **`session`:** a process-wide 2-thread runtime; each `SessionManager` keeps its own network channel and a shutdown channel, and `close_all` ends its sessions.
- **`ffi`:** `HaloCore` attaches the CAK wherever it builds a repository and migrates after unlock (after the first iCloud fetch when one is pending). `VaultRegistry` owns `vaults.json` and the per-vault folders. `transfer.rs` copies between two unlocked cores in one target transaction.

**Tech Stack:** Rust 1.94+ (1.99 locally); rusqlite; chacha20poly1305 via `core-vault`; hkdf 0.12 with sha2 0.10; tokio; UniFFI 0.32.

**Spec:** `docs/superpowers/specs/2026-11-07-halo-multiple-vaults-design.md` (§2, §3, §5, §6, §7), under `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md` §4.

**Builds on:** `b44b137` (`main` at `e3953a3` plus the two vault specs).

**Provenance:** Every diff in this plan was written and run before the plan, in a throwaway checkout of `b44b137`, one task at a time, with the gate after each task. An independent review of the whole change found no critical issues; its six fixes were folded into the tasks they belong to, and the gate was then re-run on every task's commit:
- `cargo test --workspace` totals after each task: 979, 990, 1000, 1002, 1019, 1032 and 1032 (961 before), and 1039 after the review fixes;
- the diffs were then extracted from this document and applied onto a fresh checkout of `b44b137`, one commit per task, giving a tree identical to the draft.

Not run while planning: `scripts/build-xcframework.sh` (Plan I2 builds it once), and anything on a real device.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`; `scripts/check-rust-policy.py` must pass.
- **Per-task gate (Rust):** after every task, these must pass:
  - `cargo build --workspace` (this also updates `Cargo.lock` when a task adds dependencies; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `python3 scripts/check-rust-policy.py`
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing.
- **Network:** Task 1 adds `hkdf` 0.12 from crates.io; the first build fetches it.
- **Secrets:** CAKs and CKs are `VaultKey`s (zeroized on drop); decrypted plaintext stays in `Zeroizing`. Never log keys, credentials or decrypted payloads; quarantine reasons never embed plaintext.
- **Data safety:** the upgrade move never deletes a vault. Only a root store with no vault header (installed but never set up) is removed.
- **Older builds:** schema 6 rows (keyed credentials, `vault_settings`) are "newer schema" to builds that read 5, which leave them untouched. That is intended; the release notes must say every device needs updating.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

Plan I2's last task records each of these in the spec:
- **No `keyring` record.** The first CAK (`cak_key_id` 1) is derived from the VK and the vault id, so devices migrating at the same time always agree on it and never upload credentials the other can't read. A random CAK stored in a keyring record arrives with rotation in the shared-vaults slice, which must rotate to it before a member with credential scope None or Selected joins (Task 1).
- **Keyed credentials are framed inside the row's envelope bytes** (`cak_key_id u32 LE ‖ wrapped CK length u16 LE ‖ wrapped CK ‖ inner envelope`) at schema 6, and the CK is kept across edits (Task 2).
- **Rows whose credential key is unavailable** (no CAK, unknown `cak_key_id`) count as unreadable: never quarantined, kept untouched by merge and reseal (Tasks 2, 3).
- **`vault_settings` has the fixed id `…0002`**, next to the header's `…0001`, and is stamped at schema 6 (Task 3).
- **Dropping a `SessionManager` ends its sessions** through its shutdown channel; `remove` calls `close_all`; a plain `lock` still leaves sessions alone, as today (Tasks 4, 5).
- **Registry entry ids** equal the header's `vault_id` for new Local vaults (the core is told the id before `create_vault`), but not for iCloud joins or "Keep Both" restores, where the header comes from elsewhere. Clash checks compare header ids (Task 5).
- **A backup clash is a result, not an error:** `add_from_backup` returns `BackupAdd::AlreadyRegistered { existing_id }`, so Swift's exhaustive `HaloError` switches don't change (Task 5).
- **A damaged or unopenable legacy store is moved, never deleted,** under a single deterministic id (the one existing `vaults/<uuid>/` folder, else `LEGACY_VAULT_ID`) and registered as Local "Halo"; `core(id)` then reports the error so the app can show "Can't open" (Task 5).
- **`move_nodes` returns `MoveOutcome { new_ids, source_trashed }`.** If the copy committed but the originals couldn't be trashed, the copy stands and the app says so, so a retry can't duplicate it (Task 6).
- **A copied node whose saved credential is missing in the source** gets `CredRef::Prompt` (Task 6).
- **Inherited values are pinned generically:** any inherited value that came from a folder outside the selection, or would differ under the new parent (ports, protocol settings, credentials), is written onto the copied top-level node (Task 6).

---

### Task 1: `core-vault` — derive the CAK and wrap credential keys

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/core-vault/Cargo.toml`
- Create: `crates/core-vault/src/credential_key.rs`
- Modify: `crates/core-vault/src/lib.rs`

**Interfaces:**
- Produces: `CAK_DERIVED_KEY_ID: u32 = 1`; `derive_cak(vk: &VaultKey, vault_id: Uuid) -> VaultKey`; `wrap_credential_key(cak, cak_key_id, credential_id, ck) -> Result<Vec<u8>, VaultError>`; `unwrap_credential_key(cak, cak_key_id, credential_id, wrapped) -> Result<VaultKey, VaultError>`.

Tests: derivation is deterministic and separates vault ids and keys; wrap round-trips with no CK bytes visible; a wrong credential id, CAK, `cak_key_id` or truncated input fails.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 244dd57..fc9468b 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1122,7 +1122,7 @@ dependencies = [
  "digest 0.11.3",
  "ff",
  "group",
- "hkdf",
+ "hkdf 0.13.0",
  "hybrid-array",
  "pem-rfc7468 1.0.0",
  "pkcs8 0.11.0",
@@ -1515,6 +1515,7 @@ dependencies = [
  "argon2 0.5.3",
  "chacha20poly1305",
  "data-encoding",
+ "hkdf 0.12.4",
  "rand 0.8.8",
  "serde",
  "serde_json",
@@ -1847,6 +1848,15 @@ version = "1.1.0"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "e712f64ec3850b98572bffac52e2c6f282b29fe6c5fa6d42334b30be438d95c1"
 
+[[package]]
+name = "hkdf"
+version = "0.12.4"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "7b5f8eb2ad728638ea2c7d47a21db23b7b58a72ed6a38256b8a1849f15fbbdf7"
+dependencies = [
+ "hmac 0.12.1",
+]
+
 [[package]]
 name = "hkdf"
 version = "0.13.0"
diff --git a/Cargo.toml b/Cargo.toml
index 396cb66..858addd 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -61,6 +61,7 @@ rand = "0.8"
 data-encoding = "2"
 unicode-normalization = "0.1"
 sha2 = "0.10"
+hkdf = "0.12"
 rusqlite = { version = "0.32", features = ["bundled", "backup", "uuid"] }
 proptest = "1"
 tempfile = "3"
diff --git a/crates/core-vault/Cargo.toml b/crates/core-vault/Cargo.toml
index 7d3e902..9ba05c3 100644
--- a/crates/core-vault/Cargo.toml
+++ b/crates/core-vault/Cargo.toml
@@ -17,6 +17,7 @@ rand.workspace = true
 data-encoding.workspace = true
 unicode-normalization.workspace = true
 sha2.workspace = true
+hkdf.workspace = true
 
 [features]
 # Exposes KdfParams::INSECURE_FOR_TESTS to dependent crates' tests. Never enable in app builds.
diff --git a/crates/core-vault/src/credential_key.rs b/crates/core-vault/src/credential_key.rs
new file mode 100644
index 0000000..d62f858
--- /dev/null
+++ b/crates/core-vault/src/credential_key.rs
@@ -0,0 +1,106 @@
+//! Credentials-All Key (CAK) derivation and per-credential key wrapping.
+//!
+//! Each keyed credential is sealed under its own random Credential Key (CK).
+//! The CK is stored next to the ciphertext, wrapped under the CAK. For now the
+//! CAK (`cak_key_id` = [`CAK_DERIVED_KEY_ID`]) is derived from the Vault Key, so
+//! every device computes the same CAK.
+
+use hkdf::Hkdf;
+use sha2::Sha256;
+use uuid::Uuid;
+
+use crate::envelope::{open, seal, Envelope, RecordAad};
+use crate::{VaultError, VaultKey};
+
+/// `cak_key_id` of the CAK derived from the Vault Key.
+pub const CAK_DERIVED_KEY_ID: u32 = 1;
+const CAK_INFO: &[u8] = b"halo cak v1";
+const RT_CK: &str = "ck";
+
+/// Derives the CAK: HKDF-SHA256(ikm = VK, salt = vault id, info = "halo cak v1").
+pub fn derive_cak(vk: &VaultKey, vault_id: Uuid) -> VaultKey {
+    let hk = Hkdf::<Sha256>::new(Some(vault_id.as_bytes()), vk.as_bytes());
+    let mut out = VaultKey::empty();
+    // A 32-byte output is always within HKDF-SHA256's limit.
+    if hk.expand(CAK_INFO, out.as_mut_bytes()).is_err() {
+        unreachable!("32 bytes is a valid HKDF-SHA256 output length");
+    }
+    out
+}
+
+fn ck_aad(credential_id: Uuid) -> RecordAad<'static> {
+    RecordAad {
+        record_id: credential_id,
+        record_type: RT_CK,
+        schema_version: 1,
+    }
+}
+
+/// Wraps a credential's CK under the CAK, bound to the credential id and `cak_key_id`.
+pub fn wrap_credential_key(
+    cak: &VaultKey,
+    cak_key_id: u32,
+    credential_id: Uuid,
+    ck: &VaultKey,
+) -> Result<Vec<u8>, VaultError> {
+    Ok(seal(cak, cak_key_id, &ck_aad(credential_id), ck.as_bytes())?.to_bytes())
+}
+
+/// Reverses [`wrap_credential_key`].
+pub fn unwrap_credential_key(
+    cak: &VaultKey,
+    cak_key_id: u32,
+    credential_id: Uuid,
+    wrapped: &[u8],
+) -> Result<VaultKey, VaultError> {
+    let env = Envelope::from_bytes(wrapped)?;
+    let plain = open(cak, cak_key_id, &ck_aad(credential_id), &env)?;
+    VaultKey::from_slice(&plain)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn derive_is_deterministic_and_separated() {
+        let vk = VaultKey::generate();
+        let id = Uuid::new_v4();
+        assert_eq!(
+            derive_cak(&vk, id).as_bytes(),
+            derive_cak(&vk, id).as_bytes()
+        );
+        assert_ne!(
+            derive_cak(&vk, id).as_bytes(),
+            derive_cak(&vk, Uuid::new_v4()).as_bytes()
+        );
+        assert_ne!(
+            derive_cak(&vk, id).as_bytes(),
+            derive_cak(&VaultKey::generate(), id).as_bytes()
+        );
+        assert_ne!(derive_cak(&vk, id).as_bytes(), vk.as_bytes());
+    }
+
+    #[test]
+    fn wrap_round_trips_and_hides_the_key() {
+        let cak = VaultKey::generate();
+        let ck = VaultKey::generate();
+        let id = Uuid::new_v4();
+        let wrapped = wrap_credential_key(&cak, 1, id, &ck).unwrap();
+        assert!(!wrapped.windows(32).any(|w| w == ck.as_bytes()));
+        let back = unwrap_credential_key(&cak, 1, id, &wrapped).unwrap();
+        assert_eq!(back.as_bytes(), ck.as_bytes());
+    }
+
+    #[test]
+    fn unwrap_fails_for_wrong_context() {
+        let cak = VaultKey::generate();
+        let ck = VaultKey::generate();
+        let id = Uuid::new_v4();
+        let wrapped = wrap_credential_key(&cak, 1, id, &ck).unwrap();
+        assert!(unwrap_credential_key(&cak, 1, Uuid::new_v4(), &wrapped).is_err());
+        assert!(unwrap_credential_key(&VaultKey::generate(), 1, id, &wrapped).is_err());
+        assert!(unwrap_credential_key(&cak, 2, id, &wrapped).is_err());
+        assert!(unwrap_credential_key(&cak, 1, id, &wrapped[..10]).is_err());
+    }
+}
diff --git a/crates/core-vault/src/lib.rs b/crates/core-vault/src/lib.rs
index 6f677f9..4ba851e 100644
--- a/crates/core-vault/src/lib.rs
+++ b/crates/core-vault/src/lib.rs
@@ -1,11 +1,15 @@
 #![forbid(unsafe_code)]
 
+mod credential_key;
 mod envelope;
 mod error;
 mod header;
 mod key;
 mod recovery;
 
+pub use credential_key::{
+    derive_cak, unwrap_credential_key, wrap_credential_key, CAK_DERIVED_KEY_ID,
+};
 pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
 pub use error::VaultError;
 pub use header::{create_vault, KdfParams, NewVault, VaultHeader, HEADER_VERSION};
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add Cargo.lock Cargo.toml crates/core-vault/Cargo.toml crates/core-vault/src/credential_key.rs crates/core-vault/src/lib.rs
git commit -m "$(cat <<'MSG'
feat(vault): derive CAK and wrap per-credential keys

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 2: `core-store` — keyed credentials, reading both formats, migration

**Files:**
- Modify: `crates/core-model/src/lib.rs`
- Modify: `crates/core-store/src/apply.rs`
- Create: `crates/core-store/src/keyed_credential.rs`
- Modify: `crates/core-store/src/lib.rs`
- Modify: `crates/core-store/src/repository.rs`
- Modify: `crates/core-vault/src/error.rs`
- Modify: `crates/ffi/src/error.rs`

**Interfaces:**
- Consumes: Task 1. Produces: `CREDENTIAL_KEYED_SCHEMA_VERSION = 6` and `SCHEMA_VERSION = 6` (core-model); `VaultError::CredentialKeyUnavailable(u32)`; `Repository::with_cak(self, VaultKey) -> Self`; `Repository::migrate_credentials(&mut self, now_ms: i64, limit: usize) -> Result<MigrateReport, RepoError>`; `MigrateReport { migrated, remaining }`.

Tests: keyed round-trip at schema 6 with no plaintext at rest; the CK is stable across edits; old rows still load; migration in batches queues to the outbox and keeps clocks; keyed rows without a CAK are unreadable, not quarantined; merging old-format local against keyed remote converges keyed; two devices with different CKs read each other's rows.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 20fca6b..cf78f90 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -14,9 +14,9 @@ pub mod trust;
 /// 2: `{"r": record, "c": clocks}` (iCloud sync). 3: a computer holding a
 /// Proxmox endpoint, which older apps can't decode. 4: an API token credential.
 /// 5: a computer holding a GL.iNet / PiKVM endpoint, or a folder with non-default
-/// PiKVM defaults. All five are read.
+/// PiKVM defaults. 6: a credential sealed under its own Credential Key. All six are read.
 /// Rows above this are kept untouched, never opened.
-pub const SCHEMA_VERSION: u32 = 5;
+pub const SCHEMA_VERSION: u32 = 6;
 
 /// The schema of every row that needs nothing newer than the sync format.
 pub const BASE_SCHEMA_VERSION: u32 = 2;
@@ -32,6 +32,10 @@ pub const API_TOKEN_SCHEMA_VERSION: u32 = 4;
 /// whose PiKVM defaults are set.
 pub const PIKVM_SCHEMA_VERSION: u32 = 5;
 
+/// The schema of a credential sealed under its own Credential Key (wrapped by the
+/// Credentials-All Key). Older apps leave such a row alone.
+pub const CREDENTIAL_KEYED_SCHEMA_VERSION: u32 = 6;
+
 pub use credential::{Credential, CredentialSecret};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
 pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 593bf80..74158f6 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -7,7 +7,7 @@ use std::collections::{BTreeMap, BTreeSet};
 
 use halo_core_model::{InsecureAck, KnownHost, PinnedCert, SCHEMA_VERSION};
 use halo_core_sync::{cycle_breaks, merge, stamp, Payload};
-use halo_core_vault::VaultKey;
+use halo_core_vault::{VaultError, VaultKey};
 use serde::de::DeserializeOwned;
 use uuid::Uuid;
 
@@ -85,6 +85,19 @@ impl Repository {
         }
         let theirs = match self.payload(&remote_row) {
             Ok(p) => p,
+            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(_))) => {
+                // Sealed under a key this device lacks: keep it untouched, as
+                // for a newer schema, rather than quarantining it.
+                if local.is_some() && dirty.is_some() {
+                    self.store_mut().quarantine(
+                        remote.id,
+                        "superseded by a copy this device can't open yet",
+                        now_ms,
+                    )?;
+                }
+                self.store_mut().put_remote(&remote_row)?;
+                return Ok(Merged::Changed);
+            }
             Err(e) => {
                 let reason = quarantine_reason(&e);
                 self.store_mut()
@@ -1118,4 +1131,95 @@ mod tests {
             .iter()
             .any(|q| q.id == newer.id));
     }
+
+    #[test]
+    fn an_old_format_dirty_credential_merges_with_a_keyed_remote_and_reseals_keyed() {
+        use crate::RTYPE_CREDENTIAL;
+        use halo_core_model::{Credential, CredentialSecret, SecretText};
+        let vk = VaultKey::generate();
+        let vid = Uuid::new_v4();
+        let cak = halo_core_vault::derive_cak(&vk, vid);
+        let mut remote_dev = device(&vk).with_cak(cak.clone());
+        let mut c = Credential {
+            id: Uuid::new_v4(),
+            name: "n".into(),
+            username: "u".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new("pw"),
+            },
+        };
+        // The local device saved the credential in the old format and has it queued.
+        let mut local = device(&vk);
+        local.save_credential(&c, 1).unwrap();
+        let mut local = Repository::new_verified(local.into_store(), vk.clone(), 1).with_cak(cak);
+        // The other device edits the username later and syncs keyed.
+        remote_dev
+            .store_mut()
+            .put_remote(&local.store().get(c.id).unwrap().unwrap())
+            .unwrap();
+        c.username = "remote-user".into();
+        remote_dev.save_credential(&c, 5_000).unwrap();
+        // Meanwhile the local device edits the name after migrating nothing.
+        let mut mine = c.clone();
+        mine.username = "u".into();
+        mine.name = "local-name".into();
+        local.save_credential(&mine, 6_000).unwrap();
+        let schema_before = local.store().get(c.id).unwrap().unwrap().schema;
+        assert_eq!(
+            schema_before,
+            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+        );
+        // Force the dirty local row back to the old format to exercise the cross-format merge.
+        let old_payload = local
+            .payload(&local.store().get(c.id).unwrap().unwrap())
+            .unwrap();
+        let plain = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
+        let old_row = plain
+            .seal_payload(c.id, RTYPE_CREDENTIAL, &old_payload)
+            .unwrap();
+        local.store_mut().put_local(&old_row, 6_001).unwrap();
+        assert_eq!(local.store().get(c.id).unwrap().unwrap().schema, 2);
+
+        let incoming = sent(&remote_dev, c.id, b"v2");
+        assert_eq!(
+            incoming.schema,
+            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+        );
+        local.merge_remote(&incoming, 7_000).unwrap();
+        let merged = local.store().get(c.id).unwrap().unwrap();
+        assert_eq!(
+            merged.schema,
+            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+        );
+        let got = local.load_credential(c.id).unwrap().unwrap();
+        assert_eq!(got.name, "local-name");
+        assert_eq!(got.username, "remote-user");
+        assert!(local.store().outbox_entry(c.id).unwrap().is_some());
+    }
+
+    #[test]
+    fn a_keyed_remote_without_a_cak_is_kept_untouched_not_quarantined() {
+        let vk = VaultKey::generate();
+        let vid = Uuid::new_v4();
+        let mut keyed = device(&vk).with_cak(halo_core_vault::derive_cak(&vk, vid));
+        let c = halo_core_model::Credential {
+            id: Uuid::new_v4(),
+            name: "n".into(),
+            username: "u".into(),
+            domain: None,
+            secret: halo_core_model::CredentialSecret::Password {
+                password: halo_core_model::SecretText::new("pw"),
+            },
+        };
+        keyed.save_credential(&c, 1).unwrap();
+        let mut plain = device(&vk);
+        let incoming = sent(&keyed, c.id, b"v1");
+        assert_eq!(plain.merge_remote(&incoming, 2).unwrap(), Merged::Changed);
+        assert!(plain.store().quarantined().unwrap().is_empty());
+        assert_eq!(
+            plain.store().get(c.id).unwrap().unwrap().envelope,
+            incoming.envelope
+        );
+    }
 }
diff --git a/crates/core-store/src/keyed_credential.rs b/crates/core-store/src/keyed_credential.rs
new file mode 100644
index 0000000..86a0d2b
--- /dev/null
+++ b/crates/core-store/src/keyed_credential.rs
@@ -0,0 +1,77 @@
+//! Framing of a credential row sealed under its own Credential Key (CK).
+//!
+//! The stored envelope bytes of a keyed credential (schema
+//! `CREDENTIAL_KEYED_SCHEMA_VERSION`) are:
+//!
+//! ```text
+//! cak_key_id (u32 LE) | wrapped_ck_len (u16 LE) | wrapped_ck | inner envelope
+//! ```
+//!
+//! `wrapped_ck` is the CK wrapped under the Credentials-All Key named by
+//! `cak_key_id`. The inner envelope is the usual sealed payload, encrypted with
+//! the CK; its AAD is unchanged (record id, record type, schema).
+
+use halo_core_vault::VaultError;
+
+const PREFIX_LEN: usize = 4 + 2;
+
+/// The parts of a keyed credential's stored bytes.
+#[derive(Debug, PartialEq, Eq)]
+pub(crate) struct KeyedFrame<'a> {
+    pub cak_key_id: u32,
+    pub wrapped_ck: &'a [u8],
+    pub inner: &'a [u8],
+}
+
+impl<'a> KeyedFrame<'a> {
+    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, VaultError> {
+        let prefix = bytes.get(..PREFIX_LEN).ok_or(VaultError::Malformed)?;
+        let cak_key_id = u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]);
+        let wrapped_len = usize::from(u16::from_le_bytes([prefix[4], prefix[5]]));
+        let rest = &bytes[PREFIX_LEN..];
+        if rest.len() < wrapped_len {
+            return Err(VaultError::Malformed);
+        }
+        let (wrapped_ck, inner) = rest.split_at(wrapped_len);
+        Ok(Self {
+            cak_key_id,
+            wrapped_ck,
+            inner,
+        })
+    }
+}
+
+pub(crate) fn encode(
+    cak_key_id: u32,
+    wrapped_ck: &[u8],
+    inner: &[u8],
+) -> Result<Vec<u8>, VaultError> {
+    let wrapped_len = u16::try_from(wrapped_ck.len()).map_err(|_| VaultError::Malformed)?;
+    let mut out = Vec::with_capacity(PREFIX_LEN + wrapped_ck.len() + inner.len());
+    out.extend_from_slice(&cak_key_id.to_le_bytes());
+    out.extend_from_slice(&wrapped_len.to_le_bytes());
+    out.extend_from_slice(wrapped_ck);
+    out.extend_from_slice(inner);
+    Ok(out)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn frames_round_trip_and_reject_truncation() {
+        let bytes = encode(7, b"wrapped", b"inner").unwrap();
+        let frame = KeyedFrame::parse(&bytes).unwrap();
+        assert_eq!(
+            frame,
+            KeyedFrame {
+                cak_key_id: 7,
+                wrapped_ck: b"wrapped",
+                inner: b"inner"
+            }
+        );
+        assert_eq!(KeyedFrame::parse(&bytes[..5]), Err(VaultError::Malformed));
+        assert_eq!(KeyedFrame::parse(&bytes[..8]), Err(VaultError::Malformed));
+    }
+}
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index 1eeb02f..ab4d801 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -2,6 +2,7 @@
 
 mod apply;
 mod error;
+mod keyed_credential;
 mod records;
 mod repository;
 mod snapshot;
@@ -12,8 +13,8 @@ pub use apply::{DrainReport, Merged, TRASH_DAYS};
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
-    rules_for, LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL,
-    RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
+    rules_for, LoadedCredentials, LoadedTree, MigrateReport, RepoError, Repository,
+    RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
 };
 pub use snapshot::{
     check_backup, list_snapshots, prune_daily_snapshots, prune_snapshots, restore_snapshot,
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index bc2e543..86bfe4f 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,17 +1,21 @@
 use halo_core_model::{
     node_schema, Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol,
-    Tree, BASE_SCHEMA_VERSION, SCHEMA_VERSION,
+    Tree, BASE_SCHEMA_VERSION, CREDENTIAL_KEYED_SCHEMA_VERSION, SCHEMA_VERSION,
 };
 use halo_core_sync::{
     stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES,
 };
-use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
+use halo_core_vault::{
+    open, seal, unwrap_credential_key, wrap_credential_key, Envelope, RecordAad, VaultError,
+    VaultKey, CAK_DERIVED_KEY_ID,
+};
 use serde::de::DeserializeOwned;
 use serde::Deserialize as _;
 use serde::Serialize;
 use uuid::Uuid;
 use zeroize::Zeroizing;
 
+use crate::keyed_credential::{self, KeyedFrame};
 use crate::sync::{new_device_id, META_DEVICE_ID};
 use crate::{RecordRow, Store, StoreError};
 
@@ -59,6 +63,15 @@ pub enum RepoError {
     WrongVaultKey,
 }
 
+/// What one [`Repository::migrate_credentials`] batch did.
+#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
+pub struct MigrateReport {
+    /// Credentials re-sealed into the keyed format by this call.
+    pub migrated: usize,
+    /// Readable old-format credentials still waiting.
+    pub remaining: usize,
+}
+
 #[derive(Debug, Default)]
 pub struct LoadedTree {
     pub tree: Tree,
@@ -108,6 +121,8 @@ pub struct Repository {
     key_id: u32,
     /// True when the key was proven against the vault header (`VaultHeader::verify_key`).
     key_verified: bool,
+    /// The Credentials-All Key (id [`CAK_DERIVED_KEY_ID`]); without it keyed credentials can't be read or written.
+    cak: Option<VaultKey>,
     pub(crate) clock: Clock,
 }
 
@@ -132,10 +147,18 @@ impl Repository {
             key,
             key_id,
             key_verified,
+            cak: None,
             clock,
         }
     }
 
+    /// Supplies the Credentials-All Key (`derive_cak`), enabling the keyed credential format.
+    #[must_use]
+    pub fn with_cak(mut self, cak: VaultKey) -> Self {
+        self.cak = Some(cak);
+        self
+    }
+
     pub fn key_id(&self) -> u32 {
         self.key_id
     }
@@ -399,7 +422,9 @@ impl Repository {
                     failures.push((row.id, "record id mismatch".to_owned()));
                 }
                 Err(RepoError::Vault(
-                    VaultError::UnsupportedVersion(_) | VaultError::WrongKeyId { .. },
+                    VaultError::UnsupportedVersion(_)
+                    | VaultError::WrongKeyId { .. }
+                    | VaultError::CredentialKeyUnavailable(_),
                 )) => counts.unreadable += 1,
                 Err(e) => {
                     match &e {
@@ -434,7 +459,16 @@ impl Repository {
         now_ms: i64,
     ) -> Result<(), RepoError> {
         let old = match self.store.get(id)? {
-            Some(row) if !row.deleted && row.schema <= SCHEMA_VERSION => self.payload(&row).ok(),
+            Some(row) if !row.deleted && row.schema <= SCHEMA_VERSION => {
+                match self.payload(&row) {
+                    Ok(p) => Some(p),
+                    // Never overwrite a keyed row this device can't open.
+                    Err(e @ RepoError::Vault(VaultError::CredentialKeyUnavailable(_))) => {
+                        return Err(e)
+                    }
+                    Err(_) => None,
+                }
+            }
             _ => None,
         };
         let r = serde_json::to_value(value)?;
@@ -472,6 +506,9 @@ impl Repository {
     }
 
     /// Seals a payload as a row at the schema it needs (no version; the store keeps the old one).
+    ///
+    /// With a CAK set, credentials are written in the keyed format (see
+    /// `keyed_credential`), reusing the CK of the stored row when it is keyed.
     pub fn seal_payload(
         &self,
         id: Uuid,
@@ -479,32 +516,80 @@ impl Repository {
         payload: &Payload,
     ) -> Result<RecordRow, RepoError> {
         let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
-        let schema = Self::schema_for(rtype, payload);
+        let cak = self.cak.as_ref().filter(|_| rtype == RTYPE_CREDENTIAL);
+        let schema = if cak.is_some() {
+            CREDENTIAL_KEYED_SCHEMA_VERSION
+        } else {
+            Self::schema_for(rtype, payload)
+        };
         let aad = RecordAad {
             record_id: id,
             record_type: rtype,
             schema_version: schema,
         };
-        let envelope = seal(&self.key, self.key_id, &aad, &plaintext)?;
+        let envelope = match cak {
+            None => seal(&self.key, self.key_id, &aad, &plaintext)?.to_bytes(),
+            Some(cak) => {
+                let ck = match self.stored_credential_key(id, cak) {
+                    Some(ck) => ck,
+                    None => VaultKey::generate(),
+                };
+                let wrapped = wrap_credential_key(cak, CAK_DERIVED_KEY_ID, id, &ck)?;
+                let inner = seal(&ck, self.key_id, &aad, &plaintext)?.to_bytes();
+                keyed_credential::encode(CAK_DERIVED_KEY_ID, &wrapped, &inner)?
+            }
+        };
         Ok(RecordRow {
             id,
             rtype: rtype.to_owned(),
             schema,
-            envelope: envelope.to_bytes(),
+            envelope,
             deleted: false,
             version: None,
         })
     }
 
+    /// The CK of the stored keyed row for `id`, so edits keep one CK per credential.
+    fn stored_credential_key(&self, id: Uuid, cak: &VaultKey) -> Option<VaultKey> {
+        let row = self.store.get(id).ok()??;
+        if row.deleted
+            || row.rtype != RTYPE_CREDENTIAL
+            || row.schema != CREDENTIAL_KEYED_SCHEMA_VERSION
+        {
+            return None;
+        }
+        let frame = KeyedFrame::parse(&row.envelope).ok()?;
+        if frame.cak_key_id != CAK_DERIVED_KEY_ID {
+            return None;
+        }
+        unwrap_credential_key(cak, frame.cak_key_id, id, frame.wrapped_ck).ok()
+    }
+
     /// Opens a row into its record and clocks. Schema-1 rows have no clocks.
+    ///
+    /// Keyed credentials need the CAK; without it (or for an unknown CAK id)
+    /// this fails with [`VaultError::CredentialKeyUnavailable`], which loads
+    /// count as unreadable rather than quarantining the row.
     pub fn payload(&self, row: &RecordRow) -> Result<Payload, RepoError> {
-        let envelope = Envelope::from_bytes(&row.envelope)?;
         let aad = RecordAad {
             record_id: row.id,
             record_type: &row.rtype,
             schema_version: row.schema,
         };
-        let plaintext = open(&self.key, self.key_id, &aad, &envelope)?;
+        let plaintext =
+            if row.rtype == RTYPE_CREDENTIAL && row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION {
+                let frame = KeyedFrame::parse(&row.envelope)?;
+                let cak = match &self.cak {
+                    Some(cak) if frame.cak_key_id == CAK_DERIVED_KEY_ID => cak,
+                    _ => return Err(VaultError::CredentialKeyUnavailable(frame.cak_key_id).into()),
+                };
+                let ck = unwrap_credential_key(cak, frame.cak_key_id, row.id, frame.wrapped_ck)?;
+                let inner = Envelope::from_bytes(frame.inner)?;
+                open(&ck, self.key_id, &aad, &inner)?
+            } else {
+                let envelope = Envelope::from_bytes(&row.envelope)?;
+                open(&self.key, self.key_id, &aad, &envelope)?
+            };
         if row.schema < 2 {
             Ok(Payload {
                 r: serde_json::from_slice(&plaintext)?,
@@ -515,6 +600,37 @@ impl Repository {
         }
     }
 
+    /// Re-seals up to `limit` readable, live, old-format credentials into the keyed
+    /// format and queues them for sync. The record and its clocks are unchanged.
+    /// Call again until `remaining` is 0. Needs a CAK; idempotent.
+    pub fn migrate_credentials(
+        &mut self,
+        now_ms: i64,
+        limit: usize,
+    ) -> Result<MigrateReport, RepoError> {
+        if self.cak.is_none() {
+            return Err(VaultError::CredentialKeyUnavailable(CAK_DERIVED_KEY_ID).into());
+        }
+        let mut pending = Vec::new();
+        for row in self.store.list_by_type(RTYPE_CREDENTIAL)? {
+            if row.deleted || row.schema >= CREDENTIAL_KEYED_SCHEMA_VERSION {
+                continue;
+            }
+            if let Ok(payload) = self.payload(&row) {
+                pending.push((row.id, payload));
+            }
+        }
+        let batch = pending.len().min(limit);
+        for (id, payload) in pending.drain(..batch) {
+            let row = self.seal_payload(id, RTYPE_CREDENTIAL, &payload)?;
+            self.store.put_local(&row, now_ms)?;
+        }
+        Ok(MigrateReport {
+            migrated: batch,
+            remaining: pending.len(),
+        })
+    }
+
     fn decrypt<T: DeserializeOwned>(&self, row: &RecordRow) -> Result<T, RepoError> {
         let payload = self.payload(row)?;
         Ok(T::deserialize(&payload.r)?)
@@ -1395,3 +1511,259 @@ mod pinned_cert_tests {
         );
     }
 }
+
+#[cfg(test)]
+mod keyed_credential_tests {
+    use super::*;
+    use halo_core_model::{CredentialSecret, SecretText};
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
+    fn repo() -> Repository {
+        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
+    }
+
+    fn vault() -> (VaultKey, Uuid) {
+        (VaultKey::generate(), Uuid::new_v4())
+    }
+
+    fn keyed_repo(vk: &VaultKey, vault_id: Uuid) -> Repository {
+        Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1)
+            .with_cak(halo_core_vault::derive_cak(vk, vault_id))
+    }
+
+    fn stored_ck(r: &Repository, id: Uuid) -> VaultKey {
+        let row = r.store().get(id).unwrap().unwrap();
+        let frame = KeyedFrame::parse(&row.envelope).unwrap();
+        unwrap_credential_key(
+            r.cak.as_ref().unwrap(),
+            frame.cak_key_id,
+            id,
+            frame.wrapped_ck,
+        )
+        .unwrap()
+    }
+
+    #[test]
+    fn a_credential_with_a_cak_is_stored_keyed_and_round_trips() {
+        let (vk, vid) = vault();
+        let mut r = keyed_repo(&vk, vid);
+        let mut c = cred("pw");
+        c.secret = CredentialSecret::Password {
+            password: SecretText::new("hunter2-plain"),
+        };
+        let mut token = cred("token");
+        token.secret = CredentialSecret::ApiToken {
+            secret: SecretText::new("tok-plain"),
+        };
+        r.save_credential(&c, 1).unwrap();
+        r.save_credential(&token, 2).unwrap();
+        for (id, needle) in [(c.id, &b"hunter2-plain"[..]), (token.id, &b"tok-plain"[..])] {
+            let row = r.store().get(id).unwrap().unwrap();
+            assert_eq!(row.schema, CREDENTIAL_KEYED_SCHEMA_VERSION);
+            assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
+        }
+        assert_eq!(r.load_credential(c.id).unwrap(), Some(c.clone()));
+        let loaded = r.load_credentials(3).unwrap();
+        assert_eq!(loaded.credentials.len(), 2);
+        assert_eq!((loaded.quarantined, loaded.unreadable), (0, 0));
+    }
+
+    #[test]
+    fn the_credential_key_is_stable_across_edits() {
+        let (vk, vid) = vault();
+        let mut r = keyed_repo(&vk, vid);
+        let mut c = cred("first");
+        r.save_credential(&c, 1).unwrap();
+        let first_row = r.store().get(c.id).unwrap().unwrap();
+        let first = stored_ck(&r, c.id);
+        c.name = "second".into();
+        r.save_credential(&c, 2).unwrap();
+        let second_row = r.store().get(c.id).unwrap().unwrap();
+        assert_ne!(first_row.envelope, second_row.envelope);
+        assert_eq!(first.as_bytes(), stored_ck(&r, c.id).as_bytes());
+        // Another credential gets its own key.
+        let other = cred("other");
+        r.save_credential(&other, 3).unwrap();
+        assert_ne!(first.as_bytes(), stored_ck(&r, other.id).as_bytes());
+    }
+
+    /// A repository without a CAK writes `n` old-format credentials, then reopens with one.
+    fn old_rows_then_cak(n: usize) -> (Repository, Vec<Credential>, VaultKey, Uuid) {
+        let (vk, vid) = vault();
+        let mut old = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
+        let creds: Vec<_> = (0..n).map(|i| cred(&format!("c{i}"))).collect();
+        for c in &creds {
+            old.save_credential(c, 1).unwrap();
+        }
+        let r = Repository::new_verified(old.into_store(), vk.clone(), 1)
+            .with_cak(halo_core_vault::derive_cak(&vk, vid));
+        (r, creds, vk, vid)
+    }
+
+    #[test]
+    fn old_format_credentials_still_load_when_a_cak_is_set() {
+        let (mut r, creds, _, _) = old_rows_then_cak(2);
+        let loaded = r.load_credentials(2).unwrap();
+        assert_eq!(loaded.credentials.len(), 2);
+        assert_eq!(
+            r.load_credential(creds[0].id).unwrap().as_ref(),
+            Some(&creds[0])
+        );
+        let row = r.store().get(creds[0].id).unwrap().unwrap();
+        assert_eq!(row.schema, BASE_SCHEMA_VERSION);
+    }
+
+    #[test]
+    fn migrating_converts_in_batches_keeping_clocks_and_queuing_sync() {
+        let (mut r, creds, _, _) = old_rows_then_cak(5);
+        for c in &creds {
+            let g = r.store().outbox_entry(c.id).unwrap().unwrap().generation;
+            r.store_mut().drop_outbox(c.id, g).unwrap();
+        }
+        assert!(r.store().outbox(10).unwrap().is_empty());
+        let before: Vec<_> = creds
+            .iter()
+            .map(|c| r.payload(&r.store().get(c.id).unwrap().unwrap()).unwrap())
+            .collect();
+
+        let first = r.migrate_credentials(10, 2).unwrap();
+        assert_eq!(
+            first,
+            MigrateReport {
+                migrated: 2,
+                remaining: 3
+            }
+        );
+        assert_eq!(r.store().outbox(10).unwrap().len(), 2);
+        let second = r.migrate_credentials(11, 10).unwrap();
+        assert_eq!(
+            second,
+            MigrateReport {
+                migrated: 3,
+                remaining: 0
+            }
+        );
+        assert_eq!(r.store().outbox(10).unwrap().len(), 5);
+        let third = r.migrate_credentials(12, 10).unwrap();
+        assert_eq!(
+            third,
+            MigrateReport {
+                migrated: 0,
+                remaining: 0
+            }
+        );
+
+        for (c, old) in creds.iter().zip(&before) {
+            let row = r.store().get(c.id).unwrap().unwrap();
+            assert_eq!(row.schema, CREDENTIAL_KEYED_SCHEMA_VERSION);
+            assert_eq!(
+                &r.payload(&row).unwrap(),
+                old,
+                "record and clocks unchanged"
+            );
+        }
+        let loaded = r.load_credentials(13).unwrap();
+        assert_eq!(loaded.credentials.len(), 5);
+    }
+
+    #[test]
+    fn migrating_needs_a_cak_and_skips_deleted_rows() {
+        let mut r = repo();
+        assert!(r.migrate_credentials(1, 10).is_err());
+        let (mut r, creds, _, _) = old_rows_then_cak(2);
+        r.delete_record(creds[0].id, RTYPE_CREDENTIAL, 2).unwrap();
+        let report = r.migrate_credentials(3, 10).unwrap();
+        assert_eq!(
+            report,
+            MigrateReport {
+                migrated: 1,
+                remaining: 0
+            }
+        );
+        assert!(r.store().get(creds[0].id).unwrap().unwrap().deleted);
+    }
+
+    #[test]
+    fn a_repository_without_a_cak_counts_keyed_rows_as_unreadable() {
+        let (vk, vid) = vault();
+        let mut keyed = keyed_repo(&vk, vid);
+        let (c, d) = (cred("a"), cred("b"));
+        keyed.save_credential(&c, 1).unwrap();
+        keyed.save_credential(&d, 1).unwrap();
+        let before = keyed.store().get(c.id).unwrap().unwrap();
+        let mut plain = Repository::new_unverified(keyed.into_store(), vk, 1);
+        let loaded = plain.load_credentials(2).unwrap();
+        assert!(loaded.credentials.is_empty());
+        assert_eq!((loaded.unreadable, loaded.quarantined), (2, 0));
+        assert!(plain.store().quarantined().unwrap().is_empty());
+        assert!(matches!(
+            plain.load_credential(c.id),
+            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(1)))
+        ));
+        // Saving over a keyed row it can't open is refused, not clobbered.
+        let mut edited = c.clone();
+        edited.name = "x".into();
+        assert!(plain.save_credential(&edited, 3).is_err());
+        assert_eq!(plain.store().get(c.id).unwrap().unwrap(), before);
+    }
+
+    #[test]
+    fn tampering_with_the_keyed_frame_is_detected() {
+        let (vk, vid) = vault();
+        let mut r = keyed_repo(&vk, vid);
+        let c = cred("a");
+        r.save_credential(&c, 1).unwrap();
+        let row = r.store().get(c.id).unwrap().unwrap();
+        // Another credential's wrapped CK can't be swapped in (bound to the id).
+        let other = cred("b");
+        r.save_credential(&other, 2).unwrap();
+        let other_row = r.store().get(other.id).unwrap().unwrap();
+        let mut forged = row.clone();
+        let mine = KeyedFrame::parse(&row.envelope).unwrap();
+        let theirs = KeyedFrame::parse(&other_row.envelope).unwrap();
+        forged.envelope = keyed_credential::encode(1, theirs.wrapped_ck, mine.inner).unwrap();
+        assert!(r.payload(&forged).is_err());
+        let mut bad_schema = row;
+        bad_schema.envelope[0] ^= 0xFF;
+        assert!(r.payload(&bad_schema).is_err());
+    }
+
+    #[test]
+    fn two_devices_with_different_cks_read_each_others_rows() {
+        let (vk, vid) = vault();
+        let (mut a, mut b) = (keyed_repo(&vk, vid), keyed_repo(&vk, vid));
+        let c = cred("shared");
+        a.save_credential(&c, 1).unwrap();
+        b.save_credential(&c, 1).unwrap();
+        assert_ne!(
+            stored_ck(&a, c.id).as_bytes(),
+            stored_ck(&b, c.id).as_bytes()
+        );
+        let row = a.store().get(c.id).unwrap().unwrap();
+        let mut inbox = crate::InboxRow {
+            id: c.id,
+            rtype: row.rtype,
+            schema: row.schema,
+            envelope: row.envelope,
+            version: b"v1".to_vec(),
+        };
+        b.merge_remote(&inbox, 2).unwrap();
+        assert_eq!(b.load_credential(c.id).unwrap(), Some(c.clone()));
+        let row = b.store().get(c.id).unwrap().unwrap();
+        inbox.envelope = row.envelope;
+        inbox.version = b"v2".to_vec();
+        a.merge_remote(&inbox, 3).unwrap();
+        assert_eq!(a.load_credential(c.id).unwrap(), Some(c));
+    }
+}
diff --git a/crates/core-vault/src/error.rs b/crates/core-vault/src/error.rs
index 9bebb58..cd3df52 100644
--- a/crates/core-vault/src/error.rs
+++ b/crates/core-vault/src/error.rs
@@ -26,6 +26,8 @@ pub enum VaultError {
     WeakKdf,
     #[error("this key does not belong to this vault")]
     WrongVaultKey,
+    #[error("credential key {0} is not available to this device")]
+    CredentialKeyUnavailable(u32),
     #[error("key derivation failed: {0}")]
     Kdf(String),
 }
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index 8933add..a38fe53 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -122,6 +122,7 @@ impl HaloError {
             | VaultError::Decrypt
             | VaultError::UnsupportedVersion(_)
             | VaultError::UnsupportedHeaderVersion(_)
+            | VaultError::CredentialKeyUnavailable(_)
             | VaultError::WrongKeyId { .. } => (
                 K::Corrupt,
                 "The vault data is damaged or from a newer version of Halo.",
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add crates/core-model/src/lib.rs crates/core-store/src/apply.rs crates/core-store/src/keyed_credential.rs crates/core-store/src/lib.rs crates/core-store/src/repository.rs crates/core-vault/src/error.rs crates/ffi/src/error.rs
git commit -m "$(cat <<'MSG'
feat(store): keyed credential format, read both, migrate

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 3: `ffi` — the CAK on unlock, migration, and the vault name

**Files:**
- Modify: `Cargo.lock`
- Modify: `crates/core-model/src/lib.rs`
- Create: `crates/core-model/src/settings.rs`
- Modify: `crates/core-store/src/apply.rs`
- Modify: `crates/core-store/src/lib.rs`
- Modify: `crates/core-store/src/repository.rs`
- Modify: `crates/core-sync/src/clocks.rs`
- Modify: `crates/core-sync/src/lib.rs`
- Modify: `crates/ffi/Cargo.toml`
- Modify: `crates/ffi/src/halo_core.rs`
- Modify: `crates/ffi/src/sync.rs`
- Modify: `crates/ffi/src/sync_e2e.rs`

**Interfaces:**
- Consumes: Tasks 1–2. Produces: `VaultSettings { name }`, `VaultSettings::MAX_NAME_CHARS`, `VaultSettings::normalize_name(&str) -> Option<String>`, `VAULT_SETTINGS_SCHEMA_VERSION` (core-model); `SETTINGS_RULES` (core-sync); `RTYPE_VAULT_SETTINGS`, `VAULT_SETTINGS_RECORD_ID`, `Repository::load_vault_settings`, `Repository::save_vault_settings`, `Repository::reseal_all_with_cak` (core-store); `HaloCore::vault_name() -> Result<Option<String>, HaloError>` and `HaloCore::set_vault_name(String) -> Result<(), HaloError>` (ffi).

Tests: an old-format vault migrates fully on unlock and queues every credential; nothing migrates while the first iCloud fetch is pending, then everything does after `initial_fetch_done`; credentials still resolve; reseal carries unreadable keyed rows forward untouched; the name round-trips, queues, merges newest-wins, and rejects empty or over-long names.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/Cargo.lock b/Cargo.lock
index fc9468b..fab482a 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1532,6 +1532,7 @@ version = "0.1.0"
 dependencies = [
  "halo-core-model",
  "halo-core-store",
+ "halo-core-sync",
  "halo-core-vault",
  "halo-framebuffer",
  "halo-h264",
@@ -1545,6 +1546,7 @@ dependencies = [
  "halo-ssh-testserver",
  "halo-vnc-testserver",
  "rusqlite",
+ "serde_json",
  "tempfile",
  "thiserror 2.0.21",
  "tokio",
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index cf78f90..7cf357a 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -6,6 +6,7 @@ pub mod node;
 pub mod protocol;
 pub mod resolve;
 pub mod secret;
+pub mod settings;
 pub mod sort_key;
 pub mod tree;
 pub mod trust;
@@ -36,12 +37,19 @@ pub const PIKVM_SCHEMA_VERSION: u32 = 5;
 /// Credentials-All Key). Older apps leave such a row alone.
 pub const CREDENTIAL_KEYED_SCHEMA_VERSION: u32 = 6;
 
+/// The schema of the vault settings record. Stamped at the newest schema on
+/// purpose: an app that doesn't know the `vault_settings` type would drop a
+/// schema-2 row of an unknown type from its inbox, but keeps a row whose
+/// schema is above its own `SCHEMA_VERSION` untouched.
+pub const VAULT_SETTINGS_SCHEMA_VERSION: u32 = 6;
+
 pub use credential::{Credential, CredentialSecret};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
 pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
 pub use protocol::*;
 pub use resolve::*;
 pub use secret::SecretText;
+pub use settings::VaultSettings;
 pub use sort_key::{key_between, SortKeyError};
 pub use tree::{Tree, TreeError};
 pub use trust::{InsecureAck, InsecureKind, KnownHost, PinnedCert};
diff --git a/crates/core-model/src/settings.rs b/crates/core-model/src/settings.rs
new file mode 100644
index 0000000..4e0e00a
--- /dev/null
+++ b/crates/core-model/src/settings.rs
@@ -0,0 +1,40 @@
+use serde::{Deserialize, Serialize};
+
+/// Per-vault settings, stored as one record with a fixed id. Fields merge
+/// one by one across devices, newest edit wins.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct VaultSettings {
+    /// The vault's display name (trimmed, 1 to [`VaultSettings::MAX_NAME_CHARS`] characters).
+    pub name: String,
+}
+
+impl VaultSettings {
+    pub const MAX_NAME_CHARS: usize = 100;
+
+    /// Trims `raw` and checks the length; `None` when empty or too long.
+    pub fn normalize_name(raw: &str) -> Option<String> {
+        let name = raw.trim();
+        let n = name.chars().count();
+        (1..=Self::MAX_NAME_CHARS)
+            .contains(&n)
+            .then(|| name.to_owned())
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn names_are_trimmed_and_bounded() {
+        assert_eq!(
+            VaultSettings::normalize_name("  Home  ").as_deref(),
+            Some("Home")
+        );
+        assert_eq!(VaultSettings::normalize_name("   "), None);
+        assert_eq!(VaultSettings::normalize_name(""), None);
+        assert!(VaultSettings::normalize_name(&"a".repeat(100)).is_some());
+        assert_eq!(VaultSettings::normalize_name(&"a".repeat(101)), None);
+        assert!(VaultSettings::normalize_name(&"é".repeat(100)).is_some());
+    }
+}
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 74158f6..1464382 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -418,17 +418,34 @@ impl Repository {
         target: Option<(&VaultKey, u32)>,
         now_ms: i64,
         meta: &[(&str, Option<&[u8]>)],
+    ) -> Result<usize, RepoError> {
+        self.reseal_all_with_cak(target, None, now_ms, meta)
+    }
+
+    /// [`Self::reseal_all`] where records copied under `target` are sealed with
+    /// `target_cak` (that vault's Credentials-All Key), so its credentials come
+    /// out keyed. Without it they are written in the old format and left for
+    /// migration. Ignored when there is no `target`: this repository's own CAK applies.
+    pub fn reseal_all_with_cak(
+        &mut self,
+        target: Option<(&VaultKey, u32)>,
+        target_cak: Option<VaultKey>,
+        now_ms: i64,
+        meta: &[(&str, Option<&[u8]>)],
     ) -> Result<usize, RepoError> {
         let rows = self.store().all_records()?;
         let mut clock = self.clock;
         let at = clock.tick(now_ms)?;
         let clock_bytes = serde_json::to_vec(&at)?;
         let sealer = match target {
-            Some((key, key_id)) => Some(Repository::new_verified(
-                crate::Store::open_in_memory()?,
-                key.clone(),
-                key_id,
-            )),
+            Some((key, key_id)) => {
+                let sealer =
+                    Repository::new_verified(crate::Store::open_in_memory()?, key.clone(), key_id);
+                Some(match target_cak {
+                    Some(cak) => sealer.with_cak(cak),
+                    None => sealer,
+                })
+            }
             None => None,
         };
         let mut fresh = Vec::new();
@@ -456,6 +473,24 @@ impl Repository {
             }
             let old = match self.payload(&row) {
                 Ok(p) => p,
+                Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(_))) => {
+                    // Unreadable only for lack of a key we may get later: carry
+                    // it forward untouched like a newer-schema row.
+                    skipped += 1;
+                    if target.is_none() {
+                        fresh.push(RecordRow {
+                            version: None,
+                            ..row
+                        });
+                    } else {
+                        quarantine.push((
+                            row.id,
+                            "credential key unavailable; encrypted under the source vault key"
+                                .to_owned(),
+                        ));
+                    }
+                    continue;
+                }
                 Err(e) => {
                     skipped += 1;
                     let reason = quarantine_reason(&e);
@@ -495,6 +530,7 @@ fn is_vault_record(rtype: &str) -> bool {
         RTYPE_KNOWN_HOST,
         RTYPE_INSECURE_ACK,
         RTYPE_PINNED_CERT,
+        crate::RTYPE_VAULT_SETTINGS,
     ]
     .contains(&rtype)
 }
@@ -1222,4 +1258,154 @@ mod tests {
             incoming.envelope
         );
     }
+
+    #[test]
+    fn vault_settings_round_trip_and_queue() {
+        use halo_core_model::VaultSettings;
+        let vk = VaultKey::generate();
+        let mut r = device(&vk);
+        assert_eq!(r.load_vault_settings().unwrap(), None);
+        r.save_vault_settings(
+            &VaultSettings {
+                name: "Home".into(),
+            },
+            1_000,
+        )
+        .unwrap();
+        assert_eq!(r.load_vault_settings().unwrap().unwrap().name, "Home");
+        let row = r
+            .store()
+            .get(crate::VAULT_SETTINGS_RECORD_ID)
+            .unwrap()
+            .unwrap();
+        assert_eq!(row.rtype, crate::RTYPE_VAULT_SETTINGS);
+        assert_eq!(row.schema, halo_core_model::VAULT_SETTINGS_SCHEMA_VERSION);
+        assert!(r
+            .store()
+            .outbox_entry(crate::VAULT_SETTINGS_RECORD_ID)
+            .unwrap()
+            .is_some());
+    }
+
+    #[test]
+    fn concurrent_vault_name_edits_merge_to_the_newest() {
+        use halo_core_model::VaultSettings;
+        let vk = VaultKey::generate();
+        let mut a = device(&vk);
+        let mut b = device(&vk);
+        a.save_vault_settings(
+            &VaultSettings {
+                name: "Base".into(),
+            },
+            1_000,
+        )
+        .unwrap();
+        let base = a
+            .store()
+            .get(crate::VAULT_SETTINGS_RECORD_ID)
+            .unwrap()
+            .unwrap();
+        b.store_mut().put_remote(&base).unwrap();
+        a.save_vault_settings(
+            &VaultSettings {
+                name: "From A".into(),
+            },
+            5_000,
+        )
+        .unwrap();
+        b.save_vault_settings(
+            &VaultSettings {
+                name: "From B".into(),
+            },
+            6_000,
+        )
+        .unwrap();
+        let from_a = sent(&a, crate::VAULT_SETTINGS_RECORD_ID, b"v2");
+        b.merge_remote(&from_a, 7_000).unwrap();
+        assert_eq!(b.load_vault_settings().unwrap().unwrap().name, "From B");
+        // And the other way: the older local edit loses to a newer remote one.
+        let mut c = device(&vk);
+        c.store_mut().put_remote(&base).unwrap();
+        c.save_vault_settings(
+            &VaultSettings {
+                name: "Old C".into(),
+            },
+            2_000,
+        )
+        .unwrap();
+        let from_b = sent(&b, crate::VAULT_SETTINGS_RECORD_ID, b"v3");
+        c.merge_remote(&from_b, 8_000).unwrap();
+        assert_eq!(c.load_vault_settings().unwrap().unwrap().name, "From B");
+    }
+
+    #[test]
+    fn vault_settings_arrive_through_the_inbox_and_survive_reseal() {
+        use halo_core_model::VaultSettings;
+        let vk = VaultKey::generate();
+        let mut a = device(&vk);
+        a.save_vault_settings(&VaultSettings { name: "Lab".into() }, 1_000)
+            .unwrap();
+        let mut b = device(&vk);
+        let incoming = sent(&a, crate::VAULT_SETTINGS_RECORD_ID, b"v1");
+        b.store_mut().inbox_put(&incoming).unwrap();
+        let report = b.drain_inbox(2_000).unwrap();
+        assert!(report.types.contains(crate::RTYPE_VAULT_SETTINGS));
+        assert_eq!(b.load_vault_settings().unwrap().unwrap().name, "Lab");
+        assert_eq!(b.reseal_all(None, 3_000, &[]).unwrap(), 0);
+        assert_eq!(b.load_vault_settings().unwrap().unwrap().name, "Lab");
+    }
+
+    #[test]
+    fn copying_into_another_vault_seals_credentials_keyed_when_given_its_cak() {
+        use halo_core_model::{Credential, CredentialSecret, SecretText};
+        let (src, dst) = (VaultKey::generate(), VaultKey::generate());
+        let dst_cak = halo_core_vault::derive_cak(&dst, Uuid::new_v4());
+        let mut r = device(&src);
+        let c = Credential {
+            id: Uuid::new_v4(),
+            name: "n".into(),
+            username: "u".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new("pw"),
+            },
+        };
+        r.save_credential(&c, 1).unwrap();
+        r.reseal_all_with_cak(Some((&dst, 1)), Some(dst_cak.clone()), 2_000, &[])
+            .unwrap();
+        let row = r.store().get(c.id).unwrap().unwrap();
+        assert_eq!(row.schema, halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION);
+        let mut copy = Repository::new_verified(r.into_store(), dst, 1).with_cak(dst_cak);
+        assert_eq!(copy.load_credentials(3_000).unwrap().credentials.len(), 1);
+    }
+
+    #[test]
+    fn reseal_carries_credentials_it_has_no_key_for_forward_untouched() {
+        use halo_core_model::{Credential, CredentialSecret, SecretText};
+        let key = VaultKey::generate();
+        let cak = halo_core_vault::derive_cak(&key, Uuid::new_v4());
+        let mut r = device(&key).with_cak(cak);
+        let c = Credential {
+            id: Uuid::new_v4(),
+            name: "n".into(),
+            username: "u".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new("pw"),
+            },
+        };
+        r.save_credential(&c, 1).unwrap();
+        let before = r.store().get(c.id).unwrap().unwrap();
+        assert_eq!(
+            before.schema,
+            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+        );
+        // Reopen without the CAK.
+        let mut no_cak = Repository::new_verified(r.into_store(), key.clone(), 1);
+        assert_eq!(no_cak.reseal_all(None, 2_000, &[]).unwrap(), 1);
+        let after = no_cak.store().get(c.id).unwrap().unwrap();
+        assert_eq!(after.envelope, before.envelope);
+        assert_eq!(after.schema, before.schema);
+        assert_eq!(no_cak.store().quarantine_count().unwrap(), 0);
+    }
 }
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index ab4d801..0334465 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -15,6 +15,7 @@ pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
     rules_for, LoadedCredentials, LoadedTree, MigrateReport, RepoError, Repository,
     RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
+    RTYPE_VAULT_SETTINGS, VAULT_SETTINGS_RECORD_ID,
 };
 pub use snapshot::{
     check_backup, list_snapshots, prune_daily_snapshots, prune_snapshots, restore_snapshot,
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 86bfe4f..26a5f50 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,9 +1,10 @@
 use halo_core_model::{
     node_schema, Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol,
-    Tree, BASE_SCHEMA_VERSION, CREDENTIAL_KEYED_SCHEMA_VERSION, SCHEMA_VERSION,
+    Tree, VaultSettings, BASE_SCHEMA_VERSION, CREDENTIAL_KEYED_SCHEMA_VERSION, SCHEMA_VERSION,
+    VAULT_SETTINGS_SCHEMA_VERSION,
 };
 use halo_core_sync::{
-    stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES,
+    stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, SETTINGS_RULES, TRUST_RULES,
 };
 use halo_core_vault::{
     open, seal, unwrap_credential_key, wrap_credential_key, Envelope, RecordAad, VaultError,
@@ -24,6 +25,13 @@ pub const RTYPE_CREDENTIAL: &str = "credential";
 pub const RTYPE_KNOWN_HOST: &str = "known_host";
 pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
 pub const RTYPE_PINNED_CERT: &str = "pinned_cert";
+pub const RTYPE_VAULT_SETTINGS: &str = "vault_settings";
+
+/// The one vault-settings record's fixed id. Every vault has its own store
+/// (and its own sync zone), so a constant is enough; it also makes two
+/// devices that both set a name before syncing edit the same record and
+/// merge instead of creating duplicates. Next to the header's `...0001`.
+pub const VAULT_SETTINGS_RECORD_ID: Uuid = Uuid::from_u128(0x4a1d0000_0000_4000_8000_000000000002);
 
 pub(crate) const META_HLC_LAST: &str = "hlc_last";
 
@@ -32,6 +40,7 @@ pub fn rules_for(rtype: &str) -> &'static Rules {
     match rtype {
         RTYPE_NODE => &NODE_RULES,
         RTYPE_CREDENTIAL => &CREDENTIAL_RULES,
+        RTYPE_VAULT_SETTINGS => &SETTINGS_RULES,
         _ => &TRUST_RULES,
     }
 }
@@ -223,6 +232,34 @@ impl Repository {
         }
     }
 
+    /// The vault's settings record, if one was ever saved.
+    pub fn load_vault_settings(&self) -> Result<Option<VaultSettings>, RepoError> {
+        match self.store.get(VAULT_SETTINGS_RECORD_ID)? {
+            Some(row)
+                if row.rtype == RTYPE_VAULT_SETTINGS
+                    && !row.deleted
+                    && row.schema <= SCHEMA_VERSION =>
+            {
+                Ok(Some(self.decrypt(&row)?))
+            }
+            _ => Ok(None),
+        }
+    }
+
+    /// Saves the vault settings (field-wise clocks; unchanged saves write nothing).
+    pub fn save_vault_settings(
+        &mut self,
+        settings: &VaultSettings,
+        now_ms: i64,
+    ) -> Result<(), RepoError> {
+        self.put(
+            VAULT_SETTINGS_RECORD_ID,
+            RTYPE_VAULT_SETTINGS,
+            settings,
+            now_ms,
+        )
+    }
+
     /// Decrypts every node. Unreadable rows are quarantined, newer-schema rows skipped.
     ///
     /// For an unverified key only: if every attempted row fails to decrypt and
@@ -501,6 +538,7 @@ impl Repository {
                 .map_or(SCHEMA_VERSION, |c| protocol_schema(c.protocol)),
             RTYPE_INSECURE_ACK => InsecureAck::deserialize(&payload.r)
                 .map_or(SCHEMA_VERSION, |a| protocol_schema(a.protocol)),
+            RTYPE_VAULT_SETTINGS => VAULT_SETTINGS_SCHEMA_VERSION,
             _ => BASE_SCHEMA_VERSION,
         }
     }
diff --git a/crates/core-sync/src/clocks.rs b/crates/core-sync/src/clocks.rs
index f99e587..0a57fe2 100644
--- a/crates/core-sync/src/clocks.rs
+++ b/crates/core-sync/src/clocks.rs
@@ -78,6 +78,12 @@ pub const TRUST_RULES: Rules = Rules {
     maps: &[],
 };
 
+/// Vault settings merge field by field: each setting keeps its own clock.
+pub const SETTINGS_RULES: Rules = Rules {
+    atomic: &[],
+    maps: &[],
+};
+
 fn matches(pattern: &str, path: &str) -> bool {
     let mut p = pattern.split('/');
     let mut q = path.split('/');
diff --git a/crates/core-sync/src/lib.rs b/crates/core-sync/src/lib.rs
index 4c8dfd0..6f0e977 100644
--- a/crates/core-sync/src/lib.rs
+++ b/crates/core-sync/src/lib.rs
@@ -7,7 +7,9 @@ mod cycles;
 mod hlc;
 mod merge;
 
-pub use clocks::{stamp, wipe, Clocks, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES};
+pub use clocks::{
+    stamp, wipe, Clocks, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, SETTINGS_RULES, TRUST_RULES,
+};
 pub use cycles::cycle_breaks;
 pub use hlc::{Clock, ClockExhausted, Hlc};
 pub use merge::merge;
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 08923e9..d9e51b3 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -30,6 +30,8 @@ uuid.workspace = true
 
 [dev-dependencies]
 rusqlite.workspace = true
+halo-core-sync.workspace = true
+serde_json.workspace = true
 halo-core-vault = { workspace = true, features = ["test-support"] }
 halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index afd0028..cc0e2df 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -4,9 +4,11 @@ use std::path::{Path, PathBuf};
 use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
 use std::time::{SystemTime, UNIX_EPOCH};
 
-use halo_core_model::{Credential, Tree};
+use halo_core_model::{Credential, Tree, VaultSettings};
 use halo_core_store::{Repository, Store, SNAPSHOT_PREFIX};
-use halo_core_vault::{create_vault, KdfParams, RecoveryKey, VaultError, VaultHeader, VaultKey};
+use halo_core_vault::{
+    create_vault, derive_cak, KdfParams, RecoveryKey, VaultError, VaultHeader, VaultKey,
+};
 use uuid::Uuid;
 use zeroize::{Zeroize, Zeroizing};
 
@@ -136,6 +138,35 @@ fn from_header_unlock(e: VaultError) -> HaloError {
     }
 }
 
+/// Credentials re-sealed per `migrate_credentials` call.
+const MIGRATE_BATCH: usize = 50;
+
+/// Re-seals old-format credentials into the keyed format, in batches, unless
+/// the iCloud sync phase is still awaiting its first fetch (the zone may hold
+/// keyed copies this device has not merged yet; `initial_fetch_done` runs this
+/// later). A failure never blocks the caller: both formats stay readable and
+/// the next unlock retries. Returns how many credentials were queued.
+pub(crate) fn migrate_credentials_best_effort(repo: &mut Repository, now: i64) -> usize {
+    use halo_core_store::sync_keys::{PHASE, PHASE_AWAITING};
+    match repo.store().meta_get(PHASE) {
+        Ok(Some(p)) if p == PHASE_AWAITING => return 0,
+        Ok(_) => {}
+        Err(_) => return 0,
+    }
+    let mut total = 0;
+    loop {
+        match repo.migrate_credentials(now, MIGRATE_BATCH) {
+            Ok(r) => {
+                total += r.migrated;
+                if r.remaining == 0 || r.migrated == 0 {
+                    return total;
+                }
+            }
+            Err(_) => return total,
+        }
+    }
+}
+
 pub(crate) fn now_ms() -> i64 {
     SystemTime::now()
         .duration_since(UNIX_EPOCH)
@@ -289,7 +320,8 @@ impl HaloCore {
                     return Err(HaloError::invalid("The vault changed while unlocking."));
                 }
             };
-            let mut repo = Repository::new_verified(store, key, current.key_id);
+            let cak = derive_cak(&key, current.vault_id);
+            let mut repo = Repository::new_verified(store, key, current.key_id).with_cak(cak);
             let now = now_ms();
             let mut current = current;
             if let Err(e) = crate::sync::on_unlock(&mut repo, &mut current, now) {
@@ -299,6 +331,7 @@ impl HaloCore {
                 };
                 return Err(e);
             }
+            migrate_credentials_best_effort(&mut repo, now);
             let loaded = repo
                 .load_tree(now)
                 .map_err(HaloError::from_repo)
@@ -550,6 +583,34 @@ impl HaloCore {
         }
     }
 
+    /// The vault's name, or `None` if none was ever set. Needs the vault unlocked.
+    pub fn vault_name(&self) -> Result<Option<String>, HaloError> {
+        match &self.lock_inner()?.phase {
+            Phase::Unlocked { repo, .. } => Ok(repo
+                .load_vault_settings()
+                .map_err(HaloError::from_repo)?
+                .map(|s| s.name)),
+            _ => Err(HaloError::locked()),
+        }
+    }
+
+    /// Names the vault (trimmed; 1 to 100 characters). Syncs like any record.
+    pub fn set_vault_name(&self, name: String) -> Result<(), HaloError> {
+        let name = VaultSettings::normalize_name(&name)
+            .ok_or_else(|| HaloError::invalid("A vault name is 1 to 100 characters."))?;
+        self.write(move |repo, _, _, now| {
+            repo.save_vault_settings(&VaultSettings { name }, now)
+                .map_err(HaloError::from_repo)?;
+            Ok((
+                (),
+                ChangeSet {
+                    vault: true,
+                    ..ChangeSet::default()
+                },
+            ))
+        })
+    }
+
     /// Slow (key derivation). Call from a background task.
     pub fn create_vault(&self, passphrase: String) -> Result<NewVaultInfo, HaloError> {
         let passphrase = Zeroizing::new(passphrase);
@@ -584,7 +645,8 @@ impl HaloCore {
                 info.zeroize();
                 return Err(HaloError::from_store(e));
             }
-            let repo = Repository::new_verified(store, new.key, new.header.key_id);
+            let cak = derive_cak(&new.key, new.header.vault_id);
+            let repo = Repository::new_verified(store, new.key, new.header.key_id).with_cak(cak);
             inner.phase = Phase::Unlocked {
                 repo,
                 header: new.header,
@@ -1230,4 +1292,188 @@ mod tests {
         assert_eq!(seen[0].1, VaultState::Unlocked);
         assert_eq!(seen[1].1, VaultState::Locked);
     }
+
+    use halo_core_model::{CredentialSecret, SecretText};
+    use halo_core_store::{RecordRow, RTYPE_CREDENTIAL};
+    use halo_core_sync::Payload;
+
+    fn seed_old_credential(c: &HaloCore, name: &str) -> Uuid {
+        let cred = Credential {
+            id: Uuid::new_v4(),
+            name: name.into(),
+            username: "admin".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new("pw"),
+            },
+        };
+        let mut inner = c.lock_inner().unwrap();
+        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+            unreachable!()
+        };
+        // A repository without a CAK writes the old format.
+        let plain = Repository::new_verified(
+            Store::open_in_memory().unwrap(),
+            repo.key().clone(),
+            repo.key_id(),
+        );
+        let row: RecordRow = plain
+            .seal_payload(
+                cred.id,
+                RTYPE_CREDENTIAL,
+                &Payload {
+                    r: serde_json::to_value(&cred).unwrap(),
+                    c: Default::default(),
+                },
+            )
+            .unwrap();
+        repo.store_mut().put_local(&row, 1).unwrap();
+        let gen = repo
+            .store()
+            .outbox_entry(cred.id)
+            .unwrap()
+            .unwrap()
+            .generation;
+        repo.store_mut().drop_outbox(cred.id, gen).unwrap();
+        cred.id
+    }
+
+    fn row_schema(c: &HaloCore, id: Uuid) -> (u32, bool) {
+        let mut inner = c.lock_inner().unwrap();
+        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+            unreachable!()
+        };
+        (
+            repo.store().get(id).unwrap().unwrap().schema,
+            repo.store().outbox_entry(id).unwrap().is_some(),
+        )
+    }
+
+    #[test]
+    fn unlocking_migrates_old_format_credentials_and_queues_them() {
+        let dir = tempfile::tempdir().unwrap();
+        let c = core(dir.path());
+        let key = c.create_vault("pw".into()).unwrap().key.bytes;
+        let ids: Vec<Uuid> = (0..3)
+            .map(|n| seed_old_credential(&c, &format!("c{n}")))
+            .collect();
+        assert!(ids.iter().all(|id| row_schema(&c, *id) == (2, false)));
+        drop(c);
+        let c = core(dir.path());
+        c.unlock_with_key(key).unwrap();
+        for id in &ids {
+            assert_eq!(
+                row_schema(&c, *id),
+                (halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION, true)
+            );
+        }
+        // They still resolve.
+        c.read(|_, creds| {
+            assert_eq!(creds.len(), 3);
+            assert!(creds.values().all(|x| x.username == "admin"));
+            Ok(())
+        })
+        .unwrap();
+    }
+
+    #[test]
+    fn migration_waits_for_the_initial_fetch_when_sync_is_awaiting_it() {
+        let dir = tempfile::tempdir().unwrap();
+        let c = core(dir.path());
+        let key = c.create_vault("pw".into()).unwrap().key.bytes;
+        let id = seed_old_credential(&c, "c");
+        {
+            let mut inner = c.lock_inner().unwrap();
+            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+                unreachable!()
+            };
+            repo.store_mut()
+                .meta_set(
+                    halo_core_store::sync_keys::PHASE,
+                    halo_core_store::sync_keys::PHASE_AWAITING,
+                )
+                .unwrap();
+        }
+        c.lock();
+        c.unlock_with_key(key).unwrap();
+        assert_eq!(row_schema(&c, id), (2, false));
+        c.clone().sync().initial_fetch_done().unwrap();
+        assert_eq!(
+            row_schema(&c, id),
+            (halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION, true)
+        );
+        c.read(|_, creds| {
+            assert!(creds.contains_key(&id));
+            Ok(())
+        })
+        .unwrap();
+    }
+
+    #[test]
+    fn a_new_credential_is_written_keyed() {
+        let (_dir, c) = unlocked_test_core();
+        let id = seed_old_credential(&c, "old");
+        let _ = id;
+        let mut inner = c.lock_inner().unwrap();
+        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+            unreachable!()
+        };
+        let cred = Credential {
+            id: Uuid::new_v4(),
+            name: "new".into(),
+            username: "u".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new("pw"),
+            },
+        };
+        repo.save_credential(&cred, 5).unwrap();
+        assert_eq!(
+            repo.store().get(cred.id).unwrap().unwrap().schema,
+            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+        );
+    }
+
+    #[test]
+    fn the_vault_name_round_trips_and_is_queued() {
+        let dir = tempfile::tempdir().unwrap();
+        let c = core(dir.path());
+        assert_eq!(kind(c.vault_name()), ErrorKind::Locked);
+        c.create_vault("pw".into()).unwrap();
+        assert_eq!(c.vault_name().unwrap(), None);
+        let recorder = Arc::new(Recorder {
+            core: Mutex::new(Some(Arc::downgrade(&c))),
+            seen: Mutex::new(Vec::new()),
+        });
+        c.set_listener(Some(recorder.clone() as Arc<dyn CoreListener>));
+        c.set_vault_name("  Home Lab ".into()).unwrap();
+        assert_eq!(c.vault_name().unwrap().as_deref(), Some("Home Lab"));
+        assert_eq!(recorder.seen.lock().unwrap().len(), 1);
+        assert!(recorder.seen.lock().unwrap()[0].0.vault);
+        {
+            let mut inner = c.lock_inner().unwrap();
+            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+                unreachable!()
+            };
+            assert!(repo
+                .store()
+                .outbox_entry(halo_core_store::VAULT_SETTINGS_RECORD_ID)
+                .unwrap()
+                .is_some());
+        }
+        c.lock();
+        assert_eq!(kind(c.set_vault_name("x".into())), ErrorKind::Locked);
+        c.unlock_with_passphrase("pw".into()).unwrap();
+        assert_eq!(c.vault_name().unwrap().as_deref(), Some("Home Lab"));
+    }
+
+    #[test]
+    fn bad_vault_names_are_rejected() {
+        let (_dir, c) = unlocked_test_core();
+        for bad in ["", "   ", &"x".repeat(101)] {
+            assert_eq!(kind(c.set_vault_name(bad.into())), ErrorKind::Invalid);
+        }
+        assert_eq!(c.vault_name().unwrap(), None);
+        c.set_vault_name("x".repeat(100)).unwrap();
+    }
 }
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
index 2d83e99..e2c8f0f 100644
--- a/crates/ffi/src/sync.rs
+++ b/crates/ffi/src/sync.rs
@@ -823,6 +823,14 @@ impl SyncEngine {
             if outcome == FetchOutcome::Active {
                 drain_into(inner, &mut fx)?;
             }
+            if matches!(outcome, FetchOutcome::Active | FetchOutcome::Uploading) {
+                // The zone's copies are merged: now re-seal old-format credentials.
+                if let Phase::Unlocked { repo, .. } = &mut inner.phase {
+                    if crate::halo_core::migrate_credentials_best_effort(repo, now_ms()) > 0 {
+                        fx.outbox = true;
+                    }
+                }
+            }
             Ok((outcome, fx))
         })
     }
@@ -1385,8 +1393,11 @@ impl SyncEngine {
             let json = remote.to_json();
             // Re-encryption and the header switch are one transaction; on
             // failure nothing on disk changed and the old repository stays.
-            repo.reseal_all(
+            // The copy is sealed keyed under the remote vault's own CAK.
+            let remote_cak = halo_core_vault::derive_cak(&key, remote.vault_id);
+            repo.reseal_all_with_cak(
                 Some((&key, remote.key_id)),
+                Some(remote_cak.clone()),
                 now,
                 &switch_meta(&json, &version),
             )
@@ -1405,7 +1416,7 @@ impl SyncEngine {
                 bytes: key.as_bytes().to_vec(),
             };
             let store = repo.into_store();
-            let mut repo = Repository::new_verified(store, key, remote.key_id);
+            let mut repo = Repository::new_verified(store, key, remote.key_id).with_cak(remote_cak);
             let (mut tree, mut credentials, mut status) = (tree, credentials, status);
             let loaded = repo
                 .drain_inbox(now)
diff --git a/crates/ffi/src/sync_e2e.rs b/crates/ffi/src/sync_e2e.rs
index 909192f..2eaadd2 100644
--- a/crates/ffi/src/sync_e2e.rs
+++ b/crates/ffi/src/sync_e2e.rs
@@ -674,7 +674,11 @@ fn token_schema_survives_sync_and_concurrent_edits() {
         .unwrap();
     mac.sync_with(&mut server);
     phone.sync_with(&mut server);
-    assert_eq!(server.records[&id].0.schema, 4);
+    // Keyed credentials sit at the keyed schema, which older builds also skip.
+    assert_eq!(
+        server.records[&id].0.schema,
+        halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+    );
     assert_eq!(mac.credentials(), phone.credentials());
     for (device, name, username) in [
         (&mac, Some("renamed".to_owned()), None),
@@ -699,7 +703,11 @@ fn token_schema_survives_sync_and_concurrent_edits() {
     mac.sync_with(&mut server);
     phone.sync_with(&mut server);
     mac.sync_with(&mut server);
-    assert_eq!(server.records[&id].0.schema, 4);
+    // Keyed credentials sit at the keyed schema, which older builds also skip.
+    assert_eq!(
+        server.records[&id].0.schema,
+        halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
+    );
     assert_eq!(mac.credentials(), phone.credentials());
     let credentials = mac.credentials();
     let token = &credentials[&Uuid::parse_str(&id).unwrap()];
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add Cargo.lock crates/core-model/src/lib.rs crates/core-model/src/settings.rs crates/core-store/src/apply.rs crates/core-store/src/lib.rs crates/core-store/src/repository.rs crates/core-sync/src/clocks.rs crates/core-sync/src/lib.rs crates/ffi/Cargo.toml crates/ffi/src/halo_core.rs crates/ffi/src/sync.rs crates/ffi/src/sync_e2e.rs
git commit -m "$(cat <<'MSG'
feat(ffi): attach CAK on unlock, migrate credentials, vault name record

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 4: `session` — one shared runtime

**Files:**
- Modify: `crates/ffi/src/halo_core.rs`
- Modify: `crates/session/src/manager.rs`
- Create: `crates/session/tests/shared_runtime.rs`

**Interfaces:**
- Consumes: nothing new. Produces: no signature change; `SessionManager::new()` uses a process-wide runtime.

Tests: two managers share the runtime; dropping one leaves the other's session running.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index cc0e2df..f584eed 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -109,7 +109,7 @@ pub(crate) struct Inner {
 pub struct HaloCore {
     inner: Mutex<Inner>,
     listener: Mutex<Option<Arc<dyn CoreListener>>>,
-    /// Created on the first `open_ssh`; owns the session runtime.
+    /// Created on the first `open_ssh`; sessions run on the process-wide runtime.
     sessions: OnceLock<halo_session::SessionManager>,
     /// Halo's data folder (snapshots go in `snapshots/` inside it).
     pub(crate) data_dir: PathBuf,
diff --git a/crates/session/src/manager.rs b/crates/session/src/manager.rs
index 936a6b6..1700f3e 100644
--- a/crates/session/src/manager.rs
+++ b/crates/session/src/manager.rs
@@ -1,4 +1,4 @@
-use std::sync::Arc;
+use std::sync::{Arc, OnceLock};
 
 use tokio::runtime::{Builder, Handle, Runtime};
 use tokio::sync::watch;
@@ -11,26 +11,40 @@ use crate::machine::{run, Command, Shared};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
-/// Owns the Tokio runtime every session runs on.
+/// The one runtime every `SessionManager::new()` in the process shares. It is
+/// never shut down: managers come and go with their vaults, sessions don't
+/// outlive their handles, and the worker threads idle when nothing runs.
+static RUNTIME: OnceLock<Runtime> = OnceLock::new();
+
+fn shared_runtime() -> std::io::Result<&'static Runtime> {
+    if let Some(runtime) = RUNTIME.get() {
+        return Ok(runtime);
+    }
+    let built = Builder::new_multi_thread()
+        .worker_threads(2)
+        .thread_name("halo-session")
+        .enable_all()
+        .build()?;
+    // Another thread may have won the race: use its runtime, discard ours.
+    if let Err(unused) = RUNTIME.set(built) {
+        unused.shutdown_background();
+    }
+    Ok(RUNTIME.get().expect("set above"))
+}
+
+/// Runs sessions on the process-wide runtime (or a test's own handle).
 pub struct SessionManager {
-    runtime: Option<Runtime>,
     handle: Handle,
     /// Bumped each time the network becomes available.
     network: watch::Sender<u64>,
 }
 
 impl SessionManager {
-    /// A manager with its own multi-threaded runtime.
+    /// A manager on the shared process-wide runtime (2 worker threads, named
+    /// `halo-session`), created on first use. Each manager has its own network signal.
     pub fn new() -> std::io::Result<Self> {
-        let runtime = Builder::new_multi_thread()
-            .worker_threads(2)
-            .thread_name("halo-session")
-            .enable_all()
-            .build()?;
-        let handle = runtime.handle().clone();
         Ok(Self {
-            runtime: Some(runtime),
-            handle,
+            handle: shared_runtime()?.handle().clone(),
             network: watch::channel(0).0,
         })
     }
@@ -38,7 +52,6 @@ impl SessionManager {
     /// A manager that runs sessions on an existing runtime (tests).
     pub fn with_handle(handle: Handle) -> Self {
         Self {
-            runtime: None,
             handle,
             network: watch::channel(0).0,
         }
@@ -80,14 +93,6 @@ impl SessionManager {
     }
 }
 
-impl Drop for SessionManager {
-    fn drop(&mut self) {
-        if let Some(runtime) = self.runtime.take() {
-            runtime.shutdown_background();
-        }
-    }
-}
-
 /// The UI's handle to one session. Dropping it closes the session.
 pub struct SessionHandle {
     cmds: halo_bounded_queue::Sender<Command>,
diff --git a/crates/session/tests/shared_runtime.rs b/crates/session/tests/shared_runtime.rs
new file mode 100644
index 0000000..b5fc876
--- /dev/null
+++ b/crates/session/tests/shared_runtime.rs
@@ -0,0 +1,83 @@
+//! Every `SessionManager::new()` in the process shares one runtime.
+
+use std::sync::{Arc, Mutex};
+use std::time::Duration;
+
+use halo_session::{
+    ConnectCtx, ConnectError, Driver, ReadEvent, Reader, SessionEvent, SessionManager,
+    SessionState, TermSize, Writer,
+};
+use tokio::sync::mpsc;
+use tokio::time::timeout;
+
+struct Scripted(Arc<Mutex<Option<mpsc::UnboundedReceiver<ReadEvent>>>>);
+struct Feed(mpsc::UnboundedReceiver<ReadEvent>);
+struct Sink;
+
+impl Driver for Scripted {
+    type Reader = Feed;
+    type Writer = Sink;
+
+    async fn connect(&mut self, _ctx: ConnectCtx<'_>) -> Result<(Feed, Sink), ConnectError> {
+        let rx = self.0.lock().unwrap().take().expect("one connect");
+        Ok((Feed(rx), Sink))
+    }
+}
+
+impl Reader for Feed {
+    async fn next(&mut self) -> ReadEvent {
+        self.0.recv().await.unwrap_or(ReadEvent::Lost)
+    }
+}
+
+impl Writer for Sink {
+    async fn write(&mut self, _data: Vec<u8>) {}
+    async fn resize(&mut self, _size: TermSize) {}
+    async fn close(&mut self) {}
+}
+
+#[test]
+fn managers_share_one_runtime() {
+    let a = SessionManager::new().unwrap();
+    let b = SessionManager::new().unwrap();
+    assert_eq!(a.runtime().id(), b.runtime().id());
+    // A spawned task runs on a worker thread of the shared runtime.
+    let worker = a.runtime().block_on(async {
+        tokio::spawn(async { std::thread::current().name().map(str::to_owned) })
+            .await
+            .unwrap()
+    });
+    assert_eq!(worker.as_deref(), Some("halo-session"));
+}
+
+#[test]
+fn dropping_a_manager_leaves_sessions_on_another_running() {
+    let a = SessionManager::new().unwrap();
+    let b = SessionManager::new().unwrap();
+    let (tx, rx) = mpsc::unbounded_channel();
+    let handle = b.open(Scripted(Arc::new(Mutex::new(Some(rx)))), TermSize::DEFAULT);
+    let rt = b.runtime().clone();
+    rt.block_on(async {
+        loop {
+            let e = timeout(Duration::from_secs(5), handle.next_event())
+                .await
+                .expect("connects");
+            if e == SessionEvent::State(SessionState::Connected) {
+                break;
+            }
+        }
+    });
+    drop(a);
+    tx.send(ReadEvent::Data(b"still alive".to_vec())).unwrap();
+    let got = rt.block_on(async {
+        loop {
+            let e = timeout(Duration::from_secs(5), handle.next_event())
+                .await
+                .expect("an event after the other manager dropped");
+            if matches!(e, SessionEvent::Output(_)) {
+                return e;
+            }
+        }
+    });
+    assert_eq!(got, SessionEvent::Output(b"still alive".to_vec()));
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add crates/ffi/src/halo_core.rs crates/session/src/manager.rs crates/session/tests/shared_runtime.rs
git commit -m "$(cat <<'MSG'
feat(session): share one process-wide runtime across managers

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 5: `ffi` — `VaultRegistry`, the upgrade move and backups

**Files:**
- Modify: `Cargo.lock`
- Modify: `crates/core-vault/src/header.rs`
- Modify: `crates/core-vault/src/lib.rs`
- Modify: `crates/ffi/Cargo.toml`
- Modify: `crates/ffi/src/halo_core.rs`
- Modify: `crates/ffi/src/lib.rs`
- Create: `crates/ffi/src/registry.rs`
- Modify: `crates/session/src/manager.rs`
- Modify: `crates/session/tests/shared_runtime.rs`

**Interfaces:**
- Consumes: Tasks 1–4. Produces: `create_vault_with_id` (core-vault); `SessionManager::close_all()`; UniFFI `VaultRegistry` with `open(root_dir)`, `vaults() -> Vec<VaultEntry>`, `core(id) -> Arc<HaloCore>`, `create_local(name)`, `add_icloud()`, `rename(id, name)`, `set_cached_name(id, name)`, `reorder(ids)`, `remove(id, delete_data)`, `add_from_backup(path) -> BackupAdd`, `add_from_backup_keep_both(path) -> VaultEntry`; records `VaultEntry { id, kind, name, order }`, `VaultKind { Icloud, Local }`, `BackupAdd { Added { entry }, AlreadyRegistered { existing_id } }`.

Tests: registry create, rename, reorder and remove persist; a second iCloud entry is refused; the upgrade move from the old layout (sync on and off) keeps credentials and unlock working; a crash at each step resumes; a never-set-up store is cleared; a damaged or unopenable store is moved, registered and reported by `core(id)`; backup clash and Keep Both; `remove` closes sessions and deletes data; dropping a manager closes its sessions.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/Cargo.lock b/Cargo.lock
index fab482a..444210a 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1546,6 +1546,7 @@ dependencies = [
  "halo-ssh-testserver",
  "halo-vnc-testserver",
  "rusqlite",
+ "serde",
  "serde_json",
  "tempfile",
  "thiserror 2.0.21",
diff --git a/crates/core-vault/src/header.rs b/crates/core-vault/src/header.rs
index f55fe6b..440b85e 100644
--- a/crates/core-vault/src/header.rs
+++ b/crates/core-vault/src/header.rs
@@ -172,11 +172,20 @@ fn unwrap(
 }
 
 pub fn create_vault(passphrase: &str, kdf: KdfParams) -> Result<NewVault, VaultError> {
+    create_vault_with_id(passphrase, kdf, Uuid::new_v4())
+}
+
+/// Like `create_vault`, for a vault whose id was chosen beforehand (the app's
+/// vault registry names the folder after it).
+pub fn create_vault_with_id(
+    passphrase: &str,
+    kdf: KdfParams,
+    vault_id: Uuid,
+) -> Result<NewVault, VaultError> {
     let passphrase = normalize_new(passphrase)?;
     kdf.check_create()?;
     let key = VaultKey::generate();
     let recovery_key = RecoveryKey::generate();
-    let vault_id = Uuid::new_v4();
     let passphrase_salt = random_salt();
     let recovery_salt = random_salt();
     let pkek = derive_kek(passphrase.as_bytes(), &passphrase_salt, kdf)?;
@@ -399,6 +408,15 @@ mod tests {
         );
     }
 
+    #[test]
+    fn create_with_id_uses_that_id_and_unlocks() {
+        let id = Uuid::new_v4();
+        let v = create_vault_with_id("pw", KDF, id).unwrap();
+        assert_eq!(v.header.vault_id, id);
+        assert!(v.header.unlock_with_passphrase("pw").is_ok());
+        assert_ne!(create_vault("pw", KDF).unwrap().header.vault_id, id);
+    }
+
     #[test]
     fn create_accepts_minimum() {
         assert!(create_vault("pw", KdfParams::MIN_CREATE).is_ok());
diff --git a/crates/core-vault/src/lib.rs b/crates/core-vault/src/lib.rs
index 4ba851e..eb85146 100644
--- a/crates/core-vault/src/lib.rs
+++ b/crates/core-vault/src/lib.rs
@@ -12,6 +12,8 @@ pub use credential_key::{
 };
 pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
 pub use error::VaultError;
-pub use header::{create_vault, KdfParams, NewVault, VaultHeader, HEADER_VERSION};
+pub use header::{
+    create_vault, create_vault_with_id, KdfParams, NewVault, VaultHeader, HEADER_VERSION,
+};
 pub use key::VaultKey;
 pub use recovery::RecoveryKey;
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index d9e51b3..2901b28 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -27,11 +27,12 @@ uniffi.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
 uuid.workspace = true
+serde.workspace = true
+serde_json.workspace = true
 
 [dev-dependencies]
 rusqlite.workspace = true
 halo-core-sync.workspace = true
-serde_json.workspace = true
 halo-core-vault = { workspace = true, features = ["test-support"] }
 halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index f584eed..d4fe258 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -7,7 +7,7 @@ use std::time::{SystemTime, UNIX_EPOCH};
 use halo_core_model::{Credential, Tree, VaultSettings};
 use halo_core_store::{Repository, Store, SNAPSHOT_PREFIX};
 use halo_core_vault::{
-    create_vault, derive_cak, KdfParams, RecoveryKey, VaultError, VaultHeader, VaultKey,
+    create_vault_with_id, derive_cak, KdfParams, RecoveryKey, VaultError, VaultHeader, VaultKey,
 };
 use uuid::Uuid;
 use zeroize::{Zeroize, Zeroizing};
@@ -111,6 +111,9 @@ pub struct HaloCore {
     listener: Mutex<Option<Arc<dyn CoreListener>>>,
     /// Created on the first `open_ssh`; sessions run on the process-wide runtime.
     sessions: OnceLock<halo_session::SessionManager>,
+    /// The vault id `create_vault` gives a new vault, set by the registry so
+    /// the folder name and the header agree. Random when unset.
+    pub(crate) intended_vault_id: OnceLock<Uuid>,
     /// Halo's data folder (snapshots go in `snapshots/` inside it).
     pub(crate) data_dir: PathBuf,
     pub(crate) sync_listener: Mutex<Option<Arc<dyn crate::sync::SyncListener>>>,
@@ -196,6 +199,7 @@ impl HaloCore {
             inner: Mutex::new(Inner { phase, kdf }),
             listener: Mutex::new(None),
             sessions: OnceLock::new(),
+            intended_vault_id: OnceLock::new(),
             data_dir: data_dir.to_path_buf(),
             sync_listener: Mutex::new(None),
             proxmox_seen: Mutex::new(HashMap::new()),
@@ -519,6 +523,22 @@ impl HaloCore {
         self.sessions.get()
     }
 
+    /// Ends every session this core opened. Locking does not (sessions keep
+    /// running on their own connections); removing a vault does.
+    pub(crate) fn close_sessions(&self) {
+        if let Some(m) = self.sessions.get() {
+            m.close_all();
+        }
+    }
+
+    /// The vault id from the header (plaintext), if the vault exists.
+    pub(crate) fn header_vault_id(&self) -> Option<Uuid> {
+        match &self.lock_inner().ok()?.phase {
+            Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => Some(header.vault_id),
+            _ => None,
+        }
+    }
+
     /// The session manager, created on first use.
     pub(crate) fn session_manager(&self) -> Result<&halo_session::SessionManager, HaloError> {
         if let Some(m) = self.sessions.get() {
@@ -621,7 +641,12 @@ impl HaloCore {
                 _ => return Err(HaloError::invalid("A vault already exists.")),
             }
         };
-        let created = create_vault(&passphrase, kdf);
+        let vault_id = self
+            .intended_vault_id
+            .get()
+            .copied()
+            .unwrap_or_else(Uuid::new_v4);
+        let created = create_vault_with_id(&passphrase, kdf, vault_id);
         drop(passphrase);
         let new = created.map_err(HaloError::from_vault)?;
         let mut info = NewVaultInfo {
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index a360060..0b7d203 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -16,6 +16,7 @@ mod keys;
 mod pikvm;
 mod proxmox;
 mod rdp;
+mod registry;
 mod session;
 mod sync;
 #[cfg(test)]
@@ -39,6 +40,7 @@ pub use inspector::{
 pub use keys::SshPublicKeyInfo;
 pub use pikvm::pikvm_untypable_characters;
 pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, ServerCertificate};
+pub use registry::{BackupAdd, VaultEntry, VaultKind, VaultRegistry};
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
new file mode 100644
index 0000000..86afa91
--- /dev/null
+++ b/crates/ffi/src/registry.rs
@@ -0,0 +1,1026 @@
+//! The app's list of vaults: one `HaloCore` per entry, each in its own folder.
+//!
+//! Layout under the root folder:
+//!
+//! ```text
+//! vaults.json                 { "version": 1, "vaults": [{ id, kind, name, order }] }
+//! vaults/<entry id>/          halo.sqlite (+ -wal, -shm), snapshots/, halo.pre-vN.bak
+//! ```
+//!
+//! `vaults.json` is device-local and never synced; `name` is a plaintext cache
+//! so a locked sidebar can show names. The real name is the encrypted
+//! `vault_settings` record.
+//!
+//! **Entry id versus the header's `vault_id`.** The entry id is the folder name
+//! and the app's key for the vault (Keychain account, session tabs). It equals
+//! the header's `vault_id` for upgraded installs, new local vaults (the core is
+//! told the id before `create_vault`) and backups added as themselves. It
+//! differs for "keep both" restores (a fresh id, the header keeps the old one)
+//! and for the iCloud vault, whose header arrives from the remote on join.
+//! Never assume they match: ask the registry.
+//!
+//! Like the other synchronous FFI work, these calls touch the disk and must
+//! not run on the UI thread.
+
+use std::collections::HashMap;
+use std::fs;
+use std::io::Write;
+use std::path::{Path, PathBuf};
+use std::sync::{Arc, Mutex, MutexGuard};
+
+use halo_core_model::VaultSettings;
+use halo_core_store::{check_backup, Store, META_HEADER};
+use halo_core_vault::{KdfParams, VaultHeader};
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::{HaloCore, VaultState};
+
+const REGISTRY_FILE: &str = "vaults.json";
+const VAULTS_DIR: &str = "vaults";
+const DB_FILE: &str = "halo.sqlite";
+const FORMAT_VERSION: u32 = 1;
+const DEFAULT_NAME: &str = "Halo";
+/// The entry id for an old install whose database or header can't be read, when
+/// no half-finished move names a folder. Fixed, so a crashed move resumes into
+/// the same folder. Its bytes spell "halo" and "legacy".
+const LEGACY_VAULT_ID: Uuid = Uuid::from_u128(0x6861_6c6f_0000_4000_8000_6c65_6761_6379);
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
+#[serde(rename_all = "lowercase")]
+pub enum VaultKind {
+    Icloud,
+    Local,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
+pub struct VaultEntry {
+    /// Folder name and the app's key for this vault (a UUID string).
+    pub id: String,
+    pub kind: VaultKind,
+    /// Plaintext cache of the vault's name.
+    pub name: String,
+    /// Position in the sidebar, 0 first.
+    pub order: u32,
+}
+
+/// What `add_from_backup` did.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
+pub enum BackupAdd {
+    Added {
+        entry: VaultEntry,
+    },
+    /// A registered vault already has this backup's vault id. Offer Replace
+    /// (`HaloCore::restore_backup` on that vault) or Keep Both
+    /// (`add_from_backup_keep_both`).
+    AlreadyRegistered {
+        existing_id: String,
+    },
+}
+
+#[derive(Serialize, Deserialize)]
+struct RegistryFile {
+    version: u32,
+    vaults: Vec<VaultEntry>,
+}
+
+struct State {
+    entries: Vec<VaultEntry>,
+    cores: HashMap<String, Arc<HaloCore>>,
+}
+
+#[derive(uniffi::Object)]
+pub struct VaultRegistry {
+    root: PathBuf,
+    kdf: KdfParams,
+    state: Mutex<State>,
+}
+
+fn storage(message: impl Into<String>) -> HaloError {
+    HaloError::new(ErrorKind::Storage, message, true)
+}
+
+fn corrupt_registry() -> HaloError {
+    HaloError::new(
+        ErrorKind::Corrupt,
+        "Halo's list of vaults is damaged.",
+        false,
+    )
+}
+
+fn vault_dir(root: &Path, id: &str) -> PathBuf {
+    root.join(VAULTS_DIR).join(id)
+}
+
+fn registry_path(root: &Path) -> PathBuf {
+    root.join(REGISTRY_FILE)
+}
+
+/// Writes `vaults.json` atomically: temp file, fsync, rename, fsync of the folder.
+fn write_registry(root: &Path, entries: &[VaultEntry]) -> Result<(), HaloError> {
+    let file = RegistryFile {
+        version: FORMAT_VERSION,
+        vaults: entries.to_vec(),
+    };
+    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| corrupt_registry())?;
+    fs::create_dir_all(root).map_err(HaloError::io)?;
+    let tmp = root.join("vaults.json.tmp");
+    let write = || -> std::io::Result<()> {
+        let mut f = fs::File::create(&tmp)?;
+        f.write_all(&bytes)?;
+        f.sync_all()?;
+        fs::rename(&tmp, registry_path(root))?;
+        // Best effort: not every platform can fsync a directory.
+        if let Ok(dir) = fs::File::open(root) {
+            let _ = dir.sync_all();
+        }
+        Ok(())
+    };
+    write().map_err(|e| {
+        let _ = fs::remove_file(&tmp);
+        HaloError::io(e)
+    })
+}
+
+fn read_registry(root: &Path) -> Result<Option<Vec<VaultEntry>>, HaloError> {
+    let bytes = match fs::read(registry_path(root)) {
+        Ok(b) => b,
+        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
+        Err(e) => return Err(HaloError::io(e)),
+    };
+    let file: RegistryFile = serde_json::from_slice(&bytes).map_err(|_| corrupt_registry())?;
+    if file.version > FORMAT_VERSION {
+        return Err(HaloError::new(
+            ErrorKind::Corrupt,
+            "Halo's list of vaults is from a newer version of Halo.",
+            false,
+        ));
+    }
+    // Ids become folder names: only UUIDs, never a path.
+    if file.vaults.iter().any(|e| Uuid::parse_str(&e.id).is_err()) {
+        return Err(corrupt_registry());
+    }
+    let mut entries = file.vaults;
+    entries.sort_by_key(|e| e.order);
+    Ok(Some(entries))
+}
+
+fn renumber(entries: &mut [VaultEntry]) {
+    for (i, e) in entries.iter_mut().enumerate() {
+        e.order = i as u32;
+    }
+}
+
+// --- the upgrade move (spec section 6) -------------------------------------
+
+/// Files that belong to a vault, next to `halo.sqlite` in the old layout.
+fn is_vault_file(name: &str) -> bool {
+    matches!(
+        name,
+        "halo.sqlite" | "halo.sqlite-wal" | "halo.sqlite-shm" | "snapshots"
+    ) || (name.starts_with("halo.pre-v") && name.ends_with(".bak"))
+}
+
+fn remove_if_exists(path: &Path) -> Result<(), HaloError> {
+    match fs::remove_file(path) {
+        Ok(()) => Ok(()),
+        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
+        Err(e) => Err(HaloError::io(e)),
+    }
+}
+
+/// The only folder under `vaults/` holding a database: where an interrupted
+/// move was going. No registry exists yet, so no other vault can.
+fn interrupted_target(root: &Path) -> Option<(String, PathBuf)> {
+    let mut found = fs::read_dir(root.join(VAULTS_DIR)).ok()?.filter_map(|e| {
+        let e = e.ok()?;
+        let id = e.file_name().into_string().ok()?;
+        Uuid::parse_str(&id).ok()?;
+        e.path().join(DB_FILE).exists().then(|| (id, e.path()))
+    });
+    let first = found.next()?;
+    found.next().is_none().then_some(first)
+}
+
+/// The only folder under `vaults/` named like a vault id, if there is exactly one.
+fn single_vault_folder(root: &Path) -> Option<Uuid> {
+    let mut found = fs::read_dir(root.join(VAULTS_DIR))
+        .ok()?
+        .filter_map(|e| Uuid::parse_str(&e.ok()?.file_name().into_string().ok()?).ok());
+    let first = found.next()?;
+    found.next().is_none().then_some(first)
+}
+
+/// Moves an old single-vault install into `vaults/<id>/` and writes
+/// `vaults.json` last. Every step is a rename of something that is either at
+/// the root or already moved, so running it again after a crash finishes it.
+fn upgrade_layout(root: &Path) -> Result<Option<Vec<VaultEntry>>, HaloError> {
+    let old_db = root.join(DB_FILE);
+    let (id, target) = if old_db.exists() {
+        // Opening replays any -wal and checkpoints it away on close. A file
+        // that won't open (damaged, or from a newer Halo) is still moved, never
+        // deleted: the vault then fails to open on its own and the app shows it
+        // as "Can't open" while the others work.
+        let header = Store::open(&old_db)
+            .and_then(|store| store.meta_get(META_HEADER))
+            .ok();
+        let id = match header {
+            // Installed but never set up: nothing to keep.
+            Some(None) => {
+                for name in ["halo.sqlite", "halo.sqlite-wal", "halo.sqlite-shm"] {
+                    remove_if_exists(&root.join(name))?;
+                }
+                write_registry(root, &[])?;
+                return Ok(Some(Vec::new()));
+            }
+            Some(Some(header)) => VaultHeader::from_json(&header).map(|h| h.vault_id).ok(),
+            None => None,
+        };
+        // Without a readable header the id must not change between attempts, or a
+        // crash part way would strand files in two folders: reuse the one folder
+        // an earlier attempt made, else the fixed legacy id.
+        let id = id
+            .or_else(|| single_vault_folder(root))
+            .unwrap_or(LEGACY_VAULT_ID)
+            .to_string();
+        let target = vault_dir(root, &id);
+        (id, target)
+    } else if let Some(found) = interrupted_target(root) {
+        found
+    } else {
+        return Ok(None);
+    };
+    fs::create_dir_all(&target).map_err(HaloError::io)?;
+    // The database moves last, so "halo.sqlite at the root" still means "unfinished"
+    // and the id can be read again.
+    let mut names: Vec<String> = fs::read_dir(root)
+        .map_err(HaloError::io)?
+        .filter_map(|e| e.ok()?.file_name().into_string().ok())
+        .filter(|n| is_vault_file(n) && n != DB_FILE)
+        .collect();
+    names.sort();
+    for name in names {
+        fs::rename(root.join(&name), target.join(&name)).map_err(HaloError::io)?;
+    }
+    if old_db.exists() {
+        fs::rename(&old_db, target.join(DB_FILE)).map_err(HaloError::io)?;
+    }
+    // A database that can't be opened is registered as Local; it opens (or
+    // reports why not) when the vault is used.
+    let kind = match Store::open(&target.join(DB_FILE))
+        .and_then(|store| store.meta_get(halo_core_store::sync_keys::PHASE))
+    {
+        Ok(Some(p)) if p != halo_core_store::sync_keys::PHASE_OFF => VaultKind::Icloud,
+        _ => VaultKind::Local,
+    };
+    let entries = vec![VaultEntry {
+        id,
+        kind,
+        name: DEFAULT_NAME.to_owned(),
+        order: 0,
+    }];
+    write_registry(root, &entries)?;
+    Ok(Some(entries))
+}
+
+// --- the registry ------------------------------------------------------------
+
+impl VaultRegistry {
+    pub(crate) fn open_with_kdf(root: &Path, kdf: KdfParams) -> Result<Arc<Self>, HaloError> {
+        fs::create_dir_all(root).map_err(HaloError::io)?;
+        let entries = match read_registry(root)? {
+            Some(entries) => entries,
+            None => upgrade_layout(root)?.unwrap_or_default(),
+        };
+        Ok(Arc::new(Self {
+            root: root.to_path_buf(),
+            kdf,
+            state: Mutex::new(State {
+                entries,
+                cores: HashMap::new(),
+            }),
+        }))
+    }
+
+    fn state(&self) -> Result<MutexGuard<'_, State>, HaloError> {
+        self.state.lock().map_err(|_| {
+            HaloError::new(
+                ErrorKind::Unexpected,
+                "Halo's vault list failed. Restart Halo.",
+                false,
+            )
+        })
+    }
+
+    /// The cached core for `id`, opened on first use.
+    fn core_in(&self, state: &mut State, id: &str) -> Result<Arc<HaloCore>, HaloError> {
+        if let Some(core) = state.cores.get(id) {
+            return Ok(core.clone());
+        }
+        if !state.entries.iter().any(|e| e.id == id) {
+            return Err(HaloError::not_found());
+        }
+        let core = HaloCore::open_with_kdf(&vault_dir(&self.root, id), self.kdf)?;
+        if let Ok(vault_id) = Uuid::parse_str(id) {
+            let _ = core.intended_vault_id.set(vault_id);
+        }
+        state.cores.insert(id.to_owned(), core.clone());
+        Ok(core)
+    }
+
+    /// Adds `entry` (already last in `entries` order) and persists. On failure
+    /// the in-memory list is unchanged.
+    fn push_entry(
+        &self,
+        state: &mut State,
+        id: String,
+        kind: VaultKind,
+        name: String,
+    ) -> Result<VaultEntry, HaloError> {
+        let entry = VaultEntry {
+            id,
+            kind,
+            name,
+            order: state.entries.len() as u32,
+        };
+        let mut next = state.entries.clone();
+        next.push(entry.clone());
+        write_registry(&self.root, &next)?;
+        state.entries = next;
+        Ok(entry)
+    }
+
+    fn save(&self, state: &mut State, mut next: Vec<VaultEntry>) -> Result<(), HaloError> {
+        renumber(&mut next);
+        write_registry(&self.root, &next)?;
+        state.entries = next;
+        Ok(())
+    }
+
+    /// The vault id each registered vault's header carries (not the entry id).
+    fn header_ids(&self, state: &mut State) -> Vec<(String, Uuid)> {
+        let ids: Vec<String> = state.entries.iter().map(|e| e.id.clone()).collect();
+        ids.into_iter()
+            .filter_map(|id| {
+                let core = self.core_in(state, &id).ok()?;
+                let header = core.header_vault_id().or_else(|| Uuid::parse_str(&id).ok());
+                header.map(|h| (id, h))
+            })
+            .collect()
+    }
+
+    fn add_restored(
+        &self,
+        state: &mut State,
+        id: Uuid,
+        path: &str,
+    ) -> Result<VaultEntry, HaloError> {
+        let id = id.to_string();
+        let dir = vault_dir(&self.root, &id);
+        let result = (|| {
+            let core = HaloCore::open_with_kdf(&dir, self.kdf)?;
+            core.restore_backup(path.to_owned())?;
+            let entry =
+                self.push_entry(state, id.clone(), VaultKind::Local, DEFAULT_NAME.into())?;
+            state.cores.insert(id.clone(), core);
+            Ok(entry)
+        })();
+        if result.is_err() {
+            state.cores.remove(&id);
+            let _ = fs::remove_dir_all(&dir);
+        }
+        result
+    }
+}
+
+fn backup_vault_id(path: &str) -> Result<Uuid, HaloError> {
+    let header = check_backup(Path::new(path)).map_err(|e| match e {
+        halo_core_store::StoreError::TooNew { .. } => {
+            HaloError::invalid("This backup was made by a newer version of Halo.")
+        }
+        other => HaloError::from_store(other),
+    })?;
+    VaultHeader::from_json(&header)
+        .map(|h| h.vault_id)
+        .map_err(|_| HaloError::invalid("That file isn't a Halo backup."))
+}
+
+fn clean_name(name: &str) -> Result<String, HaloError> {
+    VaultSettings::normalize_name(name)
+        .ok_or_else(|| HaloError::invalid("A vault name is 1 to 100 characters."))
+}
+
+#[uniffi::export]
+impl VaultRegistry {
+    /// Opens Halo's root folder: reads `vaults.json`, first moving an old
+    /// single-vault install into place (resuming an interrupted move).
+    #[uniffi::constructor]
+    pub fn open(root_dir: String) -> Result<Arc<Self>, HaloError> {
+        Self::open_with_kdf(Path::new(&root_dir), KdfParams::DEFAULT)
+    }
+
+    /// Registered vaults in sidebar order.
+    pub fn vaults(&self) -> Vec<VaultEntry> {
+        self.state().map(|s| s.entries.clone()).unwrap_or_default()
+    }
+
+    /// The vault's core, opened on first use. Every call returns the same core.
+    pub fn core(&self, id: String) -> Result<Arc<HaloCore>, HaloError> {
+        let mut state = self.state()?;
+        self.core_in(&mut state, &id)
+    }
+
+    /// Registers a new Local vault and its folder. The caller then calls
+    /// `create_vault(passphrase)` on `core(entry.id)`; the vault's header id
+    /// is the entry id.
+    pub fn create_local(&self, name: String) -> Result<VaultEntry, HaloError> {
+        let name = clean_name(&name)?;
+        let mut state = self.state()?;
+        let id = Uuid::new_v4().to_string();
+        let dir = vault_dir(&self.root, &id);
+        fs::create_dir_all(&dir).map_err(HaloError::io)?;
+        match self.push_entry(&mut state, id.clone(), VaultKind::Local, name) {
+            Ok(entry) => Ok(entry),
+            Err(e) => {
+                let _ = fs::remove_dir_all(&dir);
+                Err(e)
+            }
+        }
+    }
+
+    /// Registers the iCloud vault (refused with `Invalid` if one exists). The
+    /// caller then creates or joins it on `core(entry.id)` with the sync
+    /// engine; a joined vault's header id comes from the remote, so it differs
+    /// from the entry id.
+    pub fn add_icloud(&self) -> Result<VaultEntry, HaloError> {
+        let mut state = self.state()?;
+        if state.entries.iter().any(|e| e.kind == VaultKind::Icloud) {
+            return Err(HaloError::invalid("There is already an iCloud vault."));
+        }
+        let id = Uuid::new_v4().to_string();
+        let dir = vault_dir(&self.root, &id);
+        fs::create_dir_all(&dir).map_err(HaloError::io)?;
+        match self.push_entry(&mut state, id, VaultKind::Icloud, DEFAULT_NAME.into()) {
+            Ok(entry) => Ok(entry),
+            Err(e) => {
+                let _ = fs::remove_dir_all(&dir);
+                Err(e)
+            }
+        }
+    }
+
+    /// Renames the vault: the plaintext cache, and the encrypted record too
+    /// when the vault is unlocked (otherwise `set_cached_name` is all there is).
+    pub fn rename(&self, id: String, name: String) -> Result<(), HaloError> {
+        let name = clean_name(&name)?;
+        let mut state = self.state()?;
+        let core = self.core_in(&mut state, &id)?;
+        let mut next = state.entries.clone();
+        next.iter_mut()
+            .find(|e| e.id == id)
+            .ok_or_else(HaloError::not_found)?
+            .name = name.clone();
+        let previous = state.entries.clone();
+        // The registry first: if the encrypted record then fails, put it back,
+        // so a failure leaves both names as they were.
+        self.save(&mut state, next)?;
+        if core.state() == VaultState::Unlocked {
+            if let Err(e) = core.set_vault_name(name) {
+                let _ = write_registry(&self.root, &previous);
+                state.entries = previous;
+                return Err(e);
+            }
+        }
+        Ok(())
+    }
+
+    /// Updates only the plaintext cache, for when the synced name arrives.
+    pub fn set_cached_name(&self, id: String, name: String) -> Result<(), HaloError> {
+        let name = clean_name(&name)?;
+        let mut state = self.state()?;
+        let mut next = state.entries.clone();
+        let entry = next
+            .iter_mut()
+            .find(|e| e.id == id)
+            .ok_or_else(HaloError::not_found)?;
+        if entry.name == name {
+            return Ok(());
+        }
+        entry.name = name;
+        self.save(&mut state, next)
+    }
+
+    /// Sets the sidebar order. `ids` must list every registered vault once.
+    pub fn reorder(&self, ids: Vec<String>) -> Result<(), HaloError> {
+        let mut state = self.state()?;
+        let mut sorted = ids.clone();
+        sorted.sort();
+        let mut have: Vec<String> = state.entries.iter().map(|e| e.id.clone()).collect();
+        have.sort();
+        if sorted != have {
+            return Err(HaloError::invalid("List every vault exactly once."));
+        }
+        let next = ids
+            .iter()
+            .filter_map(|id| state.entries.iter().find(|e| e.id == *id).cloned())
+            .collect();
+        self.save(&mut state, next)
+    }
+
+    /// Removes the vault from the list: locks it, ends its sessions, and drops
+    /// the core from the cache (a caller still holding the core keeps a locked
+    /// one). With `delete_data` the folder is deleted too.
+    pub fn remove(&self, id: String, delete_data: bool) -> Result<(), HaloError> {
+        let mut state = self.state()?;
+        if !state.entries.iter().any(|e| e.id == id) {
+            return Err(HaloError::not_found());
+        }
+        let next: Vec<VaultEntry> = state
+            .entries
+            .iter()
+            .filter(|e| e.id != id)
+            .cloned()
+            .collect();
+        let core = state.cores.get(&id).cloned();
+        self.save(&mut state, next)?;
+        state.cores.remove(&id);
+        if let Some(core) = core {
+            core.lock();
+            core.close_sessions();
+        }
+        if delete_data {
+            match fs::remove_dir_all(vault_dir(&self.root, &id)) {
+                Ok(()) => {}
+                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
+                Err(e) => return Err(storage(format!("Couldn't delete the vault's data: {e}"))),
+            }
+        }
+        Ok(())
+    }
+
+    /// Adds the backup at `path` as a new Local vault under its own vault id,
+    /// leaving it locked. If a registered vault already has that vault id,
+    /// nothing is added and `AlreadyRegistered` names it.
+    pub fn add_from_backup(&self, path: String) -> Result<BackupAdd, HaloError> {
+        let backup_id = backup_vault_id(&path)?;
+        let mut state = self.state()?;
+        if let Some((existing, _)) = self
+            .header_ids(&mut state)
+            .into_iter()
+            .find(|(_, header)| *header == backup_id)
+        {
+            return Ok(BackupAdd::AlreadyRegistered {
+                existing_id: existing,
+            });
+        }
+        // The entry id is the header id, unless a folder of that name is taken.
+        let id = if state.entries.iter().any(|e| e.id == backup_id.to_string()) {
+            Uuid::new_v4()
+        } else {
+            backup_id
+        };
+        self.add_restored(&mut state, id, &path)
+            .map(|entry| BackupAdd::Added { entry })
+    }
+
+    /// Adds the backup as a Local vault under a fresh entry id even though a
+    /// registered vault shares its vault id. Its passphrase is the backup's.
+    pub fn add_from_backup_keep_both(&self, path: String) -> Result<VaultEntry, HaloError> {
+        backup_vault_id(&path)?;
+        let mut state = self.state()?;
+        self.add_restored(&mut state, Uuid::new_v4(), &path)
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::credentials::{CredentialInput, SecretInput};
+    use crate::halo_core::VaultState;
+
+    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;
+
+    fn open(root: &Path) -> Arc<VaultRegistry> {
+        VaultRegistry::open_with_kdf(root, KDF).unwrap()
+    }
+
+    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
+        r.err().expect("expected an error").kind()
+    }
+
+    fn add_credential(core: &HaloCore, name: &str) {
+        core.create_credential(CredentialInput {
+            name: name.into(),
+            username: "root".into(),
+            domain: None,
+            secret: SecretInput::Password {
+                password: "hunter2".into(),
+            },
+        })
+        .unwrap();
+    }
+
+    /// An install from before multiple vaults: everything at the root.
+    fn old_layout(root: &Path, sync_phase: Option<&str>) -> Uuid {
+        let core = HaloCore::open_with_kdf(root, KDF).unwrap();
+        core.create_vault("pw".into()).unwrap();
+        add_credential(&core, "Old key");
+        core.snapshot_if_due().unwrap();
+        let id = core.header_vault_id().unwrap();
+        drop(core);
+        if let Some(phase) = sync_phase {
+            let conn = rusqlite::Connection::open(root.join(DB_FILE)).unwrap();
+            conn.execute(
+                "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync_phase', ?1)",
+                [phase.as_bytes()],
+            )
+            .unwrap();
+        }
+        std::fs::write(root.join("halo.pre-v1.bak"), b"old backup").unwrap();
+        id
+    }
+
+    fn assert_moved(root: &Path, id: Uuid, expect: VaultKind) {
+        let reg = open(root);
+        let vaults = reg.vaults();
+        assert_eq!(vaults.len(), 1);
+        assert_eq!(vaults[0].id, id.to_string());
+        assert_eq!(vaults[0].kind, expect);
+        assert_eq!(vaults[0].name, "Halo");
+        for gone in ["halo.sqlite", "snapshots", "halo.pre-v1.bak"] {
+            assert!(!root.join(gone).exists(), "{gone} left at the root");
+        }
+        let dir = root.join("vaults").join(id.to_string());
+        assert!(dir.join("halo.sqlite").exists());
+        assert!(dir.join("snapshots").is_dir());
+        assert!(dir.join("halo.pre-v1.bak").exists());
+        let core = reg.core(id.to_string()).unwrap();
+        core.unlock_with_passphrase("pw".into()).unwrap();
+        let creds = core.credentials().unwrap();
+        assert_eq!(creds.len(), 1);
+        assert_eq!(creds[0].name, "Old key");
+    }
+
+    #[test]
+    fn an_empty_root_has_no_vaults() {
+        let dir = tempfile::tempdir().unwrap();
+        assert!(open(dir.path()).vaults().is_empty());
+    }
+
+    #[test]
+    fn local_vaults_persist_rename_reorder_remove() {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let a = reg.create_local("  Work ".into()).unwrap();
+        let b = reg.create_local("Home".into()).unwrap();
+        assert_eq!((a.name.as_str(), a.order, b.order), ("Work", 0, 1));
+        assert_eq!(kind(reg.create_local("  ".into())), ErrorKind::Invalid);
+        let core = reg.core(a.id.clone()).unwrap();
+        assert!(Arc::ptr_eq(&core, &reg.core(a.id.clone()).unwrap()));
+        core.create_vault("pw".into()).unwrap();
+        assert_eq!(
+            core.header_vault_id().unwrap().to_string(),
+            a.id,
+            "the header id is the entry id"
+        );
+        reg.rename(a.id.clone(), "Office".into()).unwrap();
+        assert_eq!(core.vault_name().unwrap().as_deref(), Some("Office"));
+        reg.reorder(vec![b.id.clone(), a.id.clone()]).unwrap();
+        assert_eq!(kind(reg.reorder(vec![a.id.clone()])), ErrorKind::Invalid);
+        drop(core);
+        drop(reg);
+
+        let reg = open(dir.path());
+        let names: Vec<_> = reg
+            .vaults()
+            .into_iter()
+            .map(|e| (e.name, e.order))
+            .collect();
+        assert_eq!(names, [("Home".into(), 0), ("Office".into(), 1)]);
+        assert_eq!(reg.core(a.id.clone()).unwrap().state(), VaultState::Locked);
+        reg.remove(b.id.clone(), true).unwrap();
+        assert!(!dir.path().join("vaults").join(&b.id).exists());
+        assert_eq!(kind(reg.core(b.id.clone())), ErrorKind::NotFound);
+        assert_eq!(reg.vaults()[0].order, 0);
+        drop(reg);
+        assert_eq!(open(dir.path()).vaults().len(), 1);
+    }
+
+    #[test]
+    fn remove_without_delete_keeps_the_folder() {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let a = reg.create_local("Work".into()).unwrap();
+        reg.remove(a.id.clone(), false).unwrap();
+        assert!(dir.path().join("vaults").join(&a.id).exists());
+        assert!(reg.vaults().is_empty());
+    }
+
+    #[test]
+    fn set_cached_name_updates_only_the_cache() {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let a = reg.create_local("Work".into()).unwrap();
+        reg.set_cached_name(a.id.clone(), "Synced".into()).unwrap();
+        assert_eq!(open(dir.path()).vaults()[0].name, "Synced");
+    }
+
+    #[test]
+    fn a_second_icloud_vault_is_refused() {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let first = reg.add_icloud().unwrap();
+        assert_eq!(first.kind, VaultKind::Icloud);
+        assert_eq!(kind(reg.add_icloud()), ErrorKind::Invalid);
+        reg.create_local("Local".into()).unwrap();
+        reg.remove(first.id, true).unwrap();
+        assert!(reg.add_icloud().is_ok());
+    }
+
+    #[test]
+    fn a_damaged_or_unsafe_registry_is_refused() {
+        let dir = tempfile::tempdir().unwrap();
+        std::fs::write(dir.path().join("vaults.json"), b"{nope").unwrap();
+        assert_eq!(
+            kind(VaultRegistry::open_with_kdf(dir.path(), KDF)),
+            ErrorKind::Corrupt
+        );
+        std::fs::write(
+            dir.path().join("vaults.json"),
+            br#"{"version":1,"vaults":[{"id":"../x","kind":"local","name":"x","order":0}]}"#,
+        )
+        .unwrap();
+        assert_eq!(
+            kind(VaultRegistry::open_with_kdf(dir.path(), KDF)),
+            ErrorKind::Corrupt
+        );
+    }
+
+    #[test]
+    fn upgrade_moves_a_local_install() {
+        let dir = tempfile::tempdir().unwrap();
+        let id = old_layout(dir.path(), None);
+        assert_moved(dir.path(), id, VaultKind::Local);
+    }
+
+    #[test]
+    fn upgrade_marks_a_synced_install_icloud() {
+        let dir = tempfile::tempdir().unwrap();
+        let id = old_layout(dir.path(), Some("active"));
+        assert_moved(dir.path(), id, VaultKind::Icloud);
+        let dir = tempfile::tempdir().unwrap();
+        let id = old_layout(dir.path(), Some("off"));
+        assert_moved(dir.path(), id, VaultKind::Local);
+    }
+
+    #[test]
+    fn upgrade_leaves_session_tabs_alone() {
+        let dir = tempfile::tempdir().unwrap();
+        old_layout(dir.path(), None);
+        std::fs::write(dir.path().join("session-tabs.json"), b"[]").unwrap();
+        open(dir.path());
+        assert_eq!(
+            std::fs::read(dir.path().join("session-tabs.json")).unwrap(),
+            b"[]"
+        );
+    }
+
+    #[test]
+    fn upgrade_finishes_after_a_crash_at_every_step() {
+        // Steps in the order the move performs them: snapshots, backups, then the database.
+        for done in 0..=3 {
+            let dir = tempfile::tempdir().unwrap();
+            let id = old_layout(dir.path(), Some("active"));
+            let target = dir.path().join("vaults").join(id.to_string());
+            std::fs::create_dir_all(&target).unwrap();
+            let steps = ["snapshots", "halo.pre-v1.bak", "halo.sqlite"];
+            for name in &steps[..done] {
+                std::fs::rename(dir.path().join(name), target.join(name)).unwrap();
+            }
+            assert!(!dir.path().join("vaults.json").exists());
+            assert_moved(dir.path(), id, VaultKind::Icloud);
+        }
+    }
+
+    #[test]
+    fn upgrade_resumes_when_only_the_database_moved() {
+        let dir = tempfile::tempdir().unwrap();
+        let id = old_layout(dir.path(), None);
+        let target = dir.path().join("vaults").join(id.to_string());
+        std::fs::create_dir_all(&target).unwrap();
+        std::fs::rename(dir.path().join("halo.sqlite"), target.join("halo.sqlite")).unwrap();
+        assert_moved(dir.path(), id, VaultKind::Local);
+    }
+
+    fn folders(root: &Path) -> Vec<String> {
+        let mut v: Vec<String> = std::fs::read_dir(root.join("vaults"))
+            .map(|d| {
+                d.filter_map(|e| e.ok()?.file_name().into_string().ok())
+                    .collect()
+            })
+            .unwrap_or_default();
+        v.sort();
+        v
+    }
+
+    fn damage_header(root: &Path) {
+        let conn = rusqlite::Connection::open(root.join(DB_FILE)).unwrap();
+        conn.execute(
+            "UPDATE meta SET value = x'00' WHERE key = 'vault_header'",
+            [],
+        )
+        .unwrap();
+    }
+
+    #[test]
+    fn a_damaged_header_moves_under_one_id_even_after_a_crash() {
+        let dir = tempfile::tempdir().unwrap();
+        old_layout(dir.path(), None);
+        damage_header(dir.path());
+        // A first attempt moved the snapshots into a folder, then crashed.
+        let first = Uuid::new_v4().to_string();
+        let target = dir.path().join("vaults").join(&first);
+        std::fs::create_dir_all(&target).unwrap();
+        std::fs::rename(dir.path().join("snapshots"), target.join("snapshots")).unwrap();
+        let reg = open(dir.path());
+        assert_eq!(folders(dir.path()), std::slice::from_ref(&first));
+        assert_eq!(reg.vaults()[0].id, first);
+        assert!(target.join("halo.sqlite").exists());
+        assert!(target.join("snapshots").is_dir());
+        assert!(target.join("halo.pre-v1.bak").exists());
+    }
+
+    #[test]
+    fn a_damaged_header_uses_the_fixed_legacy_id() {
+        let dir = tempfile::tempdir().unwrap();
+        old_layout(dir.path(), None);
+        damage_header(dir.path());
+        let reg = open(dir.path());
+        assert_eq!(reg.vaults()[0].id, LEGACY_VAULT_ID.to_string());
+        assert_eq!(folders(dir.path()), [LEGACY_VAULT_ID.to_string()]);
+    }
+
+    #[test]
+    fn an_unopenable_root_database_is_moved_and_registered_not_fatal() {
+        let dir = tempfile::tempdir().unwrap();
+        std::fs::write(dir.path().join("halo.sqlite"), b"this is not a database").unwrap();
+        std::fs::write(dir.path().join("halo.pre-v1.bak"), b"old backup").unwrap();
+        let reg = open(dir.path());
+        let vaults = reg.vaults();
+        assert_eq!(vaults.len(), 1);
+        assert_eq!(vaults[0].kind, VaultKind::Local);
+        assert_eq!(vaults[0].name, "Halo");
+        let target = dir.path().join("vaults").join(&vaults[0].id);
+        assert_eq!(
+            std::fs::read(target.join("halo.sqlite")).unwrap(),
+            b"this is not a database"
+        );
+        assert!(target.join("halo.pre-v1.bak").exists());
+        assert!(!dir.path().join("halo.sqlite").exists());
+        assert!(!dir.path().join("halo.pre-v1.bak").exists());
+        assert!(reg.core(vaults[0].id.clone()).is_err());
+        // Other vaults still work, and the entry survives a restart.
+        let other = reg.create_local("Other".into()).unwrap();
+        reg.core(other.id)
+            .unwrap()
+            .create_vault("pw".into())
+            .unwrap();
+        drop(reg);
+        assert_eq!(open(dir.path()).vaults().len(), 2);
+    }
+
+    #[test]
+    fn a_never_set_up_store_is_removed() {
+        let dir = tempfile::tempdir().unwrap();
+        drop(HaloCore::open_with_kdf(dir.path(), KDF).unwrap());
+        assert!(dir.path().join("halo.sqlite").exists());
+        let reg = open(dir.path());
+        assert!(reg.vaults().is_empty());
+        assert!(!dir.path().join("halo.sqlite").exists());
+        assert!(!dir.path().join("vaults").exists());
+        assert!(open(dir.path()).vaults().is_empty());
+    }
+
+    #[test]
+    fn a_backup_with_a_registered_id_is_reported_and_keep_both_adds_it() {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let a = reg.create_local("Work".into()).unwrap();
+        let core = reg.core(a.id.clone()).unwrap();
+        core.create_vault("pw".into()).unwrap();
+        add_credential(&core, "Kept");
+        let backup = dir.path().join("backup.sqlite");
+        core.export_backup(backup.to_str().unwrap().into()).unwrap();
+        let path = backup.to_str().unwrap().to_string();
+
+        assert_eq!(
+            reg.add_from_backup(path.clone()).unwrap(),
+            BackupAdd::AlreadyRegistered {
+                existing_id: a.id.clone()
+            }
+        );
+        assert_eq!(reg.vaults().len(), 1);
+
+        let copy = reg.add_from_backup_keep_both(path.clone()).unwrap();
+        assert_eq!(copy.kind, VaultKind::Local);
+        assert_ne!(copy.id, a.id);
+        assert_eq!(reg.vaults().len(), 2);
+        let restored = reg.core(copy.id.clone()).unwrap();
+        assert_eq!(restored.state(), VaultState::Locked);
+        restored.unlock_with_passphrase("pw".into()).unwrap();
+        assert_eq!(restored.credentials().unwrap()[0].name, "Kept");
+        // Both are registered under one header id; the next clash check still finds the first.
+        assert!(matches!(
+            reg.add_from_backup(path).unwrap(),
+            BackupAdd::AlreadyRegistered { .. }
+        ));
+    }
+
+    #[test]
+    fn a_new_backup_is_added_under_its_own_id() {
+        let src = tempfile::tempdir().unwrap();
+        let other = open(src.path());
+        let o = other.create_local("Other".into()).unwrap();
+        let oc = other.core(o.id.clone()).unwrap();
+        oc.create_vault("pw2".into()).unwrap();
+        let backup = src.path().join("b.sqlite");
+        oc.export_backup(backup.to_str().unwrap().into()).unwrap();
+
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let BackupAdd::Added { entry } = reg
+            .add_from_backup(backup.to_str().unwrap().into())
+            .unwrap()
+        else {
+            panic!("expected Added");
+        };
+        assert_eq!(entry.id, o.id);
+        reg.core(entry.id)
+            .unwrap()
+            .unlock_with_passphrase("pw2".into())
+            .unwrap();
+        // A bad file adds nothing and leaves no folder.
+        let junk = dir.path().join("junk");
+        std::fs::write(&junk, b"nope").unwrap();
+        assert_eq!(
+            kind(reg.add_from_backup(junk.to_str().unwrap().into())),
+            ErrorKind::Invalid
+        );
+        assert_eq!(reg.vaults().len(), 1);
+    }
+
+    #[test]
+    fn remove_closes_sessions_and_deletes_data() {
+        use halo_session::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
+        struct Never;
+        struct Idle;
+        impl Driver for Never {
+            type Reader = Idle;
+            type Writer = Idle;
+            async fn connect(&mut self, _: ConnectCtx<'_>) -> Result<(Idle, Idle), ConnectError> {
+                Ok((Idle, Idle))
+            }
+        }
+        impl Reader for Idle {
+            async fn next(&mut self) -> ReadEvent {
+                std::future::pending().await
+            }
+        }
+        impl Writer for Idle {
+            async fn write(&mut self, _: Vec<u8>) {}
+            async fn resize(&mut self, _: halo_session::TermSize) {}
+            async fn close(&mut self) {}
+        }
+
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let a = reg.create_local("Work".into()).unwrap();
+        let core = reg.core(a.id.clone()).unwrap();
+        core.create_vault("pw".into()).unwrap();
+        let handle = core
+            .session_manager()
+            .unwrap()
+            .open(Never, halo_session::TermSize::DEFAULT);
+        let rt = core.session_manager().unwrap().runtime().clone();
+        let next = |h: &halo_session::SessionHandle| {
+            rt.block_on(async {
+                tokio::time::timeout(std::time::Duration::from_secs(5), h.next_event())
+                    .await
+                    .expect("an event")
+            })
+        };
+        while next(&handle)
+            != halo_session::SessionEvent::State(halo_session::SessionState::Connected)
+        {}
+        reg.remove(a.id.clone(), true).unwrap();
+        loop {
+            if let halo_session::SessionEvent::Closed(r) = next(&handle) {
+                assert_eq!(r, halo_session::CloseReason::UserClosed);
+                break;
+            }
+        }
+        assert_eq!(core.state(), VaultState::Locked);
+        assert!(!dir.path().join("vaults").join(&a.id).exists());
+    }
+}
diff --git a/crates/session/src/manager.rs b/crates/session/src/manager.rs
index 1700f3e..39c2b27 100644
--- a/crates/session/src/manager.rs
+++ b/crates/session/src/manager.rs
@@ -12,8 +12,9 @@ use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
 /// The one runtime every `SessionManager::new()` in the process shares. It is
-/// never shut down: managers come and go with their vaults, sessions don't
-/// outlive their handles, and the worker threads idle when nothing runs.
+/// never shut down: managers come and go with their vaults, and the worker
+/// threads idle when nothing runs. Dropping a manager ends its sessions (they
+/// close with `UserClosed` through its shutdown channel); the runtime stays.
 static RUNTIME: OnceLock<Runtime> = OnceLock::new();
 
 fn shared_runtime() -> std::io::Result<&'static Runtime> {
@@ -37,6 +38,8 @@ pub struct SessionManager {
     handle: Handle,
     /// Bumped each time the network becomes available.
     network: watch::Sender<u64>,
+    /// Bumped by `close_all`; every session this manager opened listens.
+    shutdown: watch::Sender<u64>,
 }
 
 impl SessionManager {
@@ -46,6 +49,7 @@ impl SessionManager {
         Ok(Self {
             handle: shared_runtime()?.handle().clone(),
             network: watch::channel(0).0,
+            shutdown: watch::channel(0).0,
         })
     }
 
@@ -54,6 +58,7 @@ impl SessionManager {
         Self {
             handle,
             network: watch::channel(0).0,
+            shutdown: watch::channel(0).0,
         }
     }
 
@@ -75,16 +80,32 @@ impl SessionManager {
             size,
         ));
         let watcher = shared.clone();
+        let mut shutdown = self.shutdown.subscribe();
         self.handle.spawn(async move {
-            if task.await.is_err() {
-                watcher.events.close(CloseReason::Internal(
-                    "The session stopped unexpectedly.".into(),
-                ));
+            let mut task = task;
+            tokio::select! {
+                result = &mut task => {
+                    if result.is_err() {
+                        watcher.events.close(CloseReason::Internal(
+                            "The session stopped unexpectedly.".into(),
+                        ));
+                    }
+                }
+                _ = shutdown.changed() => {
+                    task.abort();
+                    watcher.events.close(CloseReason::UserClosed);
+                }
             }
         });
         SessionHandle { cmds: tx, shared }
     }
 
+    /// Ends every session this manager opened (a vault is being removed).
+    /// Sessions opened afterwards are unaffected.
+    pub fn close_all(&self) {
+        self.shutdown.send_modify(|n| *n = n.wrapping_add(1));
+    }
+
     /// Reachability changed. When it comes back, waiting reconnects retry at once.
     pub fn network_changed(&self, available: bool) {
         if available {
diff --git a/crates/session/tests/shared_runtime.rs b/crates/session/tests/shared_runtime.rs
index b5fc876..fe51384 100644
--- a/crates/session/tests/shared_runtime.rs
+++ b/crates/session/tests/shared_runtime.rs
@@ -81,3 +81,89 @@ fn dropping_a_manager_leaves_sessions_on_another_running() {
     });
     assert_eq!(got, SessionEvent::Output(b"still alive".to_vec()));
 }
+
+#[test]
+fn close_all_ends_this_managers_sessions_only() {
+    let a = SessionManager::new().unwrap();
+    let b = SessionManager::new().unwrap();
+    let (_tx_a, rx_a) = mpsc::unbounded_channel();
+    let (_tx_b, rx_b) = mpsc::unbounded_channel();
+    let ha = a.open(
+        Scripted(Arc::new(Mutex::new(Some(rx_a)))),
+        TermSize::DEFAULT,
+    );
+    let hb = b.open(
+        Scripted(Arc::new(Mutex::new(Some(rx_b)))),
+        TermSize::DEFAULT,
+    );
+    let rt = a.runtime().clone();
+    let connected = |h: &halo_session::SessionHandle| {
+        rt.block_on(async {
+            loop {
+                let e = timeout(Duration::from_secs(5), h.next_event())
+                    .await
+                    .expect("connects");
+                if e == SessionEvent::State(SessionState::Connected) {
+                    break;
+                }
+            }
+        })
+    };
+    connected(&ha);
+    connected(&hb);
+    a.close_all();
+    let closed = rt.block_on(async {
+        loop {
+            let e = timeout(Duration::from_secs(5), ha.next_event())
+                .await
+                .expect("closes");
+            if matches!(e, SessionEvent::Closed(_)) {
+                return e;
+            }
+        }
+    });
+    assert_eq!(
+        closed,
+        SessionEvent::Closed(halo_session::CloseReason::UserClosed)
+    );
+    // The other manager's session is still open.
+    let idle = rt.block_on(async {
+        timeout(Duration::from_millis(300), hb.next_event())
+            .await
+            .is_err()
+    });
+    assert!(idle);
+}
+
+#[test]
+fn dropping_a_manager_closes_its_sessions() {
+    let manager = SessionManager::new().unwrap();
+    let (_tx, rx) = mpsc::unbounded_channel();
+    let handle = manager.open(Scripted(Arc::new(Mutex::new(Some(rx)))), TermSize::DEFAULT);
+    let rt = manager.runtime().clone();
+    rt.block_on(async {
+        loop {
+            let e = timeout(Duration::from_secs(5), handle.next_event())
+                .await
+                .expect("connects");
+            if e == SessionEvent::State(SessionState::Connected) {
+                break;
+            }
+        }
+    });
+    drop(manager);
+    let closed = rt.block_on(async {
+        loop {
+            let e = timeout(Duration::from_secs(5), handle.next_event())
+                .await
+                .expect("closes after the manager dropped");
+            if matches!(e, SessionEvent::Closed(_)) {
+                return e;
+            }
+        }
+    });
+    assert_eq!(
+        closed,
+        SessionEvent::Closed(halo_session::CloseReason::UserClosed)
+    );
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add Cargo.lock crates/core-vault/src/header.rs crates/core-vault/src/lib.rs crates/ffi/Cargo.toml crates/ffi/src/halo_core.rs crates/ffi/src/lib.rs crates/ffi/src/registry.rs crates/session/src/manager.rs crates/session/tests/shared_runtime.rs
git commit -m "$(cat <<'MSG'
feat(ffi): VaultRegistry with the upgrade move and backup adds

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 6: `ffi` — copy and move between vaults

**Files:**
- Modify: `crates/core-model/src/lib.rs`
- Create: `crates/core-model/src/pin.rs`
- Modify: `crates/core-model/src/resolve.rs`
- Modify: `crates/core-store/src/lib.rs`
- Modify: `crates/core-store/src/records.rs`
- Modify: `crates/core-store/src/repository.rs`
- Modify: `crates/ffi/src/halo_core.rs`
- Modify: `crates/ffi/src/lib.rs`
- Modify: `crates/ffi/src/registry.rs`
- Create: `crates/ffi/src/transfer.rs`
- Modify: `crates/ffi/src/tree.rs`

**Interfaces:**
- Consumes: Task 5. Produces: `VaultRegistry::copy_nodes(from, node_ids, to, to_parent) -> Vec<String>`, `VaultRegistry::move_nodes(...) -> MoveOutcome { new_ids, source_trashed }`; `pin_inherited` and `Tree::resolve_credential_under` (core-model); `Repository::save_batch(&[NewRecord], now_ms)` and `Store::put_local_all` (core-store).

Tests: copied trees resolve identically (credentials, ports, protocol settings); a shared credential is copied once; trust records come along; a move trashes the source and is restorable; a failed target write changes neither vault; a trash failure after commit returns `source_trashed: false`; a missing source credential becomes `Prompt`; locked vaults and `from == to` are refused.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 7cf357a..179d546 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -3,6 +3,7 @@
 pub mod credential;
 pub mod inherit;
 pub mod node;
+pub mod pin;
 pub mod protocol;
 pub mod resolve;
 pub mod secret;
@@ -46,6 +47,7 @@ pub const VAULT_SETTINGS_SCHEMA_VERSION: u32 = 6;
 pub use credential::{Credential, CredentialSecret};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
 pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
+pub use pin::pin_inherited;
 pub use protocol::*;
 pub use resolve::*;
 pub use secret::SecretText;
diff --git a/crates/core-model/src/pin.rs b/crates/core-model/src/pin.rs
new file mode 100644
index 0000000..de09d97
--- /dev/null
+++ b/crates/core-model/src/pin.rs
@@ -0,0 +1,424 @@
+//! Pinning inherited values before a node changes parents.
+//!
+//! A node that moves to another place in the tree (or another vault) would
+//! inherit from different folders. `pin_inherited` writes the values it
+//! inherited at the old place into the node itself, so it resolves the same
+//! at the new one.
+
+use uuid::Uuid;
+
+use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
+use crate::node::{Node, NodeKind};
+use crate::protocol::{PiKvmSettings, Protocol, ProtocolSettings, ProxmoxSettings, VncSettings};
+use crate::resolve::EffectiveSettings;
+use crate::tree::Tree;
+
+/// A field that inherits is pinned when the old place gave it a value from a
+/// folder, or the new place would give it a different one.
+fn pin<T: Clone + PartialEq>(field: &mut Inheritable<T>, old: &Resolved<T>, new: &Resolved<T>) {
+    if matches!(field, Inheritable::Inherit)
+        && (matches!(old.origin, Origin::Folder(_)) || old.value != new.value)
+    {
+        *field = Inheritable::Value(old.value.clone());
+    }
+}
+
+fn pin_credential(field: &mut CredRef, old: &Resolved<CredRef>, new: &Resolved<CredRef>) {
+    if *field == CredRef::Inherit
+        && (matches!(old.origin, Origin::Folder(_)) || old.value != new.value)
+    {
+        *field = old.value;
+    }
+}
+
+macro_rules! pin_fields {
+    ($settings:expr, $old:expr, $new:expr, $($($path:ident).+),+) => {
+        $( pin(&mut $settings.$($path).+, &$old.$($path).+, &$new.$($path).+); )+
+    };
+}
+
+fn pin_vnc(
+    s: &mut VncSettings,
+    old: &crate::resolve::EffectiveVnc,
+    new: &crate::resolve::EffectiveVnc,
+) {
+    pin_fields!(
+        s,
+        old,
+        new,
+        quality,
+        view_only,
+        clipboard,
+        scaling,
+        resize_to_window
+    );
+}
+
+fn pin_pikvm(
+    s: &mut PiKvmSettings,
+    old: &crate::resolve::EffectivePiKvm,
+    new: &crate::resolve::EffectivePiKvm,
+) {
+    pin_fields!(s, old, new, view_only, scaling);
+}
+
+/// Pins `settings` (an endpoint's, or a folder's defaults for one protocol)
+/// given what `old_tree` and `new_tree` resolve under each parent.
+fn pin_settings(
+    settings: &mut ProtocolSettings,
+    old_tree: &Tree,
+    old_parent: Option<Uuid>,
+    new_tree: &Tree,
+    new_parent: Option<Uuid>,
+) {
+    let old = old_tree.resolve_settings_under(old_parent, settings);
+    let new = new_tree.resolve_settings_under(new_parent, settings);
+    match (settings, old, new) {
+        (ProtocolSettings::Rdp(s), EffectiveSettings::Rdp(o), EffectiveSettings::Rdp(n)) => {
+            pin(&mut s.display.resolution, &o.resolution, &n.resolution);
+            pin(&mut s.display.scaling, &o.scaling, &n.scaling);
+            pin(&mut s.display.dpi_scale, &o.dpi_scale, &n.dpi_scale);
+            pin(
+                &mut s.display.phone_resolution,
+                &o.phone_resolution,
+                &n.phone_resolution,
+            );
+            pin_fields!(s, o, n, color_depth, nla, audio, clipboard, keyboard_layout);
+        }
+        (ProtocolSettings::Ssh(s), EffectiveSettings::Ssh(o), EffectiveSettings::Ssh(n)) => {
+            pin_fields!(
+                s,
+                o,
+                n,
+                term_type,
+                font_family,
+                font_size,
+                theme,
+                keepalive_secs,
+                initial_command
+            );
+        }
+        (ProtocolSettings::Vnc(s), EffectiveSettings::Vnc(o), EffectiveSettings::Vnc(n)) => {
+            pin_vnc(s, &o, &n);
+        }
+        (
+            ProtocolSettings::ScreenSharing(s),
+            EffectiveSettings::ScreenSharing(o),
+            EffectiveSettings::ScreenSharing(n),
+        ) => {
+            pin_fields!(
+                s,
+                o,
+                n,
+                auth_mode,
+                quality,
+                clipboard,
+                scaling,
+                resize_to_window
+            );
+        }
+        (
+            ProtocolSettings::Proxmox(s),
+            EffectiveSettings::Proxmox(o),
+            EffectiveSettings::Proxmox(n),
+        ) => pin_vnc(&mut s.console, &o.console, &n.console),
+        (ProtocolSettings::PiKvm(s), EffectiveSettings::PiKvm(o), EffectiveSettings::PiKvm(n)) => {
+            pin_pikvm(s, &o, &n);
+        }
+        // The effective settings always match the settings' own protocol.
+        _ => {}
+    }
+}
+
+const PROTOCOLS: [Protocol; 6] = [
+    Protocol::Rdp,
+    Protocol::Ssh,
+    Protocol::Vnc,
+    Protocol::ScreenSharing,
+    Protocol::Proxmox,
+    Protocol::PiKvm,
+];
+
+/// Makes `node`, as a child of `new_parent` in `new_tree`, resolve exactly as it
+/// did as a child of `old_parent` in `old_tree`, by writing inherited
+/// credentials, ports and protocol settings into it.
+///
+/// For a computer, each endpoint is pinned. For a folder, its defaults are
+/// pinned, so everything below it resolves the same way. Fields the node (or,
+/// for a folder, its generic credential) already sets are left alone.
+///
+/// `old_tree` and `new_tree` may be the same tree. The node itself need not be
+/// in either.
+pub fn pin_inherited(
+    node: &mut Node,
+    old_tree: &Tree,
+    old_parent: Option<Uuid>,
+    new_tree: &Tree,
+    new_parent: Option<Uuid>,
+) {
+    match &mut node.kind {
+        NodeKind::Host(host) => {
+            let host_credential = host.credential;
+            for ep in host.endpoints.values_mut() {
+                let protocol = ep.protocol();
+                let layers = [
+                    (Origin::Own, ep.credential),
+                    (Origin::Host, host_credential),
+                ];
+                let old = old_tree.resolve_credential_under(old_parent, &layers, protocol);
+                let new = new_tree.resolve_credential_under(new_parent, &layers, protocol);
+                pin_credential(&mut ep.credential, &old, &new);
+                let old = old_tree.resolve_port_under(old_parent, &ep.port, protocol);
+                let new = new_tree.resolve_port_under(new_parent, &ep.port, protocol);
+                pin(&mut ep.port, &old, &new);
+                pin_settings(&mut ep.settings, old_tree, old_parent, new_tree, new_parent);
+            }
+        }
+        NodeKind::Folder(folder) => {
+            let d = &mut folder.defaults;
+            for protocol in PROTOCOLS {
+                // A folder's own generic credential beats everything above it.
+                if d.credential == CredRef::Inherit {
+                    let old = old_tree.resolve_credential_under(old_parent, &[], protocol);
+                    let new = new_tree.resolve_credential_under(new_parent, &[], protocol);
+                    match protocol {
+                        Protocol::Rdp => pin_credential(&mut d.rdp.credential, &old, &new),
+                        Protocol::Ssh => pin_credential(&mut d.ssh.credential, &old, &new),
+                        Protocol::Vnc => pin_credential(&mut d.vnc.credential, &old, &new),
+                        Protocol::ScreenSharing => {
+                            pin_credential(&mut d.screen_sharing.credential, &old, &new)
+                        }
+                        Protocol::Proxmox => pin_credential(&mut d.proxmox.credential, &old, &new),
+                        Protocol::PiKvm => pin_credential(&mut d.pikvm.credential, &old, &new),
+                    }
+                }
+                let own = Inheritable::<u16>::Inherit;
+                let old = old_tree.resolve_port_under(old_parent, &own, protocol);
+                let new = new_tree.resolve_port_under(new_parent, &own, protocol);
+                match protocol {
+                    Protocol::Rdp => pin(&mut d.rdp.port, &old, &new),
+                    Protocol::Ssh => pin(&mut d.ssh.port, &old, &new),
+                    Protocol::Vnc => pin(&mut d.vnc.port, &old, &new),
+                    Protocol::ScreenSharing => pin(&mut d.screen_sharing.port, &old, &new),
+                    Protocol::Proxmox => pin(&mut d.proxmox.port, &old, &new),
+                    Protocol::PiKvm => pin(&mut d.pikvm.port, &old, &new),
+                }
+            }
+            let mut rdp = ProtocolSettings::Rdp(d.rdp.settings.clone());
+            let mut ssh = ProtocolSettings::Ssh(d.ssh.settings.clone());
+            let mut vnc = ProtocolSettings::Vnc(d.vnc.settings.clone());
+            let mut ss = ProtocolSettings::ScreenSharing(d.screen_sharing.settings.clone());
+            let mut pve = ProtocolSettings::Proxmox(ProxmoxSettings {
+                guest: None,
+                console: d.proxmox.settings.clone(),
+            });
+            let mut kvm = ProtocolSettings::PiKvm(d.pikvm.settings.clone());
+            for s in [&mut rdp, &mut ssh, &mut vnc, &mut ss, &mut pve, &mut kvm] {
+                pin_settings(s, old_tree, old_parent, new_tree, new_parent);
+            }
+            if let ProtocolSettings::Rdp(s) = rdp {
+                d.rdp.settings = s;
+            }
+            if let ProtocolSettings::Ssh(s) = ssh {
+                d.ssh.settings = s;
+            }
+            if let ProtocolSettings::Vnc(s) = vnc {
+                d.vnc.settings = s;
+            }
+            if let ProtocolSettings::ScreenSharing(s) = ss {
+                d.screen_sharing.settings = s;
+            }
+            if let ProtocolSettings::Proxmox(s) = pve {
+                d.proxmox.settings = s.console;
+            }
+            if let ProtocolSettings::PiKvm(s) = kvm {
+                d.pikvm.settings = s;
+            }
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::node::Endpoint;
+    use crate::protocol::{ColorDepth, Resolution};
+    use crate::resolve::{EffectiveConnection, EffectiveRdp, EffectiveSsh};
+
+    struct Fx {
+        src: Tree,
+        prod: Uuid,
+        linux: Uuid,
+        db01: Uuid,
+        key_a: Uuid,
+    }
+
+    /// Prod (generic cred A, SSH port 2222, SSH font 15, RDP color 16-bit)
+    /// / Linux (empty) / db01 {SSH, RDP}
+    fn fixture() -> Fx {
+        let key_a = Uuid::new_v4();
+        let mut prod = Node::new_folder("Prod", None, "V");
+        let d = &mut prod.as_folder_mut().unwrap().defaults;
+        d.credential = CredRef::Saved(key_a);
+        d.ssh.port = Inheritable::Value(2222);
+        d.ssh.settings.font_size = Inheritable::Value(15);
+        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp16);
+        let linux = Node::new_folder("Linux", Some(prod.id), "V");
+        let mut db01 = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
+        let h = db01.as_host_mut().unwrap();
+        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
+        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
+        let (p, l, d) = (prod.id, linux.id, db01.id);
+        let mut src = Tree::new();
+        src.upsert(prod);
+        src.upsert(linux);
+        src.upsert(db01);
+        Fx {
+            src,
+            prod: p,
+            linux: l,
+            db01: d,
+            key_a,
+        }
+    }
+
+    fn endpoints(tree: &Tree, host: Uuid) -> Vec<EffectiveConnection> {
+        let ids: Vec<Uuid> = tree
+            .get(host)
+            .unwrap()
+            .as_host()
+            .unwrap()
+            .endpoints
+            .keys()
+            .copied()
+            .collect();
+        ids.into_iter()
+            .map(|e| tree.resolve(host, e).unwrap())
+            .collect()
+    }
+
+    /// Compares resolved values, ignoring where they came from.
+    fn same_values(a: &EffectiveConnection, b: &EffectiveConnection) {
+        assert_eq!(a.protocol, b.protocol);
+        assert_eq!(a.port.value, b.port.value);
+        assert_eq!(a.credential.value, b.credential.value);
+        match (&a.settings, &b.settings) {
+            (EffectiveSettings::Ssh(x), EffectiveSettings::Ssh(y)) => {
+                let (x, y): (&EffectiveSsh, &EffectiveSsh) = (x, y);
+                assert_eq!(x.font_size.value, y.font_size.value);
+                assert_eq!(x.theme.value, y.theme.value);
+            }
+            (EffectiveSettings::Rdp(x), EffectiveSettings::Rdp(y)) => {
+                let (x, y): (&EffectiveRdp, &EffectiveRdp) = (x, y);
+                assert_eq!(x.color_depth.value, y.color_depth.value);
+                assert_eq!(x.resolution.value, y.resolution.value);
+            }
+            _ => panic!("protocols differ"),
+        }
+    }
+
+    #[test]
+    fn a_host_resolves_the_same_in_an_empty_tree() {
+        let fx = fixture();
+        let before = endpoints(&fx.src, fx.db01);
+        let mut copy = fx.src.get(fx.db01).unwrap().clone();
+        let dst = Tree::new();
+        let old_parent = copy.parent_id;
+        pin_inherited(&mut copy, &fx.src, old_parent, &dst, None);
+        copy.parent_id = None;
+        let mut dst = dst;
+        let id = copy.id;
+        dst.upsert(copy);
+        let after = endpoints(&dst, id);
+        for (a, b) in before.iter().zip(after.iter()) {
+            same_values(a, b);
+        }
+        let ssh = after.iter().find(|e| e.protocol == Protocol::Ssh).unwrap();
+        assert_eq!(ssh.port.value, 2222);
+        assert_eq!(ssh.credential.value, CredRef::Saved(fx.key_a));
+        // Pinned values belong to the host itself now.
+        assert_eq!(ssh.port.origin, Origin::Own);
+    }
+
+    #[test]
+    fn a_host_resolves_the_same_under_a_folder_with_other_defaults() {
+        let fx = fixture();
+        let mut dst = Tree::new();
+        let mut other = Node::new_folder("Other", None, "V");
+        let d = &mut other.as_folder_mut().unwrap().defaults;
+        d.credential = CredRef::Saved(Uuid::new_v4());
+        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp24);
+        d.rdp.settings.display.resolution = Inheritable::Value(Resolution::MatchDisplay);
+        d.ssh.settings.theme = Inheritable::Value("light".into());
+        let other_id = other.id;
+        dst.upsert(other);
+        let before = endpoints(&fx.src, fx.db01);
+        let mut copy = fx.src.get(fx.db01).unwrap().clone();
+        let old_parent = copy.parent_id;
+        pin_inherited(&mut copy, &fx.src, old_parent, &dst, Some(other_id));
+        copy.parent_id = Some(other_id);
+        let id = copy.id;
+        dst.upsert(copy);
+        for (a, b) in before.iter().zip(endpoints(&dst, id).iter()) {
+            same_values(a, b);
+        }
+    }
+
+    #[test]
+    fn a_folders_descendants_resolve_the_same() {
+        let fx = fixture();
+        let mut dst = Tree::new();
+        let mut other = Node::new_folder("Other", None, "V");
+        other.as_folder_mut().unwrap().defaults.ssh.port = Inheritable::Value(10022);
+        other.as_folder_mut().unwrap().defaults.ssh.credential = CredRef::Saved(Uuid::new_v4());
+        let other_id = other.id;
+        dst.upsert(other);
+        // Copy Linux (with db01 below it), keeping db01's own settings.
+        let mut linux = fx.src.get(fx.linux).unwrap().clone();
+        let old_parent = linux.parent_id;
+        pin_inherited(&mut linux, &fx.src, old_parent, &dst, Some(other_id));
+        linux.parent_id = Some(other_id);
+        let linux_id = linux.id;
+        dst.upsert(linux);
+        let mut db = fx.src.get(fx.db01).unwrap().clone();
+        db.parent_id = Some(linux_id);
+        let db_id = db.id;
+        dst.upsert(db);
+        for (a, b) in endpoints(&fx.src, fx.db01)
+            .iter()
+            .zip(endpoints(&dst, db_id).iter())
+        {
+            same_values(a, b);
+        }
+        // The folder's own generic credential is never pinned over.
+        let mut set = fx.src.get(fx.prod).unwrap().clone();
+        pin_inherited(&mut set, &fx.src, None, &dst, None);
+        assert_eq!(
+            set.as_folder().unwrap().defaults.credential,
+            CredRef::Saved(fx.key_a)
+        );
+    }
+
+    #[test]
+    fn values_the_node_sets_itself_are_left_alone() {
+        let fx = fixture();
+        let mut copy = fx.src.get(fx.db01).unwrap().clone();
+        for ep in copy.as_host_mut().unwrap().endpoints.values_mut() {
+            ep.port = Inheritable::Value(1);
+            ep.credential = CredRef::None;
+        }
+        let before = copy.clone();
+        let old_parent = copy.parent_id;
+        pin_inherited(&mut copy, &fx.src, old_parent, &Tree::new(), None);
+        for (a, b) in before
+            .as_host()
+            .unwrap()
+            .endpoints
+            .values()
+            .zip(copy.as_host().unwrap().endpoints.values())
+        {
+            assert_eq!(a.port, b.port);
+            assert_eq!(a.credential, b.credential);
+        }
+    }
+}
diff --git a/crates/core-model/src/resolve.rs b/crates/core-model/src/resolve.rs
index 5b8b582..f8ab601 100644
--- a/crates/core-model/src/resolve.rs
+++ b/crates/core-model/src/resolve.rs
@@ -379,6 +379,23 @@ impl Tree {
         )
     }
 
+    /// The credential an endpoint with these own `layers` (nearest first, e.g.
+    /// endpoint then host) would resolve to if it sat directly under `parent`.
+    pub fn resolve_credential_under(
+        &self,
+        parent: Option<Uuid>,
+        layers: &[(Origin, CredRef)],
+        protocol: Protocol,
+    ) -> Resolved<CredRef> {
+        let folders = self.folder_chain(parent);
+        first_credential(
+            layers
+                .iter()
+                .copied()
+                .chain(protocol_layers(&folders, protocol)),
+        )
+    }
+
     /// A folder's or host's own credential, inherited through folders' generic credentials.
     pub fn resolve_generic_credential_under(
         &self,
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index 0334465..02f5825 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -13,7 +13,7 @@ pub use apply::{DrainReport, Merged, TRASH_DAYS};
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
-    rules_for, LoadedCredentials, LoadedTree, MigrateReport, RepoError, Repository,
+    rules_for, LoadedCredentials, LoadedTree, MigrateReport, NewRecord, RepoError, Repository,
     RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
     RTYPE_VAULT_SETTINGS, VAULT_SETTINGS_RECORD_ID,
 };
diff --git a/crates/core-store/src/records.rs b/crates/core-store/src/records.rs
index 5ecf9b6..a98e2dd 100644
--- a/crates/core-store/src/records.rs
+++ b/crates/core-store/src/records.rs
@@ -49,7 +49,25 @@ impl Store {
     /// Local edit: write the record and queue it for sync with the next
     /// generation, atomically. Keeps the stored version.
     pub fn put_local(&mut self, row: &RecordRow, now_ms: i64) -> Result<(), StoreError> {
+        self.put_local_all(std::slice::from_ref(row), now_ms)
+    }
+
+    /// `put_local` for several records in one transaction: all are written
+    /// and queued, or none is.
+    pub fn put_local_all(&mut self, rows: &[RecordRow], now_ms: i64) -> Result<(), StoreError> {
         let tx = self.conn.transaction()?;
+        for row in rows {
+            Self::put_local_in(&tx, row, now_ms)?;
+        }
+        tx.commit()?;
+        Ok(())
+    }
+
+    fn put_local_in(
+        tx: &rusqlite::Transaction<'_>,
+        row: &RecordRow,
+        now_ms: i64,
+    ) -> Result<(), StoreError> {
         tx.execute(
             "INSERT INTO records (id, rtype, schema, envelope, deleted, version)
              VALUES (?1, ?2, ?3, ?4, ?5, ?6)
@@ -67,8 +85,7 @@ impl Store {
                 row.version
             ],
         )?;
-        crate::sync::enqueue(&tx, row.id, now_ms)?;
-        tx.commit()?;
+        crate::sync::enqueue(tx, row.id, now_ms)?;
         Ok(())
     }
 
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 26a5f50..32add66 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -123,6 +123,27 @@ pub(crate) fn quarantine_reason(e: &RepoError) -> String {
     }
 }
 
+/// A record to save with [`Repository::save_batch`].
+pub enum NewRecord<'a> {
+    Node(&'a Node),
+    Credential(&'a Credential),
+    KnownHost(&'a KnownHost),
+    PinnedCert(&'a PinnedCert),
+    InsecureAck(&'a InsecureAck),
+}
+
+impl NewRecord<'_> {
+    fn parts(&self) -> Result<(Uuid, &'static str, serde_json::Value), RepoError> {
+        Ok(match self {
+            Self::Node(v) => (v.id, RTYPE_NODE, serde_json::to_value(v)?),
+            Self::Credential(v) => (v.id, RTYPE_CREDENTIAL, serde_json::to_value(v)?),
+            Self::KnownHost(v) => (v.id, RTYPE_KNOWN_HOST, serde_json::to_value(v)?),
+            Self::PinnedCert(v) => (v.id, RTYPE_PINNED_CERT, serde_json::to_value(v)?),
+            Self::InsecureAck(v) => (v.id, RTYPE_INSECURE_ACK, serde_json::to_value(v)?),
+        })
+    }
+}
+
 /// Encrypted persistence for model types. Requires an unlocked Vault Key.
 pub struct Repository {
     store: Store,
@@ -495,6 +516,33 @@ impl Repository {
         value: &T,
         now_ms: i64,
     ) -> Result<(), RepoError> {
+        if let Some(row) = self.prepare_put(id, rtype, value, now_ms)? {
+            self.store.put_local(&row, now_ms)?;
+        }
+        Ok(())
+    }
+
+    /// Saves new records in one transaction: every record is written and
+    /// queued for sync, or none is. For records that don't exist yet (fresh
+    /// ids); an existing id is saved like any local edit.
+    pub fn save_batch(&mut self, records: &[NewRecord<'_>], now_ms: i64) -> Result<(), RepoError> {
+        let mut rows = Vec::with_capacity(records.len());
+        for record in records {
+            let (id, rtype, value) = record.parts()?;
+            rows.extend(self.prepare_put(id, rtype, &value, now_ms)?);
+        }
+        self.store.put_local_all(&rows, now_ms)?;
+        Ok(())
+    }
+
+    /// The sealed row a local edit would write, or `None` if nothing changed.
+    fn prepare_put<T: Serialize>(
+        &mut self,
+        id: Uuid,
+        rtype: &str,
+        value: &T,
+        now_ms: i64,
+    ) -> Result<Option<RecordRow>, RepoError> {
         let old = match self.store.get(id)? {
             Some(row) if !row.deleted && row.schema <= SCHEMA_VERSION => {
                 match self.payload(&row) {
@@ -513,11 +561,9 @@ impl Repository {
         let at = self.tick(now_ms)?;
         let changed = stamp(rules_for(rtype), old.as_ref().map(|p| &p.r), &r, &mut c, at);
         if !changed && old.is_some() {
-            return Ok(());
+            return Ok(None);
         }
-        let row = self.seal_payload(id, rtype, &Payload { r, c })?;
-        self.store.put_local(&row, now_ms)?;
-        Ok(())
+        Ok(Some(self.seal_payload(id, rtype, &Payload { r, c })?))
     }
 
     /// Select the schema before sealing: it is authenticated as part of the AAD.
@@ -703,6 +749,51 @@ mod tests {
         (folder, host)
     }
 
+    #[test]
+    fn save_batch_writes_every_record_and_queues_them() {
+        let mut r = repo();
+        let (folder, host) = sample_tree();
+        let known = KnownHost::new("10.99.4.21", 22, "ssh-ed25519", "SHA256:x", 5);
+        r.save_batch(
+            &[
+                NewRecord::Node(&folder),
+                NewRecord::Node(&host),
+                NewRecord::KnownHost(&known),
+            ],
+            10,
+        )
+        .unwrap();
+        let loaded = r.load_tree(11).unwrap();
+        assert_eq!(loaded.tree.len(), 2);
+        assert_eq!(r.load_known_hosts(11).unwrap(), vec![known.clone()]);
+        for id in [folder.id, host.id, known.id] {
+            assert!(r.store().outbox_entry(id).unwrap().is_some());
+        }
+    }
+
+    #[test]
+    fn save_batch_is_all_or_nothing() {
+        let mut r = repo();
+        let (folder, host) = sample_tree();
+        r.store()
+            .conn
+            .execute_batch(
+                "CREATE TRIGGER fail_second BEFORE INSERT ON records
+                 WHEN (SELECT count(*) FROM records) = 2
+                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
+            )
+            .unwrap();
+        r.save_node(&Node::new_folder("Existing", None, "A"), 1)
+            .unwrap();
+        let outbox_before = r.store().outbox(100).unwrap();
+        assert!(r
+            .save_batch(&[NewRecord::Node(&folder), NewRecord::Node(&host)], 2)
+            .is_err());
+        assert!(r.store().get(folder.id).unwrap().is_none());
+        assert!(r.store().get(host.id).unwrap().is_none());
+        assert_eq!(r.store().outbox(100).unwrap(), outbox_before);
+    }
+
     #[test]
     fn tree_roundtrips_through_encryption() {
         let mut r = repo();
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index d4fe258..f2d3f58 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -407,6 +407,24 @@ impl HaloCore {
         }
     }
 
+    /// Runs `f` against the unlocked vault without notifying or queuing a sync
+    /// wake-up: for reading (and gathering records to copy elsewhere). Same
+    /// locking rules as `read`.
+    pub(crate) fn with_unlocked<R>(
+        &self,
+        f: impl FnOnce(&mut Repository, &Tree, &BTreeMap<Uuid, Credential>, i64) -> Result<R, HaloError>,
+    ) -> Result<R, HaloError> {
+        match &mut self.lock_inner()?.phase {
+            Phase::Unlocked {
+                repo,
+                tree,
+                credentials,
+                ..
+            } => f(repo, tree, credentials, now_ms()),
+            _ => Err(HaloError::locked()),
+        }
+    }
+
     /// Runs `f` against the unlocked repository without notifying: for records
     /// no list shows, such as trusted host keys. Same locking rules as `read`.
     pub(crate) fn with_repo<R>(
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 0b7d203..5a32ddc 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -21,6 +21,7 @@ mod session;
 mod sync;
 #[cfg(test)]
 mod sync_e2e;
+mod transfer;
 mod tree;
 
 pub use backup::{recover_backup, SnapshotInfo};
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
index 86afa91..1021d5b 100644
--- a/crates/ffi/src/registry.rs
+++ b/crates/ffi/src/registry.rs
@@ -54,6 +54,16 @@ pub enum VaultKind {
     Local,
 }
 
+/// What `move_nodes` did once the copy was written.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct MoveOutcome {
+    /// The new ids of the copied top-level nodes, in order.
+    pub new_ids: Vec<String>,
+    /// False when the copy succeeded but the originals are still in the
+    /// source and not in its Trash.
+    pub source_trashed: bool,
+}
+
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
 pub struct VaultEntry {
     /// Folder name and the app's key for this vault (a UUID string).
@@ -370,6 +380,52 @@ impl VaultRegistry {
             .collect()
     }
 
+    fn transfer(
+        &self,
+        from: String,
+        node_ids: Vec<String>,
+        to: String,
+        to_parent: Option<String>,
+        trash_source: bool,
+    ) -> Result<(Vec<String>, bool), HaloError> {
+        if from == to {
+            return Err(HaloError::invalid("Choose a different vault."));
+        }
+        // Only the lookup holds the registry lock; the copy runs without it.
+        let (from_core, from_name, to_core, to_name) = {
+            let mut state = self.state()?;
+            let name = |state: &State, id: &str| {
+                state
+                    .entries
+                    .iter()
+                    .find(|e| e.id == id)
+                    .map(|e| e.name.clone())
+            };
+            let (Some(from_name), Some(to_name)) = (name(&state, &from), name(&state, &to)) else {
+                return Err(HaloError::not_found());
+            };
+            (
+                self.core_in(&mut state, &from)?,
+                from_name,
+                self.core_in(&mut state, &to)?,
+                to_name,
+            )
+        };
+        crate::transfer::transfer(
+            crate::transfer::Side {
+                core: &from_core,
+                name: &from_name,
+            },
+            &node_ids,
+            crate::transfer::Side {
+                core: &to_core,
+                name: &to_name,
+            },
+            to_parent.as_deref(),
+            trash_source,
+        )
+    }
+
     fn add_restored(
         &self,
         state: &mut State,
@@ -559,6 +615,44 @@ impl VaultRegistry {
         Ok(())
     }
 
+    /// Copies nodes (and their descendants) from vault `from` into vault `to`,
+    /// under `to_parent` (`None` = top level), after its last child. Fresh ids
+    /// everywhere. Credentials they use, directly or by inheritance, are copied
+    /// once and re-linked; inherited credentials and protocol settings are
+    /// pinned onto each copied top-level node so it resolves the same; trusted
+    /// host keys, pinned certificates and insecure acknowledgements for the
+    /// copied endpoints come along where the target has none. The target write
+    /// is one transaction. Both vaults must be unlocked (`Locked`, naming the
+    /// vault). Returns the new ids of the copied top-level nodes, in order.
+    pub fn copy_nodes(
+        &self,
+        from: String,
+        node_ids: Vec<String>,
+        to: String,
+        to_parent: Option<String>,
+    ) -> Result<Vec<String>, HaloError> {
+        Ok(self.transfer(from, node_ids, to, to_parent, false)?.0)
+    }
+
+    /// `copy_nodes`, then the originals go to `from`'s Trash (restorable). The
+    /// Trash step comes only after the copy committed. If it then fails (the
+    /// source got locked, or trashing stopped part way) this is still `Ok`, with
+    /// `source_trashed` false: the copies exist, so the caller must not retry the
+    /// move (that would duplicate them) but tell the user to delete the originals.
+    pub fn move_nodes(
+        &self,
+        from: String,
+        node_ids: Vec<String>,
+        to: String,
+        to_parent: Option<String>,
+    ) -> Result<MoveOutcome, HaloError> {
+        let (new_ids, source_trashed) = self.transfer(from, node_ids, to, to_parent, true)?;
+        Ok(MoveOutcome {
+            new_ids,
+            source_trashed,
+        })
+    }
+
     /// Adds the backup at `path` as a new Local vault under its own vault id,
     /// leaving it locked. If a registered vault already has that vault id,
     /// nothing is added and `AlreadyRegistered` names it.
@@ -1023,4 +1117,562 @@ mod tests {
         assert_eq!(core.state(), VaultState::Locked);
         assert!(!dir.path().join("vaults").join(&a.id).exists());
     }
+
+    // --- copy and move ---------------------------------------------------------
+
+    use crate::halo_core::ChangeSet;
+    use crate::Position;
+    use halo_core_model::{
+        ColorDepth, CredRef, Credential, Endpoint, Inheritable, InsecureAck, InsecureKind, Node,
+        PinnedCert, Protocol, ProtocolSettings, Tree,
+    };
+    use std::collections::BTreeMap;
+
+    struct Pair {
+        _dir: tempfile::TempDir,
+        reg: Arc<VaultRegistry>,
+        a: VaultEntry,
+        b: VaultEntry,
+        from: Arc<HaloCore>,
+        to: Arc<HaloCore>,
+    }
+
+    fn pair() -> Pair {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let a = reg.create_local("Source".into()).unwrap();
+        let b = reg.create_local("Target".into()).unwrap();
+        let from = reg.core(a.id.clone()).unwrap();
+        let to = reg.core(b.id.clone()).unwrap();
+        from.create_vault("pw".into()).unwrap();
+        to.create_vault("pw".into()).unwrap();
+        Pair {
+            _dir: dir,
+            reg,
+            a,
+            b,
+            from,
+            to,
+        }
+    }
+
+    fn put_node(core: &HaloCore, node: Node) {
+        core.write(|repo, tree, _, now| {
+            repo.save_node(&node, now).map_err(HaloError::from_repo)?;
+            tree.upsert(node);
+            Ok(((), ChangeSet::default()))
+        })
+        .unwrap();
+    }
+
+    fn put_credential(core: &HaloCore, name: &str) -> Uuid {
+        add_credential(core, name);
+        let id = core
+            .credentials()
+            .unwrap()
+            .into_iter()
+            .find(|c| c.name == name)
+            .unwrap()
+            .id;
+        Uuid::parse_str(&id).unwrap()
+    }
+
+    struct Source {
+        prod: Uuid,
+        linux: Uuid,
+        db01: Uuid,
+        db02: Uuid,
+        prod_key: Uuid,
+        shared: Uuid,
+    }
+
+    /// Prod (generic cred, SSH port 2222, SSH font 15, RDP 16-bit)
+    ///   Linux (empty)
+    ///     db01 {SSH, RDP}                       inherits everything
+    ///     db02 {SSH}   endpoint cred `shared`
+    ///   web {RDP}      host cred `shared`
+    fn build_source(core: &HaloCore) -> Source {
+        let prod_key = put_credential(core, "prod-key");
+        let shared = put_credential(core, "shared");
+        let mut prod = Node::new_folder("Prod", None, "m");
+        let d = &mut prod.as_folder_mut().unwrap().defaults;
+        d.credential = CredRef::Saved(prod_key);
+        d.ssh.port = Inheritable::Value(2222);
+        d.ssh.settings.font_size = Inheritable::Value(15);
+        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp16);
+        let linux = Node::new_folder("Linux", Some(prod.id), "m");
+        let mut db01 = Node::new_host("db01", Some(linux.id), "a", "10.99.4.21");
+        let h = db01.as_host_mut().unwrap();
+        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
+        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
+        let mut db02 = Node::new_host("db02", Some(linux.id), "b", "10.99.4.22");
+        let mut ep = Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh));
+        ep.credential = CredRef::Saved(shared);
+        db02.as_host_mut().unwrap().add_endpoint(ep);
+        let mut web = Node::new_host("web", Some(prod.id), "z", "10.99.1.12");
+        web.as_host_mut().unwrap().credential = CredRef::Saved(shared);
+        web.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
+        let ids = Source {
+            prod: prod.id,
+            linux: linux.id,
+            db01: db01.id,
+            db02: db02.id,
+            prod_key,
+            shared,
+        };
+        for n in [prod, linux, db01, db02, web] {
+            put_node(core, n);
+        }
+        ids
+    }
+
+    fn snapshot(core: &HaloCore) -> (Tree, BTreeMap<Uuid, Credential>) {
+        core.read(|t, c| Ok((t.clone(), c.clone()))).unwrap()
+    }
+
+    /// The values a host's endpoints connect with: settings and the secret
+    /// behind the credential, by protocol. Where the values came from is not compared.
+    type Behaviour = (Protocol, u16, String, Option<(String, String)>, String);
+
+    fn behaviour(tree: &Tree, creds: &BTreeMap<Uuid, Credential>, host: Uuid) -> Vec<Behaviour> {
+        use halo_core_model::EffectiveSettings;
+        let h = tree.get(host).unwrap().as_host().unwrap();
+        let mut out: Vec<_> = h
+            .endpoints
+            .keys()
+            .map(|ep| {
+                let e = tree.resolve(host, *ep).unwrap();
+                let cred = match e.credential.value {
+                    CredRef::Saved(id) => {
+                        creds.get(&id).map(|c| (c.name.clone(), c.username.clone()))
+                    }
+                    _ => None,
+                };
+                let detail = match &e.settings {
+                    EffectiveSettings::Ssh(s) => {
+                        format!("{} {}", s.font_size.value, s.theme.value)
+                    }
+                    EffectiveSettings::Rdp(r) => {
+                        format!("{:?} {:?}", r.color_depth.value, r.resolution.value)
+                    }
+                    _ => String::new(),
+                };
+                (e.protocol, e.port.value, e.address.value, cred, detail)
+            })
+            .collect();
+        out.sort_by_key(|o| format!("{o:?}"));
+        out
+    }
+
+    fn find(tree: &Tree, name: &str) -> Uuid {
+        tree.iter().find(|n| n.name == name).unwrap().id
+    }
+
+    #[test]
+    fn copying_a_folder_keeps_structure_and_resolution() {
+        let p = pair();
+        let s = build_source(&p.from);
+        let existing =
+            p.to.create_folder(None, "Existing".into(), Position::End)
+                .unwrap();
+        let new = p
+            .reg
+            .copy_nodes(
+                p.a.id.clone(),
+                vec![s.linux.to_string()],
+                p.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        assert_eq!(new.len(), 1);
+        assert_ne!(new[0], s.linux.to_string());
+        let (src_tree, src_creds) = snapshot(&p.from);
+        let (dst_tree, dst_creds) = snapshot(&p.to);
+        // The source is untouched; the copy sits after the existing top-level folder.
+        assert_eq!(src_tree.len(), 5);
+        let top: Vec<_> =
+            p.to.children(None)
+                .unwrap()
+                .into_iter()
+                .map(|n| n.name)
+                .collect();
+        assert_eq!(top, ["Existing", "Linux"]);
+        assert_ne!(existing, new[0]);
+        // Descendants exist under fresh ids, in order.
+        let linux2 = Uuid::parse_str(&new[0]).unwrap();
+        let kids: Vec<_> = dst_tree
+            .children(Some(linux2))
+            .into_iter()
+            .map(|n| n.name.clone())
+            .collect();
+        assert_eq!(kids, ["db01", "db02"]);
+        assert!(src_tree.iter().all(|n| dst_tree.get(n.id).is_none()));
+        // Same effective connection settings and the same credential contents.
+        for host in ["db01", "db02"] {
+            assert_eq!(
+                behaviour(&src_tree, &src_creds, find(&src_tree, host)),
+                behaviour(&dst_tree, &dst_creds, find(&dst_tree, host)),
+                "{host}"
+            );
+        }
+        // The credential db01 inherits from Prod and the one db02 uses were
+        // copied, once each, under fresh ids.
+        let mut names: Vec<_> = dst_creds.values().map(|c| c.name.clone()).collect();
+        names.sort();
+        assert_eq!(names, ["prod-key", "shared"]);
+        assert!(dst_creds
+            .keys()
+            .all(|id| *id != s.prod_key && *id != s.shared));
+        // Copies decrypt after a lock/unlock (they were sealed and stored).
+        p.to.lock();
+        p.to.unlock_with_passphrase("pw".into()).unwrap();
+        assert_eq!(p.to.credentials().unwrap().len(), 2);
+    }
+
+    #[test]
+    fn a_credential_shared_by_two_copied_hosts_is_copied_once() {
+        let p = pair();
+        let s = build_source(&p.from);
+        p.reg
+            .copy_nodes(
+                p.a.id.clone(),
+                vec![s.db02.to_string(), s.db01.to_string()],
+                p.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        // db02 uses `shared` directly: one copy. db01 pins prod-key.
+        let names: Vec<_> =
+            p.to.credentials()
+                .unwrap()
+                .into_iter()
+                .map(|c| c.name)
+                .collect();
+        assert_eq!(names.iter().filter(|n| *n == "shared").count(), 1);
+        // Copying `web` too (it also uses `shared`) in the same call adds no second copy.
+        let p2 = pair();
+        let s2 = build_source(&p2.from);
+        let web = find(&snapshot(&p2.from).0, "web");
+        p2.reg
+            .copy_nodes(
+                p2.a.id.clone(),
+                vec![s2.db02.to_string(), web.to_string()],
+                p2.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        let names: Vec<_> = p2
+            .to
+            .credentials()
+            .unwrap()
+            .into_iter()
+            .map(|c| c.name)
+            .collect();
+        assert_eq!(names, ["shared"]);
+        // Order follows the selection.
+        let order: Vec<_> = p2
+            .to
+            .children(None)
+            .unwrap()
+            .into_iter()
+            .map(|n| n.name)
+            .collect();
+        assert_eq!(order, ["db02", "web"]);
+    }
+
+    #[test]
+    fn a_host_copied_under_another_folder_resolves_the_same() {
+        let p = pair();
+        let s = build_source(&p.from);
+        let mut other = Node::new_folder("Other", None, "m");
+        let d = &mut other.as_folder_mut().unwrap().defaults;
+        d.credential = CredRef::Saved(Uuid::new_v4());
+        d.ssh.port = Inheritable::Value(10022);
+        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp24);
+        d.ssh.settings.theme = Inheritable::Value("light".into());
+        let other_id = other.id;
+        put_node(&p.to, other);
+        p.reg
+            .copy_nodes(
+                p.a.id.clone(),
+                vec![s.db01.to_string()],
+                p.b.id.clone(),
+                Some(other_id.to_string()),
+            )
+            .unwrap();
+        let (src_tree, src_creds) = snapshot(&p.from);
+        let (dst_tree, dst_creds) = snapshot(&p.to);
+        assert_eq!(
+            behaviour(&src_tree, &src_creds, s.db01),
+            behaviour(&dst_tree, &dst_creds, find(&dst_tree, "db01"))
+        );
+        // Into a host, or a folder in the Trash, is refused.
+        assert_eq!(
+            kind(p.reg.copy_nodes(
+                p.a.id.clone(),
+                vec![s.db01.to_string()],
+                p.b.id.clone(),
+                Some(find(&dst_tree, "db01").to_string()),
+            )),
+            ErrorKind::Invalid
+        );
+    }
+
+    #[test]
+    fn trust_records_come_along_when_the_target_lacks_them() {
+        let p = pair();
+        let s = build_source(&p.from);
+        p.from
+            .with_repo(|repo, now| {
+                repo.trust_host("10.99.4.21", 2222, "ssh-ed25519", "SHA256:one", now)
+                    .map_err(HaloError::from_repo)?;
+                repo.trust_host("10.99.4.22", 2222, "ssh-ed25519", "SHA256:two", now)
+                    .map_err(HaloError::from_repo)?;
+                repo.trust_host("10.9.9.9", 2222, "ssh-ed25519", "SHA256:other", now)
+                    .map_err(HaloError::from_repo)?;
+                let cert =
+                    PinnedCert::new("10.99.4.21", 3389, Protocol::Rdp, "AA:BB", "CN=x", 9, now);
+                repo.pin_cert(cert, now).map_err(HaloError::from_repo)?;
+                repo.ack_insecure(
+                    "10.99.4.21",
+                    2222,
+                    Protocol::Vnc,
+                    InsecureKind::NoPassword,
+                    now,
+                )
+                .map_err(HaloError::from_repo)?;
+                Ok(())
+            })
+            .unwrap();
+        // The target already trusts one of the two hosts.
+        p.to.with_repo(|repo, now| {
+            repo.trust_host("10.99.4.22", 2222, "ssh-ed25519", "SHA256:mine", now)
+                .map_err(HaloError::from_repo)?;
+            Ok(())
+        })
+        .unwrap();
+        p.reg
+            .copy_nodes(
+                p.a.id.clone(),
+                vec![s.linux.to_string()],
+                p.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        p.to.with_repo(|repo, now| {
+            let known = repo.load_known_hosts(now).unwrap();
+            let mut got: Vec<_> = known
+                .iter()
+                .map(|k| (k.host.clone(), k.fingerprint.clone()))
+                .collect();
+            got.sort();
+            // db01's came over; db02's stayed the target's own; the unrelated one stayed behind.
+            assert_eq!(
+                got,
+                [
+                    ("10.99.4.21".to_string(), "SHA256:one".to_string()),
+                    ("10.99.4.22".to_string(), "SHA256:mine".to_string())
+                ]
+            );
+            let src_ids: Vec<_> = known.iter().map(|k| k.id).collect();
+            assert_eq!(src_ids.len(), 2);
+            let acks: Vec<InsecureAck> = repo.load_insecure_acks(now).unwrap();
+            assert_eq!(acks.len(), 1);
+            assert_eq!(repo.load_pinned_certs(now).unwrap().len(), 1);
+            Ok(())
+        })
+        .unwrap();
+    }
+
+    #[test]
+    fn a_move_trashes_the_source_and_can_be_restored() {
+        let p = pair();
+        let s = build_source(&p.from);
+        let new = p
+            .reg
+            .move_nodes(
+                p.a.id.clone(),
+                vec![s.linux.to_string(), s.db01.to_string()],
+                p.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        assert!(new.source_trashed);
+        let new = new.new_ids;
+        // db01 is inside Linux: it travels with it, not separately.
+        assert_eq!(new.len(), 1);
+        assert_eq!(p.to.children(None).unwrap().len(), 1);
+        let trash: Vec<_> = p
+            .from
+            .trash()
+            .unwrap()
+            .into_iter()
+            .map(|n| n.name)
+            .collect();
+        assert_eq!(trash, ["Linux"]);
+        assert!(p
+            .from
+            .children(Some(s.prod.to_string()))
+            .unwrap()
+            .iter()
+            .all(|n| n.name != "Linux"));
+        p.from.restore_nodes(vec![s.linux.to_string()]).unwrap();
+        assert!(p.from.trash().unwrap().is_empty());
+        let kids = p.from.children(Some(s.linux.to_string())).unwrap();
+        assert_eq!(kids.len(), 2);
+        // The copy is independent: deleting in the source leaves it.
+        assert_eq!(p.to.children(Some(new[0].clone())).unwrap().len(), 2);
+    }
+
+    #[test]
+    fn a_move_whose_source_cannot_be_trashed_reports_the_copy() {
+        let p = pair();
+        let s = build_source(&p.from);
+        // The source refuses updates from now on; the target is untouched.
+        let db = p
+            ._dir
+            .path()
+            .join("vaults")
+            .join(&p.a.id)
+            .join("halo.sqlite");
+        let conn = rusqlite::Connection::open(&db).unwrap();
+        conn.execute_batch(
+            "CREATE TRIGGER no_trash BEFORE UPDATE ON records WHEN new.rtype = 'node'
+             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
+        )
+        .unwrap();
+        let outcome = p
+            .reg
+            .move_nodes(
+                p.a.id.clone(),
+                vec![s.linux.to_string()],
+                p.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        assert!(!outcome.source_trashed);
+        assert_eq!(outcome.new_ids.len(), 1);
+        assert_eq!(p.to.children(None).unwrap().len(), 1);
+        assert!(p.from.trash().unwrap().is_empty());
+    }
+
+    #[test]
+    fn a_missing_source_credential_becomes_ask_not_a_dangling_id() {
+        let p = pair();
+        let mut host = Node::new_host("lost", None, "a", "10.99.9.9");
+        host.as_host_mut().unwrap().credential = CredRef::Saved(Uuid::new_v4());
+        let id = host.id;
+        put_node(&p.from, host);
+        let new = p
+            .reg
+            .copy_nodes(p.a.id.clone(), vec![id.to_string()], p.b.id.clone(), None)
+            .unwrap();
+        let copy = Uuid::parse_str(&new[0]).unwrap();
+        let (tree, creds) = snapshot(&p.to);
+        assert!(creds.is_empty());
+        assert_eq!(
+            tree.get(copy).unwrap().as_host().unwrap().credential,
+            CredRef::Prompt
+        );
+    }
+
+    #[test]
+    fn a_failed_write_leaves_both_vaults_unchanged() {
+        let p = pair();
+        let s = build_source(&p.from);
+        // Make the target's database refuse credentials, after the nodes went in.
+        let db = p
+            ._dir
+            .path()
+            .join("vaults")
+            .join(&p.b.id)
+            .join("halo.sqlite");
+        let conn = rusqlite::Connection::open(&db).unwrap();
+        conn.execute_batch(
+            "CREATE TRIGGER no_creds BEFORE INSERT ON records WHEN new.rtype = 'credential'
+             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
+        )
+        .unwrap();
+        let before_src = snapshot(&p.from);
+        let result = p.reg.move_nodes(
+            p.a.id.clone(),
+            vec![s.linux.to_string()],
+            p.b.id.clone(),
+            None,
+        );
+        assert_eq!(kind(result), ErrorKind::Storage);
+        let nodes: i64 = conn
+            .query_row(
+                "SELECT count(*) FROM records WHERE rtype = 'node'",
+                [],
+                |r| r.get(0),
+            )
+            .unwrap();
+        assert_eq!(nodes, 0, "the target kept no partial copy");
+        assert!(p.to.children(None).unwrap().is_empty());
+        assert!(p.to.credentials().unwrap().is_empty());
+        let after_src = snapshot(&p.from);
+        assert_eq!(before_src.0.len(), after_src.0.len());
+        assert!(p.from.trash().unwrap().is_empty());
+        // Once the fault clears the same move works.
+        conn.execute_batch("DROP TRIGGER no_creds").unwrap();
+        p.reg
+            .move_nodes(
+                p.a.id.clone(),
+                vec![s.linux.to_string()],
+                p.b.id.clone(),
+                None,
+            )
+            .unwrap();
+        assert_eq!(p.to.children(None).unwrap().len(), 1);
+    }
+
+    #[test]
+    fn a_locked_vault_or_the_same_vault_is_refused() {
+        let p = pair();
+        let s = build_source(&p.from);
+        let ids = vec![s.linux.to_string()];
+        p.to.lock();
+        let e = p
+            .reg
+            .copy_nodes(p.a.id.clone(), ids.clone(), p.b.id.clone(), None)
+            .err()
+            .unwrap();
+        assert_eq!(e.kind(), ErrorKind::Locked);
+        assert!(e.to_string().contains("Target"), "{e}");
+        p.to.unlock_with_passphrase("pw".into()).unwrap();
+        p.from.lock();
+        let e = p
+            .reg
+            .move_nodes(p.a.id.clone(), ids.clone(), p.b.id.clone(), None)
+            .err()
+            .unwrap();
+        assert_eq!(e.kind(), ErrorKind::Locked);
+        assert!(e.to_string().contains("Source"), "{e}");
+        p.from.unlock_with_passphrase("pw".into()).unwrap();
+        assert_eq!(
+            kind(
+                p.reg
+                    .copy_nodes(p.a.id.clone(), ids.clone(), p.a.id.clone(), None)
+            ),
+            ErrorKind::Invalid
+        );
+        assert_eq!(
+            kind(
+                p.reg
+                    .copy_nodes(p.a.id.clone(), ids.clone(), "nope".into(), None)
+            ),
+            ErrorKind::NotFound
+        );
+        assert_eq!(
+            kind(
+                p.reg
+                    .copy_nodes(p.a.id.clone(), vec![], p.b.id.clone(), None)
+            ),
+            ErrorKind::Invalid
+        );
+        assert!(p.to.children(None).unwrap().is_empty());
+    }
 }
diff --git a/crates/ffi/src/transfer.rs b/crates/ffi/src/transfer.rs
new file mode 100644
index 0000000..13be608
--- /dev/null
+++ b/crates/ffi/src/transfer.rs
@@ -0,0 +1,371 @@
+//! Copying and moving nodes between two vaults (multiple-vaults spec 3.5).
+//!
+//! The work is three steps that never hold two core locks at once:
+//! 1. read the target's tree and trust records (a snapshot),
+//! 2. plan the copy from the source: fresh ids, credentials copied once and
+//!    re-linked, inherited values pinned, trust records picked,
+//! 3. write the plan to the target in one store transaction.
+//!
+//! A move then trashes the originals in the source, only after step 3 committed.
+//! If the target changes between steps 1 and 3 the pinned values come from
+//! the older snapshot; sort keys and the parent are checked again in step 3.
+
+use std::collections::{BTreeMap, HashMap, HashSet};
+
+use halo_core_model::{
+    key_between, pin_inherited, CredRef, Credential, InsecureAck, KnownHost, Node, NodeKind,
+    PinnedCert, Tree,
+};
+use halo_core_store::NewRecord;
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::{ChangeSet, HaloCore};
+use crate::tree::{check_parent, parse_id, sibling_keys};
+
+/// A vault's trust records.
+struct Trust {
+    known_hosts: Vec<KnownHost>,
+    pinned_certs: Vec<PinnedCert>,
+    insecure_acks: Vec<InsecureAck>,
+}
+
+/// What step 1 reads from the target.
+struct TargetView {
+    tree: Tree,
+    trust: Trust,
+}
+
+/// What step 2 hands to step 3.
+struct Plan {
+    /// The selected nodes after dropping those inside another selected node, in
+    /// the order given. The ids are the source's.
+    old_top: Vec<Uuid>,
+    /// Every new node; the new top-level nodes first, in selection order.
+    nodes: Vec<Node>,
+    top: Vec<Uuid>,
+    credentials: Vec<Credential>,
+    known_hosts: Vec<KnownHost>,
+    pinned_certs: Vec<PinnedCert>,
+    insecure_acks: Vec<InsecureAck>,
+}
+
+/// Every credential reference a node holds, for re-linking.
+fn credential_refs(node: &mut Node) -> Vec<&mut CredRef> {
+    match &mut node.kind {
+        NodeKind::Host(h) => std::iter::once(&mut h.credential)
+            .chain(h.endpoints.values_mut().map(|e| &mut e.credential))
+            .collect(),
+        NodeKind::Folder(f) => {
+            let d = &mut f.defaults;
+            vec![
+                &mut d.credential,
+                &mut d.rdp.credential,
+                &mut d.ssh.credential,
+                &mut d.vnc.credential,
+                &mut d.screen_sharing.credential,
+                &mut d.proxmox.credential,
+                &mut d.pikvm.credential,
+            ]
+        }
+    }
+}
+
+/// `id` and its live descendants, parents before children, in display order.
+fn live_subtree(tree: &Tree, id: Uuid) -> Vec<Uuid> {
+    let mut out = vec![id];
+    let mut i = 0;
+    while i < out.len() {
+        let current = out[i];
+        i += 1;
+        out.extend(tree.children(Some(current)).into_iter().map(|n| n.id));
+    }
+    out
+}
+
+fn plan_copy(
+    src: &Tree,
+    src_credentials: &BTreeMap<Uuid, Credential>,
+    src_trust: &Trust,
+    ids: &[Uuid],
+    dst: &TargetView,
+    to_parent: Option<Uuid>,
+) -> Result<Plan, HaloError> {
+    let mut selected = Vec::new();
+    for id in ids {
+        if !src.is_live(*id) {
+            return Err(HaloError::not_found());
+        }
+        if !selected.contains(id) {
+            selected.push(*id);
+        }
+    }
+    if selected.is_empty() {
+        return Err(HaloError::invalid("Choose something to copy."));
+    }
+    // A node inside another selected node comes along with it.
+    let old_top: Vec<Uuid> = selected
+        .iter()
+        .copied()
+        .filter(|id| !src.ancestors(*id).iter().any(|a| selected.contains(&a.id)))
+        .collect();
+
+    let mut new_ids: HashMap<Uuid, Uuid> = HashMap::new();
+    let mut order = Vec::new();
+    for top in &old_top {
+        for id in live_subtree(src, *top) {
+            new_ids.insert(id, Uuid::new_v4());
+            order.push(id);
+        }
+    }
+
+    // The addresses the copies connect to, for their trust records.
+    let mut endpoints: HashSet<(String, u16, halo_core_model::Protocol)> = HashSet::new();
+    for id in &order {
+        if let Some(host) = src.get(*id).and_then(Node::as_host) {
+            for ep in host.endpoints.keys() {
+                if let Ok(effective) = src.resolve(*id, *ep) {
+                    endpoints.insert((
+                        KnownHost::normalize_host(&effective.address.value),
+                        effective.port.value,
+                        effective.protocol,
+                    ));
+                }
+            }
+        }
+    }
+
+    let mut nodes = Vec::with_capacity(order.len());
+    for id in &order {
+        let mut node = src.get(*id).cloned().ok_or_else(HaloError::not_found)?;
+        if old_top.contains(id) {
+            let old_parent = node.parent_id;
+            pin_inherited(&mut node, src, old_parent, &dst.tree, to_parent);
+            node.parent_id = to_parent;
+        } else {
+            node.parent_id = node.parent_id.and_then(|p| new_ids.get(&p).copied());
+        }
+        node.id = new_ids[id];
+        node.deleted_at = None;
+        if let NodeKind::Host(h) = &mut node.kind {
+            let mut fresh = BTreeMap::new();
+            let mut renamed = HashMap::new();
+            for (old, mut ep) in std::mem::take(&mut h.endpoints) {
+                ep.id = Uuid::new_v4();
+                renamed.insert(old, ep.id);
+                fresh.insert(ep.id, ep);
+            }
+            h.endpoints = fresh;
+            h.default_endpoint = h.default_endpoint.and_then(|d| renamed.get(&d).copied());
+        }
+        nodes.push(node);
+    }
+
+    // Each credential in use is copied once, whoever uses it.
+    let mut copied: HashMap<Uuid, Uuid> = HashMap::new();
+    let mut credentials = Vec::new();
+    for node in &mut nodes {
+        for reference in credential_refs(node) {
+            let CredRef::Saved(old) = *reference else {
+                continue;
+            };
+            let Some(source) = src_credentials.get(&old) else {
+                // Missing or unreadable in the source: don't leave a dangling
+                // id in the target; have the copy ask at connect instead.
+                *reference = CredRef::Prompt;
+                continue;
+            };
+            let fresh = *copied.entry(old).or_insert_with(|| {
+                let mut copy = source.clone();
+                copy.id = Uuid::new_v4();
+                credentials.push(copy.clone());
+                copy.id
+            });
+            *reference = CredRef::Saved(fresh);
+        }
+    }
+
+    // Trust for those addresses, where the target has none yet.
+    let mut known_hosts: Vec<KnownHost> = Vec::new();
+    for k in &src_trust.known_hosts {
+        let wanted = endpoints.iter().any(|(h, p, _)| k.matches(h, *p));
+        let lacking = !dst
+            .trust
+            .known_hosts
+            .iter()
+            .any(|d| d.matches(&k.host, k.port))
+            && !known_hosts.iter().any(|d| d.matches(&k.host, k.port));
+        if wanted && lacking {
+            known_hosts.push(KnownHost {
+                id: Uuid::new_v4(),
+                ..k.clone()
+            });
+        }
+    }
+    let mut pinned_certs: Vec<PinnedCert> = Vec::new();
+    for c in &src_trust.pinned_certs {
+        let wanted = endpoints.iter().any(|(h, p, pr)| c.matches(h, *p, *pr));
+        let lacking = !dst
+            .trust
+            .pinned_certs
+            .iter()
+            .chain(&pinned_certs)
+            .any(|d| d.matches(&c.host, c.port, c.protocol));
+        if wanted && lacking {
+            pinned_certs.push(PinnedCert {
+                id: Uuid::new_v4(),
+                ..c.clone()
+            });
+        }
+    }
+    let mut insecure_acks: Vec<InsecureAck> = Vec::new();
+    for a in &src_trust.insecure_acks {
+        let wanted = endpoints.iter().any(|(h, p, _)| a.matches(h, *p, a.kind));
+        let lacking = !dst
+            .trust
+            .insecure_acks
+            .iter()
+            .chain(&insecure_acks)
+            .any(|d| d.matches(&a.host, a.port, a.kind));
+        if wanted && lacking {
+            insecure_acks.push(InsecureAck {
+                id: Uuid::new_v4(),
+                ..a.clone()
+            });
+        }
+    }
+
+    let top = old_top.iter().map(|id| new_ids[id]).collect();
+    Ok(Plan {
+        old_top,
+        nodes,
+        top,
+        credentials,
+        known_hosts,
+        pinned_certs,
+        insecure_acks,
+    })
+}
+
+/// Step 3: writes the plan to `target` in one transaction. Returns the new
+/// top-level ids.
+fn apply_plan(
+    target: &HaloCore,
+    mut plan: Plan,
+    to_parent: Option<Uuid>,
+) -> Result<Vec<String>, HaloError> {
+    target.write(move |repo, tree, credentials, now| {
+        check_parent(tree, to_parent)?;
+        // New keys after the parent's last child, in selection order.
+        let mut last = sibling_keys(tree, to_parent, &[]).pop().map(|s| s.1);
+        for id in &plan.top {
+            let key = key_between(last.as_deref(), None)
+                .map_err(|e| HaloError::unexpected(&e.to_string()))?;
+            if let Some(node) = plan.nodes.iter_mut().find(|n| n.id == *id) {
+                node.sort_key = key.clone();
+            }
+            last = Some(key);
+        }
+        let mut records: Vec<NewRecord<'_>> = Vec::new();
+        records.extend(plan.nodes.iter().map(NewRecord::Node));
+        records.extend(plan.credentials.iter().map(NewRecord::Credential));
+        records.extend(plan.known_hosts.iter().map(NewRecord::KnownHost));
+        records.extend(plan.pinned_certs.iter().map(NewRecord::PinnedCert));
+        records.extend(plan.insecure_acks.iter().map(NewRecord::InsecureAck));
+        repo.save_batch(&records, now)
+            .map_err(HaloError::from_repo)?;
+        drop(records);
+        let changed: Vec<String> = plan.nodes.iter().map(|n| n.id.to_string()).collect();
+        let had_credentials = !plan.credentials.is_empty();
+        for node in plan.nodes {
+            tree.upsert(node);
+        }
+        for credential in plan.credentials {
+            credentials.insert(credential.id, credential);
+        }
+        let top = plan.top.iter().map(Uuid::to_string).collect();
+        Ok((
+            top,
+            ChangeSet {
+                nodes: changed,
+                structure: true,
+                credentials: had_credentials,
+                ..ChangeSet::default()
+            },
+        ))
+    })
+}
+
+fn named_locked(e: HaloError, name: &str) -> HaloError {
+    if e.kind() == ErrorKind::Locked {
+        HaloError::new(
+            ErrorKind::Locked,
+            format!("Unlock \u{201c}{name}\u{201d} first."),
+            false,
+        )
+    } else {
+        e
+    }
+}
+
+/// A vault taking part, with the name to show in errors.
+pub(crate) struct Side<'a> {
+    pub core: &'a HaloCore,
+    pub name: &'a str,
+}
+
+fn load_trust(repo: &mut halo_core_store::Repository, now: i64) -> Result<Trust, HaloError> {
+    Ok(Trust {
+        known_hosts: repo.load_known_hosts(now).map_err(HaloError::from_repo)?,
+        pinned_certs: repo.load_pinned_certs(now).map_err(HaloError::from_repo)?,
+        insecure_acks: repo.load_insecure_acks(now).map_err(HaloError::from_repo)?,
+    })
+}
+
+/// Copies `node_ids` (and what they carry) from `from` under `to_parent` in
+/// `to`; with `trash_source`, then moves the originals to `from`'s Trash.
+/// Returns the new top-level ids and whether the originals were trashed
+/// (always false for a copy). A failure trashing the originals after the copy
+/// committed is not an error: retrying would duplicate the copies.
+pub(crate) fn transfer(
+    from: Side<'_>,
+    node_ids: &[String],
+    to: Side<'_>,
+    to_parent: Option<&str>,
+    trash_source: bool,
+) -> Result<(Vec<String>, bool), HaloError> {
+    let ids = node_ids
+        .iter()
+        .map(|s| parse_id(s))
+        .collect::<Result<Vec<_>, _>>()?;
+    let to_parent = to_parent.map(parse_id).transpose()?;
+    // Name a locked vault before doing anything.
+    for side in [&from, &to] {
+        if side.core.state() != crate::halo_core::VaultState::Unlocked {
+            return Err(named_locked(HaloError::locked(), side.name));
+        }
+    }
+    let target = to
+        .core
+        .with_unlocked(|repo, tree, _, now| {
+            check_parent(tree, to_parent)?;
+            Ok(TargetView {
+                tree: tree.clone(),
+                trust: load_trust(repo, now)?,
+            })
+        })
+        .map_err(|e| named_locked(e, to.name))?;
+    let plan = from
+        .core
+        .with_unlocked(|repo, tree, credentials, now| {
+            let trust = load_trust(repo, now)?;
+            plan_copy(tree, credentials, &trust, &ids, &target, to_parent)
+        })
+        .map_err(|e| named_locked(e, from.name))?;
+    let old_top: Vec<String> = plan.old_top.iter().map(Uuid::to_string).collect();
+    let new_ids = apply_plan(to.core, plan, to_parent).map_err(|e| named_locked(e, to.name))?;
+    // The copy is committed; whatever happens to the source from here on is
+    // reported in the outcome, never as an error that invites a retry.
+    let source_trashed = trash_source && from.core.trash_nodes(old_top).is_ok();
+    Ok((new_ids, source_trashed))
+}
diff --git a/crates/ffi/src/tree.rs b/crates/ffi/src/tree.rs
index d24b1d3..0d16b99 100644
--- a/crates/ffi/src/tree.rs
+++ b/crates/ffi/src/tree.rs
@@ -186,7 +186,7 @@ pub(crate) fn update_node(
     Ok(())
 }
 
-fn check_parent(tree: &Tree, parent: Option<Uuid>) -> Result<(), HaloError> {
+pub(crate) fn check_parent(tree: &Tree, parent: Option<Uuid>) -> Result<(), HaloError> {
     if let Some(p) = parent {
         let node = tree.get(p).ok_or_else(HaloError::not_found)?;
         if !node.is_folder() {
@@ -199,7 +199,11 @@ fn check_parent(tree: &Tree, parent: Option<Uuid>) -> Result<(), HaloError> {
     Ok(())
 }
 
-fn sibling_keys(tree: &Tree, parent: Option<Uuid>, exclude: &[Uuid]) -> Vec<(Uuid, String)> {
+pub(crate) fn sibling_keys(
+    tree: &Tree,
+    parent: Option<Uuid>,
+    exclude: &[Uuid],
+) -> Vec<(Uuid, String)> {
     tree.children(parent)
         .into_iter()
         .filter(|n| !exclude.contains(&n.id))
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add crates/core-model/src/lib.rs crates/core-model/src/pin.rs crates/core-model/src/resolve.rs crates/core-store/src/lib.rs crates/core-store/src/records.rs crates/core-store/src/repository.rs crates/ffi/src/halo_core.rs crates/ffi/src/lib.rs crates/ffi/src/registry.rs crates/ffi/src/transfer.rs crates/ffi/src/tree.rs
git commit -m "$(cat <<'MSG'
feat(ffi): copy and move nodes between vaults

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 7: The Swift API record

**Files:**
- Create: `docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt`

**Interfaces:**
- Consumes: Tasks 3, 5, 6. Produces: `docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt`, which Plan I2 reads.

No tests: documentation only. It was generated with `uniffi-bindgen` from a host debug build, as `scripts/build-xcframework.sh` does.

- [ ] **Step 1: Apply the diff**

````diff
diff --git a/docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt b/docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt
new file mode 100644
index 0000000..aa5d0f3
--- /dev/null
+++ b/docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt
@@ -0,0 +1,79 @@
+# Swift API added by the multiple-vaults FFI (I1 tasks 5 and 6).
+# Generated: `cargo run -p halo-ffi --bin uniffi-bindgen -- generate --library target/debug/libhalo_ffi.dylib
+#   --language swift --out-dir <dir>` (the command scripts/build-xcframework.sh runs, on a debug host build),
+#   then grepped for the new declarations. Line numbers are those of that generated halo_ffi.swift.
+#
+# Not generated Swift: semantics the app relies on.
+# - VaultEntry.id is the folder name and the app's key for the vault (Keychain account `vault-key.<id>`, tabs).
+#   It equals the header's vault id for upgraded installs, new local vaults and backups added as themselves;
+#   it differs for "keep both" restores and for the iCloud vault (its header comes from the remote on join).
+# - createLocal(name:) only registers the vault; then call core(id:).createVault(passphrase:).
+# - addIcloud() throws Invalid if an iCloud vault exists. After joining, call setCachedName with the synced name.
+# - addFromBackup returns .alreadyRegistered(existingId:) instead of throwing when a registered vault has the
+#   backup's vault id: offer Replace (HaloCore.restoreBackup on that vault) or Keep Both (addFromBackupKeepBoth).
+# - remove(id:deleteData:) locks the core and ends its sessions; the app also stops its sync driver and
+#   deletes the Keychain item.
+# - copyNodes / moveNodes: both vaults must be unlocked, else HaloError kind Locked naming the vault;
+#   from == to is Invalid. moveNodes returns MoveOutcome { newIds, sourceTrashed }: the originals are trashed only
+#   after the copy committed, and if trashing then fails the call still succeeds with sourceTrashed == false.
+#   Don't retry that move (it would duplicate the copies); tell the user to delete the originals. A saved
+#   credential missing in the source becomes "ask" (CredRef Prompt) on the copy.
+# - HaloCore.vaultName() / setVaultName(name:) need the vault unlocked (throw Locked otherwise).
+# - No new HaloError kinds.
+# HaloCore additions (existing class):
+1281:     func setVaultName(name: String) throws 
+1305:     func vaultName() throws  -> String?
+#
+# VaultRegistry (protocol, lines 3274-3359; class 3360):
+3274: public protocol VaultRegistryProtocol: AnyObject, Sendable {
+3281:     func addFromBackup(path: String) throws  -> BackupAdd
+3287:     func addFromBackupKeepBoth(path: String) throws  -> VaultEntry
+3295:     func addIcloud() throws  -> VaultEntry
+3308:     func copyNodes(from: String, nodeIds: [String], to: String, toParent: String?) throws  -> [String]
+3313:     func core(id: String) throws  -> HaloCore
+3320:     func createLocal(name: String) throws  -> VaultEntry
+3329:     func moveNodes(from: String, nodeIds: [String], to: String, toParent: String?) throws  -> MoveOutcome
+3336:     func remove(id: String, deleteData: Bool) throws 
+3342:     func rename(id: String, name: String) throws 
+3347:     func reorder(ids: [String]) throws 
+3352:     func setCachedName(id: String, name: String) throws 
+3357:     func vaults()  -> [VaultEntry]
+3415: public static func `open`(rootDir: String)throws  -> VaultRegistry  {
+3431: open func addFromBackup(path: String)throws  -> BackupAdd  {
+3445: open func addFromBackupKeepBoth(path: String)throws  -> VaultEntry  {
+3461: open func addIcloud()throws  -> VaultEntry  {
+3481: open func copyNodes(from: String, nodeIds: [String], to: String, toParent: String?)throws  -> [String]  {
+3497: open func core(id: String)throws  -> HaloCore  {
+3512: open func createLocal(name: String)throws  -> VaultEntry  {
+3529: open func moveNodes(from: String, nodeIds: [String], to: String, toParent: String?)throws  -> MoveOutcome  {
+3547: open func remove(id: String, deleteData: Bool)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+3561: open func rename(id: String, name: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+3574: open func reorder(ids: [String])throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+3586: open func setCachedName(id: String, name: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+3599: open func vaults() -> [VaultEntry]  {
+#
+# VaultEntry (record):
+5793: public struct VaultEntry: Equatable, Hashable {
+5797:     public var id: String
+5798:     public var kind: VaultKind
+5802:     public var name: String
+5806:     public var order: UInt32
+5832: extension VaultEntry: Sendable {}
+#
+# MoveOutcome (record):
+4913: public struct MoveOutcome: Equatable, Hashable {
+4917:     public var newIds: [String]
+4922:     public var sourceTrashed: Bool
+4944: extension MoveOutcome: Sendable {}
+#
+# BackupAdd (enum):
+5969: public enum BackupAdd: Equatable, Hashable {
+5971:     case added(entry: VaultEntry
+5978:     case alreadyRegistered(existingId: String
+5988: extension BackupAdd: Sendable {}
+#
+# VaultKind (enum):
+9164: public enum VaultKind: Equatable, Hashable {
+9166:     case icloud
+9167:     case local
+9176: extension VaultKind: Sendable {}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt
git commit -m "$(cat <<'MSG'
docs(ffi): Swift API record for the vault registry, copy and move

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

