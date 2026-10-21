# Halo App Shell — Plan B1: Tree, inspector and credentials API

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Extend `halo-ffi` with everything the SwiftUI connection manager needs: tree queries and commands with positions, search, Favorites and Trash; a data-driven inspector with inherited values and their origins; a credentials API with write-only secrets; and Recovery Key regeneration. Everything is tested in Rust, and the app still builds against the new bindings.

**Architecture:**
- `HaloCore`'s unlocked state gains an in-memory credential map, loaded alongside the tree.
- Two crate-private helpers run closures against the unlocked state under the lock:
  - `read` for queries;
  - `write` for commands. It persists through the `Repository` and returns a `ChangeSet`, which is sent after the lock is released.
- New FFI modules `tree.rs`, `inspector.rs` and `credentials.rs` each add an `#[uniffi::export] impl HaloCore` block.
- **Inspector schema:** it lives in Rust as typed field tables over the `core-model` settings structs. Swift renders whatever comes back.
- **Core crates:** they gain the small pieces this needs:
  - the vault: `regenerate_recovery`;
  - the store: tombstone deletes and credential loading;
  - the model: resolution "under a folder", `is_live`, `subtree` and `trashed`.

**Tech Stack:** Rust 1.99, UniFFI 0.32, existing `halo-core-*` crates.

**Spec:** `docs/superpowers/specs/2026-10-21-halo-app-shell-design.md` (§4.2–§4.4, §6.1 Settings). Plan B2, the SwiftUI side, is written after B1 lands, against the real generated Swift.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **Per-task gate:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked` must all pass. Only the task that adds a dependency (Task 4 adds `uuid` to `halo-ffi`) updates and commits `Cargo.lock`.
- **Ids:** they cross the FFI as `String` UUIDs. An unparsable id returns `ErrorKind::Invalid`; a missing node or credential returns `ErrorKind::NotFound`.
- **Secrets:** no query returns secret material. `SecretInput` has a redacting `Debug` and moves its strings into `SecretText` without copying them.
- **Deletes:** every write goes through `Repository`, so the outbox sees it. Hard deletes are sync tombstones: `deleted = true`, an empty envelope, queued in the outbox.
- **Notifications:** every command sends exactly one `ChangeSet`, after releasing the core lock. `structure = true` whenever parents, order, visibility (trash or restore) or the set of nodes changed.
- **Swift-facing names:** no UniFFI type may shadow a SwiftUI type the app uses, so use `InspectorSection`, not `Section`. No enum case may be named `None`, because it clashes with Swift's `Optional.none`.
- **MSRV:** the workspace declares `rust-version = "1.80"`, so don't use std APIs newer than that, such as `Option::is_none_or`. Use `map_or(true, …)` instead.
- Agents never use MCP or connector tools, and never push.

## Deviations from the spec

- **The plan is split:** Plan B is now B1 (this Rust API) and B2 (SwiftUI). Swift written against unverified generated names was the biggest risk in Plan A.
- **`FieldValue::Resolution`** carries `mode` (`fit_window` / `match_display` / `fixed`) plus `width` and `height`; the spec had only `{w, h}`. Icon and Color are plain `Text` fields (an SF Symbol name and `#RRGGBB`) in this milestone.
- **Renamed types and cases:** `Section` → `InspectorSection`. `CredChoice::None` → `CredChoice::NoCredential`. `FieldValue::None` → `FieldValue::Empty`.
- **`CredentialUpdate.domain`** is an `Option<String>` plus a `clear_domain: bool`, instead of `Option<Option<String>>`, because nested optionals are awkward in Swift.
- **New `InspectorModel.links`:** a list of `InspectorLink { title, target }`, so the UI can navigate from a folder to its per-protocol defaults and from a host to each connection.
- **New `NodeRow.endpoints`:** a list of `EndpointRow { id, protocol, label, is_default }`, so the sidebar can expand hosts that have several connections.
- **`move_nodes`** validates every node before writing anything, then saves each node. That is several store transactions, not one. A crash part-way through leaves a valid, partially moved tree.
- **Trash:** trashing marks only the selected nodes. Their descendants are hidden because an ancestor is trashed (`Tree::is_live`). Restoring a node whose parent is still trashed or missing moves it to the end of the root. Emptying the Trash tombstones each trashed node and its whole subtree.

---

### Task 1: Vault — `regenerate_recovery`

**Files:**
- Modify: `crates/core-vault/src/header.rs`

**Interfaces:**
- Produces: `VaultHeader::regenerate_recovery(&self, passphrase: &str, kdf: KdfParams) -> Result<(VaultHeader, RecoveryKey), VaultError>`.
  - It unlocks with the passphrase (a wrong one returns `BadSecret`) and checks `kdf` against the creation minimum (`WeakKdf`).
  - It creates a new `RecoveryKey`, a new recovery salt and `recovery_kdf = kdf`, re-wraps the vault key and re-seals `key_check`.
  - The passphrase wrap is unchanged.

- [ ] **Step 1: Write the failing tests** (in `header.rs` `mod tests`)
```rust
    #[test]
    fn regenerate_recovery_replaces_only_the_recovery_wrap() {
        let v = create_vault("pw", KDF).unwrap();
        let (h2, new_code) = v.header.regenerate_recovery("pw", KDF).unwrap();
        assert_eq!(h2.wrapped_by_passphrase, v.header.wrapped_by_passphrase);
        assert_ne!(h2.recovery_salt, v.header.recovery_salt);
        h2.verify_key(&v.key).unwrap();
        let typed = RecoveryKey::parse(&new_code.display()).unwrap();
        assert_eq!(h2.unlock_with_recovery(&typed).unwrap().as_bytes(), v.key.as_bytes());
        let old = RecoveryKey::parse(&v.recovery_key.display()).unwrap();
        assert_eq!(h2.unlock_with_recovery(&old).unwrap_err(), VaultError::BadSecret);
        assert_eq!(h2.unlock_with_passphrase("pw").unwrap().as_bytes(), v.key.as_bytes());
    }

    #[test]
    fn regenerate_recovery_checks_passphrase_and_kdf() {
        let v = create_vault("pw", KDF).unwrap();
        assert_eq!(v.header.regenerate_recovery("nope", KDF).err().unwrap(), VaultError::BadSecret);
        let weak = KdfParams { m_cost_kib: 16, t_cost: 1, p_cost: 1 };
        assert_eq!(v.header.regenerate_recovery("pw", weak).err().unwrap(), VaultError::WeakKdf);
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-vault regenerate`
Expected: compile error (`no method named regenerate_recovery`).

- [ ] **Step 3: Implement** (add to `impl VaultHeader`)
```rust
    /// Replaces the Recovery Key. Requires the passphrase; the passphrase wrap is unchanged.
    pub fn regenerate_recovery(
        &self,
        passphrase: &str,
        kdf: KdfParams,
    ) -> Result<(VaultHeader, RecoveryKey), VaultError> {
        kdf.check_create()?;
        let key = self.unlock_with_passphrase(passphrase)?;
        let recovery_key = RecoveryKey::generate();
        let mut next = self.clone();
        next.recovery_salt = random_salt();
        next.recovery_kdf = kdf;
        let rkek = derive_kek(recovery_key.as_bytes(), &next.recovery_salt, kdf)?;
        next.wrapped_by_recovery = wrap(&rkek, next.vault_id, RT_WRAP_RECOVERY, &key)?;
        next.seal_check(&key)?;
        Ok((next, recovery_key))
    }
```

- [ ] **Step 4: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/core-vault
git commit -m "feat(vault): regenerate the Recovery Key behind the passphrase"
```

---

### Task 2: Store — tombstone deletes and credential loading

**Files:**
- Modify: `crates/core-store/src/repository.rs`, `crates/core-store/src/lib.rs`

**Interfaces:**
- Produces:
  - `Repository::delete_record(&mut self, id: Uuid, rtype: &str, now_ms: i64) -> Result<(), RepoError>`, which writes a tombstone row (`deleted = true`, empty envelope) and queues it;
  - `Repository::load_credentials(&mut self, now_ms: i64) -> Result<LoadedCredentials, RepoError>`, applying the same classification rules as `load_tree`;
  - `pub struct LoadedCredentials { pub credentials: Vec<Credential>, pub quarantined: usize, pub newer_schema: usize, pub unreadable: usize }`.
- `load_tree` keeps its exact behaviour. Both loaders share one private `load_rows`.

- [ ] **Step 1: Write the failing tests** (append a new module at the end of `repository.rs`)
```rust
#[cfg(test)]
mod delete_and_credential_tests {
    use super::*;
    use halo_core_model::{CredentialSecret, SecretText};

    fn cred(name: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: "admin".into(),
            domain: None,
            secret: CredentialSecret::Password { password: SecretText::new("pw") },
        }
    }

    #[test]
    fn delete_record_tombstones_and_queues() {
        let mut r = Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let node = Node::new_folder("Prod", None, "V");
        r.save_node(&node, 1).unwrap();
        r.store_mut().mark_pushed(node.id, "v1").unwrap();
        r.delete_record(node.id, RTYPE_NODE, 2).unwrap();
        let row = r.store().get(node.id).unwrap().unwrap();
        assert!(row.deleted);
        assert!(row.envelope.is_empty());
        assert_eq!(row.remote_version.as_deref(), Some("v1"));
        assert_eq!(r.store().outbox(10).unwrap(), vec![node.id]);
        assert!(r.load_tree(3).unwrap().tree.is_empty());
    }

    #[test]
    fn load_credentials_returns_live_credentials() {
        let mut r = Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let (a, b) = (cred("a"), cred("b"));
        r.save_credential(&a, 1).unwrap();
        r.save_credential(&b, 2).unwrap();
        r.delete_record(b.id, RTYPE_CREDENTIAL, 3).unwrap();
        let loaded = r.load_credentials(4).unwrap();
        assert_eq!(loaded.credentials, vec![a]);
        assert_eq!(loaded.quarantined, 0);
    }

    #[test]
    fn corrupt_credential_is_quarantined() {
        let mut r = Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let a = cred("a");
        r.save_credential(&a, 1).unwrap();
        let mut row = r.store().get(a.id).unwrap().unwrap();
        let last = row.envelope.len() - 1;
        row.envelope[last] ^= 0xFF;
        r.store_mut().put_local(&row, 2).unwrap();
        let loaded = r.load_credentials(3).unwrap();
        assert!(loaded.credentials.is_empty());
        assert_eq!(loaded.quarantined, 1);
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-store`
Expected: compile errors (`no method delete_record`, `no method load_credentials`).

- [ ] **Step 3: Implement**

In `repository.rs`, add:
```rust
#[derive(Debug, Default)]
pub struct LoadedCredentials {
    pub credentials: Vec<Credential>,
    pub quarantined: usize,
    pub newer_schema: usize,
    pub unreadable: usize,
}

#[derive(Debug, Default)]
struct LoadCounts {
    quarantined: usize,
    newer_schema: usize,
    unreadable: usize,
}
```
Then replace the whole `load_tree` method with the following three methods, and add `delete_record`:
```rust
    /// Decrypts every node. Unreadable rows are quarantined, newer-schema rows skipped.
    ///
    /// For an unverified key only: if every attempted row fails to decrypt and
    /// none succeeds, the key is assumed wrong: returns [`RepoError::WrongVaultKey`]
    /// and quarantines nothing.
    pub fn load_tree(&mut self, now_ms: i64) -> Result<LoadedTree, RepoError> {
        let (nodes, counts) = self.load_rows::<Node>(RTYPE_NODE, now_ms, |n| n.id)?;
        let mut tree = Tree::new();
        for node in nodes {
            tree.upsert(node);
        }
        Ok(LoadedTree {
            tree,
            quarantined: counts.quarantined,
            newer_schema: counts.newer_schema,
            unreadable: counts.unreadable,
        })
    }

    /// Decrypts every live credential, with the same rules as [`Self::load_tree`].
    pub fn load_credentials(&mut self, now_ms: i64) -> Result<LoadedCredentials, RepoError> {
        let (credentials, counts) =
            self.load_rows::<Credential>(RTYPE_CREDENTIAL, now_ms, |c| c.id)?;
        Ok(LoadedCredentials {
            credentials,
            quarantined: counts.quarantined,
            newer_schema: counts.newer_schema,
            unreadable: counts.unreadable,
        })
    }

    /// Replaces a record with a sync tombstone (empty envelope, `deleted = true`) and queues it.
    pub fn delete_record(&mut self, id: Uuid, rtype: &str, now_ms: i64) -> Result<(), RepoError> {
        let row = RecordRow {
            id,
            rtype: rtype.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: Vec::new(),
            deleted: true,
            remote_version: None,
        };
        self.store.put_local(&row, now_ms)?;
        Ok(())
    }

    fn load_rows<T: DeserializeOwned>(
        &mut self,
        rtype: &str,
        now_ms: i64,
        id_of: fn(&T) -> Uuid,
    ) -> Result<(Vec<T>, LoadCounts), RepoError> {
        let mut counts = LoadCounts::default();
        let mut items = Vec::new();
        // Pass 1: classify every row without mutating the store.
        let mut failures: Vec<(Uuid, String)> = Vec::new();
        let mut decrypted = 0usize;
        let mut decrypt_failures = 0usize;
        for row in self.store.list_by_type(rtype)? {
            if row.deleted {
                continue;
            }
            if row.schema > SCHEMA_VERSION {
                counts.newer_schema += 1;
                continue;
            }
            match self.decrypt::<T>(&row) {
                Ok(item) if id_of(&item) == row.id => {
                    decrypted += 1;
                    items.push(item);
                }
                Ok(_) => {
                    decrypted += 1;
                    failures.push((row.id, "record id mismatch".to_owned()));
                }
                Err(RepoError::Vault(
                    VaultError::UnsupportedVersion(_) | VaultError::WrongKeyId { .. },
                )) => counts.unreadable += 1,
                Err(e) => {
                    match &e {
                        RepoError::Vault(VaultError::Decrypt) => decrypt_failures += 1,
                        // A parse failure means the AEAD opened: the key is right.
                        RepoError::Json(_) => decrypted += 1,
                        _ => {}
                    }
                    failures.push((row.id, quarantine_reason(&e)));
                }
            }
        }
        if !self.key_verified && decrypt_failures > 0 && decrypted == 0 {
            return Err(RepoError::WrongVaultKey);
        }
        // Pass 2: quarantine the failures.
        for (id, reason) in failures {
            self.store.quarantine(id, &reason, now_ms)?;
            counts.quarantined += 1;
        }
        Ok((items, counts))
    }
```
In `lib.rs`, export `LoadedCredentials`: `pub use repository::{LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_NODE};`.

- [ ] **Step 4: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/core-store
git commit -m "feat(store): tombstone deletes and credential loading"
```

---

### Task 3: Model — resolution under a folder, liveness, subtree, Trash

**Files:**
- Modify: `crates/core-model/src/resolve.rs`, `crates/core-model/src/tree.rs`

**Interfaces:**
- Produces (on `Tree`):
  - `folder_chain(&self, start: Option<Uuid>) -> Vec<(Origin, &Defaults)>`: `start` itself, if it is a folder, then its ancestor folders, nearest first.
  - `resolve_settings_under(&self, parent: Option<Uuid>, settings: &ProtocolSettings) -> EffectiveSettings`.
  - `resolve_port_under(&self, parent: Option<Uuid>, own: &Inheritable<u16>, protocol: Protocol) -> Resolved<u16>`.
  - `resolve_generic_credential_under(&self, parent: Option<Uuid>, own: CredRef) -> Resolved<CredRef>`: own, then each folder's *generic* credential, then `Prompt` (BuiltIn).
  - `resolve_protocol_credential_under(&self, parent: Option<Uuid>, own: CredRef, protocol: Protocol) -> Resolved<CredRef>`: own, then for each folder its protocol credential and then its generic one, then `Prompt`.
  - `is_live(&self, id: Uuid) -> bool`: the node exists, isn't trashed, and has no trashed ancestor.
  - `subtree(&self, id: Uuid) -> Vec<Uuid>`: the node plus all descendants, including trashed ones. Safe against cycles.
  - `trashed(&self) -> Vec<&Node>`: trashed nodes whose parent is absent, missing or not trashed, sorted by `(name, id)`.

- [ ] **Step 1: Write the failing tests**

`resolve.rs` `mod tests` (uses the existing `fixture()`):
```rust
    #[test]
    fn resolve_under_folder_uses_folder_then_ancestors() {
        let mut fx = fixture();
        fx.tree.get_mut(fx.prod).unwrap().as_folder_mut().unwrap().defaults.ssh.port =
            Inheritable::Value(2222);
        let own = Inheritable::Inherit;
        assert_eq!(
            fx.tree.resolve_port_under(Some(fx.linux), &own, Protocol::Ssh),
            Resolved { value: 2222, origin: Origin::Folder(fx.prod) }
        );
        assert_eq!(
            fx.tree.resolve_port_under(None, &own, Protocol::Ssh),
            Resolved { value: 22, origin: Origin::BuiltIn }
        );
        let settings = ProtocolSettings::new_default(Protocol::Rdp);
        let EffectiveSettings::Rdp(rdp) = fx.tree.resolve_settings_under(Some(fx.linux), &settings) else {
            panic!("not rdp")
        };
        assert_eq!(rdp.resolution.origin, Origin::BuiltIn);
    }

    #[test]
    fn credential_chains_under_folder() {
        let fx = fixture();
        assert_eq!(
            fx.tree.resolve_generic_credential_under(Some(fx.linux), CredRef::Inherit),
            Resolved { value: CredRef::Saved(fx.root_key), origin: Origin::Folder(fx.linux) }
        );
        assert_eq!(
            fx.tree.resolve_generic_credential_under(None, CredRef::Inherit),
            Resolved { value: CredRef::Prompt, origin: Origin::BuiltIn }
        );
        let id = Uuid::new_v4();
        assert_eq!(
            fx.tree.resolve_protocol_credential_under(Some(fx.linux), CredRef::Saved(id), Protocol::Ssh),
            Resolved { value: CredRef::Saved(id), origin: Origin::Own }
        );
    }
```
`tree.rs` `mod tests`:
```rust
    #[test]
    fn liveness_subtree_and_trash() {
        let mut t = Tree::new();
        let a = folder("a", None, "V");
        let b = folder("b", Some(a.id), "V");
        let c = Node::new_host("c", Some(b.id), "V", "10.0.0.1");
        let (a_id, b_id, c_id) = (a.id, b.id, c.id);
        t.upsert(a);
        t.upsert(b);
        t.upsert(c);
        assert!(t.is_live(c_id));
        t.get_mut(b_id).unwrap().deleted_at = Some(1);
        assert!(!t.is_live(b_id));
        assert!(!t.is_live(c_id), "descendant of a trashed folder is hidden");
        assert!(t.is_live(a_id));
        let ids: Vec<Uuid> = t.trashed().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![b_id]);
        let mut sub = t.subtree(a_id);
        sub.sort();
        let mut expected = vec![a_id, b_id, c_id];
        expected.sort();
        assert_eq!(sub, expected);
        assert!(!t.is_live(Uuid::new_v4()));
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-model`
Expected: compile errors (`no method resolve_port_under`, `is_live`, and so on).

- [ ] **Step 3: Implement**

In `resolve.rs`, add a second `impl Tree` block:
```rust
impl Tree {
    /// Folder defaults that apply under `start`: `start` itself (if a folder),
    /// then its ancestor folders, nearest first.
    pub fn folder_chain(&self, start: Option<Uuid>) -> Vec<(Origin, &Defaults)> {
        let Some(start) = start else {
            return Vec::new();
        };
        let Some(node) = self.get(start) else {
            return Vec::new();
        };
        std::iter::once(node)
            .chain(self.ancestors(start))
            .filter_map(|n| n.as_folder().map(|f| (Origin::Folder(n.id), &f.defaults)))
            .collect()
    }

    /// Resolves `settings` as if they belonged to an endpoint directly under `parent`.
    /// For a folder's own defaults, pass the folder's parent: its values report `Own`.
    pub fn resolve_settings_under(
        &self,
        parent: Option<Uuid>,
        settings: &ProtocolSettings,
    ) -> EffectiveSettings {
        let folders = self.folder_chain(parent);
        match settings {
            ProtocolSettings::Rdp(s) => EffectiveSettings::Rdp(resolve_rdp(s, &folders)),
            ProtocolSettings::Ssh(s) => EffectiveSettings::Ssh(resolve_ssh(s, &folders)),
            ProtocolSettings::Vnc(s) => EffectiveSettings::Vnc(resolve_vnc(s, &folders)),
            ProtocolSettings::ScreenSharing(s) => {
                EffectiveSettings::ScreenSharing(resolve_screen_sharing(s, &folders))
            }
        }
    }

    pub fn resolve_port_under(
        &self,
        parent: Option<Uuid>,
        own: &Inheritable<u16>,
        protocol: Protocol,
    ) -> Resolved<u16> {
        let folders = self.folder_chain(parent);
        first_set(
            std::iter::once((Origin::Own, own))
                .chain(folders.iter().map(|(o, d)| (*o, d.port_for(protocol)))),
            protocol.default_port(),
        )
    }

    /// A folder's or host's own credential, inherited through folders' generic credentials.
    pub fn resolve_generic_credential_under(
        &self,
        parent: Option<Uuid>,
        own: CredRef,
    ) -> Resolved<CredRef> {
        if own != CredRef::Inherit {
            return Resolved { value: own, origin: Origin::Own };
        }
        for (origin, defaults) in self.folder_chain(parent) {
            if defaults.credential != CredRef::Inherit {
                return Resolved { value: defaults.credential, origin };
            }
        }
        Resolved { value: CredRef::Prompt, origin: Origin::BuiltIn }
    }

    /// A folder's per-protocol credential: own, then each folder's protocol and generic credential.
    pub fn resolve_protocol_credential_under(
        &self,
        parent: Option<Uuid>,
        own: CredRef,
        protocol: Protocol,
    ) -> Resolved<CredRef> {
        if own != CredRef::Inherit {
            return Resolved { value: own, origin: Origin::Own };
        }
        for (origin, defaults) in self.folder_chain(parent) {
            for c in [defaults.credential_for(protocol), defaults.credential] {
                if c != CredRef::Inherit {
                    return Resolved { value: c, origin };
                }
            }
        }
        Resolved { value: CredRef::Prompt, origin: Origin::BuiltIn }
    }
}
```
In `tree.rs`, add to `impl Tree`:
```rust
    /// The node exists, isn't in the Trash, and no ancestor is in the Trash.
    pub fn is_live(&self, id: Uuid) -> bool {
        match self.get(id) {
            Some(node) if node.deleted_at.is_none() => {
                self.ancestors(id).iter().all(|a| a.deleted_at.is_none())
            }
            _ => false,
        }
    }

    /// `id` and every descendant (including trashed ones). Safe against cycles.
    pub fn subtree(&self, id: Uuid) -> Vec<Uuid> {
        let mut out = vec![id];
        let mut seen = HashSet::from([id]);
        let mut i = 0;
        while i < out.len() {
            let current = out[i];
            i += 1;
            for n in self.nodes.values() {
                if n.parent_id == Some(current) && seen.insert(n.id) {
                    out.push(n.id);
                }
            }
        }
        out
    }

    /// Top-level Trash entries: trashed nodes whose parent isn't itself trashed.
    pub fn trashed(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.deleted_at.is_some())
            .filter(|n| {
                n.parent_id
                    .and_then(|p| self.nodes.get(&p))
                    .map_or(true, |p| p.deleted_at.is_none())
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }
```

- [ ] **Step 4: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/core-model
git commit -m "feat(model): resolution under a folder, liveness, subtree and Trash listing"
```

---

### Task 4: FFI — credentials in the unlocked state; `read`/`write` helpers

**Files:**
- Modify: `crates/ffi/Cargo.toml`, `crates/ffi/src/error.rs`, `crates/ffi/src/halo_core.rs`, `Cargo.lock`

**Interfaces:**
- Produces:
  - `Phase::Unlocked` gains `credentials: BTreeMap<Uuid, Credential>`. `install` fills it with `Repository::load_credentials`, and `create_vault` starts it empty. `CoreStatus` sums the tree and credential counts. The quarantine count is read after both loads.
  - `pub(crate) fn read<R>(&self, f: impl FnOnce(&Tree, &BTreeMap<Uuid, Credential>) -> Result<R, HaloError>) -> Result<R, HaloError>`: returns `Locked` unless the vault is unlocked.
  - `pub(crate) fn write<R>(&self, f: impl FnOnce(&mut Repository, &mut Tree, &mut BTreeMap<Uuid, Credential>, i64) -> Result<(R, ChangeSet), HaloError>) -> Result<R, HaloError>`: notifies with the returned `ChangeSet` after unlocking.
  - `HaloError::not_found()` and `HaloError::in_use(message: String)`.
  - `#[cfg(test)] pub(crate) fn unlocked_test_core() -> (tempfile::TempDir, Arc<HaloCore>)`.

- [ ] **Step 1: Dependencies.** Add `uuid.workspace = true` to `[dependencies]` in `crates/ffi/Cargo.toml`.

- [ ] **Step 2: Errors.** Add to `impl HaloError` in `error.rs`:
```rust
    #[allow(dead_code)] // first used in Task 5; remove this allow in Task 7
    pub(crate) fn not_found() -> Self {
        Self::new(ErrorKind::NotFound, "That item no longer exists.", false)
    }

    #[allow(dead_code)] // first used in Task 7; remove this allow in Task 7
    pub(crate) fn in_use(message: String) -> Self {
        Self::new(ErrorKind::InUse, message, false)
    }
```

- [ ] **Step 3: Write the failing test** (in `halo_core.rs` `mod tests`)
```rust
    #[test]
    fn read_and_write_need_an_unlocked_vault() {
        let (_dir, c) = unlocked_test_core();
        assert_eq!(c.read(|tree, creds| Ok(tree.len() + creds.len())).unwrap(), 0);
        let n = c
            .write(|_, _, _, now| Ok((now > 0, ChangeSet::default())))
            .unwrap();
        assert!(n);
        c.lock();
        assert_eq!(kind(c.read(|_, _| Ok(()))), ErrorKind::Locked);
        assert_eq!(kind(c.write(|_, _, _, _| Ok(((), ChangeSet::default())))), ErrorKind::Locked);
    }
```

- [ ] **Step 4: Implement**
- **Imports:** add `use std::collections::BTreeMap;`, `use halo_core_model::Credential;` and `use uuid::Uuid;` to `halo_core.rs`.
- **The variant:** replace `Phase::Unlocked`'s fields with:
```rust
    Unlocked {
        repo: Repository,
        header: VaultHeader,
        tree: Tree,
        credentials: BTreeMap<Uuid, Credential>,
        status: CoreStatus,
    },
```
  This also removes the `#[allow(dead_code)]` on `tree`.
- **`create_vault`:** add `credentials: BTreeMap::new(),` to the `Phase::Unlocked { … }` it builds.
- **`install`:** replace the block from `let loaded = repo.load_tree(now_ms()).map_err(HaloError::from_repo);` through the end of the `Ok((loaded, quarantined)) => { … }` arm with:
```rust
            let now = now_ms();
            let loaded = repo.load_tree(now).map_err(HaloError::from_repo).and_then(|tree| {
                let creds = repo.load_credentials(now).map_err(HaloError::from_repo)?;
                let quarantined = repo
                    .store()
                    .quarantine_count()
                    .map_err(HaloError::from_store)?;
                Ok((tree, creds, quarantined))
            });
            match loaded {
                Ok((loaded, creds, quarantined)) => {
                    let status = CoreStatus {
                        quarantined,
                        unreadable: (loaded.unreadable + creds.unreadable) as u32,
                        newer_schema: (loaded.newer_schema + creds.newer_schema) as u32,
                    };
                    inner.phase = Phase::Unlocked {
                        repo,
                        header: current,
                        tree: loaded.tree,
                        credentials: creds.credentials.into_iter().map(|c| (c.id, c)).collect(),
                        status,
                    };
                }
```
  (The `Err(e) => { … }` arm stays as it is.)
- **The helpers:** add them to the non-exported `impl HaloCore` block:
```rust
    /// Runs a query against the unlocked vault.
    #[allow(dead_code)] // first used in Task 5; remove this allow in Task 7
    pub(crate) fn read<R>(
        &self,
        f: impl FnOnce(&Tree, &BTreeMap<Uuid, Credential>) -> Result<R, HaloError>,
    ) -> Result<R, HaloError> {
        match &self.lock_inner().phase {
            Phase::Unlocked {
                tree, credentials, ..
            } => f(tree, credentials),
            _ => Err(HaloError::locked()),
        }
    }

    /// Runs a command against the unlocked vault, then notifies (lock released).
    #[allow(dead_code)] // first used in Task 5; remove this allow in Task 7
    pub(crate) fn write<R>(
        &self,
        f: impl FnOnce(
            &mut Repository,
            &mut Tree,
            &mut BTreeMap<Uuid, Credential>,
            i64,
        ) -> Result<(R, ChangeSet), HaloError>,
    ) -> Result<R, HaloError> {
        let (result, change) = {
            let mut inner = self.lock_inner();
            match &mut inner.phase {
                Phase::Unlocked {
                    repo,
                    tree,
                    credentials,
                    ..
                } => f(repo, tree, credentials, now_ms())?,
                _ => return Err(HaloError::locked()),
            }
        };
        self.notify(change);
        Ok(result)
    }
```
- **The test helper:** add it after the `impl` blocks, outside `mod tests`, so the other modules' tests can use it:
```rust
#[cfg(test)]
pub(crate) fn unlocked_test_core() -> (tempfile::TempDir, Arc<HaloCore>) {
    let dir = tempfile::tempdir().unwrap();
    let core = HaloCore::open_with_kdf(dir.path(), KdfParams::INSECURE_FOR_TESTS).unwrap();
    core.create_vault("pw".into()).unwrap();
    (dir, core)
}
```

- [ ] **Step 5: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add Cargo.lock crates/ffi
git commit -m "feat(ffi): load credentials on unlock; read/write helpers for vault commands"
```

---

### Task 5: FFI — tree queries and commands

**Files:**
- Create: `crates/ffi/src/tree.rs`
- Modify: `crates/ffi/src/lib.rs`

**Interfaces:**
- Consumes:
  - `read`, `write` and `unlocked_test_core` (Task 4);
  - `Tree::{children, orphans, favorites, trashed, is_live, subtree, ancestors, iter, get, upsert, remove}` and `key_between` (model);
  - `Repository::{save_node, delete_record}` and `RTYPE_NODE` (store).
- Produces the UniFFI types:
  - `NodeKindTag { Folder, Host }` and `ProtocolTag { Rdp, Ssh, Vnc, ScreenSharing }`, with `From` conversions to and from `Protocol`;
  - `EndpointRow { id, protocol, label: Option<String>, is_default }`;
  - `NodeRow { id, parent_id, kind, name, icon, color, address, protocols, endpoints, has_children, favorite, deleted }`;
  - `SearchHit { row, path }`;
  - `Position { Start, End, Before { id }, After { id } }`.
- Produces the methods:
  - queries: `children`, `orphans`, `favorites`, `trash`, `search`, `path`;
  - commands: `create_folder`, `create_host`, `add_endpoint`, `remove_endpoint`, `set_default_endpoint`, `rename`, `move_nodes`, `set_favorite`, `trash_nodes`, `restore_nodes`, `empty_trash -> u32`.
- Crate-visible helpers for Tasks 6–7:
  - `parse_id(&str) -> Result<Uuid, HaloError>`;
  - `row(&Tree, &Node) -> NodeRow`;
  - `save(&mut Repository, &Node, i64)`;
  - `update_node(repo, tree, id, now, f)`.

- [ ] **Step 1: Write the failing tests** (in a `mod tests` at the end of `tree.rs`; create the file holding only these tests and the imports below for now)
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::ErrorKind;
    use std::sync::Arc;

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    fn names(rows: &[NodeRow]) -> Vec<String> {
        rows.iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn create_with_positions_and_children_order() {
        let (_d, c) = unlocked_test_core();
        let b = c.create_folder(None, "B".into(), Position::End).unwrap();
        c.create_folder(None, "D".into(), Position::End).unwrap();
        c.create_folder(None, "A".into(), Position::Start).unwrap();
        c.create_folder(None, "C".into(), Position::After { id: b.clone() }).unwrap();
        assert_eq!(names(&c.children(None).unwrap()), ["A", "B", "C", "D"]);
        assert_eq!(kind(c.create_folder(None, "  ".into(), Position::End)), ErrorKind::Invalid);
        assert_eq!(kind(c.children(Some("nope".into()))), ErrorKind::Invalid);
    }

    #[test]
    fn hosts_have_rows_with_protocols_and_endpoints() {
        let (_d, c) = unlocked_test_core();
        let f = c.create_folder(None, "Prod".into(), Position::End).unwrap();
        let h = c
            .create_host(Some(f.clone()), "db01".into(), "10.99.4.21".into(),
                vec![ProtocolTag::Vnc, ProtocolTag::Ssh, ProtocolTag::Ssh], Position::End)
            .unwrap();
        let rows = c.children(Some(f.clone())).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, h);
        assert_eq!(row.kind, NodeKindTag::Host);
        assert_eq!(row.address.as_deref(), Some("10.99.4.21"));
        assert_eq!(row.protocols, vec![ProtocolTag::Ssh, ProtocolTag::Vnc]);
        assert_eq!(row.endpoints.len(), 2);
        assert_eq!(row.endpoints.iter().filter(|e| e.is_default).count(), 1);
        assert!(c.children(None).unwrap()[0].has_children);

        let rdp = c.add_endpoint(h.clone(), ProtocolTag::Rdp).unwrap();
        c.set_default_endpoint(h.clone(), rdp.clone()).unwrap();
        let row = c.children(Some(f.clone())).unwrap().remove(0);
        assert!(row.endpoints.iter().any(|e| e.id == rdp && e.is_default));
        c.remove_endpoint(h.clone(), rdp).unwrap();
        let row = c.children(Some(f)).unwrap().remove(0);
        assert_eq!(row.endpoints.iter().filter(|e| e.is_default).count(), 1);
        assert_eq!(kind(c.create_host(None, "x".into(), " ".into(), vec![], Position::End)), ErrorKind::Invalid);
    }

    #[test]
    fn move_rename_and_cycles() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let b = c.create_folder(None, "B".into(), Position::End).unwrap();
        let h = c.create_host(None, "h".into(), "h.local".into(), vec![ProtocolTag::Ssh], Position::End).unwrap();
        c.move_nodes(vec![b.clone(), h.clone()], Some(a.clone()), Position::End).unwrap();
        assert_eq!(names(&c.children(Some(a.clone())).unwrap()), ["B", "h"]);
        assert_eq!(kind(c.move_nodes(vec![a.clone()], Some(b.clone()), Position::End)), ErrorKind::Invalid);
        assert_eq!(kind(c.move_nodes(vec![b.clone()], Some(h.clone()), Position::End)), ErrorKind::Invalid);
        c.rename(b.clone(), " Bee ".into()).unwrap();
        assert_eq!(names(&c.children(Some(a.clone())).unwrap()), ["Bee", "h"]);
        assert_eq!(c.path(h).unwrap(), vec!["A".to_string()]);
    }

    #[test]
    fn favorites_trash_restore_and_empty() {
        let (dir, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let h = c.create_host(Some(a.clone()), "h".into(), "h.local".into(), vec![ProtocolTag::Ssh], Position::End).unwrap();
        c.set_favorite(vec![h.clone()], true).unwrap();
        assert_eq!(names(&c.favorites().unwrap()), ["h"]);

        c.trash_nodes(vec![a.clone()]).unwrap();
        assert!(c.children(None).unwrap().is_empty());
        assert!(c.favorites().unwrap().is_empty(), "hidden under a trashed folder");
        assert_eq!(names(&c.trash().unwrap()), ["A"]);
        assert!(c.search("h.local".into()).unwrap().is_empty());

        c.restore_nodes(vec![a.clone()]).unwrap();
        assert_eq!(names(&c.children(None).unwrap()), ["A"]);

        c.trash_nodes(vec![a.clone()]).unwrap();
        assert_eq!(c.empty_trash().unwrap(), 2);
        assert!(c.trash().unwrap().is_empty());

        // Persisted: reopen and unlock.
        let key = {
            c.lock();
            c.unlock_with_passphrase("pw".into()).unwrap()
        };
        assert!(c.children(None).unwrap().is_empty());
        drop(c);
        let reopened = HaloCore::open_with_kdf(dir.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS).unwrap();
        reopened.unlock_with_key(key.bytes).unwrap();
        assert!(reopened.children(None).unwrap().is_empty());
    }

    #[test]
    fn restore_under_trashed_parent_goes_to_root() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "A".into(), Position::End).unwrap();
        let h = c.create_host(Some(a.clone()), "h".into(), "h.local".into(), vec![], Position::End).unwrap();
        c.trash_nodes(vec![h.clone()]).unwrap();
        c.trash_nodes(vec![a.clone()]).unwrap();
        c.restore_nodes(vec![h.clone()]).unwrap();
        assert_eq!(names(&c.children(None).unwrap()), ["h"]);
    }

    #[test]
    fn search_matches_name_address_tags_case_insensitively() {
        let (_d, c) = unlocked_test_core();
        let a = c.create_folder(None, "Prod".into(), Position::End).unwrap();
        c.create_host(Some(a), "DB01".into(), "10.99.4.21".into(), vec![ProtocolTag::Ssh], Position::End).unwrap();
        let hits = c.search("db0".into()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, vec!["Prod".to_string()]);
        assert_eq!(c.search("10.99.4".into()).unwrap().len(), 1);
        assert!(c.search("   ".into()).unwrap().is_empty());
    }

    #[test]
    fn commands_notify_with_structure() {
        use crate::{ChangeSet, CoreListener};
        use std::sync::Mutex;
        struct Rec(Mutex<Vec<ChangeSet>>);
        impl CoreListener for Rec {
            fn changed(&self, change: ChangeSet) {
                self.0.lock().unwrap().push(change);
            }
        }
        let (_d, c) = unlocked_test_core();
        let rec = Arc::new(Rec(Mutex::new(Vec::new())));
        c.set_listener(Some(rec.clone() as Arc<dyn CoreListener>));
        let id = c.create_folder(None, "A".into(), Position::End).unwrap();
        c.rename(id.clone(), "B".into()).unwrap();
        let seen = rec.0.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].structure);
        assert_eq!(seen[1].nodes, vec![id]);
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-ffi tree`
Expected: compile errors (`no method create_folder`).

- [ ] **Step 3: Implement** by prepending to `tree.rs`:
```rust
use halo_core_model::{
    key_between, Endpoint, Node, NodeKind, Protocol, ProtocolSettings, Tree,
};
use halo_core_store::{Repository, RTYPE_NODE};
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NodeKindTag {
    Folder,
    Host,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
pub enum ProtocolTag {
    Rdp,
    Ssh,
    Vnc,
    ScreenSharing,
}

impl From<Protocol> for ProtocolTag {
    fn from(p: Protocol) -> Self {
        match p {
            Protocol::Rdp => Self::Rdp,
            Protocol::Ssh => Self::Ssh,
            Protocol::Vnc => Self::Vnc,
            Protocol::ScreenSharing => Self::ScreenSharing,
        }
    }
}

impl From<ProtocolTag> for Protocol {
    fn from(p: ProtocolTag) -> Self {
        match p {
            ProtocolTag::Rdp => Self::Rdp,
            ProtocolTag::Ssh => Self::Ssh,
            ProtocolTag::Vnc => Self::Vnc,
            ProtocolTag::ScreenSharing => Self::ScreenSharing,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EndpointRow {
    pub id: String,
    pub protocol: ProtocolTag,
    pub label: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NodeRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: NodeKindTag,
    pub name: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub address: Option<String>,
    pub protocols: Vec<ProtocolTag>,
    pub endpoints: Vec<EndpointRow>,
    pub has_children: bool,
    pub favorite: bool,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SearchHit {
    pub row: NodeRow,
    /// Ancestor folder names, root first.
    pub path: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Position {
    Start,
    End,
    Before { id: String },
    After { id: String },
}

pub(crate) fn parse_id(s: &str) -> Result<Uuid, HaloError> {
    Uuid::parse_str(s).map_err(|_| HaloError::invalid("That item id isn't valid."))
}

fn parse_ids(ids: &[String]) -> Result<Vec<Uuid>, HaloError> {
    ids.iter().map(|s| parse_id(s)).collect()
}

fn opt_id(s: Option<String>) -> Result<Option<Uuid>, HaloError> {
    s.as_deref().map(parse_id).transpose()
}

fn clean(text: &str, empty_message: &str) -> Result<String, HaloError> {
    let t = text.trim();
    if t.is_empty() {
        Err(HaloError::invalid(empty_message))
    } else {
        Ok(t.to_owned())
    }
}

pub(crate) fn row(tree: &Tree, node: &Node) -> NodeRow {
    let (kind, address, protocols, endpoints) = match &node.kind {
        NodeKind::Folder(_) => (NodeKindTag::Folder, None, Vec::new(), Vec::new()),
        NodeKind::Host(h) => {
            let mut protocols: Vec<ProtocolTag> =
                h.endpoints.values().map(|e| e.protocol().into()).collect();
            protocols.sort();
            protocols.dedup();
            let endpoints = h
                .endpoints
                .values()
                .map(|e| EndpointRow {
                    id: e.id.to_string(),
                    protocol: e.protocol().into(),
                    label: e.label.clone(),
                    is_default: h.default_endpoint == Some(e.id),
                })
                .collect();
            (NodeKindTag::Host, Some(h.address.clone()), protocols, endpoints)
        }
    };
    NodeRow {
        id: node.id.to_string(),
        parent_id: node.parent_id.map(|p| p.to_string()),
        kind,
        name: node.name.clone(),
        icon: node.icon.clone(),
        color: node.color.clone(),
        address,
        protocols,
        endpoints,
        has_children: !tree.children(Some(node.id)).is_empty(),
        favorite: node.favorite,
        deleted: node.deleted_at.is_some(),
    }
}

fn path_names(tree: &Tree, id: Uuid) -> Vec<String> {
    tree.ancestors(id).iter().rev().map(|n| n.name.clone()).collect()
}

fn matches(node: &Node, query: &str) -> bool {
    let has = |s: &str| s.to_lowercase().contains(query);
    has(&node.name)
        || has(&node.notes)
        || node.tags.iter().any(|t| has(t))
        || node.as_host().is_some_and(|h| has(&h.address))
}

pub(crate) fn save(repo: &mut Repository, node: &Node, now: i64) -> Result<(), HaloError> {
    repo.save_node(node, now).map_err(HaloError::from_repo)
}

/// Clones the node, applies `f`, persists it, then updates the tree.
pub(crate) fn update_node(
    repo: &mut Repository,
    tree: &mut Tree,
    id: Uuid,
    now: i64,
    f: impl FnOnce(&mut Node) -> Result<(), HaloError>,
) -> Result<(), HaloError> {
    let mut node = tree.get(id).cloned().ok_or_else(HaloError::not_found)?;
    f(&mut node)?;
    save(repo, &node, now)?;
    tree.upsert(node);
    Ok(())
}

fn check_parent(tree: &Tree, parent: Option<Uuid>) -> Result<(), HaloError> {
    if let Some(p) = parent {
        let node = tree.get(p).ok_or_else(HaloError::not_found)?;
        if !node.is_folder() {
            return Err(HaloError::invalid("Items can only go inside folders."));
        }
        if !tree.is_live(p) {
            return Err(HaloError::invalid("That folder is in the Trash."));
        }
    }
    Ok(())
}

fn sibling_keys(tree: &Tree, parent: Option<Uuid>, exclude: &[Uuid]) -> Vec<(Uuid, String)> {
    tree.children(parent)
        .into_iter()
        .filter(|n| !exclude.contains(&n.id))
        .map(|n| (n.id, n.sort_key.clone()))
        .collect()
}

/// Sort keys for `count` consecutive new items at `position` among ordered `siblings`.
fn keys_at(
    siblings: &[(Uuid, String)],
    position: &Position,
    count: usize,
) -> Result<Vec<String>, HaloError> {
    let anchor = |id: &str| -> Result<usize, HaloError> {
        let id = parse_id(id)?;
        siblings
            .iter()
            .position(|s| s.0 == id)
            .ok_or_else(|| HaloError::invalid("The position anchor isn't in that folder."))
    };
    let (mut before, after): (Option<String>, Option<String>) = match position {
        Position::Start => (None, siblings.first().map(|s| s.1.clone())),
        Position::End => (siblings.last().map(|s| s.1.clone()), None),
        Position::Before { id } => {
            let i = anchor(id)?;
            (
                i.checked_sub(1).map(|j| siblings[j].1.clone()),
                Some(siblings[i].1.clone()),
            )
        }
        Position::After { id } => {
            let i = anchor(id)?;
            (Some(siblings[i].1.clone()), siblings.get(i + 1).map(|s| s.1.clone()))
        }
    };
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        let key = key_between(before.as_deref(), after.as_deref())
            .map_err(|e| HaloError::unexpected(&e.to_string()))?;
        before = Some(key.clone());
        keys.push(key);
    }
    Ok(keys)
}

fn changed(ids: &[Uuid], structure: bool) -> ChangeSet {
    ChangeSet {
        nodes: ids.iter().map(Uuid::to_string).collect(),
        structure,
        ..ChangeSet::default()
    }
}

#[uniffi::export]
impl HaloCore {
    pub fn children(&self, parent: Option<String>) -> Result<Vec<NodeRow>, HaloError> {
        let parent = opt_id(parent)?;
        self.read(|tree, _| Ok(tree.children(parent).into_iter().map(|n| row(tree, n)).collect()))
    }

    pub fn orphans(&self) -> Result<Vec<NodeRow>, HaloError> {
        self.read(|tree, _| Ok(tree.orphans().into_iter().map(|n| row(tree, n)).collect()))
    }

    pub fn favorites(&self) -> Result<Vec<NodeRow>, HaloError> {
        self.read(|tree, _| {
            Ok(tree
                .favorites()
                .into_iter()
                .filter(|n| tree.is_live(n.id))
                .map(|n| row(tree, n))
                .collect())
        })
    }

    pub fn trash(&self) -> Result<Vec<NodeRow>, HaloError> {
        self.read(|tree, _| Ok(tree.trashed().into_iter().map(|n| row(tree, n)).collect()))
    }

    /// Case-insensitive match on name, address, tags and notes of live nodes.
    pub fn search(&self, text: String) -> Result<Vec<SearchHit>, HaloError> {
        let query = text.trim().to_lowercase();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|tree, _| {
            let mut hits: Vec<SearchHit> = tree
                .iter()
                .filter(|n| tree.is_live(n.id) && matches(n, &query))
                .map(|n| SearchHit {
                    row: row(tree, n),
                    path: path_names(tree, n.id),
                })
                .collect();
            hits.sort_by(|a, b| {
                a.row.name.to_lowercase().cmp(&b.row.name.to_lowercase()).then(a.row.id.cmp(&b.row.id))
            });
            Ok(hits)
        })
    }

    pub fn path(&self, id: String) -> Result<Vec<String>, HaloError> {
        let id = parse_id(&id)?;
        self.read(|tree, _| {
            tree.get(id).ok_or_else(HaloError::not_found)?;
            Ok(path_names(tree, id))
        })
    }

    pub fn create_folder(
        &self,
        parent: Option<String>,
        name: String,
        position: Position,
    ) -> Result<String, HaloError> {
        let parent = opt_id(parent)?;
        let name = clean(&name, "Enter a name.")?;
        self.write(move |repo, tree, _, now| {
            check_parent(tree, parent)?;
            let key = keys_at(&sibling_keys(tree, parent, &[]), &position, 1)?.remove(0);
            let node = Node::new_folder(name, parent, key);
            save(repo, &node, now)?;
            let id = node.id;
            tree.upsert(node);
            Ok((id.to_string(), changed(&[id], true)))
        })
    }

    pub fn create_host(
        &self,
        parent: Option<String>,
        name: String,
        address: String,
        protocols: Vec<ProtocolTag>,
        position: Position,
    ) -> Result<String, HaloError> {
        let parent = opt_id(parent)?;
        let name = clean(&name, "Enter a name.")?;
        let address = clean(&address, "Enter an address.")?;
        self.write(move |repo, tree, _, now| {
            check_parent(tree, parent)?;
            let key = keys_at(&sibling_keys(tree, parent, &[]), &position, 1)?.remove(0);
            let mut node = Node::new_host(name, parent, key, address);
            let mut seen = Vec::new();
            if let Some(host) = node.as_host_mut() {
                for p in protocols {
                    if !seen.contains(&p) {
                        seen.push(p);
                        host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(p.into())));
                    }
                }
            }
            save(repo, &node, now)?;
            let id = node.id;
            tree.upsert(node);
            Ok((id.to_string(), changed(&[id], true)))
        })
    }

    pub fn add_endpoint(&self, host: String, protocol: ProtocolTag) -> Result<String, HaloError> {
        let host = parse_id(&host)?;
        self.write(move |repo, tree, _, now| {
            let mut endpoint_id = String::new();
            update_node(repo, tree, host, now, |n| {
                let h = n.as_host_mut().ok_or_else(|| HaloError::invalid("Only computers have connections."))?;
                endpoint_id = h
                    .add_endpoint(Endpoint::new(ProtocolSettings::new_default(protocol.into())))
                    .to_string();
                Ok(())
            })?;
            Ok((endpoint_id, changed(&[host], false)))
        })
    }

    pub fn remove_endpoint(&self, host: String, endpoint: String) -> Result<(), HaloError> {
        let host = parse_id(&host)?;
        let endpoint = parse_id(&endpoint)?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, host, now, |n| {
                let h = n.as_host_mut().ok_or_else(|| HaloError::invalid("Only computers have connections."))?;
                h.endpoints.remove(&endpoint).ok_or_else(HaloError::not_found)?;
                if h.default_endpoint == Some(endpoint) {
                    h.default_endpoint = h.endpoints.keys().next().copied();
                }
                Ok(())
            })?;
            Ok(((), changed(&[host], false)))
        })
    }

    pub fn set_default_endpoint(&self, host: String, endpoint: String) -> Result<(), HaloError> {
        let host = parse_id(&host)?;
        let endpoint = parse_id(&endpoint)?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, host, now, |n| {
                let h = n.as_host_mut().ok_or_else(|| HaloError::invalid("Only computers have connections."))?;
                if !h.endpoints.contains_key(&endpoint) {
                    return Err(HaloError::not_found());
                }
                h.default_endpoint = Some(endpoint);
                Ok(())
            })?;
            Ok(((), changed(&[host], false)))
        })
    }

    pub fn rename(&self, id: String, name: String) -> Result<(), HaloError> {
        let id = parse_id(&id)?;
        let name = clean(&name, "Enter a name.")?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, id, now, |n| {
                n.name = name;
                Ok(())
            })?;
            Ok(((), changed(&[id], false)))
        })
    }

    /// Validates every node first, then moves them in order to `position` under `parent`.
    pub fn move_nodes(
        &self,
        ids: Vec<String>,
        parent: Option<String>,
        position: Position,
    ) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        let parent = opt_id(parent)?;
        self.write(move |repo, tree, _, now| {
            check_parent(tree, parent)?;
            for id in &ids {
                tree.get(*id).ok_or_else(HaloError::not_found)?;
                if let Some(p) = parent {
                    if *id == p || tree.ancestors(p).iter().any(|a| a.id == *id) {
                        return Err(HaloError::invalid("A folder can't move inside itself."));
                    }
                }
            }
            let keys = keys_at(&sibling_keys(tree, parent, &ids), &position, ids.len())?;
            for (id, key) in ids.iter().zip(keys) {
                update_node(repo, tree, *id, now, |n| {
                    n.parent_id = parent;
                    n.sort_key = key;
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    pub fn set_favorite(&self, ids: Vec<String>, favorite: bool) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        self.write(move |repo, tree, _, now| {
            for id in &ids {
                update_node(repo, tree, *id, now, |n| {
                    n.favorite = favorite;
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Moves nodes to the Trash. Their descendants are hidden, not marked.
    pub fn trash_nodes(&self, ids: Vec<String>) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        self.write(move |repo, tree, _, now| {
            for id in &ids {
                update_node(repo, tree, *id, now, |n| {
                    n.deleted_at = Some(now);
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Restores nodes; one whose parent is gone or trashed moves to the end of the root.
    pub fn restore_nodes(&self, ids: Vec<String>) -> Result<(), HaloError> {
        let ids = parse_ids(&ids)?;
        self.write(move |repo, tree, _, now| {
            for id in &ids {
                let parent_ok = tree
                    .get(*id)
                    .ok_or_else(HaloError::not_found)?
                    .parent_id
                    .map_or(true, |p| tree.is_live(p));
                let root_key = if parent_ok {
                    None
                } else {
                    Some(keys_at(&sibling_keys(tree, None, &[*id]), &Position::End, 1)?.remove(0))
                };
                update_node(repo, tree, *id, now, |n| {
                    n.deleted_at = None;
                    if let Some(key) = root_key {
                        n.parent_id = None;
                        n.sort_key = key;
                    }
                    Ok(())
                })?;
            }
            Ok(((), changed(&ids, true)))
        })
    }

    /// Permanently removes every Trash entry and its subtree (sync tombstones). Returns the count.
    pub fn empty_trash(&self) -> Result<u32, HaloError> {
        self.write(|repo, tree, _, now| {
            let roots: Vec<Uuid> = tree.trashed().iter().map(|n| n.id).collect();
            let mut removed = Vec::new();
            for root in roots {
                for id in tree.subtree(root) {
                    repo.delete_record(id, RTYPE_NODE, now).map_err(HaloError::from_repo)?;
                    tree.remove(id);
                    removed.push(id);
                }
            }
            Ok((removed.len() as u32, changed(&removed, true)))
        })
    }
}
```
Add `mod tree;` to `lib.rs` and export the types: `pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};`.

- [ ] **Step 4: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/ffi
git commit -m "feat(ffi): tree queries and commands with positions, search, Favorites and Trash"
```

---

### Task 6: FFI — data-driven inspector

**Files:**
- Create: `crates/ffi/src/inspector.rs`
- Modify: `crates/ffi/src/lib.rs`

**Interfaces:**
- Consumes:
  - `read`, `write`, `parse_id`, `update_node`, `ProtocolTag` (Tasks 4–5);
  - `Tree::{resolve, resolve_settings_under, resolve_port_under, resolve_generic_credential_under, resolve_protocol_credential_under, get}` (model);
  - the settings structs and enums, `EffectiveSettings`, `Resolved`, `Origin`, `CredRef`, `Inheritable` (model).
- Produces the UniFFI types:
  - `Target { Node { id }, Endpoint { host, endpoint }, FolderProtocol { id, protocol } }`;
  - `InspectorModel { title, sections: Vec<InspectorSection>, links: Vec<InspectorLink> }`, `InspectorSection { id, title, fields }` and `InspectorLink { title, target }`;
  - `FieldModel { key, label, kind, value, origin, inheritable, overridden }`;
  - `FieldKind { Text { multiline, placeholder }, Integer { min, max }, Toggle, Choice { options }, Resolution, Tags, Credential }` and `ChoiceOption { id, label }`;
  - `FieldValue { Text { value }, Integer { value }, Bool { value }, Choice { id }, Resolution { mode, width, height }, Tags { values }, Credential { choice, name }, Empty }`;
  - `OriginModel { Own, Host, Folder { id, name }, BuiltIn }`, `FieldInput { Set { value }, Inherit }` and `CredChoice { Inherit, Saved { id }, Prompt, NoCredential }`.
- Produces the methods `inspector(target) -> InspectorModel`, `set_field(target, key, value: FieldInput)` and `set_credential(target, choice)`.

**Field keys:**
- General, for nodes: `name`, `address` (hosts), `notes`, `tags`, `icon`, `color`.
- Endpoint: `label`, `port`, `address_override`.
- Credential: `credential`. It is read-only through `set_field`; use `set_credential`.
- Protocol settings:
  - `rdp.resolution`, `rdp.scaling`, `rdp.dpi_scale`, `rdp.color_depth`, `rdp.nla`, `rdp.audio`, `rdp.clipboard`, `rdp.keyboard_layout`;
  - `ssh.term_type`, `ssh.font_family`, `ssh.font_size`, `ssh.theme`, `ssh.keepalive_secs`, `ssh.initial_command`;
  - `vnc.quality`, `vnc.view_only`, `vnc.clipboard`, `vnc.scaling`;
  - `screen_sharing.auth_mode`, `screen_sharing.quality`, `screen_sharing.clipboard`, `screen_sharing.scaling`.

**Choice ids:**

| Setting | Ids |
|---|---|
| Scaling | `smart_sizing`, `actual_size` |
| DPI scale | `auto`, `100`, `125`, `150`, `175`, `200` |
| Color depth | `bpp16`, `bpp24`, `bpp32` |
| Audio | `local`, `remote`, `off` |
| VNC quality | `low`, `medium`, `high`, `lossless` |
| ARD auth | `ard_user`, `vnc_password` |

Resolution modes are `fit_window`, `match_display` and `fixed`. Fixed sizes must be 640–8192 × 480–8192.

- [ ] **Step 1: Write the failing tests** (`mod tests` at the end of `inspector.rs`)
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::tree::Position;
    use crate::ErrorKind;

    fn field<'a>(m: &'a InspectorModel, key: &str) -> &'a FieldModel {
        m.sections
            .iter()
            .flat_map(|s| s.fields.iter())
            .find(|f| f.key == key)
            .unwrap_or_else(|| panic!("no field {key}"))
    }

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    struct Fx {
        _dir: tempfile::TempDir,
        c: std::sync::Arc<HaloCore>,
        folder: String,
        host: String,
        ssh: String,
    }

    fn fx() -> Fx {
        let (dir, c) = unlocked_test_core();
        let folder = c.create_folder(None, "Prod".into(), Position::End).unwrap();
        let host = c
            .create_host(Some(folder.clone()), "db01".into(), "10.99.4.21".into(), vec![ProtocolTag::Ssh], Position::End)
            .unwrap();
        let ssh = c.children(Some(folder.clone())).unwrap()[0].endpoints[0].id.clone();
        Fx { _dir: dir, c, folder, host, ssh }
    }

    #[test]
    fn port_inherits_from_folder_protocol_defaults() {
        let f = fx();
        let ep = Target::Endpoint { host: f.host.clone(), endpoint: f.ssh.clone() };
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 22 });
        assert_eq!(field(&m, "port").origin, OriginModel::BuiltIn);

        let fp = Target::FolderProtocol { id: f.folder.clone(), protocol: ProtocolTag::Ssh };
        f.c.set_field(fp, "port".into(), FieldInput::Set { value: FieldValue::Integer { value: 2222 } }).unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 2222 });
        assert_eq!(field(&m, "port").origin, OriginModel::Folder { id: f.folder.clone(), name: "Prod".into() });
        assert!(!field(&m, "port").overridden);

        f.c.set_field(ep.clone(), "port".into(), FieldInput::Set { value: FieldValue::Integer { value: 2200 } }).unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "port").origin, OriginModel::Own);
        assert!(field(&m, "port").overridden);

        f.c.set_field(ep.clone(), "port".into(), FieldInput::Inherit).unwrap();
        assert_eq!(field(&f.c.inspector(ep).unwrap(), "port").value, FieldValue::Integer { value: 2222 });
    }

    #[test]
    fn protocol_settings_show_and_set_with_validation() {
        let f = fx();
        let ep = Target::Endpoint { host: f.host.clone(), endpoint: f.ssh.clone() };
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "ssh.font_size").value, FieldValue::Integer { value: 13 });
        assert_eq!(field(&m, "ssh.font_size").origin, OriginModel::BuiltIn);
        f.c.set_field(ep.clone(), "ssh.font_size".into(), FieldInput::Set { value: FieldValue::Integer { value: 16 } }).unwrap();
        assert_eq!(field(&f.c.inspector(ep.clone()).unwrap(), "ssh.font_size").value, FieldValue::Integer { value: 16 });
        assert_eq!(
            kind(f.c.set_field(ep.clone(), "ssh.font_size".into(), FieldInput::Set { value: FieldValue::Integer { value: 900 } })),
            ErrorKind::Invalid
        );
        assert_eq!(
            kind(f.c.set_field(ep.clone(), "rdp.nla".into(), FieldInput::Set { value: FieldValue::Bool { value: false } })),
            ErrorKind::Invalid
        );
        assert_eq!(kind(f.c.set_field(ep, "bogus".into(), FieldInput::Inherit)), ErrorKind::Invalid);
    }

    #[test]
    fn rdp_resolution_and_choices_roundtrip() {
        let f = fx();
        let rdp = f.c.add_endpoint(f.host.clone(), ProtocolTag::Rdp).unwrap();
        let ep = Target::Endpoint { host: f.host.clone(), endpoint: rdp };
        let fixed = FieldValue::Resolution { mode: "fixed".into(), width: 1920, height: 1080 };
        f.c.set_field(ep.clone(), "rdp.resolution".into(), FieldInput::Set { value: fixed.clone() }).unwrap();
        f.c.set_field(ep.clone(), "rdp.scaling".into(), FieldInput::Set { value: FieldValue::Choice { id: "actual_size".into() } }).unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "rdp.resolution").value, fixed);
        assert_eq!(field(&m, "rdp.scaling").value, FieldValue::Choice { id: "actual_size".into() });
        let FieldKind::Choice { options } = &field(&m, "rdp.scaling").kind else { panic!("not a choice") };
        assert_eq!(options.len(), 2);
        let tiny = FieldValue::Resolution { mode: "fixed".into(), width: 10, height: 10 };
        assert_eq!(kind(f.c.set_field(ep, "rdp.resolution".into(), FieldInput::Set { value: tiny })), ErrorKind::Invalid);
    }

    #[test]
    fn credentials_inherit_and_override() {
        let f = fx();
        let cred = f.c.create_credential(crate::credentials::CredentialInput {
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: crate::credentials::SecretInput::Password { password: "pw".into() },
        }).unwrap();
        f.c.set_credential(Target::Node { id: f.folder.clone() }, CredChoice::Saved { id: cred.clone() }).unwrap();
        let ep = Target::Endpoint { host: f.host.clone(), endpoint: f.ssh.clone() };
        let c = field(&f.c.inspector(ep.clone()).unwrap(), "credential").clone();
        assert_eq!(c.value, FieldValue::Credential { choice: CredChoice::Saved { id: cred.clone() }, name: Some("root-key".into()) });
        assert_eq!(c.origin, OriginModel::Folder { id: f.folder.clone(), name: "Prod".into() });
        f.c.set_credential(Target::Node { id: f.host.clone() }, CredChoice::Prompt).unwrap();
        let c = field(&f.c.inspector(ep).unwrap(), "credential").clone();
        assert_eq!(c.origin, OriginModel::Host);
        assert_eq!(
            kind(f.c.set_credential(Target::Node { id: f.host.clone() }, CredChoice::Saved { id: uuid::Uuid::new_v4().to_string() })),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn general_fields_and_links() {
        let f = fx();
        let node = Target::Node { id: f.host.clone() };
        f.c.set_field(node.clone(), "tags".into(), FieldInput::Set { value: FieldValue::Tags { values: vec![" db ".into(), "".into()] } }).unwrap();
        f.c.set_field(node.clone(), "notes".into(), FieldInput::Set { value: FieldValue::Text { value: "primary".into() } }).unwrap();
        let m = f.c.inspector(node.clone()).unwrap();
        assert_eq!(field(&m, "tags").value, FieldValue::Tags { values: vec!["db".into()] });
        assert_eq!(field(&m, "address").value, FieldValue::Text { value: "10.99.4.21".into() });
        assert_eq!(m.links.len(), 1, "one link per connection");
        assert_eq!(kind(f.c.set_field(node.clone(), "name".into(), FieldInput::Inherit)), ErrorKind::Invalid);
        let folder = f.c.inspector(Target::Node { id: f.folder.clone() }).unwrap();
        assert_eq!(folder.links.len(), 4, "one link per protocol's defaults");
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-ffi inspector`
Expected: compile errors. The whole test module also needs Task 7's `create_credential`, `CredentialInput` and `SecretInput`, so it can't compile until Task 7 lands. The inspector tests go green at the end of Task 7.

- [ ] **Step 3: Implement** by prepending to `inspector.rs`:
```rust
use std::collections::BTreeMap;

use halo_core_model::{
    ArdAuthMode, AudioMode, ColorDepth, CredRef, Credential, Defaults, DpiScale,
    EffectiveRdp, EffectiveScreenSharing, EffectiveSettings, EffectiveSsh, EffectiveVnc,
    Inheritable, Node, NodeKind, Origin, Protocol, ProtocolSettings, RdpSettings, Resolution,
    Resolved, Scaling, ScreenSharingSettings, SshSettings, Tree, VncQuality, VncSettings,
};
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{parse_id, update_node, ProtocolTag};

// ---------- UniFFI types ----------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Target {
    Node { id: String },
    Endpoint { host: String, endpoint: String },
    FolderProtocol { id: String, protocol: ProtocolTag },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InspectorModel {
    pub title: String,
    pub sections: Vec<InspectorSection>,
    pub links: Vec<InspectorLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InspectorSection {
    pub id: String,
    pub title: String,
    pub fields: Vec<FieldModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InspectorLink {
    pub title: String,
    pub target: Target,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FieldModel {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    pub value: FieldValue,
    pub origin: OriginModel,
    pub inheritable: bool,
    pub overridden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChoiceOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FieldKind {
    Text { multiline: bool, placeholder: String },
    Integer { min: i64, max: i64 },
    Toggle,
    Choice { options: Vec<ChoiceOption> },
    Resolution,
    Tags,
    Credential,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FieldValue {
    Text { value: String },
    Integer { value: i64 },
    Bool { value: bool },
    Choice { id: String },
    Resolution { mode: String, width: u32, height: u32 },
    Tags { values: Vec<String> },
    Credential { choice: CredChoice, name: Option<String> },
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum OriginModel {
    Own,
    Host,
    Folder { id: String, name: String },
    BuiltIn,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FieldInput {
    Set { value: FieldValue },
    Inherit,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CredChoice {
    Inherit,
    Saved { id: String },
    Prompt,
    NoCredential,
}

// ---------- conversions ----------

fn bad_value() -> HaloError {
    HaloError::invalid("That value isn't allowed here.")
}

fn origin_model(tree: &Tree, origin: Origin) -> OriginModel {
    match origin {
        Origin::Own => OriginModel::Own,
        Origin::Host => OriginModel::Host,
        Origin::BuiltIn => OriginModel::BuiltIn,
        Origin::Folder(id) => OriginModel::Folder {
            id: id.to_string(),
            name: tree.get(id).map(|n| n.name.clone()).unwrap_or_default(),
        },
    }
}

fn cred_choice(c: CredRef) -> CredChoice {
    match c {
        CredRef::Inherit => CredChoice::Inherit,
        CredRef::Saved(id) => CredChoice::Saved { id: id.to_string() },
        CredRef::Prompt => CredChoice::Prompt,
        CredRef::None => CredChoice::NoCredential,
    }
}

fn cred_ref(c: &CredChoice, credentials: &BTreeMap<Uuid, Credential>) -> Result<CredRef, HaloError> {
    Ok(match c {
        CredChoice::Inherit => CredRef::Inherit,
        CredChoice::Prompt => CredRef::Prompt,
        CredChoice::NoCredential => CredRef::None,
        CredChoice::Saved { id } => {
            let id = parse_id(id)?;
            if !credentials.contains_key(&id) {
                return Err(HaloError::not_found());
            }
            CredRef::Saved(id)
        }
    })
}

/// A setting value that can cross the FFI as a `FieldValue`.
trait Conv: Sized {
    fn to_value(&self) -> FieldValue;
    fn from_value(v: &FieldValue) -> Option<Self>;
}

impl Conv for bool {
    fn to_value(&self) -> FieldValue {
        FieldValue::Bool { value: *self }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Bool { value } => Some(*value),
            _ => None,
        }
    }
}

impl Conv for u16 {
    fn to_value(&self) -> FieldValue {
        FieldValue::Integer { value: i64::from(*self) }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Integer { value } => u16::try_from(*value).ok(),
            _ => None,
        }
    }
}

impl Conv for u32 {
    fn to_value(&self) -> FieldValue {
        FieldValue::Integer { value: i64::from(*self) }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Integer { value } => u32::try_from(*value).ok(),
            _ => None,
        }
    }
}

impl Conv for String {
    fn to_value(&self) -> FieldValue {
        FieldValue::Text { value: self.clone() }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Text { value } => Some(value.trim().to_owned()),
            _ => None,
        }
    }
}

impl Conv for Resolution {
    fn to_value(&self) -> FieldValue {
        let (mode, width, height) = match self {
            Resolution::FitWindow => ("fit_window", 0, 0),
            Resolution::MatchDisplay => ("match_display", 0, 0),
            Resolution::Fixed { width, height } => ("fixed", *width, *height),
        };
        FieldValue::Resolution { mode: mode.into(), width, height }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Resolution { mode, width, height } => match mode.as_str() {
                "fit_window" => Some(Resolution::FitWindow),
                "match_display" => Some(Resolution::MatchDisplay),
                "fixed" if (640..=8192).contains(width) && (480..=8192).contains(height) => {
                    Some(Resolution::Fixed { width: *width, height: *height })
                }
                _ => None,
            },
            _ => None,
        }
    }
}

/// Implements `Conv` for a fieldless enum and an options list for its choice field.
macro_rules! choice {
    ($ty:ty, $options:ident, [$(($variant:expr, $id:literal, $label:literal)),+ $(,)?]) => {
        impl Conv for $ty {
            fn to_value(&self) -> FieldValue {
                $(if *self == $variant { return FieldValue::Choice { id: $id.into() }; })+
                FieldValue::Empty
            }
            fn from_value(v: &FieldValue) -> Option<Self> {
                match v {
                    FieldValue::Choice { id } => match id.as_str() {
                        $($id => Some($variant),)+
                        _ => None,
                    },
                    _ => None,
                }
            }
        }
        fn $options() -> Vec<ChoiceOption> {
            vec![$(ChoiceOption { id: $id.into(), label: $label.into() }),+]
        }
    };
}

choice!(Scaling, scaling_options, [
    (Scaling::SmartSizing, "smart_sizing", "Smart sizing"),
    (Scaling::ActualSize, "actual_size", "Actual size"),
]);
choice!(DpiScale, dpi_options, [
    (DpiScale::Auto, "auto", "Automatic"),
    (DpiScale::Percent(100), "100", "100%"),
    (DpiScale::Percent(125), "125", "125%"),
    (DpiScale::Percent(150), "150", "150%"),
    (DpiScale::Percent(175), "175", "175%"),
    (DpiScale::Percent(200), "200", "200%"),
]);
choice!(ColorDepth, color_depth_options, [
    (ColorDepth::Bpp16, "bpp16", "16-bit"),
    (ColorDepth::Bpp24, "bpp24", "24-bit"),
    (ColorDepth::Bpp32, "bpp32", "32-bit"),
]);
choice!(AudioMode, audio_options, [
    (AudioMode::Local, "local", "Play on this device"),
    (AudioMode::Remote, "remote", "Play on the remote computer"),
    (AudioMode::Off, "off", "Off"),
]);
choice!(VncQuality, quality_options, [
    (VncQuality::Low, "low", "Low"),
    (VncQuality::Medium, "medium", "Medium"),
    (VncQuality::High, "high", "High"),
    (VncQuality::Lossless, "lossless", "Lossless"),
]);
choice!(ArdAuthMode, ard_options, [
    (ArdAuthMode::ArdUser, "ard_user", "Mac user name and password"),
    (ArdAuthMode::VncPassword, "vnc_password", "VNC password"),
]);

fn text(placeholder: &str) -> FieldKind {
    FieldKind::Text { multiline: false, placeholder: placeholder.into() }
}

fn choice_kind(options: Vec<ChoiceOption>) -> FieldKind {
    FieldKind::Choice { options }
}

// ---------- settings tables ----------

trait SettingField<S, E> {
    fn key(&self) -> &'static str;
    fn model(&self, own: &S, eff: &E, tree: &Tree) -> FieldModel;
    fn set(&self, own: &mut S, input: &FieldInput) -> Result<(), HaloError>;
}

struct Field<S, E, T> {
    key: &'static str,
    label: &'static str,
    kind: fn() -> FieldKind,
    valid: fn(&T) -> bool,
    get: fn(&S) -> &Inheritable<T>,
    get_mut: fn(&mut S) -> &mut Inheritable<T>,
    eff: fn(&E) -> &Resolved<T>,
}

impl<S, E, T: Conv> SettingField<S, E> for Field<S, E, T> {
    fn key(&self) -> &'static str {
        self.key
    }

    fn model(&self, own: &S, eff: &E, tree: &Tree) -> FieldModel {
        let resolved = (self.eff)(eff);
        FieldModel {
            key: self.key.into(),
            label: self.label.into(),
            kind: (self.kind)(),
            value: resolved.value.to_value(),
            origin: origin_model(tree, resolved.origin),
            inheritable: true,
            overridden: matches!((self.get)(own), Inheritable::Value(_)),
        }
    }

    fn set(&self, own: &mut S, input: &FieldInput) -> Result<(), HaloError> {
        let slot = (self.get_mut)(own);
        *slot = match input {
            FieldInput::Inherit => Inheritable::Inherit,
            FieldInput::Set { value } => {
                let v = T::from_value(value).ok_or_else(bad_value)?;
                if !(self.valid)(&v) {
                    return Err(bad_value());
                }
                Inheritable::Value(v)
            }
        };
        Ok(())
    }
}

macro_rules! field {
    ($key:literal, $label:literal, $kind:expr, $valid:expr, $S:ty, $E:ty, $($path:ident).+ ; $eff:ident) => {
        Box::new(Field::<$S, $E, _> {
            key: $key,
            label: $label,
            kind: || $kind,
            valid: $valid,
            get: |s| &s.$($path).+,
            get_mut: |s| &mut s.$($path).+,
            eff: |e| &e.$eff,
        }) as Box<dyn SettingField<$S, $E>>
    };
}

fn any<T>(_: &T) -> bool {
    true
}

type Fields<S, E> = Vec<Box<dyn SettingField<S, E>>>;

fn rdp_fields() -> Fields<RdpSettings, EffectiveRdp> {
    vec![
        field!("rdp.resolution", "Resolution", FieldKind::Resolution, any, RdpSettings, EffectiveRdp, display.resolution; resolution),
        field!("rdp.scaling", "Scaling", choice_kind(scaling_options()), any, RdpSettings, EffectiveRdp, display.scaling; scaling),
        field!("rdp.dpi_scale", "Display scale", choice_kind(dpi_options()), any, RdpSettings, EffectiveRdp, display.dpi_scale; dpi_scale),
        field!("rdp.color_depth", "Color depth", choice_kind(color_depth_options()), any, RdpSettings, EffectiveRdp, color_depth; color_depth),
        field!("rdp.nla", "Network Level Authentication", FieldKind::Toggle, any, RdpSettings, EffectiveRdp, nla; nla),
        field!("rdp.audio", "Audio", choice_kind(audio_options()), any, RdpSettings, EffectiveRdp, audio; audio),
        field!("rdp.clipboard", "Share clipboard", FieldKind::Toggle, any, RdpSettings, EffectiveRdp, clipboard; clipboard),
        field!("rdp.keyboard_layout", "Keyboard layout", text("auto"), any, RdpSettings, EffectiveRdp, keyboard_layout; keyboard_layout),
    ]
}

fn ssh_fields() -> Fields<SshSettings, EffectiveSsh> {
    vec![
        field!("ssh.term_type", "Terminal type", text("xterm-256color"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, term_type; term_type),
        field!("ssh.font_family", "Font", text("SF Mono"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, font_family; font_family),
        field!("ssh.font_size", "Font size", FieldKind::Integer { min: 6, max: 72 }, |v: &u16| (6..=72).contains(v), SshSettings, EffectiveSsh, font_size; font_size),
        field!("ssh.theme", "Theme", text("default"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, theme; theme),
        field!("ssh.keepalive_secs", "Keep-alive (seconds)", FieldKind::Integer { min: 0, max: 3600 }, |v: &u32| *v <= 3600, SshSettings, EffectiveSsh, keepalive_secs; keepalive_secs),
        field!("ssh.initial_command", "Command after login", text("none"), any, SshSettings, EffectiveSsh, initial_command; initial_command),
    ]
}

fn vnc_fields() -> Fields<VncSettings, EffectiveVnc> {
    vec![
        field!("vnc.quality", "Quality", choice_kind(quality_options()), any, VncSettings, EffectiveVnc, quality; quality),
        field!("vnc.view_only", "View only", FieldKind::Toggle, any, VncSettings, EffectiveVnc, view_only; view_only),
        field!("vnc.clipboard", "Share clipboard", FieldKind::Toggle, any, VncSettings, EffectiveVnc, clipboard; clipboard),
        field!("vnc.scaling", "Scaling", choice_kind(scaling_options()), any, VncSettings, EffectiveVnc, scaling; scaling),
    ]
}

fn screen_sharing_fields() -> Fields<ScreenSharingSettings, EffectiveScreenSharing> {
    vec![
        field!("screen_sharing.auth_mode", "Sign in with", choice_kind(ard_options()), any, ScreenSharingSettings, EffectiveScreenSharing, auth_mode; auth_mode),
        field!("screen_sharing.quality", "Quality", choice_kind(quality_options()), any, ScreenSharingSettings, EffectiveScreenSharing, quality; quality),
        field!("screen_sharing.clipboard", "Share clipboard", FieldKind::Toggle, any, ScreenSharingSettings, EffectiveScreenSharing, clipboard; clipboard),
        field!("screen_sharing.scaling", "Scaling", choice_kind(scaling_options()), any, ScreenSharingSettings, EffectiveScreenSharing, scaling; scaling),
    ]
}

fn protocol_fields(own: &ProtocolSettings, eff: &EffectiveSettings, tree: &Tree) -> Vec<FieldModel> {
    fn models<S, E>(fields: Fields<S, E>, s: &S, e: &E, tree: &Tree) -> Vec<FieldModel> {
        fields.iter().map(|f| f.model(s, e, tree)).collect()
    }
    match (own, eff) {
        (ProtocolSettings::Rdp(s), EffectiveSettings::Rdp(e)) => models(rdp_fields(), s, e, tree),
        (ProtocolSettings::Ssh(s), EffectiveSettings::Ssh(e)) => models(ssh_fields(), s, e, tree),
        (ProtocolSettings::Vnc(s), EffectiveSettings::Vnc(e)) => models(vnc_fields(), s, e, tree),
        (ProtocolSettings::ScreenSharing(s), EffectiveSettings::ScreenSharing(e)) => {
            models(screen_sharing_fields(), s, e, tree)
        }
        _ => Vec::new(),
    }
}

fn set_protocol_field(own: &mut ProtocolSettings, key: &str, input: &FieldInput) -> Result<(), HaloError> {
    fn set_in<S, E>(fields: Fields<S, E>, s: &mut S, key: &str, input: &FieldInput) -> Result<(), HaloError> {
        fields
            .iter()
            .find(|f| f.key() == key)
            .ok_or_else(|| HaloError::invalid("That setting doesn't apply here."))?
            .set(s, input)
    }
    match own {
        ProtocolSettings::Rdp(s) => set_in(rdp_fields(), s, key, input),
        ProtocolSettings::Ssh(s) => set_in(ssh_fields(), s, key, input),
        ProtocolSettings::Vnc(s) => set_in(vnc_fields(), s, key, input),
        ProtocolSettings::ScreenSharing(s) => set_in(screen_sharing_fields(), s, key, input),
    }
}

fn protocol_title(p: Protocol) -> &'static str {
    match p {
        Protocol::Rdp => "Remote Desktop (RDP)",
        Protocol::Ssh => "SSH",
        Protocol::Vnc => "VNC",
        Protocol::ScreenSharing => "Screen Sharing",
    }
}

fn folder_settings(d: &Defaults, p: Protocol) -> ProtocolSettings {
    match p {
        Protocol::Rdp => ProtocolSettings::Rdp(d.rdp.settings.clone()),
        Protocol::Ssh => ProtocolSettings::Ssh(d.ssh.settings.clone()),
        Protocol::Vnc => ProtocolSettings::Vnc(d.vnc.settings.clone()),
        Protocol::ScreenSharing => ProtocolSettings::ScreenSharing(d.screen_sharing.settings.clone()),
    }
}

fn store_folder_settings(d: &mut Defaults, s: ProtocolSettings) {
    match s {
        ProtocolSettings::Rdp(s) => d.rdp.settings = s,
        ProtocolSettings::Ssh(s) => d.ssh.settings = s,
        ProtocolSettings::Vnc(s) => d.vnc.settings = s,
        ProtocolSettings::ScreenSharing(s) => d.screen_sharing.settings = s,
    }
}

fn folder_port_mut(d: &mut Defaults, p: Protocol) -> &mut Inheritable<u16> {
    match p {
        Protocol::Rdp => &mut d.rdp.port,
        Protocol::Ssh => &mut d.ssh.port,
        Protocol::Vnc => &mut d.vnc.port,
        Protocol::ScreenSharing => &mut d.screen_sharing.port,
    }
}

fn folder_credential_mut(d: &mut Defaults, p: Protocol) -> &mut CredRef {
    match p {
        Protocol::Rdp => &mut d.rdp.credential,
        Protocol::Ssh => &mut d.ssh.credential,
        Protocol::Vnc => &mut d.vnc.credential,
        Protocol::ScreenSharing => &mut d.screen_sharing.credential,
    }
}

// ---------- model building ----------

fn plain(key: &str, label: &str, kind: FieldKind, value: FieldValue) -> FieldModel {
    FieldModel {
        key: key.into(),
        label: label.into(),
        kind,
        value,
        origin: OriginModel::Own,
        inheritable: false,
        overridden: false,
    }
}

fn general_section(node: &Node) -> InspectorSection {
    let mut fields = vec![plain("name", "Name", text("Name"), FieldValue::Text { value: node.name.clone() })];
    if let Some(h) = node.as_host() {
        fields.push(plain("address", "Address", text("host name or IP"), FieldValue::Text { value: h.address.clone() }));
    }
    fields.extend([
        plain("notes", "Notes", FieldKind::Text { multiline: true, placeholder: String::new() }, FieldValue::Text { value: node.notes.clone() }),
        plain("tags", "Tags", FieldKind::Tags, FieldValue::Tags { values: node.tags.clone() }),
        plain("icon", "Icon", text("SF Symbol name"), FieldValue::Text { value: node.icon.clone().unwrap_or_default() }),
        plain("color", "Color", text("#RRGGBB"), FieldValue::Text { value: node.color.clone().unwrap_or_default() }),
    ]);
    InspectorSection { id: "general".into(), title: "General".into(), fields }
}

fn credential_field(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    own: CredRef,
    resolved: Resolved<CredRef>,
) -> FieldModel {
    let name = match resolved.value {
        CredRef::Saved(id) => credentials.get(&id).map(|c| c.name.clone()),
        _ => None,
    };
    FieldModel {
        key: "credential".into(),
        label: "Credential".into(),
        kind: FieldKind::Credential,
        value: FieldValue::Credential { choice: cred_choice(resolved.value), name },
        origin: origin_model(tree, resolved.origin),
        inheritable: true,
        overridden: own != CredRef::Inherit,
    }
}

fn port_field(tree: &Tree, own: &Inheritable<u16>, resolved: Resolved<u16>) -> FieldModel {
    FieldModel {
        key: "port".into(),
        label: "Port".into(),
        kind: FieldKind::Integer { min: 1, max: 65535 },
        value: resolved.value.to_value(),
        origin: origin_model(tree, resolved.origin),
        inheritable: true,
        overridden: matches!(own, Inheritable::Value(_)),
    }
}

fn node_model(tree: &Tree, credentials: &BTreeMap<Uuid, Credential>, node: &Node) -> InspectorModel {
    let mut sections = vec![general_section(node)];
    let mut links = Vec::new();
    match &node.kind {
        NodeKind::Folder(f) => {
            let resolved = tree.resolve_generic_credential_under(node.parent_id, f.defaults.credential);
            sections.push(InspectorSection {
                id: "credential".into(),
                title: "Credential".into(),
                fields: vec![credential_field(tree, credentials, f.defaults.credential, resolved)],
            });
            for p in [Protocol::Rdp, Protocol::Ssh, Protocol::Vnc, Protocol::ScreenSharing] {
                links.push(InspectorLink {
                    title: format!("{} defaults", protocol_title(p)),
                    target: Target::FolderProtocol { id: node.id.to_string(), protocol: p.into() },
                });
            }
        }
        NodeKind::Host(h) => {
            let resolved = tree.resolve_generic_credential_under(node.parent_id, h.credential);
            sections.push(InspectorSection {
                id: "credential".into(),
                title: "Credential".into(),
                fields: vec![credential_field(tree, credentials, h.credential, resolved)],
            });
            for ep in h.endpoints.values() {
                let default = if h.default_endpoint == Some(ep.id) { " (default)" } else { "" };
                links.push(InspectorLink {
                    title: format!(
                        "{}{}",
                        ep.label.clone().unwrap_or_else(|| protocol_title(ep.protocol()).into()),
                        default
                    ),
                    target: Target::Endpoint { host: node.id.to_string(), endpoint: ep.id.to_string() },
                });
            }
        }
    }
    InspectorModel { title: node.name.clone(), sections, links }
}

fn endpoint_model(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    host_id: Uuid,
    endpoint_id: Uuid,
) -> Result<InspectorModel, HaloError> {
    let node = tree.get(host_id).ok_or_else(HaloError::not_found)?;
    let host = node.as_host().ok_or_else(HaloError::not_found)?;
    let ep = host.endpoints.get(&endpoint_id).ok_or_else(HaloError::not_found)?;
    let eff = tree.resolve(host_id, endpoint_id).map_err(|_| HaloError::not_found())?;
    let connection = vec![
        plain("label", "Label", text(protocol_title(ep.protocol())), FieldValue::Text { value: ep.label.clone().unwrap_or_default() }),
        port_field(tree, &ep.port, eff.port.clone()),
        plain("address_override", "Address override", text(&host.address), FieldValue::Text { value: ep.address_override.clone().unwrap_or_default() }),
        credential_field(tree, credentials, ep.credential, eff.credential.clone()),
    ];
    Ok(InspectorModel {
        title: format!("{} · {}", node.name, protocol_title(ep.protocol())),
        sections: vec![
            InspectorSection { id: "connection".into(), title: "Connection".into(), fields: connection },
            InspectorSection {
                id: "protocol".into(),
                title: protocol_title(ep.protocol()).into(),
                fields: protocol_fields(&ep.settings, &eff.settings, tree),
            },
        ],
        links: Vec::new(),
    })
}

fn folder_protocol_model(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    folder_id: Uuid,
    p: Protocol,
) -> Result<InspectorModel, HaloError> {
    let node = tree.get(folder_id).ok_or_else(HaloError::not_found)?;
    let folder = node.as_folder().ok_or_else(|| HaloError::invalid("Only folders have defaults."))?;
    let d = &folder.defaults;
    let own_settings = folder_settings(d, p);
    let eff = tree.resolve_settings_under(node.parent_id, &own_settings);
    let own_cred = d.credential_for(p);
    let fields = vec![
        port_field(tree, d.port_for(p), tree.resolve_port_under(node.parent_id, d.port_for(p), p)),
        credential_field(tree, credentials, own_cred, tree.resolve_protocol_credential_under(node.parent_id, own_cred, p)),
    ];
    Ok(InspectorModel {
        title: format!("{} · {} defaults", node.name, protocol_title(p)),
        sections: vec![
            InspectorSection { id: "connection".into(), title: "Connection".into(), fields },
            InspectorSection {
                id: "protocol".into(),
                title: protocol_title(p).into(),
                fields: protocol_fields(&own_settings, &eff, tree),
            },
        ],
        links: Vec::new(),
    })
}

fn optional_text(value: &FieldValue) -> Result<Option<String>, HaloError> {
    let s = String::from_value(value).ok_or_else(bad_value)?;
    Ok(if s.is_empty() { None } else { Some(s) })
}

fn set_node_field(node: &mut Node, key: &str, input: &FieldInput) -> Result<(), HaloError> {
    let FieldInput::Set { value } = input else {
        return Err(HaloError::invalid("That field can't inherit."));
    };
    match key {
        "name" => {
            let s = String::from_value(value).ok_or_else(bad_value)?;
            if s.is_empty() {
                return Err(HaloError::invalid("Enter a name."));
            }
            node.name = s;
        }
        "address" => {
            let s = String::from_value(value).ok_or_else(bad_value)?;
            let h = node.as_host_mut().ok_or_else(|| HaloError::invalid("Only computers have an address."))?;
            if s.is_empty() {
                return Err(HaloError::invalid("Enter an address."));
            }
            h.address = s;
        }
        "notes" => node.notes = String::from_value(value).ok_or_else(bad_value)?,
        "icon" => node.icon = optional_text(value)?,
        "color" => node.color = optional_text(value)?,
        "tags" => {
            let FieldValue::Tags { values } = value else {
                return Err(bad_value());
            };
            node.tags = values
                .iter()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .collect();
        }
        _ => return Err(HaloError::invalid("That setting doesn't apply here.")),
    }
    Ok(())
}

fn target_node(target: &Target) -> Result<Uuid, HaloError> {
    match target {
        Target::Node { id } | Target::FolderProtocol { id, .. } => parse_id(id),
        Target::Endpoint { host, .. } => parse_id(host),
    }
}

#[uniffi::export]
impl HaloCore {
    pub fn inspector(&self, target: Target) -> Result<InspectorModel, HaloError> {
        self.read(|tree, credentials| match &target {
            Target::Node { id } => {
                let node = tree.get(parse_id(id)?).ok_or_else(HaloError::not_found)?;
                Ok(node_model(tree, credentials, node))
            }
            Target::Endpoint { host, endpoint } => {
                endpoint_model(tree, credentials, parse_id(host)?, parse_id(endpoint)?)
            }
            Target::FolderProtocol { id, protocol } => {
                folder_protocol_model(tree, credentials, parse_id(id)?, (*protocol).into())
            }
        })
    }

    pub fn set_field(&self, target: Target, key: String, value: FieldInput) -> Result<(), HaloError> {
        let node_id = target_node(&target)?;
        let structure = matches!(key.as_str(), "name" | "address" | "icon" | "color");
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, node_id, now, |node| match &target {
                Target::Node { .. } => set_node_field(node, &key, &value),
                Target::Endpoint { endpoint, .. } => {
                    let endpoint = parse_id(endpoint)?;
                    let h = node.as_host_mut().ok_or_else(HaloError::not_found)?;
                    let ep = h.endpoints.get_mut(&endpoint).ok_or_else(HaloError::not_found)?;
                    match key.as_str() {
                        "port" => {
                            ep.port = match &value {
                                FieldInput::Inherit => Inheritable::Inherit,
                                FieldInput::Set { value } => Inheritable::Value(
                                    u16::from_value(value).filter(|p| *p > 0).ok_or_else(bad_value)?,
                                ),
                            };
                            Ok(())
                        }
                        "label" | "address_override" => {
                            let v = match &value {
                                FieldInput::Inherit => None,
                                FieldInput::Set { value } => optional_text(value)?,
                            };
                            if key == "label" {
                                ep.label = v;
                            } else {
                                ep.address_override = v;
                            }
                            Ok(())
                        }
                        _ => set_protocol_field(&mut ep.settings, &key, &value),
                    }
                }
                Target::FolderProtocol { protocol, .. } => {
                    let p: Protocol = (*protocol).into();
                    let f = node.as_folder_mut().ok_or_else(|| HaloError::invalid("Only folders have defaults."))?;
                    if key == "port" {
                        *folder_port_mut(&mut f.defaults, p) = match &value {
                            FieldInput::Inherit => Inheritable::Inherit,
                            FieldInput::Set { value } => Inheritable::Value(
                                u16::from_value(value).filter(|p| *p > 0).ok_or_else(bad_value)?,
                            ),
                        };
                        return Ok(());
                    }
                    let mut settings = folder_settings(&f.defaults, p);
                    set_protocol_field(&mut settings, &key, &value)?;
                    store_folder_settings(&mut f.defaults, settings);
                    Ok(())
                }
            })?;
            Ok(((), ChangeSet { nodes: vec![node_id.to_string()], structure, ..ChangeSet::default() }))
        })
    }

    pub fn set_credential(&self, target: Target, choice: CredChoice) -> Result<(), HaloError> {
        let node_id = target_node(&target)?;
        self.write(move |repo, tree, credentials, now| {
            let new = cred_ref(&choice, credentials)?;
            update_node(repo, tree, node_id, now, |node| {
                match (&target, &mut node.kind) {
                    (Target::Node { .. }, NodeKind::Folder(f)) => f.defaults.credential = new,
                    (Target::Node { .. }, NodeKind::Host(h)) => h.credential = new,
                    (Target::Endpoint { endpoint, .. }, NodeKind::Host(h)) => {
                        let endpoint = parse_id(endpoint)?;
                        h.endpoints.get_mut(&endpoint).ok_or_else(HaloError::not_found)?.credential = new;
                    }
                    (Target::FolderProtocol { protocol, .. }, NodeKind::Folder(f)) => {
                        *folder_credential_mut(&mut f.defaults, (*protocol).into()) = new;
                    }
                    _ => return Err(HaloError::invalid("That target doesn't take a credential.")),
                }
                Ok(())
            })?;
            Ok(((), ChangeSet { nodes: vec![node_id.to_string()], credentials: true, ..ChangeSet::default() }))
        })
    }
}
```
Add `mod inspector;` to `lib.rs` and `pub use inspector::{ChoiceOption, CredChoice, FieldInput, FieldKind, FieldModel, FieldValue, InspectorLink, InspectorModel, InspectorSection, OriginModel, Target};`.

If clippy reports `type_complexity` or `too_many_arguments` on the macro-built entries, add `#[allow(clippy::type_complexity)]` only on the `Field` struct. If the trait-object closures fail to infer lifetimes, write each `get` / `get_mut` / `eff` as a named `fn` instead. Record either in the report.

- [ ] **Step 4: Partial gate, then commit.** Run `cargo fmt --all && cargo clippy --workspace -- -D warnings` (no `--all-targets`, because the test module needs Task 7) and `cargo build -p halo-ffi`. The full gate runs at the end of Task 7.
```bash
git add crates/ffi
git commit -m "feat(ffi): data-driven inspector with origins, validation and credential choices"
```

---

### Task 7: FFI — credentials API

**Files:**
- Create: `crates/ffi/src/credentials.rs`
- Modify: `crates/ffi/src/lib.rs`, `crates/ffi/src/error.rs` and `crates/ffi/src/halo_core.rs` (remove Task 4's temporary `#[allow(dead_code)]` attributes)

**Interfaces:**
- Produces the UniFFI types:
  - `CredKindTag { Password, SshKey }`;
  - `CredentialRow { id, name, username, domain, kind, used_by: u32 }`;
  - `CredentialInput { name, username, domain: Option<String>, secret: SecretInput }`;
  - `CredentialUpdate { name: Option<String>, username: Option<String>, domain: Option<String>, clear_domain: bool, secret: Option<SecretInput> }`;
  - `SecretInput { Password { password }, SshKey { private_key, passphrase: Option<String> } }`, with a redacting `Debug`.
- Produces the methods:
  - `credentials() -> Vec<CredentialRow>`, sorted by name;
  - `create_credential(input) -> String`;
  - `update_credential(id, update)`;
  - `delete_credential(id)`, which returns `InUse` while referenced; the message names up to 3 users;
  - `credential_users(id) -> Vec<NodeRow>`.
- `used_by` counts live nodes that reference the id from any credential slot: a folder's generic or per-protocol credential, a host's credential, or any endpoint's credential.
- SSH keys must contain `-----BEGIN` and `PRIVATE KEY`; passwords must be non-empty.

- [ ] **Step 1: Write the failing tests** (`mod tests` at the end of `credentials.rs`)
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::inspector::{CredChoice, Target};
    use crate::tree::{Position, ProtocolTag};
    use crate::ErrorKind;

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    fn password(name: &str) -> CredentialInput {
        CredentialInput {
            name: name.into(),
            username: "admin".into(),
            domain: Some("CORP".into()),
            secret: SecretInput::Password { password: "hunter2".into() },
        }
    }

    #[test]
    fn create_list_update_and_secrets_stay_hidden() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("domain-admin")).unwrap();
        let rows = c.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, CredKindTag::Password);
        assert_eq!(rows[0].used_by, 0);
        assert!(!format!("{rows:?}").contains("hunter2"));

        c.update_credential(id.clone(), CredentialUpdate {
            name: Some("admin".into()),
            username: None,
            domain: None,
            clear_domain: true,
            secret: None,
        }).unwrap();
        let row = c.credentials().unwrap().remove(0);
        assert_eq!(row.name, "admin");
        assert_eq!(row.domain, None);
        assert_eq!(row.username, "admin");
    }

    #[test]
    fn delete_is_refused_while_in_use() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("k")).unwrap();
        let host = c.create_host(None, "db01".into(), "db".into(), vec![ProtocolTag::Ssh], Position::End).unwrap();
        c.set_credential(Target::Node { id: host.clone() }, CredChoice::Saved { id: id.clone() }).unwrap();
        assert_eq!(c.credentials().unwrap()[0].used_by, 1);
        assert_eq!(c.credential_users(id.clone()).unwrap()[0].name, "db01");
        let err = c.delete_credential(id.clone()).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::InUse);
        assert!(err.to_string().contains("db01"));
        c.set_credential(Target::Node { id: host }, CredChoice::Inherit).unwrap();
        c.delete_credential(id.clone()).unwrap();
        assert!(c.credentials().unwrap().is_empty());
        assert_eq!(kind(c.delete_credential(id)), ErrorKind::NotFound);
    }

    #[test]
    fn validation_and_persistence() {
        let (_d, c) = unlocked_test_core();
        let bad_key = CredentialInput {
            name: "k".into(),
            username: "root".into(),
            domain: None,
            secret: SecretInput::SshKey { private_key: "not a key".into(), passphrase: None },
        };
        assert_eq!(kind(c.create_credential(bad_key)), ErrorKind::Invalid);
        let empty = CredentialInput { secret: SecretInput::Password { password: String::new() }, ..password("x") };
        assert_eq!(kind(c.create_credential(empty)), ErrorKind::Invalid);
        let key = CredentialInput {
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: SecretInput::SshKey {
                private_key: "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----".into(),
                passphrase: Some("pp".into()),
            },
        };
        c.create_credential(key).unwrap();
        c.lock();
        c.unlock_with_passphrase("pw".into()).unwrap();
        let rows = c.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, CredKindTag::SshKey);
    }

    #[test]
    fn secret_input_debug_is_redacted() {
        let s = SecretInput::Password { password: "hunter2".into() };
        assert!(!format!("{s:?}").contains("hunter2"));
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-ffi credentials`
Expected: compile errors.

- [ ] **Step 3: Implement** by prepending to `credentials.rs`:
```rust
use std::collections::BTreeMap;
use std::fmt;

use halo_core_model::{CredRef, Credential, CredentialSecret, NodeKind, SecretText, Tree};
use halo_core_store::RTYPE_CREDENTIAL;
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{parse_id, row, NodeRow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CredKindTag {
    Password,
    SshKey,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CredentialRow {
    pub id: String,
    pub name: String,
    pub username: String,
    pub domain: Option<String>,
    pub kind: CredKindTag,
    pub used_by: u32,
}

/// Secret material from the UI. Moved into `SecretText` without copying; never printed.
#[derive(uniffi::Enum)]
pub enum SecretInput {
    Password { password: String },
    SshKey { private_key: String, passphrase: Option<String> },
}

impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretInput::Password { .. } => f.write_str("SecretInput::Password(***)"),
            SecretInput::SshKey { .. } => f.write_str("SecretInput::SshKey(***)"),
        }
    }
}

#[derive(Debug, uniffi::Record)]
pub struct CredentialInput {
    pub name: String,
    pub username: String,
    pub domain: Option<String>,
    pub secret: SecretInput,
}

#[derive(Debug, uniffi::Record)]
pub struct CredentialUpdate {
    pub name: Option<String>,
    pub username: Option<String>,
    pub domain: Option<String>,
    pub clear_domain: bool,
    /// `None` keeps the existing secret.
    pub secret: Option<SecretInput>,
}

impl SecretInput {
    fn into_secret(self) -> Result<CredentialSecret, HaloError> {
        match self {
            SecretInput::Password { mut password } => {
                if password.is_empty() {
                    return Err(HaloError::invalid("Enter a password."));
                }
                Ok(CredentialSecret::Password {
                    password: SecretText::new(std::mem::take(&mut password)),
                })
            }
            SecretInput::SshKey { mut private_key, passphrase } => {
                if !(private_key.contains("-----BEGIN") && private_key.contains("PRIVATE KEY")) {
                    return Err(HaloError::invalid("That doesn't look like a private key."));
                }
                Ok(CredentialSecret::SshKey {
                    private_key: SecretText::new(std::mem::take(&mut private_key)),
                    passphrase: passphrase.filter(|p| !p.is_empty()).map(SecretText::new),
                })
            }
        }
    }
}

fn clean(text: &str, message: &str) -> Result<String, HaloError> {
    let t = text.trim();
    if t.is_empty() {
        Err(HaloError::invalid(message))
    } else {
        Ok(t.to_owned())
    }
}

fn clean_domain(domain: Option<String>) -> Option<String> {
    domain.map(|d| d.trim().to_owned()).filter(|d| !d.is_empty())
}

/// Ids of live nodes that reference `id` from any credential slot.
fn users(tree: &Tree, id: Uuid) -> Vec<Uuid> {
    let wanted = CredRef::Saved(id);
    let mut out: Vec<Uuid> = tree
        .iter()
        .filter(|n| tree.is_live(n.id))
        .filter(|n| match &n.kind {
            NodeKind::Folder(f) => {
                let d = &f.defaults;
                [d.credential, d.rdp.credential, d.ssh.credential, d.vnc.credential, d.screen_sharing.credential]
                    .contains(&wanted)
            }
            NodeKind::Host(h) => h.credential == wanted || h.endpoints.values().any(|e| e.credential == wanted),
        })
        .map(|n| n.id)
        .collect();
    out.sort();
    out
}

fn credential_row(tree: &Tree, c: &Credential) -> CredentialRow {
    CredentialRow {
        id: c.id.to_string(),
        name: c.name.clone(),
        username: c.username.clone(),
        domain: c.domain.clone(),
        kind: match c.secret {
            CredentialSecret::Password { .. } => CredKindTag::Password,
            CredentialSecret::SshKey { .. } => CredKindTag::SshKey,
        },
        used_by: users(tree, c.id).len() as u32,
    }
}

fn credentials_changed() -> ChangeSet {
    ChangeSet { credentials: true, ..ChangeSet::default() }
}

fn existing(credentials: &BTreeMap<Uuid, Credential>, id: Uuid) -> Result<Credential, HaloError> {
    credentials.get(&id).cloned().ok_or_else(HaloError::not_found)
}

#[uniffi::export]
impl HaloCore {
    pub fn credentials(&self) -> Result<Vec<CredentialRow>, HaloError> {
        self.read(|tree, credentials| {
            let mut rows: Vec<CredentialRow> =
                credentials.values().map(|c| credential_row(tree, c)).collect();
            rows.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
            Ok(rows)
        })
    }

    pub fn create_credential(&self, input: CredentialInput) -> Result<String, HaloError> {
        let credential = Credential {
            id: Uuid::new_v4(),
            name: clean(&input.name, "Enter a name.")?,
            username: input.username.trim().to_owned(),
            domain: clean_domain(input.domain),
            secret: input.secret.into_secret()?,
        };
        self.write(move |repo, _, credentials, now| {
            repo.save_credential(&credential, now).map_err(HaloError::from_repo)?;
            let id = credential.id;
            credentials.insert(id, credential);
            Ok((id.to_string(), credentials_changed()))
        })
    }

    pub fn update_credential(&self, id: String, update: CredentialUpdate) -> Result<(), HaloError> {
        let id = parse_id(&id)?;
        let name = update.name.as_deref().map(|n| clean(n, "Enter a name.")).transpose()?;
        let secret = update.secret.map(SecretInput::into_secret).transpose()?;
        self.write(move |repo, _, credentials, now| {
            let mut c = existing(credentials, id)?;
            if let Some(name) = name {
                c.name = name;
            }
            if let Some(username) = update.username {
                c.username = username.trim().to_owned();
            }
            if update.clear_domain {
                c.domain = None;
            } else if update.domain.is_some() {
                c.domain = clean_domain(update.domain);
            }
            if let Some(secret) = secret {
                c.secret = secret;
            }
            repo.save_credential(&c, now).map_err(HaloError::from_repo)?;
            credentials.insert(id, c);
            Ok(((), credentials_changed()))
        })
    }

    /// Refused with `InUse` while any live node references the credential.
    pub fn delete_credential(&self, id: String) -> Result<(), HaloError> {
        let id = parse_id(&id)?;
        self.write(move |repo, tree, credentials, now| {
            existing(credentials, id)?;
            let using = users(tree, id);
            if !using.is_empty() {
                let names: Vec<String> = using
                    .iter()
                    .take(3)
                    .filter_map(|u| tree.get(*u).map(|n| n.name.clone()))
                    .collect();
                let more = if using.len() > 3 { format!(" and {} more", using.len() - 3) } else { String::new() };
                return Err(HaloError::in_use(format!(
                    "This credential is used by {}{more}. Change those first.",
                    names.join(", ")
                )));
            }
            repo.delete_record(id, RTYPE_CREDENTIAL, now).map_err(HaloError::from_repo)?;
            credentials.remove(&id);
            Ok(((), credentials_changed()))
        })
    }

    pub fn credential_users(&self, id: String) -> Result<Vec<NodeRow>, HaloError> {
        let id = parse_id(&id)?;
        self.read(|tree, credentials| {
            if !credentials.contains_key(&id) {
                return Err(HaloError::not_found());
            }
            Ok(users(tree, id).into_iter().filter_map(|u| tree.get(u)).map(|n| row(tree, n)).collect())
        })
    }
}
```
Add `mod credentials;` to `lib.rs` and `pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};`. Remove the four temporary `#[allow(dead_code)]` attributes added in Task 4 (on `not_found`, `in_use`, `read` and `write`).

- [ ] **Step 4: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/ffi
git commit -m "feat(ffi): credentials API with usage counts and write-only secrets"
```

---

### Task 8: FFI — regenerate the Recovery Key; check that the bindings still build

**Files:**
- Modify: `crates/ffi/src/halo_core.rs`

**Interfaces:**
- Produces `HaloCore::regenerate_recovery_key(passphrase) -> Result<String, HaloError>`.
  - It is slow, because it derives keys.
  - It requires an unlocked vault (`Locked` otherwise). A wrong passphrase returns `WrongPassphrase`.
  - It persists the new header and notifies `vault`.
  - It returns the new 34-character code. The old code stops working.

- [ ] **Step 1: Write the failing test** (in `halo_core.rs` `mod tests`)
```rust
    #[test]
    fn regenerate_recovery_key_replaces_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let info = c.create_vault("pw".into()).unwrap();
        assert_eq!(kind(c.regenerate_recovery_key("nope".into())), ErrorKind::WrongPassphrase);
        let code = c.regenerate_recovery_key("pw".into()).unwrap();
        assert_eq!(code.len(), 34);
        c.lock();
        assert_eq!(kind(c.regenerate_recovery_key("pw".into())), ErrorKind::Locked);
        assert_eq!(kind(c.unlock_with_recovery(info.recovery_code.clone())), ErrorKind::WrongPassphrase);
        c.unlock_with_recovery(code).unwrap();
    }
```

- [ ] **Step 2: Implement** (in the `#[uniffi::export] impl HaloCore` block of `halo_core.rs`)
```rust
    /// Slow (key derivation). Replaces the Recovery Key and returns the new code.
    pub fn regenerate_recovery_key(&self, passphrase: String) -> Result<String, HaloError> {
        let (header, kdf) = {
            let inner = self.lock_inner();
            match &inner.phase {
                Phase::Unlocked { header, .. } => (header.clone(), inner.kdf),
                _ => return Err(HaloError::locked()),
            }
        };
        let mut passphrase = passphrase;
        let result = header.regenerate_recovery(&passphrase, kdf);
        passphrase.zeroize();
        let (next, recovery) = result.map_err(from_header_unlock)?;
        {
            let mut inner = self.lock_inner();
            match &mut inner.phase {
                Phase::Unlocked { repo, header: current, .. } if current.vault_id == next.vault_id => {
                    repo.store_mut()
                        .meta_set(META_HEADER, &next.to_json())
                        .map_err(HaloError::from_store)?;
                    *current = next;
                }
                _ => return Err(HaloError::locked()),
            }
        }
        self.notify(ChangeSet { vault: true, ..ChangeSet::default() });
        Ok(recovery.display())
    }
```

- [ ] **Step 3: Run the Rust gate**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked`
Expected: green.

- [ ] **Step 4: Check that the bindings and the app still build**

Run:
```bash
scripts/build-xcframework.sh
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements | tail -3
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -only-testing:HaloTests CODE_SIGNING_ALLOWED=NO | tail -3
```
Expected: `** BUILD SUCCEEDED **` and `** TEST SUCCEEDED **`.

A Swift name clash would show up here: a generated type that shadows something the app uses, or a case that fails to compile. Rename the Rust type to avoid it, record the rename in the report, and rerun.

Then save the generated Swift API surface for Plan B2:
```bash
grep -nE "^(public|open) (func|class|struct|enum|protocol|var)|^    (public )?(case|func|var|let) " app/Generated/halo_ffi.swift > docs/superpowers/plans/2026-10-21-halo-ffi-swift-api.txt
```

- [ ] **Step 5: Commit**
```bash
git add crates/ffi docs/superpowers/plans/2026-10-21-halo-ffi-swift-api.txt
git commit -m "feat(ffi): regenerate the Recovery Key; record the generated Swift API for Plan B2"
```

## Spec coverage (B1)

| Spec item | Task |
|---|---|
| §4.2 tree queries (children, orphans, favorites, trash, search, path) and commands | 5 (with 2, 3, 4) |
| §4.3 inspector: target types, data-driven fields, origins, overrides, schema in Rust | 6 (with 3) |
| §4.4 credentials: rows with `used_by`, create/update/delete, write-only secrets, InUse refusal | 7 (with 2) |
| §6.1 Settings → Regenerate Recovery Key (core part) | 1, 8 |
| §7 `halo-ffi` tests (tree, inspector, credentials, ChangeSets, no secrets in queries) | 5–8 |

Plan B2 (SwiftUI) covers §6.2 (sidebar, inspector UI, credentials UI, iPhone layouts), Settings UI, banners, §6.3 icons, and UI test flows (2), (4) and (5).
