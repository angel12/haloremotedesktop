# Halo SSH Sessions — Plan C1: Rust core (trust records, SSH client, sessions, FFI)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the Rust core everything the app needs to open SSH sessions:
- trusted host-key records;
- an SSH client with every sign-in method and key files;
- a protocol-agnostic session layer with a pulled event stream, prompts and reconnects;
- the FFI the SwiftUI app (Plan C2) will call.

Everything is tested in Rust against an in-process SSH server, and the app still builds against the new bindings.

**Architecture:**
- **`halo-proto-ssh`** wraps russh:
  - `connect` runs TCP and the handshake, with a host-key check that may wait for the user.
  - `authenticate` sequences sign-in and asks a `Prompter` when it needs to.
  - `open_shell` gives a PTY shell.
  - `keys` parses, generates and fingerprints key files.
- **`halo-session`** runs one Tokio task per session:
  - Output is coalesced into a pulled `EventQueue`, with backpressure.
  - Prompts become events whose answers come back through `Prompts`.
  - Reconnects back off from 1 s up to 30 s, and give up after 5 minutes.
  - The SSH specifics live behind the `Driver` trait (`SshDriver`), with the vault abstracted as `SshEnvironment`.
- **`halo-ssh-testserver`** is a scriptable russh server used by every test layer, plus the `test-sshd` binary for Plan C2's UI tests.
- **`halo-ffi`** gains:
  - `SshSession`, a UniFFI object with `async fn next_event`;
  - `HaloCore.open_ssh` and `network_changed`;
  - a `CoreEnv` that resolves connections, stores `KnownHost` records and saves typed credentials;
  - the key generate, import and public-key API.

**Tech Stack:** Rust 1.99 (MSRV 1.89), russh 0.64.1 (ring backend), Tokio 1, UniFFI 0.32, the existing `halo-core-*` crates.

**Spec:** `docs/superpowers/specs/2026-10-21-halo-ssh-tabs-design.md` (§2–§6, §8, §9 Rust, §10 C1). Its parent is `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`.

**Provenance:** Every code block in this plan was compiled and tested before the plan was written. That was done in a throwaway worktree off `4c7d907`; the full gate passed with 227 tests. Copy code exactly. If something doesn't compile, the environment differs, so stop and report rather than improvising.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **Per-task gate:** these must all pass before every commit:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **Dependencies and `Cargo.lock`:** a task that adds a dependency or a crate runs `cargo build --workspace` once without `--locked` to update `Cargo.lock`, and commits the lock file with the task.
- **MSRV:** from Task 2 the workspace declares `rust-version = "1.89"` (russh's minimum, the same as IronRDP's).
- **Crypto backend:** russh uses `default-features = false` with `ring`. Never enable `aws-lc-rs`, and never add OpenSSL.
- **Tests stay local:**
  - Tests only talk to `127.0.0.1` servers they start themselves. The one exception is the DNS test, which uses the reserved `.invalid` domain.
  - Key fixtures are generated test-only keys and are labelled as such.
- **Secrets:**
  - No `Debug` output, error message or log line contains a password, passphrase or private key.
  - Types that hold secrets use `Zeroizing`/`SecretText` and a redacting `Debug`.
- **Swift-facing names:**
  - No UniFFI type may shadow a SwiftUI type.
  - No enum case may be named `None`.
  - Enum variants carry named fields, never tuple fields.
- **Hanging tests:** if an async test hangs, suspect a wait for output that already arrived in an earlier chunk. Helpers in this plan return what they collected for that reason.
- Agents never use MCP or connector tools, and never push.

## Deviations from the spec

- **Test server crate:** it is `crates/ssh-testserver` (`halo-ssh-testserver`), and the `test-sshd` binary lives inside it. The spec named a separate `crates/test-sshd` and a shared module.
- **Key generation and import:**
  - `generate_ssh_key(name, username)` takes no passphrase. The vault already encrypts the key, and there's no key export in this milestone.
  - `import_ssh_key` gains `save_passphrase: bool`. The passphrase is always checked, and kept only if asked.
- **`SshSession.reconnect()`** only skips the current backoff wait. Reconnecting a `Closed` tab means opening a new session; Plan C2 swaps the tab's session object.
- **Initial command:** it is sent followed by `\r`, as if the user pressed Return, not `\n`.
- **Saving a typed password:**
  - It updates the host's or connection's own *password* credential.
  - Otherwise it creates a new credential named `user@address`. The new credential is set on the connection when the connection has its own credential setting, and on the host otherwise.
  - A rejected key credential is never turned into a password credential.
  - A typed key passphrase is offered for saving only when the key credential is the host's or connection's own.
- **Connect timeout (15 s):** it covers name lookup, TCP and the handshake up to the host-key check. It stops while the user decides about the key.
- **Malformed SSH:** errors (`Protocol`) close as `Internal` and are not retried.
- **Vault locked during a reconnect:** the session uses the last resolved target, and the host key it already accepted.
- **`KnownHost.added_at_ms`** is spelled out in milliseconds (the spec said `added_at`).

---

### Task 1: Model and store — `KnownHost` trust records

**Files:**
- Create: `crates/core-model/src/trust.rs`
- Modify: `crates/core-model/src/lib.rs`, `crates/core-store/src/repository.rs`, `crates/core-store/src/lib.rs`

**Interfaces:**
- **Produces:** `halo_core_model::KnownHost { id, host, port, key_type, fingerprint, added_at_ms }`, with:
  - `KnownHost::new(host, port, key_type, fingerprint, added_at_ms)`;
  - `normalize_host(&str) -> String`, which trims, lower-cases and strips IPv6 brackets;
  - `matches(&self, host, port) -> bool`.
- **Produces:** `halo_core_store::RTYPE_KNOWN_HOST = "known_host"`.
- **Produces:** new `Repository` methods, all `Result<_, RepoError>`:
  - `load_known_hosts(&mut self, now_ms) -> Vec<KnownHost>`
  - `find_known_host(&mut self, host, port, now_ms) -> Option<KnownHost>`
  - `trust_host(&mut self, host, port, key_type, fingerprint, now_ms) -> KnownHost`. Replacing a key keeps the record id.
  - `forget_known_host(&mut self, id, now_ms)`

- [ ] **Step 1: Write the failing model tests.** Create `crates/core-model/src/trust.rs` containing only this test module for now:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_host_names() {
        assert_eq!(
            KnownHost::normalize_host("  DB01.Example.COM "),
            "db01.example.com"
        );
        assert_eq!(KnownHost::normalize_host("[FE80::1]"), "fe80::1");
        assert_eq!(KnownHost::normalize_host("10.0.0.5"), "10.0.0.5");
    }

    #[test]
    fn matches_on_normalized_host_and_port() {
        let k = KnownHost::new("DB01", 22, "ssh-ed25519", "SHA256:abc", 1);
        assert_eq!(k.host, "db01");
        assert!(k.matches("db01", 22));
        assert!(k.matches(" Db01 ", 22));
        assert!(!k.matches("db01", 2222));
        assert!(!k.matches("db02", 22));
    }

    #[test]
    fn roundtrips_through_json() {
        let k = KnownHost::new("h", 22, "ssh-ed25519", "SHA256:abc", 7);
        let json = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<KnownHost>(&json).unwrap(), k);
    }
}
```

Add `pub mod trust;` after `pub mod tree;` in `crates/core-model/src/lib.rs`, and `pub use trust::KnownHost;` after `pub use tree::{Tree, TreeError};`.

- [ ] **Step 2: Run the tests to check they fail.**

Run: `cargo test -p halo-core-model trust`
Expected: compile errors, because `KnownHost` isn't defined.

- [ ] **Step 3: Implement `KnownHost`.** Put this above the test module in `trust.rs`:

```rust
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A server host key the user has trusted, keyed by `(host, port)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHost {
    pub id: Uuid,
    /// Normalized with [`KnownHost::normalize_host`].
    pub host: String,
    pub port: u16,
    /// SSH algorithm name, e.g. `ssh-ed25519`.
    pub key_type: String,
    /// `SHA256:<base64>`, as `ssh-keygen -l` prints it.
    pub fingerprint: String,
    pub added_at_ms: i64,
}

impl KnownHost {
    pub fn new(
        host: &str,
        port: u16,
        key_type: impl Into<String>,
        fingerprint: impl Into<String>,
        added_at_ms: i64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            host: Self::normalize_host(host),
            port,
            key_type: key_type.into(),
            fingerprint: fingerprint.into(),
            added_at_ms,
        }
    }

    /// Trims, lower-cases, and drops the brackets around an IPv6 literal.
    pub fn normalize_host(host: &str) -> String {
        let h = host.trim();
        let h = h
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(h);
        h.to_ascii_lowercase()
    }

    pub fn matches(&self, host: &str, port: u16) -> bool {
        self.port == port && self.host == Self::normalize_host(host)
    }
}
```

- [ ] **Step 4: Add the repository methods and their tests.** Apply this change to `crates/core-store/src/repository.rs`. It adds the import, the constant, four methods before `delete_record`, and a new `known_host_tests` module at the end of the file:

```diff
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 5f66677..88b95a7 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,4 +1,4 @@
-use halo_core_model::{Credential, Node, Tree, SCHEMA_VERSION};
+use halo_core_model::{Credential, KnownHost, Node, Tree, SCHEMA_VERSION};
 use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
 use serde::de::DeserializeOwned;
 use serde::Serialize;
@@ -9,6 +9,7 @@ use crate::{RecordRow, Store, StoreError};
 
 pub const RTYPE_NODE: &str = "node";
 pub const RTYPE_CREDENTIAL: &str = "credential";
+pub const RTYPE_KNOWN_HOST: &str = "known_host";
 
 #[derive(Debug, thiserror::Error)]
 pub enum RepoError {
@@ -158,6 +159,47 @@ impl Repository {
         })
     }
 
+    /// Every live trusted host key, with the same quarantine rules as [`Self::load_tree`].
+    pub fn load_known_hosts(&mut self, now_ms: i64) -> Result<Vec<KnownHost>, RepoError> {
+        let (hosts, _) = self.load_rows::<KnownHost>(RTYPE_KNOWN_HOST, now_ms, |k| k.id)?;
+        Ok(hosts)
+    }
+
+    /// The trusted key for `(host, port)`, if any. `host` is normalized first.
+    pub fn find_known_host(
+        &mut self,
+        host: &str,
+        port: u16,
+        now_ms: i64,
+    ) -> Result<Option<KnownHost>, RepoError> {
+        Ok(self
+            .load_known_hosts(now_ms)?
+            .into_iter()
+            .find(|k| k.matches(host, port)))
+    }
+
+    /// Trusts a key for `(host, port)`, replacing any key already trusted there
+    /// (the record keeps its id, so sync sees an update, not a new record).
+    pub fn trust_host(
+        &mut self,
+        host: &str,
+        port: u16,
+        key_type: &str,
+        fingerprint: &str,
+        now_ms: i64,
+    ) -> Result<KnownHost, RepoError> {
+        let mut record = KnownHost::new(host, port, key_type, fingerprint, now_ms);
+        if let Some(existing) = self.find_known_host(host, port, now_ms)? {
+            record.id = existing.id;
+        }
+        self.put(record.id, RTYPE_KNOWN_HOST, &record, now_ms)?;
+        Ok(record)
+    }
+
+    pub fn forget_known_host(&mut self, id: Uuid, now_ms: i64) -> Result<(), RepoError> {
+        self.delete_record(id, RTYPE_KNOWN_HOST, now_ms)
+    }
+
     /// Replaces a record with a sync tombstone (empty envelope, `deleted = true`) and queues it.
     pub fn delete_record(&mut self, id: Uuid, rtype: &str, now_ms: i64) -> Result<(), RepoError> {
         let row = RecordRow {
@@ -606,3 +648,47 @@ mod delete_and_credential_tests {
         assert_eq!(loaded.quarantined, 1);
     }
 }
+
+#[cfg(test)]
+mod known_host_tests {
+    use super::*;
+
+    fn repo() -> Repository {
+        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
+    }
+
+    #[test]
+    fn known_hosts_are_found_replaced_and_forgotten() {
+        let mut r = repo();
+        assert_eq!(r.find_known_host("db01", 22, 1).unwrap(), None);
+        let first = r
+            .trust_host("DB01", 22, "ssh-ed25519", "SHA256:old", 1)
+            .unwrap();
+        let found = r.find_known_host("db01", 22, 2).unwrap().unwrap();
+        assert_eq!(found, first);
+        assert_eq!(r.find_known_host("db01", 2222, 2).unwrap(), None);
+
+        let second = r
+            .trust_host("db01", 22, "ssh-rsa", "SHA256:new", 3)
+            .unwrap();
+        assert_eq!(second.id, first.id, "replacing keeps the record id");
+        let hosts = r.load_known_hosts(4).unwrap();
+        assert_eq!(hosts.len(), 1);
+        assert_eq!(hosts[0].fingerprint, "SHA256:new");
+
+        r.forget_known_host(first.id, 5).unwrap();
+        assert_eq!(r.find_known_host("db01", 22, 6).unwrap(), None);
+    }
+
+    #[test]
+    fn known_hosts_are_encrypted_at_rest() {
+        let mut r = repo();
+        let k = r
+            .trust_host("very-secret-host", 22, "ssh-ed25519", "SHA256:abc", 1)
+            .unwrap();
+        let row = r.store().get(k.id).unwrap().unwrap();
+        assert_eq!(row.rtype, RTYPE_KNOWN_HOST);
+        let needle = b"very-secret-host";
+        assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
+    }
+}
```

In `crates/core-store/src/lib.rs`, export the constant:

```diff
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index a818aa6..b32c68a 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -9,7 +9,8 @@ mod store;
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
-    LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_NODE,
+    LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_KNOWN_HOST,
+    RTYPE_NODE,
 };
 pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};
 pub use store::Store;
```

- [ ] **Step 5: Run the gate.**

Run: `cargo test -p halo-core-model -p halo-core-store`
Expected: all pass, with 3 new model tests and 2 new store tests. Then run the full per-task gate.

- [ ] **Step 6: Commit.**
```bash
git add crates/core-model crates/core-store
git commit -m "feat(model,store): KnownHost trust records"
```

---

### Task 2: `halo-proto-ssh` — crate, workspace setup, key files

**Files:**
- Modify: `Cargo.toml` (workspace)
- Create: `crates/proto-ssh/Cargo.toml`, `crates/proto-ssh/src/lib.rs`, `crates/proto-ssh/src/keys.rs`
- Create (generated): `crates/proto-ssh/tests/fixtures/*` (test-only keys) and `crates/proto-ssh/tests/fixtures/fingerprints.rs`

**Interfaces:**
- **Produces:** `halo_proto_ssh::{PrivateKey, PublicKey}`, re-exported from russh.
- **Produces:** `KeyError { Invalid, NeedsPassphrase, WrongPassphrase, Unsupported(String) }`.
- **Produces:** the key functions:
  - `parse_private_key(text, passphrase: Option<&str>) -> Result<PrivateKey, KeyError>`. The passphrase is used only if the key is encrypted.
  - `public_key_of(text, passphrase) -> Result<PublicKey, KeyError>`. An encrypted OpenSSH key needs no passphrase.
  - `generate_ed25519(comment) -> Zeroizing<String>`, an unencrypted OpenSSH private key.
  - `public_line(&PublicKey, comment) -> String`
  - `fingerprint(&PublicKey) -> String`, in the form `SHA256:…`
  - `key_type(&PublicKey) -> String`
- **Produces:** the workspace dependencies `russh` and `tokio`; `halo-*` path entries for `proto-ssh`, `ssh-testserver` and `session`; and `rust-version = "1.89"`.

- [ ] **Step 1: Update the workspace manifest.** In the root `Cargo.toml`:
  - Set `rust-version = "1.89"`.
  - Replace the `members` line with the list below. Later tasks add `ssh-testserver` and `session` to it.

```toml
members = [
    "crates/core-model",
    "crates/core-vault",
    "crates/core-store",
    "crates/proto-ssh",
    "crates/ffi",
]
```
After `halo-core-store = …` in `[workspace.dependencies]`, add:
```toml
halo-proto-ssh = { path = "crates/proto-ssh" }
halo-ssh-testserver = { path = "crates/ssh-testserver" }
halo-session = { path = "crates/session" }
```
At the end of `[workspace.dependencies]`, add:
```toml
# ring only: no aws-lc or OpenSSL anywhere (spec §2).
russh = { version = "0.64.1", default-features = false, features = ["ring", "rsa", "flate2"] }
tokio = { version = "1", features = ["rt", "rt-multi-thread", "net", "time", "sync", "macros", "io-util"] }
```

- [ ] **Step 2: Create the crate.** `crates/proto-ssh/Cargo.toml`. Task 4 adds the dev-dependencies.
```toml
[package]
name = "halo-proto-ssh"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
russh.workspace = true
tokio.workspace = true
thiserror.workspace = true
zeroize.workspace = true
rand.workspace = true
```
`crates/proto-ssh/src/lib.rs`:
```rust
//! SSH client for Halo: connect, host-key check, sign-in, PTY shell, and key files.
#![forbid(unsafe_code)]

pub mod keys;

pub use keys::{
    fingerprint, generate_ed25519, key_type, parse_private_key, public_key_of, public_line,
    KeyError,
};
pub use russh::keys::{PrivateKey, PublicKey};
```

- [ ] **Step 3: Generate the test-only key fixtures.** They are random, so every checkout's fixtures differ. The tests compare against the recorded `fingerprints.rs`. Run this from the repository root:
```bash
F=crates/proto-ssh/tests/fixtures
mkdir -p $F
gen() { ssh-keygen -q -C "halo-test-fixture" "$@"; }
gen -t ed25519 -N '' -f $F/ed25519
gen -t ed25519 -N 'fixture-pass' -f $F/ed25519_enc
gen -t ecdsa -b 256 -N '' -f $F/ecdsa
gen -t rsa -b 2048 -N '' -f $F/rsa
gen -t rsa -b 2048 -m PEM -N '' -f $F/rsa_pkcs1
gen -t rsa -b 2048 -m PKCS8 -N '' -f $F/rsa_pkcs8
gen -t ecdsa -b 256 -m PEM -N '' -f $F/ecdsa_sec1
gen -t rsa -b 2048 -m PEM -N 'fixture-pass' -f $F/rsa_pkcs1_enc
{
  echo "// Generated with \`ssh-keygen -lf <name>.pub\`. These are TEST-ONLY keys."
  for n in ed25519 ed25519_enc ecdsa rsa rsa_pkcs1 rsa_pkcs8 ecdsa_sec1 rsa_pkcs1_enc; do
    fp=$(ssh-keygen -lf $F/$n.pub | awk '{print $2}')
    echo "const FP_$(echo $n | tr a-z A-Z): &str = \"$fp\";"
  done
} > $F/fingerprints.rs
head -1 $F/rsa_pkcs1 $F/rsa_pkcs8 $F/ecdsa_sec1
```
Expected: 8 private keys, 8 `.pub` files and `fingerprints.rs` with 8 `const` lines. The `head` output shows `BEGIN RSA PRIVATE KEY`, `BEGIN PRIVATE KEY` and `BEGIN EC PRIVATE KEY`.

- [ ] **Step 4: Write the failing tests.** Create `crates/proto-ssh/src/keys.rs` containing only the test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    include!("../tests/fixtures/fingerprints.rs");

    const PASS: &str = "fixture-pass";

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn parses_every_fixture_with_the_right_fingerprint() {
        let fixtures: &[(&str, Option<&str>, &str, &str)] = &[
            ("ed25519", None, "ssh-ed25519", FP_ED25519),
            ("ed25519_enc", Some(PASS), "ssh-ed25519", FP_ED25519_ENC),
            ("ecdsa", None, "ecdsa-sha2-nistp256", FP_ECDSA),
            ("rsa", None, "ssh-rsa", FP_RSA),
            ("rsa_pkcs1", None, "ssh-rsa", FP_RSA_PKCS1),
            ("rsa_pkcs8", None, "ssh-rsa", FP_RSA_PKCS8),
            ("ecdsa_sec1", None, "ecdsa-sha2-nistp256", FP_ECDSA_SEC1),
            ("rsa_pkcs1_enc", Some(PASS), "ssh-rsa", FP_RSA_PKCS1_ENC),
        ];
        for (name, pass, ktype, fp) in fixtures {
            let key =
                parse_private_key(&fixture(name), *pass).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(fingerprint(key.public_key()), *fp, "{name}");
            assert_eq!(key_type(key.public_key()), *ktype, "{name}");
        }
    }

    #[test]
    fn a_passphrase_on_a_plain_key_is_ignored() {
        for name in ["ed25519", "rsa_pkcs8", "ecdsa_sec1"] {
            assert!(
                parse_private_key(&fixture(name), Some("unused")).is_ok(),
                "{name}"
            );
        }
    }

    #[test]
    fn encrypted_keys_need_the_right_passphrase() {
        for name in ["ed25519_enc", "rsa_pkcs1_enc"] {
            let text = fixture(name);
            assert_eq!(
                parse_private_key(&text, None).err(),
                Some(KeyError::NeedsPassphrase)
            );
            assert_eq!(
                parse_private_key(&text, Some("")).err(),
                Some(KeyError::NeedsPassphrase)
            );
            assert_eq!(
                parse_private_key(&text, Some("wrong")).err(),
                Some(KeyError::WrongPassphrase)
            );
        }
    }

    #[test]
    fn garbage_is_invalid() {
        assert_eq!(
            parse_private_key("hello", None).err(),
            Some(KeyError::Invalid)
        );
        let truncated =
            "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n";
        assert_eq!(
            parse_private_key(truncated, None).err(),
            Some(KeyError::Invalid)
        );
    }

    #[test]
    fn unsupported_algorithms_are_named() {
        let e = russh::keys::Error::UnsupportedKeyType {
            key_type_string: "ssh-dss".into(),
            key_type_raw: b"ssh-dss".to_vec(),
        };
        assert_eq!(classify(e), KeyError::Unsupported("ssh-dss".into()));
    }

    #[test]
    fn public_key_of_an_encrypted_openssh_key_needs_no_passphrase() {
        let public = public_key_of(&fixture("ed25519_enc"), None).unwrap();
        assert_eq!(fingerprint(&public), FP_ED25519_ENC);
        // PEM keeps the public key inside the encrypted part.
        assert_eq!(
            public_key_of(&fixture("rsa_pkcs1_enc"), None).err(),
            Some(KeyError::NeedsPassphrase)
        );
        let public = public_key_of(&fixture("rsa_pkcs1_enc"), Some(PASS)).unwrap();
        assert_eq!(fingerprint(&public), FP_RSA_PKCS1_ENC);
    }

    #[test]
    fn generated_keys_roundtrip() {
        let text = generate_ed25519("me@halo");
        assert!(text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        let key = parse_private_key(&text, None).unwrap();
        assert_eq!(key_type(key.public_key()), "ssh-ed25519");
        let line = public_line(key.public_key(), "laptop");
        assert!(line.starts_with("ssh-ed25519 AAAA"), "{line}");
        assert!(line.ends_with(" laptop"), "{line}");
        assert!(fingerprint(key.public_key()).starts_with("SHA256:"));
        assert_ne!(
            *generate_ed25519("x"),
            *generate_ed25519("x"),
            "keys are random"
        );
    }
}
```

Run: `cargo build --workspace` (this updates `Cargo.lock`), then `cargo test -p halo-proto-ssh`.
Expected: compile errors for the missing functions.

- [ ] **Step 5: Implement.** Put this above the test module in `keys.rs`:

```rust
use rand::RngCore;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{HashAlg, PrivateKey, PublicKey};
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("not a private key Halo can read")]
    Invalid,
    #[error("the key is encrypted; a passphrase is needed")]
    NeedsPassphrase,
    #[error("wrong passphrase for the key")]
    WrongPassphrase,
    #[error("unsupported key type {0}")]
    Unsupported(String),
}

/// Parses an OpenSSH or PEM (PKCS#1, PKCS#8, SEC1) private key.
///
/// The passphrase is only used when the key is encrypted: some PEM parsers
/// reject a passphrase on a plain key, so the key is tried without one first.
pub fn parse_private_key(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, KeyError> {
    match russh::keys::decode_secret_key(text, None) {
        Ok(key) => Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) => match passphrase {
            None | Some("") => Err(KeyError::NeedsPassphrase),
            // Each format reports a wrong passphrase differently (a crypto,
            // padding or DER error), so any failure here counts as one.
            Some(p) => {
                russh::keys::decode_secret_key(text, Some(p)).map_err(|_| KeyError::WrongPassphrase)
            }
        },
        Err(e) => Err(classify(e)),
    }
}

fn classify(e: russh::keys::Error) -> KeyError {
    match e {
        russh::keys::Error::UnsupportedKeyType {
            key_type_string, ..
        } => KeyError::Unsupported(key_type_string),
        russh::keys::Error::UnknownAlgorithm(oid) => KeyError::Unsupported(oid.to_string()),
        russh::keys::Error::SshKey(russh::keys::ssh_key::Error::AlgorithmUnknown) => {
            KeyError::Unsupported("unknown".into())
        }
        _ => KeyError::Invalid,
    }
}

/// The public half of a stored key. An encrypted OpenSSH key carries its
/// public key in the clear, so it needs no passphrase.
pub fn public_key_of(text: &str, passphrase: Option<&str>) -> Result<PublicKey, KeyError> {
    match parse_private_key(text, passphrase) {
        Ok(key) => Ok(key.public_key().clone()),
        Err(KeyError::NeedsPassphrase | KeyError::WrongPassphrase) => {
            PrivateKey::from_openssh(text)
                .map(|k| k.public_key().clone())
                .map_err(|_| KeyError::NeedsPassphrase)
        }
        Err(e) => Err(e),
    }
}

/// A new Ed25519 key as unencrypted OpenSSH text. The vault encrypts it at rest.
pub fn generate_ed25519(comment: &str) -> Zeroizing<String> {
    let mut seed = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    key.set_comment(comment);
    key.to_openssh(LineEnding::LF)
        .expect("an Ed25519 key always encodes")
}

/// `ssh-ed25519 AAAA… comment`, for pasting into `authorized_keys`.
pub fn public_line(key: &PublicKey, comment: &str) -> String {
    let mut key = key.clone();
    key.set_comment(comment);
    key.to_openssh()
        .expect("a parsed public key always encodes")
}

/// `SHA256:<base64>`, matching `ssh-keygen -l`.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// The SSH algorithm name, e.g. `ssh-ed25519` or `ecdsa-sha2-nistp256`.
pub fn key_type(key: &PublicKey) -> String {
    key.algorithm().as_str().to_owned()
}
```

- [ ] **Step 6: Run the tests.**

Run: `cargo test -p halo-proto-ssh`
Expected: 7 passed. Then run the full per-task gate.

- [ ] **Step 7: Commit.**
```bash
git add Cargo.toml Cargo.lock crates/proto-ssh
git commit -m "feat(proto-ssh): crate, key parsing/generation/fingerprints; MSRV 1.89"
```

---

### Task 3: `halo-ssh-testserver` — in-process SSH server and `test-sshd`

**Files:**
- Modify: `Cargo.toml` (add `"crates/ssh-testserver"` to `members`, after `"crates/proto-ssh"`)
- Create: `crates/ssh-testserver/Cargo.toml`, `src/lib.rs`, `src/bin/test-sshd.rs`, `tests/smoke.rs`

**Interfaces:**
- **Produces** a test-only API:
  - `TestUser { name, password, kbd_only, otp, key }`, with constructors `password(name, pw)`, `kbd_only(name, pw)`, `otp(name, pw, code)` and `key(name, PublicKey)`.
  - `random_key() -> PrivateKey`.
  - `TestServer::start(users).await`, which binds `127.0.0.1:0`, and `TestServer::start_on(addr, users).await -> io::Result<_>`.
  - `TestServer` methods: `port()`, `host_key() -> PublicKey`, `rotate_host_key() -> PublicKey`, `set_accepting(bool)`, `drop_connections()` (cuts every TCP stream), and `log() -> ServerLog { connections, terms, sizes, received }`.
- **Server behaviour:**
  - The shell sends `welcome\r\n`.
  - It echoes every byte it receives.
  - A line `exit` or `exit N` (ended by `\r` or `\n`) ends the shell with that status.
  - `kbd_only` users get one non-echoing `Password: ` prompt.
  - `otp` users get `Password: ` plus an echoing `Code: ` prompt, in a keyboard-interactive round named `Test sign-in`.
- **Produces** the `test-sshd [--port N]` binary (default 2222, `127.0.0.1` only). Its users are `halo`/`halo-test`, and `halo-otp`/`halo-test` with code `123456`.

- [ ] **Step 1: Write the smoke tests.** Create `crates/ssh-testserver/Cargo.toml`:

```toml
[package]
name = "halo-ssh-testserver"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true
description = "In-process SSH server for Halo's tests, and the test-sshd binary for UI tests. Never shipped."

[dependencies]
russh.workspace = true
tokio.workspace = true
rand.workspace = true
zeroize.workspace = true

[[bin]]
name = "test-sshd"
path = "src/bin/test-sshd.rs"
```

Create `crates/ssh-testserver/tests/smoke.rs`:

```rust
//! Drives the test server with a bare russh client, so later crates can rely on it.

use std::sync::Arc;

use halo_ssh_testserver::{random_key, TestServer, TestUser};
use russh::client::{self, Handle};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::ChannelMsg;

struct AcceptAll;

impl client::Handler for AcceptAll {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

async fn connect(server: &TestServer) -> Handle<AcceptAll> {
    client::connect(
        Arc::new(client::Config::default()),
        ("127.0.0.1", server.port()),
        AcceptAll,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn password_shell_echo_resize_and_exit_status() {
    let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
    let mut h = connect(&server).await;
    assert!(!h
        .authenticate_password("alice", "nope")
        .await
        .unwrap()
        .success());
    assert!(h
        .authenticate_password("alice", "pw")
        .await
        .unwrap()
        .success());

    let channel = h.channel_open_session().await.unwrap();
    channel
        .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
        .await
        .unwrap();
    channel.request_shell(true).await.unwrap();
    let (mut read, write) = channel.split();
    write.window_change(100, 30, 0, 0).await.unwrap();
    write.data_bytes(&b"hi\rexit 3\r"[..]).await.unwrap();

    let mut out = Vec::new();
    let mut status = None;
    while let Some(msg) = read.wait().await {
        match msg {
            ChannelMsg::Data { data } => out.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    assert_eq!(String::from_utf8_lossy(&out), "welcome\r\nhi\rexit 3\r");
    assert_eq!(status, Some(3));
    let log = server.log();
    assert_eq!(log.terms, vec!["xterm-256color".to_owned()]);
    assert_eq!(log.sizes, vec![(80, 24), (100, 30)]);
    assert_eq!(log.connections, 1);
}

#[tokio::test]
async fn keys_kbd_only_and_otp_users() {
    let key = random_key();
    let server = TestServer::start(vec![
        TestUser::key("kim", key.public_key().clone()),
        TestUser::kbd_only("kay", "pw"),
        TestUser::otp("otto", "pw", "123"),
    ])
    .await;

    let mut h = connect(&server).await;
    let signed = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    assert!(h
        .authenticate_publickey("kim", signed)
        .await
        .unwrap()
        .success());

    let mut h = connect(&server).await;
    assert!(!h
        .authenticate_password("kay", "pw")
        .await
        .unwrap()
        .success());
    let r = h
        .authenticate_keyboard_interactive_start("kay", None)
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::InfoRequest { ref prompts, .. }
            if prompts.len() == 1 && !prompts[0].echo
    ));
    let r = h
        .authenticate_keyboard_interactive_respond(vec!["pw".into()])
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::Success
    ));

    let mut h = connect(&server).await;
    let r = h
        .authenticate_keyboard_interactive_start("otto", None)
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::InfoRequest { ref prompts, .. }
            if prompts.len() == 2 && prompts[1].echo
    ));
    let r = h
        .authenticate_keyboard_interactive_respond(vec!["pw".into(), "123".into()])
        .await
        .unwrap();
    assert!(matches!(
        r,
        client::KeyboardInteractiveAuthResponse::Success
    ));
}

#[tokio::test]
async fn refusing_and_dropping_connections() {
    let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
    let mut h = connect(&server).await;
    assert!(h
        .authenticate_password("alice", "pw")
        .await
        .unwrap()
        .success());
    let mut channel = h.channel_open_session().await.unwrap();
    server.drop_connections();
    // The stream ends without a Close message.
    while let Some(msg) = channel.wait().await {
        assert!(!matches!(msg, ChannelMsg::Close));
    }

    server.set_accepting(false);
    let refused = client::connect(
        Arc::new(client::Config::default()),
        ("127.0.0.1", server.port()),
        AcceptAll,
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(server.log().connections, 1);
}

#[tokio::test]
async fn rotating_the_host_key_affects_new_connections() {
    let server = TestServer::start(vec![]).await;
    let before = server.host_key();
    let after = server.rotate_host_key();
    assert_ne!(before, after);
    assert_eq!(server.host_key(), after);
}
```

Add the member, then run `cargo build --workspace` to update the lock file.
Expected: compile errors, because the library doesn't exist yet.

- [ ] **Step 2: Implement the server.** Create `crates/ssh-testserver/src/lib.rs`. The duplex pipe matters: russh runs each session on its own task, so aborting a wrapper task wouldn't close the socket.

```rust
//! A scriptable SSH server for tests. TEST-ONLY: accepts fixed passwords and
//! keys, echoes whatever it receives, and never touches the real system.
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::RngCore;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;

/// A user the server accepts. Combine the constructors' fields as needed.
#[derive(Debug, Clone, Default)]
pub struct TestUser {
    pub name: String,
    pub password: Option<String>,
    /// Refuse the `password` method; accept the password only through
    /// keyboard-interactive, as a single non-echoing "Password: " prompt.
    pub kbd_only: bool,
    /// Keyboard-interactive asks for "Password: " and then "Code: " (echoed)
    /// in one round, and the `password` method is refused.
    pub otp: Option<String>,
    pub key: Option<PublicKey>,
}

impl TestUser {
    pub fn password(name: &str, password: &str) -> Self {
        Self {
            name: name.into(),
            password: Some(password.into()),
            ..Self::default()
        }
    }

    pub fn kbd_only(name: &str, password: &str) -> Self {
        Self {
            kbd_only: true,
            ..Self::password(name, password)
        }
    }

    pub fn otp(name: &str, password: &str, code: &str) -> Self {
        Self {
            otp: Some(code.into()),
            ..Self::password(name, password)
        }
    }

    pub fn key(name: &str, key: PublicKey) -> Self {
        Self {
            name: name.into(),
            key: Some(key),
            ..Self::default()
        }
    }
}

/// What the server saw, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerLog {
    /// TCP connections accepted while accepting was on.
    pub connections: u32,
    /// Terminal types from PTY requests.
    pub terms: Vec<String>,
    /// `(cols, rows)` from PTY requests and window changes, in order.
    pub sizes: Vec<(u32, u32)>,
    /// Every byte received on session channels.
    pub received: Vec<u8>,
}

struct State {
    users: Vec<TestUser>,
    host_key: Mutex<PrivateKey>,
    accepting: AtomicBool,
    sessions: Mutex<Vec<AbortHandle>>,
    log: Mutex<ServerLog>,
}

pub struct TestServer {
    port: u16,
    state: Arc<State>,
    accept_loop: AbortHandle,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.accept_loop.abort();
        self.drop_connections();
    }
}

/// A random Ed25519 key, for host keys and test users.
pub fn random_key() -> PrivateKey {
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    PrivateKey::from(Ed25519Keypair::from_seed(&seed))
}

impl TestServer {
    /// Starts on `127.0.0.1` with a random free port.
    pub async fn start(users: Vec<TestUser>) -> TestServer {
        Self::start_on("127.0.0.1:0", users)
            .await
            .expect("bind a local port")
    }

    pub async fn start_on(addr: &str, users: Vec<TestUser>) -> std::io::Result<TestServer> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State {
            users,
            host_key: Mutex::new(random_key()),
            accepting: AtomicBool::new(true),
            sessions: Mutex::new(Vec::new()),
            log: Mutex::new(ServerLog::default()),
        });
        let accept_state = state.clone();
        let accept_loop = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if !accept_state.accepting.load(Ordering::SeqCst) {
                    drop(stream);
                    continue;
                }
                lock(&accept_state.log).connections += 1;
                let config = Arc::new(config(lock(&accept_state.host_key).clone()));
                let handler = Handler {
                    state: accept_state.clone(),
                    kbd_round: 0,
                    lines: HashMap::new(),
                };
                // russh runs the session on its own task, so the socket goes
                // through a pipe this server can cut to simulate a lost network.
                let (ours, theirs) = tokio::io::duplex(64 * 1024);
                let pipe = tokio::spawn(async move {
                    let (mut tcp, mut ours) = (stream, ours);
                    let _ = tokio::io::copy_bidirectional(&mut tcp, &mut ours).await;
                });
                tokio::spawn(async move {
                    if let Ok(running) = server::run_stream(config, theirs, handler).await {
                        let _ = running.await;
                    }
                });
                lock(&accept_state.sessions).push(pipe.abort_handle());
            }
        })
        .abort_handle();
        Ok(TestServer {
            port,
            state,
            accept_loop,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn host_key(&self) -> PublicKey {
        lock(&self.state.host_key).public_key().clone()
    }

    /// New connections see a new host key; returns it.
    pub fn rotate_host_key(&self) -> PublicKey {
        let key = random_key();
        let public = key.public_key().clone();
        *lock(&self.state.host_key) = key;
        public
    }

    /// When off, new TCP connections are closed straight away.
    pub fn set_accepting(&self, accepting: bool) {
        self.state.accepting.store(accepting, Ordering::SeqCst);
    }

    /// Cuts every live connection: clients see their TCP stream end.
    pub fn drop_connections(&self) {
        for session in lock(&self.state.sessions).drain(..) {
            session.abort();
        }
    }

    pub fn log(&self) -> ServerLog {
        lock(&self.state.log).clone()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn config(host_key: PrivateKey) -> server::Config {
    let mut methods = MethodSet::empty();
    methods.push(MethodKind::PublicKey);
    methods.push(MethodKind::Password);
    methods.push(MethodKind::KeyboardInteractive);
    server::Config {
        keys: vec![host_key],
        methods,
        // Tests retry sign-in; the default 1 s rejection delay slows them down.
        auth_rejection_time: Duration::from_millis(10),
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: None,
        ..Default::default()
    }
}

struct Handler {
    state: Arc<State>,
    kbd_round: u8,
    /// Partial input line per channel, for `exit`.
    lines: HashMap<ChannelId, Vec<u8>>,
}

impl Handler {
    fn user(&self, name: &str) -> Option<&TestUser> {
        self.state.users.iter().find(|u| u.name == name)
    }
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let ok = self.user(user).is_some_and(|u| {
            !u.kbd_only && u.otp.is_none() && u.password.as_deref() == Some(password)
        });
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_publickey(&mut self, user: &str, key: &PublicKey) -> Result<Auth, Self::Error> {
        let ok = self
            .user(user)
            .and_then(|u| u.key.as_ref())
            .is_some_and(|k| k.key_data() == key.key_data());
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let Some(u) = self.user(user).cloned() else {
            return Ok(Auth::reject());
        };
        let Some(password) = u.password.clone() else {
            return Ok(Auth::reject());
        };
        if self.kbd_round == 0 {
            self.kbd_round = 1;
            let mut prompts = vec![(Cow::Borrowed("Password: "), false)];
            if u.otp.is_some() {
                prompts.push((Cow::Borrowed("Code: "), true));
            }
            return Ok(Auth::Partial {
                name: Cow::Borrowed("Test sign-in"),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(prompts),
            });
        }
        self.kbd_round = 0;
        let answers: Vec<Vec<u8>> = response
            .map(|r| r.map(|b| b.to_vec()).collect())
            .unwrap_or_default();
        let mut expected = vec![password.into_bytes()];
        if let Some(code) = u.otp {
            expected.push(code.into_bytes());
        }
        Ok(if answers == expected {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        {
            let mut log = lock(&self.state.log);
            log.terms.push(term.to_owned());
            log.sizes.push((cols, rows));
        }
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, &b"welcome\r\n"[..])?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        lock(&self.state.log).sizes.push((cols, rows));
        Ok(())
    }

    /// Echoes input. A line `exit` or `exit N` ends the shell with that status.
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        lock(&self.state.log).received.extend_from_slice(data);
        session.data(channel, data.to_vec())?;
        let line = self.lines.entry(channel).or_default();
        for &b in data {
            if b != b'\r' && b != b'\n' {
                line.push(b);
                continue;
            }
            let text = String::from_utf8_lossy(line).trim().to_owned();
            line.clear();
            let status = match text.strip_prefix("exit") {
                Some("") => Some(0),
                Some(rest) => rest.trim().parse::<u32>().ok(),
                None => None,
            };
            if let Some(status) = status {
                session.exit_status_request(channel, status)?;
                session.eof(channel)?;
                session.close(channel)?;
                break;
            }
        }
        Ok(())
    }
}
```

Create `crates/ssh-testserver/src/bin/test-sshd.rs`:

```rust
//! TEST-ONLY SSH server for Halo's UI tests: `test-sshd [--port N]` (default 2222).
//! Listens on 127.0.0.1 only. User `halo`, password `halo-test`; also `halo-otp`
//! with password `halo-test` and code `123456`. Echoes input; `exit` ends the shell.

use halo_ssh_testserver::{TestServer, TestUser};

#[tokio::main]
async fn main() {
    let mut port: u16 = 2222;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port needs a number");
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let server = TestServer::start_on(
        &format!("127.0.0.1:{port}"),
        vec![
            TestUser::password("halo", "halo-test"),
            TestUser::otp("halo-otp", "halo-test", "123456"),
        ],
    )
    .await
    .expect("bind the test port");
    println!(
        "test-sshd listening on 127.0.0.1:{} host key {}",
        server.port(),
        server.host_key().fingerprint(russh::keys::HashAlg::Sha256)
    );
    std::future::pending::<()>().await;
}
```

- [ ] **Step 3: Run the tests and the binary.**

Run: `cargo test -p halo-ssh-testserver`
Expected: 4 passed.

Run: `cargo build -p halo-ssh-testserver --bin test-sshd && (./target/debug/test-sshd --port 0 & P=$!; sleep 2; kill $P)`
Expected: `test-sshd listening on 127.0.0.1:<port> host key SHA256:…`.

Then run the full per-task gate.

- [ ] **Step 4: Commit.**
```bash
git add Cargo.toml Cargo.lock crates/ssh-testserver
git commit -m "test: in-process SSH test server and test-sshd binary"
```

---

### Task 4: `halo-proto-ssh` — connect, host-key check, shell

**Files:**
- Create: `crates/proto-ssh/src/error.rs`, `src/client.rs`, `src/shell.rs`, `tests/client.rs`
- Modify: `crates/proto-ssh/Cargo.toml`, `crates/proto-ssh/src/lib.rs`

**Interfaces:**
- **Consumes:** `keys::{fingerprint, key_type}` (Task 2); `halo-ssh-testserver` (Task 3, a dev-dependency).
- **Produces:** `SshError { Dns, Refused, Timeout, Unreachable, Lost, HostKeyRejected, Unsupported(String), Protocol(String) }`, with `From<io::Error>` and `From<russh::Error>`.
- **Produces:** `HostKeyInfo { key_type, fingerprint }` and `HostKeyInfo::of(&PublicKey)`.
- **Produces:** `BoxFuture<'a, T>`, and the trait `HostKeyCheck: Send + Sync + 'static { fn check(&self, HostKeyInfo) -> BoxFuture<'_, bool> }`.
- **Produces:** `ConnectParams { host, port, keepalive: Option<Duration>, timeout: Duration }`, with `ConnectParams::new(host, port)` (keepalive 30 s, timeout 15 s).
- **Produces:** `connect(&ConnectParams, Arc<dyn HostKeyCheck>) -> Result<Connection, SshError>`. The timeout stops once the host-key check starts.
- **Produces:** `Connection` methods:
  - `auth_password(&mut, user, pw) -> Result<bool>`
  - `auth_key(&mut, user, PrivateKey) -> Result<bool>`
  - `kbd_start(&mut, user) -> Result<KbdStep>`
  - `kbd_respond(&mut, Vec<String>) -> Result<KbdStep>`
  - `open_shell(self, term, cols, rows) -> Result<(ShellReader, ShellWriter)>`
- **Produces:** `KbdStep { Success, Failure, Questions { name, instructions, prompts: Vec<KbdPrompt { text, echo }> } }`.
- **Produces:** `ShellReader::next(&mut) -> ShellEvent { Data(Vec<u8>), Closed { exit_status }, Lost }`. It is cancel-safe.
- **Produces:** `ShellWriter` methods `write(&self, &[u8])`, `resize(&self, cols, rows)` and `close(&self)`. It owns the connection.

- [ ] **Step 1: Write the failing integration tests.** Append the dev-dependency to `crates/proto-ssh/Cargo.toml`:
```toml

[dev-dependencies]
halo-ssh-testserver.workspace = true
```
Create `crates/proto-ssh/tests/client.rs`:

```rust
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_proto_ssh::{
    connect, fingerprint, BoxFuture, ConnectParams, HostKeyCheck, HostKeyInfo, ShellEvent, SshError,
};
use halo_ssh_testserver::{TestServer, TestUser};

struct Recorder {
    accept: bool,
    delay: Duration,
    seen: Mutex<Vec<HostKeyInfo>>,
}

impl Recorder {
    fn new(accept: bool) -> Arc<Self> {
        Self::slow(accept, Duration::ZERO)
    }

    fn slow(accept: bool, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            accept,
            delay,
            seen: Mutex::new(Vec::new()),
        })
    }
}

impl HostKeyCheck for Recorder {
    fn check(&self, key: HostKeyInfo) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            self.seen.lock().unwrap().push(key);
            self.accept
        })
    }
}

fn params(port: u16) -> ConnectParams {
    ConnectParams::new("127.0.0.1", port)
}

async fn alice() -> TestServer {
    TestServer::start(vec![TestUser::password("alice", "pw")]).await
}

#[tokio::test]
async fn the_check_sees_the_servers_key_and_can_reject_it() {
    let server = alice().await;
    let check = Recorder::new(false);
    let err = connect(&params(server.port()), check.clone()).await.err();
    assert_eq!(err, Some(SshError::HostKeyRejected));
    let seen = check.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].fingerprint, fingerprint(&server.host_key()));
    assert_eq!(seen[0].key_type, "ssh-ed25519");
}

#[tokio::test]
async fn password_shell_resize_and_exit_status() {
    let server = alice().await;
    let mut conn = connect(&params(server.port()), Recorder::new(true))
        .await
        .unwrap();
    assert!(!conn.auth_password("alice", "wrong").await.unwrap());
    assert!(conn.auth_password("alice", "pw").await.unwrap());
    let (mut reader, writer) = conn.open_shell("xterm-256color", 80, 24).await.unwrap();
    assert_eq!(
        reader.next().await,
        ShellEvent::Data(b"welcome\r\n".to_vec())
    );

    writer.resize(120, 40).await.unwrap();
    writer.write(b"hi\r").await.unwrap();
    assert_eq!(reader.next().await, ShellEvent::Data(b"hi\r".to_vec()));
    writer.write(b"exit 3\r").await.unwrap();
    let mut end = reader.next().await;
    while matches!(end, ShellEvent::Data(_)) {
        end = reader.next().await;
    }
    assert_eq!(
        end,
        ShellEvent::Closed {
            exit_status: Some(3)
        }
    );
    assert_eq!(server.log().sizes, vec![(80, 24), (120, 40)]);
    assert_eq!(server.log().terms, vec!["xterm-256color".to_owned()]);
}

#[tokio::test]
async fn a_cut_connection_is_lost() {
    let server = alice().await;
    let mut conn = connect(&params(server.port()), Recorder::new(true))
        .await
        .unwrap();
    assert!(conn.auth_password("alice", "pw").await.unwrap());
    let (mut reader, _writer) = conn.open_shell("xterm", 80, 24).await.unwrap();
    assert!(matches!(reader.next().await, ShellEvent::Data(_)));
    server.drop_connections();
    assert_eq!(reader.next().await, ShellEvent::Lost);
}

#[tokio::test]
async fn closing_disconnects() {
    let server = alice().await;
    let mut conn = connect(&params(server.port()), Recorder::new(true))
        .await
        .unwrap();
    assert!(conn.auth_password("alice", "pw").await.unwrap());
    let (mut reader, writer) = conn.open_shell("xterm", 80, 24).await.unwrap();
    writer.close().await;
    loop {
        match reader.next().await {
            ShellEvent::Data(_) => continue,
            end => {
                assert!(matches!(end, ShellEvent::Closed { .. } | ShellEvent::Lost));
                break;
            }
        }
    }
}

#[tokio::test]
async fn a_closed_port_is_refused() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let err = connect(&params(port), Recorder::new(true)).await.err();
    assert_eq!(err, Some(SshError::Refused));
}

#[tokio::test]
async fn an_unknown_name_is_a_dns_error() {
    let err = connect(
        &ConnectParams::new("halo-test.invalid", 22),
        Recorder::new(true),
    )
    .await
    .err();
    assert_eq!(err, Some(SshError::Dns));
}

#[tokio::test]
async fn a_silent_server_times_out() {
    // The kernel completes the TCP handshake from the backlog; nothing ever speaks SSH.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut p = params(listener.local_addr().unwrap().port());
    p.timeout = Duration::from_millis(200);
    let err = connect(&p, Recorder::new(true)).await.err();
    assert_eq!(err, Some(SshError::Timeout));
}

#[tokio::test]
async fn a_slow_host_key_decision_does_not_time_out() {
    let server = alice().await;
    let mut p = params(server.port());
    p.timeout = Duration::from_millis(200);
    let conn = connect(&p, Recorder::slow(true, Duration::from_millis(600))).await;
    assert!(conn.is_ok());
}
```

Run: `cargo test -p halo-proto-ssh --test client`
Expected: compile errors for the missing `connect`, `ConnectParams` and the others.

- [ ] **Step 2: Implement errors.** Create `crates/proto-ssh/src/error.rs`:

```rust
use std::io;

/// Why an SSH connection failed or ended. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SshError {
    #[error("couldn't find the host")]
    Dns,
    #[error("connection refused")]
    Refused,
    #[error("timed out")]
    Timeout,
    #[error("network unreachable")]
    Unreachable,
    #[error("connection lost")]
    Lost,
    #[error("the host key wasn't trusted")]
    HostKeyRejected,
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("SSH protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for SshError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => SshError::Refused,
            io::ErrorKind::TimedOut => SshError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                SshError::Unreachable
            }
            _ => SshError::Lost,
        }
    }
}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        use russh::Error as E;
        match e {
            E::UnknownKey => SshError::HostKeyRejected,
            E::NoCommonAlgo { .. } => SshError::Unsupported(e.to_string()),
            E::IO(io) => io.into(),
            E::KeepaliveTimeout
            | E::InactivityTimeout
            | E::ConnectionTimeout
            | E::HUP
            | E::Disconnect
            | E::SendError
            | E::RecvError => SshError::Lost,
            other => SshError::Protocol(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, SshError::Refused),
            (io::ErrorKind::TimedOut, SshError::Timeout),
            (io::ErrorKind::NetworkUnreachable, SshError::Unreachable),
            (io::ErrorKind::HostUnreachable, SshError::Unreachable),
            (io::ErrorKind::UnexpectedEof, SshError::Lost),
            (io::ErrorKind::ConnectionReset, SshError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(SshError::from(io::Error::from(kind)), expected, "{kind:?}");
        }
    }

    #[test]
    fn russh_errors_are_classified() {
        assert_eq!(
            SshError::from(russh::Error::UnknownKey),
            SshError::HostKeyRejected
        );
        assert_eq!(
            SshError::from(russh::Error::KeepaliveTimeout),
            SshError::Lost
        );
        assert_eq!(SshError::from(russh::Error::Disconnect), SshError::Lost);
        assert!(matches!(
            SshError::from(russh::Error::Inconsistent),
            SshError::Protocol(_)
        ));
    }
}
```

- [ ] **Step 3: Implement the client.** Create `crates/proto-ssh/src/client.rs`:

```rust
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use russh::client;
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{sleep_until, timeout_at, Instant};

use crate::keys::{fingerprint, key_type};
use crate::shell::{ShellReader, ShellWriter};
use crate::SshError;

/// The server's host key, as the user sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyInfo {
    pub key_type: String,
    pub fingerprint: String,
}

impl HostKeyInfo {
    pub fn of(key: &PublicKey) -> Self {
        Self {
            key_type: key_type(key),
            fingerprint: fingerprint(key),
        }
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Decides whether to trust the server's host key. It may take as long as it
/// likes (it can wait for the user); the connect timeout is paused meanwhile.
pub trait HostKeyCheck: Send + Sync + 'static {
    fn check(&self, key: HostKeyInfo) -> BoxFuture<'_, bool>;
}

#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Keepalive interval; three missed replies end the connection.
    pub keepalive: Option<Duration>,
    /// Covers name lookup, TCP connect, and the handshake up to the host-key check.
    pub timeout: Duration,
}

impl ConnectParams {
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            keepalive: Some(Duration::from_secs(30)),
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }
}

pub(crate) struct ClientHandler {
    check: Arc<dyn HostKeyCheck>,
    reached_check: watch::Sender<bool>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let _ = self.reached_check.send(true);
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        Ok(self.check.check(HostKeyInfo::of(&key)).await)
    }
}

/// An SSH connection that has passed the host-key check, ready to sign in.
pub struct Connection {
    handle: client::Handle<ClientHandler>,
}

/// One keyboard-interactive question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KbdPrompt {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KbdStep {
    Success,
    Failure,
    Questions {
        name: String,
        instructions: String,
        prompts: Vec<KbdPrompt>,
    },
}

impl From<client::KeyboardInteractiveAuthResponse> for KbdStep {
    fn from(r: client::KeyboardInteractiveAuthResponse) -> Self {
        match r {
            client::KeyboardInteractiveAuthResponse::Success => KbdStep::Success,
            client::KeyboardInteractiveAuthResponse::Failure { .. } => KbdStep::Failure,
            client::KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => KbdStep::Questions {
                name,
                instructions,
                prompts: prompts
                    .into_iter()
                    .map(|p| KbdPrompt {
                        text: p.prompt,
                        echo: p.echo,
                    })
                    .collect(),
            },
        }
    }
}

/// Opens TCP and runs the SSH handshake, asking `check` about the host key.
pub async fn connect(
    params: &ConnectParams,
    check: Arc<dyn HostKeyCheck>,
) -> Result<Connection, SshError> {
    let deadline = Instant::now() + params.timeout;
    let addrs: Vec<SocketAddr> = match timeout_at(
        deadline,
        tokio::net::lookup_host((params.host.as_str(), params.port)),
    )
    .await
    {
        Err(_) => return Err(SshError::Timeout),
        Ok(Err(_)) => return Err(SshError::Dns),
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(SshError::Dns);
    }
    let mut last = SshError::Unreachable;
    let mut stream = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(SshError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                stream = Some(s);
                break;
            }
        }
    }
    let stream = stream.ok_or(last)?;
    let _ = stream.set_nodelay(true);

    let config = Arc::new(client::Config {
        keepalive_interval: params.keepalive,
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    });
    let (reached_tx, mut reached_rx) = watch::channel(false);
    let handler = ClientHandler {
        check,
        reached_check: reached_tx,
    };
    let handshake = client::connect_stream(config, stream, handler);
    tokio::pin!(handshake);
    let timer = sleep_until(deadline);
    tokio::pin!(timer);
    loop {
        tokio::select! {
            biased;
            r = &mut handshake => return r.map(|handle| Connection { handle }).map_err(SshError::from),
            // Once the host-key check starts, the user may take their time.
            _ = &mut timer, if !*reached_rx.borrow() => return Err(SshError::Timeout),
            _ = reached_rx.changed(), if !*reached_rx.borrow() => {}
        }
    }
}

impl Connection {
    pub async fn auth_password(&mut self, user: &str, password: &str) -> Result<bool, SshError> {
        Ok(self
            .handle
            .authenticate_password(user, password)
            .await?
            .success())
    }

    pub async fn auth_key(&mut self, user: &str, key: PrivateKey) -> Result<bool, SshError> {
        // No server-sig-algs extension: assume a modern server (rsa-sha2-256).
        let hash = self
            .handle
            .best_supported_rsa_hash()
            .await?
            .unwrap_or(Some(HashAlg::Sha256));
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        Ok(self
            .handle
            .authenticate_publickey(user, key)
            .await?
            .success())
    }

    pub async fn kbd_start(&mut self, user: &str) -> Result<KbdStep, SshError> {
        Ok(self
            .handle
            .authenticate_keyboard_interactive_start(user, None)
            .await?
            .into())
    }

    pub async fn kbd_respond(&mut self, answers: Vec<String>) -> Result<KbdStep, SshError> {
        Ok(self
            .handle
            .authenticate_keyboard_interactive_respond(answers)
            .await?
            .into())
    }

    /// Requests a PTY and a shell. Call only after signing in.
    pub async fn open_shell(
        self,
        term: &str,
        cols: u32,
        rows: u32,
    ) -> Result<(ShellReader, ShellWriter), SshError> {
        let channel = self.handle.channel_open_session().await?;
        channel
            .request_pty(true, term, cols, rows, 0, 0, &[])
            .await?;
        channel.request_shell(true).await?;
        let (read, write) = channel.split();
        Ok((ShellReader::new(read), ShellWriter::new(write, self.handle)))
    }
}
```

- [ ] **Step 4: Implement the shell.** Create `crates/proto-ssh/src/shell.rs`:

```rust
use russh::client::{self, Msg};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};

use crate::client::ClientHandler;
use crate::SshError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// Terminal output (stdout and stderr together, as a terminal shows them).
    Data(Vec<u8>),
    /// The server closed the shell, e.g. after `exit`.
    Closed { exit_status: Option<u32> },
    /// The connection dropped without the shell closing.
    Lost,
}

pub struct ShellReader {
    read: ChannelReadHalf,
    exit_status: Option<u32>,
}

impl ShellReader {
    pub(crate) fn new(read: ChannelReadHalf) -> Self {
        Self {
            read,
            exit_status: None,
        }
    }

    /// The next event. Cancel-safe: dropping the future loses nothing.
    pub async fn next(&mut self) -> ShellEvent {
        loop {
            match self.read.wait().await {
                Some(ChannelMsg::Data { data }) => return ShellEvent::Data(data.to_vec()),
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    return ShellEvent::Data(data.to_vec())
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.exit_status = Some(exit_status)
                }
                Some(ChannelMsg::Close) => {
                    return ShellEvent::Closed {
                        exit_status: self.exit_status,
                    }
                }
                Some(_) => {}
                None if self.exit_status.is_some() => {
                    return ShellEvent::Closed {
                        exit_status: self.exit_status,
                    }
                }
                None => return ShellEvent::Lost,
            }
        }
    }
}

/// Writes to the shell. Owns the connection: dropping it disconnects.
pub struct ShellWriter {
    write: ChannelWriteHalf<Msg>,
    handle: client::Handle<ClientHandler>,
}

impl ShellWriter {
    pub(crate) fn new(write: ChannelWriteHalf<Msg>, handle: client::Handle<ClientHandler>) -> Self {
        Self { write, handle }
    }

    pub async fn write(&self, data: &[u8]) -> Result<(), SshError> {
        Ok(self.write.data_bytes(data.to_vec()).await?)
    }

    pub async fn resize(&self, cols: u32, rows: u32) -> Result<(), SshError> {
        Ok(self.write.window_change(cols, rows, 0, 0).await?)
    }

    /// Closes the shell and disconnects politely.
    pub async fn close(&self) {
        let _ = self.write.close().await;
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}
```

- [ ] **Step 5: Export them.** Replace `crates/proto-ssh/src/lib.rs` with:
```rust
//! SSH client for Halo: connect, host-key check, sign-in, PTY shell, and key files.
#![forbid(unsafe_code)]

mod client;
mod error;
pub mod keys;
mod shell;

pub use client::{
    connect, BoxFuture, ConnectParams, Connection, HostKeyCheck, HostKeyInfo, KbdPrompt, KbdStep,
};
pub use error::SshError;
pub use keys::{
    fingerprint, generate_ed25519, key_type, parse_private_key, public_key_of, public_line,
    KeyError,
};
pub use russh::keys::{PrivateKey, PublicKey};
pub use shell::{ShellEvent, ShellReader, ShellWriter};
```

- [ ] **Step 6: Run the tests.**

Run: `cargo test -p halo-proto-ssh`
Expected: 9 unit tests and 8 `client` tests pass. Then run the full per-task gate.

- [ ] **Step 7: Commit.**
```bash
git add Cargo.lock crates/proto-ssh
git commit -m "feat(proto-ssh): connect with host-key check, timeouts, PTY shell"
```

---

### Task 5: `halo-proto-ssh` — sign-in sequencing

**Files:**
- Create: `crates/proto-ssh/src/auth.rs`, `crates/proto-ssh/tests/auth.rs`
- Modify: `crates/proto-ssh/Cargo.toml` (add `zeroize.workspace = true` under `[dev-dependencies]`), `crates/proto-ssh/src/lib.rs`

**Interfaces:**
- **Consumes:** `Connection`, `KbdStep`, `KbdPrompt` and `BoxFuture` (Task 4); `parse_private_key` and `KeyError` (Task 2).
- **Produces:** `Secret = Zeroizing<String>`.
- **Produces:** `SavedCredential { name, username, secret: SavedSecret }` with a redacting `Debug`, and `SavedSecret { Password(Secret), Key { private_key, passphrase: Option<Secret> } }`.
- **Produces:** `Typed { Password { username, password }, KeyPassphrase(Secret) }` with a redacting `Debug`.
- **Produces:** `PromptReason { Missing, Rejected }`.
- **Produces:** the trait `Prompter: Send`, whose methods all return `BoxFuture`, and `None` means cancelled:
  - `username_password(hint, reason) -> Option<(String, Secret)>`
  - `key_passphrase(key_name, reason) -> Option<Secret>`
  - `kbd_interactive(name, instructions, Vec<KbdPrompt>) -> Option<Vec<Secret>>`
- **Produces:** `NoPrompts`, which cancels every prompt.
- **Produces:** `AuthOutcome { Success { typed: Option<Typed> }, Failed, Cancelled }`.
- **Produces:** `authenticate(&mut Connection, saved: Option<&SavedCredential>, retained: Option<&Typed>, &mut dyn Prompter) -> Result<AuthOutcome, SshError>`, with these rules:
  - Try the retained answer, else the saved credential, without asking. A missing key passphrase is asked for once, plus one `Rejected` retry.
  - If nothing was tried, ask `Missing`.
  - After a refusal, ask `Rejected`, at most once.
  - A password also answers a lone non-echoing keyboard-interactive prompt. Other questions go to `kbd_interactive`.

- [ ] **Step 1: Write the failing tests.** Create `crates/proto-ssh/tests/auth.rs`:

```rust
use std::collections::VecDeque;
use std::sync::Arc;

use halo_proto_ssh::{
    authenticate, connect, parse_private_key, AuthOutcome, BoxFuture, ConnectParams, Connection,
    HostKeyCheck, HostKeyInfo, KbdPrompt, NoPrompts, PromptReason, Prompter, SavedCredential,
    SavedSecret, Secret, Typed,
};
use halo_ssh_testserver::{TestServer, TestUser};
use zeroize::Zeroizing;

struct TrustAll;

impl HostKeyCheck for TrustAll {
    fn check(&self, _: HostKeyInfo) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
}

/// Answers prompts from queues and records what was asked.
#[derive(Default)]
struct Script {
    logins: VecDeque<Option<(&'static str, &'static str)>>,
    passphrases: VecDeque<Option<&'static str>>,
    kbd: VecDeque<Option<Vec<&'static str>>>,
    asked: Vec<String>,
}

impl Prompter for Script {
    fn username_password(
        &mut self,
        hint: Option<String>,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>> {
        self.asked
            .push(format!("login {reason:?} {}", hint.unwrap_or_default()));
        let answer = self.logins.pop_front().expect("unexpected login prompt");
        Box::pin(async move { answer.map(|(u, p)| (u.to_owned(), secret(p))) })
    }

    fn key_passphrase(
        &mut self,
        key_name: String,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<Secret>> {
        self.asked.push(format!("passphrase {reason:?} {key_name}"));
        let answer = self
            .passphrases
            .pop_front()
            .expect("unexpected passphrase prompt");
        Box::pin(async move { answer.map(secret) })
    }

    fn kbd_interactive(
        &mut self,
        name: String,
        _instructions: String,
        prompts: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>> {
        let texts: Vec<String> = prompts.iter().map(|p| p.text.clone()).collect();
        self.asked.push(format!("kbd {name}: {}", texts.join("|")));
        let answer = self.kbd.pop_front().expect("unexpected kbd prompt");
        Box::pin(async move { answer.map(|a| a.into_iter().map(secret).collect()) })
    }
}

fn secret(s: &str) -> Secret {
    Zeroizing::new(s.to_owned())
}

fn password(user: &str, pw: &str) -> SavedCredential {
    SavedCredential {
        name: "saved".into(),
        username: user.into(),
        secret: SavedSecret::Password(secret(pw)),
    }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn key_credential(fixture_name: &str, passphrase: Option<&str>) -> SavedCredential {
    SavedCredential {
        name: "laptop key".into(),
        username: "kim".into(),
        secret: SavedSecret::Key {
            private_key: secret(&fixture(fixture_name)),
            passphrase: passphrase.map(secret),
        },
    }
}

async fn server() -> TestServer {
    let enc = parse_private_key(&fixture("ed25519_enc"), Some("fixture-pass")).unwrap();
    TestServer::start(vec![
        TestUser::password("alice", "pw"),
        TestUser::kbd_only("kay", "pw"),
        TestUser::otp("otto", "pw", "123"),
        TestUser::key("kim", enc.public_key().clone()),
    ])
    .await
}

async fn conn(server: &TestServer) -> Connection {
    connect(
        &ConnectParams::new("127.0.0.1", server.port()),
        Arc::new(TrustAll),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_saved_password_signs_in_without_asking() {
    let s = server().await;
    let mut script = Script::default();
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("alice", "pw")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });
    assert!(script.asked.is_empty());
}

#[tokio::test]
async fn a_rejected_saved_password_asks_once_with_the_username() {
    let s = server().await;
    let mut script = Script {
        logins: [Some(("alice", "pw"))].into(),
        ..Script::default()
    };
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("alice", "old")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        AuthOutcome::Success {
            typed: Some(Typed::Password {
                username: "alice".into(),
                password: secret("pw"),
            })
        }
    );
    assert_eq!(script.asked, vec!["login Rejected alice"]);

    let mut script = Script {
        logins: [Some(("alice", "still-wrong"))].into(),
        ..Script::default()
    };
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("alice", "old")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Failed);
    assert_eq!(script.asked.len(), 1, "only one re-prompt");
}

#[tokio::test]
async fn nothing_saved_asks_missing_then_rejected_once() {
    let s = server().await;
    let mut script = Script {
        logins: [Some(("alice", "wrong")), Some(("alice", "pw"))].into(),
        ..Script::default()
    };
    let out = authenticate(&mut conn(&s).await, None, None, &mut script)
        .await
        .unwrap();
    assert!(matches!(out, AuthOutcome::Success { typed: Some(_) }));
    assert_eq!(script.asked, vec!["login Missing ", "login Rejected alice"]);

    let mut script = Script {
        logins: [None].into(),
        ..Script::default()
    };
    let out = authenticate(&mut conn(&s).await, None, None, &mut script)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Cancelled);
}

#[tokio::test]
async fn a_password_also_answers_a_lone_keyboard_interactive_prompt() {
    let s = server().await;
    let mut script = Script::default();
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("kay", "pw")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });
    assert!(script.asked.is_empty());
}

#[tokio::test]
async fn other_keyboard_interactive_questions_go_to_the_user() {
    let s = server().await;
    let mut script = Script {
        kbd: [Some(vec!["pw", "123"])].into(),
        ..Script::default()
    };
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("otto", "pw")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });
    assert_eq!(script.asked, vec!["kbd Test sign-in: Password: |Code: "]);
}

#[tokio::test]
async fn keys_sign_in_and_ask_for_a_missing_passphrase() {
    let s = server().await;
    let mut script = Script::default();
    let saved = key_credential("ed25519_enc", Some("fixture-pass"));
    let out = authenticate(&mut conn(&s).await, Some(&saved), None, &mut script)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });

    let mut script = Script {
        passphrases: [Some("nope"), Some("fixture-pass")].into(),
        ..Script::default()
    };
    let saved = key_credential("ed25519_enc", None);
    let out = authenticate(&mut conn(&s).await, Some(&saved), None, &mut script)
        .await
        .unwrap();
    assert_eq!(
        out,
        AuthOutcome::Success {
            typed: Some(Typed::KeyPassphrase(secret("fixture-pass")))
        }
    );
    assert_eq!(
        script.asked,
        vec![
            "passphrase Missing laptop key",
            "passphrase Rejected laptop key"
        ]
    );
}

#[tokio::test]
async fn a_refused_key_falls_back_to_a_password_prompt() {
    let s = server().await;
    let mut saved = key_credential("ed25519", None);
    saved.username = "alice".into();
    let mut script = Script {
        logins: [Some(("alice", "pw"))].into(),
        ..Script::default()
    };
    let out = authenticate(&mut conn(&s).await, Some(&saved), None, &mut script)
        .await
        .unwrap();
    assert!(matches!(
        out,
        AuthOutcome::Success {
            typed: Some(Typed::Password { .. })
        }
    ));
    assert_eq!(script.asked, vec!["login Rejected alice"]);
}

#[tokio::test]
async fn retained_answers_are_reused_without_prompts() {
    let s = server().await;
    let retained = Typed::Password {
        username: "alice".into(),
        password: secret("pw"),
    };
    let out = authenticate(&mut conn(&s).await, None, Some(&retained), &mut NoPrompts)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });

    let saved = key_credential("ed25519_enc", None);
    let retained = Typed::KeyPassphrase(secret("fixture-pass"));
    let out = authenticate(
        &mut conn(&s).await,
        Some(&saved),
        Some(&retained),
        &mut NoPrompts,
    )
    .await
    .unwrap();
    assert!(matches!(out, AuthOutcome::Success { .. }));

    let out = authenticate(&mut conn(&s).await, None, None, &mut NoPrompts)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Cancelled);
}

#[test]
fn debug_output_hides_secrets() {
    let saved = password("alice", "hunter2");
    let typed = Typed::Password {
        username: "alice".into(),
        password: secret("hunter2"),
    };
    for text in [format!("{saved:?}"), format!("{typed:?}")] {
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("alice"), "{text}");
    }
}
```

Run: `cargo test -p halo-proto-ssh --test auth`
Expected: compile errors for the missing `authenticate` and the other items.

- [ ] **Step 2: Implement.** Create `crates/proto-ssh/src/auth.rs`:

```rust
use std::fmt;

use zeroize::Zeroizing;

use crate::client::{BoxFuture, Connection, KbdPrompt, KbdStep};
use crate::keys::{parse_private_key, KeyError};
use crate::{PrivateKey, SshError};

pub type Secret = Zeroizing<String>;

/// A credential from the vault.
#[derive(Clone)]
pub struct SavedCredential {
    /// Shown when asking for the key's passphrase.
    pub name: String,
    pub username: String,
    pub secret: SavedSecret,
}

#[derive(Clone)]
pub enum SavedSecret {
    Password(Secret),
    Key {
        private_key: Secret,
        passphrase: Option<Secret>,
    },
}

impl fmt::Debug for SavedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.secret {
            SavedSecret::Password(_) => "Password(***)",
            SavedSecret::Key { .. } => "Key(***)",
        };
        f.debug_struct("SavedCredential")
            .field("name", &self.name)
            .field("username", &self.username)
            .field("secret", &kind)
            .finish()
    }
}

/// What the user typed into a prompt during a successful sign-in. A session
/// keeps it so reconnects don't ask again, and saves it if the user asked to.
#[derive(Clone, PartialEq, Eq)]
pub enum Typed {
    Password { username: String, password: Secret },
    KeyPassphrase(Secret),
}

impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Typed::Password { username, .. } => f
                .debug_struct("Password")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            Typed::KeyPassphrase(_) => f.write_str("KeyPassphrase(***)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptReason {
    /// Nothing usable was saved.
    Missing,
    /// What was tried was refused.
    Rejected,
}

/// Asks the user. `None` means they cancelled.
pub trait Prompter: Send {
    fn username_password(
        &mut self,
        username_hint: Option<String>,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>>;

    fn key_passphrase(
        &mut self,
        key_name: String,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<Secret>>;

    fn kbd_interactive(
        &mut self,
        name: String,
        instructions: String,
        prompts: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>>;
}

/// For reconnects: every question is cancelled, so nothing is ever shown.
pub struct NoPrompts;

impl Prompter for NoPrompts {
    fn username_password(
        &mut self,
        _: Option<String>,
        _: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>> {
        Box::pin(async { None })
    }

    fn key_passphrase(&mut self, _: String, _: PromptReason) -> BoxFuture<'_, Option<Secret>> {
        Box::pin(async { None })
    }

    fn kbd_interactive(
        &mut self,
        _: String,
        _: String,
        _: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>> {
        Box::pin(async { None })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthOutcome {
    /// `typed` is set when the user typed something that worked.
    Success {
        typed: Option<Typed>,
    },
    Failed,
    Cancelled,
}

enum Attempt {
    Password(String, Secret),
    Key(String, Box<PrivateKey>),
}

#[derive(PartialEq, Eq)]
enum Tried {
    Accepted,
    Refused,
    Cancelled,
}

enum KeyLoad {
    Key(Box<PrivateKey>),
    /// Unreadable, or the passphrase was wrong twice: fall back to a password prompt.
    Unusable,
    Cancelled,
}

/// Signs in. Order:
/// 1. `retained` (typed earlier in this session), else `saved`, without asking.
///    An encrypted key without a saved passphrase asks for it (once more if wrong).
/// 2. Otherwise, or if refused: ask for a username and password — `Missing`
///    first if nothing was tried, then at most one `Rejected` retry.
///
/// A password is tried with the `password` method and then keyboard-interactive,
/// answering a lone non-echoing prompt with it. Other questions go to the user.
pub async fn authenticate(
    conn: &mut Connection,
    saved: Option<&SavedCredential>,
    retained: Option<&Typed>,
    prompter: &mut dyn Prompter,
) -> Result<AuthOutcome, SshError> {
    let mut typed: Option<Typed> = None;
    let mut hint = saved.map(|s| s.username.clone());

    let first = match (retained, saved) {
        (Some(Typed::Password { username, password }), _) => {
            hint = Some(username.clone());
            Some(Attempt::Password(username.clone(), password.clone()))
        }
        (_, Some(s)) => match &s.secret {
            SavedSecret::Password(p) => Some(Attempt::Password(s.username.clone(), p.clone())),
            SavedSecret::Key {
                private_key,
                passphrase,
            } => {
                let pass = match retained {
                    Some(Typed::KeyPassphrase(p)) => Some(p.clone()),
                    _ => passphrase.clone(),
                };
                match load_key(private_key, pass, &s.name, prompter, &mut typed).await {
                    KeyLoad::Key(k) => Some(Attempt::Key(s.username.clone(), k)),
                    KeyLoad::Unusable => None,
                    KeyLoad::Cancelled => return Ok(AuthOutcome::Cancelled),
                }
            }
        },
        (_, None) => None,
    };

    let mut reason = PromptReason::Missing;
    if let Some(attempt) = first {
        match try_attempt(conn, attempt, prompter).await? {
            Tried::Accepted => return Ok(AuthOutcome::Success { typed }),
            Tried::Cancelled => return Ok(AuthOutcome::Cancelled),
            Tried::Refused => reason = PromptReason::Rejected,
        }
    } else if saved.is_some() {
        reason = PromptReason::Rejected;
    }

    loop {
        let Some((user, password)) = prompter.username_password(hint.clone(), reason).await else {
            return Ok(AuthOutcome::Cancelled);
        };
        hint = Some(user.clone());
        let attempt = Attempt::Password(user.clone(), password.clone());
        match try_attempt(conn, attempt, prompter).await? {
            Tried::Accepted => {
                return Ok(AuthOutcome::Success {
                    typed: Some(Typed::Password {
                        username: user,
                        password,
                    }),
                })
            }
            Tried::Cancelled => return Ok(AuthOutcome::Cancelled),
            Tried::Refused if reason == PromptReason::Rejected => return Ok(AuthOutcome::Failed),
            Tried::Refused => reason = PromptReason::Rejected,
        }
    }
}

async fn load_key(
    text: &Secret,
    passphrase: Option<Secret>,
    name: &str,
    prompter: &mut dyn Prompter,
    typed: &mut Option<Typed>,
) -> KeyLoad {
    let mut pass = passphrase;
    let mut asked_rejected = false;
    loop {
        match parse_private_key(text, pass.as_deref().map(String::as_str)) {
            Ok(key) => return KeyLoad::Key(Box::new(key)),
            Err(KeyError::Invalid | KeyError::Unsupported(_)) => return KeyLoad::Unusable,
            Err(e) => {
                let reason = if e == KeyError::NeedsPassphrase {
                    PromptReason::Missing
                } else if asked_rejected {
                    return KeyLoad::Unusable;
                } else {
                    asked_rejected = true;
                    PromptReason::Rejected
                };
                match prompter.key_passphrase(name.to_owned(), reason).await {
                    None => return KeyLoad::Cancelled,
                    Some(p) => {
                        *typed = Some(Typed::KeyPassphrase(p.clone()));
                        pass = Some(p);
                    }
                }
            }
        }
    }
}

async fn try_attempt(
    conn: &mut Connection,
    attempt: Attempt,
    prompter: &mut dyn Prompter,
) -> Result<Tried, SshError> {
    let (user, password) = match attempt {
        Attempt::Key(user, key) => {
            return Ok(if conn.auth_key(&user, *key).await? {
                Tried::Accepted
            } else {
                Tried::Refused
            })
        }
        Attempt::Password(user, password) => (user, password),
    };
    if conn.auth_password(&user, &password).await? {
        return Ok(Tried::Accepted);
    }
    let mut password_sent = false;
    let mut step = conn.kbd_start(&user).await?;
    loop {
        step = match step {
            KbdStep::Success => return Ok(Tried::Accepted),
            KbdStep::Failure => return Ok(Tried::Refused),
            KbdStep::Questions { prompts, .. } if prompts.is_empty() => {
                conn.kbd_respond(Vec::new()).await?
            }
            KbdStep::Questions { prompts, .. } if prompts.len() == 1 && !prompts[0].echo => {
                // Asked again for the lone password: it was wrong.
                if password_sent {
                    return Ok(Tried::Refused);
                }
                password_sent = true;
                conn.kbd_respond(vec![password.to_string()]).await?
            }
            KbdStep::Questions {
                name,
                instructions,
                prompts,
            } => {
                let count = prompts.len();
                match prompter.kbd_interactive(name, instructions, prompts).await {
                    None => return Ok(Tried::Cancelled),
                    Some(answers) if answers.len() == count => {
                        conn.kbd_respond(answers.iter().map(|a| a.to_string()).collect())
                            .await?
                    }
                    Some(_) => return Ok(Tried::Refused),
                }
            }
        };
    }
}
```

In `crates/proto-ssh/src/lib.rs`, add `mod auth;` before `mod client;`, and add this before `pub use client::{…}`:
```rust
pub use auth::{
    authenticate, AuthOutcome, NoPrompts, PromptReason, Prompter, SavedCredential, SavedSecret,
    Secret, Typed,
};
```

- [ ] **Step 3: Run the tests.**

Run: `cargo test -p halo-proto-ssh`
Expected: 9 `auth` tests pass, along with the earlier ones. Then run the full per-task gate.

- [ ] **Step 4: Commit.**
```bash
git add Cargo.lock crates/proto-ssh
git commit -m "feat(proto-ssh): sign-in sequencing with prompts and retained answers"
```

---

### Task 6: `halo-session` — events, event queue, prompts

**Files:**
- Modify: `Cargo.toml` (add `"crates/session"` to `members`, after `"crates/ssh-testserver"`)
- Create: `crates/session/Cargo.toml`, `src/lib.rs`, `src/events.rs`, `src/queue.rs`, `src/prompts.rs`

**Interfaces:**
- **Consumes:** `halo_proto_ssh::PromptReason` (Task 5), which is re-exported.
- **Produces:** `TermSize { cols, rows }`, with `TermSize::new(c, r)` (a zero becomes 80×24) and `TermSize::DEFAULT`.
- **Produces:** `SessionState { Connecting, Authenticating, Connected, Reconnecting { attempt, next_retry_secs } }`.
- **Produces:** `NetworkKind { Dns, Refused, Timeout, Unreachable, Lost }`.
- **Produces:** `CloseReason { Network(NetworkKind), AuthFailed, TrustRejected, HostKeyChanged, Unsupported(String), RemoteClosed { exit_status }, UserClosed, Internal(String) }`.
- **Produces:** `TrustKind { New, Changed { old_fingerprint } }`.
- **Produces:** `CredentialPromptKind { UsernamePassword { username_hint }, KeyPassphrase { key_name } }`.
- **Produces:** `KbdQuestion { text, echo }`.
- **Produces:** `SessionEvent` with these variants: `State`, `Output(Vec<u8>)`, `Reconnected { at_ms }`, `TrustPrompt { … }`, `CredentialPrompt { … }`, `KbdInteractivePrompt { … }` and `Closed(CloseReason)`.
- **Produces:** `CredentialAnswer { username, secret: Zeroizing<String>, save }`, with a redacting `Debug`.
- **Produces:** `EventQueue`:
  - `push`, `push_output` (merges into chunks of up to `OUTPUT_CHUNK` = 64 KiB), `close(reason) -> bool` (only the first call counts) and `is_closed`;
  - `async next()`, which returns `Closed` forever after closing;
  - `has_room()` and `async wait_for_room()`, against `MAX_BACKLOG` = 1 MiB.
- **Produces:** `Prompts::new(Arc<EventQueue>)`:
  - `async trust(TrustRequest) -> bool`
  - `async credential(CredentialRequest) -> Option<CredentialAnswer>`
  - `async kbd(name, instructions, Vec<KbdQuestion>) -> Option<Vec<Zeroizing<String>>>`
  - `answer_trust`, `answer_credential` and `answer_kbd`. These ignore unknown ids and answers of the wrong kind.
  - `pending_count()`
- **Produces:** the request records `TrustRequest { host, port, key_type, fingerprint, kind }` and `CredentialRequest { kind, reason, can_save, saving_replaces }`.

- [ ] **Step 1: Create the crate.** `crates/session/Cargo.toml`:

```toml
[package]
name = "halo-session"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
halo-proto-ssh.workspace = true
tokio.workspace = true
thiserror.workspace = true
zeroize.workspace = true

[dev-dependencies]
halo-ssh-testserver.workspace = true
tokio = { workspace = true, features = ["test-util"] }
```

`crates/session/src/lib.rs`. Tasks 7 and 8 add to it.
```rust
//! Halo's session layer: one task per open connection, a pulled event stream
//! for the UI, prompts, reconnects. Protocol-agnostic behind `Driver`.
#![forbid(unsafe_code)]

mod events;
mod prompts;
mod queue;

pub use events::{
    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
    SessionEvent, SessionState, TermSize, TrustKind,
};
pub use prompts::{CredentialRequest, Prompts, TrustRequest};
pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
```

- [ ] **Step 2: Write `events.rs`.** It holds plain types and their tests. Create `crates/session/src/events.rs`:

```rust
use std::fmt;

use zeroize::Zeroizing;

/// Terminal size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub cols: u32,
    pub rows: u32,
}

impl TermSize {
    pub const DEFAULT: TermSize = TermSize { cols: 80, rows: 24 };

    /// Zero sizes (a view that hasn't laid out yet) become 80×24.
    pub fn new(cols: u32, rows: u32) -> Self {
        if cols == 0 || rows == 0 {
            Self::DEFAULT
        } else {
            Self { cols, rows }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Connecting,
    Authenticating,
    Connected,
    Reconnecting { attempt: u32, next_retry_secs: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkKind {
    Dns,
    Refused,
    Timeout,
    Unreachable,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    Network(NetworkKind),
    AuthFailed,
    TrustRejected,
    HostKeyChanged,
    Unsupported(String),
    RemoteClosed { exit_status: Option<u32> },
    UserClosed,
    Internal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustKind {
    New,
    Changed { old_fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialPromptKind {
    UsernamePassword { username_hint: Option<String> },
    KeyPassphrase { key_name: String },
}

pub use halo_proto_ssh::PromptReason;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KbdQuestion {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    State(SessionState),
    Output(Vec<u8>),
    /// A reconnect succeeded: the shell is new. `at_ms` is Unix time.
    Reconnected {
        at_ms: i64,
    },
    TrustPrompt {
        prompt_id: u64,
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
        kind: TrustKind,
    },
    CredentialPrompt {
        prompt_id: u64,
        kind: CredentialPromptKind,
        reason: PromptReason,
        can_save: bool,
        saving_replaces: bool,
    },
    KbdInteractivePrompt {
        prompt_id: u64,
        name: String,
        instructions: String,
        prompts: Vec<KbdQuestion>,
    },
    Closed(CloseReason),
}

/// The user's answer to a credential prompt. For a key passphrase, `username` is ignored.
#[derive(Clone)]
pub struct CredentialAnswer {
    pub username: String,
    pub secret: Zeroizing<String>,
    pub save: bool,
}

impl fmt::Debug for CredentialAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialAnswer")
            .field("username", &self.username)
            .field("secret", &"***")
            .field("save", &self.save)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_sizes_fall_back_to_80_by_24() {
        assert_eq!(TermSize::new(0, 0), TermSize::DEFAULT);
        assert_eq!(TermSize::new(120, 0), TermSize::DEFAULT);
        assert_eq!(
            TermSize::new(120, 40),
            TermSize {
                cols: 120,
                rows: 40
            }
        );
    }

    #[test]
    fn answers_hide_the_secret() {
        let a = CredentialAnswer {
            username: "alice".into(),
            secret: Zeroizing::new("hunter2".into()),
            save: true,
        };
        let text = format!("{a:?}");
        assert!(!text.contains("hunter2"));
        assert!(text.contains("alice"));
    }
}
```

- [ ] **Step 3: Write the queue tests first.** Create `crates/session/src/queue.rs` containing only its test module:

```rust
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::events::SessionState;

    fn output(e: SessionEvent) -> Vec<u8> {
        match e {
            SessionEvent::Output(b) => b,
            other => panic!("expected output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn events_arrive_in_order_and_output_merges() {
        let q = EventQueue::new();
        q.push(SessionEvent::State(SessionState::Connected));
        q.push_output(b"ab");
        q.push_output(b"cd");
        q.push(SessionEvent::State(SessionState::Connecting));
        q.push_output(b"ef");
        assert_eq!(q.next().await, SessionEvent::State(SessionState::Connected));
        assert_eq!(output(q.next().await), b"abcd");
        assert_eq!(
            q.next().await,
            SessionEvent::State(SessionState::Connecting)
        );
        assert_eq!(output(q.next().await), b"ef");
    }

    #[tokio::test]
    async fn output_is_split_into_chunks() {
        let q = EventQueue::new();
        q.push_output(&[1u8; 100]);
        q.push_output(&vec![2u8; OUTPUT_CHUNK + 10]);
        let first = output(q.next().await);
        assert_eq!(first.len(), OUTPUT_CHUNK);
        assert_eq!(&first[..100], &[1u8; 100]);
        assert_eq!(output(q.next().await).len(), 110);
    }

    #[tokio::test]
    async fn closed_is_final_and_repeats() {
        let q = EventQueue::new();
        q.push_output(b"bye");
        assert!(q.close(CloseReason::UserClosed));
        assert!(!q.close(CloseReason::AuthFailed));
        q.push_output(b"ignored");
        q.push(SessionEvent::State(SessionState::Connected));
        assert_eq!(output(q.next().await), b"bye");
        for _ in 0..3 {
            assert_eq!(
                q.next().await,
                SessionEvent::Closed(CloseReason::UserClosed)
            );
        }
        assert!(q.is_closed());
    }

    #[tokio::test]
    async fn backlog_pauses_until_the_ui_catches_up() {
        let q = Arc::new(EventQueue::new());
        q.push_output(&vec![0u8; MAX_BACKLOG + 1]);
        assert!(!q.has_room());
        let waiter = tokio::spawn({
            let q = q.clone();
            async move { q.wait_for_room().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());
        q.next().await;
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("room after one pull")
            .unwrap();
        assert!(q.has_room());
    }

    #[tokio::test]
    async fn next_waits_for_a_push() {
        let q = Arc::new(EventQueue::new());
        let reader = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        q.push_output(b"x");
        assert_eq!(output(reader.await.unwrap()), b"x");
    }
}
```

Run: `cargo build --workspace`, then `cargo test -p halo-session`.
Expected: compile errors, because `EventQueue` isn't defined.

- [ ] **Step 4: Implement the queue.** Put this above the test module in `queue.rs`:

```rust
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use tokio::sync::Notify;

use crate::events::{CloseReason, SessionEvent};

/// Largest `Output` event handed to the UI in one pull.
pub const OUTPUT_CHUNK: usize = 64 * 1024;
/// Above this many undelivered output bytes, the session stops reading the
/// connection, so SSH flow control pushes back on the server.
pub const MAX_BACKLOG: usize = 1024 * 1024;

/// Events waiting for the UI. Consecutive output is merged into chunks of up
/// to [`OUTPUT_CHUNK`] bytes. After `Closed`, nothing more is accepted and
/// every pull returns `Closed` again.
#[derive(Default)]
pub struct EventQueue {
    inner: Mutex<Inner>,
    ready: Notify,
    drained: Notify,
}

#[derive(Default)]
struct Inner {
    events: VecDeque<SessionEvent>,
    backlog: usize,
    closed: Option<CloseReason>,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push(&self, event: SessionEvent) {
        let mut inner = self.lock();
        if inner.closed.is_some() {
            return;
        }
        inner.events.push_back(event);
        drop(inner);
        self.ready.notify_one();
    }

    pub fn push_output(&self, mut bytes: &[u8]) {
        let mut inner = self.lock();
        if inner.closed.is_some() || bytes.is_empty() {
            return;
        }
        inner.backlog += bytes.len();
        while !bytes.is_empty() {
            let room = match inner.events.back() {
                Some(SessionEvent::Output(last)) => OUTPUT_CHUNK - last.len(),
                _ => 0,
            };
            if room == 0 {
                let take = bytes.len().min(OUTPUT_CHUNK);
                inner
                    .events
                    .push_back(SessionEvent::Output(bytes[..take].to_vec()));
                bytes = &bytes[take..];
            } else if let Some(SessionEvent::Output(last)) = inner.events.back_mut() {
                let take = bytes.len().min(room);
                last.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
            }
        }
        drop(inner);
        self.ready.notify_one();
    }

    /// Queues the final `Closed` event. Only the first call has any effect;
    /// returns whether this call closed the queue.
    pub fn close(&self, reason: CloseReason) -> bool {
        let mut inner = self.lock();
        if inner.closed.is_some() {
            return false;
        }
        inner.closed = Some(reason.clone());
        inner.events.push_back(SessionEvent::Closed(reason));
        drop(inner);
        self.ready.notify_one();
        true
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed.is_some()
    }

    /// The next event, waiting for one if needed.
    pub async fn next(&self) -> SessionEvent {
        loop {
            {
                let mut inner = self.lock();
                if let Some(event) = inner.events.pop_front() {
                    if let SessionEvent::Output(bytes) = &event {
                        inner.backlog -= bytes.len();
                        self.drained.notify_one();
                    }
                    return event;
                }
                if let Some(reason) = &inner.closed {
                    return SessionEvent::Closed(reason.clone());
                }
            }
            self.ready.notified().await;
        }
    }

    pub fn has_room(&self) -> bool {
        self.lock().backlog <= MAX_BACKLOG
    }

    /// Returns once the output backlog is at or below [`MAX_BACKLOG`].
    pub async fn wait_for_room(&self) {
        while !self.has_room() {
            self.drained.notified().await;
        }
    }
}
```

- [ ] **Step 5: Write the prompt tests first.** Create `crates/session/src/prompts.rs` containing only its test module:

```rust
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn setup() -> (Arc<EventQueue>, Arc<Prompts>) {
        let queue = Arc::new(EventQueue::new());
        let prompts = Arc::new(Prompts::new(queue.clone()));
        (queue, prompts)
    }

    fn trust_request() -> TrustRequest {
        TrustRequest {
            host: "db01".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            kind: TrustKind::New,
        }
    }

    #[tokio::test]
    async fn a_trust_prompt_round_trips() {
        let (queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.trust(trust_request()).await }
        });
        let SessionEvent::TrustPrompt {
            prompt_id, host, ..
        } = queue.next().await
        else {
            panic!("expected a trust prompt");
        };
        assert_eq!(host, "db01");
        prompts.answer_credential(prompt_id, None); // wrong kind: ignored
        prompts.answer_trust(prompt_id + 100, false); // unknown id: ignored
        prompts.answer_trust(prompt_id, true);
        assert!(waiter.await.unwrap());
        assert_eq!(prompts.pending_count(), 0);
    }

    #[tokio::test]
    async fn credential_and_kbd_answers_arrive() {
        let (queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move {
                prompts
                    .credential(CredentialRequest {
                        kind: CredentialPromptKind::UsernamePassword {
                            username_hint: None,
                        },
                        reason: PromptReason::Missing,
                        can_save: true,
                        saving_replaces: false,
                    })
                    .await
            }
        });
        let SessionEvent::CredentialPrompt {
            prompt_id,
            can_save,
            ..
        } = queue.next().await
        else {
            panic!("expected a credential prompt");
        };
        assert!(can_save);
        prompts.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: "alice".into(),
                secret: Zeroizing::new("pw".into()),
                save: true,
            }),
        );
        let answer = waiter.await.unwrap().unwrap();
        assert_eq!(answer.username, "alice");
        assert!(answer.save);

        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.kbd("OTP".into(), String::new(), Vec::new()).await }
        });
        let SessionEvent::KbdInteractivePrompt { prompt_id, .. } = queue.next().await else {
            panic!("expected a kbd prompt");
        };
        prompts.answer_kbd(prompt_id, Some(vec!["123".into()]));
        let answers = waiter.await.unwrap().unwrap();
        assert_eq!(answers[0].as_str(), "123");
    }

    #[tokio::test]
    async fn a_dropped_waiter_forgets_its_prompt() {
        let (_queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.trust(trust_request()).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(prompts.pending_count(), 1);
        waiter.abort();
        let _ = waiter.await;
        assert_eq!(prompts.pending_count(), 0);
    }
}
```

Run: `cargo test -p halo-session`
Expected: compile errors, because `Prompts` isn't defined.

- [ ] **Step 6: Implement the prompts.** Put this above the test module in `prompts.rs`:

```rust
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::events::{
    CredentialAnswer, CredentialPromptKind, KbdQuestion, PromptReason, SessionEvent, TrustKind,
};
use crate::queue::EventQueue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRequest {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub kind: TrustKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRequest {
    pub kind: CredentialPromptKind,
    pub reason: PromptReason,
    pub can_save: bool,
    pub saving_replaces: bool,
}

enum Pending {
    Trust(oneshot::Sender<bool>),
    Credential(oneshot::Sender<Option<CredentialAnswer>>),
    Kbd(oneshot::Sender<Option<Vec<Zeroizing<String>>>>),
}

/// Turns a question into a prompt event and waits for the UI's answer.
/// A prompt whose waiter goes away (the session closed) is forgotten, and
/// answers to unknown or already-answered prompts are ignored.
pub struct Prompts {
    queue: Arc<EventQueue>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
}

/// Removes a prompt when its waiter finishes or is dropped.
struct Registration<'a> {
    prompts: &'a Prompts,
    id: u64,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.prompts.lock().remove(&self.id);
    }
}

impl Prompts {
    pub fn new(queue: Arc<EventQueue>) -> Self {
        Self {
            queue,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn register(&self, pending: Pending) -> Registration<'_> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().insert(id, pending);
        Registration { prompts: self, id }
    }

    /// Prompts waiting for an answer.
    pub fn pending_count(&self) -> usize {
        self.lock().len()
    }

    /// `false` if declined or the prompt went away.
    pub async fn trust(&self, req: TrustRequest) -> bool {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Trust(tx));
        self.queue.push(SessionEvent::TrustPrompt {
            prompt_id: reg.id,
            host: req.host,
            port: req.port,
            key_type: req.key_type,
            fingerprint: req.fingerprint,
            kind: req.kind,
        });
        rx.await.unwrap_or(false)
    }

    /// `None` if cancelled.
    pub async fn credential(&self, req: CredentialRequest) -> Option<CredentialAnswer> {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Credential(tx));
        self.queue.push(SessionEvent::CredentialPrompt {
            prompt_id: reg.id,
            kind: req.kind,
            reason: req.reason,
            can_save: req.can_save,
            saving_replaces: req.saving_replaces,
        });
        rx.await.ok().flatten()
    }

    /// `None` if cancelled.
    pub async fn kbd(
        &self,
        name: String,
        instructions: String,
        prompts: Vec<KbdQuestion>,
    ) -> Option<Vec<Zeroizing<String>>> {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Kbd(tx));
        self.queue.push(SessionEvent::KbdInteractivePrompt {
            prompt_id: reg.id,
            name,
            instructions,
            prompts,
        });
        rx.await.ok().flatten()
    }

    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        let mut pending = self.lock();
        if matches!(pending.get(&prompt_id), Some(Pending::Trust(_))) {
            if let Some(Pending::Trust(tx)) = pending.remove(&prompt_id) {
                let _ = tx.send(trust);
            }
        }
    }

    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        let mut pending = self.lock();
        if matches!(pending.get(&prompt_id), Some(Pending::Credential(_))) {
            if let Some(Pending::Credential(tx)) = pending.remove(&prompt_id) {
                let _ = tx.send(answer);
            }
        }
    }

    pub fn answer_kbd(&self, prompt_id: u64, answers: Option<Vec<String>>) {
        let answers = answers.map(|a| a.into_iter().map(Zeroizing::new).collect());
        let mut pending = self.lock();
        if matches!(pending.get(&prompt_id), Some(Pending::Kbd(_))) {
            if let Some(Pending::Kbd(tx)) = pending.remove(&prompt_id) {
                let _ = tx.send(answers);
            }
        }
    }
}
```

- [ ] **Step 7: Run the tests.**

Run: `cargo test -p halo-session`
Expected: 10 passed. Then run the full per-task gate.

- [ ] **Step 8: Commit.**
```bash
git add Cargo.toml Cargo.lock crates/session
git commit -m "feat(session): events, coalescing event queue with backpressure, prompts"
```

---

### Task 7: `halo-session` — driver trait, state machine, manager

**Files:**
- Create: `crates/session/src/driver.rs`, `src/machine.rs`, `src/manager.rs`, `tests/machine.rs`
- Modify: `crates/session/src/lib.rs`

**Interfaces:**
- **Consumes:** everything from Task 6.
- **Produces:** `ConnectError { Network(NetworkKind), AuthFailed, TrustRejected, HostKeyChanged, Unsupported(String), Cancelled, Internal(String) }`, with:
  - `is_retryable()`, which is true only for `Network`;
  - `close_reason()`, which turns `Cancelled` into `UserClosed`.
- **Produces:** `ReadEvent { Data(Vec<u8>), Exited(Option<u32>), Lost }`.
- **Produces:** `ConnectCtx<'a> { prompts: &'a Arc<Prompts>, events: &'a EventQueue, size: TermSize, reconnect: bool }`.
- **Produces:** the protocol traits, all using RPITIT with `+ Send`:
  - `Driver: Send + 'static`, with associated types `Reader` and `Writer`, and `fn connect<'a>(&'a mut self, ctx: ConnectCtx<'a>) -> impl Future<Output = Result<(Reader, Writer), ConnectError>> + Send + 'a`.
  - `Reader`, with `next()`, which must be cancel-safe.
  - `Writer`, with `write(Vec<u8>)`, `resize(TermSize)` and `close()`.
- **Produces:** the `BACKOFF_SECS = [1, 2, 4, 8, 16, 30]` and `GIVE_UP_AFTER = 300 s` constants.
- **Produces:** `SessionManager`:
  - `new()` runs its own 2-worker runtime; `with_handle(Handle)` is for tests.
  - `open(driver, TermSize) -> SessionHandle`.
  - `network_changed(bool)`.
- **Produces:** `SessionHandle`, which closes the session when dropped:
  - `async next_event()`
  - `send(Vec<u8>)`, `resize(TermSize)`, `reconnect()` and `close()`
  - `answer_trust`, `answer_credential` and `answer_kbd`
- **Session lifecycle:**
  - The session starts with `State(Connecting)`.
  - A failure on the first connect closes the session, with no retry.
  - Losing the connection leads to `Reconnecting { attempt, next_retry_secs }` events, then `Reconnected` followed by `State(Connected)`.
  - The network coming back, or `reconnect()`, cuts the wait short.
  - A non-network failure while reconnecting closes the session.
  - No retry starts more than 5 minutes after the loss.
  - A resize received while connecting is applied once connected.
  - A driver panic becomes `Closed(Internal)`.

- [ ] **Step 1: Write the failing state-machine tests.** Create `crates/session/tests/machine.rs`:

```rust
//! The session state machine, driven by a scripted fake protocol on a paused clock.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_session::{
    CloseReason, ConnectCtx, ConnectError, Driver, NetworkKind, ReadEvent, Reader, SessionEvent,
    SessionHandle, SessionManager, SessionState, TermSize, TrustKind, TrustRequest, Writer,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

#[derive(Debug, Clone)]
enum Attempt {
    Ok,
    Fail(ConnectError),
    /// Ask a trust prompt; connect if trusted, else TrustRejected.
    AskTrust,
    Panic,
}

#[derive(Default)]
struct World {
    script: Mutex<VecDeque<Attempt>>,
    log: Mutex<Vec<String>>,
    /// Feeds the reader of each successful connection, newest last.
    feeds: Mutex<Vec<mpsc::UnboundedSender<ReadEvent>>>,
    taken: AtomicUsize,
}

impl World {
    fn new(script: &[Attempt]) -> Arc<Self> {
        let w = Arc::new(Self::default());
        w.script.lock().unwrap().extend(script.iter().cloned());
        w
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn feed(&self, event: ReadEvent) {
        let feeds = self.feeds.lock().unwrap();
        let _ = feeds.last().expect("no connection yet").send(event);
    }

    fn connects(&self) -> usize {
        self.log()
            .iter()
            .filter(|l| l.starts_with("connect"))
            .count()
    }
}

struct Fake(Arc<World>);
struct FakeReader(mpsc::UnboundedReceiver<ReadEvent>, Arc<World>);
struct FakeWriter(Arc<World>);

impl Driver for Fake {
    type Reader = FakeReader;
    type Writer = FakeWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(FakeReader, FakeWriter), ConnectError> {
        let w = self.0.clone();
        w.log.lock().unwrap().push(format!(
            "connect {}x{} reconnect={}",
            ctx.size.cols, ctx.size.rows, ctx.reconnect
        ));
        // An empty script keeps failing, like an unreachable server.
        let next = w
            .script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Attempt::Fail(ConnectError::Network(NetworkKind::Refused)));
        match next {
            Attempt::Fail(e) => return Err(e),
            Attempt::Panic => panic!("driver bug"),
            Attempt::AskTrust => {
                let trusted = ctx
                    .prompts
                    .trust(TrustRequest {
                        host: "db01".into(),
                        port: 22,
                        key_type: "ssh-ed25519".into(),
                        fingerprint: "SHA256:abc".into(),
                        kind: TrustKind::New,
                    })
                    .await;
                if !trusted {
                    return Err(ConnectError::TrustRejected);
                }
            }
            Attempt::Ok => {}
        }
        let (tx, rx) = mpsc::unbounded_channel();
        w.feeds.lock().unwrap().push(tx);
        Ok((FakeReader(rx, w.clone()), FakeWriter(w)))
    }
}

impl Reader for FakeReader {
    async fn next(&mut self) -> ReadEvent {
        let event = self.0.recv().await.unwrap_or(ReadEvent::Lost);
        self.1.taken.fetch_add(1, Ordering::SeqCst);
        event
    }
}

impl Writer for FakeWriter {
    async fn write(&mut self, data: Vec<u8>) {
        self.0
            .log
            .lock()
            .unwrap()
            .push(format!("write {}", String::from_utf8_lossy(&data)));
    }

    async fn resize(&mut self, size: TermSize) {
        self.0
            .log
            .lock()
            .unwrap()
            .push(format!("resize {}x{}", size.cols, size.rows));
    }

    async fn close(&mut self) {
        self.0.log.lock().unwrap().push("close".into());
    }
}

fn manager() -> SessionManager {
    SessionManager::with_handle(tokio::runtime::Handle::current())
}

fn open(m: &SessionManager, world: &Arc<World>) -> SessionHandle {
    m.open(Fake(world.clone()), TermSize::DEFAULT)
}

fn connected() -> SessionEvent {
    SessionEvent::State(SessionState::Connected)
}

fn connecting() -> SessionEvent {
    SessionEvent::State(SessionState::Connecting)
}

/// Skips output and prompts; returns the next state or close event.
async fn next_state(h: &SessionHandle) -> SessionEvent {
    loop {
        match h.next_event().await {
            e @ (SessionEvent::State(_)
            | SessionEvent::Closed(_)
            | SessionEvent::Reconnected { .. }) => return e,
            _ => continue,
        }
    }
}

/// Lets the session task run (time is paused, so this costs nothing).
async fn settle() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

#[tokio::test(start_paused = true)]
async fn relays_output_input_and_resize_then_closes() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert_eq!(h.next_event().await, connected());

    world.feed(ReadEvent::Data(b"hi".to_vec()));
    assert_eq!(h.next_event().await, SessionEvent::Output(b"hi".to_vec()));
    h.send(b"ls\r".to_vec());
    h.resize(TermSize::new(120, 40));
    h.close();
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert_eq!(
        world.log(),
        vec![
            "connect 80x24 reconnect=false",
            "write ls\r",
            "resize 120x40",
            "close"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_first_failure_closes_without_retrying() {
    let m = manager();
    let world = World::new(&[Attempt::Fail(ConnectError::Network(NetworkKind::Refused))]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Refused))
    );
    settle().await;
    assert_eq!(world.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_clean_remote_exit_does_not_reconnect() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Exited(Some(3)));
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::RemoteClosed {
            exit_status: Some(3)
        })
    );
    settle().await;
    assert_eq!(world.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn backs_off_then_gives_up_after_five_minutes() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    let lost_at = Instant::now();
    world.feed(ReadEvent::Lost);

    let mut delays = Vec::new();
    let end = loop {
        match next_state(&h).await {
            SessionEvent::State(SessionState::Reconnecting {
                attempt,
                next_retry_secs,
            }) => {
                assert_eq!(attempt as usize, delays.len() + 1);
                delays.push(next_retry_secs);
            }
            other => break other,
        }
    };
    assert_eq!(delays, vec![1, 2, 4, 8, 16, 30, 30, 30, 30, 30, 30, 30, 30]);
    assert_eq!(
        end,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Lost))
    );
    assert_eq!(lost_at.elapsed().as_secs(), 271);
    assert!(world
        .log()
        .iter()
        .skip(1)
        .all(|l| l == "connect 80x24 reconnect=true"));
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_announces_itself() {
    let m = manager();
    let world = World::new(&[
        Attempt::Ok,
        Attempt::Fail(ConnectError::Network(NetworkKind::Timeout)),
        Attempt::Ok,
    ]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Lost);
    for (attempt, secs) in [(1, 1), (2, 2)] {
        assert_eq!(
            next_state(&h).await,
            SessionEvent::State(SessionState::Reconnecting {
                attempt,
                next_retry_secs: secs
            })
        );
    }
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Data(b"again".to_vec()));
    assert_eq!(
        h.next_event().await,
        SessionEvent::Output(b"again".to_vec())
    );
}

#[tokio::test(start_paused = true)]
async fn the_network_returning_or_a_reconnect_command_skips_the_wait() {
    let m = manager();
    let world = World::new(&[
        Attempt::Ok,
        Attempt::Fail(ConnectError::Network(NetworkKind::Unreachable)),
        Attempt::Fail(ConnectError::Network(NetworkKind::Unreachable)),
        Attempt::Ok,
    ]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.feed(ReadEvent::Lost);
    next_state(&h).await; // attempt 1, 1 s
    next_state(&h).await; // attempt 2, 2 s
    let t = Instant::now();
    m.network_changed(true);
    next_state(&h).await; // attempt 3, 4 s
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    let t = Instant::now();
    h.reconnect();
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}

#[tokio::test(start_paused = true)]
async fn non_network_failures_while_reconnecting_stop_retries() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Fail(ConnectError::HostKeyChanged)]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.feed(ReadEvent::Lost);
    next_state(&h).await; // Reconnecting
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test(start_paused = true)]
async fn close_works_while_waiting_and_while_prompting() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.feed(ReadEvent::Lost);
    next_state(&h).await; // Reconnecting
    h.close();
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );

    let world = World::new(&[Attempt::AskTrust]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert!(matches!(
        h.next_event().await,
        SessionEvent::TrustPrompt { .. }
    ));
    h.close();
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
}

#[tokio::test(start_paused = true)]
async fn a_resize_during_a_prompt_is_applied_once_connected() {
    let m = manager();
    let world = World::new(&[Attempt::AskTrust]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    let SessionEvent::TrustPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a trust prompt");
    };
    h.resize(TermSize::new(100, 30));
    settle().await;
    h.answer_trust(prompt_id, true);
    assert_eq!(h.next_event().await, connected());
    settle().await;
    assert_eq!(
        world.log(),
        vec!["connect 80x24 reconnect=false", "resize 100x30"]
    );

    let world = World::new(&[Attempt::AskTrust]);
    let h = open(&m, &world);
    h.next_event().await;
    let SessionEvent::TrustPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a trust prompt");
    };
    h.answer_trust(prompt_id, false);
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::TrustRejected)
    );
}

#[tokio::test(start_paused = true)]
async fn a_full_backlog_stops_reading_until_the_ui_catches_up() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    let chunk = vec![b'x'; 128 * 1024];
    for _ in 0..20 {
        world.feed(ReadEvent::Data(chunk.clone()));
    }
    settle().await;
    let taken = world.taken.load(Ordering::SeqCst);
    assert!(taken <= 9, "read {taken} chunks past a 1 MiB backlog");
    let mut received = 0;
    while received < 20 * chunk.len() {
        match h.next_event().await {
            SessionEvent::Output(bytes) => received += bytes.len(),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(world.taken.load(Ordering::SeqCst), 20);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_driver_closes_as_internal() {
    let m = manager();
    let world = World::new(&[Attempt::Panic]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert!(matches!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::Internal(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_closes_the_connection() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    drop(h);
    settle().await;
    assert_eq!(world.log().last().map(String::as_str), Some("close"));
}
```

- [ ] **Step 2: Implement the driver trait.** Create `crates/session/src/driver.rs`:

```rust
use std::future::Future;
use std::sync::Arc;

use crate::events::{CloseReason, NetworkKind, TermSize};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    Network(NetworkKind),
    AuthFailed,
    TrustRejected,
    HostKeyChanged,
    Unsupported(String),
    /// The user cancelled a prompt.
    Cancelled,
    Internal(String),
}

impl ConnectError {
    /// Only network failures are retried while reconnecting.
    pub fn is_retryable(&self) -> bool {
        matches!(self, ConnectError::Network(_))
    }

    pub fn close_reason(self) -> CloseReason {
        match self {
            ConnectError::Network(kind) => CloseReason::Network(kind),
            ConnectError::AuthFailed => CloseReason::AuthFailed,
            ConnectError::TrustRejected => CloseReason::TrustRejected,
            ConnectError::HostKeyChanged => CloseReason::HostKeyChanged,
            ConnectError::Unsupported(what) => CloseReason::Unsupported(what),
            ConnectError::Cancelled => CloseReason::UserClosed,
            ConnectError::Internal(what) => CloseReason::Internal(what),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadEvent {
    Data(Vec<u8>),
    /// The remote end closed the session cleanly.
    Exited(Option<u32>),
    /// The connection dropped.
    Lost,
}

/// What a connect attempt may use.
pub struct ConnectCtx<'a> {
    pub prompts: &'a Arc<Prompts>,
    pub events: &'a EventQueue,
    pub size: TermSize,
    /// True for automatic reconnects: never prompt for credentials, and stay in
    /// the `Reconnecting` state (no `Authenticating`).
    pub reconnect: bool,
}

/// One protocol. A driver is used by one session and may keep state between
/// attempts (for example what the user typed).
pub trait Driver: Send + 'static {
    type Reader: Reader;
    type Writer: Writer;

    /// One full attempt: connect, trust, sign in, open the shell.
    fn connect<'a>(
        &'a mut self,
        ctx: ConnectCtx<'a>,
    ) -> impl Future<Output = Result<(Self::Reader, Self::Writer), ConnectError>> + Send + 'a;
}

pub trait Reader: Send + 'static {
    /// Must be cancel-safe: dropping the future loses no data.
    fn next(&mut self) -> impl Future<Output = ReadEvent> + Send;
}

pub trait Writer: Send + 'static {
    fn write(&mut self, data: Vec<u8>) -> impl Future<Output = ()> + Send;
    fn resize(&mut self, size: TermSize) -> impl Future<Output = ()> + Send;
    fn close(&mut self) -> impl Future<Output = ()> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_network_errors_are_retryable() {
        assert!(ConnectError::Network(NetworkKind::Refused).is_retryable());
        for e in [
            ConnectError::AuthFailed,
            ConnectError::TrustRejected,
            ConnectError::HostKeyChanged,
            ConnectError::Cancelled,
            ConnectError::Unsupported("x".into()),
            ConnectError::Internal("x".into()),
        ] {
            assert!(!e.is_retryable(), "{e:?}");
        }
    }

    #[test]
    fn a_cancelled_prompt_closes_as_user_closed() {
        assert_eq!(
            ConnectError::Cancelled.close_reason(),
            CloseReason::UserClosed
        );
        assert_eq!(
            ConnectError::Network(NetworkKind::Dns).close_reason(),
            CloseReason::Network(NetworkKind::Dns)
        );
    }
}
```

- [ ] **Step 3: Implement the state machine.** Create `crates/session/src/machine.rs`:

```rust
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{CloseReason, NetworkKind, SessionEvent, SessionState, TermSize};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

pub(crate) enum Command {
    Send(Vec<u8>),
    Resize(TermSize),
    /// Skip the current backoff wait.
    Reconnect,
    Close,
}

pub(crate) struct Shared {
    pub events: Arc<EventQueue>,
    pub prompts: Arc<Prompts>,
}

/// Delays between reconnect attempts; the last one repeats.
pub const BACKOFF_SECS: [u32; 6] = [1, 2, 4, 8, 16, 30];
/// No retry starts later than this after the connection was lost.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(300);

pub(crate) fn backoff_secs(attempt: u32) -> u32 {
    let i = (attempt.max(1) - 1) as usize;
    BACKOFF_SECS[i.min(BACKOFF_SECS.len() - 1)]
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

enum Step<D: Driver> {
    Ready(D::Reader, D::Writer),
    Failed(ConnectError),
    UserClosed,
}

enum End {
    Exited(Option<u32>),
    Lost,
    UserClosed,
}

struct Ctl<'a> {
    shared: &'a Shared,
    cmds: &'a mut mpsc::UnboundedReceiver<Command>,
    network: &'a mut watch::Receiver<u64>,
    size: TermSize,
}

/// The session task: connect, relay, reconnect, until closed.
pub(crate) async fn run<D: Driver>(
    mut driver: D,
    shared: Arc<Shared>,
    mut cmds: mpsc::UnboundedReceiver<Command>,
    mut network: watch::Receiver<u64>,
    size: TermSize,
) {
    let mut ctl = Ctl {
        shared: &shared,
        cmds: &mut cmds,
        network: &mut network,
        size,
    };
    let events = &shared.events;
    events.push(SessionEvent::State(SessionState::Connecting));
    let (mut reader, mut writer) = match connect_once(&mut driver, &mut ctl, false).await {
        Step::Ready(r, w) => (r, w),
        Step::Failed(e) => {
            events.close(e.close_reason());
            return;
        }
        Step::UserClosed => {
            events.close(CloseReason::UserClosed);
            return;
        }
    };
    events.push(SessionEvent::State(SessionState::Connected));
    loop {
        match pump(&mut reader, &mut writer, &mut ctl).await {
            End::UserClosed => {
                writer.close().await;
                events.close(CloseReason::UserClosed);
                return;
            }
            End::Exited(exit_status) => {
                events.close(CloseReason::RemoteClosed { exit_status });
                return;
            }
            End::Lost => {}
        }
        match reconnect(&mut driver, &mut ctl).await {
            Step::Ready(r, w) => {
                (reader, writer) = (r, w);
                events.push(SessionEvent::Reconnected { at_ms: now_ms() });
                events.push(SessionEvent::State(SessionState::Connected));
            }
            Step::Failed(e) => {
                events.close(e.close_reason());
                return;
            }
            Step::UserClosed => {
                events.close(CloseReason::UserClosed);
                return;
            }
        }
    }
}

/// One attempt, while still obeying Close and remembering Resize.
async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: bool) -> Step<D> {
    let used = ctl.size;
    let result = {
        let attempt = driver.connect(ConnectCtx {
            prompts: &ctl.shared.prompts,
            events: &ctl.shared.events,
            size: used,
            reconnect,
        });
        tokio::pin!(attempt);
        loop {
            tokio::select! {
                r = &mut attempt => break r,
                cmd = ctl.cmds.recv() => match cmd {
                    None | Some(Command::Close) => return Step::UserClosed,
                    Some(Command::Resize(size)) => ctl.size = size,
                    Some(Command::Send(_) | Command::Reconnect) => {}
                },
            }
        }
    };
    match result {
        Ok((reader, mut writer)) => {
            if ctl.size != used {
                writer.resize(ctl.size).await;
            }
            Step::Ready(reader, writer)
        }
        Err(e) => Step::Failed(e),
    }
}

/// Relays output and input until the connection ends or the user closes.
async fn pump<R: Reader, W: Writer>(reader: &mut R, writer: &mut W, ctl: &mut Ctl<'_>) -> End {
    loop {
        let room = ctl.shared.events.has_room();
        tokio::select! {
            event = reader.next(), if room => match event {
                ReadEvent::Data(bytes) => ctl.shared.events.push_output(&bytes),
                ReadEvent::Exited(status) => return End::Exited(status),
                ReadEvent::Lost => return End::Lost,
            },
            _ = ctl.shared.events.wait_for_room(), if !room => {}
            cmd = ctl.cmds.recv() => match cmd {
                None | Some(Command::Close) => return End::UserClosed,
                Some(Command::Send(bytes)) => writer.write(bytes).await,
                Some(Command::Resize(size)) => {
                    ctl.size = size;
                    writer.resize(size).await;
                }
                Some(Command::Reconnect) => {}
            },
        }
    }
}

/// Retries with backoff until connected, a non-network failure, Close, or
/// [`GIVE_UP_AFTER`].
async fn reconnect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
    let lost_at = Instant::now();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let delay = backoff_secs(attempt);
        if lost_at.elapsed() + Duration::from_secs(delay.into()) > GIVE_UP_AFTER {
            return Step::Failed(ConnectError::Network(NetworkKind::Lost));
        }
        // Mark the network seen before announcing the wait, so a change the UI
        // reports after seeing this event always cuts the wait short.
        ctl.network.borrow_and_update();
        ctl.shared
            .events
            .push(SessionEvent::State(SessionState::Reconnecting {
                attempt,
                next_retry_secs: delay,
            }));
        let wait = tokio::time::sleep(Duration::from_secs(delay.into()));
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                Ok(()) = ctl.network.changed() => break,
                cmd = ctl.cmds.recv() => match cmd {
                    None | Some(Command::Close) => return Step::UserClosed,
                    Some(Command::Reconnect) => break,
                    Some(Command::Resize(size)) => ctl.size = size,
                    Some(Command::Send(_)) => {}
                },
            }
        }
        match connect_once(driver, ctl, true).await {
            Step::Failed(e) if e.is_retryable() => continue,
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_then_holds_at_30() {
        let delays: Vec<u32> = (1..=8).map(backoff_secs).collect();
        assert_eq!(delays, vec![1, 2, 4, 8, 16, 30, 30, 30]);
    }
}
```

- [ ] **Step 4: Implement the manager.** Create `crates/session/src/manager.rs`:

```rust
use std::sync::Arc;

use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::{mpsc, watch};

use crate::driver::Driver;
use crate::events::{CloseReason, CredentialAnswer, SessionEvent, TermSize};
use crate::machine::{run, Command, Shared};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

/// Owns the Tokio runtime every session runs on.
pub struct SessionManager {
    runtime: Option<Runtime>,
    handle: Handle,
    /// Bumped each time the network becomes available.
    network: watch::Sender<u64>,
}

impl SessionManager {
    /// A manager with its own multi-threaded runtime.
    pub fn new() -> std::io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("halo-session")
            .enable_all()
            .build()?;
        let handle = runtime.handle().clone();
        Ok(Self {
            runtime: Some(runtime),
            handle,
            network: watch::channel(0).0,
        })
    }

    /// A manager that runs sessions on an existing runtime (tests).
    pub fn with_handle(handle: Handle) -> Self {
        Self {
            runtime: None,
            handle,
            network: watch::channel(0).0,
        }
    }

    pub fn runtime(&self) -> &Handle {
        &self.handle
    }

    /// Starts a session. Its first event is `State(Connecting)`.
    pub fn open<D: Driver>(&self, driver: D, size: TermSize) -> SessionHandle {
        let events = Arc::new(EventQueue::new());
        let prompts = Arc::new(Prompts::new(events.clone()));
        let shared = Arc::new(Shared { events, prompts });
        let (tx, rx) = mpsc::unbounded_channel();
        let task = self.handle.spawn(run(
            driver,
            shared.clone(),
            rx,
            self.network.subscribe(),
            size,
        ));
        let watcher = shared.clone();
        self.handle.spawn(async move {
            if task.await.is_err() {
                watcher.events.close(CloseReason::Internal(
                    "The session stopped unexpectedly.".into(),
                ));
            }
        });
        SessionHandle { cmds: tx, shared }
    }

    /// Reachability changed. When it comes back, waiting reconnects retry at once.
    pub fn network_changed(&self, available: bool) {
        if available {
            self.network.send_modify(|n| *n = n.wrapping_add(1));
        }
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// The UI's handle to one session. Dropping it closes the session.
pub struct SessionHandle {
    cmds: mpsc::UnboundedSender<Command>,
    shared: Arc<Shared>,
}

impl SessionHandle {
    /// The next event. After `Closed`, returns `Closed` again forever.
    pub async fn next_event(&self) -> SessionEvent {
        self.shared.events.next().await
    }

    pub fn send(&self, bytes: Vec<u8>) {
        let _ = self.cmds.send(Command::Send(bytes));
    }

    pub fn resize(&self, size: TermSize) {
        let _ = self.cmds.send(Command::Resize(size));
    }

    /// Skips the current wait between reconnect attempts.
    pub fn reconnect(&self) {
        let _ = self.cmds.send(Command::Reconnect);
    }

    pub fn close(&self) {
        let _ = self.cmds.send(Command::Close);
    }

    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        self.shared.prompts.answer_trust(prompt_id, trust);
    }

    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        self.shared.prompts.answer_credential(prompt_id, answer);
    }

    pub fn answer_kbd(&self, prompt_id: u64, answers: Option<Vec<String>>) {
        self.shared.prompts.answer_kbd(prompt_id, answers);
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.close();
    }
}
```

- [ ] **Step 5: Export them.** Replace `crates/session/src/lib.rs` with:
```rust
//! Halo's session layer: one task per open connection, a pulled event stream
//! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`].
#![forbid(unsafe_code)]

mod driver;
mod events;
mod machine;
mod manager;
mod prompts;
mod queue;

pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
pub use events::{
    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
    SessionEvent, SessionState, TermSize, TrustKind,
};
pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
pub use manager::{SessionHandle, SessionManager};
pub use prompts::{CredentialRequest, Prompts, TrustRequest};
pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
```

- [ ] **Step 6: Run the tests, repeatedly.** The machine tests run on a paused clock, so they must be deterministic:

Run: `cargo test -p halo-session` 
Expected: 13 unit tests and 12 `machine` tests pass.

Run: `for i in $(seq 1 10); do cargo test -q -p halo-session --test machine 2>&1 | grep "test result"; done`
Expected: 10 identical `ok. 12 passed` lines.

Then run the full per-task gate.

- [ ] **Step 7: Commit.**
```bash
git add crates/session
git commit -m "feat(session): driver trait, state machine with backoff, session manager"
```

---

### Task 8: `halo-session` — the SSH driver

**Files:**
- Create: `crates/session/src/ssh.rs`, `crates/session/tests/ssh.rs`
- Modify: `crates/session/src/lib.rs`

**Interfaces:**
- **Consumes:** from `halo_proto_ssh`, the items of Tasks 4 and 5: `connect`, `authenticate`, `HostKeyCheck`, `Prompter`, `NoPrompts`, `ShellReader` and `ShellWriter`.
- **Produces:** `SaveOffer { can_save, replaces }`.
- **Produces:** `SshTarget { host, port, term, keepalive_secs, initial_command, credential: Option<SavedCredential>, save_password: SaveOffer, save_passphrase: SaveOffer }`.
- **Produces:** `EnvError { Locked, Other(String) }`.
- **Produces:** the trait `SshEnvironment: Send + Sync + 'static`, with:
  - `resolve() -> Result<SshTarget, EnvError>`, re-read before every attempt;
  - `known_host(host, port) -> Result<Option<String /* fingerprint */>, EnvError>`;
  - `trust_host(host, port, &HostKeyInfo)`;
  - `save_typed(&Typed)`, called only when the user ticked Save.
- **Produces:** `SshDriver::new(Arc<E>)`, which implements `Driver`. Its reader and writer types are `SshReader` and `SshWriter`.
- **Produces:** re-exports `HostKeyInfo`, `SavedCredential`, `SavedSecret` and `Typed`.
- **Driver behaviour:**
  - **Host key:** a key that matches the one accepted earlier in this session, or the vault's, passes silently. An unknown key raises a `New` prompt; a different key raises `Changed { old }`. Declining gives `TrustRejected` or `HostKeyChanged`.
  - **`Authenticating`:** emitted only on the first connect.
  - **Prompts:** only on the first connect. A reconnect that would need one fails with `AuthFailed`.
  - **Typed answers:** kept for later reconnects, and saved only when the user chose Save.
  - **Locked vault:** a reconnect uses the cached target.
  - **Initial command:** written followed by `\r`.

- [ ] **Step 1: Write the failing end-to-end tests.** Create `crates/session/tests/ssh.rs`:

```rust
//! The SSH driver end to end against the in-process test server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use halo_session::{
    CloseReason, CredentialAnswer, CredentialPromptKind, EnvError, HostKeyInfo, NetworkKind,
    PromptReason, SaveOffer, SavedCredential, SavedSecret, SessionEvent, SessionHandle,
    SessionManager, SessionState, SshDriver, SshEnvironment, SshTarget, TermSize, TrustKind, Typed,
};
use halo_ssh_testserver::{TestServer, TestUser};
use zeroize::Zeroizing;

struct Env {
    target: Mutex<Result<SshTarget, EnvError>>,
    known: Mutex<HashMap<(String, u16), String>>,
    saved: Mutex<Vec<Typed>>,
}

impl Env {
    fn new(target: SshTarget) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new(Ok(target)),
            known: Mutex::new(HashMap::new()),
            saved: Mutex::new(Vec::new()),
        })
    }

    fn know(&self, port: u16, fingerprint: &str) {
        self.known
            .lock()
            .unwrap()
            .insert(("127.0.0.1".into(), port), fingerprint.into());
    }

    fn lock_vault(&self) {
        *self.target.lock().unwrap() = Err(EnvError::Locked);
    }
}

impl SshEnvironment for Env {
    fn resolve(&self) -> Result<SshTarget, EnvError> {
        self.target.lock().unwrap().clone()
    }

    fn known_host(&self, host: &str, port: u16) -> Result<Option<String>, EnvError> {
        Ok(self
            .known
            .lock()
            .unwrap()
            .get(&(host.to_owned(), port))
            .cloned())
    }

    fn trust_host(&self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), EnvError> {
        self.known
            .lock()
            .unwrap()
            .insert((host.to_owned(), port), key.fingerprint.clone());
        Ok(())
    }

    fn save_typed(&self, typed: &Typed) -> Result<(), EnvError> {
        self.saved.lock().unwrap().push(typed.clone());
        Ok(())
    }
}

fn target(port: u16, credential: Option<SavedCredential>) -> SshTarget {
    SshTarget {
        host: "127.0.0.1".into(),
        port,
        term: "xterm-256color".into(),
        keepalive_secs: 30,
        initial_command: String::new(),
        credential,
        save_password: SaveOffer {
            can_save: true,
            replaces: false,
        },
        save_passphrase: SaveOffer::default(),
    }
}

fn saved_password(user: &str, pw: &str) -> SavedCredential {
    SavedCredential {
        name: "saved".into(),
        username: user.into(),
        secret: SavedSecret::Password(Zeroizing::new(pw.into())),
    }
}

fn open(m: &SessionManager, env: &Arc<Env>) -> SessionHandle {
    m.open(SshDriver::new(env.clone()), TermSize::DEFAULT)
}

fn manager() -> SessionManager {
    SessionManager::with_handle(tokio::runtime::Handle::current())
}

fn host_fingerprint(s: &TestServer) -> String {
    halo_proto_ssh::fingerprint(&s.host_key())
}

async fn server() -> TestServer {
    TestServer::start(vec![
        TestUser::password("alice", "pw"),
        TestUser::otp("otto", "pw", "123"),
    ])
    .await
}

/// Collects output until `needle` appears; returns everything collected.
async fn wait_for_output(h: &SessionHandle, needle: &str) -> String {
    let mut seen = String::new();
    while !seen.contains(needle) {
        match h.next_event().await {
            SessionEvent::Output(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            SessionEvent::Closed(r) => panic!("closed early: {r:?} (output {seen:?})"),
            _ => {}
        }
    }
    seen
}

/// The next event that isn't output.
async fn next_non_output(h: &SessionHandle) -> SessionEvent {
    loop {
        match h.next_event().await {
            SessionEvent::Output(_) => continue,
            other => return other,
        }
    }
}

#[tokio::test]
async fn trusts_a_new_key_signs_in_and_runs_the_initial_command() {
    let s = server().await;
    let mut t = target(s.port(), Some(saved_password("alice", "pw")));
    t.initial_command = "uptime".into();
    let env = Env::new(t);
    let m = manager();
    let h = open(&m, &env);

    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    );
    let SessionEvent::TrustPrompt {
        prompt_id,
        kind,
        fingerprint,
        port,
        ..
    } = h.next_event().await
    else {
        panic!("expected a trust prompt");
    };
    assert_eq!(kind, TrustKind::New);
    assert_eq!(port, s.port());
    assert_eq!(fingerprint, host_fingerprint(&s));
    h.answer_trust(prompt_id, true);
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connected)
    );
    let output = wait_for_output(&h, "uptime").await;
    assert!(output.starts_with("welcome"), "{output:?}");
    assert_eq!(
        env.known
            .lock()
            .unwrap()
            .get(&("127.0.0.1".into(), s.port())),
        Some(&fingerprint)
    );
    assert_eq!(s.log().terms, vec!["xterm-256color".to_owned()]);
}

#[tokio::test]
async fn a_known_key_connects_without_asking_and_a_changed_one_warns() {
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connected)
    );
    drop(h);

    env.know(s.port(), "SHA256:something-else");
    let h = open(&m, &env);
    h.next_event().await;
    let SessionEvent::TrustPrompt {
        prompt_id, kind, ..
    } = h.next_event().await
    else {
        panic!("expected a trust prompt");
    };
    assert_eq!(
        kind,
        TrustKind::Changed {
            old_fingerprint: "SHA256:something-else".into()
        }
    );
    h.answer_trust(prompt_id, false);
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test]
async fn a_prompted_password_is_saved_only_when_asked() {
    let s = server().await;
    for save in [true, false] {
        let env = Env::new(target(s.port(), None));
        env.know(s.port(), &host_fingerprint(&s));
        let m = manager();
        let h = open(&m, &env);
        h.next_event().await; // Connecting
        h.next_event().await; // Authenticating
        let SessionEvent::CredentialPrompt {
            prompt_id,
            kind,
            reason,
            can_save,
            saving_replaces,
        } = h.next_event().await
        else {
            panic!("expected a credential prompt");
        };
        assert_eq!(
            kind,
            CredentialPromptKind::UsernamePassword {
                username_hint: None
            }
        );
        assert_eq!(reason, PromptReason::Missing);
        assert!(can_save);
        assert!(!saving_replaces);
        h.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: "alice".into(),
                secret: Zeroizing::new("pw".into()),
                save,
            }),
        );
        assert_eq!(
            h.next_event().await,
            SessionEvent::State(SessionState::Connected)
        );
        let saved = env.saved.lock().unwrap().clone();
        if save {
            assert_eq!(
                saved,
                vec![Typed::Password {
                    username: "alice".into(),
                    password: Zeroizing::new("pw".into()),
                }]
            );
        } else {
            assert!(saved.is_empty());
        }
    }
}

#[tokio::test]
async fn cancelling_a_prompt_closes_as_user_closed() {
    let s = server().await;
    let env = Env::new(target(s.port(), None));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await;
    h.next_event().await;
    let SessionEvent::CredentialPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a credential prompt");
    };
    h.answer_credential(prompt_id, None);
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
}

#[tokio::test]
async fn keyboard_interactive_questions_become_prompts() {
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("otto", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await;
    h.next_event().await;
    let SessionEvent::KbdInteractivePrompt {
        prompt_id, prompts, ..
    } = h.next_event().await
    else {
        panic!("expected a keyboard-interactive prompt");
    };
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].echo);
    h.answer_kbd(prompt_id, Some(vec!["pw".into(), "123".into()]));
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connected)
    );
}

#[tokio::test]
async fn reconnects_reuse_typed_answers_and_survive_a_locked_vault() {
    let s = server().await;
    let env = Env::new(target(s.port(), None));
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await; // Connecting
    let SessionEvent::TrustPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a trust prompt");
    };
    h.answer_trust(prompt_id, true);
    h.next_event().await; // Authenticating
    let SessionEvent::CredentialPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a credential prompt");
    };
    h.answer_credential(
        prompt_id,
        Some(CredentialAnswer {
            username: "alice".into(),
            secret: Zeroizing::new("pw".into()),
            save: false,
        }),
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );

    env.lock_vault();
    s.drop_connections();
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Reconnecting {
            attempt: 1,
            next_retry_secs: 1
        })
    );
    // No trust or credential prompt: the key and the answer are remembered.
    assert!(matches!(
        next_non_output(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    wait_for_output(&h, "welcome").await;
    assert_eq!(s.log().connections, 2);
}

#[tokio::test]
async fn a_new_host_key_during_a_reconnect_stops_at_the_warning() {
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connecting)
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );

    s.rotate_host_key();
    s.drop_connections();
    assert!(matches!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    let SessionEvent::TrustPrompt {
        prompt_id, kind, ..
    } = next_non_output(&h).await
    else {
        panic!("expected a trust prompt");
    };
    assert!(matches!(kind, TrustKind::Changed { .. }));
    h.answer_trust(prompt_id, false);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test]
async fn an_unknown_host_fails_without_retrying() {
    let env = Env::new(SshTarget {
        host: "halo-test.invalid".into(),
        ..target(22, None)
    });
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Dns))
    );
}
```

- [ ] **Step 2: Implement the driver.** Create `crates/session/src/ssh.rs`:

```rust
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_proto_ssh::{
    authenticate, connect, AuthOutcome, BoxFuture, ConnectParams, HostKeyCheck, HostKeyInfo,
    KbdPrompt, NoPrompts, PromptReason, Prompter, SavedCredential, Secret, ShellEvent, ShellReader,
    ShellWriter, SshError, Typed,
};

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{CredentialPromptKind, KbdQuestion, NetworkKind, SessionEvent, SessionState};
use crate::events::{TermSize, TrustKind};
use crate::prompts::{CredentialRequest, Prompts, TrustRequest};

/// Whether a prompt offers "Save", and whether saving replaces a saved credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SaveOffer {
    pub can_save: bool,
    pub replaces: bool,
}

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub term: String,
    /// 0 turns keepalive off.
    pub keepalive_secs: u32,
    /// Typed into the shell once it opens; empty for none.
    pub initial_command: String,
    pub credential: Option<SavedCredential>,
    pub save_password: SaveOffer,
    pub save_passphrase: SaveOffer,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvError {
    #[error("the vault is locked")]
    Locked,
    #[error("{0}")]
    Other(String),
}

/// The vault, as seen by an SSH session. Implemented by the FFI over `HaloCore`.
pub trait SshEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<SshTarget, EnvError>;
    /// The trusted fingerprint for `(host, port)`, if any.
    fn known_host(&self, host: &str, port: u16) -> Result<Option<String>, EnvError>;
    fn trust_host(&self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &Typed) -> Result<(), EnvError>;
}

/// SSH for the session layer. Keeps, for the life of the session, what the
/// user typed and the host key they accepted, so reconnects never ask again.
pub struct SshDriver<E: SshEnvironment> {
    env: Arc<E>,
    typed: Option<Typed>,
    accepted: Option<HostKeyInfo>,
    /// The last target resolved, used when the vault is locked during a reconnect.
    cached: Option<SshTarget>,
}

impl<E: SshEnvironment> SshDriver<E> {
    pub fn new(env: Arc<E>) -> Self {
        Self {
            env,
            typed: None,
            accepted: None,
            cached: None,
        }
    }
}

fn network(kind: NetworkKind) -> ConnectError {
    ConnectError::Network(kind)
}

fn from_ssh(e: SshError) -> ConnectError {
    match e {
        SshError::Dns => network(NetworkKind::Dns),
        SshError::Refused => network(NetworkKind::Refused),
        SshError::Timeout => network(NetworkKind::Timeout),
        SshError::Unreachable => network(NetworkKind::Unreachable),
        SshError::Lost => network(NetworkKind::Lost),
        SshError::HostKeyRejected => ConnectError::TrustRejected,
        SshError::Unsupported(what) => ConnectError::Unsupported(what),
        SshError::Protocol(what) => ConnectError::Internal(what),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GateOutcome {
    Accepted(HostKeyInfo),
    Declined { changed: bool },
}

struct TrustGate<E: SshEnvironment> {
    env: Arc<E>,
    prompts: Arc<Prompts>,
    host: String,
    port: u16,
    accepted: Option<HostKeyInfo>,
    outcome: Mutex<Option<GateOutcome>>,
}

impl<E: SshEnvironment> TrustGate<E> {
    fn set(&self, outcome: GateOutcome) {
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    }

    fn outcome(&self) -> Option<GateOutcome> {
        self.outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl<E: SshEnvironment> HostKeyCheck for TrustGate<E> {
    fn check(&self, key: HostKeyInfo) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            if self.accepted.as_ref() == Some(&key) {
                self.set(GateOutcome::Accepted(key));
                return true;
            }
            // A locked vault can't be checked: ask as if the host were new.
            let kind = match self.env.known_host(&self.host, self.port) {
                Ok(Some(fp)) if fp == key.fingerprint => {
                    self.set(GateOutcome::Accepted(key));
                    return true;
                }
                Ok(Some(old_fingerprint)) => TrustKind::Changed { old_fingerprint },
                Ok(None) | Err(_) => TrustKind::New,
            };
            let changed = matches!(kind, TrustKind::Changed { .. });
            let trusted = self
                .prompts
                .trust(TrustRequest {
                    host: self.host.clone(),
                    port: self.port,
                    key_type: key.key_type.clone(),
                    fingerprint: key.fingerprint.clone(),
                    kind,
                })
                .await;
            if trusted {
                let _ = self.env.trust_host(&self.host, self.port, &key);
                self.set(GateOutcome::Accepted(key));
            } else {
                self.set(GateOutcome::Declined { changed });
            }
            trusted
        })
    }
}

/// Turns sign-in questions into session prompts.
struct UiPrompter {
    prompts: Arc<Prompts>,
    password: SaveOffer,
    passphrase: SaveOffer,
    /// The "Save" choice on the last credential prompt answered.
    save: bool,
}

impl Prompter for UiPrompter {
    fn username_password(
        &mut self,
        username_hint: Option<String>,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>> {
        Box::pin(async move {
            let answer = self
                .prompts
                .credential(CredentialRequest {
                    kind: CredentialPromptKind::UsernamePassword { username_hint },
                    reason,
                    can_save: self.password.can_save,
                    saving_replaces: self.password.replaces,
                })
                .await?;
            self.save = answer.save && self.password.can_save;
            Some((answer.username, answer.secret))
        })
    }

    fn key_passphrase(
        &mut self,
        key_name: String,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<Secret>> {
        Box::pin(async move {
            let answer = self
                .prompts
                .credential(CredentialRequest {
                    kind: CredentialPromptKind::KeyPassphrase { key_name },
                    reason,
                    can_save: self.passphrase.can_save,
                    saving_replaces: self.passphrase.replaces,
                })
                .await?;
            self.save = answer.save && self.passphrase.can_save;
            Some(answer.secret)
        })
    }

    fn kbd_interactive(
        &mut self,
        name: String,
        instructions: String,
        prompts: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>> {
        let questions = prompts
            .into_iter()
            .map(|p| KbdQuestion {
                text: p.text,
                echo: p.echo,
            })
            .collect();
        Box::pin(async move { self.prompts.kbd(name, instructions, questions).await })
    }
}

impl<E: SshEnvironment> Driver for SshDriver<E> {
    type Reader = SshReader;
    type Writer = SshWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(SshReader, SshWriter), ConnectError> {
        let target = match self.env.resolve() {
            Ok(target) => {
                self.cached = Some(target.clone());
                target
            }
            Err(e) => match &self.cached {
                Some(target) => target.clone(),
                None => return Err(ConnectError::Internal(e.to_string())),
            },
        };

        let gate = Arc::new(TrustGate {
            env: self.env.clone(),
            prompts: ctx.prompts.clone(),
            host: target.host.clone(),
            port: target.port,
            accepted: self.accepted.clone(),
            outcome: Mutex::new(None),
        });
        let mut params = ConnectParams::new(target.host.clone(), target.port);
        params.keepalive =
            (target.keepalive_secs > 0).then(|| Duration::from_secs(target.keepalive_secs.into()));
        let mut conn = match connect(&params, gate.clone()).await {
            Ok(conn) => conn,
            Err(SshError::HostKeyRejected) => {
                return Err(match gate.outcome() {
                    Some(GateOutcome::Declined { changed: true }) => ConnectError::HostKeyChanged,
                    _ => ConnectError::TrustRejected,
                })
            }
            Err(e) => return Err(from_ssh(e)),
        };
        if let Some(GateOutcome::Accepted(key)) = gate.outcome() {
            self.accepted = Some(key);
        }

        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }
        let mut ui = UiPrompter {
            prompts: ctx.prompts.clone(),
            password: target.save_password,
            passphrase: target.save_passphrase,
            save: false,
        };
        let mut silent = NoPrompts;
        let prompter: &mut dyn Prompter = if ctx.reconnect { &mut silent } else { &mut ui };
        let outcome = authenticate(
            &mut conn,
            target.credential.as_ref(),
            self.typed.as_ref(),
            prompter,
        )
        .await
        .map_err(from_ssh)?;
        match outcome {
            AuthOutcome::Success { typed } => {
                if let Some(typed) = typed {
                    if ui.save {
                        let _ = self.env.save_typed(&typed);
                    }
                    self.typed = Some(typed);
                }
            }
            AuthOutcome::Failed => return Err(ConnectError::AuthFailed),
            // A reconnect never prompts, so "cancelled" there means it needed to.
            AuthOutcome::Cancelled if ctx.reconnect => return Err(ConnectError::AuthFailed),
            AuthOutcome::Cancelled => return Err(ConnectError::Cancelled),
        }

        let TermSize { cols, rows } = ctx.size;
        let (reader, writer) = conn
            .open_shell(&target.term, cols, rows)
            .await
            .map_err(from_ssh)?;
        if !target.initial_command.is_empty() {
            // As if typed: Enter sends a carriage return.
            let line = format!("{}\r", target.initial_command);
            writer.write(line.as_bytes()).await.map_err(from_ssh)?;
        }
        Ok((SshReader(reader), SshWriter(writer)))
    }
}

pub struct SshReader(ShellReader);

impl Reader for SshReader {
    async fn next(&mut self) -> ReadEvent {
        match self.0.next().await {
            ShellEvent::Data(bytes) => ReadEvent::Data(bytes),
            ShellEvent::Closed { exit_status } => ReadEvent::Exited(exit_status),
            ShellEvent::Lost => ReadEvent::Lost,
        }
    }
}

pub struct SshWriter(ShellWriter);

impl Writer for SshWriter {
    async fn write(&mut self, data: Vec<u8>) {
        // A failed write means the connection is gone; the reader reports it.
        let _ = self.0.write(&data).await;
    }

    async fn resize(&mut self, size: TermSize) {
        let _ = self.0.resize(size.cols, size.rows).await;
    }

    async fn close(&mut self) {
        self.0.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_errors_map_to_connect_errors() {
        assert_eq!(from_ssh(SshError::Dns), network(NetworkKind::Dns));
        assert_eq!(from_ssh(SshError::Lost), network(NetworkKind::Lost));
        assert_eq!(
            from_ssh(SshError::HostKeyRejected),
            ConnectError::TrustRejected
        );
        assert!(!from_ssh(SshError::Protocol("x".into())).is_retryable());
        assert!(from_ssh(SshError::Timeout).is_retryable());
    }
}
```

In `crates/session/src/lib.rs`, add `mod ssh;` after `mod queue;`, and append:
```rust
pub use ssh::{EnvError, SaveOffer, SshDriver, SshEnvironment, SshReader, SshTarget, SshWriter};
// Credential types the environment builds and receives.
pub use halo_proto_ssh::{HostKeyInfo, SavedCredential, SavedSecret, Typed};
```

- [ ] **Step 3: Run the tests, repeatedly.**

Run: `cargo test -p halo-session`
Expected: 14 unit tests, 12 `machine` tests and 8 `ssh` tests pass. The `ssh` tests take about 1 s, because of one real 1-second backoff.

Run: `for i in $(seq 1 5); do cargo test -q -p halo-session --test ssh 2>&1 | grep "test result"; done`
Expected: 5 identical `ok. 8 passed` lines.

Then run the full per-task gate.

- [ ] **Step 4: Commit.**
```bash
git add crates/session
git commit -m "feat(session): SSH driver with trust gate, UI prompts, save-on-success"
```

---

### Task 9: FFI — `SshSession`, `open_ssh`, `CoreEnv`

**Files:**
- Modify: `crates/ffi/Cargo.toml`, `crates/ffi/src/error.rs`, `crates/ffi/src/halo_core.rs`, `crates/ffi/src/lib.rs`
- Create: `crates/ffi/src/session.rs`

**Interfaces:**
- **Consumes:** `halo_session` (Tasks 6–8); `Repository::{find_known_host, trust_host}` (Task 1); the existing `HaloCore::{read, write}`, `tree::{parse_id, update_node}` and `unlocked_test_core`.
- **Produces (in Rust):**
  - `ErrorKind` gains `NoAddress`, `InvalidKey`, `WrongKeyPassphrase` and `UnsupportedKeyType`.
  - `HaloCore::with_repo` is a repository access that sends no notification.
  - `HaloCore::session_manager()` is created lazily, and `HaloCore::started_session_manager()` returns it only if it exists.
- **Produces (Swift-facing, UniFFI):**
  - `SessionEvent`:
    - `State { state }`
    - `Output { bytes }`
    - `Reconnected { at_ms }`
    - `TrustPrompt { prompt_id, host, port, key_type, fingerprint, kind }`
    - `CredentialPrompt { prompt_id, kind, reason, can_save, saving_replaces }`
    - `KbdInteractivePrompt { prompt_id, name, instructions, prompts }`
    - `Closed { reason }`
  - `SessionState`, `NetworkKind`, `CloseReason` (the cases `Network { kind }`, `Unsupported { what }`, `RemoteClosed { exit_status }` and `Internal { message }`), `TrustKind`, `CredentialPromptKind`, `PromptReason`, `KbdQuestion`, and `CredentialAnswer { username, secret, save }`.
  - The `SshSession` object:
    - `async next_event()`
    - `send(bytes)` and `resize(cols: u16, rows: u16)`
    - `answer_trust`, `answer_credential(Option)` and `answer_kbd_interactive(Option)`
    - `reconnect()` and `close()`
  - `HaloCore.open_ssh(endpoint_id, cols, rows) -> SshSession` checks the connection first:
    - an unknown id → `NotFound`;
    - in the Trash, or not SSH → `Invalid`;
    - a blank address → `NoAddress`;
    - a locked vault → `Locked`.
  - `HaloCore.network_changed(available)`.
- **What saving does:** it updates the host's or connection's own matching credential in place. Otherwise it creates `user@address` and sets it on the connection, if the connection has its own credential setting, or on the host otherwise. A folder's credential is never changed. A save sends `ChangeSet { nodes: [host], credentials: true }`.

- [ ] **Step 1: Add the dependencies and error kinds.** Apply to `crates/ffi/Cargo.toml`:

```diff
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 803ac76..ea5a7c9 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -17,6 +17,8 @@ path = "src/bin/uniffi-bindgen.rs"
 halo-core-model.workspace = true
 halo-core-vault.workspace = true
 halo-core-store.workspace = true
+halo-proto-ssh.workspace = true
+halo-session.workspace = true
 uniffi.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
@@ -24,4 +26,6 @@ uuid.workspace = true
 
 [dev-dependencies]
 halo-core-vault = { workspace = true, features = ["test-support"] }
+halo-ssh-testserver.workspace = true
 tempfile.workspace = true
+tokio.workspace = true
```

In `crates/ffi/src/error.rs`, add these variants at the end of `ErrorKind`:
```rust
    /// The computer has no address to connect to.
    NoAddress,
    InvalidKey,
    /// The key needs a passphrase, or the one given is wrong.
    WrongKeyPassphrase,
    UnsupportedKeyType,
```

- [ ] **Step 2: Add the `HaloCore` helpers.** Apply to `crates/ffi/src/halo_core.rs`:

```diff
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index 97296df..b96372d 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -1,7 +1,7 @@
 use std::collections::BTreeMap;
 use std::fmt;
 use std::path::Path;
-use std::sync::{Arc, Mutex, MutexGuard};
+use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
 use std::time::{SystemTime, UNIX_EPOCH};
 
 use halo_core_model::{Credential, Tree};
@@ -104,6 +104,8 @@ struct Inner {
 pub struct HaloCore {
     inner: Mutex<Inner>,
     listener: Mutex<Option<Arc<dyn CoreListener>>>,
+    /// Created on the first `open_ssh`; owns the session runtime.
+    sessions: OnceLock<halo_session::SessionManager>,
 }
 
 /// The header changed while a slow header update was running; retryable.
@@ -146,6 +148,7 @@ impl HaloCore {
         Ok(Arc::new(Self {
             inner: Mutex::new(Inner { phase, kdf }),
             listener: Mutex::new(None),
+            sessions: OnceLock::new(),
         }))
     }
 
@@ -296,6 +299,36 @@ impl HaloCore {
         }
     }
 
+    /// Runs `f` against the unlocked repository without notifying: for records
+    /// no list shows, such as trusted host keys. Same locking rules as `read`.
+    pub(crate) fn with_repo<R>(
+        &self,
+        f: impl FnOnce(&mut Repository, i64) -> Result<R, HaloError>,
+    ) -> Result<R, HaloError> {
+        match &mut self.lock_inner().phase {
+            Phase::Unlocked { repo, .. } => f(repo, now_ms()),
+            _ => Err(HaloError::locked()),
+        }
+    }
+
+    /// The session manager, if any session was ever opened.
+    pub(crate) fn started_session_manager(&self) -> Option<&halo_session::SessionManager> {
+        self.sessions.get()
+    }
+
+    /// The session manager, created on first use.
+    pub(crate) fn session_manager(&self) -> Result<&halo_session::SessionManager, HaloError> {
+        if let Some(m) = self.sessions.get() {
+            return Ok(m);
+        }
+        let m = halo_session::SessionManager::new()
+            .map_err(|e| HaloError::unexpected(&format!("Couldn't start sessions: {e}")))?;
+        let _ = self.sessions.set(m);
+        self.sessions
+            .get()
+            .ok_or_else(|| HaloError::unexpected("Couldn't start sessions."))
+    }
+
     /// Runs a command against the unlocked vault, then notifies (lock released).
     ///
     /// `f` runs while the core lock is held: it must not call back into
```

- [ ] **Step 3: Write the session module and its tests.** Create `crates/ffi/src/session.rs`. The tests at the end start `halo-ssh-testserver` and drive real sessions through the FFI types:

```rust
use std::fmt;
use std::sync::{Arc, Weak};

use halo_core_model::{
    CredRef, Credential, CredentialSecret, EffectiveSettings, Node, Origin, SecretText, Tree,
};
use halo_session as hs;
use halo_session::{EnvError, HostKeyInfo, SaveOffer, SshEnvironment, SshTarget, Typed};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{parse_id, update_node};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SessionState {
    Connecting,
    Authenticating,
    Connected,
    Reconnecting { attempt: u32, next_retry_secs: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkKind {
    Dns,
    Refused,
    Timeout,
    Unreachable,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CloseReason {
    Network { kind: NetworkKind },
    AuthFailed,
    TrustRejected,
    HostKeyChanged,
    Unsupported { what: String },
    RemoteClosed { exit_status: Option<u32> },
    UserClosed,
    Internal { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TrustKind {
    New,
    Changed { old_fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CredentialPromptKind {
    UsernamePassword { username_hint: Option<String> },
    KeyPassphrase { key_name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PromptReason {
    Missing,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KbdQuestion {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SessionEvent {
    State {
        state: SessionState,
    },
    Output {
        bytes: Vec<u8>,
    },
    /// A reconnect succeeded and the shell is new; `at_ms` is Unix time.
    Reconnected {
        at_ms: i64,
    },
    TrustPrompt {
        prompt_id: u64,
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
        kind: TrustKind,
    },
    CredentialPrompt {
        prompt_id: u64,
        kind: CredentialPromptKind,
        reason: PromptReason,
        can_save: bool,
        saving_replaces: bool,
    },
    KbdInteractivePrompt {
        prompt_id: u64,
        name: String,
        instructions: String,
        prompts: Vec<KbdQuestion>,
    },
    Closed {
        reason: CloseReason,
    },
}

/// The user's answer to a credential prompt. For a key passphrase, `username` is ignored.
#[derive(uniffi::Record)]
pub struct CredentialAnswer {
    pub username: String,
    pub secret: String,
    pub save: bool,
}

impl fmt::Debug for CredentialAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialAnswer")
            .field("username", &self.username)
            .field("secret", &"***")
            .field("save", &self.save)
            .finish()
    }
}

impl From<hs::NetworkKind> for NetworkKind {
    fn from(k: hs::NetworkKind) -> Self {
        match k {
            hs::NetworkKind::Dns => Self::Dns,
            hs::NetworkKind::Refused => Self::Refused,
            hs::NetworkKind::Timeout => Self::Timeout,
            hs::NetworkKind::Unreachable => Self::Unreachable,
            hs::NetworkKind::Lost => Self::Lost,
        }
    }
}

impl From<hs::CloseReason> for CloseReason {
    fn from(r: hs::CloseReason) -> Self {
        match r {
            hs::CloseReason::Network(kind) => Self::Network { kind: kind.into() },
            hs::CloseReason::AuthFailed => Self::AuthFailed,
            hs::CloseReason::TrustRejected => Self::TrustRejected,
            hs::CloseReason::HostKeyChanged => Self::HostKeyChanged,
            hs::CloseReason::Unsupported(what) => Self::Unsupported { what },
            hs::CloseReason::RemoteClosed { exit_status } => Self::RemoteClosed { exit_status },
            hs::CloseReason::UserClosed => Self::UserClosed,
            hs::CloseReason::Internal(message) => Self::Internal { message },
        }
    }
}

impl From<hs::SessionState> for SessionState {
    fn from(s: hs::SessionState) -> Self {
        match s {
            hs::SessionState::Connecting => Self::Connecting,
            hs::SessionState::Authenticating => Self::Authenticating,
            hs::SessionState::Connected => Self::Connected,
            hs::SessionState::Reconnecting {
                attempt,
                next_retry_secs,
            } => Self::Reconnecting {
                attempt,
                next_retry_secs,
            },
        }
    }
}

impl From<hs::SessionEvent> for SessionEvent {
    fn from(e: hs::SessionEvent) -> Self {
        match e {
            hs::SessionEvent::State(state) => Self::State {
                state: state.into(),
            },
            hs::SessionEvent::Output(bytes) => Self::Output { bytes },
            hs::SessionEvent::Reconnected { at_ms } => Self::Reconnected { at_ms },
            hs::SessionEvent::TrustPrompt {
                prompt_id,
                host,
                port,
                key_type,
                fingerprint,
                kind,
            } => Self::TrustPrompt {
                prompt_id,
                host,
                port,
                key_type,
                fingerprint,
                kind: match kind {
                    hs::TrustKind::New => TrustKind::New,
                    hs::TrustKind::Changed { old_fingerprint } => {
                        TrustKind::Changed { old_fingerprint }
                    }
                },
            },
            hs::SessionEvent::CredentialPrompt {
                prompt_id,
                kind,
                reason,
                can_save,
                saving_replaces,
            } => Self::CredentialPrompt {
                prompt_id,
                kind: match kind {
                    hs::CredentialPromptKind::UsernamePassword { username_hint } => {
                        CredentialPromptKind::UsernamePassword { username_hint }
                    }
                    hs::CredentialPromptKind::KeyPassphrase { key_name } => {
                        CredentialPromptKind::KeyPassphrase { key_name }
                    }
                },
                reason: match reason {
                    hs::PromptReason::Missing => PromptReason::Missing,
                    hs::PromptReason::Rejected => PromptReason::Rejected,
                },
                can_save,
                saving_replaces,
            },
            hs::SessionEvent::KbdInteractivePrompt {
                prompt_id,
                name,
                instructions,
                prompts,
            } => Self::KbdInteractivePrompt {
                prompt_id,
                name,
                instructions,
                prompts: prompts
                    .into_iter()
                    .map(|q| KbdQuestion {
                        text: q.text,
                        echo: q.echo,
                    })
                    .collect(),
            },
            hs::SessionEvent::Closed(reason) => Self::Closed {
                reason: reason.into(),
            },
        }
    }
}

/// One open SSH session. Dropping it closes the connection.
#[derive(uniffi::Object)]
pub struct SshSession {
    handle: hs::SessionHandle,
}

#[uniffi::export]
impl SshSession {
    /// The next event. After `Closed`, returns `Closed` again forever.
    pub async fn next_event(&self) -> SessionEvent {
        self.handle.next_event().await.into()
    }

    /// Keyboard input for the remote shell.
    pub fn send(&self, bytes: Vec<u8>) {
        self.handle.send(bytes);
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.handle
            .resize(hs::TermSize::new(cols.into(), rows.into()));
    }

    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        self.handle.answer_trust(prompt_id, trust);
    }

    /// `None` cancels the prompt.
    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        self.handle.answer_credential(
            prompt_id,
            answer.map(|a| hs::CredentialAnswer {
                username: a.username,
                secret: Zeroizing::new(a.secret),
                save: a.save,
            }),
        );
    }

    /// `None` cancels the prompt.
    pub fn answer_kbd_interactive(&self, prompt_id: u64, answers: Option<Vec<String>>) {
        self.handle.answer_kbd(prompt_id, answers);
    }

    /// Skips the wait before the next reconnect attempt.
    pub fn reconnect(&self) {
        self.handle.reconnect();
    }

    pub fn close(&self) {
        self.handle.close();
    }
}

/// The host that owns `endpoint`, if any.
fn host_of(tree: &Tree, endpoint: Uuid) -> Option<Uuid> {
    tree.iter()
        .find(|n| {
            n.as_host()
                .is_some_and(|h| h.endpoints.contains_key(&endpoint))
        })
        .map(|n| n.id)
}

fn saved_credential(c: &Credential) -> hs::SavedCredential {
    hs::SavedCredential {
        name: c.name.clone(),
        username: c.username.clone(),
        secret: match &c.secret {
            CredentialSecret::Password { password } => {
                hs::SavedSecret::Password(Zeroizing::new(password.expose().to_owned()))
            }
            CredentialSecret::SshKey {
                private_key,
                passphrase,
            } => hs::SavedSecret::Key {
                private_key: Zeroizing::new(private_key.expose().to_owned()),
                passphrase: passphrase
                    .as_ref()
                    .map(|p| Zeroizing::new(p.expose().to_owned())),
            },
        },
    }
}

/// A credential a prompt may update in place: one set on this host or
/// connection, never one inherited from a folder.
fn own_credential(origin: Origin, cred: CredRef) -> Option<Uuid> {
    match (cred, origin) {
        (CredRef::Saved(id), Origin::Own | Origin::Host) => Some(id),
        _ => None,
    }
}

fn is_password(c: Option<&Credential>) -> bool {
    matches!(
        c.map(|c| &c.secret),
        Some(CredentialSecret::Password { .. })
    )
}

fn is_key(c: Option<&Credential>) -> bool {
    matches!(c.map(|c| &c.secret), Some(CredentialSecret::SshKey { .. }))
}

/// Resolves one SSH connection into a session target. Runs under the core lock.
fn resolve_target(
    tree: &Tree,
    credentials: &std::collections::BTreeMap<Uuid, Credential>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<SshTarget, HaloError> {
    if !tree.is_live(host) {
        return Err(HaloError::invalid("This connection is in the Trash."));
    }
    let eff = tree
        .resolve(host, endpoint)
        .map_err(|_| HaloError::not_found())?;
    let EffectiveSettings::Ssh(ssh) = &eff.settings else {
        return Err(HaloError::invalid(
            "Only SSH connections can be opened so far.",
        ));
    };
    let address = eff.address.value.trim().to_owned();
    if address.is_empty() {
        return Err(HaloError::new(
            ErrorKind::NoAddress,
            "This computer has no address.",
            false,
        ));
    }
    let cred = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id),
        _ => None,
    };
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    Ok(SshTarget {
        host: address,
        port: eff.port.value,
        term: ssh.term_type.value.clone(),
        keepalive_secs: ssh.keepalive_secs.value,
        initial_command: ssh.initial_command.value.clone(),
        credential: cred.map(saved_credential),
        save_password: SaveOffer {
            can_save: true,
            replaces: is_password(own),
        },
        save_passphrase: SaveOffer {
            can_save: is_key(own),
            replaces: true,
        },
    })
}

/// The vault as one SSH session sees it.
struct CoreEnv {
    core: Weak<HaloCore>,
    host: Uuid,
    endpoint: Uuid,
}

impl CoreEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

fn env_error(e: HaloError) -> EnvError {
    match e.kind() {
        ErrorKind::Locked => EnvError::Locked,
        _ => EnvError::Other(e.to_string()),
    }
}

impl SshEnvironment for CoreEnv {
    fn resolve(&self) -> Result<SshTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_target(tree, creds, self.host, self.endpoint))
            .map_err(env_error)
    }

    fn known_host(&self, host: &str, port: u16) -> Result<Option<String>, EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.find_known_host(host, port, now)
                    .map_err(HaloError::from_repo)
            })
            .map(|k| k.map(|k| k.fingerprint))
            .map_err(env_error)
    }

    fn trust_host(&self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.trust_host(host, port, &key.key_type, &key.fingerprint, now)
                    .map(|_| ())
                    .map_err(HaloError::from_repo)
            })
            .map_err(env_error)
    }

    fn save_typed(&self, typed: &Typed) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = typed.clone();
        self.core()?
            .write(move |repo, tree, credentials, now| {
                save_typed(repo, tree, credentials, host, endpoint, typed, now)?;
                Ok((
                    (),
                    ChangeSet {
                        nodes: vec![host.to_string()],
                        credentials: true,
                        ..ChangeSet::default()
                    },
                ))
            })
            .map_err(env_error)
    }
}

/// Saves what the user typed:
/// - a password updates the host's (or connection's) own password credential,
///   or else becomes a new credential set on the host — or on the connection,
///   when the connection names its own credential setting;
/// - a key passphrase updates the host's or connection's own key credential.
///
/// A folder's credential is never changed.
fn save_typed(
    repo: &mut halo_core_store::Repository,
    tree: &mut Tree,
    credentials: &mut std::collections::BTreeMap<Uuid, Credential>,
    host: Uuid,
    endpoint: Uuid,
    typed: Typed,
    now: i64,
) -> Result<(), HaloError> {
    let eff = tree
        .resolve(host, endpoint)
        .map_err(|_| HaloError::not_found())?;
    let own = own_credential(eff.credential.origin, eff.credential.value);
    let mut existing = own.and_then(|id| credentials.get(&id).cloned());
    match typed {
        Typed::Password { username, password } => {
            if let Some(c) = existing.as_mut().filter(|c| is_password(Some(c))) {
                c.username = username;
                c.secret = CredentialSecret::Password {
                    password: SecretText::new(password.to_string()),
                };
                repo.save_credential(c, now).map_err(HaloError::from_repo)?;
                credentials.insert(c.id, c.clone());
                return Ok(());
            }
            let credential = Credential {
                id: Uuid::new_v4(),
                name: format!("{username}@{}", eff.address.value.trim()),
                username,
                domain: None,
                secret: CredentialSecret::Password {
                    password: SecretText::new(password.to_string()),
                },
            };
            repo.save_credential(&credential, now)
                .map_err(HaloError::from_repo)?;
            let id = credential.id;
            credentials.insert(id, credential);
            let on_endpoint = eff.credential.origin == Origin::Own;
            update_node(repo, tree, host, now, |n: &mut Node| {
                let h = n
                    .as_host_mut()
                    .ok_or_else(|| HaloError::invalid("Not a computer."))?;
                if on_endpoint {
                    if let Some(ep) = h.endpoints.get_mut(&endpoint) {
                        ep.credential = CredRef::Saved(id);
                    }
                } else {
                    h.credential = CredRef::Saved(id);
                }
                Ok(())
            })
        }
        Typed::KeyPassphrase(passphrase) => {
            if let Some(c) = existing.as_mut() {
                if let CredentialSecret::SshKey {
                    passphrase: stored, ..
                } = &mut c.secret
                {
                    *stored = Some(SecretText::new(passphrase.to_string()));
                    repo.save_credential(c, now).map_err(HaloError::from_repo)?;
                    credentials.insert(c.id, c.clone());
                }
            }
            Ok(())
        }
    }
}

#[uniffi::export]
impl HaloCore {
    /// Opens an SSH connection by its endpoint id. `cols`/`rows` are the
    /// terminal's size (0 for "not laid out yet": 80×24). The first event is
    /// `State { Connecting }`.
    pub fn open_ssh(
        self: Arc<Self>,
        endpoint_id: String,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<SshSession>, HaloError> {
        let endpoint = parse_id(&endpoint_id)?;
        let host = self.read(|tree, creds| {
            let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
            resolve_target(tree, creds, host, endpoint)?;
            Ok(host)
        })?;
        let env = Arc::new(CoreEnv {
            core: Arc::downgrade(&self),
            host,
            endpoint,
        });
        let handle = self.session_manager()?.open(
            hs::SshDriver::new(env),
            hs::TermSize::new(cols.into(), rows.into()),
        );
        Ok(Arc::new(SshSession { handle }))
    }

    /// Call when reachability changes; `true` makes waiting reconnects retry now.
    pub fn network_changed(&self, available: bool) {
        if let Some(m) = self.started_session_manager() {
            m.network_changed(available);
        }
    }
}

#[cfg(test)]
mod tests {
    use halo_core_model::{Endpoint, Inheritable, Protocol, ProtocolSettings};
    use halo_ssh_testserver::{TestServer, TestUser};

    use super::*;
    use crate::halo_core::unlocked_test_core;

    fn password_credential(name: &str, user: &str, pw: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: user.into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new(pw),
            },
        }
    }

    struct Fixture {
        host: Uuid,
        endpoint: Uuid,
    }

    /// Adds `credentials`, an optional folder with `folder_cred`, and a host at
    /// 127.0.0.1:`port` with one SSH connection using `host_cred`.
    fn add_host(
        core: &HaloCore,
        port: u16,
        protocol: Protocol,
        host_cred: CredRef,
        folder_cred: Option<CredRef>,
        credentials: Vec<Credential>,
    ) -> Fixture {
        core.write(move |repo, tree, creds, now| {
            for c in credentials {
                repo.save_credential(&c, now).unwrap();
                creds.insert(c.id, c);
            }
            let parent = folder_cred.map(|cred| {
                let mut folder = Node::new_folder("Prod", None, "a");
                folder.as_folder_mut().unwrap().defaults.credential = cred;
                repo.save_node(&folder, now).unwrap();
                let id = folder.id;
                tree.upsert(folder);
                id
            });
            let mut node = Node::new_host("test", parent, "b", "127.0.0.1");
            let host = node.as_host_mut().unwrap();
            host.credential = host_cred;
            let mut ep = Endpoint::new(ProtocolSettings::new_default(protocol));
            ep.port = Inheritable::Value(port);
            let endpoint = host.add_endpoint(ep);
            repo.save_node(&node, now).unwrap();
            let fixture = Fixture {
                host: node.id,
                endpoint,
            };
            tree.upsert(node);
            Ok((fixture, ChangeSet::default()))
        })
        .unwrap()
    }

    async fn next_non_output(s: &SshSession) -> SessionEvent {
        loop {
            match s.next_event().await {
                SessionEvent::Output { .. } => continue,
                other => return other,
            }
        }
    }

    async fn wait_for_output(s: &SshSession, needle: &str) -> String {
        let mut seen = String::new();
        while !seen.contains(needle) {
            match s.next_event().await {
                SessionEvent::Output { bytes } => seen.push_str(&String::from_utf8_lossy(&bytes)),
                SessionEvent::Closed { reason } => panic!("closed: {reason:?}"),
                _ => {}
            }
        }
        seen
    }

    fn state(state: SessionState) -> SessionEvent {
        SessionEvent::State { state }
    }

    fn host_credential(core: &HaloCore, host: Uuid) -> CredRef {
        core.read(|tree, _| Ok(tree.get(host).unwrap().as_host().unwrap().credential))
            .unwrap()
    }

    #[test]
    fn open_ssh_checks_the_connection_first() {
        let (_d, core) = unlocked_test_core();
        let missing = core.clone().open_ssh(Uuid::new_v4().to_string(), 80, 24);
        assert_eq!(missing.err().unwrap().kind(), ErrorKind::NotFound);

        let rdp = add_host(&core, 3389, Protocol::Rdp, CredRef::Prompt, None, vec![]);
        let err = core
            .clone()
            .open_ssh(rdp.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);

        let ssh = add_host(&core, 22, Protocol::Ssh, CredRef::Prompt, None, vec![]);
        core.write(|repo, tree, _, now| {
            update_node(repo, tree, ssh.host, now, |n| {
                n.as_host_mut().unwrap().address = "  ".into();
                Ok(())
            })?;
            Ok(((), ChangeSet::default()))
        })
        .unwrap();
        let err = core
            .clone()
            .open_ssh(ssh.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::NoAddress);

        core.trash_nodes(vec![ssh.host.to_string()]).unwrap();
        let err = core
            .clone()
            .open_ssh(ssh.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);

        core.lock();
        let err = core
            .clone()
            .open_ssh(ssh.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Locked);
    }

    #[tokio::test]
    async fn a_saved_password_connects_and_the_host_key_is_remembered() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let cred = password_credential("alice", "alice", "pw");
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Saved(cred.id),
            None,
            vec![cred],
        );

        let s = core
            .clone()
            .open_ssh(f.endpoint.to_string(), 100, 30)
            .unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        let SessionEvent::TrustPrompt {
            prompt_id, kind, ..
        } = s.next_event().await
        else {
            panic!("expected a trust prompt");
        };
        assert_eq!(kind, TrustKind::New);
        s.answer_trust(prompt_id, true);
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        assert_eq!(s.next_event().await, state(SessionState::Connected));
        wait_for_output(&s, "welcome").await;
        s.send(b"hi there\r".to_vec());
        wait_for_output(&s, "hi there").await;
        assert_eq!(server.log().sizes, vec![(100, 30)]);
        s.close();
        assert_eq!(
            next_non_output(&s).await,
            SessionEvent::Closed {
                reason: CloseReason::UserClosed
            }
        );

        // The key is now trusted: no prompt the second time.
        let s = core.clone().open_ssh(f.endpoint.to_string(), 0, 0).unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        assert_eq!(s.next_event().await, state(SessionState::Connected));
        // The server answers the PTY request before it sends the welcome.
        wait_for_output(&s, "welcome").await;
        assert_eq!(server.log().sizes.last(), Some(&(80, 24)));
    }

    /// Connects with a known host key and answers one credential prompt.
    async fn sign_in_with_prompt(
        core: &Arc<HaloCore>,
        server: &TestServer,
        f: &Fixture,
        expect_replaces: bool,
        expect_reason: PromptReason,
    ) {
        core.with_repo(|repo, now| {
            repo.trust_host(
                "127.0.0.1",
                server.port(),
                "ssh-ed25519",
                &halo_proto_ssh::fingerprint(&server.host_key()),
                now,
            )
            .map(|_| ())
            .map_err(HaloError::from_repo)
        })
        .unwrap();
        let s = core
            .clone()
            .open_ssh(f.endpoint.to_string(), 80, 24)
            .unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        let SessionEvent::CredentialPrompt {
            prompt_id,
            reason,
            can_save,
            saving_replaces,
            ..
        } = s.next_event().await
        else {
            panic!("expected a credential prompt");
        };
        assert_eq!(reason, expect_reason);
        assert!(can_save);
        assert_eq!(saving_replaces, expect_replaces);
        s.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: "alice".into(),
                secret: "pw".into(),
                save: true,
            }),
        );
        assert_eq!(s.next_event().await, state(SessionState::Connected));
    }

    async fn connects_without_prompting(core: &Arc<HaloCore>, f: &Fixture) {
        let s = core
            .clone()
            .open_ssh(f.endpoint.to_string(), 80, 24)
            .unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        assert_eq!(s.next_event().await, state(SessionState::Connected));
    }

    #[tokio::test]
    async fn saving_a_prompted_password_creates_a_credential_on_the_host() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Inherit,
            None,
            vec![],
        );
        sign_in_with_prompt(&core, &server, &f, false, PromptReason::Missing).await;

        let rows = core.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "alice@127.0.0.1");
        assert_eq!(rows[0].username, "alice");
        assert_eq!(
            host_credential(&core, f.host),
            CredRef::Saved(rows[0].id.parse().unwrap())
        );
        connects_without_prompting(&core, &f).await;
    }

    #[tokio::test]
    async fn saving_over_a_rejected_host_password_updates_it_in_place() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let old = password_credential("alice", "alice", "old");
        let old_id = old.id;
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Saved(old_id),
            None,
            vec![old],
        );
        sign_in_with_prompt(&core, &server, &f, true, PromptReason::Rejected).await;

        assert_eq!(core.credentials().unwrap().len(), 1);
        assert_eq!(host_credential(&core, f.host), CredRef::Saved(old_id));
        connects_without_prompting(&core, &f).await;
    }

    #[tokio::test]
    async fn a_folder_credential_is_never_overwritten() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let shared = password_credential("shared", "alice", "old");
        let shared_id = shared.id;
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Inherit,
            Some(CredRef::Saved(shared_id)),
            vec![shared],
        );
        sign_in_with_prompt(&core, &server, &f, false, PromptReason::Rejected).await;

        let stored = core.read(|_, creds| Ok(creds[&shared_id].clone())).unwrap();
        assert!(matches!(
            stored.secret,
            CredentialSecret::Password { ref password } if password.expose() == "old"
        ));
        let CredRef::Saved(new_id) = host_credential(&core, f.host) else {
            panic!("the host should now have its own credential");
        };
        assert_ne!(new_id, shared_id);
        connects_without_prompting(&core, &f).await;
    }
}
```

In `crates/ffi/src/lib.rs`, add `mod session;` after `mod inspector;`, and add this before `pub use tree::{…}`:
```rust
pub use session::{
    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
    SessionEvent, SessionState, SshSession, TrustKind,
};
```

- [ ] **Step 4: Run the tests, repeatedly.**

Run: `cargo build --workspace`, then `cargo test -p halo-ffi session::`
Expected: 5 passed.

Run: `for i in $(seq 1 5); do cargo test -q -p halo-ffi 2>&1 | grep "test result"; done`
Expected: every line reads `ok`.

Then run the full per-task gate.

- [ ] **Step 5: Commit.**
```bash
git add Cargo.lock crates/ffi
git commit -m "feat(ffi): SshSession with pulled events, open_ssh, KnownHost-backed CoreEnv"
```

---

### Task 10: FFI — SSH key generation, import, public key

**Files:**
- Create: `crates/ffi/src/keys.rs`
- Modify: `crates/ffi/src/error.rs`, `crates/ffi/src/lib.rs`

**Interfaces:**
- **Consumes:** from `halo_proto_ssh::{…}`, `parse_private_key`, `public_key_of`, `generate_ed25519`, `public_line`, `fingerprint`, `key_type` and `KeyError` (Task 2); `ErrorKind`'s key kinds (Task 9); `tree::{clean, parse_id}`; `HaloCore::{read, write}`.
- **Produces:** `HaloError::from_key(KeyError)`.
- **Produces (Swift-facing):** `SshPublicKeyInfo { line, fingerprint, key_type }`.
- **Produces (Swift-facing):** new `HaloCore` methods:
  - `generate_ssh_key(name, username) -> String /* credential id */`
  - `import_ssh_key(name, username, key: Vec<u8>, passphrase: Option<String>, save_passphrase: bool) -> String`
  - `ssh_public_key(credential_id) -> SshPublicKeyInfo`

- [ ] **Step 1: Add the error mapping.** In `crates/ffi/src/error.rs`, add `use halo_proto_ssh::KeyError;` after the `halo_core_vault` import. Then add this method before `from_repo`:
```rust
    pub(crate) fn from_key(e: KeyError) -> Self {
        match e {
            KeyError::Invalid => Self::new(
                ErrorKind::InvalidKey,
                "That isn't a private key Halo can read.",
                false,
            ),
            KeyError::NeedsPassphrase => Self::new(
                ErrorKind::WrongKeyPassphrase,
                "This key is encrypted. Enter its passphrase.",
                true,
            ),
            KeyError::WrongPassphrase => Self::new(
                ErrorKind::WrongKeyPassphrase,
                "That passphrase doesn't unlock the key.",
                true,
            ),
            KeyError::Unsupported(kind) => Self::new(
                ErrorKind::UnsupportedKeyType,
                format!("Halo doesn't support {kind} keys yet."),
                false,
            ),
        }
    }
```

- [ ] **Step 2: Write the failing tests.** Create `crates/ffi/src/keys.rs` containing only its test module. The tests read Task 2's fixtures from `../proto-ssh/tests/fixtures`.

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::CredKindTag;
    use crate::error::ErrorKind;
    use crate::halo_core::unlocked_test_core;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../proto-ssh/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn fixture_fingerprint(name: &str) -> String {
        let public = String::from_utf8(fixture(&format!("{name}.pub"))).unwrap();
        let key = halo_proto_ssh::PublicKey::from_openssh(public.trim()).unwrap();
        fingerprint(&key)
    }

    fn stored_passphrase(core: &HaloCore, id: &str) -> Option<String> {
        let id: Uuid = id.parse().unwrap();
        core.read(|_, creds| match &creds[&id].secret {
            CredentialSecret::SshKey { passphrase, .. } => {
                Ok(passphrase.as_ref().map(|p| p.expose().to_owned()))
            }
            CredentialSecret::Password { .. } => panic!("not a key"),
        })
        .unwrap()
    }

    #[test]
    fn generated_keys_become_credentials_with_a_public_key() {
        let (_d, core) = unlocked_test_core();
        let id = core
            .generate_ssh_key("Laptop".into(), " spencer ".into())
            .unwrap();
        let rows = core.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, CredKindTag::SshKey);
        assert_eq!(rows[0].username, "spencer");
        let info = core.ssh_public_key(id).unwrap();
        assert_eq!(info.key_type, "ssh-ed25519");
        assert!(info.line.starts_with("ssh-ed25519 AAAA"));
        assert!(info.line.ends_with(" Laptop"));
        assert!(info.fingerprint.starts_with("SHA256:"));
        assert_eq!(
            core.generate_ssh_key("  ".into(), "x".into())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn importing_checks_the_key_and_its_passphrase() {
        let (_d, core) = unlocked_test_core();
        let kind = |r: Result<String, HaloError>| r.err().unwrap().kind();
        assert_eq!(
            kind(core.import_ssh_key("k".into(), "u".into(), b"nope".to_vec(), None, false)),
            ErrorKind::InvalidKey
        );
        assert_eq!(
            kind(core.import_ssh_key("k".into(), "u".into(), vec![0xff, 0xfe], None, false)),
            ErrorKind::InvalidKey
        );
        let enc = fixture("ed25519_enc");
        assert_eq!(
            kind(core.import_ssh_key("k".into(), "u".into(), enc.clone(), None, false)),
            ErrorKind::WrongKeyPassphrase
        );
        assert_eq!(
            kind(core.import_ssh_key(
                "k".into(),
                "u".into(),
                enc.clone(),
                Some("wrong".into()),
                true
            )),
            ErrorKind::WrongKeyPassphrase
        );
        assert!(core.credentials().unwrap().is_empty());

        let kept = core
            .import_ssh_key(
                "kept".into(),
                "u".into(),
                enc.clone(),
                Some("fixture-pass".into()),
                true,
            )
            .unwrap();
        assert_eq!(
            stored_passphrase(&core, &kept).as_deref(),
            Some("fixture-pass")
        );
        let unsaved = core
            .import_ssh_key(
                "unsaved".into(),
                "u".into(),
                enc,
                Some("fixture-pass".into()),
                false,
            )
            .unwrap();
        assert_eq!(stored_passphrase(&core, &unsaved), None);
        // A passphrase given for a plain key is never stored.
        let plain = core
            .import_ssh_key(
                "plain".into(),
                "u".into(),
                fixture("rsa_pkcs8"),
                Some("unused".into()),
                true,
            )
            .unwrap();
        assert_eq!(stored_passphrase(&core, &plain), None);
        assert_eq!(core.credentials().unwrap().len(), 3);
    }

    #[test]
    fn public_keys_match_ssh_keygen() {
        let (_d, core) = unlocked_test_core();
        for (name, pass) in [("ecdsa", None), ("ed25519_enc", Some("fixture-pass"))] {
            let id = core
                .import_ssh_key(
                    name.into(),
                    "u".into(),
                    fixture(name),
                    pass.map(Into::into),
                    false,
                )
                .unwrap();
            // The encrypted OpenSSH key's public half needs no passphrase.
            let info = core.ssh_public_key(id).unwrap();
            assert_eq!(info.fingerprint, fixture_fingerprint(name), "{name}");
        }

        let pem = core
            .import_ssh_key(
                "pem".into(),
                "u".into(),
                fixture("rsa_pkcs1_enc"),
                Some("fixture-pass".into()),
                false,
            )
            .unwrap();
        assert_eq!(
            core.ssh_public_key(pem).err().unwrap().kind(),
            ErrorKind::WrongKeyPassphrase
        );

        let pw = core
            .create_credential(crate::credentials::CredentialInput {
                name: "pw".into(),
                username: "u".into(),
                domain: None,
                secret: crate::credentials::SecretInput::Password {
                    password: "x".into(),
                },
            })
            .unwrap();
        assert_eq!(
            core.ssh_public_key(pw).err().unwrap().kind(),
            ErrorKind::Invalid
        );
    }
}
```

In `crates/ffi/src/lib.rs`, add `mod keys;` after `mod inspector;`, and add `pub use keys::SshPublicKeyInfo;` before `pub use session::{…}`.

Run: `cargo test -p halo-ffi keys::`
Expected: compile errors for the missing methods.

- [ ] **Step 3: Implement.** Put this above the test module in `keys.rs`:

```rust
use halo_core_model::{Credential, CredentialSecret, SecretText};
use halo_proto_ssh::{
    fingerprint, generate_ed25519, key_type, parse_private_key, public_key_of, public_line,
    KeyError,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{clean, parse_id};

/// A key credential's public half, for `authorized_keys`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SshPublicKeyInfo {
    /// `ssh-ed25519 AAAA… name`
    pub line: String,
    /// `SHA256:…`
    pub fingerprint: String,
    /// e.g. `ssh-ed25519`
    pub key_type: String,
}

impl HaloCore {
    fn add_key_credential(
        &self,
        name: &str,
        username: &str,
        private_key: Zeroizing<String>,
        passphrase: Option<Zeroizing<String>>,
    ) -> Result<String, HaloError> {
        let credential = Credential {
            id: Uuid::new_v4(),
            name: clean(name, "Enter a name.")?,
            username: username.trim().to_owned(),
            domain: None,
            secret: CredentialSecret::SshKey {
                private_key: SecretText::new(private_key.as_str()),
                passphrase: passphrase.map(|p| SecretText::new(p.as_str())),
            },
        };
        self.write(move |repo, _, credentials, now| {
            repo.save_credential(&credential, now)
                .map_err(HaloError::from_repo)?;
            let id = credential.id;
            credentials.insert(id, credential);
            Ok((
                id.to_string(),
                ChangeSet {
                    credentials: true,
                    ..ChangeSet::default()
                },
            ))
        })
    }
}

#[uniffi::export]
impl HaloCore {
    /// Creates a new Ed25519 key credential. The vault encrypts it, so it has
    /// no passphrase of its own. Returns the credential id.
    pub fn generate_ssh_key(&self, name: String, username: String) -> Result<String, HaloError> {
        let name = clean(&name, "Enter a name.")?;
        let key = generate_ed25519(&name);
        self.add_key_credential(&name, &username, key, None)
    }

    /// Imports an OpenSSH or PEM private key file. An encrypted key needs its
    /// `passphrase`, which is checked and kept only if `save_passphrase`.
    /// Returns the credential id.
    pub fn import_ssh_key(
        &self,
        name: String,
        username: String,
        key: Vec<u8>,
        passphrase: Option<String>,
        save_passphrase: bool,
    ) -> Result<String, HaloError> {
        let text = Zeroizing::new(
            String::from_utf8(key).map_err(|_| HaloError::from_key(KeyError::Invalid))?,
        );
        let passphrase = passphrase.map(Zeroizing::new);
        let encrypted = matches!(
            parse_private_key(&text, None),
            Err(KeyError::NeedsPassphrase)
        );
        parse_private_key(&text, passphrase.as_deref().map(String::as_str))
            .map_err(HaloError::from_key)?;
        let keep = passphrase.filter(|_| encrypted && save_passphrase);
        self.add_key_credential(&name, &username, text, keep)
    }

    /// The public key of an SSH key credential.
    pub fn ssh_public_key(&self, credential_id: String) -> Result<SshPublicKeyInfo, HaloError> {
        let id = parse_id(&credential_id)?;
        self.read(|_, credentials| {
            let c = credentials.get(&id).ok_or_else(HaloError::not_found)?;
            let CredentialSecret::SshKey {
                private_key,
                passphrase,
            } = &c.secret
            else {
                return Err(HaloError::invalid(
                    "Only SSH key credentials have a public key.",
                ));
            };
            let public = public_key_of(
                private_key.expose(),
                passphrase.as_ref().map(SecretText::expose),
            )
            .map_err(HaloError::from_key)?;
            Ok(SshPublicKeyInfo {
                line: public_line(&public, &c.name),
                fingerprint: fingerprint(&public),
                key_type: key_type(&public),
            })
        })
    }
}
```

- [ ] **Step 4: Run the tests.**

Run: `cargo test -p halo-ffi`
Expected: 46 passed. Then run the full per-task gate. The whole workspace should be about 227 tests.

- [ ] **Step 5: Commit.**
```bash
git add crates/ffi
git commit -m "feat(ffi): generate and import SSH keys; public key info"
```

---

### Task 11: Bindings, app build, CI and docs

**Files:**
- Modify: `.gitea/workflows/ci.yml`, `docs/superpowers/2026-10-20-core-foundation-followups.md`, `docs/superpowers/specs/2026-10-21-halo-ssh-tabs-design.md`
- Create: `docs/superpowers/plans/2026-10-21-halo-ffi-ssh-swift-api.txt`

**Interfaces:**
- **Produces:** the generated Swift API for Plan C2 to write against, and a CI job that builds `test-sshd` on the macOS runner.

- [ ] **Step 1: Build the XCFramework and the bindings.**

Run: `scripts/build-xcframework.sh`
Expected: it ends with `built …/HaloCore.xcframework`. ring builds for all four Apple targets, and no aws-lc or OpenSSL appears in `cargo tree -p halo-ffi -e normal | grep -iE "aws-lc|openssl"`, which prints nothing.

- [ ] **Step 2: Confirm the app still builds.** The new `ErrorKind` cases and types must not break existing Swift.

Run:
```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' \
  CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= \
  HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements -quiet
```
Expected: `** BUILD SUCCEEDED **`, or no errors with `-quiet`.

- [ ] **Step 3: Record the Swift API for Plan C2.**

Run:
```bash
grep -nE "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" \
  app/Generated/halo_ffi.swift \
  | grep -iE "SshSession|SessionEvent|SessionState|CloseReason|NetworkKind|TrustKind|CredentialPromptKind|PromptReason|KbdQuestion|CredentialAnswer|SshPublicKeyInfo|openSsh|networkChanged|generateSshKey|importSshKey|sshPublicKey|nextEvent|answer|ErrorKind|noAddress|invalidKey|wrongKeyPassphrase|unsupportedKeyType" \
  > docs/superpowers/plans/2026-10-21-halo-ffi-ssh-swift-api.txt
wc -l docs/superpowers/plans/2026-10-21-halo-ffi-ssh-swift-api.txt
```
Expected: about 100 lines, including ones containing `nextEvent() async` and `openSsh(endpointId: String, cols: UInt16, rows: UInt16)`. If either is missing, open the generated file, then fix the `grep` so they're included. Don't hand-edit the result.

- [ ] **Step 4: Build `test-sshd` in CI.** In `.gitea/workflows/ci.yml`, in the `apple` job, add this step after `Build XCFramework`. Plan C2 starts the server before the UI tests.
```yaml
      - name: Build test-sshd
        run: |
          export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
          cargo build --locked -p halo-ssh-testserver --bin test-sshd
```

- [ ] **Step 5: Update the docs.**
  - **The follow-ups file** (`docs/superpowers/2026-10-20-core-foundation-followups.md`), under "Requirements for the Sync plan": change "**Purge Trash after 30 days**, and the **trust records** (`KnownHost`, `PinnedCert`)." to "**Purge Trash after 30 days**. Sync `KnownHost` records (stored since Plan C1) and add `PinnedCert`."
  - **The SSH spec** (`docs/superpowers/specs/2026-10-21-halo-ssh-tabs-design.md`): add a section `## 11. Changes made while planning C1` at the end, listing the "Deviations from the spec" bullets from this plan, word for word.

- [ ] **Step 6: Run the final gate and commit.**

Run: the full per-task gate.
```bash
git add .gitea/workflows/ci.yml docs/superpowers
git commit -m "chore: Swift API record for C2, CI builds test-sshd, docs for C1"
```

---

## Spec coverage (C1)

| Spec | Where |
|---|---|
| §3 `KnownHost`: one per (host, port), encrypted, ready to sync | Task 1 |
| §4 `proto-ssh`: 15 s timeout, host-key callback, sign-in order, keyboard-interactive, PTY/shell/initial command, exit status | Tasks 4, 5; initial command in Task 8 |
| §4 Keys: parse OpenSSH/PEM, generate Ed25519, public line, fingerprints matching `ssh-keygen` | Task 2 |
| §4 `session`: runtime, `ProtocolDriver` (named `Driver`), state machine, 64 KiB coalescing, 1 MiB pause | Tasks 6, 7 |
| §5 FFI: pulled events, commands, `open_ssh`, `network_changed`, key API, new error kinds, prompts as events | Tasks 9, 10 |
| §6 Connecting: focus or new tab is C2; trust New/Changed; one Rejected re-prompt; save-on-success rules | Tasks 5, 8, 9 |
| §6 Keepalive and loss; reconnect backoff 1→30 s, 5-minute give-up, immediate retry when the network returns, stop on a changed key, reuse of typed answers, clean exit not retried | Tasks 4 (keepalive), 7, 8 |
| §6 Platform events (backgrounding, sleep, lock, quit) and tab persistence | C2. The locked-vault reconnect is in Task 8. |
| §8 Errors: `CloseReason` set; key errors as `HaloError` | Tasks 7, 9, 10 |
| §9 Rust tests: in-process server, every listed case | Tasks 2–10 |
| §9 App: `test-sshd` | Task 3 (binary), Task 11 (CI build). C2 runs it. |
| §10 C1 deliverables | All tasks |

