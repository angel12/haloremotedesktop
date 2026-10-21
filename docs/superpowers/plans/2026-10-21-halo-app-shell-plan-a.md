# Halo App Shell — Plan A: Foundations for the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Harden the vault, add the `halo-ffi` UniFFI crate with the vault lifecycle, build it as an XCFramework, and ship a SwiftUI app for macOS/iOS/iPadOS 26 that can create a vault, show and confirm the Recovery Key, and lock and unlock with Face ID/Touch ID or the passphrase. A macOS CI job builds and tests it all.

**Architecture:**
- **Rust:** the core crates gain a header key check, a KDF floor, a checksummed Recovery Key, WAL mode, quarantine export, verified repositories and `Node.favorite`.
- **FFI:** a new `crates/ffi` (`halo-ffi`) exposes one coarse UniFFI object, `HaloCore`, that owns the store and the unlocked state. `scripts/build-xcframework.sh` packages it with its generated Swift bindings.
- **App:** an XcodeGen project in `app/` contains one multiplatform `Halo` target. Its `@MainActor @Observable` `CoreStore` drives the vault screens and calls Rust from detached tasks.

**Tech Stack:** Rust 1.99 (rustup), UniFFI 0.32, sha2, rusqlite, SwiftUI (Swift 6, strict concurrency), XcodeGen 2.46, Xcode 27, Keychain/LocalAuthentication, Gitea Actions.

**Spec:** `docs/superpowers/specs/2026-10-21-halo-app-shell-design.md` (§1–§5, §7–§9 for Plan A). The parent spec is `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`.

## Global Constraints

- Bundle ID `com.spencermcguire.halord`; team `Z4JCFHY88D`. Deployment targets: iOS 26.0, macOS 26.0. The iCloud container `iCloud.com.spencermcguire.halord` is not used in Plan A.
- Rust: always `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. Run cargo with `--locked`, except in the task that adds new dependencies; that task updates and commits `Cargo.lock`.
- Every Rust crate keeps `#![forbid(unsafe_code)]` **except** `halo-ffi`, whose UniFFI scaffolding generates `extern "C"` glue.
- Per-task gate: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`. Swift tasks also run their `xcodebuild` commands.
- Secrets: no API returns secret material, except `KeyHandoff` (the 32-byte vault key handed to Swift for the Keychain). Passphrases and Recovery Key strings are zeroized in Rust after use.
- `KdfParams::DEFAULT` = m 65536 KiB, t 3, p 1. `MIN_CREATE` = m 19456 KiB, t 2, p 1. Read bounds = m 8–262144 KiB, t 1–10, p 1–4.
- Recovery code format: `key[16] ‖ SHA-256(key)[..2]` → 29 base32 chars, shown as `XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX` (34 chars). On input, look-alikes are mapped: `0→O`, `1→I`, `8→B`.
- Keychain item: generic password, service `com.spencermcguire.halord.vault`, account `vault-key`, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` + `.userPresence`, not synchronizable, data-protection keychain on macOS.
- Agents never use MCP or connector tools, and never push.

## Deviations from the spec (decided while planning)

- **No async exports.** The slow Argon2 calls (`create_vault`, the unlocks, `change_passphrase`) are synchronous in Rust. Swift runs them inside `Task.detached`. Rust releases its lock around the KDF so `state()` never blocks. This avoids an async runtime in the FFI.
- **`HaloError` shape.** It is a UniFFI error *enum* with one variant, `Failed { kind, message, retryable }`, because UniFFI errors must be enums. The spec's `Internal` kind is named `Unexpected`, because `internal` is a Swift keyword.
- **No iCloud entitlement yet.** Restricted entitlements stop ad-hoc and unsigned CI builds from launching. The entitlement is added in the sync milestone. Reserve the container in the developer portal any time.
- **UI tests use the real KDF.** There is no `-HaloTestKdf`. UI tests pass `-HaloTestDataName <name> -HaloResetData YES -HaloNoKeychain YES`, which are honoured only in Debug builds. That gives a temporary data folder and a key store that never stores anything, so unlock goes through the passphrase.
- **CI runs macOS unit tests only, and all tests on the iOS Simulator.** macOS UI tests need accessibility permissions on the runner, so they run locally.
- **The Recovery Key screen offers Copy and Share** (Share covers save, print and Notes). It has no dedicated PDF renderer.
- **The module is `halo_core.rs`, not `core.rs`.** A module named `core` would shadow Rust's `core` crate.

---

### Task 1: KDF floor and the `test-support` feature

**Files:**
- Modify: `crates/core-vault/Cargo.toml`, `crates/core-vault/src/error.rs`, `crates/core-vault/src/header.rs`

**Interfaces:**
- Produces:
  - `KdfParams::MIN_CREATE`;
  - `VaultError::WeakKdf`;
  - `KdfParams::INSECURE_FOR_TESTS`, compiled only with `cfg(test)` or feature `test-support`;
  - cargo feature `halo-core-vault/test-support`.
- `create_vault` and `change_passphrase` reject any KDF below `MIN_CREATE` (any field lower), except `INSECURE_FOR_TESTS` in test-support builds. Unlock paths are unaffected.

- [ ] **Step 1: Add the feature and the error variant**

`crates/core-vault/Cargo.toml`, append:
```toml
[features]
# Exposes KdfParams::INSECURE_FOR_TESTS to dependent crates' tests. Never enable in app builds.
test-support = []
```

`crates/core-vault/src/error.rs`, add before `Kdf(String)`:
```rust
    #[error("key derivation settings are weaker than the minimum for a new passphrase")]
    WeakKdf,
```

- [ ] **Step 2: Write the failing tests**

In `crates/core-vault/src/header.rs`, add to `mod tests`:
```rust
    #[test]
    fn create_rejects_kdf_below_minimum() {
        let weak = KdfParams { m_cost_kib: 16, t_cost: 1, p_cost: 1 };
        assert_eq!(create_vault("pw", weak).err().unwrap(), VaultError::WeakKdf);
        let low_t = KdfParams { t_cost: 1, ..KdfParams::MIN_CREATE };
        assert_eq!(create_vault("pw", low_t).err().unwrap(), VaultError::WeakKdf);
    }

    #[test]
    fn create_accepts_minimum() {
        assert!(create_vault("pw", KdfParams::MIN_CREATE).is_ok());
    }

    #[test]
    fn change_rejects_kdf_below_minimum() {
        let v = create_vault("old", KDF).unwrap();
        let weak = KdfParams { m_cost_kib: 16, t_cost: 1, p_cost: 1 };
        assert_eq!(
            v.header.change_passphrase("old", "new", weak).unwrap_err(),
            VaultError::WeakKdf
        );
    }

    #[test]
    fn min_create_matches_spec() {
        assert_eq!(
            KdfParams::MIN_CREATE,
            KdfParams { m_cost_kib: 19_456, t_cost: 2, p_cost: 1 }
        );
    }
```
In the existing `change_passphrase_can_strengthen_kdf` test, replace the `stronger` literal with `let stronger = KdfParams::MIN_CREATE;`.

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-vault`
Expected: compile errors (`no associated item named MIN_CREATE`).

- [ ] **Step 4: Implement**

In `header.rs`, replace the `INSECURE_FOR_TESTS` constant and add the floor:
```rust
    /// Minimum strength for creating a vault or setting a passphrase (OWASP Argon2id floor).
    pub const MIN_CREATE: KdfParams = KdfParams {
        m_cost_kib: 19_456,
        t_cost: 2,
        p_cost: 1,
    };
    /// Fast and insecure. Tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub const INSECURE_FOR_TESTS: KdfParams = KdfParams {
        m_cost_kib: 8,
        t_cost: 1,
        p_cost: 1,
    };

    #[cfg(any(test, feature = "test-support"))]
    fn is_test_params(&self) -> bool {
        *self == Self::INSECURE_FOR_TESTS
    }

    #[cfg(not(any(test, feature = "test-support")))]
    fn is_test_params(&self) -> bool {
        false
    }

    /// Rejects parameters that are invalid or weaker than [`Self::MIN_CREATE`].
    fn check_create(&self) -> Result<(), VaultError> {
        self.validate()?;
        let min = Self::MIN_CREATE;
        if self.is_test_params()
            || (self.m_cost_kib >= min.m_cost_kib
                && self.t_cost >= min.t_cost
                && self.p_cost >= min.p_cost)
        {
            Ok(())
        } else {
            Err(VaultError::WeakKdf)
        }
    }
```
In `create_vault`, right after `let passphrase = normalize_new(passphrase)?;`, add `kdf.check_create()?;`.
In `change_passphrase`, right after `let new_passphrase = normalize_new(new_passphrase)?;`, add `kdf.check_create()?;`.

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked`
Expected: all green.
```bash
git add crates/core-vault
git commit -m "feat(vault): enforce a KDF minimum for new passphrases; gate test params"
```

---

### Task 2: Header key check

**Files:**
- Modify: `Cargo.toml` (workspace deps), `crates/core-vault/Cargo.toml`, `crates/core-vault/src/error.rs`, `crates/core-vault/src/header.rs`, `Cargo.lock`

**Interfaces:**
- Consumes: `seal`, `open`, `Envelope`, `RecordAad` (envelope.rs); `wrap_aad` (header.rs).
- Produces:
  - `VaultHeader.key_check: Vec<u8>`;
  - `VaultHeader::verify_key(&self, &VaultKey) -> Result<(), VaultError>`, which returns `WrongVaultKey` when the key can't open the check and `Malformed` when the digest differs;
  - `VaultError::WrongVaultKey`.
- `unlock_with_passphrase`, `unlock_with_recovery` and `change_passphrase` all verify. `create_vault` and `change_passphrase` write the check.

- [ ] **Step 1: Add sha2**

Workspace `Cargo.toml` `[workspace.dependencies]`: add `sha2 = "0.10"`. `crates/core-vault/Cargo.toml` `[dependencies]`: add `sha2.workspace = true`.

`error.rs`, add:
```rust
    #[error("this key does not belong to this vault")]
    WrongVaultKey,
```

- [ ] **Step 2: Write the failing tests** (add to `header.rs` `mod tests`)

```rust
    #[test]
    fn verify_key_accepts_own_key() {
        let v = create_vault("pw", KDF).unwrap();
        v.header.verify_key(&v.key).unwrap();
    }

    #[test]
    fn verify_key_rejects_another_vaults_key() {
        let a = create_vault("pw", KDF).unwrap();
        let b = create_vault("pw", KDF).unwrap();
        assert_eq!(a.header.verify_key(&b.key).unwrap_err(), VaultError::WrongVaultKey);
        assert_eq!(b.header.verify_key(&a.key).unwrap_err(), VaultError::WrongVaultKey);
    }

    #[test]
    fn verify_key_detects_tampered_fields() {
        let v = create_vault("pw", KDF).unwrap();
        let tampered: Vec<VaultHeader> = vec![
            VaultHeader { passphrase_kdf: KdfParams { t_cost: 2, ..KDF }, ..v.header.clone() },
            VaultHeader { recovery_kdf: KdfParams { t_cost: 2, ..KDF }, ..v.header.clone() },
            VaultHeader { passphrase_salt: [9; 16], ..v.header.clone() },
            VaultHeader { recovery_salt: [9; 16], ..v.header.clone() },
            VaultHeader { version: 2, ..v.header.clone() },
            VaultHeader { wrapped_by_recovery: vec![1, 2, 3], ..v.header.clone() },
        ];
        for h in tampered {
            assert_eq!(h.verify_key(&v.key).unwrap_err(), VaultError::Malformed);
        }
    }

    #[test]
    fn unlock_paths_verify_and_change_rewrites_check() {
        let v = create_vault("old", KDF).unwrap();
        let h2 = v.header.change_passphrase("old", "new", KDF).unwrap();
        assert_ne!(h2.key_check, v.header.key_check);
        h2.verify_key(&v.key).unwrap();
        // A header whose check was swapped in from another vault fails on unlock.
        let other = create_vault("new", KDF).unwrap();
        let spliced = VaultHeader { key_check: other.header.key_check.clone(), ..h2.clone() };
        assert_eq!(
            spliced.unlock_with_passphrase("new").unwrap_err(),
            VaultError::WrongVaultKey
        );
    }
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test -p halo-core-vault` (no `--locked`; this adds a dependency).
Expected: compile errors (`no field key_check`, `no method verify_key`).

- [ ] **Step 4: Implement**

In `header.rs`:
- Add `use sha2::{Digest, Sha256};`.
- Add `const RT_KEY_CHECK: &str = "vault-header/check";`.
- Add the field `pub key_check: Vec<u8>,` as the **last** field of `VaultHeader`, with the doc comment `/// Envelope sealed with the Vault Key over a digest of every other field.`
- In `create_vault`, build the header with `key_check: Vec::new(),`, make it `let mut header`, then call `header.seal_check(&key)?;` before returning.
- In `change_passphrase`, after `next.wrapped_by_passphrase = ...`, add `next.seal_check(&key)?;`.
- Change both unlock methods to verify before returning:
```rust
    pub fn unlock_with_passphrase(&self, passphrase: &str) -> Result<VaultKey, VaultError> {
        let passphrase = normalize(passphrase);
        let kek = derive_kek(
            passphrase.as_bytes(),
            &self.passphrase_salt,
            self.passphrase_kdf,
        )?;
        let key = unwrap(
            &kek,
            self.vault_id,
            RT_WRAP_PASSPHRASE,
            &self.wrapped_by_passphrase,
        )?;
        self.verify_key(&key)?;
        Ok(key)
    }

    pub fn unlock_with_recovery(&self, recovery_key: &RecoveryKey) -> Result<VaultKey, VaultError> {
        let kek = derive_kek(
            recovery_key.as_bytes(),
            &self.recovery_salt,
            self.recovery_kdf,
        )?;
        let key = unwrap(
            &kek,
            self.vault_id,
            RT_WRAP_RECOVERY,
            &self.wrapped_by_recovery,
        )?;
        self.verify_key(&key)?;
        Ok(key)
    }
```
- Add to `impl VaultHeader`:
```rust
    /// SHA-256 over every field except `key_check`, in a fixed order with length prefixes.
    fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hasher.update((bytes.len() as u32).to_be_bytes());
            hasher.update(bytes);
        };
        field(&self.version.to_be_bytes());
        field(self.vault_id.as_bytes());
        field(&self.key_id.to_be_bytes());
        for kdf in [self.passphrase_kdf, self.recovery_kdf] {
            field(&kdf.m_cost_kib.to_be_bytes());
            field(&kdf.t_cost.to_be_bytes());
            field(&kdf.p_cost.to_be_bytes());
        }
        field(&self.passphrase_salt);
        field(&self.recovery_salt);
        field(&self.wrapped_by_passphrase);
        field(&self.wrapped_by_recovery);
        let mut out = [0u8; 32];
        out.copy_from_slice(&hasher.finalize());
        out
    }

    fn seal_check(&mut self, key: &VaultKey) -> Result<(), VaultError> {
        let digest = self.digest();
        let env = seal(key, self.key_id, &wrap_aad(self.vault_id, RT_KEY_CHECK), &digest)?;
        self.key_check = env.to_bytes();
        Ok(())
    }

    /// Proves `key` belongs to this vault and that no header field was altered.
    pub fn verify_key(&self, key: &VaultKey) -> Result<(), VaultError> {
        let env = Envelope::from_bytes(&self.key_check).map_err(|_| VaultError::Malformed)?;
        let plain = open(key, self.key_id, &wrap_aad(self.vault_id, RT_KEY_CHECK), &env)
            .map_err(|e| match e {
                VaultError::Decrypt => VaultError::WrongVaultKey,
                other => other,
            })?;
        if plain.as_slice() == self.digest().as_slice() {
            Ok(())
        } else {
            Err(VaultError::Malformed)
        }
    }
```

- [ ] **Step 5: Run the gate and commit**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`. `Cargo.lock` now includes sha2.
```bash
git add Cargo.toml Cargo.lock crates/core-vault
git commit -m "feat(vault): add header key check binding the vault key to every header field"
```

---

### Task 3: Recovery Key with checksum and look-alike mapping

**Files:**
- Modify: `crates/core-vault/src/error.rs`, `crates/core-vault/src/recovery.rs`

**Interfaces:**
- Produces:
  - `VaultError::RecoveryKeyTypo`;
  - `RecoveryKey::display()`, now 34 chars in groups of 5;
  - `RecoveryKey::parse()`, which reports typos separately.

- [ ] **Step 1: Add the error variant** to `error.rs`:
```rust
    #[error("the recovery key has a typo")]
    RecoveryKeyTypo,
```

- [ ] **Step 2: Replace the tests** in `recovery.rs` `mod tests`:
```rust
    #[test]
    fn display_is_29_chars_in_six_groups() {
        let shown = RecoveryKey::generate().display();
        assert_eq!(shown.len(), 34);
        let groups: Vec<&str> = shown.split('-').collect();
        assert_eq!(groups.iter().map(|g| g.len()).collect::<Vec<_>>(), [5, 5, 5, 5, 5, 4]);
    }

    #[test]
    fn display_parse_roundtrip_is_forgiving() {
        let rk = RecoveryKey::generate();
        let shown = rk.display();
        assert_eq!(RecoveryKey::parse(&shown).unwrap().as_bytes(), rk.as_bytes());
        let sloppy = shown.to_lowercase().replace('-', " ");
        assert_eq!(RecoveryKey::parse(&sloppy).unwrap().as_bytes(), rk.as_bytes());
    }

    #[test]
    fn lookalikes_are_mapped() {
        let rk = RecoveryKey::from_test_bytes([0x6b; 16]);
        let shown = rk.display();
        let typed = shown.replace('O', "0").replace('I', "1").replace('B', "8");
        assert_eq!(RecoveryKey::parse(&typed).unwrap().as_bytes(), rk.as_bytes());
    }

    #[test]
    fn single_character_typo_is_reported_as_typo() {
        let rk = RecoveryKey::from_test_bytes([7; 16]);
        let mut chars: Vec<char> = rk.display().chars().collect();
        chars[2] = if chars[2] == 'A' { 'C' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(RecoveryKey::parse(&typo).unwrap_err(), VaultError::RecoveryKeyTypo);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(RecoveryKey::parse("not-a-key").unwrap_err(), VaultError::BadRecoveryKeyFormat);
        assert_eq!(RecoveryKey::parse("").unwrap_err(), VaultError::BadRecoveryKeyFormat);
        let short = &RecoveryKey::generate().display()[..20];
        assert_eq!(RecoveryKey::parse(short).unwrap_err(), VaultError::BadRecoveryKeyFormat);
    }

    #[test]
    fn debug_is_redacted() {
        assert_eq!(format!("{:?}", RecoveryKey::generate()), "RecoveryKey(***)");
    }
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-vault recovery`
Expected: compile error (`no function from_test_bytes`).

- [ ] **Step 4: Implement**

Replace the body of `recovery.rs` above the tests with:
```rust
use std::fmt;

use data_encoding::{Encoding, BASE32_NOPAD};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::VaultError;

const KEY_LEN: usize = 16;
const CHECK_LEN: usize = 2;
const GROUP: usize = 5;

/// 128-bit random key shown once to the user as a printable code with a 16-bit checksum.
pub struct RecoveryKey(Zeroizing<[u8; KEY_LEN]>);

fn checksum(key: &[u8]) -> [u8; CHECK_LEN] {
    let digest = Sha256::digest(key);
    [digest[0], digest[1]]
}

/// Base32 without padding that ignores non-zero trailing bits, so a typo in the
/// last character is reported by the checksum rather than as a format error.
fn lenient_base32() -> Encoding {
    let mut spec = BASE32_NOPAD.specification();
    spec.check_trailing_bits = false;
    spec.encoding().expect("valid base32 specification")
}

impl RecoveryKey {
    pub(crate) fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        OsRng.fill_bytes(&mut bytes[..]);
        Self(bytes)
    }

    #[cfg(test)]
    pub(crate) fn from_test_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Grouped base32 such as `MFRGG-ZDFMZ-…`. Show once; never log.
    pub fn display(&self) -> String {
        let mut raw = Zeroizing::new([0u8; KEY_LEN + CHECK_LEN]);
        raw[..KEY_LEN].copy_from_slice(&self.0[..]);
        raw[KEY_LEN..].copy_from_slice(&checksum(&self.0[..]));
        let encoded = Zeroizing::new(BASE32_NOPAD.encode(&raw[..]));
        encoded
            .as_bytes()
            .chunks(GROUP)
            .map(|c| std::str::from_utf8(c).expect("base32 is ascii"))
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn parse(input: &str) -> Result<Self, VaultError> {
        let mut cleaned = Zeroizing::new(String::with_capacity(input.len()));
        for c in input.chars().filter(char::is_ascii_alphanumeric) {
            cleaned.push(match c.to_ascii_uppercase() {
                '0' => 'O',
                '1' => 'I',
                '8' => 'B',
                other => other,
            });
        }
        let raw = Zeroizing::new(
            lenient_base32()
                .decode(cleaned.as_bytes())
                .map_err(|_| VaultError::BadRecoveryKeyFormat)?,
        );
        if raw.len() != KEY_LEN + CHECK_LEN {
            return Err(VaultError::BadRecoveryKeyFormat);
        }
        let (key, check) = raw.split_at(KEY_LEN);
        if check != checksum(key) {
            return Err(VaultError::RecoveryKeyTypo);
        }
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        bytes.copy_from_slice(key);
        Ok(Self(bytes))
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

- [ ] **Step 5: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/core-vault
git commit -m "feat(vault): checksummed Recovery Key with look-alike mapping and typo detection"
```

---

### Task 4: Store: WAL mode, busy timeout, quarantine export

**Files:**
- Modify: `crates/core-store/Cargo.toml`, `crates/core-store/src/store.rs`, `crates/core-store/src/records.rs`

**Interfaces:**
- Produces:
  - `Store::open` turns on WAL and a 5-second busy timeout;
  - `Store::quarantine_count(&self) -> Result<u32, StoreError>`;
  - `Store::export_quarantine(&self, path: &Path) -> Result<usize, StoreError>`, which writes JSON Lines with keys `qid, id, rtype, schema, deleted, remote_version, reason, at_ms, envelope_b64`.

- [ ] **Step 1: Add the dependency.** In `crates/core-store/Cargo.toml` `[dependencies]`: `data-encoding.workspace = true`.

- [ ] **Step 2: Write the failing tests**

`store.rs` `mod tests`:
```rust
    #[test]
    fn file_store_uses_wal() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("halo.sqlite")).unwrap();
        let mode: String = s
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
```
`records.rs` `mod tests`:
```rust
    #[test]
    fn export_quarantine_writes_encrypted_json_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"sealed-bytes");
        s.put_local(&a, 1).unwrap();
        s.quarantine(a.id, "decrypt: bad", 5).unwrap();
        assert_eq!(s.quarantine_count().unwrap(), 1);

        let path = dir.path().join("quarantine.jsonl");
        assert_eq!(s.export_quarantine(&path).unwrap(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let v: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(v["id"], a.id.to_string());
        assert_eq!(v["reason"], "decrypt: bad");
        let env = data_encoding::BASE64
            .decode(v["envelope_b64"].as_str().unwrap().as_bytes())
            .unwrap();
        assert_eq!(env, b"sealed-bytes");
    }
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test -p halo-core-store`
Expected: compile error (`no method quarantine_count`).

- [ ] **Step 4: Implement**

`store.rs`, in `open_with`, right after `let mut conn = Connection::open(path)?;`:
```rust
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
```
`records.rs`, add to `impl Store` (with `use std::io::Write;` and `use std::path::Path;` at the top):
```rust
    pub fn quarantine_count(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM quarantine", [], |r| r.get(0))?)
    }

    /// Writes every quarantined entry as one JSON object per line. Envelopes stay encrypted.
    pub fn export_quarantine(&self, path: &Path) -> Result<usize, StoreError> {
        let rows = self.quarantined()?;
        let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
        for q in &rows {
            let line = serde_json::json!({
                "qid": q.qid,
                "id": q.id.to_string(),
                "rtype": q.rtype,
                "schema": q.schema,
                "deleted": q.deleted,
                "remote_version": q.remote_version,
                "reason": q.reason,
                "at_ms": q.at_ms,
                "envelope_b64": data_encoding::BASE64.encode(&q.envelope),
            });
            writeln!(out, "{line}")?;
        }
        out.flush()?;
        Ok(rows.len())
    }
```

- [ ] **Step 5: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add Cargo.lock crates/core-store
git commit -m "feat(store): WAL mode, busy timeout and encrypted quarantine export"
```

---

### Task 5: Verified repositories

**Files:**
- Modify: `crates/core-store/src/repository.rs`

**Interfaces:**
- Produces:
  - `Repository::new_verified(store, key, key_id)` and `Repository::new_unverified(...)` (the old `new` is removed);
  - `Repository::into_store(self) -> Store`.
- `load_tree` applies the `WrongVaultKey` guard only when the repository is unverified. A JSON parse failure counts as a successful decrypt.

- [ ] **Step 1: Rename call sites.** In `repository.rs`'s test module, replace every `Repository::new(` with `Repository::new_unverified(`.

- [ ] **Step 2: Write the failing tests.** Append a new test module at the end of `repository.rs`:
```rust
#[cfg(test)]
mod key_verification_tests {
    use super::*;

    fn sealed_row(key: &VaultKey, plaintext: &[u8]) -> RecordRow {
        let id = Uuid::new_v4();
        let aad = RecordAad {
            record_id: id,
            record_type: RTYPE_NODE,
            schema_version: SCHEMA_VERSION,
        };
        RecordRow {
            id,
            rtype: RTYPE_NODE.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: seal(key, 1, &aad, plaintext).unwrap().to_bytes(),
            deleted: false,
            remote_version: None,
        }
    }

    #[test]
    fn verified_key_quarantines_even_when_every_row_fails() {
        let mut r = Repository::new_verified(
            Store::open_in_memory().unwrap(),
            VaultKey::from_bytes([1; 32]),
            1,
        );
        let foreign = sealed_row(&VaultKey::from_bytes([2; 32]), b"{}");
        r.store_mut().put_local(&foreign, 1).unwrap();
        let loaded = r.load_tree(2).unwrap();
        assert_eq!(loaded.quarantined, 1);
    }

    #[test]
    fn parse_failure_counts_as_decrypted_for_the_guard() {
        let mut r = Repository::new_unverified(
            Store::open_in_memory().unwrap(),
            VaultKey::from_bytes([3; 32]),
            1,
        );
        let parse_fail = sealed_row(&VaultKey::from_bytes([3; 32]), b"{\"not\":\"a node\"}");
        let wrong_key = sealed_row(&VaultKey::from_bytes([4; 32]), b"{}");
        r.store_mut().put_local(&parse_fail, 1).unwrap();
        r.store_mut().put_local(&wrong_key, 2).unwrap();
        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 2);
    }

    #[test]
    fn into_store_returns_the_store() {
        let r = Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let store = r.into_store();
        assert_eq!(store.quarantine_count().unwrap(), 0);
    }
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-store`
Expected: compile errors (`no function new_verified`).

- [ ] **Step 4: Implement**

Change the struct and constructors:
```rust
pub struct Repository {
    store: Store,
    key: VaultKey,
    key_id: u32,
    /// True when the key was proven against the vault header (`VaultHeader::verify_key`).
    key_verified: bool,
}

impl Repository {
    /// The key was verified against the vault header, so every decrypt failure is corruption.
    pub fn new_verified(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self { store, key, key_id, key_verified: true }
    }

    /// The key is unproven; a load where nothing decrypts is treated as a wrong key.
    pub fn new_unverified(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self { store, key, key_id, key_verified: false }
    }

    /// Gives the store back, dropping (and zeroizing) the key.
    pub fn into_store(self) -> Store {
        self.store
    }
```
In `load_tree`, replace the final `Err(e) =>` arm with:
```rust
                Err(e) => {
                    match &e {
                        RepoError::Vault(VaultError::Decrypt) => decrypt_failures += 1,
                        // A parse failure means the AEAD opened: the key is right.
                        RepoError::Json(_) => decrypted += 1,
                        _ => {}
                    }
                    failures.push((row.id, quarantine_reason(&e)));
                }
```
and the guard with:
```rust
        if !self.key_verified && decrypt_failures > 0 && decrypted == 0 {
            return Err(RepoError::WrongVaultKey);
        }
```
Update the doc comment on `load_tree` to say the guard applies only to unverified keys.

- [ ] **Step 5: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/core-store
git commit -m "feat(store): verified repositories quarantine corruption; unverified keep the wrong-key guard"
```

---

### Task 6: `Node.favorite` and `Tree::favorites`

**Files:**
- Modify: `crates/core-model/src/node.rs`, `crates/core-model/src/tree.rs`

**Interfaces:**
- Produces: `Node.favorite: bool` (`#[serde(default)]`); `Tree::favorites(&self) -> Vec<&Node>`, which returns live favorites sorted by `(name, id)`.

- [ ] **Step 1: Write the failing tests**

`node.rs` tests:
```rust
    #[test]
    fn favorite_defaults_to_false_and_old_json_still_parses() {
        let node = Node::new_folder("Prod", None, "V");
        assert!(!node.favorite);
        let mut json: serde_json::Value = serde_json::to_value(&node).unwrap();
        json.as_object_mut().unwrap().remove("favorite");
        let back: Node = serde_json::from_value(json).unwrap();
        assert!(!back.favorite);
    }
```
`tree.rs` tests:
```rust
    #[test]
    fn favorites_are_live_and_sorted() {
        let mut t = Tree::new();
        let mut b = folder("b", None, "V");
        let mut a = folder("a", None, "k");
        let mut gone = folder("gone", None, "F");
        b.favorite = true;
        a.favorite = true;
        gone.favorite = true;
        gone.deleted_at = Some(1);
        let (a_id, b_id) = (a.id, b.id);
        t.upsert(b);
        t.upsert(a);
        t.upsert(gone);
        t.upsert(folder("plain", None, "z"));
        let ids: Vec<Uuid> = t.favorites().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![a_id, b_id]);
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --locked -p halo-core-model`
Expected: compile errors (`no field favorite`).

- [ ] **Step 3: Implement**

`node.rs`: in `Node`, after `tags`, add:
```rust
    /// Shown in the sidebar's Favorites group. Synced.
    #[serde(default)]
    pub favorite: bool,
```
and set `favorite: false,` in `Node::new`.
`tree.rs`, in `impl Tree`:
```rust
    /// Live favorites, sorted by name.
    pub fn favorites(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.favorite && n.deleted_at.is_none())
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }
```

- [ ] **Step 4: Run the gate and commit**
```bash
cargo fmt --all && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
git add crates/core-model
git commit -m "feat(model): add synced favorite flag and Tree::favorites"
```

---

### Task 7: `halo-ffi` crate: errors and `HaloCore` lifecycle

**Files:**
- Modify: `Cargo.toml` (workspace members and deps), `Cargo.lock`
- Create: `crates/ffi/Cargo.toml`, `crates/ffi/src/lib.rs`, `crates/ffi/src/error.rs`, `crates/ffi/src/halo_core.rs`, `crates/ffi/src/bin/uniffi-bindgen.rs`

**Interfaces:**
- Consumes:
  - `create_vault`, `KdfParams`, `RecoveryKey`, `VaultHeader::{from_json, to_json, verify_key, unlock_with_passphrase, unlock_with_recovery, change_passphrase}`, `VaultKey::{from_bytes, as_bytes}`, `VaultError` (vault);
  - `Store::{open, meta_get, meta_set, quarantine_count, export_quarantine}`, `Repository::{new_verified, load_tree, store, store_mut, into_store}`, `RepoError`, `StoreError` (store);
  - `Tree` (model).
- Produces the UniFFI API (Swift names in parentheses):
  - `HaloCore::open(data_dir)` (`HaloCore.open(dataDir:)`), `state()`, `create_vault(passphrase) -> NewVaultInfo`, `unlock_with_key(key)`, `unlock_with_passphrase(passphrase) -> KeyHandoff`, `unlock_with_recovery(code) -> KeyHandoff`, `change_passphrase(old, new)`, `lock()`, `status() -> CoreStatus`, `export_quarantine(path) -> u32`, `set_listener(listener)`.
  - Records `KeyHandoff { bytes }`, `NewVaultInfo { recovery_code, key }`, `CoreStatus { quarantined, unreadable, newer_schema }`, `ChangeSet { nodes, structure, credentials, vault }`.
  - Enums `VaultState { NoVault, Locked, Unlocked }` and `ErrorKind`; error `HaloError::Failed { kind, message, retryable }`; callback trait `CoreListener::changed(change)`.
- The data folder holds `halo.sqlite`. The vault header lives in the store's `meta` under `vault_header`.

- [ ] **Step 1: Workspace wiring**

Root `Cargo.toml`:
- set `members = ["crates/core-model", "crates/core-vault", "crates/core-store", "crates/ffi"]`;
- add to `[workspace.dependencies]`:
```toml
halo-core-store = { path = "crates/core-store" }
uniffi = { version = "0.32", features = ["cli"] }
```

`crates/ffi/Cargo.toml`:
```toml
[package]
name = "halo-ffi"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[lib]
name = "halo_ffi"
crate-type = ["lib", "staticlib", "cdylib"]

[[bin]]
name = "uniffi-bindgen"
path = "src/bin/uniffi-bindgen.rs"

[dependencies]
halo-core-model.workspace = true
halo-core-vault.workspace = true
halo-core-store.workspace = true
uniffi.workspace = true
thiserror.workspace = true
zeroize.workspace = true

[dev-dependencies]
halo-core-vault = { workspace = true, features = ["test-support"] }
tempfile.workspace = true
```

`crates/ffi/src/bin/uniffi-bindgen.rs`:
```rust
fn main() {
    uniffi::uniffi_bindgen_main()
}
```

`crates/ffi/src/lib.rs`:
```rust
//! UniFFI bindings for the Halo core.
//!
//! No `#![forbid(unsafe_code)]` here: `setup_scaffolding!` generates the
//! `extern "C"` glue the Swift bindings call.

uniffi::setup_scaffolding!();

mod error;
mod halo_core;

pub use error::{ErrorKind, HaloError};
pub use halo_core::{
    ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
};
```

`crates/ffi/src/error.rs`:
```rust
use halo_core_store::{RepoError, StoreError};
use halo_core_vault::VaultError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ErrorKind {
    WrongPassphrase,
    RecoveryKeyTypo,
    RecoveryKeyFormat,
    WrongVaultKey,
    WeakPassphrase,
    WeakKdf,
    Locked,
    NotFound,
    InUse,
    Invalid,
    Storage,
    Corrupt,
    Unexpected,
}

/// The only error type that crosses into Swift. `message` is user-presentable.
#[derive(Debug, Clone, thiserror::Error, uniffi::Error)]
pub enum HaloError {
    #[error("{message}")]
    Failed {
        kind: ErrorKind,
        message: String,
        retryable: bool,
    },
}

impl HaloError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>, retryable: bool) -> Self {
        Self::Failed {
            kind,
            message: message.into(),
            retryable,
        }
    }

    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Failed { kind, .. } => *kind,
        }
    }

    pub(crate) fn invalid(message: &str) -> Self {
        Self::new(ErrorKind::Invalid, message, false)
    }

    pub(crate) fn locked() -> Self {
        Self::new(ErrorKind::Locked, "The vault is locked.", false)
    }

    pub(crate) fn unexpected(message: &str) -> Self {
        Self::new(ErrorKind::Unexpected, message, true)
    }

    pub(crate) fn io(e: std::io::Error) -> Self {
        Self::new(
            ErrorKind::Storage,
            format!("Couldn't access Halo's data folder: {e}"),
            true,
        )
    }

    pub(crate) fn from_store(e: StoreError) -> Self {
        match e {
            StoreError::TooNew { .. } => Self::new(ErrorKind::Corrupt, e.to_string(), false),
            other => Self::new(ErrorKind::Storage, other.to_string(), true),
        }
    }

    pub(crate) fn from_vault(e: VaultError) -> Self {
        use ErrorKind as K;
        let (kind, message, retryable) = match e {
            VaultError::BadSecret => (
                K::WrongPassphrase,
                "That didn't unlock the vault. Check it and try again.",
                true,
            ),
            VaultError::RecoveryKeyTypo => (
                K::RecoveryKeyTypo,
                "That Recovery Key has a typo. Check each group and try again.",
                true,
            ),
            VaultError::BadRecoveryKeyFormat => (
                K::RecoveryKeyFormat,
                "That doesn't look like a Recovery Key.",
                true,
            ),
            VaultError::WrongVaultKey => (
                K::WrongVaultKey,
                "The saved key doesn't belong to this vault.",
                false,
            ),
            VaultError::EmptyPassphrase => (K::WeakPassphrase, "Enter a passphrase.", true),
            VaultError::WeakKdf => (
                K::WeakKdf,
                "Key derivation settings are too weak.",
                false,
            ),
            VaultError::Malformed
            | VaultError::Decrypt
            | VaultError::UnsupportedVersion(_)
            | VaultError::WrongKeyId { .. } => (
                K::Corrupt,
                "The vault data is damaged or from a newer version of Halo.",
                false,
            ),
            VaultError::Encrypt | VaultError::Kdf(_) => {
                (K::Unexpected, "Encryption failed unexpectedly.", true)
            }
        };
        Self::new(kind, message, retryable)
    }

    pub(crate) fn from_repo(e: RepoError) -> Self {
        match e {
            RepoError::WrongVaultKey => Self::from_vault(VaultError::WrongVaultKey),
            RepoError::Store(s) => Self::from_store(s),
            RepoError::Vault(v) => Self::from_vault(v),
            RepoError::Json(_) => Self::new(ErrorKind::Corrupt, "A record couldn't be read.", false),
        }
    }
}
```

- [ ] **Step 2: Write the failing tests** at the end of `crates/ffi/src/halo_core.rs` (create the file holding only this module for now):
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;
    use std::sync::Weak;

    fn core(dir: &Path) -> Arc<HaloCore> {
        HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
    }

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    #[test]
    fn new_folder_has_no_vault() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(core(dir.path()).state(), VaultState::NoVault);
    }

    #[test]
    fn create_unlocks_and_returns_code_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let info = c.create_vault("pw".into()).unwrap();
        assert_eq!(c.state(), VaultState::Unlocked);
        assert_eq!(info.recovery_code.len(), 34);
        assert_eq!(info.key.bytes.len(), 32);
        assert_eq!(kind(c.create_vault("again".into())), ErrorKind::Invalid);
    }

    #[test]
    fn reopen_is_locked_and_every_unlock_path_works() {
        let dir = tempfile::tempdir().unwrap();
        let info = core(dir.path()).create_vault("pw".into()).unwrap();

        let c = core(dir.path());
        assert_eq!(c.state(), VaultState::Locked);
        c.unlock_with_key(info.key.bytes.clone()).unwrap();
        assert_eq!(c.state(), VaultState::Unlocked);

        c.lock();
        assert_eq!(c.state(), VaultState::Locked);
        assert_eq!(kind(c.unlock_with_passphrase("nope".into())), ErrorKind::WrongPassphrase);
        let handoff = c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(handoff.bytes, info.key.bytes);

        c.lock();
        let handoff = c.unlock_with_recovery(info.recovery_code.to_lowercase()).unwrap();
        assert_eq!(handoff.bytes, info.key.bytes);
    }

    #[test]
    fn wrong_or_malformed_key_keeps_the_vault_locked() {
        let dir = tempfile::tempdir().unwrap();
        core(dir.path()).create_vault("pw".into()).unwrap();
        let c = core(dir.path());
        assert_eq!(kind(c.unlock_with_key(vec![9; 32])), ErrorKind::WrongVaultKey);
        assert_eq!(kind(c.unlock_with_key(vec![9; 31])), ErrorKind::Invalid);
        assert_eq!(c.state(), VaultState::Locked);
    }

    #[test]
    fn recovery_typo_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let info = core(dir.path()).create_vault("pw".into()).unwrap();
        let c = core(dir.path());
        let mut chars: Vec<char> = info.recovery_code.chars().collect();
        chars[1] = if chars[1] == 'A' { 'C' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(kind(c.unlock_with_recovery(typo)), ErrorKind::RecoveryKeyTypo);
    }

    #[test]
    fn change_passphrase_requires_unlock_and_old_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("old".into()).unwrap();
        assert_eq!(
            kind(c.change_passphrase("wrong".into(), "new".into())),
            ErrorKind::WrongPassphrase
        );
        c.change_passphrase("old".into(), "new".into()).unwrap();
        c.lock();
        assert_eq!(kind(c.change_passphrase("new".into(), "x".into())), ErrorKind::Locked);
        assert_eq!(kind(c.unlock_with_passphrase("old".into())), ErrorKind::WrongPassphrase);
        c.unlock_with_passphrase("new".into()).unwrap();
    }

    #[test]
    fn status_and_export_need_an_unlocked_vault() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("pw".into()).unwrap();
        assert_eq!(c.status(), CoreStatus::default());
        let out = dir.path().join("q.jsonl");
        assert_eq!(c.export_quarantine(out.to_string_lossy().into_owned()).unwrap(), 0);
        c.lock();
        assert_eq!(
            kind(c.export_quarantine(out.to_string_lossy().into_owned())),
            ErrorKind::Locked
        );
    }

    struct Recorder {
        core: Mutex<Option<Weak<HaloCore>>>,
        seen: Mutex<Vec<(ChangeSet, VaultState)>>,
    }

    impl CoreListener for Recorder {
        fn changed(&self, change: ChangeSet) {
            // Re-enters the core from inside the callback: must not deadlock.
            let state = self
                .core
                .lock()
                .unwrap()
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|c| c.state())
                .unwrap_or(VaultState::NoVault);
            self.seen.lock().unwrap().push((change, state));
        }
    }

    #[test]
    fn listener_is_notified_and_may_reenter() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let recorder = Arc::new(Recorder {
            core: Mutex::new(Some(Arc::downgrade(&c))),
            seen: Mutex::new(Vec::new()),
        });
        c.set_listener(Some(recorder.clone() as Arc<dyn CoreListener>));
        c.create_vault("pw".into()).unwrap();
        c.lock();
        let seen = recorder.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].0.vault);
        assert_eq!(seen[0].1, VaultState::Unlocked);
        assert_eq!(seen[1].1, VaultState::Locked);
    }
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test -p halo-ffi`
Expected: compile errors (`HaloCore` not defined).

- [ ] **Step 4: Implement** by prepending this to `crates/ffi/src/halo_core.rs`, above the tests:
```rust
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use halo_core_model::Tree;
use halo_core_store::{Repository, Store};
use halo_core_vault::{create_vault, KdfParams, RecoveryKey, VaultHeader, VaultKey};
use zeroize::Zeroize;

use crate::error::HaloError;

const DB_FILE: &str = "halo.sqlite";
const META_HEADER: &str = "vault_header";

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VaultState {
    NoVault,
    Locked,
    Unlocked,
}

/// The 32-byte vault key, handed to Swift only so it can be stored in the Keychain.
#[derive(Debug, Clone, uniffi::Record)]
pub struct KeyHandoff {
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct NewVaultInfo {
    /// Shown once; never stored by Halo.
    pub recovery_code: String,
    pub key: KeyHandoff,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct CoreStatus {
    pub quarantined: u32,
    pub unreadable: u32,
    pub newer_schema: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct ChangeSet {
    pub nodes: Vec<String>,
    pub structure: bool,
    pub credentials: bool,
    pub vault: bool,
}

/// Implemented in Swift. Called without any core lock held; may call back in.
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    fn changed(&self, change: ChangeSet);
}

enum Phase {
    NoVault {
        store: Store,
    },
    Locked {
        store: Store,
        header: VaultHeader,
    },
    Unlocked {
        repo: Repository,
        header: VaultHeader,
        // Read by Plan B's tree queries.
        #[allow(dead_code)]
        tree: Tree,
        status: CoreStatus,
    },
    /// Only while a method swaps phases under the lock.
    Swapping,
}

struct Inner {
    phase: Phase,
    kdf: KdfParams,
}

#[derive(uniffi::Object)]
pub struct HaloCore {
    inner: Mutex<Inner>,
    listener: Mutex<Option<Arc<dyn CoreListener>>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl HaloCore {
    pub(crate) fn open_with_kdf(data_dir: &Path, kdf: KdfParams) -> Result<Arc<Self>, HaloError> {
        std::fs::create_dir_all(data_dir).map_err(HaloError::io)?;
        let store = Store::open(&data_dir.join(DB_FILE)).map_err(HaloError::from_store)?;
        let phase = match store.meta_get(META_HEADER).map_err(HaloError::from_store)? {
            None => Phase::NoVault { store },
            Some(bytes) => Phase::Locked {
                header: VaultHeader::from_json(&bytes).map_err(HaloError::from_vault)?,
                store,
            },
        };
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner { phase, kdf }),
            listener: Mutex::new(None),
        }))
    }

    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Calls the listener with no core lock held.
    fn notify(&self, change: ChangeSet) {
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener.changed(change);
        }
    }

    fn vault_changed(&self) {
        self.notify(ChangeSet {
            structure: true,
            vault: true,
            ..ChangeSet::default()
        });
    }

    fn locked_header(&self) -> Result<VaultHeader, HaloError> {
        match &self.lock_inner().phase {
            Phase::Locked { header, .. } => Ok(header.clone()),
            Phase::Unlocked { .. } => Err(HaloError::invalid("The vault is already unlocked.")),
            Phase::NoVault { .. } => Err(HaloError::invalid("No vault exists yet.")),
            Phase::Swapping => Err(HaloError::unexpected("The vault is changing state.")),
        }
    }

    /// Installs a key already verified against `header` and loads the tree.
    fn install(&self, header: &VaultHeader, key: VaultKey) -> Result<(), HaloError> {
        {
            let mut inner = self.lock_inner();
            let (store, current) = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::Locked { store, header: current } if current.vault_id == header.vault_id => {
                    (store, current)
                }
                other => {
                    inner.phase = other;
                    return Err(HaloError::invalid("The vault changed while unlocking."));
                }
            };
            let mut repo = Repository::new_verified(store, key, current.key_id);
            match repo.load_tree(now_ms()) {
                Ok(loaded) => {
                    let status = CoreStatus {
                        quarantined: repo.store().quarantine_count().unwrap_or(0),
                        unreadable: loaded.unreadable as u32,
                        newer_schema: loaded.newer_schema as u32,
                    };
                    inner.phase = Phase::Unlocked {
                        repo,
                        header: current,
                        tree: loaded.tree,
                        status,
                    };
                }
                Err(e) => {
                    inner.phase = Phase::Locked {
                        store: repo.into_store(),
                        header: current,
                    };
                    return Err(HaloError::from_repo(e));
                }
            }
        }
        self.vault_changed();
        Ok(())
    }

    fn handoff_and_install(&self, header: &VaultHeader, key: VaultKey) -> Result<KeyHandoff, HaloError> {
        let handoff = KeyHandoff {
            bytes: key.as_bytes().to_vec(),
        };
        self.install(header, key)?;
        Ok(handoff)
    }
}

#[uniffi::export]
impl HaloCore {
    /// Opens (creating if needed) Halo's data folder.
    #[uniffi::constructor]
    pub fn open(data_dir: String) -> Result<Arc<Self>, HaloError> {
        Self::open_with_kdf(Path::new(&data_dir), KdfParams::DEFAULT)
    }

    pub fn state(&self) -> VaultState {
        match self.lock_inner().phase {
            Phase::NoVault { .. } => VaultState::NoVault,
            Phase::Locked { .. } | Phase::Swapping => VaultState::Locked,
            Phase::Unlocked { .. } => VaultState::Unlocked,
        }
    }

    /// Slow (key derivation). Call from a background task.
    pub fn create_vault(&self, passphrase: String) -> Result<NewVaultInfo, HaloError> {
        let kdf = {
            let inner = self.lock_inner();
            match inner.phase {
                Phase::NoVault { .. } => inner.kdf,
                _ => return Err(HaloError::invalid("A vault already exists.")),
            }
        };
        let mut passphrase = passphrase;
        let created = create_vault(&passphrase, kdf);
        passphrase.zeroize();
        let new = created.map_err(HaloError::from_vault)?;
        let info = NewVaultInfo {
            recovery_code: new.recovery_key.display(),
            key: KeyHandoff {
                bytes: new.key.as_bytes().to_vec(),
            },
        };
        {
            let mut inner = self.lock_inner();
            let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::NoVault { store } => store,
                other => {
                    inner.phase = other;
                    return Err(HaloError::invalid("A vault already exists."));
                }
            };
            if let Err(e) = store.meta_set(META_HEADER, &new.header.to_json()) {
                inner.phase = Phase::NoVault { store };
                return Err(HaloError::from_store(e));
            }
            let repo = Repository::new_verified(store, new.key, new.header.key_id);
            inner.phase = Phase::Unlocked {
                repo,
                header: new.header,
                tree: Tree::new(),
                status: CoreStatus::default(),
            };
        }
        self.vault_changed();
        Ok(info)
    }

    /// Unlocks with key bytes from the Keychain.
    pub fn unlock_with_key(&self, key: Vec<u8>) -> Result<(), HaloError> {
        let mut key = key;
        let bytes: Result<[u8; 32], _> = key.as_slice().try_into();
        key.zeroize();
        let key = VaultKey::from_bytes(bytes.map_err(|_| HaloError::invalid("A vault key is 32 bytes."))?);
        let header = self.locked_header()?;
        header.verify_key(&key).map_err(HaloError::from_vault)?;
        self.install(&header, key)
    }

    /// Slow (key derivation). Returns the key so Swift can re-seed the Keychain.
    pub fn unlock_with_passphrase(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
        let header = self.locked_header()?;
        let mut passphrase = passphrase;
        let result = header.unlock_with_passphrase(&passphrase);
        passphrase.zeroize();
        let key = result.map_err(HaloError::from_vault)?;
        self.handoff_and_install(&header, key)
    }

    /// Slow (key derivation). Returns the key so Swift can re-seed the Keychain.
    pub fn unlock_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
        let header = self.locked_header()?;
        let mut code = code;
        let parsed = RecoveryKey::parse(&code);
        code.zeroize();
        let recovery = parsed.map_err(HaloError::from_vault)?;
        let key = header
            .unlock_with_recovery(&recovery)
            .map_err(HaloError::from_vault)?;
        self.handoff_and_install(&header, key)
    }

    /// Slow (key derivation). The vault key, and so the Keychain item, is unchanged.
    pub fn change_passphrase(&self, old: String, new: String) -> Result<(), HaloError> {
        let (header, kdf) = {
            let inner = self.lock_inner();
            match &inner.phase {
                Phase::Unlocked { header, .. } => (header.clone(), inner.kdf),
                _ => return Err(HaloError::locked()),
            }
        };
        let (mut old, mut new) = (old, new);
        let result = header.change_passphrase(&old, &new, kdf);
        old.zeroize();
        new.zeroize();
        let next = result.map_err(HaloError::from_vault)?;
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
        self.notify(ChangeSet {
            vault: true,
            ..ChangeSet::default()
        });
        Ok(())
    }

    /// Drops the unlocked state; the vault key is zeroized.
    pub fn lock(&self) {
        let changed = {
            let mut inner = self.lock_inner();
            match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::Unlocked { repo, header, .. } => {
                    inner.phase = Phase::Locked {
                        store: repo.into_store(),
                        header,
                    };
                    true
                }
                other => {
                    inner.phase = other;
                    false
                }
            }
        };
        if changed {
            self.vault_changed();
        }
    }

    pub fn status(&self) -> CoreStatus {
        match &self.lock_inner().phase {
            Phase::Unlocked { status, .. } => status.clone(),
            _ => CoreStatus::default(),
        }
    }

    /// Writes quarantined records (still encrypted) as JSON Lines. Returns the count.
    pub fn export_quarantine(&self, path: String) -> Result<u32, HaloError> {
        match &self.lock_inner().phase {
            Phase::Unlocked { repo, .. } => repo
                .store()
                .export_quarantine(Path::new(&path))
                .map(|n| n as u32)
                .map_err(HaloError::from_store),
            _ => Err(HaloError::locked()),
        }
    }

    pub fn set_listener(&self, listener: Option<Arc<dyn CoreListener>>) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = listener;
    }
}
```

- [ ] **Step 5: Run the tests and the gate**

Run: `cargo test -p halo-ffi`, then `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`.
Expected: green. If clippy reports `large_enum_variant` on `Phase`, box the repository (`repo: Box<Repository>`) and adjust the three construction sites.

- [ ] **Step 6: Commit**
```bash
git add Cargo.toml Cargo.lock crates/ffi
git commit -m "feat(ffi): add halo-ffi with the HaloCore vault lifecycle over UniFFI"
```

---

### Task 8: XCFramework build script

**Files:**
- Create: `scripts/build-xcframework.sh`
- Modify: `.gitignore`

**Interfaces:**
- Produces:
  - `target/xcframework/HaloCore.xcframework`, with slices iOS device, iOS simulator, and macOS arm64+x86_64; its headers module is `halo_ffiFFI`;
  - `app/Generated/halo_ffi.swift`.

- [ ] **Step 1: Write the script** at `scripts/build-xcframework.sh`, then `chmod +x` it:
```zsh
#!/bin/zsh
# Builds HaloCore.xcframework and the UniFFI Swift bindings for the app.
set -euo pipefail
[[ -d /opt/homebrew/opt/rustup/bin ]] && export PATH=/opt/homebrew/opt/rustup/bin:$PATH
root=${0:A:h:h}
cd $root
export IPHONEOS_DEPLOYMENT_TARGET=26.0
export MACOSX_DEPLOYMENT_TARGET=26.0
lib=libhalo_ffi.a
for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --locked --release -p halo-ffi --lib --target $t
done
# Host build: its dylib carries the UniFFI metadata the bindgen reads.
cargo build --locked --release -p halo-ffi --lib
out=$root/target/xcframework
rm -rf $out
mkdir -p $out/headers $out/macos $out/gen
cargo run --locked --release -q -p halo-ffi --bin uniffi-bindgen -- generate \
  --library target/release/libhalo_ffi.dylib --language swift --out-dir $out/gen
cp $out/gen/halo_ffiFFI.h $out/headers/
# Xcode looks for module.modulemap inside each slice's Headers.
cp $out/gen/halo_ffiFFI.modulemap $out/headers/module.modulemap
lipo -create target/aarch64-apple-darwin/release/$lib target/x86_64-apple-darwin/release/$lib \
  -output $out/macos/$lib
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/$lib -headers $out/headers \
  -library target/aarch64-apple-ios-sim/release/$lib -headers $out/headers \
  -library $out/macos/$lib -headers $out/headers \
  -output $out/HaloCore.xcframework
mkdir -p $root/app/Generated
cp $out/gen/halo_ffi.swift $root/app/Generated/
echo "built $out/HaloCore.xcframework"
```

- [ ] **Step 2: Ignore generated output.** Append to `.gitignore`:
```
/app/Generated/
/app/*.xcodeproj
/app/build/
DerivedData/
```

- [ ] **Step 3: Run it**

Run: `scripts/build-xcframework.sh`
Expected: it ends with `built …/HaloCore.xcframework`. `ls target/xcframework/HaloCore.xcframework` shows three slice directories plus `Info.plist`. `grep -c "public class HaloCore" app/Generated/halo_ffi.swift` prints `1`.

- [ ] **Step 4: Commit**
```bash
git add scripts/build-xcframework.sh .gitignore
git commit -m "build: script to package halo-ffi as an XCFramework with Swift bindings"
```

---

### Task 9: Xcode project and app skeleton

**Files:**
- Create: `app/project.yml`, `app/Halo/Resources/Halo-macOS.entitlements`, `app/Halo/HaloApp.swift`, `app/Halo/RootView.swift`, `app/Halo/Platform/MainPlaceholderView.swift`, `app/Halo/Platform/PrivacyOverlay.swift`, `app/HaloTests/SmokeTests.swift`, `app/HaloUITests/LaunchTests.swift`

**Interfaces:**
- Consumes: `HaloCore` (Generated).
- Produces:
  - the `Halo` scheme (multiplatform app);
  - `HaloTests`, a unit-test bundle hosted by the app;
  - `HaloUITests`;
  - accessibility id `unlockedTitle` on the placeholder.

`RootView` is completed in Task 11. For now, this task shows the placeholder.

- [ ] **Step 1: Project spec** at `app/project.yml`:
```yaml
name: Halo
options:
  bundleIdPrefix: com.spencermcguire
  deploymentTarget:
    iOS: "26.0"
    macOS: "26.0"
  createIntermediateGroups: true
settings:
  base:
    SWIFT_VERSION: "6.0"
    SWIFT_STRICT_CONCURRENCY: complete
    DEVELOPMENT_TEAM: Z4JCFHY88D
    CODE_SIGN_STYLE: Automatic
    MARKETING_VERSION: "0.1.0"
    CURRENT_PROJECT_VERSION: "1"
    ENABLE_USER_SCRIPT_SANDBOXING: YES
targets:
  Halo:
    type: application
    platform: auto
    supportedDestinations: [iOS, macOS]
    sources:
      - path: Halo
      - path: Generated
    dependencies:
      - framework: ../target/xcframework/HaloCore.xcframework
        embed: false
      # Rust's getrandom calls SecRandomCopyBytes; staticlibs don't carry the link directive.
      - sdk: Security.framework
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: com.spencermcguire.halord
        PRODUCT_NAME: Halo
        GENERATE_INFOPLIST_FILE: YES
        INFOPLIST_KEY_CFBundleDisplayName: Halo
        INFOPLIST_KEY_LSApplicationCategoryType: public.app-category.utilities
        INFOPLIST_KEY_NSFaceIDUsageDescription: Halo uses Face ID to unlock your vault.
        INFOPLIST_KEY_UILaunchScreen_Generation: YES
        INFOPLIST_KEY_UISupportedInterfaceOrientations_iPhone: UIInterfaceOrientationPortrait UIInterfaceOrientationLandscapeLeft UIInterfaceOrientationLandscapeRight
        INFOPLIST_KEY_UISupportedInterfaceOrientations_iPad: UIInterfaceOrientationPortrait UIInterfaceOrientationPortraitUpsideDown UIInterfaceOrientationLandscapeLeft UIInterfaceOrientationLandscapeRight
        "CODE_SIGN_ENTITLEMENTS[sdk=macosx*]": Halo/Resources/Halo-macOS.entitlements
        TARGETED_DEVICE_FAMILY: "1,2"
  HaloTests:
    type: bundle.unit-test
    platform: auto
    supportedDestinations: [iOS, macOS]
    sources: [HaloTests]
    dependencies:
      - target: Halo
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: com.spencermcguire.halord.tests
        GENERATE_INFOPLIST_FILE: YES
        TEST_HOST: "$(BUILT_PRODUCTS_DIR)/Halo.app/$(BUNDLE_EXECUTABLE_FOLDER_PATH)/Halo"
        BUNDLE_LOADER: "$(TEST_HOST)"
  HaloUITests:
    type: bundle.ui-testing
    platform: auto
    supportedDestinations: [iOS, macOS]
    sources: [HaloUITests]
    dependencies:
      - target: Halo
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: com.spencermcguire.halord.uitests
        GENERATE_INFOPLIST_FILE: YES
        TEST_TARGET_NAME: Halo
schemes:
  Halo:
    build:
      targets:
        Halo: all
    test:
      targets: [HaloTests, HaloUITests]
```

`app/Halo/Resources/Halo-macOS.entitlements`:
```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.app-sandbox</key>
	<true/>
	<key>com.apple.security.network.client</key>
	<true/>
</dict>
</plist>
```

- [ ] **Step 2: Minimal app**

`app/Halo/HaloApp.swift`:
```swift
import SwiftUI

@main
struct HaloApp: App {
    var body: some Scene {
        WindowGroup {
            RootView()
        }
    }
}
```
`app/Halo/RootView.swift`:
```swift
import SwiftUI

struct RootView: View {
    var body: some View {
        MainPlaceholderView()
    }
}
```
`app/Halo/Platform/MainPlaceholderView.swift`:
```swift
import SwiftUI

/// Stands in for the tree and inspector until Plan B.
struct MainPlaceholderView: View {
    var onLock: () -> Void = {}

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "lock.open.display")
                .font(.system(size: 48))
                .foregroundStyle(.tint)
            Text("Your vault is unlocked")
                .font(.title2.bold())
                .accessibilityIdentifier("unlockedTitle")
            Text("Your connections will appear here in the next update.")
                .foregroundStyle(.secondary)
            Button("Lock", systemImage: "lock", action: onLock)
                .accessibilityIdentifier("lock")
        }
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
```
`app/Halo/Platform/PrivacyOverlay.swift`:
```swift
import SwiftUI

/// Covers the window while the app isn't active, so the app switcher shows no content.
struct PrivacyOverlay: View {
    var body: some View {
        Rectangle()
            .fill(.ultraThickMaterial)
            .overlay {
                Image(systemName: "lock.fill")
                    .font(.system(size: 40))
                    .foregroundStyle(.secondary)
            }
            .ignoresSafeArea()
    }
}
```
`app/HaloTests/SmokeTests.swift`:
```swift
import XCTest
@testable import Halo

final class SmokeTests: XCTestCase {
    func testCoreOpensAnEmptyFolder() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let core = try HaloCore.open(dataDir: dir.path(percentEncoded: false))
        XCTAssertEqual(core.state(), .noVault)
    }
}
```
`app/HaloUITests/LaunchTests.swift`:
```swift
import XCTest

final class LaunchTests: XCTestCase {
    @MainActor
    func testLaunches() throws {
        let app = XCUIApplication()
        app.launch()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 10))
    }
}
```

- [ ] **Step 3: Generate and build**

Run:
```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= | tail -3
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' CODE_SIGNING_ALLOWED=NO | tail -3
```
Expected: `** BUILD SUCCEEDED **` twice. If the Generated Swift fails to compile under Swift 6 strict concurrency, set `SWIFT_STRICT_CONCURRENCY: minimal` **for the `Generated` folder only**: move `Generated` into its own `staticLibrary` target `HaloBindings`, with `platform: auto`, `supportedDestinations: [iOS, macOS]`, the xcframework dependency, and that setting. Record the change in the task report.

- [ ] **Step 4: Run tests**

Run: `xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' CODE_SIGNING_ALLOWED=NO | tail -5`
Expected: `** TEST SUCCEEDED **` (`SmokeTests` and `LaunchTests`).

- [ ] **Step 5: Commit**
```bash
git add app/project.yml app/Halo app/HaloTests app/HaloUITests
git commit -m "feat(app): XcodeGen multiplatform project linking HaloCore"
```

---

### Task 10: `CoreStore`, key stores and auto-lock

**Files:**
- Create: `app/Halo/Core/CoreStore.swift`, `app/Halo/Core/CoreBridge.swift`, `app/Halo/Core/VaultKeyStore.swift`, `app/Halo/Core/AutoLock.swift`, `app/Halo/Core/HaloError+Presentation.swift`, `app/Halo/Core/LaunchConfig.swift`, `app/HaloTests/CoreStoreTests.swift`, `app/HaloTests/AutoLockTests.swift`

**Interfaces:**
- Consumes: `HaloCore`, `HaloError`, `ErrorKind`, `VaultState`, `CoreStatus`, `ChangeSet`, `CoreListener` (Generated). UniFFI's Swift names: methods and arguments are lowerCamelCase (`createVault(passphrase:)`, `unlockWithKey(key:)`, `setListener(listener:)`), and so are enum cases (`.noVault`, `.wrongVaultKey`).
- Produces:
  - `enum AppPhase { loading, welcome, recoveryKey(code:), locked, unlocked, failed(String) }`;
  - `CoreStore` with `phase`, `status`, `busy`, `message`, `start()`, `createVault(passphrase:)`, `confirmRecoveryKeySaved()`, `unlockWithBiometrics()`, `unlockWithPassphrase(_:) -> Bool`, `unlockWithRecovery(_:) -> Bool`, `lock()` and `scenePhaseChanged(_:)`;
  - `protocol VaultKeyStore` with `KeychainVault`, `EphemeralKeyStore` and `NullKeyStore`;
  - `AutoLock`;
  - `LaunchConfig.current()`.

- [ ] **Step 1: Write the failing tests**

`app/HaloTests/AutoLockTests.swift`:
```swift
import XCTest
@testable import Halo

@MainActor
final class AutoLockTests: XCTestCase {
    func testLocksOnlyAfterTimeout() {
        var now = Date(timeIntervalSince1970: 1_000)
        let defaults = UserDefaults(suiteName: UUID().uuidString)!
        let auto = AutoLock(defaults: defaults, now: { now })
        XCTAssertEqual(auto.timeoutSeconds, 300)
        auto.didLeave()
        now += 299
        XCTAssertFalse(auto.shouldLockOnReturn())
        auto.didLeave()
        now += 301
        XCTAssertTrue(auto.shouldLockOnReturn())
        XCTAssertFalse(auto.shouldLockOnReturn(), "a return without leaving never locks")
    }

    func testNeverAndImmediately() {
        var now = Date(timeIntervalSince1970: 0)
        let defaults = UserDefaults(suiteName: UUID().uuidString)!
        let auto = AutoLock(defaults: defaults, now: { now })
        auto.timeoutSeconds = AutoLock.never
        auto.didLeave(); now += 10_000
        XCTAssertFalse(auto.shouldLockOnReturn())
        auto.timeoutSeconds = 0
        auto.didLeave()
        XCTAssertTrue(auto.shouldLockOnReturn())
    }
}
```
`app/HaloTests/CoreStoreTests.swift`:
```swift
import XCTest
@testable import Halo

@MainActor
final class CoreStoreTests: XCTestCase {
    private func freshDir() -> String {
        FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
    }

    func testCreateShowsRecoveryKeyThenUnlocks() async throws {
        let keys = EphemeralKeyStore()
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: keys)
        await store.start()
        XCTAssertEqual(store.phase, .welcome)
        await store.createVault(passphrase: "correct horse")
        guard case .recoveryKey(let code) = store.phase else { return XCTFail("expected recovery key, got \(store.phase)") }
        XCTAssertEqual(code.count, 34)
        XCTAssertNotNil(keys.stored)
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testLockThenBiometricAndPassphraseUnlock() async throws {
        let dir = freshDir()
        let keys = EphemeralKeyStore()
        let store = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: keys)
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        store.lock()
        XCTAssertEqual(store.phase, .locked)
        await store.unlockWithBiometrics()
        XCTAssertEqual(store.phase, .unlocked)
        store.lock()
        let wrong = await store.unlockWithPassphrase("nope")
        XCTAssertFalse(wrong)
        XCTAssertNotNil(store.message)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testStaleKeychainKeyIsDeletedAndStaysLocked() async throws {
        let dir = freshDir()
        let keys = EphemeralKeyStore()
        let first = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        keys.stored = Data(repeating: 7, count: 32)
        let second = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .locked)
        XCTAssertNil(keys.stored, "a key that doesn't verify is removed")
    }
}
```

- [ ] **Step 2: Implement**

`app/Halo/Core/VaultKeyStore.swift`:
```swift
import Foundation
import LocalAuthentication
import Security

/// Where the vault key lives between unlocks.
protocol VaultKeyStore: Sendable {
    func save(key: Data) throws
    /// Returns nil when there is no item or the user cancelled authentication.
    func load(reason: String) async throws -> Data?
    func delete()
}

struct KeychainError: Error, CustomStringConvertible {
    let status: OSStatus
    var description: String { "Keychain error \(status)" }
}

/// The real store: device-only Keychain item behind Face ID / Touch ID / passcode.
struct KeychainVault: VaultKeyStore {
    static let service = "com.spencermcguire.halord.vault"
    static let account = "vault-key"

    private static var baseQuery: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    func save(key: Data) throws {
        delete()
        var cfError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, .userPresence, &cfError
        ) else {
            throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
        }
        var query = Self.baseQuery
        query[kSecValueData as String] = key
        query[kSecAttrAccessControl as String] = access
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw KeychainError(status: status) }
    }

    func load(reason: String) async throws -> Data? {
        try await Task.detached {
            let context = LAContext()
            context.localizedReason = reason
            var query = Self.baseQuery
            query[kSecReturnData as String] = true
            query[kSecMatchLimit as String] = kSecMatchLimitOne
            query[kSecUseAuthenticationContext as String] = context
            var result: CFTypeRef?
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            switch status {
            case errSecSuccess: return result as? Data
            case errSecItemNotFound, errSecUserCanceled, errSecAuthFailed: return nil
            default: throw KeychainError(status: status)
            }
        }.value
    }

    func delete() {
        SecItemDelete(Self.baseQuery as CFDictionary)
    }
}

/// In-memory store for unit tests.
final class EphemeralKeyStore: VaultKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var _stored: Data?

    var stored: Data? {
        get { lock.withLock { _stored } }
        set { lock.withLock { _stored = newValue } }
    }

    func save(key: Data) throws { stored = key }
    func load(reason: String) async throws -> Data? { stored }
    func delete() { stored = nil }
}

/// Never stores anything: unlocking always goes through the passphrase (UI tests).
struct NullKeyStore: VaultKeyStore {
    func save(key: Data) throws {}
    func load(reason: String) async throws -> Data? { nil }
    func delete() {}
}
```
`app/Halo/Core/AutoLock.swift`:
```swift
import Foundation

/// Decides whether returning to the app should lock the vault.
@MainActor
final class AutoLock {
    static let never = -1
    static let choices: [Int] = [0, 60, 300, 900, 3600, never]
    private static let key = "autoLockSeconds"

    private let defaults: UserDefaults
    private let now: () -> Date
    private var leftAt: Date?

    init(defaults: UserDefaults = .standard, now: @escaping () -> Date = Date.init) {
        self.defaults = defaults
        self.now = now
    }

    /// Seconds away before locking; `AutoLock.never` disables it. Default 5 minutes.
    var timeoutSeconds: Int {
        get { defaults.object(forKey: Self.key) as? Int ?? 300 }
        set { defaults.set(newValue, forKey: Self.key) }
    }

    func didLeave() {
        if leftAt == nil { leftAt = now() }
    }

    func shouldLockOnReturn() -> Bool {
        guard let leftAt else { return false }
        self.leftAt = nil
        let timeout = timeoutSeconds
        if timeout == Self.never { return false }
        return now().timeIntervalSince(leftAt) >= TimeInterval(timeout)
    }
}
```
`app/Halo/Core/CoreBridge.swift`:
```swift
import Foundation

/// Receives Rust's change notifications and hops to the main actor. Never blocks.
final class CoreBridge: CoreListener {
    private let onChange: @Sendable (ChangeSet) -> Void

    init(onChange: @escaping @Sendable (ChangeSet) -> Void) {
        self.onChange = onChange
    }

    func changed(change: ChangeSet) {
        onChange(change)
    }
}
```
`app/Halo/Core/HaloError+Presentation.swift`:
```swift
import Foundation

extension HaloError {
    var kind: ErrorKind {
        switch self {
        case .Failed(let kind, _, _): kind
        }
    }

    var userMessage: String {
        switch self {
        case .Failed(_, let message, _): message
        }
    }
}

/// A user-presentable message for any error thrown while talking to the core or Keychain.
func presentableMessage(_ error: Error) -> String {
    if let halo = error as? HaloError { return halo.userMessage }
    return "Something went wrong: \(error.localizedDescription)"
}
```
UniFFI's case name for the `Failed` variant may be generated as `.failed` (lowerCamelCase). If the build fails here, change both `case .Failed` patterns to whatever `app/Generated/halo_ffi.swift` declares in `public enum HaloError`. This is the only place that matches on it.

`app/Halo/Core/LaunchConfig.swift`:
```swift
import Foundation

/// Where Halo keeps its data and which key store it uses.
struct LaunchConfig {
    let dataDir: URL
    let keyStore: VaultKeyStore

    static func current() -> LaunchConfig {
        #if DEBUG
        let args = UserDefaults.standard
        if let name = args.string(forKey: "HaloTestDataName") {
            let dir = FileManager.default.temporaryDirectory.appending(path: name, directoryHint: .isDirectory)
            if args.bool(forKey: "HaloResetData") { try? FileManager.default.removeItem(at: dir) }
            let keys: VaultKeyStore = args.bool(forKey: "HaloNoKeychain") ? NullKeyStore() : KeychainVault()
            return LaunchConfig(dataDir: dir, keyStore: keys)
        }
        #endif
        let dir = URL.applicationSupportDirectory.appending(path: "Halo", directoryHint: .isDirectory)
        return LaunchConfig(dataDir: dir, keyStore: KeychainVault())
    }
}
```
`app/Halo/Core/CoreStore.swift`:
```swift
import Foundation
import Observation
import SwiftUI

enum AppPhase: Equatable {
    case loading
    case welcome
    case recoveryKey(code: String)
    case locked
    case unlocked
    case failed(String)
}

/// The app's single source of truth for vault state. All Rust calls that may be
/// slow run in detached tasks; results are applied on the main actor.
@MainActor
@Observable
final class CoreStore {
    private(set) var phase: AppPhase = .loading
    private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    private(set) var busy = false
    /// The last user-facing error or notice; views show it and may clear it.
    var message: String?

    @ObservationIgnored private let core: HaloCore?
    @ObservationIgnored private let keyStore: VaultKeyStore
    @ObservationIgnored let autoLock: AutoLock
    @ObservationIgnored private var bridge: CoreBridge?

    init(core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock()) {
        self.core = core
        self.keyStore = keyStore
        self.autoLock = autoLock
        let bridge = CoreBridge { [weak self] change in
            Task { @MainActor in self?.apply(change) }
        }
        self.bridge = bridge
        core.setListener(listener: bridge)
    }

    /// A store that could not open its data folder.
    init(failure: String) {
        core = nil
        keyStore = NullKeyStore()
        autoLock = AutoLock()
        phase = .failed(failure)
    }

    static func makeDefault() -> CoreStore {
        let config = LaunchConfig.current()
        do {
            let core = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
            return CoreStore(core: core, keyStore: config.keyStore)
        } catch {
            return CoreStore(failure: presentableMessage(error))
        }
    }

    // MARK: Lifecycle

    func start() async {
        guard let core, phase == .loading else { return }
        switch core.state() {
        case .noVault: phase = .welcome
        case .unlocked: phase = .unlocked
        case .locked:
            phase = .locked
            await unlockWithBiometrics()
        }
    }

    func createVault(passphrase: String) async {
        guard let core else { return }
        busy = true
        defer { busy = false }
        do {
            let info = try await Task.detached { try core.createVault(passphrase: passphrase) }.value
            do {
                try keyStore.save(key: info.key.bytes)
            } catch {
                message = "Face ID / Touch ID unlock isn't available on this device; use your passphrase."
            }
            phase = .recoveryKey(code: info.recoveryCode)
        } catch {
            message = presentableMessage(error)
        }
    }

    func confirmRecoveryKeySaved() {
        guard case .recoveryKey = phase else { return }
        phase = .unlocked
        refreshStatus()
    }

    func unlockWithBiometrics() async {
        guard let core, phase == .locked else { return }
        do {
            guard let key = try await keyStore.load(reason: "Unlock your Halo vault") else { return }
            try await Task.detached { try core.unlockWithKey(key: key) }.value
            phase = .unlocked
            refreshStatus()
        } catch let error as HaloError where error.kind == .wrongVaultKey {
            keyStore.delete()
            message = "Use your passphrase to unlock this vault."
        } catch {
            message = presentableMessage(error)
        }
    }

    func unlockWithPassphrase(_ passphrase: String) async -> Bool {
        await unlock { core in try core.unlockWithPassphrase(passphrase: passphrase) }
    }

    func unlockWithRecovery(_ code: String) async -> Bool {
        await unlock { core in try core.unlockWithRecovery(code: code) }
    }

    func lock() {
        core?.lock()
        if phase == .unlocked { phase = .locked }
    }

    func scenePhaseChanged(_ scenePhase: ScenePhase) {
        switch scenePhase {
        case .active:
            // Prompt only right after an auto-lock: the Face ID sheet itself makes the
            // scene inactive, so prompting on every return would loop after a cancel.
            if autoLock.shouldLockOnReturn() {
                lock()
                Task { await unlockWithBiometrics() }
            }
        case .inactive, .background:
            autoLock.didLeave()
        @unknown default:
            break
        }
    }

    // MARK: Private

    private func unlock(_ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async -> Bool {
        guard let core, phase == .locked else { return false }
        busy = true
        defer { busy = false }
        do {
            let handoff = try await Task.detached { try call(core) }.value
            try? keyStore.save(key: handoff.bytes)
            message = nil
            phase = .unlocked
            refreshStatus()
            return true
        } catch {
            message = presentableMessage(error)
            return false
        }
    }

    private func apply(_ change: ChangeSet) {
        guard change.vault, let core else { return }
        if case .recoveryKey = phase { return }
        switch core.state() {
        case .noVault: phase = .welcome
        case .locked: phase = .locked
        case .unlocked: phase = .unlocked
        }
        refreshStatus()
    }

    private func refreshStatus() {
        if let core { status = core.status() }
    }
}
```

- [ ] **Step 3: Build and run the unit tests**

Run:
```bash
xcodegen generate --spec app/project.yml
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -only-testing:HaloTests CODE_SIGNING_ALLOWED=NO | tail -5
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= | tail -5
```
Expected: `** TEST SUCCEEDED **` on both, covering `SmokeTests`, `AutoLockTests` and `CoreStoreTests`. Fix compile errors caused by the generated API's exact names (for example `recoveryCode` or `newerSchema`) by reading `app/Generated/halo_ffi.swift`, and note any you changed.

- [ ] **Step 4: Commit**
```bash
git add app/Halo/Core app/HaloTests
git commit -m "feat(app): CoreStore, Keychain key store and auto-lock"
```

---

### Task 11: Vault screens and root routing

**Files:**
- Create: `app/Halo/Vault/WelcomeView.swift`, `app/Halo/Vault/CreateVaultFlow.swift`, `app/Halo/Vault/RecoveryKeyView.swift`, `app/Halo/Vault/LockView.swift`, `app/HaloUITests/VaultFlowTests.swift`
- Modify: `app/Halo/HaloApp.swift`, `app/Halo/RootView.swift`

**Interfaces:**
- Consumes: `CoreStore` and `AppPhase` (Task 10); `MainPlaceholderView` and `PrivacyOverlay` (Task 9).
- Accessibility ids used by the UI tests:
  - Welcome: `createVault`, `joinVault`.
  - Create vault: `passphrase`, `confirmPassphrase`, `create`.
  - Recovery Key: `recoveryCode`, `lastGroup`, `continue`.
  - Lock screen: `lockTitle`, `unlockBiometric`, `usePassphrase`, `unlockPassphrase`, `unlockSubmit`, `useRecovery`, `recoveryInput`, `recoverySubmit`.
  - Main: `unlockedTitle`, `lock`.

- [ ] **Step 1: Write the failing UI test** at `app/HaloUITests/VaultFlowTests.swift`:
```swift
import XCTest

final class VaultFlowTests: XCTestCase {
    @MainActor
    func testCreateConfirmLockAndUnlockWithPassphrase() throws {
        let app = XCUIApplication()
        app.launchArguments += [
            "-HaloTestDataName", "uitest-\(UUID().uuidString)",
            "-HaloResetData", "YES",
            "-HaloNoKeychain", "YES",
        ]
        app.launch()

        app.buttons["createVault"].tap()
        let pass = app.secureTextFields["passphrase"]
        XCTAssertTrue(pass.waitForExistence(timeout: 5))
        pass.tap(); pass.typeText("correct horse battery")
        let confirm = app.secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText("correct horse battery")
        app.buttons["create"].tap()

        let code = app.staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let lastGroup = String(code.label.split(separator: "-").last ?? "")
        XCTAssertEqual(lastGroup.count, 4)
        let field = app.textFields["lastGroup"]
        field.tap(); field.typeText(lastGroup.lowercased())
        app.buttons["continue"].tap()

        XCTAssertTrue(app.staticTexts["unlockedTitle"].waitForExistence(timeout: 5))
        app.buttons["lock"].tap()
        XCTAssertTrue(app.staticTexts["lockTitle"].waitForExistence(timeout: 5))

        app.buttons["usePassphrase"].tap()
        let unlock = app.secureTextFields["unlockPassphrase"]
        XCTAssertTrue(unlock.waitForExistence(timeout: 5))
        unlock.tap(); unlock.typeText("correct horse battery")
        app.buttons["unlockSubmit"].tap()
        XCTAssertTrue(app.staticTexts["unlockedTitle"].waitForExistence(timeout: 20))
    }
}
```

- [ ] **Step 2: Implement the views**

`app/Halo/HaloApp.swift`:
```swift
import SwiftUI

@main
struct HaloApp: App {
    @State private var store = CoreStore.makeDefault()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(store)
        }
    }
}
```
`app/Halo/RootView.swift`:
```swift
import SwiftUI

struct RootView: View {
    @Environment(CoreStore.self) private var store
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ZStack {
            switch store.phase {
            case .loading:
                ProgressView()
            case .welcome:
                WelcomeView()
            case .recoveryKey(let code):
                RecoveryKeyView(code: code)
            case .locked:
                LockView()
            case .unlocked:
                MainPlaceholderView(onLock: { store.lock() })
            case .failed(let message):
                ContentUnavailableView(
                    "Halo can't open its data",
                    systemImage: "exclamationmark.triangle",
                    description: Text(message)
                )
            }
            #if os(iOS)
            if scenePhase != .active && store.phase == .unlocked {
                PrivacyOverlay()
            }
            #endif
        }
        .task { await store.start() }
        .onChange(of: scenePhase) { _, newPhase in store.scenePhaseChanged(newPhase) }
    }
}
```
`app/Halo/Vault/WelcomeView.swift`:
```swift
import SwiftUI

struct WelcomeView: View {
    @State private var creating = false

    var body: some View {
        if creating {
            CreateVaultFlow(onCancel: { creating = false })
        } else {
            VStack(spacing: 20) {
                Image(systemName: "display")
                    .font(.system(size: 56))
                    .foregroundStyle(.tint)
                Text("Welcome to Halo")
                    .font(.largeTitle.bold())
                Text("Your connections are stored in an encrypted vault that only you can unlock.")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
                Button("Create vault") { creating = true }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("createVault")
                VStack(spacing: 4) {
                    Button("Join existing vault") {}
                        .disabled(true)
                        .accessibilityIdentifier("joinVault")
                    Text("Available when sync arrives")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(32)
            .frame(maxWidth: 520)
        }
    }
}
```
`app/Halo/Vault/CreateVaultFlow.swift`:
```swift
import SwiftUI

struct CreateVaultFlow: View {
    @Environment(CoreStore.self) private var store
    var onCancel: () -> Void
    @State private var passphrase = ""
    @State private var confirmation = ""

    private var canCreate: Bool {
        !passphrase.isEmpty && passphrase == confirmation && !store.busy
    }

    var body: some View {
        Form {
            Section {
                SecureField("Passphrase", text: $passphrase)
                    .accessibilityIdentifier("passphrase")
                SecureField("Confirm passphrase", text: $confirmation)
                    .accessibilityIdentifier("confirmPassphrase")
            } header: {
                Text("Choose a passphrase")
            } footer: {
                if !passphrase.isEmpty && passphrase.count < 12 {
                    Text("Longer is stronger: use at least 12 characters or a few unrelated words.")
                } else if !confirmation.isEmpty && passphrase != confirmation {
                    Text("The passphrases don't match.")
                } else {
                    Text("You'll need it on new devices and when Face ID or Touch ID isn't available.")
                }
            }
            if let message = store.message {
                Text(message).foregroundStyle(.red)
            }
            Section {
                Button {
                    Task { await store.createVault(passphrase: passphrase) }
                } label: {
                    if store.busy { ProgressView() } else { Text("Create vault") }
                }
                .disabled(!canCreate)
                .accessibilityIdentifier("create")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
        .frame(maxWidth: 520)
    }
}
```
`app/Halo/Vault/RecoveryKeyView.swift`:
```swift
import SwiftUI
#if canImport(UIKit)
import UIKit
#else
import AppKit
#endif

struct RecoveryKeyView: View {
    @Environment(CoreStore.self) private var store
    let code: String
    @State private var typedLastGroup = ""

    private var lastGroup: String { String(code.split(separator: "-").last ?? "") }
    private var confirmed: Bool { typedLastGroup.uppercased() == lastGroup }

    var body: some View {
        VStack(spacing: 20) {
            Text("Save your Recovery Key")
                .font(.title.bold())
            Text("If you forget your passphrase, this code is the only way back into your vault. Halo can't show it again.")
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            Text(code)
                .font(.system(.title3, design: .monospaced).bold())
                .textSelection(.enabled)
                .padding()
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 12))
                .accessibilityIdentifier("recoveryCode")
            HStack {
                Button("Copy", systemImage: "doc.on.doc", action: copy)
                ShareLink(item: code) { Label("Share or save…", systemImage: "square.and.arrow.up") }
            }
            TextField("Type the last group to confirm", text: $typedLastGroup)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .frame(maxWidth: 280)
                .accessibilityIdentifier("lastGroup")
            if let message = store.message {
                Text(message).font(.footnote).foregroundStyle(.secondary)
            }
            Button("I've saved it — continue") { store.confirmRecoveryKeySaved() }
                .buttonStyle(.borderedProminent)
                .disabled(!confirmed)
                .accessibilityIdentifier("continue")
        }
        .padding(32)
        .frame(maxWidth: 560)
    }

    private func copy() {
        #if canImport(UIKit)
        UIPasteboard.general.string = code
        #else
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(code, forType: .string)
        #endif
    }
}
```
`app/Halo/Vault/LockView.swift`:
```swift
import SwiftUI

struct LockView: View {
    @Environment(CoreStore.self) private var store
    private enum Mode { case biometric, passphrase, recovery }
    @State private var mode = Mode.biometric
    @State private var passphrase = ""
    @State private var recoveryCode = ""

    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: "lock.fill")
                .font(.system(size: 48))
                .foregroundStyle(.tint)
            Text("Halo is locked")
                .font(.title.bold())
                .accessibilityIdentifier("lockTitle")
            switch mode {
            case .biometric:
                Button("Unlock", systemImage: "faceid") {
                    Task { await store.unlockWithBiometrics() }
                }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("unlockBiometric")
                Button("Use passphrase") { mode = .passphrase }
                    .accessibilityIdentifier("usePassphrase")
            case .passphrase:
                SecureField("Passphrase", text: $passphrase)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 320)
                    .onSubmit(submitPassphrase)
                    .accessibilityIdentifier("unlockPassphrase")
                Button(action: submitPassphrase) {
                    if store.busy { ProgressView() } else { Text("Unlock") }
                }
                .buttonStyle(.borderedProminent)
                .disabled(passphrase.isEmpty || store.busy)
                .accessibilityIdentifier("unlockSubmit")
                Button("Use Recovery Key") { mode = .recovery }
                    .accessibilityIdentifier("useRecovery")
            case .recovery:
                TextField("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX", text: $recoveryCode)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.body, design: .monospaced))
                    .autocorrectionDisabled()
                    .frame(maxWidth: 380)
                    .accessibilityIdentifier("recoveryInput")
                Button("Unlock with Recovery Key") {
                    Task {
                        if await store.unlockWithRecovery(recoveryCode) { recoveryCode = "" }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(recoveryCode.isEmpty || store.busy)
                .accessibilityIdentifier("recoverySubmit")
                Button("Use passphrase") { mode = .passphrase }
            }
            if let message = store.message {
                Text(message)
                    .font(.callout)
                    .foregroundStyle(.red)
                    .multilineTextAlignment(.center)
            }
        }
        .padding(32)
        .frame(maxWidth: 520)
    }

    private func submitPassphrase() {
        let entered = passphrase
        Task {
            if await store.unlockWithPassphrase(entered) { passphrase = "" }
        }
    }
}
```

- [ ] **Step 3: Build and run all tests on the iOS Simulator**

Run:
```bash
xcodegen generate --spec app/project.yml
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' CODE_SIGNING_ALLOWED=NO | tail -5
```
Expected: `** TEST SUCCEEDED **`: the unit tests, `LaunchTests` and `VaultFlowTests`. Then build for macOS with the Task 9 command, which should report `** BUILD SUCCEEDED **`.

- [ ] **Step 4: Commit**
```bash
git add app/Halo app/HaloUITests
git commit -m "feat(app): vault screens — create, Recovery Key gate, lock and unlock"
```

---

### Task 12: macOS CI job

**Files:**
- Modify: `.gitea/workflows/ci.yml`

- [ ] **Step 1: Add the job.** Append under `jobs:`:
```yaml
  apple:
    needs: rust
    runs-on: macos
    steps:
      - uses: actions/checkout@v4
      - name: Rust toolchain
        run: |
          if ! command -v rustup >/dev/null 2>&1; then
            [ -x /opt/homebrew/opt/rustup/bin/rustup ] || brew install rustup
            echo "/opt/homebrew/opt/rustup/bin" >> "$GITHUB_PATH"
          fi
      - name: Rust targets
        run: |
          export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
          rustup show active-toolchain || rustup default stable
          rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-darwin
      - name: XcodeGen
        run: command -v xcodegen >/dev/null 2>&1 || brew install xcodegen
      - uses: actions/cache@v4
        with:
          path: |
            ~/.cargo/registry
            target
          key: apple-${{ hashFiles('Cargo.lock') }}
      - name: Build XCFramework
        run: scripts/build-xcframework.sh
      - name: Generate project
        run: xcodegen generate --spec app/project.yml
      - name: Test (macOS unit tests)
        run: >
          xcodebuild test -project app/Halo.xcodeproj -scheme Halo
          -destination 'platform=macOS' -only-testing:HaloTests
          -resultBundlePath build/macos.xcresult
          CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM=
      - name: Test (iOS Simulator, unit + UI)
        run: >
          xcodebuild test -project app/Halo.xcodeproj -scheme Halo
          -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest'
          -resultBundlePath build/ios.xcresult
          CODE_SIGNING_ALLOWED=NO
      - uses: actions/upload-artifact@v3
        if: failure()
        with:
          name: xcresults
          path: build/*.xcresult
```

- [ ] **Step 2: Validate the YAML locally**

Run: `ruby -ryaml -e 'YAML.load_file(".gitea/workflows/ci.yml"); puts "ok"'`
Expected: `ok`.

- [ ] **Step 3: Commit**
```bash
git add .gitea/workflows/ci.yml
git commit -m "ci: build the XCFramework and run app tests on the macOS runner"
```

CI runs after a push, which the user approves. The controller reports the result.

---

### Task 13: On-device verification (user, manual)

Not a coding task. After the controller merges Plan A, the user runs these checks:
1. **Mac:** open `app/Halo.xcodeproj` (after `scripts/build-xcframework.sh` and `xcodegen generate --spec app/project.yml`), choose the *My Mac* destination and run with ⌘R. Create a vault and confirm the Recovery Key. Quit, relaunch, and unlock with Touch ID.
2. **iPhone:** choose the device and run. Create a vault, lock (Lock button), and unlock with Face ID. Background the app for longer than 5 minutes, or set a shorter timeout through `defaults` in Debug, and check that it locks. Check that the app switcher shows the blur.
3. **Fallbacks:** cancel Face ID and unlock with the passphrase, then with the Recovery Key, typing it with a deliberate typo first.

Record the results in the controller's final report.

## Spec coverage (Plan A)

| Spec item | Task |
|---|---|
| §3.1 header key check | 2 |
| §3.2 verified/unverified repositories | 5 |
| §3.3 KDF minimum, test-only parameters | 1 |
| §3.4 Recovery Key with checksum | 3 |
| §3.5 WAL, busy timeout, quarantine export and count | 4 |
| §3.6 `Node.favorite`, `Tree::favorites` | 6 |
| §4.1 `HaloCore` lifecycle, errors, listener | 7 |
| §2 XCFramework and Generated bindings | 8 |
| §2 XcodeGen project, entitlements, Info.plist | 9 |
| §5 vault flows, Keychain, auto-lock, privacy blur | 10, 11 |
| §7 tests (Rust, bindings smoke, CoreStore, UI flows 1 & 3) | 1–11 |
| §8 CI `apple` job | 12 |
| Manual checks | 13 |

**Deferred to Plan B:** §4.2–4.4 (tree, inspector and credentials APIs), §6.2 main window, Settings (including `regenerate_recovery_key`), banners, icons (§6.3), and UI flows (2), (4) and (5).
