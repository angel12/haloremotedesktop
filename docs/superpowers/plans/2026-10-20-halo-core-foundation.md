# Halo Core Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the three pure-Rust foundation crates for Halo: the data model with inheritance resolution (`halo-core-model`), the encrypted vault (`halo-core-vault`), and encrypted local storage (`halo-core-store`). Everything is tested and runs in CI.

**Architecture:** A Cargo workspace with one crate per responsibility. `core-model` has no I/O and no crypto: it holds types, tree rules, fractional sort keys and `resolve()`. `core-vault` owns keys and the record envelope format. `core-store` owns SQLite (records, outbox, quarantine, snapshots) and a `Repository` that combines store and vault to save and load encrypted nodes and credentials. No FFI, UI, protocols or sync in this plan.

**Tech Stack:** Rust (stable, edition 2021), serde/serde_json, uuid, thiserror 2, zeroize, chacha20poly1305 0.10 (XChaCha20-Poly1305), argon2 0.5, rand 0.8, data-encoding, rusqlite 0.32 (bundled, backup, uuid), proptest, tempfile.

**Spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md` (sections 2, 3, 4, 8, 9)

## Global Constraints

- Crate names: `halo-core-model`, `halo-core-vault`, `halo-core-store`, in `crates/core-model`, `crates/core-vault`, `crates/core-store`.
- Every crate starts with `#![forbid(unsafe_code)]`.
- Secret-bearing types (`SecretText`, `VaultKey`, `RecoveryKey`) must never print their contents through `Debug`, and must zeroize on drop.
- Record envelope: XChaCha20-Poly1305. Associated data covers `version ‖ key_id ‖ record_id ‖ record_type ‖ schema_version`.
- Vault Key is 256-bit random. Recovery Key is 128-bit random, shown as grouped base32. Passphrase KDF is Argon2id (default `m=64 MiB, t=3, p=1`).
- A record that fails to decrypt or parse is **quarantined, never deleted**.
- A record with a newer `schema` than `SCHEMA_VERSION` is skipped and left untouched.
- Inheritance order for credentials: endpoint → host → each folder (that protocol's credential, then the folder's general credential) → `Prompt`.
- Inheritance order for settings and port: endpoint → each folder's settings for that protocol → built-in default. Address: `endpoint.address_override` → `host.address`.
- Default ports: RDP 3389, SSH 22, VNC 5900, Screen Sharing 5900.
- Gate for every task: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` all pass.

## Deviations from the spec (decided while planning)

- **Folder defaults** are a struct with one field per protocol (`Defaults { credential, rdp, ssh, vnc, screen_sharing }`) instead of a `Map<Protocol, …>`. The behavior is the same, the typing is stronger, and nothing can be missing.
- **The vault header** is kept in the store's `meta` table for now. How it syncs is decided in the Sync plan.
- **Per-field HLC clocks** are not part of the payload yet. The Sync plan wraps the payloads as `{ value, clocks }`. Nothing has shipped yet, so this needs no migration.
- **CI** runs on a Gitea Actions Linux runner. This plan's crates are platform-independent. The macOS runner and XCFramework builds come in the App Shell plan.
- **Backup before migration** is implemented and tested with a second migration supplied by the test. The app has only a v1 schema today.

## Roadmap (later plans, not in scope here)

1. **This plan:** core foundation.
2. **Spikes:** IronRDP on iOS, ARD sign-in, CKSyncEngine through UniFFI, zero-copy Metal. Throwaway code; findings feed the plans below.
3. **App shell:** `ffi` crate (UniFFI), XCFramework, SwiftUI three-pane UI, lock/unlock, inspector, credentials manager.
4. **SSH and tabs:** `session` and `proto-ssh` crates, SwiftTerm, tabs on all platforms.
5. **VNC, Screen Sharing and the Metal pipeline:** `proto-vnc`, the framebuffer C interface.
6. **RDP:** `proto-rdp` with IronRDP, display modes.
7. **Sync:** `core-sync`, HLC merge, CloudKit driver.
8. **Polish:** accessibility, diagnostics, TestFlight.

## File Structure

```
Cargo.toml                          workspace + shared dependency versions
rust-toolchain.toml                 stable + rustfmt + clippy
.gitea/workflows/ci.yml             fmt, clippy, test
crates/core-model/
  Cargo.toml
  src/lib.rs                        module list + SCHEMA_VERSION + re-exports
  src/inherit.rs                    Inheritable<T>, CredRef, Origin, Resolved<T>
  src/protocol.rs                   Protocol, per-protocol settings, ProtocolSettings, Defaults
  src/secret.rs                     SecretText
  src/credential.rs                 Credential, CredentialSecret
  src/node.rs                       Node, NodeKind, Folder, Host, Endpoint
  src/sort_key.rs                   key_between (fractional indexing)
  src/tree.rs                       Tree: children, orphans, ancestors, move_node
  src/resolve.rs                    Tree::resolve → EffectiveConnection
crates/core-vault/
  Cargo.toml
  src/lib.rs
  src/error.rs                      VaultError
  src/key.rs                        VaultKey
  src/envelope.rs                   Envelope, RecordAad, seal, open
  src/recovery.rs                   RecoveryKey
  src/header.rs                     KdfParams, VaultHeader, NewVault, create_vault
crates/core-store/
  Cargo.toml
  migrations/0001_init.sql
  src/lib.rs
  src/error.rs                      StoreError
  src/store.rs                      Store::open, migrations, backup-before-migrate
  src/records.rs                    RecordRow, outbox, quarantine, meta
  src/repository.rs                 Repository: encrypted node/credential save + load_tree
  src/snapshot.rs                   snapshot_to, list/prune/restore snapshots
```

---

### Task 1: Workspace skeleton and CI

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `.gitea/workflows/ci.yml`
- Create: `crates/core-model/Cargo.toml`, `crates/core-model/src/lib.rs`
- Create: `crates/core-vault/Cargo.toml`, `crates/core-vault/src/lib.rs`
- Create: `crates/core-store/Cargo.toml`, `crates/core-store/src/lib.rs`

**Interfaces:**
- Produces: three empty library crates that compile; the workspace dependency table used by every later task.

- [ ] **Step 1: Create the workspace manifest**

`Cargo.toml`:
```toml
[workspace]
resolver = "2"
members = ["crates/core-model", "crates/core-vault", "crates/core-store"]

[workspace.package]
version = "0.1.0"
edition = "2021"
rust-version = "1.80"
publish = false

[workspace.dependencies]
halo-core-model = { path = "crates/core-model" }
halo-core-vault = { path = "crates/core-vault" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
uuid = { version = "1", features = ["v4", "serde"] }
thiserror = "2"
zeroize = { version = "1", features = ["derive"] }
chacha20poly1305 = "0.10"
argon2 = "0.5"
rand = "0.8"
data-encoding = "2"
rusqlite = { version = "0.32", features = ["bundled", "backup", "uuid"] }
proptest = "1"
tempfile = "3"
```

`rust-toolchain.toml`:
```toml
[toolchain]
channel = "stable"
components = ["rustfmt", "clippy"]
```

- [ ] **Step 2: Create the three crates**

`crates/core-model/Cargo.toml`:
```toml
[package]
name = "halo-core-model"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
serde.workspace = true
uuid.workspace = true
thiserror.workspace = true
zeroize.workspace = true

[dev-dependencies]
serde_json.workspace = true
proptest.workspace = true
```

`crates/core-vault/Cargo.toml`:
```toml
[package]
name = "halo-core-vault"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
serde.workspace = true
serde_json.workspace = true
uuid.workspace = true
thiserror.workspace = true
zeroize.workspace = true
chacha20poly1305.workspace = true
argon2.workspace = true
rand.workspace = true
data-encoding.workspace = true
```

`crates/core-store/Cargo.toml`:
```toml
[package]
name = "halo-core-store"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
halo-core-model.workspace = true
halo-core-vault.workspace = true
serde.workspace = true
serde_json.workspace = true
uuid.workspace = true
thiserror.workspace = true
zeroize.workspace = true
rusqlite.workspace = true

[dev-dependencies]
tempfile.workspace = true
```

Each `src/lib.rs` (all three crates) starts as:
```rust
#![forbid(unsafe_code)]
```

- [ ] **Step 3: Verify the workspace builds**

Run: `cargo build --workspace && cargo test --workspace`
Expected: builds; `test result: ok. 0 passed` for each crate.

- [ ] **Step 4: Add CI**

`.gitea/workflows/ci.yml`:
```yaml
name: CI
on:
  push:
  pull_request:

jobs:
  rust:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy
      - run: cargo fmt --all --check
      - run: cargo clippy --workspace --all-targets -- -D warnings
      - run: cargo test --workspace
```

Note: this needs a Gitea Actions runner registered for the repo with the `ubuntu-latest` label.

- [ ] **Step 5: Run the full gate locally**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all three succeed.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml rust-toolchain.toml .gitea crates
git commit -m "chore: add Rust workspace skeleton and CI"
```

---

### Task 2: Inheritance primitives and protocol settings

**Files:**
- Create: `crates/core-model/src/inherit.rs`, `crates/core-model/src/protocol.rs`
- Modify: `crates/core-model/src/lib.rs`

**Interfaces:**
- Produces:
  - `enum Inheritable<T> { Inherit, Value(T) }` (Default = `Inherit`), plus `fn as_value(&self) -> Option<&T>`
  - `enum CredRef { Inherit, Saved(Uuid), Prompt, None }` (Copy, Default = `Inherit`)
  - `enum Origin { Own, Host, Folder(Uuid), BuiltIn }`, `struct Resolved<T> { value: T, origin: Origin }`
  - `enum Protocol { Rdp, Ssh, Vnc, ScreenSharing }` with `fn default_port(self) -> u16`
  - Value enums: `Resolution`, `Scaling`, `DpiScale`, `ColorDepth`, `AudioMode`, `VncQuality`, `ArdAuthMode`
  - Settings structs (all fields `Inheritable`, all `Default`): `RdpDisplay`, `RdpSettings`, `SshSettings`, `VncSettings`, `ScreenSharingSettings`
  - `enum ProtocolSettings { Rdp(RdpSettings), Ssh(SshSettings), Vnc(VncSettings), ScreenSharing(ScreenSharingSettings) }` with `fn new_default(Protocol) -> Self`, `fn protocol(&self) -> Protocol`
  - `struct ProtocolDefaults<S> { credential: CredRef, port: Inheritable<u16>, settings: S }`
  - `struct Defaults { credential, rdp, ssh, vnc, screen_sharing }` with `fn credential_for(&self, Protocol) -> CredRef`, `fn port_for(&self, Protocol) -> &Inheritable<u16>`

- [ ] **Step 1: Write the failing tests**

`crates/core-model/src/inherit.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherit_serializes_as_mode_only() {
        let v: Inheritable<u16> = Inheritable::Inherit;
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"mode":"inherit"}"#);
    }

    #[test]
    fn value_roundtrips() {
        let v = Inheritable::Value(2222u16);
        let s = serde_json::to_string(&v).unwrap();
        assert_eq!(s, r#"{"mode":"value","value":2222}"#);
        assert_eq!(serde_json::from_str::<Inheritable<u16>>(&s).unwrap(), v);
    }

    #[test]
    fn default_is_inherit() {
        assert_eq!(Inheritable::<bool>::default(), Inheritable::Inherit);
        assert_eq!(CredRef::default(), CredRef::Inherit);
    }

    #[test]
    fn credref_saved_roundtrips() {
        let id = Uuid::new_v4();
        let c = CredRef::Saved(id);
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(s, format!(r#"{{"mode":"saved","id":"{id}"}}"#));
        assert_eq!(serde_json::from_str::<CredRef>(&s).unwrap(), c);
    }
}
```

`crates/core-model/src/protocol.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn default_ports() {
        assert_eq!(Protocol::Rdp.default_port(), 3389);
        assert_eq!(Protocol::Ssh.default_port(), 22);
        assert_eq!(Protocol::Vnc.default_port(), 5900);
        assert_eq!(Protocol::ScreenSharing.default_port(), 5900);
    }

    #[test]
    fn new_default_matches_protocol() {
        for p in [Protocol::Rdp, Protocol::Ssh, Protocol::Vnc, Protocol::ScreenSharing] {
            assert_eq!(ProtocolSettings::new_default(p).protocol(), p);
        }
    }

    #[test]
    fn settings_roundtrip_with_protocol_tag() {
        let mut rdp = RdpSettings::default();
        rdp.display.resolution = Inheritable::Value(Resolution::Fixed { width: 1920, height: 1080 });
        let s = ProtocolSettings::Rdp(rdp);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""protocol":"rdp""#));
        assert_eq!(serde_json::from_str::<ProtocolSettings>(&json).unwrap(), s);
    }

    #[test]
    fn defaults_lookup_by_protocol() {
        let id = Uuid::new_v4();
        let mut d = Defaults::default();
        d.ssh.credential = CredRef::Saved(id);
        d.ssh.port = Inheritable::Value(2222);
        assert_eq!(d.credential_for(Protocol::Ssh), CredRef::Saved(id));
        assert_eq!(d.credential_for(Protocol::Rdp), CredRef::Inherit);
        assert_eq!(d.port_for(Protocol::Ssh), &Inheritable::Value(2222));
        assert_eq!(d.port_for(Protocol::Vnc), &Inheritable::Inherit);
    }
}
```

Add to `crates/core-model/src/lib.rs`:
```rust
#![forbid(unsafe_code)]

pub mod inherit;
pub mod protocol;
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-model`
Expected: FAIL to compile with errors like `cannot find type 'Inheritable' in this scope`.

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-model/src/inherit.rs` (above the tests):
```rust
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A setting that either inherits from the parent chain or carries its own value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", content = "value", rename_all = "snake_case")]
pub enum Inheritable<T> {
    // Enum `#[default]` derive adds no `T: Default` bound.
    #[default]
    Inherit,
    Value(T),
}

impl<T> Inheritable<T> {
    pub fn as_value(&self) -> Option<&T> {
        match self {
            Inheritable::Inherit => None,
            Inheritable::Value(v) => Some(v),
        }
    }
}

/// Which credential a node uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", content = "id", rename_all = "snake_case")]
pub enum CredRef {
    #[default]
    Inherit,
    Saved(Uuid),
    Prompt,
    None,
}

/// Where a resolved value came from, so the UI can show "↳ from Prod / Linux".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Own,
    Host,
    Folder(Uuid),
    BuiltIn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved<T> {
    pub value: T,
    pub origin: Origin,
}
```

Prepend to `crates/core-model/src/protocol.rs`:
```rust
use serde::{Deserialize, Serialize};

use crate::inherit::{CredRef, Inheritable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Rdp,
    Ssh,
    Vnc,
    ScreenSharing,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Ssh => 22,
            Protocol::Vnc | Protocol::ScreenSharing => 5900,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    FitWindow,
    MatchDisplay,
    Fixed { width: u32, height: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scaling {
    SmartSizing,
    ActualSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DpiScale {
    Auto,
    Percent(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorDepth {
    Bpp16,
    Bpp24,
    Bpp32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    Local,
    Remote,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VncQuality {
    Low,
    Medium,
    High,
    Lossless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArdAuthMode {
    ArdUser,
    VncPassword,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RdpDisplay {
    pub resolution: Inheritable<Resolution>,
    pub scaling: Inheritable<Scaling>,
    pub dpi_scale: Inheritable<DpiScale>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RdpSettings {
    pub display: RdpDisplay,
    pub color_depth: Inheritable<ColorDepth>,
    pub nla: Inheritable<bool>,
    pub audio: Inheritable<AudioMode>,
    pub clipboard: Inheritable<bool>,
    /// Keyboard layout hint, e.g. "en-US". Built-in default "auto" means use the local layout.
    pub keyboard_layout: Inheritable<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SshSettings {
    pub term_type: Inheritable<String>,
    pub font_family: Inheritable<String>,
    pub font_size: Inheritable<u16>,
    pub theme: Inheritable<String>,
    pub keepalive_secs: Inheritable<u32>,
    /// Command to run after login. Built-in default is empty (none).
    pub initial_command: Inheritable<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VncSettings {
    pub quality: Inheritable<VncQuality>,
    pub view_only: Inheritable<bool>,
    pub clipboard: Inheritable<bool>,
    pub scaling: Inheritable<Scaling>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenSharingSettings {
    pub auth_mode: Inheritable<ArdAuthMode>,
    pub quality: Inheritable<VncQuality>,
    pub clipboard: Inheritable<bool>,
    pub scaling: Inheritable<Scaling>,
}

/// An endpoint's own settings. The variant decides the endpoint's protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum ProtocolSettings {
    Rdp(RdpSettings),
    Ssh(SshSettings),
    Vnc(VncSettings),
    ScreenSharing(ScreenSharingSettings),
}

impl ProtocolSettings {
    pub fn new_default(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Rdp => ProtocolSettings::Rdp(RdpSettings::default()),
            Protocol::Ssh => ProtocolSettings::Ssh(SshSettings::default()),
            Protocol::Vnc => ProtocolSettings::Vnc(VncSettings::default()),
            Protocol::ScreenSharing => {
                ProtocolSettings::ScreenSharing(ScreenSharingSettings::default())
            }
        }
    }

    pub fn protocol(&self) -> Protocol {
        match self {
            ProtocolSettings::Rdp(_) => Protocol::Rdp,
            ProtocolSettings::Ssh(_) => Protocol::Ssh,
            ProtocolSettings::Vnc(_) => Protocol::Vnc,
            ProtocolSettings::ScreenSharing(_) => Protocol::ScreenSharing,
        }
    }
}

/// What a folder sets for one protocol.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolDefaults<S> {
    pub credential: CredRef,
    pub port: Inheritable<u16>,
    pub settings: S,
}

/// Everything a folder can hand down to its descendants.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Defaults {
    /// Generic fallback credential for every protocol.
    pub credential: CredRef,
    pub rdp: ProtocolDefaults<RdpSettings>,
    pub ssh: ProtocolDefaults<SshSettings>,
    pub vnc: ProtocolDefaults<VncSettings>,
    pub screen_sharing: ProtocolDefaults<ScreenSharingSettings>,
}

impl Defaults {
    pub fn credential_for(&self, protocol: Protocol) -> CredRef {
        match protocol {
            Protocol::Rdp => self.rdp.credential,
            Protocol::Ssh => self.ssh.credential,
            Protocol::Vnc => self.vnc.credential,
            Protocol::ScreenSharing => self.screen_sharing.credential,
        }
    }

    pub fn port_for(&self, protocol: Protocol) -> &Inheritable<u16> {
        match protocol {
            Protocol::Rdp => &self.rdp.port,
            Protocol::Ssh => &self.ssh.port,
            Protocol::Vnc => &self.vnc.port,
            Protocol::ScreenSharing => &self.screen_sharing.port,
        }
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-model`
Expected: PASS (8 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-model
git commit -m "feat(model): add inheritance primitives and protocol settings"
```

---

### Task 3: Secrets, credentials and nodes

**Files:**
- Create: `crates/core-model/src/secret.rs`, `crates/core-model/src/credential.rs`, `crates/core-model/src/node.rs`
- Modify: `crates/core-model/src/lib.rs`

**Interfaces:**
- Consumes: `CredRef`, `Inheritable`, `Defaults`, `Protocol`, `ProtocolSettings` (Task 2)
- Produces:
  - `struct SecretText` with `fn new(impl Into<String>) -> Self`, `fn expose(&self) -> &str`. Its `Debug` prints `SecretText(***)`, it zeroizes on drop, and serializes as a plain string.
  - `struct Credential { id: Uuid, name: String, username: String, domain: Option<String>, secret: CredentialSecret }`
  - `enum CredentialSecret { Password { password: SecretText }, SshKey { private_key: SecretText, passphrase: Option<SecretText> } }`
  - `struct Node { id, parent_id: Option<Uuid>, sort_key: String, name, icon: Option<String>, color: Option<String>, notes: String, tags: Vec<String>, deleted_at: Option<i64>, kind: NodeKind }`
  - `Node::new_folder(name, parent_id, sort_key)`, `Node::new_host(name, parent_id, sort_key, address)`, `as_folder`, `as_folder_mut`, `as_host`, `as_host_mut`, `is_folder`
  - `enum NodeKind { Folder(Folder), Host(Host) }`, `struct Folder { defaults: Defaults }`
  - `struct Host { address: String, credential: CredRef, default_endpoint: Option<Uuid>, endpoints: BTreeMap<Uuid, Endpoint> }` with `Host::new(address)`, `add_endpoint(Endpoint) -> Uuid`, `primary_endpoint() -> Option<&Endpoint>`
  - `struct Endpoint { id, label: Option<String>, port: Inheritable<u16>, address_override: Option<String>, credential: CredRef, settings: ProtocolSettings }` with `Endpoint::new(ProtocolSettings)`, `protocol()`
  - `pub const SCHEMA_VERSION: u32 = 1;` in `lib.rs`

- [ ] **Step 1: Write the failing tests**

`crates/core-model/src/secret.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_secret() {
        let s = SecretText::new("hunter2");
        assert_eq!(format!("{s:?}"), "SecretText(***)");
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn serializes_as_plain_string() {
        let s = SecretText::new("pw");
        assert_eq!(serde_json::to_string(&s).unwrap(), r#""pw""#);
        assert_eq!(serde_json::from_str::<SecretText>(r#""pw""#).unwrap(), s);
    }
}
```

`crates/core-model/src/credential.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_debug_hides_secrets() {
        let c = Credential {
            id: Uuid::new_v4(),
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: CredentialSecret::SshKey {
                private_key: SecretText::new("-----BEGIN OPENSSH PRIVATE KEY-----"),
                passphrase: Some(SecretText::new("swordfish")),
            },
        };
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("OPENSSH"));
        assert!(!dbg.contains("swordfish"));
    }

    #[test]
    fn credential_roundtrips() {
        let c = Credential {
            id: Uuid::new_v4(),
            name: "domain-admin".into(),
            username: "admin".into(),
            domain: Some("CORP".into()),
            secret: CredentialSecret::Password { password: SecretText::new("pw") },
        };
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Credential>(&json).unwrap(), c);
    }
}
```

`crates/core-model/src/node.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Protocol;

    #[test]
    fn first_endpoint_becomes_default() {
        let mut host = Host::new("10.99.4.21");
        let ssh = host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        let vnc = host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc)));
        assert_eq!(host.default_endpoint, Some(ssh));
        assert_eq!(host.primary_endpoint().unwrap().id, ssh);
        assert_eq!(host.endpoints[&vnc].protocol(), Protocol::Vnc);
    }

    #[test]
    fn host_node_roundtrips_with_two_endpoints() {
        let mut node = Node::new_host("db01", None, "V", "10.99.4.21");
        let h = node.as_host_mut().unwrap();
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc)));
        let json = serde_json::to_string(&node).unwrap();
        let back: Node = serde_json::from_str(&json).unwrap();
        assert_eq!(back, node);
        assert_eq!(back.as_host().unwrap().endpoints.len(), 2);
    }

    #[test]
    fn folder_accessors() {
        let f = Node::new_folder("Prod", None, "V");
        assert!(f.is_folder());
        assert!(f.as_host().is_none());
        assert_eq!(f.as_folder().unwrap().defaults, Defaults::default());
    }
}
```

Replace `crates/core-model/src/lib.rs` with:
```rust
#![forbid(unsafe_code)]

pub mod credential;
pub mod inherit;
pub mod node;
pub mod protocol;
pub mod secret;

/// Version of the serialized record payloads produced by this crate.
pub const SCHEMA_VERSION: u32 = 1;

pub use credential::{Credential, CredentialSecret};
pub use inherit::{CredRef, Inheritable, Origin, Resolved};
pub use node::{Endpoint, Folder, Host, Node, NodeKind};
pub use protocol::*;
pub use secret::SecretText;
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-model`
Expected: FAIL to compile (`cannot find type 'SecretText'`, `'Credential'`, `'Node'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-model/src/secret.rs`:
```rust
use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// A secret string: zeroized on drop and hidden from `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(transparent)]
pub struct SecretText(String);

impl SecretText {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretText(***)")
    }
}
```

Prepend to `crates/core-model/src/credential.rs`:
```rust
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::secret::SecretText;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub id: Uuid,
    pub name: String,
    pub username: String,
    pub domain: Option<String>,
    pub secret: CredentialSecret,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CredentialSecret {
    Password {
        password: SecretText,
    },
    SshKey {
        private_key: SecretText,
        passphrase: Option<SecretText>,
    },
}
```

Prepend to `crates/core-model/src/node.rs`:
```rust
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::inherit::{CredRef, Inheritable};
use crate::protocol::{Defaults, Protocol, ProtocolSettings};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: Uuid,
    /// `None` = top level of the tree.
    pub parent_id: Option<Uuid>,
    /// Fractional index among siblings (see `sort_key`).
    pub sort_key: String,
    pub name: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub notes: String,
    pub tags: Vec<String>,
    /// Unix milliseconds when moved to Trash.
    pub deleted_at: Option<i64>,
    pub kind: NodeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeKind {
    Folder(Folder),
    Host(Host),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Folder {
    pub defaults: Defaults,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub address: String,
    pub credential: CredRef,
    /// What a double-click opens.
    pub default_endpoint: Option<Uuid>,
    pub endpoints: BTreeMap<Uuid, Endpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub id: Uuid,
    pub label: Option<String>,
    pub port: Inheritable<u16>,
    pub address_override: Option<String>,
    pub credential: CredRef,
    pub settings: ProtocolSettings,
}

impl Node {
    fn new(
        name: impl Into<String>,
        parent_id: Option<Uuid>,
        sort_key: impl Into<String>,
        kind: NodeKind,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            parent_id,
            sort_key: sort_key.into(),
            name: name.into(),
            icon: None,
            color: None,
            notes: String::new(),
            tags: Vec::new(),
            deleted_at: None,
            kind,
        }
    }

    pub fn new_folder(
        name: impl Into<String>,
        parent_id: Option<Uuid>,
        sort_key: impl Into<String>,
    ) -> Self {
        Self::new(name, parent_id, sort_key, NodeKind::Folder(Folder::default()))
    }

    pub fn new_host(
        name: impl Into<String>,
        parent_id: Option<Uuid>,
        sort_key: impl Into<String>,
        address: impl Into<String>,
    ) -> Self {
        Self::new(name, parent_id, sort_key, NodeKind::Host(Host::new(address)))
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, NodeKind::Folder(_))
    }

    pub fn as_folder(&self) -> Option<&Folder> {
        match &self.kind {
            NodeKind::Folder(f) => Some(f),
            NodeKind::Host(_) => None,
        }
    }

    pub fn as_folder_mut(&mut self) -> Option<&mut Folder> {
        match &mut self.kind {
            NodeKind::Folder(f) => Some(f),
            NodeKind::Host(_) => None,
        }
    }

    pub fn as_host(&self) -> Option<&Host> {
        match &self.kind {
            NodeKind::Host(h) => Some(h),
            NodeKind::Folder(_) => None,
        }
    }

    pub fn as_host_mut(&mut self) -> Option<&mut Host> {
        match &mut self.kind {
            NodeKind::Host(h) => Some(h),
            NodeKind::Folder(_) => None,
        }
    }
}

impl Host {
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            credential: CredRef::Inherit,
            default_endpoint: None,
            endpoints: BTreeMap::new(),
        }
    }

    /// Adds an endpoint; the first one added becomes the default.
    pub fn add_endpoint(&mut self, endpoint: Endpoint) -> Uuid {
        let id = endpoint.id;
        self.endpoints.insert(id, endpoint);
        if self.default_endpoint.is_none() {
            self.default_endpoint = Some(id);
        }
        id
    }

    pub fn primary_endpoint(&self) -> Option<&Endpoint> {
        self.default_endpoint.and_then(|id| self.endpoints.get(&id))
    }
}

impl Endpoint {
    pub fn new(settings: ProtocolSettings) -> Self {
        Self {
            id: Uuid::new_v4(),
            label: None,
            port: Inheritable::Inherit,
            address_override: None,
            credential: CredRef::Inherit,
            settings,
        }
    }

    pub fn protocol(&self) -> Protocol {
        self.settings.protocol()
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-model`
Expected: PASS (15 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-model
git commit -m "feat(model): add secrets, credentials, folders, hosts and endpoints"
```

---

### Task 4: Fractional sort keys

**Files:**
- Create: `crates/core-model/src/sort_key.rs`
- Modify: `crates/core-model/src/lib.rs` (add `pub mod sort_key;` and `pub use sort_key::{key_between, SortKeyError};`)

**Interfaces:**
- Produces:
  - `fn key_between(before: Option<&str>, after: Option<&str>) -> Result<String, SortKeyError>`
  - `enum SortKeyError { Invalid(String), OutOfOrder(String, String) }`
- Key rules: base-62 digits `0-9A-Za-z` (ASCII order), non-empty, never ending in `'0'`. Keys compare with plain byte-wise `str` ordering.

- [ ] **Step 1: Write the failing tests**

`crates/core-model/src/sort_key.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_values() {
        assert_eq!(key_between(None, None).unwrap(), "V");
        assert_eq!(key_between(Some("V"), None).unwrap(), "k");
        assert_eq!(key_between(None, Some("V")).unwrap(), "F");
        assert_eq!(key_between(Some("U"), Some("V")).unwrap(), "UV");
        assert_eq!(key_between(None, Some("1")).unwrap(), "0V");
        assert_eq!(key_between(Some("UV"), Some("V")).unwrap(), "Uk");
    }

    #[test]
    fn rejects_invalid_keys() {
        assert!(matches!(key_between(Some("V0"), None), Err(SortKeyError::Invalid(_))));
        assert!(matches!(key_between(Some("a-b"), None), Err(SortKeyError::Invalid(_))));
        assert!(matches!(key_between(Some(""), None), Err(SortKeyError::Invalid(_))));
        assert!(matches!(
            key_between(Some("k"), Some("V")),
            Err(SortKeyError::OutOfOrder(_, _))
        ));
        assert!(matches!(
            key_between(Some("V"), Some("V")),
            Err(SortKeyError::OutOfOrder(_, _))
        ));
    }

    proptest! {
        #[test]
        fn repeated_inserts_stay_strictly_ordered(
            positions in proptest::collection::vec(0usize..1000, 1..200)
        ) {
            let mut keys: Vec<String> = Vec::new();
            for p in positions {
                let i = p % (keys.len() + 1);
                let before = if i == 0 { None } else { Some(keys[i - 1].as_str()) };
                let after = keys.get(i).map(String::as_str);
                let k = key_between(before, after).unwrap();
                keys.insert(i, k);
            }
            for w in keys.windows(2) {
                prop_assert!(w[0] < w[1], "{:?} !< {:?}", w[0], w[1]);
            }
            for k in &keys {
                prop_assert!(!k.ends_with('0'));
            }
        }
    }
}
```

Add `pub mod sort_key;` and `pub use sort_key::{key_between, SortKeyError};` to `lib.rs`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-model sort_key`
Expected: FAIL to compile (`cannot find function 'key_between'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-model/src/sort_key.rs`:
```rust
//! Fractional indexing: generate a key that sorts between two neighbours,
//! so moving a node only rewrites that node.

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SortKeyError {
    #[error("invalid sort key {0:?}")]
    Invalid(String),
    #[error("sort keys out of order: {0:?} must be < {1:?}")]
    OutOfOrder(String, String),
}

/// Returns a key strictly between `before` and `after`.
/// `None` means "start of list" / "end of list".
pub fn key_between(before: Option<&str>, after: Option<&str>) -> Result<String, SortKeyError> {
    if let Some(b) = before {
        validate(b)?;
    }
    if let Some(a) = after {
        validate(a)?;
    }
    if let (Some(b), Some(a)) = (before, after) {
        if b >= a {
            return Err(SortKeyError::OutOfOrder(b.to_owned(), a.to_owned()));
        }
    }
    Ok(midpoint(
        before.unwrap_or("").as_bytes(),
        after.map(str::as_bytes),
    ))
}

fn digit_value(c: u8) -> Option<usize> {
    DIGITS.iter().position(|&d| d == c)
}

fn validate(key: &str) -> Result<(), SortKeyError> {
    let ok = !key.is_empty()
        && !key.ends_with('0')
        && key.bytes().all(|c| digit_value(c).is_some());
    if ok {
        Ok(())
    } else {
        Err(SortKeyError::Invalid(key.to_owned()))
    }
}

/// `a` < `b` as base-62 fractions; `a` may be empty (= 0); `b == None` means 1.
fn midpoint(a: &[u8], b: Option<&[u8]>) -> String {
    let empty: &[u8] = &[];
    if let Some(b) = b {
        // Shared prefix (a padded with '0') carries over unchanged.
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(b'0') == b[n] {
            n += 1;
        }
        if n > 0 {
            let rest_a = if n < a.len() { &a[n..] } else { empty };
            let mut out = std::str::from_utf8(&b[..n])
                .expect("validated ascii")
                .to_owned();
            out.push_str(&midpoint(rest_a, Some(&b[n..])));
            return out;
        }
    }
    let da = a.first().map_or(0, |&c| digit_value(c).expect("validated digit"));
    let db = b.map_or(DIGITS.len(), |b| digit_value(b[0]).expect("validated digit"));
    if db - da > 1 {
        return (DIGITS[(da + db) / 2] as char).to_string();
    }
    match b {
        // b's first digit alone sorts between a and b.
        Some(b) if b.len() > 1 => (b[0] as char).to_string(),
        _ => {
            let rest_a = if a.len() > 1 { &a[1..] } else { empty };
            let mut out = (DIGITS[da] as char).to_string();
            out.push_str(&midpoint(rest_a, None));
            out
        }
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-model sort_key`
Expected: PASS (3 tests, including the property test).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-model
git commit -m "feat(model): add fractional sort keys"
```

---

### Task 5: Tree structure rules

**Files:**
- Create: `crates/core-model/src/tree.rs`
- Modify: `crates/core-model/src/lib.rs` (add `pub mod tree;` and `pub use tree::{Tree, TreeError};`)

**Interfaces:**
- Consumes: `Node` (Task 3)
- Produces:
  - `struct Tree` (Debug, Default, Clone) with `new()`, `upsert(Node)`, `get(Uuid) -> Option<&Node>`, `get_mut(Uuid) -> Option<&mut Node>`, `remove(Uuid) -> Option<Node>`, `len()`, `is_empty()`, `iter() -> impl Iterator<Item=&Node>`
  - `children(Option<Uuid>) -> Vec<&Node>`: not deleted, sorted by `(sort_key, id)`
  - `orphans() -> Vec<&Node>`: not deleted, parent set but missing, sorted by name (shown under "Unfiled")
  - `ancestors(Uuid) -> Vec<&Node>`: nearest first; stops at a missing parent or a loop
  - `move_node(id, new_parent: Option<Uuid>, sort_key: String) -> Result<(), TreeError>`
  - `enum TreeError { NotFound(Uuid), NotAHost(Uuid), EndpointNotFound(Uuid), ParentNotFolder(Uuid), WouldCycle { node: Uuid, new_parent: Uuid } }`

- [ ] **Step 1: Write the failing tests**

`crates/core-model/src/tree.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, parent: Option<Uuid>, key: &str) -> Node {
        Node::new_folder(name, parent, key)
    }

    #[test]
    fn children_are_sorted_and_skip_trash() {
        let mut t = Tree::new();
        let b = folder("b", None, "k");
        let a = folder("a", None, "F");
        let mut gone = folder("gone", None, "V");
        gone.deleted_at = Some(1);
        let (a_id, b_id) = (a.id, b.id);
        t.upsert(b);
        t.upsert(a);
        t.upsert(gone);
        let ids: Vec<Uuid> = t.children(None).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![a_id, b_id]);
    }

    #[test]
    fn orphans_are_listed() {
        let mut t = Tree::new();
        let lost = Node::new_host("lost", Some(Uuid::new_v4()), "V", "10.0.0.1");
        let lost_id = lost.id;
        t.upsert(lost);
        t.upsert(folder("root", None, "V"));
        let ids: Vec<Uuid> = t.orphans().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![lost_id]);
    }

    #[test]
    fn ancestors_nearest_first() {
        let mut t = Tree::new();
        let prod = folder("Prod", None, "V");
        let linux = folder("Linux", Some(prod.id), "V");
        let db01 = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let (prod_id, linux_id, db_id) = (prod.id, linux.id, db01.id);
        t.upsert(prod);
        t.upsert(linux);
        t.upsert(db01);
        let ids: Vec<Uuid> = t.ancestors(db_id).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![linux_id, prod_id]);
    }

    #[test]
    fn ancestors_stop_at_a_loop() {
        let mut t = Tree::new();
        let mut a = folder("a", None, "V");
        let mut b = folder("b", None, "k");
        a.parent_id = Some(b.id);
        b.parent_id = Some(a.id);
        let (a_id, b_id) = (a.id, b.id);
        t.upsert(a);
        t.upsert(b);
        let ids: Vec<Uuid> = t.ancestors(a_id).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![b_id]);
    }

    #[test]
    fn move_rejects_cycles_and_non_folder_parents() {
        let mut t = Tree::new();
        let prod = folder("Prod", None, "V");
        let linux = folder("Linux", Some(prod.id), "V");
        let host = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let (prod_id, linux_id, host_id) = (prod.id, linux.id, host.id);
        t.upsert(prod);
        t.upsert(linux);
        t.upsert(host);

        assert_eq!(
            t.move_node(prod_id, Some(linux_id), "V".into()),
            Err(TreeError::WouldCycle { node: prod_id, new_parent: linux_id })
        );
        assert_eq!(
            t.move_node(prod_id, Some(prod_id), "V".into()),
            Err(TreeError::WouldCycle { node: prod_id, new_parent: prod_id })
        );
        assert_eq!(
            t.move_node(linux_id, Some(host_id), "V".into()),
            Err(TreeError::ParentNotFolder(host_id))
        );

        t.move_node(host_id, None, "k".into()).unwrap();
        let moved = t.get(host_id).unwrap();
        assert_eq!(moved.parent_id, None);
        assert_eq!(moved.sort_key, "k");
    }
}
```

Add to `lib.rs`: `pub mod tree;` and `pub use tree::{Tree, TreeError};`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-model tree`
Expected: FAIL to compile (`cannot find type 'Tree'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-model/src/tree.rs`:
```rust
use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::node::Node;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    #[error("node {0} not found")]
    NotFound(Uuid),
    #[error("node {0} is not a host")]
    NotAHost(Uuid),
    #[error("endpoint {0} not found")]
    EndpointNotFound(Uuid),
    #[error("parent {0} is not a folder")]
    ParentNotFolder(Uuid),
    #[error("moving {node} under {new_parent} would create a cycle")]
    WouldCycle { node: Uuid, new_parent: Uuid },
}

/// In-memory view of all decrypted nodes.
#[derive(Debug, Default, Clone)]
pub struct Tree {
    nodes: HashMap<Uuid, Node>,
}

impl Tree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&mut self, node: Node) {
        self.nodes.insert(node.id, node);
    }

    pub fn get(&self, id: Uuid) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    pub fn remove(&mut self, id: Uuid) -> Option<Node> {
        self.nodes.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// Live children of `parent` (`None` = root), in display order.
    pub fn children(&self, parent: Option<Uuid>) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.parent_id == parent && n.deleted_at.is_none())
            .collect();
        out.sort_by(|a, b| a.sort_key.cmp(&b.sort_key).then(a.id.cmp(&b.id)));
        out
    }

    /// Live nodes whose parent has not arrived (yet); shown under "Unfiled".
    pub fn orphans(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.deleted_at.is_none())
            .filter(|n| n.parent_id.is_some_and(|p| !self.nodes.contains_key(&p)))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }

    /// Parents of `id`, nearest first. Stops at a missing parent or a loop.
    pub fn ancestors(&self, id: Uuid) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([id]);
        let mut current = self.nodes.get(&id).and_then(|n| n.parent_id);
        while let Some(pid) = current {
            if !seen.insert(pid) {
                break;
            }
            let Some(parent) = self.nodes.get(&pid) else {
                break;
            };
            out.push(parent);
            current = parent.parent_id;
        }
        out
    }

    pub fn move_node(
        &mut self,
        id: Uuid,
        new_parent: Option<Uuid>,
        sort_key: String,
    ) -> Result<(), TreeError> {
        if !self.nodes.contains_key(&id) {
            return Err(TreeError::NotFound(id));
        }
        if let Some(p) = new_parent {
            let parent = self.nodes.get(&p).ok_or(TreeError::NotFound(p))?;
            if !parent.is_folder() {
                return Err(TreeError::ParentNotFolder(p));
            }
            if p == id || self.ancestors(p).iter().any(|a| a.id == id) {
                return Err(TreeError::WouldCycle { node: id, new_parent: p });
            }
        }
        let node = self.nodes.get_mut(&id).expect("checked above");
        node.parent_id = new_parent;
        node.sort_key = sort_key;
        Ok(())
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-model tree`
Expected: PASS (5 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-model
git commit -m "feat(model): add tree with ordering, orphans and cycle-safe moves"
```

---

### Task 6: Inheritance resolution

**Files:**
- Create: `crates/core-model/src/resolve.rs`
- Modify: `crates/core-model/src/lib.rs` (add `pub mod resolve;` and `pub use resolve::*;`)

**Interfaces:**
- Consumes: `Tree`, `TreeError` (Task 5); `Node`, `Host`, `Endpoint` (Task 3); settings, `Defaults` (Task 2); `Origin`, `Resolved` (Task 2)
- Produces:
  - `impl Tree { pub fn resolve(&self, host_id: Uuid, endpoint_id: Uuid) -> Result<EffectiveConnection, TreeError> }`
  - `struct EffectiveConnection { host_id, endpoint_id, protocol: Protocol, address: Resolved<String>, port: Resolved<u16>, credential: Resolved<CredRef>, settings: EffectiveSettings }`. `credential.value` is never `Inherit`.
  - `enum EffectiveSettings { Rdp(EffectiveRdp), Ssh(EffectiveSsh), Vnc(EffectiveVnc), ScreenSharing(EffectiveScreenSharing) }`
  - `EffectiveRdp { resolution, scaling, dpi_scale, color_depth, nla, audio, clipboard, keyboard_layout }`, `EffectiveSsh { term_type, font_family, font_size, theme, keepalive_secs, initial_command }`, `EffectiveVnc { quality, view_only, clipboard, scaling }`, `EffectiveScreenSharing { auth_mode, quality, clipboard, scaling }`. Every field is a `Resolved<T>`.
- Built-in defaults:
  - **RDP:** `FitWindow`, `SmartSizing`, `DpiScale::Auto`, `Bpp32`, nla `true`, `AudioMode::Local`, clipboard `true`, keyboard_layout `"auto"`
  - **SSH:** `"xterm-256color"`, `"SF Mono"`, 13, `"default"`, 30, `""`
  - **VNC:** `High`, view_only `false`, clipboard `true`, `SmartSizing`
  - **Screen Sharing:** `ArdUser`, `High`, clipboard `true`, `SmartSizing`

- [ ] **Step 1: Write the failing tests**

`crates/core-model/src/resolve.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{Endpoint, Node};
    use crate::protocol::{ProtocolSettings, Resolution};

    struct Fx {
        tree: Tree,
        prod: Uuid,
        linux: Uuid,
        db01: Uuid,
        db01_ssh: Uuid,
        db01_vnc: Uuid,
        web02: Uuid,
        web02_rdp: Uuid,
        domain_admin: Uuid,
        root_key: Uuid,
        vnc_pw: Uuid,
        web_local: Uuid,
    }

    /// Prod (domain-admin) / Linux (root-key) / db01 {SSH inherit, VNC vnc-pw}
    /// Prod / web02 (host: web-local) {RDP inherit}
    fn fixture() -> Fx {
        let (domain_admin, root_key, vnc_pw, web_local) =
            (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

        let mut prod = Node::new_folder("Prod", None, "V");
        prod.as_folder_mut().unwrap().defaults.credential = CredRef::Saved(domain_admin);
        let mut linux = Node::new_folder("Linux", Some(prod.id), "V");
        linux.as_folder_mut().unwrap().defaults.credential = CredRef::Saved(root_key);

        let mut db01 = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let h = db01.as_host_mut().unwrap();
        let db01_ssh = h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        let mut vnc = Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc));
        vnc.credential = CredRef::Saved(vnc_pw);
        let db01_vnc = h.add_endpoint(vnc);

        let mut web02 = Node::new_host("web02", Some(prod.id), "k", "10.99.1.12");
        let h = web02.as_host_mut().unwrap();
        h.credential = CredRef::Saved(web_local);
        let web02_rdp = h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));

        let fx_ids = (prod.id, linux.id, db01.id, web02.id);
        let mut tree = Tree::new();
        tree.upsert(prod);
        tree.upsert(linux);
        tree.upsert(db01);
        tree.upsert(web02);
        Fx {
            tree,
            prod: fx_ids.0,
            linux: fx_ids.1,
            db01: fx_ids.2,
            db01_ssh,
            db01_vnc,
            web02: fx_ids.3,
            web02_rdp,
            domain_admin,
            root_key,
            vnc_pw,
            web_local,
        }
    }

    fn rdp(e: &EffectiveConnection) -> &EffectiveRdp {
        let EffectiveSettings::Rdp(r) = &e.settings else { panic!("not rdp") };
        r
    }

    #[test]
    fn credential_inherits_from_nearest_folder() {
        let fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(
            e.credential,
            Resolved { value: CredRef::Saved(fx.root_key), origin: Origin::Folder(fx.linux) }
        );
    }

    #[test]
    fn endpoint_credential_overrides_everything() {
        let fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap();
        assert_eq!(e.credential, Resolved { value: CredRef::Saved(fx.vnc_pw), origin: Origin::Own });
    }

    #[test]
    fn host_credential_overrides_folders() {
        let fx = fixture();
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(e.credential, Resolved { value: CredRef::Saved(fx.web_local), origin: Origin::Host });
    }

    #[test]
    fn per_protocol_folder_credential_beats_generic() {
        let mut fx = fixture();
        let rdp_admin = Uuid::new_v4();
        fx.tree.get_mut(fx.web02).unwrap().as_host_mut().unwrap().credential = CredRef::Inherit;
        fx.tree.get_mut(fx.prod).unwrap().as_folder_mut().unwrap().defaults.rdp.credential =
            CredRef::Saved(rdp_admin);
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            e.credential,
            Resolved { value: CredRef::Saved(rdp_admin), origin: Origin::Folder(fx.prod) }
        );
    }

    #[test]
    fn generic_folder_credential_applies_without_protocol_credential() {
        let mut fx = fixture();
        fx.tree.get_mut(fx.web02).unwrap().as_host_mut().unwrap().credential = CredRef::Inherit;
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            e.credential,
            Resolved { value: CredRef::Saved(fx.domain_admin), origin: Origin::Folder(fx.prod) }
        );
    }

    #[test]
    fn prompt_on_endpoint_stops_the_walk() {
        let mut fx = fixture();
        let host = fx.tree.get_mut(fx.db01).unwrap().as_host_mut().unwrap();
        host.endpoints.get_mut(&fx.db01_ssh).unwrap().credential = CredRef::Prompt;
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(e.credential, Resolved { value: CredRef::Prompt, origin: Origin::Own });
    }

    #[test]
    fn falls_back_to_prompt_when_nothing_is_set() {
        let mut tree = Tree::new();
        let mut host = Node::new_host("lone", None, "V", "10.9.9.9");
        let ep = host
            .as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        let id = host.id;
        tree.upsert(host);
        let e = tree.resolve(id, ep).unwrap();
        assert_eq!(e.credential, Resolved { value: CredRef::Prompt, origin: Origin::BuiltIn });
        assert_eq!(e.port, Resolved { value: 22, origin: Origin::BuiltIn });
    }

    #[test]
    fn settings_inherit_from_folder_with_origin() {
        let mut fx = fixture();
        fx.tree.get_mut(fx.prod).unwrap().as_folder_mut().unwrap().defaults.rdp.settings.display.resolution =
            Inheritable::Value(Resolution::Fixed { width: 1920, height: 1080 });
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            rdp(&e).resolution,
            Resolved { value: Resolution::Fixed { width: 1920, height: 1080 }, origin: Origin::Folder(fx.prod) }
        );
        assert_eq!(rdp(&e).scaling, Resolved { value: Scaling::SmartSizing, origin: Origin::BuiltIn });
    }

    #[test]
    fn endpoint_setting_overrides_folder() {
        let mut fx = fixture();
        fx.tree.get_mut(fx.prod).unwrap().as_folder_mut().unwrap().defaults.rdp.settings.display.resolution =
            Inheritable::Value(Resolution::Fixed { width: 1920, height: 1080 });
        let host = fx.tree.get_mut(fx.web02).unwrap().as_host_mut().unwrap();
        let ProtocolSettings::Rdp(s) = &mut host.endpoints.get_mut(&fx.web02_rdp).unwrap().settings else {
            panic!("not rdp")
        };
        s.display.resolution = Inheritable::Value(Resolution::FitWindow);
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(rdp(&e).resolution, Resolved { value: Resolution::FitWindow, origin: Origin::Own });
    }

    #[test]
    fn port_resolution() {
        let mut fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(e.port, Resolved { value: 22, origin: Origin::BuiltIn });

        fx.tree.get_mut(fx.linux).unwrap().as_folder_mut().unwrap().defaults.ssh.port = Inheritable::Value(2222);
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(e.port, Resolved { value: 2222, origin: Origin::Folder(fx.linux) });

        let host = fx.tree.get_mut(fx.db01).unwrap().as_host_mut().unwrap();
        host.endpoints.get_mut(&fx.db01_ssh).unwrap().port = Inheritable::Value(2200);
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(e.port, Resolved { value: 2200, origin: Origin::Own });
    }

    #[test]
    fn address_resolution() {
        let mut fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap();
        assert_eq!(e.address, Resolved { value: "10.99.4.21".to_string(), origin: Origin::Host });

        let host = fx.tree.get_mut(fx.db01).unwrap().as_host_mut().unwrap();
        host.endpoints.get_mut(&fx.db01_vnc).unwrap().address_override = Some("10.99.9.21".into());
        let e = fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap();
        assert_eq!(e.address, Resolved { value: "10.99.9.21".to_string(), origin: Origin::Own });
    }

    #[test]
    fn resolve_errors() {
        let fx = fixture();
        let missing = Uuid::new_v4();
        assert_eq!(fx.tree.resolve(missing, fx.db01_ssh).unwrap_err(), TreeError::NotFound(missing));
        assert_eq!(fx.tree.resolve(fx.prod, fx.db01_ssh).unwrap_err(), TreeError::NotAHost(fx.prod));
        assert_eq!(fx.tree.resolve(fx.db01, missing).unwrap_err(), TreeError::EndpointNotFound(missing));
    }
}
```

Add to `lib.rs`: `pub mod resolve;` and `pub use resolve::*;`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-model resolve`
Expected: FAIL to compile (`no method named 'resolve' found for struct 'Tree'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-model/src/resolve.rs`:
```rust
use uuid::Uuid;

use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
use crate::node::{Endpoint, Host};
use crate::protocol::{
    ArdAuthMode, AudioMode, ColorDepth, Defaults, DpiScale, Protocol, ProtocolSettings,
    RdpSettings, Resolution, Scaling, ScreenSharingSettings, SshSettings, VncQuality,
    VncSettings,
};
use crate::tree::{Tree, TreeError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveConnection {
    pub host_id: Uuid,
    pub endpoint_id: Uuid,
    pub protocol: Protocol,
    pub address: Resolved<String>,
    pub port: Resolved<u16>,
    /// Never `CredRef::Inherit`.
    pub credential: Resolved<CredRef>,
    pub settings: EffectiveSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveSettings {
    Rdp(EffectiveRdp),
    Ssh(EffectiveSsh),
    Vnc(EffectiveVnc),
    ScreenSharing(EffectiveScreenSharing),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveRdp {
    pub resolution: Resolved<Resolution>,
    pub scaling: Resolved<Scaling>,
    pub dpi_scale: Resolved<DpiScale>,
    pub color_depth: Resolved<ColorDepth>,
    pub nla: Resolved<bool>,
    pub audio: Resolved<AudioMode>,
    pub clipboard: Resolved<bool>,
    pub keyboard_layout: Resolved<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSsh {
    pub term_type: Resolved<String>,
    pub font_family: Resolved<String>,
    pub font_size: Resolved<u16>,
    pub theme: Resolved<String>,
    pub keepalive_secs: Resolved<u32>,
    pub initial_command: Resolved<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveVnc {
    pub quality: Resolved<VncQuality>,
    pub view_only: Resolved<bool>,
    pub clipboard: Resolved<bool>,
    pub scaling: Resolved<Scaling>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveScreenSharing {
    pub auth_mode: Resolved<ArdAuthMode>,
    pub quality: Resolved<VncQuality>,
    pub clipboard: Resolved<bool>,
    pub scaling: Resolved<Scaling>,
}

/// First layer with a `Value` wins; otherwise the built-in default.
fn first_set<'a, T: Clone + 'a>(
    layers: impl IntoIterator<Item = (Origin, &'a Inheritable<T>)>,
    builtin: T,
) -> Resolved<T> {
    for (origin, v) in layers {
        if let Inheritable::Value(v) = v {
            return Resolved { value: v.clone(), origin };
        }
    }
    Resolved { value: builtin, origin: Origin::BuiltIn }
}

impl Tree {
    /// Effective configuration for one endpoint of a host.
    pub fn resolve(&self, host_id: Uuid, endpoint_id: Uuid) -> Result<EffectiveConnection, TreeError> {
        let node = self.get(host_id).ok_or(TreeError::NotFound(host_id))?;
        let host = node.as_host().ok_or(TreeError::NotAHost(host_id))?;
        let ep = host
            .endpoints
            .get(&endpoint_id)
            .ok_or(TreeError::EndpointNotFound(endpoint_id))?;
        let protocol = ep.protocol();

        let folders: Vec<(Origin, &Defaults)> = self
            .ancestors(host_id)
            .into_iter()
            .filter_map(|n| n.as_folder().map(|f| (Origin::Folder(n.id), &f.defaults)))
            .collect();

        let address = match &ep.address_override {
            Some(a) => Resolved { value: a.clone(), origin: Origin::Own },
            None => Resolved { value: host.address.clone(), origin: Origin::Host },
        };
        let port = first_set(
            std::iter::once((Origin::Own, &ep.port))
                .chain(folders.iter().map(|(o, d)| (*o, d.port_for(protocol)))),
            protocol.default_port(),
        );
        let credential = resolve_credential(ep, host, &folders, protocol);
        let settings = match &ep.settings {
            ProtocolSettings::Rdp(s) => EffectiveSettings::Rdp(resolve_rdp(s, &folders)),
            ProtocolSettings::Ssh(s) => EffectiveSettings::Ssh(resolve_ssh(s, &folders)),
            ProtocolSettings::Vnc(s) => EffectiveSettings::Vnc(resolve_vnc(s, &folders)),
            ProtocolSettings::ScreenSharing(s) => {
                EffectiveSettings::ScreenSharing(resolve_screen_sharing(s, &folders))
            }
        };

        Ok(EffectiveConnection {
            host_id,
            endpoint_id,
            protocol,
            address,
            port,
            credential,
            settings,
        })
    }
}

fn resolve_credential(
    ep: &Endpoint,
    host: &Host,
    folders: &[(Origin, &Defaults)],
    protocol: Protocol,
) -> Resolved<CredRef> {
    if ep.credential != CredRef::Inherit {
        return Resolved { value: ep.credential, origin: Origin::Own };
    }
    if host.credential != CredRef::Inherit {
        return Resolved { value: host.credential, origin: Origin::Host };
    }
    for (origin, defaults) in folders {
        for c in [defaults.credential_for(protocol), defaults.credential] {
            if c != CredRef::Inherit {
                return Resolved { value: c, origin: *origin };
            }
        }
    }
    Resolved { value: CredRef::Prompt, origin: Origin::BuiltIn }
}

fn resolve_rdp(own: &RdpSettings, folders: &[(Origin, &Defaults)]) -> EffectiveRdp {
    let layers: Vec<(Origin, &RdpSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.rdp.settings)))
        .collect();
    EffectiveRdp {
        resolution: first_set(layers.iter().map(|(o, s)| (*o, &s.display.resolution)), Resolution::FitWindow),
        scaling: first_set(layers.iter().map(|(o, s)| (*o, &s.display.scaling)), Scaling::SmartSizing),
        dpi_scale: first_set(layers.iter().map(|(o, s)| (*o, &s.display.dpi_scale)), DpiScale::Auto),
        color_depth: first_set(layers.iter().map(|(o, s)| (*o, &s.color_depth)), ColorDepth::Bpp32),
        nla: first_set(layers.iter().map(|(o, s)| (*o, &s.nla)), true),
        audio: first_set(layers.iter().map(|(o, s)| (*o, &s.audio)), AudioMode::Local),
        clipboard: first_set(layers.iter().map(|(o, s)| (*o, &s.clipboard)), true),
        keyboard_layout: first_set(layers.iter().map(|(o, s)| (*o, &s.keyboard_layout)), "auto".to_string()),
    }
}

fn resolve_ssh(own: &SshSettings, folders: &[(Origin, &Defaults)]) -> EffectiveSsh {
    let layers: Vec<(Origin, &SshSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.ssh.settings)))
        .collect();
    EffectiveSsh {
        term_type: first_set(layers.iter().map(|(o, s)| (*o, &s.term_type)), "xterm-256color".to_string()),
        font_family: first_set(layers.iter().map(|(o, s)| (*o, &s.font_family)), "SF Mono".to_string()),
        font_size: first_set(layers.iter().map(|(o, s)| (*o, &s.font_size)), 13),
        theme: first_set(layers.iter().map(|(o, s)| (*o, &s.theme)), "default".to_string()),
        keepalive_secs: first_set(layers.iter().map(|(o, s)| (*o, &s.keepalive_secs)), 30),
        initial_command: first_set(layers.iter().map(|(o, s)| (*o, &s.initial_command)), String::new()),
    }
}

fn resolve_vnc(own: &VncSettings, folders: &[(Origin, &Defaults)]) -> EffectiveVnc {
    let layers: Vec<(Origin, &VncSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.vnc.settings)))
        .collect();
    EffectiveVnc {
        quality: first_set(layers.iter().map(|(o, s)| (*o, &s.quality)), VncQuality::High),
        view_only: first_set(layers.iter().map(|(o, s)| (*o, &s.view_only)), false),
        clipboard: first_set(layers.iter().map(|(o, s)| (*o, &s.clipboard)), true),
        scaling: first_set(layers.iter().map(|(o, s)| (*o, &s.scaling)), Scaling::SmartSizing),
    }
}

fn resolve_screen_sharing(
    own: &ScreenSharingSettings,
    folders: &[(Origin, &Defaults)],
) -> EffectiveScreenSharing {
    let layers: Vec<(Origin, &ScreenSharingSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.screen_sharing.settings)))
        .collect();
    EffectiveScreenSharing {
        auth_mode: first_set(layers.iter().map(|(o, s)| (*o, &s.auth_mode)), ArdAuthMode::ArdUser),
        quality: first_set(layers.iter().map(|(o, s)| (*o, &s.quality)), VncQuality::High),
        clipboard: first_set(layers.iter().map(|(o, s)| (*o, &s.clipboard)), true),
        scaling: first_set(layers.iter().map(|(o, s)| (*o, &s.scaling)), Scaling::SmartSizing),
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-model`
Expected: PASS (all model tests, including 12 resolve tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-model
git commit -m "feat(model): resolve effective connection settings with origins"
```

---

### Task 7: Vault key and record envelope

**Files:**
- Create: `crates/core-vault/src/error.rs`, `crates/core-vault/src/key.rs`, `crates/core-vault/src/envelope.rs`
- Modify: `crates/core-vault/src/lib.rs`

**Interfaces:**
- Produces:
  - `enum VaultError { Encrypt, Decrypt, UnsupportedVersion(u8), WrongKeyId { found: u32, expected: u32 }, Malformed, BadSecret, BadRecoveryKeyFormat, Kdf(String) }`
  - `struct VaultKey` with `generate()`, `from_bytes([u8; 32])`, `as_bytes() -> &[u8; 32]`. `Debug` prints `VaultKey(***)`; zeroizes on drop.
  - `struct Envelope { version: u8, key_id: u32, nonce: [u8; 24], ciphertext: Vec<u8> }` with `to_bytes() -> Vec<u8>` and `from_bytes(&[u8]) -> Result<Envelope, VaultError>`. Wire layout: `version(1) ‖ key_id(4, BE) ‖ nonce(24) ‖ ciphertext+tag`.
  - `struct RecordAad<'a> { record_id: Uuid, record_type: &'a str, schema_version: u32 }`
  - `fn seal(&VaultKey, key_id: u32, &RecordAad, plaintext: &[u8]) -> Result<Envelope, VaultError>`
  - `fn open(&VaultKey, expected_key_id: u32, &RecordAad, &Envelope) -> Result<Zeroizing<Vec<u8>>, VaultError>`
  - `pub const ENVELOPE_VERSION: u8 = 1;`

- [ ] **Step 1: Write the failing tests**

`crates/core-vault/src/envelope.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn aad(id: Uuid) -> RecordAad<'static> {
        RecordAad { record_id: id, record_type: "node", schema_version: 1 }
    }

    #[test]
    fn seal_open_roundtrip() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let env = seal(&k, 1, &aad(id), b"hello").unwrap();
        assert_eq!(open(&k, 1, &aad(id), &env).unwrap().as_slice(), b"hello");
    }

    #[test]
    fn nonces_are_unique() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let a = seal(&k, 1, &aad(id), b"x").unwrap();
        let b = seal(&k, 1, &aad(id), b"x").unwrap();
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(a.ciphertext, b.ciphertext);
    }

    #[test]
    fn tampering_is_detected() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let env = seal(&k, 1, &aad(id), b"hello").unwrap();

        let mut flipped = env.clone();
        flipped.ciphertext[0] ^= 0x01;
        assert_eq!(open(&k, 1, &aad(id), &flipped).unwrap_err(), VaultError::Decrypt);

        // Same ciphertext presented as a different record.
        assert_eq!(open(&k, 1, &aad(Uuid::new_v4()), &env).unwrap_err(), VaultError::Decrypt);
        let other_type = RecordAad { record_type: "credential", ..aad(id) };
        assert_eq!(open(&k, 1, &other_type, &env).unwrap_err(), VaultError::Decrypt);
        let other_schema = RecordAad { schema_version: 2, ..aad(id) };
        assert_eq!(open(&k, 1, &other_schema, &env).unwrap_err(), VaultError::Decrypt);

        // Wrong key.
        assert_eq!(open(&VaultKey::generate(), 1, &aad(id), &env).unwrap_err(), VaultError::Decrypt);
    }

    #[test]
    fn key_id_and_version_are_checked() {
        let k = VaultKey::generate();
        let id = Uuid::new_v4();
        let env = seal(&k, 1, &aad(id), b"hello").unwrap();
        assert_eq!(
            open(&k, 2, &aad(id), &env).unwrap_err(),
            VaultError::WrongKeyId { found: 1, expected: 2 }
        );
        let mut v = env.clone();
        v.version = 9;
        assert_eq!(open(&k, 1, &aad(id), &v).unwrap_err(), VaultError::UnsupportedVersion(9));
    }

    #[test]
    fn bytes_roundtrip_and_reject_short_input() {
        let k = VaultKey::generate();
        let env = seal(&k, 7, &aad(Uuid::new_v4()), b"payload").unwrap();
        let bytes = env.to_bytes();
        assert_eq!(bytes[0], ENVELOPE_VERSION);
        assert_eq!(Envelope::from_bytes(&bytes).unwrap(), env);
        assert_eq!(Envelope::from_bytes(&bytes[..20]).unwrap_err(), VaultError::Malformed);
    }

    #[test]
    fn key_debug_is_redacted() {
        assert_eq!(format!("{:?}", VaultKey::generate()), "VaultKey(***)");
    }
}
```

`crates/core-vault/src/lib.rs`:
```rust
#![forbid(unsafe_code)]

mod envelope;
mod error;
mod key;

pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
pub use error::VaultError;
pub use key::VaultKey;
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-vault`
Expected: FAIL to compile (`file not found for module 'error'` or `cannot find function 'seal'`).

- [ ] **Step 3: Write the implementation**

`crates/core-vault/src/error.rs`:
```rust
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("encryption failed")]
    Encrypt,
    #[error("decryption failed (wrong key or tampered data)")]
    Decrypt,
    #[error("unsupported envelope version {0}")]
    UnsupportedVersion(u8),
    #[error("envelope uses key {found}, expected {expected}")]
    WrongKeyId { found: u32, expected: u32 },
    #[error("malformed data")]
    Malformed,
    #[error("wrong passphrase or recovery key")]
    BadSecret,
    #[error("invalid recovery key format")]
    BadRecoveryKeyFormat,
    #[error("key derivation failed: {0}")]
    Kdf(String),
}
```

`crates/core-vault/src/key.rs`:
```rust
use std::fmt;

use rand::rngs::OsRng;
use rand::RngCore;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// 256-bit key that encrypts every record. Lives in memory only while unlocked.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct VaultKey([u8; 32]);

impl VaultKey {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    /// For key material handed over from the platform Keychain.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VaultKey(***)")
    }
}
```

Prepend to `crates/core-vault/src/envelope.rs`:
```rust
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{VaultError, VaultKey};

pub const ENVELOPE_VERSION: u8 = 1;
const HEADER_LEN: usize = 1 + 4 + 24;
const TAG_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub version: u8,
    pub key_id: u32,
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
}

/// Identity of the record an envelope belongs to; bound into the AEAD.
#[derive(Debug, Clone, Copy)]
pub struct RecordAad<'a> {
    pub record_id: Uuid,
    pub record_type: &'a str,
    pub schema_version: u32,
}

fn aad_bytes(version: u8, key_id: u32, aad: &RecordAad<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 + 16 + 2 + aad.record_type.len() + 4);
    out.push(version);
    out.extend_from_slice(&key_id.to_be_bytes());
    out.extend_from_slice(aad.record_id.as_bytes());
    out.extend_from_slice(&(aad.record_type.len() as u16).to_be_bytes());
    out.extend_from_slice(aad.record_type.as_bytes());
    out.extend_from_slice(&aad.schema_version.to_be_bytes());
    out
}

fn cipher(key: &VaultKey) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(Key::from_slice(key.as_bytes()))
}

pub fn seal(
    key: &VaultKey,
    key_id: u32,
    aad: &RecordAad<'_>,
    plaintext: &[u8],
) -> Result<Envelope, VaultError> {
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ad = aad_bytes(ENVELOPE_VERSION, key_id, aad);
    let ciphertext = cipher(key)
        .encrypt(&nonce, Payload { msg: plaintext, aad: &ad })
        .map_err(|_| VaultError::Encrypt)?;
    let mut nonce_bytes = [0u8; 24];
    nonce_bytes.copy_from_slice(nonce.as_slice());
    Ok(Envelope { version: ENVELOPE_VERSION, key_id, nonce: nonce_bytes, ciphertext })
}

pub fn open(
    key: &VaultKey,
    expected_key_id: u32,
    aad: &RecordAad<'_>,
    env: &Envelope,
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if env.version != ENVELOPE_VERSION {
        return Err(VaultError::UnsupportedVersion(env.version));
    }
    if env.key_id != expected_key_id {
        return Err(VaultError::WrongKeyId { found: env.key_id, expected: expected_key_id });
    }
    let ad = aad_bytes(env.version, env.key_id, aad);
    cipher(key)
        .decrypt(XNonce::from_slice(&env.nonce), Payload { msg: &env.ciphertext, aad: &ad })
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Decrypt)
}

impl Envelope {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.ciphertext.len());
        out.push(self.version);
        out.extend_from_slice(&self.key_id.to_be_bytes());
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.ciphertext);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
        if bytes.len() < HEADER_LEN + TAG_LEN {
            return Err(VaultError::Malformed);
        }
        let mut key_id = [0u8; 4];
        key_id.copy_from_slice(&bytes[1..5]);
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&bytes[5..HEADER_LEN]);
        Ok(Self {
            version: bytes[0],
            key_id: u32::from_be_bytes(key_id),
            nonce,
            ciphertext: bytes[HEADER_LEN..].to_vec(),
        })
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-vault`
Expected: PASS (6 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-vault
git commit -m "feat(vault): add vault key and authenticated record envelope"
```

---

### Task 8: Recovery key and vault header

**Files:**
- Create: `crates/core-vault/src/recovery.rs`, `crates/core-vault/src/header.rs`
- Modify: `crates/core-vault/src/lib.rs`

**Interfaces:**
- Consumes: `VaultKey`, `seal`, `open`, `Envelope`, `RecordAad`, `VaultError` (Task 7)
- Produces:
  - `struct RecoveryKey` with `display() -> String` (grouped base32, e.g. `ABCD-EFGH-…`) and `parse(&str) -> Result<RecoveryKey, VaultError>` (accepts any case, spaces and dashes). Zeroizes on drop; `Debug` prints `RecoveryKey(***)`.
  - `struct KdfParams { m_cost_kib: u32, t_cost: u32, p_cost: u32 }` with consts `DEFAULT` (65536, 3, 1) and `INSECURE_FOR_TESTS` (8, 1, 1)
  - `struct VaultHeader { vault_id: Uuid, key_id: u32, kdf: KdfParams, passphrase_salt: [u8; 16], recovery_salt: [u8; 16], wrapped_by_passphrase: Vec<u8>, wrapped_by_recovery: Vec<u8> }` (Serialize/Deserialize)
  - `VaultHeader::unlock_with_passphrase(&str) -> Result<VaultKey, VaultError>` (`BadSecret` on a wrong passphrase)
  - `VaultHeader::unlock_with_recovery(&RecoveryKey) -> Result<VaultKey, VaultError>`
  - `VaultHeader::change_passphrase(&self, &VaultKey, new: &str) -> Result<VaultHeader, VaultError>`
  - `VaultHeader::to_json() -> Vec<u8>`, `VaultHeader::from_json(&[u8]) -> Result<VaultHeader, VaultError>`
  - `struct NewVault { key: VaultKey, header: VaultHeader, recovery_key: RecoveryKey }`, `fn create_vault(passphrase: &str, kdf: KdfParams) -> Result<NewVault, VaultError>`. Records use `key_id = 1`.

- [ ] **Step 1: Write the failing tests**

`crates/core-vault/src/recovery.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_parse_roundtrip_is_forgiving() {
        let rk = RecoveryKey::generate();
        let shown = rk.display();
        assert_eq!(shown.len(), 26 + 6); // 26 base32 chars in groups of 4 → 6 dashes
        assert_eq!(RecoveryKey::parse(&shown).unwrap().as_bytes(), rk.as_bytes());
        let sloppy = shown.to_lowercase().replace('-', " ");
        assert_eq!(RecoveryKey::parse(&sloppy).unwrap().as_bytes(), rk.as_bytes());
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(RecoveryKey::parse("not-a-key").unwrap_err(), VaultError::BadRecoveryKeyFormat);
        assert_eq!(RecoveryKey::parse("").unwrap_err(), VaultError::BadRecoveryKeyFormat);
    }

    #[test]
    fn debug_is_redacted() {
        assert_eq!(format!("{:?}", RecoveryKey::generate()), "RecoveryKey(***)");
    }
}
```

`crates/core-vault/src/header.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;

    #[test]
    fn passphrase_unlocks_same_key() {
        let v = create_vault("correct horse", KDF).unwrap();
        let k = v.header.unlock_with_passphrase("correct horse").unwrap();
        assert_eq!(k.as_bytes(), v.key.as_bytes());
        assert_eq!(v.header.key_id, 1);
    }

    #[test]
    fn wrong_passphrase_is_bad_secret() {
        let v = create_vault("correct horse", KDF).unwrap();
        assert_eq!(v.header.unlock_with_passphrase("wrong").unwrap_err(), VaultError::BadSecret);
    }

    #[test]
    fn recovery_key_unlocks_same_key() {
        let v = create_vault("pw", KDF).unwrap();
        let typed = RecoveryKey::parse(&v.recovery_key.display()).unwrap();
        let k = v.header.unlock_with_recovery(&typed).unwrap();
        assert_eq!(k.as_bytes(), v.key.as_bytes());
    }

    #[test]
    fn change_passphrase_rewraps_only() {
        let v = create_vault("old", KDF).unwrap();
        let h2 = v.header.change_passphrase(&v.key, "new").unwrap();
        assert_eq!(h2.unlock_with_passphrase("old").unwrap_err(), VaultError::BadSecret);
        assert_eq!(h2.unlock_with_passphrase("new").unwrap().as_bytes(), v.key.as_bytes());
        // Recovery path and identity are unchanged.
        assert_eq!(h2.wrapped_by_recovery, v.header.wrapped_by_recovery);
        assert_eq!(h2.vault_id, v.header.vault_id);
        assert_ne!(h2.passphrase_salt, v.header.passphrase_salt);
    }

    #[test]
    fn header_json_roundtrip() {
        let v = create_vault("pw", KDF).unwrap();
        let back = VaultHeader::from_json(&v.header.to_json()).unwrap();
        assert_eq!(back, v.header);
        assert_eq!(VaultHeader::from_json(b"{nope").unwrap_err(), VaultError::Malformed);
    }

    #[test]
    fn default_kdf_matches_spec() {
        assert_eq!(KdfParams::DEFAULT, KdfParams { m_cost_kib: 65536, t_cost: 3, p_cost: 1 });
    }
}
```

Replace `crates/core-vault/src/lib.rs` with:
```rust
#![forbid(unsafe_code)]

mod envelope;
mod error;
mod header;
mod key;
mod recovery;

pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
pub use error::VaultError;
pub use header::{create_vault, KdfParams, NewVault, VaultHeader};
pub use key::VaultKey;
pub use recovery::RecoveryKey;
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-vault`
Expected: FAIL to compile (`cannot find type 'RecoveryKey'`, `cannot find function 'create_vault'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-vault/src/recovery.rs`:
```rust
use std::fmt;

use data_encoding::BASE32_NOPAD;
use rand::rngs::OsRng;
use rand::RngCore;
use zeroize::Zeroizing;

use crate::VaultError;

/// 128-bit random key shown once to the user as a printable code.
pub struct RecoveryKey(Zeroizing<[u8; 16]>);

impl RecoveryKey {
    pub(crate) fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; 16]);
        OsRng.fill_bytes(&mut bytes[..]);
        Self(bytes)
    }

    /// Grouped base32, e.g. `MFRG-GZDF-…`. Show once; never log.
    pub fn display(&self) -> String {
        let encoded = Zeroizing::new(BASE32_NOPAD.encode(&self.0[..]));
        encoded
            .as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).expect("base32 is ascii"))
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn parse(input: &str) -> Result<Self, VaultError> {
        let cleaned: Zeroizing<String> = Zeroizing::new(
            input
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .map(|c| c.to_ascii_uppercase())
                .collect(),
        );
        let bytes = Zeroizing::new(
            BASE32_NOPAD
                .decode(cleaned.as_bytes())
                .map_err(|_| VaultError::BadRecoveryKeyFormat)?,
        );
        let arr: [u8; 16] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::BadRecoveryKeyFormat)?;
        Ok(Self(Zeroizing::new(arr)))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0[..]
    }
}

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey(***)")
    }
}
```

Prepend to `crates/core-vault/src/header.rs`:
```rust
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::envelope::{open, seal, Envelope, RecordAad};
use crate::{RecoveryKey, VaultError, VaultKey};

const RT_WRAP_PASSPHRASE: &str = "vault-key/passphrase";
const RT_WRAP_RECOVERY: &str = "vault-key/recovery";
/// key_id used for the wrapping envelopes themselves.
const WRAP_KEY_ID: u32 = 0;
/// key_id of the first Vault Key; records are sealed with this.
const FIRST_KEY_ID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    pub const DEFAULT: KdfParams = KdfParams { m_cost_kib: 64 * 1024, t_cost: 3, p_cost: 1 };
    /// Fast and insecure. Tests only.
    pub const INSECURE_FOR_TESTS: KdfParams = KdfParams { m_cost_kib: 8, t_cost: 1, p_cost: 1 };
}

/// Synced record holding the Vault Key wrapped two ways.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultHeader {
    pub vault_id: Uuid,
    pub key_id: u32,
    pub kdf: KdfParams,
    pub passphrase_salt: [u8; 16],
    pub recovery_salt: [u8; 16],
    pub wrapped_by_passphrase: Vec<u8>,
    pub wrapped_by_recovery: Vec<u8>,
}

pub struct NewVault {
    pub key: VaultKey,
    pub header: VaultHeader,
    pub recovery_key: RecoveryKey,
}

fn random_salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    salt
}

fn derive_kek(secret: &[u8], salt: &[u8; 16], kdf: KdfParams) -> Result<VaultKey, VaultError> {
    let params = Params::new(kdf.m_cost_kib, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(secret, salt, &mut out[..])
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    Ok(VaultKey::from_bytes(*out))
}

fn wrap_aad(vault_id: Uuid, rtype: &str) -> RecordAad<'_> {
    RecordAad { record_id: vault_id, record_type: rtype, schema_version: 1 }
}

fn wrap(kek: &VaultKey, vault_id: Uuid, rtype: &str, vk: &VaultKey) -> Result<Vec<u8>, VaultError> {
    Ok(seal(kek, WRAP_KEY_ID, &wrap_aad(vault_id, rtype), vk.as_bytes())?.to_bytes())
}

fn unwrap(kek: &VaultKey, vault_id: Uuid, rtype: &str, wrapped: &[u8]) -> Result<VaultKey, VaultError> {
    let env = Envelope::from_bytes(wrapped)?;
    let plain = open(kek, WRAP_KEY_ID, &wrap_aad(vault_id, rtype), &env).map_err(|e| match e {
        VaultError::Decrypt => VaultError::BadSecret,
        other => other,
    })?;
    let bytes: [u8; 32] = plain.as_slice().try_into().map_err(|_| VaultError::Malformed)?;
    Ok(VaultKey::from_bytes(bytes))
}

pub fn create_vault(passphrase: &str, kdf: KdfParams) -> Result<NewVault, VaultError> {
    let key = VaultKey::generate();
    let recovery_key = RecoveryKey::generate();
    let vault_id = Uuid::new_v4();
    let passphrase_salt = random_salt();
    let recovery_salt = random_salt();
    let pkek = derive_kek(passphrase.as_bytes(), &passphrase_salt, kdf)?;
    let rkek = derive_kek(recovery_key.as_bytes(), &recovery_salt, kdf)?;
    let header = VaultHeader {
        vault_id,
        key_id: FIRST_KEY_ID,
        kdf,
        passphrase_salt,
        recovery_salt,
        wrapped_by_passphrase: wrap(&pkek, vault_id, RT_WRAP_PASSPHRASE, &key)?,
        wrapped_by_recovery: wrap(&rkek, vault_id, RT_WRAP_RECOVERY, &key)?,
    };
    Ok(NewVault { key, header, recovery_key })
}

impl VaultHeader {
    pub fn unlock_with_passphrase(&self, passphrase: &str) -> Result<VaultKey, VaultError> {
        let kek = derive_kek(passphrase.as_bytes(), &self.passphrase_salt, self.kdf)?;
        unwrap(&kek, self.vault_id, RT_WRAP_PASSPHRASE, &self.wrapped_by_passphrase)
    }

    pub fn unlock_with_recovery(&self, recovery_key: &RecoveryKey) -> Result<VaultKey, VaultError> {
        let kek = derive_kek(recovery_key.as_bytes(), &self.recovery_salt, self.kdf)?;
        unwrap(&kek, self.vault_id, RT_WRAP_RECOVERY, &self.wrapped_by_recovery)
    }

    /// Re-wraps the existing Vault Key under a new passphrase. Records are untouched.
    pub fn change_passphrase(&self, key: &VaultKey, new_passphrase: &str) -> Result<VaultHeader, VaultError> {
        let mut next = self.clone();
        next.passphrase_salt = random_salt();
        let kek = derive_kek(new_passphrase.as_bytes(), &next.passphrase_salt, next.kdf)?;
        next.wrapped_by_passphrase = wrap(&kek, next.vault_id, RT_WRAP_PASSPHRASE, key)?;
        Ok(next)
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("header always serializes")
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, VaultError> {
        serde_json::from_slice(bytes).map_err(|_| VaultError::Malformed)
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-vault`
Expected: PASS (15 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-vault
git commit -m "feat(vault): add vault header with passphrase and recovery key wrapping"
```

---

### Task 9: SQLite store and migrations

**Files:**
- Create: `crates/core-store/migrations/0001_init.sql`, `crates/core-store/src/error.rs`, `crates/core-store/src/store.rs`
- Modify: `crates/core-store/src/lib.rs`

**Interfaces:**
- Produces:
  - `struct Store` (owns a `rusqlite::Connection` as `pub(crate) conn`)
  - `Store::open(&Path) -> Result<Store, StoreError>`, `Store::open_in_memory() -> Result<Store, StoreError>`, `Store::schema_version(&self) -> Result<u32, StoreError>`
  - `pub(crate) Store::open_with(&Path, &[&str])` (tests supply extra migrations)
  - `enum StoreError { Sql(rusqlite::Error), Io(std::io::Error), Migration { version: u32, source: rusqlite::Error, backup: Option<PathBuf> } }`
  - Before migrating an existing database (`0 < user_version < target`), it is backed up to `<path>.pre-v<target>.bak` (via `Path::with_extension`). Each migration runs in its own transaction, so a failure leaves the previous version intact.

- [ ] **Step 1: Write the schema and the failing tests**

`crates/core-store/migrations/0001_init.sql`:
```sql
CREATE TABLE records (
    id             BLOB PRIMARY KEY,
    rtype          TEXT NOT NULL,
    schema         INTEGER NOT NULL,
    envelope       BLOB NOT NULL,
    deleted        INTEGER NOT NULL DEFAULT 0,
    remote_version TEXT
);
CREATE INDEX records_rtype ON records (rtype);

CREATE TABLE outbox (
    id        BLOB PRIMARY KEY,
    queued_at INTEGER NOT NULL
);

CREATE TABLE quarantine (
    id       BLOB PRIMARY KEY,
    rtype    TEXT NOT NULL,
    envelope BLOB NOT NULL,
    reason   TEXT NOT NULL,
    at       INTEGER NOT NULL
);

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
```

`crates/core-store/src/store.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = MIGRATIONS[0];

    #[test]
    fn fresh_in_memory_store_is_at_latest_version() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len() as u32);
    }

    #[test]
    fn reopening_does_not_rerun_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        {
            let s = Store::open(&path).unwrap();
            s.conn.execute("INSERT INTO meta (key, value) VALUES ('k', x'01')", []).unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), 1);
        let n: i64 = s.conn.query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn upgrading_backs_up_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        drop(Store::open_with(&path, &[V1]).unwrap());
        let s = Store::open_with(&path, &[V1, "CREATE TABLE extra (x INTEGER);"]).unwrap();
        assert_eq!(s.schema_version().unwrap(), 2);
        assert!(path.with_extension("pre-v2.bak").exists());
    }

    #[test]
    fn failed_migration_keeps_previous_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        drop(Store::open_with(&path, &[V1]).unwrap());
        let err = Store::open_with(&path, &[V1, "THIS IS NOT SQL;"]).err().unwrap();
        match err {
            StoreError::Migration { version, backup, .. } => {
                assert_eq!(version, 2);
                assert!(backup.unwrap().exists());
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(Store::open_with(&path, &[V1]).unwrap().schema_version().unwrap(), 1);
    }
}
```

`crates/core-store/src/lib.rs`:
```rust
#![forbid(unsafe_code)]

mod error;
mod store;

pub use error::StoreError;
pub use store::Store;
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-store`
Expected: FAIL to compile (`cannot find type 'Store'`).

- [ ] **Step 3: Write the implementation**

`crates/core-store/src/error.rs`:
```rust
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("migration to v{version} failed: {source} (backup: {backup:?})")]
    Migration {
        version: u32,
        source: rusqlite::Error,
        backup: Option<PathBuf>,
    },
}
```

Prepend to `crates/core-store/src/store.rs`:
```rust
use std::path::{Path, PathBuf};

use rusqlite::{Connection, DatabaseName};

use crate::StoreError;

pub(crate) const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];

/// Local SQLite database. Holds only encrypted envelopes plus sync bookkeeping.
pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_with(path, MIGRATIONS)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        migrate(&mut conn, MIGRATIONS, None)?;
        Ok(Self { conn })
    }

    pub(crate) fn open_with(path: &Path, migrations: &[&str]) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        let current = user_version(&conn)? as usize;
        let backup = if current > 0 && current < migrations.len() {
            let backup_path = path.with_extension(format!("pre-v{}.bak", migrations.len()));
            conn.backup(DatabaseName::Main, &backup_path, None)?;
            Some(backup_path)
        } else {
            None
        };
        migrate(&mut conn, migrations, backup)?;
        Ok(Self { conn })
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        user_version(&self.conn)
    }
}

fn user_version(conn: &Connection) -> Result<u32, StoreError> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

fn migrate(
    conn: &mut Connection,
    migrations: &[&str],
    backup: Option<PathBuf>,
) -> Result<(), StoreError> {
    let current = user_version(conn)? as usize;
    for (i, sql) in migrations.iter().enumerate().skip(current) {
        let version = (i + 1) as u32;
        let step = |conn: &mut Connection| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()
        };
        step(conn).map_err(|source| StoreError::Migration {
            version,
            source,
            backup: backup.clone(),
        })?;
    }
    Ok(())
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-store`
Expected: PASS (4 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-store
git commit -m "feat(store): add SQLite store with transactional migrations and pre-migration backup"
```

---

### Task 10: Records, outbox, quarantine and meta

**Files:**
- Create: `crates/core-store/src/records.rs`
- Modify: `crates/core-store/src/lib.rs` (add `mod records;` and `pub use records::{QuarantinedRow, RecordRow};`)

**Interfaces:**
- Consumes: `Store`, `StoreError` (Task 9)
- Produces:
  - `struct RecordRow { id: Uuid, rtype: String, schema: u32, envelope: Vec<u8>, deleted: bool, remote_version: Option<String> }`
  - `struct QuarantinedRow { id: Uuid, rtype: String, envelope: Vec<u8>, reason: String, at_ms: i64 }`
  - `Store::put_local(&mut self, &RecordRow, now_ms: i64) -> Result<(), StoreError>`: upserts the record without overwriting an existing `remote_version`, and queues it in the outbox (keeping the first `queued_at`). Atomic.
  - `Store::get(&self, Uuid) -> Result<Option<RecordRow>, StoreError>`
  - `Store::list_by_type(&self, &str) -> Result<Vec<RecordRow>, StoreError>`
  - `Store::outbox(&self, limit: u32) -> Result<Vec<Uuid>, StoreError>`: oldest first
  - `Store::mark_pushed(&mut self, Uuid, remote_version: &str) -> Result<(), StoreError>`
  - `Store::quarantine(&mut self, Uuid, reason: &str, now_ms: i64) -> Result<(), StoreError>`: moves the row out of `records` and `outbox` into `quarantine`
  - `Store::quarantined(&self) -> Result<Vec<QuarantinedRow>, StoreError>`
  - `Store::meta_get(&self, &str) -> Result<Option<Vec<u8>>, StoreError>`, `Store::meta_set(&mut self, &str, &[u8]) -> Result<(), StoreError>`

- [ ] **Step 1: Write the failing tests**

`crates/core-store/src/records.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn row(rtype: &str, payload: &[u8]) -> RecordRow {
        RecordRow {
            id: Uuid::new_v4(),
            rtype: rtype.into(),
            schema: 1,
            envelope: payload.to_vec(),
            deleted: false,
            remote_version: None,
        }
    }

    #[test]
    fn put_get_and_list_by_type() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"a");
        let c = row("credential", b"c");
        s.put_local(&a, 1).unwrap();
        s.put_local(&c, 2).unwrap();
        assert_eq!(s.get(a.id).unwrap(), Some(a.clone()));
        assert_eq!(s.get(Uuid::new_v4()).unwrap(), None);
        assert_eq!(s.list_by_type("node").unwrap(), vec![a]);
    }

    #[test]
    fn outbox_dedupes_and_keeps_first_queue_time() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"a");
        let b = row("node", b"b");
        s.put_local(&a, 10).unwrap();
        s.put_local(&b, 20).unwrap();
        s.put_local(&a, 30).unwrap(); // edit again: still ahead of b
        assert_eq!(s.outbox(10).unwrap(), vec![a.id, b.id]);
        assert_eq!(s.outbox(1).unwrap(), vec![a.id]);
    }

    #[test]
    fn mark_pushed_clears_outbox_and_survives_local_edits() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row("node", b"a");
        s.put_local(&a, 1).unwrap();
        s.mark_pushed(a.id, "ck-tag-1").unwrap();
        assert!(s.outbox(10).unwrap().is_empty());
        a.envelope = b"a2".to_vec();
        s.put_local(&a, 2).unwrap();
        let stored = s.get(a.id).unwrap().unwrap();
        assert_eq!(stored.envelope, b"a2");
        assert_eq!(stored.remote_version.as_deref(), Some("ck-tag-1"));
        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
    }

    #[test]
    fn quarantine_moves_row_without_losing_it() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"garbage");
        s.put_local(&a, 1).unwrap();
        s.quarantine(a.id, "decryption failed", 5).unwrap();
        assert_eq!(s.get(a.id).unwrap(), None);
        assert!(s.outbox(10).unwrap().is_empty());
        let q = s.quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, a.id);
        assert_eq!(q[0].envelope, b"garbage");
        assert_eq!(q[0].reason, "decryption failed");
        assert_eq!(q[0].at_ms, 5);
    }

    #[test]
    fn meta_roundtrip() {
        let mut s = Store::open_in_memory().unwrap();
        assert_eq!(s.meta_get("vault_header").unwrap(), None);
        s.meta_set("vault_header", b"v1").unwrap();
        s.meta_set("vault_header", b"v2").unwrap();
        assert_eq!(s.meta_get("vault_header").unwrap(), Some(b"v2".to_vec()));
    }
}
```

Add `mod records;` and `pub use records::{QuarantinedRow, RecordRow};` to `lib.rs`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-store records`
Expected: FAIL to compile (`cannot find type 'RecordRow'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-store/src/records.rs`:
```rust
use rusqlite::{params, OptionalExtension, Row};
use uuid::Uuid;

use crate::{Store, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRow {
    pub id: Uuid,
    pub rtype: String,
    pub schema: u32,
    pub envelope: Vec<u8>,
    /// Hard-deleted (purged) record kept as a tombstone for sync.
    pub deleted: bool,
    /// Backend version (CloudKit change tag / server etag) of the last push or pull.
    pub remote_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedRow {
    pub id: Uuid,
    pub rtype: String,
    pub envelope: Vec<u8>,
    pub reason: String,
    pub at_ms: i64,
}

const RECORD_COLUMNS: &str = "id, rtype, schema, envelope, deleted, remote_version";

fn to_record(r: &Row<'_>) -> rusqlite::Result<RecordRow> {
    Ok(RecordRow {
        id: r.get(0)?,
        rtype: r.get(1)?,
        schema: r.get(2)?,
        envelope: r.get(3)?,
        deleted: r.get(4)?,
        remote_version: r.get(5)?,
    })
}

impl Store {
    /// Local edit: write the record and queue it for sync, atomically.
    pub fn put_local(&mut self, row: &RecordRow, now_ms: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO records (id, rtype, schema, envelope, deleted, remote_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 rtype = excluded.rtype,
                 schema = excluded.schema,
                 envelope = excluded.envelope,
                 deleted = excluded.deleted",
            params![row.id, row.rtype, row.schema, row.envelope, row.deleted, row.remote_version],
        )?;
        tx.execute(
            "INSERT INTO outbox (id, queued_at) VALUES (?1, ?2) ON CONFLICT(id) DO NOTHING",
            params![row.id, now_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get(&self, id: Uuid) -> Result<Option<RecordRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {RECORD_COLUMNS} FROM records WHERE id = ?1"),
                [id],
                to_record,
            )
            .optional()?)
    }

    pub fn list_by_type(&self, rtype: &str) -> Result<Vec<RecordRow>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {RECORD_COLUMNS} FROM records WHERE rtype = ?1 ORDER BY id"
        ))?;
        let rows = stmt
            .query_map([rtype], to_record)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn outbox(&self, limit: u32) -> Result<Vec<Uuid>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM outbox ORDER BY queued_at, id LIMIT ?1")?;
        let ids = stmt
            .query_map([limit], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
        Ok(ids)
    }

    pub fn mark_pushed(&mut self, id: Uuid, remote_version: &str) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE records SET remote_version = ?2 WHERE id = ?1",
            params![id, remote_version],
        )?;
        tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Moves an unreadable record aside. Never deletes the data.
    pub fn quarantine(&mut self, id: Uuid, reason: &str, now_ms: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO quarantine (id, rtype, envelope, reason, at)
             SELECT id, rtype, envelope, ?2, ?3 FROM records WHERE id = ?1",
            params![id, reason, now_ms],
        )?;
        tx.execute("DELETE FROM records WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn quarantined(&self) -> Result<Vec<QuarantinedRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, rtype, envelope, reason, at FROM quarantine ORDER BY at, id")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(QuarantinedRow {
                    id: r.get(0)?,
                    rtype: r.get(1)?,
                    envelope: r.get(2)?,
                    reason: r.get(3)?,
                    at_ms: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn meta_get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn meta_set(&mut self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-store`
Expected: PASS (9 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-store
git commit -m "feat(store): add records, outbox, quarantine and meta tables"
```

---

### Task 11: Encrypted repository

**Files:**
- Create: `crates/core-store/src/repository.rs`
- Modify: `crates/core-store/src/lib.rs` (add `mod repository;` and `pub use repository::{LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_NODE};`)

**Interfaces:**
- Consumes: `Store`, `RecordRow` (Tasks 9–10); `seal`, `open`, `Envelope`, `RecordAad`, `VaultKey`, `VaultError` (Task 7); `Node`, `Credential`, `Tree`, `SCHEMA_VERSION` (Tasks 3, 5)
- Produces:
  - `pub const RTYPE_NODE: &str = "node"; pub const RTYPE_CREDENTIAL: &str = "credential";`
  - `enum RepoError { Store(StoreError), Vault(VaultError), Json(serde_json::Error) }`
  - `struct LoadedTree { tree: Tree, quarantined: usize, newer_schema: usize }`
  - `struct Repository` with `new(Store, VaultKey, key_id: u32)`, `store()`, `store_mut()`, `save_node(&Node, now_ms)`, `save_credential(&Credential, now_ms)`, `load_credential(Uuid) -> Result<Option<Credential>, RepoError>`, `load_tree(now_ms) -> Result<LoadedTree, RepoError>`
  - `load_tree` quarantines any node row that fails to decrypt, fails to parse, or whose decrypted `id` differs from the row id. It skips (and counts) rows with `schema > SCHEMA_VERSION`.

- [ ] **Step 1: Write the failing tests**

`crates/core-store/src/repository.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use halo_core_model::{CredentialSecret, Endpoint, Protocol, ProtocolSettings, SecretText};

    fn repo() -> Repository {
        Repository::new(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
    }

    fn sample_tree() -> (Node, Node) {
        let folder = Node::new_folder("Prod", None, "V");
        let mut host = Node::new_host("very-secret-hostname", Some(folder.id), "V", "10.99.4.21");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        (folder, host)
    }

    #[test]
    fn tree_roundtrips_through_encryption() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        r.save_node(&host, 2).unwrap();
        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 0);
        assert_eq!(loaded.newer_schema, 0);
        assert_eq!(loaded.tree.len(), 2);
        assert_eq!(loaded.tree.get(host.id), Some(&host));
    }

    #[test]
    fn stored_bytes_contain_no_plaintext() {
        let mut r = repo();
        let (_, host) = sample_tree();
        r.save_node(&host, 1).unwrap();
        let row = r.store().get(host.id).unwrap().unwrap();
        let needle = b"very-secret-hostname";
        assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
        assert_eq!(row.rtype, RTYPE_NODE);
        assert_eq!(row.schema, SCHEMA_VERSION);
    }

    #[test]
    fn saving_queues_for_sync() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        assert_eq!(r.store().outbox(10).unwrap(), vec![folder.id]);
    }

    #[test]
    fn credential_roundtrips() {
        let mut r = repo();
        let c = Credential {
            id: Uuid::new_v4(),
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: CredentialSecret::Password { password: SecretText::new("hunter2") },
        };
        r.save_credential(&c, 1).unwrap();
        assert_eq!(r.load_credential(c.id).unwrap(), Some(c));
        assert_eq!(r.load_credential(Uuid::new_v4()).unwrap(), None);
    }

    #[test]
    fn corrupt_record_is_quarantined_not_deleted() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        let mut row = r.store().get(folder.id).unwrap().unwrap();
        let last = row.envelope.len() - 1;
        row.envelope[last] ^= 0xFF;
        r.store_mut().put_local(&row, 2).unwrap();

        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 1);
        assert!(loaded.tree.is_empty());
        let q = r.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, folder.id);
    }

    #[test]
    fn envelope_moved_to_another_id_is_quarantined() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        r.save_node(&host, 2).unwrap();
        let folder_row = r.store().get(folder.id).unwrap().unwrap();
        let mut host_row = r.store().get(host.id).unwrap().unwrap();
        host_row.envelope = folder_row.envelope;
        r.store_mut().put_local(&host_row, 3).unwrap();

        let loaded = r.load_tree(4).unwrap();
        assert_eq!(loaded.quarantined, 1);
        assert!(loaded.tree.get(folder.id).is_some());
        assert!(loaded.tree.get(host.id).is_none());
    }

    #[test]
    fn newer_schema_records_are_left_alone() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        let mut row = r.store().get(folder.id).unwrap().unwrap();
        row.schema = SCHEMA_VERSION + 1;
        r.store_mut().put_local(&row, 2).unwrap();

        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.newer_schema, 1);
        assert_eq!(loaded.quarantined, 0);
        assert!(r.store().get(folder.id).unwrap().is_some());
    }
}
```

Add to `lib.rs`: `mod repository;` and `pub use repository::{LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_NODE};`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-store repository`
Expected: FAIL to compile (`cannot find type 'Repository'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-store/src/repository.rs`:
```rust
use halo_core_model::{Credential, Node, Tree, SCHEMA_VERSION};
use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{RecordRow, Store, StoreError};

pub const RTYPE_NODE: &str = "node";
pub const RTYPE_CREDENTIAL: &str = "credential";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Default)]
pub struct LoadedTree {
    pub tree: Tree,
    /// Rows moved to quarantine during this load.
    pub quarantined: usize,
    /// Rows written by a newer app version; left untouched.
    pub newer_schema: usize,
}

/// Encrypted persistence for model types. Requires an unlocked Vault Key.
pub struct Repository {
    store: Store,
    key: VaultKey,
    key_id: u32,
}

impl Repository {
    pub fn new(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self { store, key, key_id }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    pub fn save_node(&mut self, node: &Node, now_ms: i64) -> Result<(), RepoError> {
        self.put(node.id, RTYPE_NODE, node, now_ms)
    }

    pub fn save_credential(&mut self, credential: &Credential, now_ms: i64) -> Result<(), RepoError> {
        self.put(credential.id, RTYPE_CREDENTIAL, credential, now_ms)
    }

    pub fn load_credential(&self, id: Uuid) -> Result<Option<Credential>, RepoError> {
        match self.store.get(id)? {
            Some(row) if row.rtype == RTYPE_CREDENTIAL => Ok(Some(self.decrypt(&row)?)),
            _ => Ok(None),
        }
    }

    /// Decrypts every node. Unreadable rows are quarantined, newer-schema rows skipped.
    pub fn load_tree(&mut self, now_ms: i64) -> Result<LoadedTree, RepoError> {
        let mut out = LoadedTree::default();
        for row in self.store.list_by_type(RTYPE_NODE)? {
            if row.schema > SCHEMA_VERSION {
                out.newer_schema += 1;
                continue;
            }
            match self.decrypt::<Node>(&row) {
                Ok(node) if node.id == row.id => out.tree.upsert(node),
                Ok(_) => {
                    self.store.quarantine(row.id, "record id mismatch", now_ms)?;
                    out.quarantined += 1;
                }
                Err(e) => {
                    self.store.quarantine(row.id, &e.to_string(), now_ms)?;
                    out.quarantined += 1;
                }
            }
        }
        Ok(out)
    }

    fn put<T: Serialize>(&mut self, id: Uuid, rtype: &str, value: &T, now_ms: i64) -> Result<(), RepoError> {
        let plaintext = Zeroizing::new(serde_json::to_vec(value)?);
        let aad = RecordAad { record_id: id, record_type: rtype, schema_version: SCHEMA_VERSION };
        let envelope = seal(&self.key, self.key_id, &aad, &plaintext)?;
        let row = RecordRow {
            id,
            rtype: rtype.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: envelope.to_bytes(),
            deleted: false,
            remote_version: None,
        };
        self.store.put_local(&row, now_ms)?;
        Ok(())
    }

    fn decrypt<T: DeserializeOwned>(&self, row: &RecordRow) -> Result<T, RepoError> {
        let envelope = Envelope::from_bytes(&row.envelope)?;
        let aad = RecordAad { record_id: row.id, record_type: &row.rtype, schema_version: row.schema };
        let plaintext = open(&self.key, self.key_id, &aad, &envelope)?;
        Ok(serde_json::from_slice(&plaintext)?)
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-store`
Expected: PASS (16 tests).

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
```bash
git add crates/core-store
git commit -m "feat(store): add encrypted repository with quarantine on unreadable records"
```

---

### Task 12: Local snapshots

**Files:**
- Create: `crates/core-store/src/snapshot.rs`
- Modify: `crates/core-store/src/lib.rs` (add `mod snapshot;` and `pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};`)

**Interfaces:**
- Consumes: `Store`, `StoreError` (Task 9)
- Produces:
  - `pub const SNAPSHOT_PREFIX: &str = "halo-snapshot-";`
  - `Store::snapshot_to(&self, dir: &Path, stamp: &str) -> Result<PathBuf, StoreError>`: writes `dir/halo-snapshot-<stamp>.sqlite`. Callers pass a sortable UTC stamp such as `20261020T213000Z`. Records are already encrypted, so the snapshot is too.
  - `fn list_snapshots(dir: &Path) -> Result<Vec<PathBuf>, StoreError>`: oldest first (sorted by file name)
  - `fn prune_snapshots(dir: &Path, keep: usize) -> Result<Vec<PathBuf>, StoreError>`: deletes the oldest beyond `keep` and returns the removed paths. The app calls it with `keep = 7`.
  - `fn restore_snapshot(snapshot: &Path, target: &Path) -> Result<(), StoreError>`: overwrites the target database with the snapshot's contents. The caller must have closed its `Store` on `target` first.

- [ ] **Step 1: Write the failing tests**

`crates/core-store/src/snapshot.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::RecordRow;
    use uuid::Uuid;

    fn row() -> RecordRow {
        RecordRow {
            id: Uuid::new_v4(),
            rtype: "node".into(),
            schema: 1,
            envelope: b"sealed".to_vec(),
            deleted: false,
            remote_version: None,
        }
    }

    #[test]
    fn snapshot_contains_records() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open_in_memory().unwrap();
        let r = row();
        s.put_local(&r, 1).unwrap();
        let path = s.snapshot_to(dir.path(), "20261020T000000Z").unwrap();
        assert!(path.ends_with("halo-snapshot-20261020T000000Z.sqlite"));
        let snap = Store::open(&path).unwrap();
        assert_eq!(snap.get(r.id).unwrap(), Some(r));
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory().unwrap();
        for day in 1..=9 {
            s.snapshot_to(dir.path(), &format!("202610{day:02}T000000Z")).unwrap();
        }
        std::fs::write(dir.path().join("unrelated.txt"), b"x").unwrap();
        let removed = prune_snapshots(dir.path(), 7).unwrap();
        assert_eq!(removed.len(), 2);
        assert!(removed[0].ends_with("halo-snapshot-20261001T000000Z.sqlite"));
        let left = list_snapshots(dir.path()).unwrap();
        assert_eq!(left.len(), 7);
        assert!(left[0].ends_with("halo-snapshot-20261003T000000Z.sqlite"));
        assert!(dir.path().join("unrelated.txt").exists());
    }

    #[test]
    fn restore_brings_back_earlier_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("halo.sqlite");
        let r = row();
        let snap = {
            let mut s = Store::open(&db).unwrap();
            s.put_local(&r, 1).unwrap();
            let snap = s.snapshot_to(&dir.path().join("snaps"), "20261020T000000Z").unwrap();
            s.quarantine(r.id, "simulated bad merge", 2).unwrap();
            assert_eq!(s.get(r.id).unwrap(), None);
            snap
        };
        restore_snapshot(&snap, &db).unwrap();
        let s = Store::open(&db).unwrap();
        assert_eq!(s.get(r.id).unwrap(), Some(r));
    }
}
```

Add to `lib.rs`: `mod snapshot;` and `pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p halo-core-store snapshot`
Expected: FAIL to compile (`no method named 'snapshot_to'`).

- [ ] **Step 3: Write the implementation**

Prepend to `crates/core-store/src/snapshot.rs`:
```rust
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, DatabaseName, OpenFlags};

use crate::{Store, StoreError};

pub const SNAPSHOT_PREFIX: &str = "halo-snapshot-";
const SNAPSHOT_SUFFIX: &str = ".sqlite";

impl Store {
    /// Copies the whole database (already-encrypted records) to `dir`.
    pub fn snapshot_to(&self, dir: &Path, stamp: &str) -> Result<PathBuf, StoreError> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{SNAPSHOT_PREFIX}{stamp}{SNAPSHOT_SUFFIX}"));
        self.conn.backup(DatabaseName::Main, &path, None)?;
        Ok(path)
    }
}

/// Snapshot files in `dir`, oldest first.
pub fn list_snapshots(dir: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let is_snapshot = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(SNAPSHOT_PREFIX) && n.ends_with(SNAPSHOT_SUFFIX));
        if is_snapshot {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// Deletes all but the newest `keep` snapshots; returns what was removed.
pub fn prune_snapshots(dir: &Path, keep: usize) -> Result<Vec<PathBuf>, StoreError> {
    let all = list_snapshots(dir)?;
    let excess = all.len().saturating_sub(keep);
    let removed: Vec<PathBuf> = all.into_iter().take(excess).collect();
    for path in &removed {
        fs::remove_file(path)?;
    }
    Ok(removed)
}

/// Replaces the database at `target` with the snapshot. Close any `Store` on `target` first.
pub fn restore_snapshot(snapshot: &Path, target: &Path) -> Result<(), StoreError> {
    let source = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.backup(DatabaseName::Main, target, None)?;
    Ok(())
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p halo-core-store`
Expected: PASS (19 tests).

- [ ] **Step 5: Run the full gate and commit**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.
```bash
git add crates/core-store
git commit -m "feat(store): add encrypted local snapshots with prune and restore"
```

---

## Spec coverage (this plan)

| Spec item | Task |
|---|---|
| §2 crates `core-model`, `core-vault`, `core-store` | 1 |
| §3 records: Node / Folder / Host / Endpoint / Credential, `CredRef`, `Inheritable` | 2, 3 |
| §3 protocol settings and `RdpDisplay` (FitWindow / MatchDisplay / Fixed, SmartSizing / ActualSize, DPI) | 2 |
| §3 resolution rules with origins (credential, settings, port, address) | 6 |
| §3 tree rules: fractional keys, cycle-safe moves, orphans → Unfiled, soft delete hidden | 4, 5 |
| §4 Vault Key, Argon2id passphrase KEK, Recovery Key, vault header, change passphrase | 7, 8 |
| §4 envelope format and associated data; secret hygiene (zeroize, no Debug) | 3, 7, 8 |
| §8 quarantine (never delete), migration backup and rollback, daily snapshots (7 kept), newer-schema read-only | 9–12 |
| §9 model table tests, vault tamper tests, CI gate | 2–12, 1 |

Deferred to later plans, as listed in the Roadmap: KnownHost/PinnedCert trust records and HLC merge (Sync plan), Keychain and biometrics (App Shell), Trash purge after 30 days (Sync plan, because it issues remote deletes), and the redaction layer for `tracing` logs (App Shell, where logging starts).
