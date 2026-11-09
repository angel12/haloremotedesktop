# Halo Server Core — Plan S3: the client in Rust

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** everything the app needs from Rust to use a Halo server, up to the Swift API S4 builds on:
- the user key pair (X25519 + Ed25519) and sealed boxes in `core-vault`;
- `halo-sync-http`: the API client with single-flight refresh, the pull and push loops, and the per-server sync driver (stream, backoff, polling);
- in `halo-ffi`: the `Server` vault kind, grant-based unlock, `ServerAccount` with its listener, Move to Server and `moved_to` handling;
- the device rename endpoint on the server (`PATCH /api/v1/me/device`);
- `test-halo-server` for the app's UI tests, two-device end-to-end tests, and a record of the Swift API.

**Architecture:**
- **`core-vault`** gains `UserKeyPair`, wrapped by the Halo passphrase and by a Recovery Key, and `seal_to` / `open_sealed`. A vault key is sealed to its owner with ids `vault_id ‖ user_id`.
- **`halo-sync-http`** (new crate) talks to the server over hyper 1 and the app's own tokio-rustls (ring), judging certificates by the system trust store. It drives an `Engine` trait, so it doesn't depend on `halo-ffi`.
- **`halo-ffi`** runs the existing sync engine in a "server mode" behind that trait. Non-secret account records live in `servers.json` beside `vaults.json`. Swift keeps the refresh token and the private key in the Keychain and gets them back through `ServerAccountListener`.
- **`halo-server-testserver`** (new crate, bin `test-halo-server`) seeds one user and serves the current TOTP code on port + 1.

**Tech Stack:** x25519-dalek 3, ed25519-dalek 3, hyper 1 / hyper-util / http-body-util, rustls-platform-verifier 0.6, socket2, tokio-tungstenite, UniFFI 0.32. All were already linked into `halo-ffi`, so `ThirdPartyNotices.txt` doesn't change.

**Spec:** `docs/superpowers/specs/2026-11-08-halo-server-core-design.md`: §2.2, §2.3, §3 (the client side), §5, and the client rows of §7.

**Builds on:** the result of Plans S1 and S2, applied in that order.

**Provenance:** every diff in this plan was written and run before the plan, in a throwaway checkout of S2's result, one task per commit, with the gate passing after each.
- `cargo test --workspace` totals after each task: 1263, 1282, 1290, 1299, 1304, 1313, 1321, 1329 and 1330 (1249 before).
- An independent review found no critical issues, eight important ones and thirteen minor ones. The important ones:
  - refresh retries could fall outside the server's 60 s grace;
  - cancelling a caller mid-refresh could lose a rotated token;
  - a server restored from backup left devices with records it had lost;
  - a dead socket was never noticed;
  - removing a server vault left its sync running;
  - an interrupted move couldn't always be finished;
  - a proxy's 404 page could read as "vault deleted";
  - the test server's code port could hand out an already-used code.

  All of them, the minor findings, and a device rename endpoint were fixed or added inside their tasks, and the gate re-run on every commit.
- **Not run:** the Swift build, the XCFramework and the app (Plan S4), a Linux build of the client crates, and a TLS end-to-end test against a publicly trusted certificate.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (commit `Cargo.lock` with the task that adds dependencies)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check` (must stay unchanged: every new dependency was already linked into `halo-ffi`)
- **Known flaky test:** `halo-session`'s `tests/proxmox.rs` uptime test compares wall-clock time and can fail on a loaded machine. If it alone fails, rerun it once. This plan doesn't touch it.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing.
- **Secrets:**
  - The private key, refresh tokens and vault keys are held in `Zeroizing` buffers and never logged.
  - Only Swift stores the refresh token and the private key, in the Keychain.
  - The server only ever sees sealed or wrapped blobs.
- **TLS:** an untrusted server certificate is an error. There is no "trust anyway" for servers.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **hyper and the app's own rustls, not reqwest.** This matches the app's existing HTTP clients, keeps `halo-ffi` ring-only, adds no crates, and uses the system trust store, so private CAs installed on the Mac or iPhone work (Task 2).
- **The device rename endpoint is new on the server:** `PATCH /api/v1/me/device` `{ name }`. Names are at most 100 characters, and an empty one becomes "Unnamed device". It lives in this plan's Task 2 because S1 is final (Task 2).
- **Refresh:** each request is limited to 15 s. A refresh whose outcome is unknown is retried with the same token only within 50 s of its first send, inside the server's 60 s grace. The refresh runs in its own task, so cancelling a caller can't lose a rotated token (Task 2).
- **Only a Halo JSON error with a `Halo-Api` header counts as an API answer.** A proxy's bare 404 or 403 is a protocol error, never "vault deleted" (Task 2).
- **Key pair wraps describe themselves:** version, kind, argon2 parameters and salt, authenticated with both public keys. S1's key pair type holds opaque blobs (Task 1).
- **Server vaults keep a local key-check header,** never synced. The sealed grant is cached in the vault's database, so a server vault unlocks offline (Task 5).
- **Sync reuses the existing engine in a "server mode".** Switching to it resets versions and queues everything, and the driver pulls before it pushes. On `cursor_ahead` the engine resets, pulls from 0 and pushes again (Tasks 3, 5).
- **The stream:** a socket silent for 75 s is dropped, and connections use TCP keepalive (Task 4).
- **Statuses** are the spec's five plus `Error { message }`, shown when a rotated token couldn't be saved to the Keychain. A vault can also be reported gone (Tasks 4, 6).
- **Accounts:** one account per server URL. `account_id` is the server's user id.
  - `signOut()` returns whether the server revoked the device, and always signs out locally.
  - Removing an account revokes the device first.
  - A fresh device trusts the server's grant until slice 3's signed grants. Attaching is refused if the grant's key opens none of the vault's records (Task 6).
- **`vaults.json` is written as version 2 only while a server entry exists,** so an older Halo says "from a newer version" rather than "damaged" (Task 5).
- **Move to Server is two calls.** `moveVaultToServer` uploads, resumably. `finishMoveToServer` runs after iCloud has the `moved_to` change and refuses until then. Every step in between is repaired at the next start, and `pendingMoves()` lets the app finish a move on launch.
  - A 409 `vault_exists` resumes only if the existing grant opens to the local vault key.
  - `vault_id_unavailable` is refused (Task 7).
- **`moved_to` is sticky when settings merge:** a present value beats a missing one. Other devices stop iCloud sync for that vault and show `SyncEngine.movedTo()`. An older app whose whole copy wins can still clear it, which new code can't prevent (Task 7).
- **`test-halo-server` is its own crate,** so `halo-server`'s `test-support` feature never reaches the shipped binary. It uses the real clock. Its code port hands out only codes the server hasn't accepted, so a sign-in can wait up to 30 s (Task 8).

---


### Task 1: feat(server): add the user key pair and sealed boxes to core-vault

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/core-vault/Cargo.toml`
- Modify: `crates/core-vault/src/header.rs`
- Modify: `crates/core-vault/src/lib.rs`
- Create: `crates/core-vault/src/sealed.rs`
- Create: `crates/core-vault/src/user_keys.rs`

**Interfaces:**
- Consumes: halo_core_vault internals (derive_kek, normalize, normalize_new, random_salt, KdfParams::check_create made pub(crate)); x25519-dalek 3 (static_secrets, zeroize) and ed25519-dalek 3 (zeroize), both already linked into halo-ffi. Produces (halo_core_vault): `pub struct UserKeyPair` with `generate() -> Self`, `from_private_bytes(&[u8]) -> Result<Self, VaultError>`, `private_bytes(&self) -> Zeroizing<Vec<u8>>` (64 bytes: X25519 secret ‖ Ed25519 seed), `public(&self) -> UserPublicKeys`, `wrap_with_passphrase(&self, &str, KdfParams) -> Result<Vec<u8>, VaultError>`, `wrap_with_recovery(&self, &RecoveryKey, KdfParams) -> Result<Vec<u8>, VaultError>`, `unwrap_with_passphrase(wrapped: &[u8], passphrase: &str, expected: &UserPublicKeys) -> Result<UserKeyPair, VaultError>`, `unwrap_with_recovery(wrapped: &[u8], &RecoveryKey, expected: &UserPublicKeys) -> Result<UserKeyPair, VaultError>`; `pub struct UserPublicKeys { pub x25519: [u8; 32], pub ed25519: [u8; 32] }` with `from_slices(&[u8], &[u8]) -> Result<Self, VaultError>`; `pub struct NewUserKeys { keys, wrapped_by_passphrase, wrapped_by_recovery, recovery_key }`; `pub fn create_user_keys(passphrase: &str, kdf: KdfParams) -> Result<NewUserKeys, VaultError>`; `pub const USER_PRIVATE_KEY_LEN: usize = 64`; `pub fn seal_to(recipient: &UserPublicKeys, purpose: &str, ids: &[Uuid], plaintext: &[u8]) -> Result<Vec<u8>, VaultError>`; `pub fn open_sealed(keys: &UserKeyPair, purpose: &str, ids: &[Uuid], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError>`; `pub fn seal_vault_key(&UserPublicKeys, vault_id: Uuid, user_id: Uuid, &VaultKey) -> Result<Vec<u8>, VaultError>`; `pub fn open_vault_key(&UserKeyPair, vault_id: Uuid, user_id: Uuid, sealed: &[u8]) -> Result<VaultKey, VaultError>`; `pub const PURPOSE_VAULT_KEY: &str = "vault-key"`, `pub const SEALED_VERSION: u8 = 1`; `VaultHeader::for_server_vault(vault_id: Uuid, key: &VaultKey) -> Result<VaultHeader, VaultError>` and `VaultHeader::has_secret_wraps(&self) -> bool`. Formats: wrap = version(1) ‖ kind(1 passphrase / 2 recovery) ‖ m,t,p (u32 BE) ‖ salt(16) ‖ nonce(24) ‖ XChaCha20-Poly1305(64 bytes)+tag, AAD = header ‖ "halo user keys v1" ‖ both public keys (134 bytes total); sealed box = version(1) ‖ ephemeral X25519 public(32) ‖ nonce(24) ‖ ciphertext+tag, key = HKDF-SHA256(X25519 shared, salt = eph ‖ recipient, info "halo sealed box v1"), AAD = version ‖ len-prefixed purpose ‖ id count ‖ ids. (Review M6: the dalek constructors take arrays by value, so one stack copy per secret is unavoidable; the source bytes are Zeroizing.)

**Tests:** Sealed boxes round-trip with a fresh ephemeral key each time; the vault-key helpers bind vault id and user id (swapped or changed ids fail); short boxes are Malformed and other versions UnsupportedVersion; an all-zero (low-order) ephemeral key is refused; a proptest (32 cases) shows only the exact key, purpose and ids open a box and that any flipped bit or truncation fails. Key pairs: private bytes round-trip and the public keys are stable; server-field lengths are checked; passphrase and Recovery Key wraps open the same pair; passphrases are NFC-normalized; wrong passphrase / Recovery Key are BadSecret and swapping the two wraps is Malformed; a wrap is bound to its public keys, salt and KDF settings (any changed header byte fails, an out-of-bounds KDF is refused before deriving, wrong version and truncation fail); weak KDF and empty passphrases are refused; re-wrapping under a new passphrase keeps the pair. The server-vault header verifies only its own key, opens with no passphrase, and survives JSON round-trip.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 3822692..ac4af2b 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1568,7 +1568,9 @@ dependencies = [
  "argon2 0.5.3",
  "chacha20poly1305",
  "data-encoding",
+ "ed25519-dalek",
  "hkdf 0.12.4",
+ "proptest",
  "rand 0.8.8",
  "serde",
  "serde_json",
@@ -1576,6 +1578,7 @@ dependencies = [
  "thiserror 2.0.21",
  "unicode-normalization",
  "uuid",
+ "x25519-dalek",
  "zeroize",
 ]
 
diff --git a/Cargo.toml b/Cargo.toml
index 8913aa4..4e64105 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -98,6 +98,9 @@ rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"]
 askama = { version = "0.16", default-features = false, features = ["derive", "std", "urlencode"] }
 qrcode = { version = "0.14", default-features = false, features = ["svg"] }
 serde_urlencoded = "0.7"
+# Already linked into halo-ffi (ironrdp, russh); random bytes come from rand 0.8.
+x25519-dalek = { version = "3", default-features = false, features = ["static_secrets", "zeroize"] }
+ed25519-dalek = { version = "3", default-features = false, features = ["zeroize"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/core-vault/Cargo.toml b/crates/core-vault/Cargo.toml
index 9ba05c3..5af35e2 100644
--- a/crates/core-vault/Cargo.toml
+++ b/crates/core-vault/Cargo.toml
@@ -18,6 +18,11 @@ data-encoding.workspace = true
 unicode-normalization.workspace = true
 sha2.workspace = true
 hkdf.workspace = true
+x25519-dalek.workspace = true
+ed25519-dalek.workspace = true
+
+[dev-dependencies]
+proptest.workspace = true
 
 [features]
 # Exposes KdfParams::INSECURE_FOR_TESTS to dependent crates' tests. Never enable in app builds.
diff --git a/crates/core-vault/src/header.rs b/crates/core-vault/src/header.rs
index 440b85e..ed3df72 100644
--- a/crates/core-vault/src/header.rs
+++ b/crates/core-vault/src/header.rs
@@ -58,7 +58,7 @@ impl KdfParams {
     }
 
     /// Rejects parameters that are invalid or weaker than [`Self::MIN_CREATE`].
-    fn check_create(&self) -> Result<(), VaultError> {
+    pub(crate) fn check_create(&self) -> Result<(), VaultError> {
         self.validate()?;
         let min = Self::MIN_CREATE;
         if self.is_test_params()
@@ -110,7 +110,7 @@ pub struct NewVault {
     pub recovery_key: RecoveryKey,
 }
 
-fn random_salt() -> [u8; 16] {
+pub(crate) fn random_salt() -> [u8; 16] {
     let mut salt = [0u8; 16];
     OsRng.fill_bytes(&mut salt);
     salt
@@ -118,14 +118,14 @@ fn random_salt() -> [u8; 16] {
 
 /// NFC-normalizes a passphrase so visually identical input from different
 /// keyboards or platforms derives the same key.
-fn normalize(passphrase: &str) -> Zeroizing<String> {
+pub(crate) fn normalize(passphrase: &str) -> Zeroizing<String> {
     let mut out = Zeroizing::new(String::with_capacity(passphrase.len()));
     out.extend(passphrase.nfc());
     out
 }
 
 /// Normalizes a passphrase that is about to be set, rejecting an empty one.
-fn normalize_new(passphrase: &str) -> Result<Zeroizing<String>, VaultError> {
+pub(crate) fn normalize_new(passphrase: &str) -> Result<Zeroizing<String>, VaultError> {
     let normalized = normalize(passphrase);
     if normalized.is_empty() {
         Err(VaultError::EmptyPassphrase)
@@ -134,7 +134,11 @@ fn normalize_new(passphrase: &str) -> Result<Zeroizing<String>, VaultError> {
     }
 }
 
-fn derive_kek(secret: &[u8], salt: &[u8; 16], kdf: KdfParams) -> Result<VaultKey, VaultError> {
+pub(crate) fn derive_kek(
+    secret: &[u8],
+    salt: &[u8; 16],
+    kdf: KdfParams,
+) -> Result<VaultKey, VaultError> {
     kdf.validate()?;
     let params = Params::new(kdf.m_cost_kib, kdf.t_cost, kdf.p_cost, Some(32))
         .map_err(|e| VaultError::Kdf(e.to_string()))?;
@@ -211,6 +215,33 @@ pub fn create_vault_with_id(
 }
 
 impl VaultHeader {
+    /// A device-local header for a server vault (spec 2026-11-08 §5.2): no
+    /// passphrase or Recovery Key wraps, because the vault key comes from the
+    /// user's grant. It keeps the key check, so a key opened from a grant is
+    /// verified like a saved one before the vault unlocks. Never synced.
+    pub fn for_server_vault(vault_id: Uuid, key: &VaultKey) -> Result<VaultHeader, VaultError> {
+        let mut header = VaultHeader {
+            version: HEADER_VERSION,
+            vault_id,
+            key_id: FIRST_KEY_ID,
+            passphrase_kdf: KdfParams::DEFAULT,
+            recovery_kdf: KdfParams::DEFAULT,
+            passphrase_salt: [0; 16],
+            recovery_salt: [0; 16],
+            wrapped_by_passphrase: Vec::new(),
+            wrapped_by_recovery: Vec::new(),
+            key_check: Vec::new(),
+        };
+        header.seal_check(key)?;
+        Ok(header)
+    }
+
+    /// False for [`Self::for_server_vault`] headers: no passphrase or Recovery
+    /// Key opens them.
+    pub fn has_secret_wraps(&self) -> bool {
+        !self.wrapped_by_passphrase.is_empty() || !self.wrapped_by_recovery.is_empty()
+    }
+
     /// SHA-256 over every field except `key_check`, in a fixed order with length prefixes.
     fn digest(&self) -> [u8; 32] {
         let mut hasher = Sha256::new();
@@ -390,6 +421,23 @@ mod tests {
 
     const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;
 
+    #[test]
+    fn server_vault_headers_only_check_the_key() {
+        let id = Uuid::new_v4();
+        let key = VaultKey::generate();
+        let header = VaultHeader::for_server_vault(id, &key).unwrap();
+        assert!(!header.has_secret_wraps());
+        assert!(header.verify_key(&key).is_ok());
+        assert_eq!(
+            header.verify_key(&VaultKey::generate()).unwrap_err(),
+            VaultError::WrongVaultKey
+        );
+        assert!(header.unlock_with_passphrase("anything").is_err());
+        let back = VaultHeader::from_json(&header.to_json()).unwrap();
+        assert_eq!(back, header);
+        assert!(create_vault("pw", KDF).unwrap().header.has_secret_wraps());
+    }
+
     #[test]
     fn create_rejects_kdf_below_minimum() {
         let weak = KdfParams {
diff --git a/crates/core-vault/src/lib.rs b/crates/core-vault/src/lib.rs
index eb85146..600a156 100644
--- a/crates/core-vault/src/lib.rs
+++ b/crates/core-vault/src/lib.rs
@@ -6,6 +6,8 @@ mod error;
 mod header;
 mod key;
 mod recovery;
+mod sealed;
+mod user_keys;
 
 pub use credential_key::{
     derive_cak, unwrap_credential_key, wrap_credential_key, CAK_DERIVED_KEY_ID,
@@ -17,3 +19,9 @@ pub use header::{
 };
 pub use key::VaultKey;
 pub use recovery::RecoveryKey;
+pub use sealed::{
+    open_sealed, open_vault_key, seal_to, seal_vault_key, PURPOSE_VAULT_KEY, SEALED_VERSION,
+};
+pub use user_keys::{
+    create_user_keys, NewUserKeys, UserKeyPair, UserPublicKeys, USER_PRIVATE_KEY_LEN,
+};
diff --git a/crates/core-vault/src/sealed.rs b/crates/core-vault/src/sealed.rs
new file mode 100644
index 0000000..d437798
--- /dev/null
+++ b/crates/core-vault/src/sealed.rs
@@ -0,0 +1,279 @@
+//! Sealed boxes: anyone with a user's X25519 public key can seal bytes that
+//! only that user's private key opens (spec 2026-11-08 §2.2).
+//!
+//! Format (`SEALED_VERSION` 1):
+//!
+//! ```text
+//! version (1) ‖ ephemeral X25519 public key (32) ‖ nonce (24) ‖ ciphertext + tag
+//! ```
+//!
+//! The AEAD key is HKDF-SHA256(ikm = X25519(ephemeral, recipient),
+//! salt = ephemeral public ‖ recipient public, info = "halo sealed box v1").
+//! The associated data binds the version, the purpose and the ids, so a box
+//! sealed for one purpose or one vault never opens as another.
+
+use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
+use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
+use hkdf::Hkdf;
+use rand::RngCore;
+use sha2::Sha256;
+use uuid::Uuid;
+use x25519_dalek::{PublicKey, StaticSecret};
+use zeroize::Zeroizing;
+
+use crate::user_keys::{UserKeyPair, UserPublicKeys};
+use crate::{VaultError, VaultKey};
+
+pub const SEALED_VERSION: u8 = 1;
+const EPHEMERAL_LEN: usize = 32;
+const NONCE_LEN: usize = 24;
+const TAG_LEN: usize = 16;
+const PREFIX_LEN: usize = 1 + EPHEMERAL_LEN + NONCE_LEN;
+const INFO: &[u8] = b"halo sealed box v1";
+
+/// The purpose of a vault key sealed to a member (ids: vault id, user id).
+pub const PURPOSE_VAULT_KEY: &str = "vault-key";
+
+fn aad(purpose: &str, ids: &[Uuid]) -> Result<Vec<u8>, VaultError> {
+    let purpose_len = u16::try_from(purpose.len()).map_err(|_| VaultError::Malformed)?;
+    let id_count = u16::try_from(ids.len()).map_err(|_| VaultError::Malformed)?;
+    let mut out = Vec::with_capacity(1 + 2 + purpose.len() + 2 + 16 * ids.len());
+    out.push(SEALED_VERSION);
+    out.extend_from_slice(&purpose_len.to_be_bytes());
+    out.extend_from_slice(purpose.as_bytes());
+    out.extend_from_slice(&id_count.to_be_bytes());
+    for id in ids {
+        out.extend_from_slice(id.as_bytes());
+    }
+    Ok(out)
+}
+
+/// The AEAD key for one box; fails for a non-contributory (low-order) point.
+fn box_key(
+    secret: &StaticSecret,
+    their_public: &PublicKey,
+    ephemeral_public: &[u8; 32],
+    recipient_public: &[u8; 32],
+) -> Result<Zeroizing<[u8; 32]>, VaultError> {
+    let shared = secret.diffie_hellman(their_public);
+    if !shared.was_contributory() {
+        return Err(VaultError::Decrypt);
+    }
+    let mut salt = [0u8; 64];
+    salt[..32].copy_from_slice(ephemeral_public);
+    salt[32..].copy_from_slice(recipient_public);
+    let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
+    let mut out = Zeroizing::new([0u8; 32]);
+    hk.expand(INFO, &mut out[..])
+        .map_err(|_| VaultError::Encrypt)?;
+    Ok(out)
+}
+
+/// Seals `plaintext` to `recipient`'s X25519 key for `purpose` and `ids`.
+pub fn seal_to(
+    recipient: &UserPublicKeys,
+    purpose: &str,
+    ids: &[Uuid],
+    plaintext: &[u8],
+) -> Result<Vec<u8>, VaultError> {
+    let ad = aad(purpose, ids)?;
+    let mut eph_bytes = Zeroizing::new([0u8; 32]);
+    OsRng.fill_bytes(&mut eph_bytes[..]);
+    let ephemeral = StaticSecret::from(*eph_bytes);
+    let ephemeral_public = PublicKey::from(&ephemeral).to_bytes();
+    let their = PublicKey::from(recipient.x25519);
+    let key = box_key(&ephemeral, &their, &ephemeral_public, &recipient.x25519)
+        .map_err(|_| VaultError::Encrypt)?;
+    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
+    let ciphertext = XChaCha20Poly1305::new(Key::from_slice(&key[..]))
+        .encrypt(
+            &nonce,
+            Payload {
+                msg: plaintext,
+                aad: &ad,
+            },
+        )
+        .map_err(|_| VaultError::Encrypt)?;
+    let mut out = Vec::with_capacity(PREFIX_LEN + ciphertext.len());
+    out.push(SEALED_VERSION);
+    out.extend_from_slice(&ephemeral_public);
+    out.extend_from_slice(nonce.as_slice());
+    out.extend_from_slice(&ciphertext);
+    Ok(out)
+}
+
+/// Opens a box made by [`seal_to`]. Any change to the box, the purpose or the
+/// ids, or the wrong key, fails with [`VaultError::Decrypt`].
+pub fn open_sealed(
+    keys: &UserKeyPair,
+    purpose: &str,
+    ids: &[Uuid],
+    sealed: &[u8],
+) -> Result<Zeroizing<Vec<u8>>, VaultError> {
+    if sealed.len() < PREFIX_LEN + TAG_LEN {
+        return Err(VaultError::Malformed);
+    }
+    if sealed[0] != SEALED_VERSION {
+        return Err(VaultError::UnsupportedVersion(sealed[0]));
+    }
+    let mut ephemeral_public = [0u8; 32];
+    ephemeral_public.copy_from_slice(&sealed[1..1 + EPHEMERAL_LEN]);
+    let nonce = XNonce::from_slice(&sealed[1 + EPHEMERAL_LEN..PREFIX_LEN]);
+    let ad = aad(purpose, ids)?;
+    let recipient_public = keys.public().x25519;
+    let key = box_key(
+        keys.x25519_secret(),
+        &PublicKey::from(ephemeral_public),
+        &ephemeral_public,
+        &recipient_public,
+    )?;
+    let plain = XChaCha20Poly1305::new(Key::from_slice(&key[..]))
+        .decrypt(
+            nonce,
+            Payload {
+                msg: &sealed[PREFIX_LEN..],
+                aad: &ad,
+            },
+        )
+        .map_err(|_| VaultError::Decrypt)?;
+    Ok(Zeroizing::new(plain))
+}
+
+/// Seals a vault key to its member (purpose `"vault-key"`, ids `vault_id ‖ user_id`).
+pub fn seal_vault_key(
+    recipient: &UserPublicKeys,
+    vault_id: Uuid,
+    user_id: Uuid,
+    vk: &VaultKey,
+) -> Result<Vec<u8>, VaultError> {
+    seal_to(
+        recipient,
+        PURPOSE_VAULT_KEY,
+        &[vault_id, user_id],
+        vk.as_bytes(),
+    )
+}
+
+/// Opens a grant's `wrapped_vk` made by [`seal_vault_key`].
+pub fn open_vault_key(
+    keys: &UserKeyPair,
+    vault_id: Uuid,
+    user_id: Uuid,
+    sealed: &[u8],
+) -> Result<VaultKey, VaultError> {
+    let plain = open_sealed(keys, PURPOSE_VAULT_KEY, &[vault_id, user_id], sealed)?;
+    VaultKey::from_slice(&plain)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use proptest::prelude::*;
+
+    fn ids() -> [Uuid; 2] {
+        [Uuid::from_u128(1), Uuid::from_u128(2)]
+    }
+
+    #[test]
+    fn round_trip_and_layout() {
+        let keys = UserKeyPair::generate();
+        let sealed = seal_to(&keys.public(), "test", &ids(), b"hello").unwrap();
+        assert_eq!(sealed.len(), PREFIX_LEN + 5 + TAG_LEN);
+        assert_eq!(sealed[0], SEALED_VERSION);
+        assert_eq!(
+            &open_sealed(&keys, "test", &ids(), &sealed).unwrap()[..],
+            b"hello"
+        );
+        // Fresh ephemeral key and nonce every time.
+        let again = seal_to(&keys.public(), "test", &ids(), b"hello").unwrap();
+        assert_ne!(sealed, again);
+    }
+
+    #[test]
+    fn vault_key_helpers_bind_vault_and_user() {
+        let keys = UserKeyPair::generate();
+        let vk = VaultKey::generate();
+        let (v, u) = (Uuid::new_v4(), Uuid::new_v4());
+        let sealed = seal_vault_key(&keys.public(), v, u, &vk).unwrap();
+        assert!(!sealed.windows(32).any(|w| w == vk.as_bytes()));
+        let back = open_vault_key(&keys, v, u, &sealed).unwrap();
+        assert_eq!(back.as_bytes(), vk.as_bytes());
+        assert_eq!(
+            open_vault_key(&keys, u, v, &sealed).unwrap_err(),
+            VaultError::Decrypt
+        );
+        assert_eq!(
+            open_vault_key(&keys, v, Uuid::new_v4(), &sealed).unwrap_err(),
+            VaultError::Decrypt
+        );
+    }
+
+    #[test]
+    fn short_and_unknown_versions_are_refused() {
+        let keys = UserKeyPair::generate();
+        let sealed = seal_to(&keys.public(), "p", &[], b"x").unwrap();
+        assert_eq!(
+            open_sealed(&keys, "p", &[], &sealed[..PREFIX_LEN + TAG_LEN - 1]).unwrap_err(),
+            VaultError::Malformed
+        );
+        let mut bumped = sealed.clone();
+        bumped[0] = 2;
+        assert_eq!(
+            open_sealed(&keys, "p", &[], &bumped).unwrap_err(),
+            VaultError::UnsupportedVersion(2)
+        );
+    }
+
+    #[test]
+    fn a_low_order_ephemeral_key_is_refused() {
+        let keys = UserKeyPair::generate();
+        let mut sealed = seal_to(&keys.public(), "p", &[], b"x").unwrap();
+        // The all-zero point gives an all-zero shared secret.
+        sealed[1..33].fill(0);
+        assert_eq!(
+            open_sealed(&keys, "p", &[], &sealed).unwrap_err(),
+            VaultError::Decrypt
+        );
+    }
+
+    proptest! {
+        #![proptest_config(ProptestConfig::with_cases(32))]
+
+        #[test]
+        fn only_the_exact_key_purpose_and_ids_open(
+            msg in proptest::collection::vec(any::<u8>(), 0..200),
+            purpose in "[a-z-]{1,20}",
+            other_purpose in "[a-z-]{1,20}",
+            a in any::<u128>(),
+            b in any::<u128>(),
+            flip in any::<prop::sample::Index>(),
+            cut in any::<prop::sample::Index>(),
+        ) {
+            let keys = UserKeyPair::generate();
+            let ids = [Uuid::from_u128(a), Uuid::from_u128(b)];
+            let sealed = seal_to(&keys.public(), &purpose, &ids, &msg).unwrap();
+            prop_assert_eq!(&open_sealed(&keys, &purpose, &ids, &sealed).unwrap()[..], &msg[..]);
+
+            // Wrong key.
+            prop_assert!(open_sealed(&UserKeyPair::generate(), &purpose, &ids, &sealed).is_err());
+            // Wrong purpose.
+            if other_purpose != purpose {
+                prop_assert!(open_sealed(&keys, &other_purpose, &ids, &sealed).is_err());
+            }
+            // Wrong ids: swapped, dropped, changed.
+            if a != b {
+                prop_assert!(open_sealed(&keys, &purpose, &[ids[1], ids[0]], &sealed).is_err());
+            }
+            prop_assert!(open_sealed(&keys, &purpose, &ids[..1], &sealed).is_err());
+            prop_assert!(open_sealed(&keys, &purpose, &[ids[0], Uuid::from_u128(b ^ 1)], &sealed).is_err());
+            // Any flipped bit.
+            let mut tampered = sealed.clone();
+            let i = flip.index(tampered.len());
+            tampered[i] ^= 0x01;
+            prop_assert!(open_sealed(&keys, &purpose, &ids, &tampered).is_err());
+            // Any truncation.
+            let n = cut.index(sealed.len());
+            prop_assert!(open_sealed(&keys, &purpose, &ids, &sealed[..n]).is_err());
+        }
+    }
+}
diff --git a/crates/core-vault/src/user_keys.rs b/crates/core-vault/src/user_keys.rs
new file mode 100644
index 0000000..42e1d6e
--- /dev/null
+++ b/crates/core-vault/src/user_keys.rs
@@ -0,0 +1,432 @@
+//! A user's key pair for server vaults (spec 2026-11-08 §2.2, §5.1): X25519
+//! opens vault keys sealed to the user; Ed25519 is generated and stored now
+//! and signs nothing until grants are signed (slice 3).
+//!
+//! The private halves (64 bytes: X25519 secret ‖ Ed25519 seed) are wrapped
+//! twice for the server, under the Halo passphrase and under a Recovery Key.
+//! A wrap is self-describing, because the server stores it as one opaque blob:
+//!
+//! ```text
+//! version (1) ‖ kind (1: passphrase, 2: recovery) ‖ m_cost ‖ t_cost ‖ p_cost (u32 BE)
+//!   ‖ salt (16) ‖ nonce (24) ‖ XChaCha20-Poly1305(private halves) + tag
+//! ```
+//!
+//! The AEAD key is argon2id(secret, salt, kdf); the associated data is
+//! everything before the nonce plus both public keys, so a wrap can't be
+//! moved onto another key pair or have its KDF settings swapped.
+
+use std::fmt;
+
+use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
+use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
+use ed25519_dalek::SigningKey;
+use rand::RngCore;
+use x25519_dalek::{PublicKey, StaticSecret};
+use zeroize::Zeroizing;
+
+use crate::header::{derive_kek, normalize, normalize_new, random_salt};
+use crate::{KdfParams, RecoveryKey, VaultError};
+
+/// Length of [`UserKeyPair::private_bytes`].
+pub const USER_PRIVATE_KEY_LEN: usize = 64;
+const WRAP_VERSION: u8 = 1;
+const KIND_PASSPHRASE: u8 = 1;
+const KIND_RECOVERY: u8 = 2;
+const WRAP_HEADER_LEN: usize = 2 + 12 + 16;
+const NONCE_LEN: usize = 24;
+const WRAP_LEN: usize = WRAP_HEADER_LEN + NONCE_LEN + USER_PRIVATE_KEY_LEN + 16;
+const WRAP_CONTEXT: &[u8] = b"halo user keys v1";
+
+/// The public halves, as uploaded to the server.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct UserPublicKeys {
+    pub x25519: [u8; 32],
+    pub ed25519: [u8; 32],
+}
+
+impl UserPublicKeys {
+    /// From the server's 32-byte fields; any other length is malformed.
+    pub fn from_slices(x25519: &[u8], ed25519: &[u8]) -> Result<Self, VaultError> {
+        Ok(UserPublicKeys {
+            x25519: x25519.try_into().map_err(|_| VaultError::Malformed)?,
+            ed25519: ed25519.try_into().map_err(|_| VaultError::Malformed)?,
+        })
+    }
+}
+
+/// The private key pair. Lives in memory only while the user's server
+/// account is unlocked; [`Self::private_bytes`] is what the app keeps in the Keychain.
+pub struct UserKeyPair {
+    x25519: StaticSecret,
+    ed25519: SigningKey,
+}
+
+impl fmt::Debug for UserKeyPair {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("UserKeyPair(***)")
+    }
+}
+
+/// A key pair made for a first device: the keys, both wraps for
+/// `PUT /me/keypair`, and the Recovery Key to show once.
+pub struct NewUserKeys {
+    pub keys: UserKeyPair,
+    pub wrapped_by_passphrase: Vec<u8>,
+    pub wrapped_by_recovery: Vec<u8>,
+    pub recovery_key: RecoveryKey,
+}
+
+impl fmt::Debug for NewUserKeys {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("NewUserKeys(***)")
+    }
+}
+
+impl UserKeyPair {
+    pub fn generate() -> Self {
+        let mut bytes = Zeroizing::new([0u8; USER_PRIVATE_KEY_LEN]);
+        OsRng.fill_bytes(&mut bytes[..]);
+        Self::from_array(&bytes)
+    }
+
+    fn from_array(bytes: &[u8; USER_PRIVATE_KEY_LEN]) -> Self {
+        let mut x = Zeroizing::new([0u8; 32]);
+        let mut e = Zeroizing::new([0u8; 32]);
+        x.copy_from_slice(&bytes[..32]);
+        e.copy_from_slice(&bytes[32..]);
+        UserKeyPair {
+            x25519: StaticSecret::from(*x),
+            ed25519: SigningKey::from_bytes(&e),
+        }
+    }
+
+    /// Rebuilds the pair from [`Self::private_bytes`] (e.g. from the Keychain).
+    pub fn from_private_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
+        let array: &[u8; USER_PRIVATE_KEY_LEN] =
+            bytes.try_into().map_err(|_| VaultError::Malformed)?;
+        Ok(Self::from_array(array))
+    }
+
+    /// The 64 private bytes (X25519 secret ‖ Ed25519 seed). Never log.
+    pub fn private_bytes(&self) -> Zeroizing<Vec<u8>> {
+        let mut out = Zeroizing::new(Vec::with_capacity(USER_PRIVATE_KEY_LEN));
+        out.extend_from_slice(self.x25519.as_bytes());
+        out.extend_from_slice(self.ed25519.as_bytes());
+        out
+    }
+
+    pub fn public(&self) -> UserPublicKeys {
+        UserPublicKeys {
+            x25519: PublicKey::from(&self.x25519).to_bytes(),
+            ed25519: self.ed25519.verifying_key().to_bytes(),
+        }
+    }
+
+    pub(crate) fn x25519_secret(&self) -> &StaticSecret {
+        &self.x25519
+    }
+
+    fn wrap(&self, kind: u8, secret: &[u8], kdf: KdfParams) -> Result<Vec<u8>, VaultError> {
+        let salt = random_salt();
+        let kek = derive_kek(secret, &salt, kdf)?;
+        let mut out = Vec::with_capacity(WRAP_LEN);
+        out.push(WRAP_VERSION);
+        out.push(kind);
+        out.extend_from_slice(&kdf.m_cost_kib.to_be_bytes());
+        out.extend_from_slice(&kdf.t_cost.to_be_bytes());
+        out.extend_from_slice(&kdf.p_cost.to_be_bytes());
+        out.extend_from_slice(&salt);
+        let ad = wrap_aad(&out, &self.public());
+        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
+        let private = self.private_bytes();
+        let ciphertext = XChaCha20Poly1305::new(Key::from_slice(kek.as_bytes()))
+            .encrypt(
+                &nonce,
+                Payload {
+                    msg: &private,
+                    aad: &ad,
+                },
+            )
+            .map_err(|_| VaultError::Encrypt)?;
+        out.extend_from_slice(nonce.as_slice());
+        out.extend_from_slice(&ciphertext);
+        Ok(out)
+    }
+
+    /// Wraps the private halves under a new Halo passphrase (refuses an empty
+    /// one and KDF settings below [`KdfParams::MIN_CREATE`]).
+    pub fn wrap_with_passphrase(
+        &self,
+        passphrase: &str,
+        kdf: KdfParams,
+    ) -> Result<Vec<u8>, VaultError> {
+        let passphrase = normalize_new(passphrase)?;
+        kdf.check_create()?;
+        self.wrap(KIND_PASSPHRASE, passphrase.as_bytes(), kdf)
+    }
+
+    pub fn wrap_with_recovery(
+        &self,
+        recovery_key: &RecoveryKey,
+        kdf: KdfParams,
+    ) -> Result<Vec<u8>, VaultError> {
+        kdf.check_create()?;
+        self.wrap(KIND_RECOVERY, recovery_key.as_bytes(), kdf)
+    }
+
+    fn unwrap(
+        kind: u8,
+        wrapped: &[u8],
+        secret: &[u8],
+        expected: &UserPublicKeys,
+    ) -> Result<Self, VaultError> {
+        if wrapped.len() != WRAP_LEN {
+            return Err(VaultError::Malformed);
+        }
+        if wrapped[0] != WRAP_VERSION {
+            return Err(VaultError::UnsupportedVersion(wrapped[0]));
+        }
+        if wrapped[1] != kind {
+            // A recovery wrap handed in as the passphrase one, or the reverse.
+            return Err(VaultError::Malformed);
+        }
+        let u32_at = |i: usize| {
+            let mut b = [0u8; 4];
+            b.copy_from_slice(&wrapped[i..i + 4]);
+            u32::from_be_bytes(b)
+        };
+        let kdf = KdfParams {
+            m_cost_kib: u32_at(2),
+            t_cost: u32_at(6),
+            p_cost: u32_at(10),
+        };
+        // Bounds first: a hostile server must not trigger a huge derivation.
+        kdf.validate()?;
+        let mut salt = [0u8; 16];
+        salt.copy_from_slice(&wrapped[14..WRAP_HEADER_LEN]);
+        let kek = derive_kek(secret, &salt, kdf)?;
+        let ad = wrap_aad(&wrapped[..WRAP_HEADER_LEN], expected);
+        let nonce = XNonce::from_slice(&wrapped[WRAP_HEADER_LEN..WRAP_HEADER_LEN + NONCE_LEN]);
+        let plain = Zeroizing::new(
+            XChaCha20Poly1305::new(Key::from_slice(kek.as_bytes()))
+                .decrypt(
+                    nonce,
+                    Payload {
+                        msg: &wrapped[WRAP_HEADER_LEN + NONCE_LEN..],
+                        aad: &ad,
+                    },
+                )
+                .map_err(|_| VaultError::BadSecret)?,
+        );
+        let keys = Self::from_private_bytes(&plain)?;
+        if keys.public() != *expected {
+            // Authenticated against these public keys, yet not their pair: a bug
+            // or a forged blob. Never hand back keys that don't match.
+            return Err(VaultError::Malformed);
+        }
+        Ok(keys)
+    }
+
+    /// Opens the server's `wrapped_by_passphrase`. A wrong passphrase is
+    /// [`VaultError::BadSecret`].
+    pub fn unwrap_with_passphrase(
+        wrapped: &[u8],
+        passphrase: &str,
+        expected: &UserPublicKeys,
+    ) -> Result<Self, VaultError> {
+        let passphrase = normalize(passphrase);
+        Self::unwrap(KIND_PASSPHRASE, wrapped, passphrase.as_bytes(), expected)
+    }
+
+    /// Opens the server's `wrapped_by_recovery`. A wrong Recovery Key is
+    /// [`VaultError::BadSecret`].
+    pub fn unwrap_with_recovery(
+        wrapped: &[u8],
+        recovery_key: &RecoveryKey,
+        expected: &UserPublicKeys,
+    ) -> Result<Self, VaultError> {
+        Self::unwrap(KIND_RECOVERY, wrapped, recovery_key.as_bytes(), expected)
+    }
+}
+
+fn wrap_aad(header: &[u8], public: &UserPublicKeys) -> Vec<u8> {
+    let mut ad = Vec::with_capacity(header.len() + WRAP_CONTEXT.len() + 64);
+    ad.extend_from_slice(header);
+    ad.extend_from_slice(WRAP_CONTEXT);
+    ad.extend_from_slice(&public.x25519);
+    ad.extend_from_slice(&public.ed25519);
+    ad
+}
+
+/// Makes a key pair for a first device, wrapped under `passphrase` and a new
+/// Recovery Key. Slow (two key derivations).
+pub fn create_user_keys(passphrase: &str, kdf: KdfParams) -> Result<NewUserKeys, VaultError> {
+    let keys = UserKeyPair::generate();
+    let recovery_key = RecoveryKey::generate();
+    let wrapped_by_passphrase = keys.wrap_with_passphrase(passphrase, kdf)?;
+    let wrapped_by_recovery = keys.wrap_with_recovery(&recovery_key, kdf)?;
+    Ok(NewUserKeys {
+        keys,
+        wrapped_by_passphrase,
+        wrapped_by_recovery,
+        recovery_key,
+    })
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;
+
+    #[test]
+    fn private_bytes_round_trip_and_public_keys_are_stable() {
+        let keys = UserKeyPair::generate();
+        let bytes = keys.private_bytes();
+        assert_eq!(bytes.len(), USER_PRIVATE_KEY_LEN);
+        let back = UserKeyPair::from_private_bytes(&bytes).unwrap();
+        assert_eq!(back.public(), keys.public());
+        assert_ne!(keys.public().x25519, keys.public().ed25519);
+        assert_ne!(UserKeyPair::generate().public(), keys.public());
+        assert_eq!(
+            UserKeyPair::from_private_bytes(&bytes[..63]).unwrap_err(),
+            VaultError::Malformed
+        );
+        assert_eq!(format!("{keys:?}"), "UserKeyPair(***)");
+    }
+
+    #[test]
+    fn public_keys_from_server_fields() {
+        let p = UserPublicKeys::from_slices(&[1; 32], &[2; 32]).unwrap();
+        assert_eq!(p.x25519, [1; 32]);
+        assert!(UserPublicKeys::from_slices(&[1; 31], &[2; 32]).is_err());
+        assert!(UserPublicKeys::from_slices(&[1; 32], &[2; 33]).is_err());
+    }
+
+    #[test]
+    fn passphrase_and_recovery_wraps_open_the_same_pair() {
+        let new = create_user_keys("correct horse", KDF).unwrap();
+        let public = new.keys.public();
+        assert_eq!(new.wrapped_by_passphrase.len(), WRAP_LEN);
+        let private = new.keys.private_bytes();
+        for wrapped in [&new.wrapped_by_passphrase, &new.wrapped_by_recovery] {
+            assert!(!wrapped.windows(32).any(|w| w == &private[..32]));
+        }
+        let a = UserKeyPair::unwrap_with_passphrase(
+            &new.wrapped_by_passphrase,
+            "correct horse",
+            &public,
+        )
+        .unwrap();
+        assert_eq!(a.public(), public);
+        let code = RecoveryKey::parse(&new.recovery_key.display()).unwrap();
+        let b =
+            UserKeyPair::unwrap_with_recovery(&new.wrapped_by_recovery, &code, &public).unwrap();
+        assert_eq!(&b.private_bytes()[..], &private[..]);
+    }
+
+    #[test]
+    fn passphrases_are_normalized() {
+        let keys = UserKeyPair::generate();
+        let wrapped = keys.wrap_with_passphrase("caf\u{e9}", KDF).unwrap();
+        assert!(
+            UserKeyPair::unwrap_with_passphrase(&wrapped, "cafe\u{301}", &keys.public()).is_ok()
+        );
+    }
+
+    #[test]
+    fn wrong_secrets_and_wrong_kinds_fail() {
+        let new = create_user_keys("pw", KDF).unwrap();
+        let public = new.keys.public();
+        assert_eq!(
+            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase, "nope", &public)
+                .unwrap_err(),
+            VaultError::BadSecret
+        );
+        let other = RecoveryKey::generate();
+        assert_eq!(
+            UserKeyPair::unwrap_with_recovery(&new.wrapped_by_recovery, &other, &public)
+                .unwrap_err(),
+            VaultError::BadSecret
+        );
+        assert_eq!(
+            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_recovery, "pw", &public)
+                .unwrap_err(),
+            VaultError::Malformed
+        );
+    }
+
+    #[test]
+    fn a_wrap_is_bound_to_its_public_keys_and_header() {
+        let new = create_user_keys("pw", KDF).unwrap();
+        let public = new.keys.public();
+        let other = UserKeyPair::generate().public();
+        assert_eq!(
+            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase, "pw", &other)
+                .unwrap_err(),
+            VaultError::BadSecret
+        );
+        // Swapping the salt or the KDF settings breaks the tag (or the bounds).
+        for i in [3usize, 15, 40, WRAP_LEN - 1] {
+            let mut t = new.wrapped_by_passphrase.clone();
+            t[i] ^= 1;
+            assert!(
+                UserKeyPair::unwrap_with_passphrase(&t, "pw", &public).is_err(),
+                "{i}"
+            );
+        }
+        let mut huge = new.wrapped_by_passphrase.clone();
+        huge[2..6].copy_from_slice(&u32::MAX.to_be_bytes());
+        assert_eq!(
+            UserKeyPair::unwrap_with_passphrase(&huge, "pw", &public).unwrap_err(),
+            VaultError::Malformed
+        );
+        assert_eq!(
+            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase[..10], "pw", &public)
+                .unwrap_err(),
+            VaultError::Malformed
+        );
+        let mut v2 = new.wrapped_by_passphrase.clone();
+        v2[0] = 2;
+        assert_eq!(
+            UserKeyPair::unwrap_with_passphrase(&v2, "pw", &public).unwrap_err(),
+            VaultError::UnsupportedVersion(2)
+        );
+    }
+
+    #[test]
+    fn new_wraps_refuse_weak_settings_and_empty_passphrases() {
+        let keys = UserKeyPair::generate();
+        let weak = KdfParams {
+            m_cost_kib: 16,
+            t_cost: 1,
+            p_cost: 1,
+        };
+        assert_eq!(
+            keys.wrap_with_passphrase("pw", weak).unwrap_err(),
+            VaultError::WeakKdf
+        );
+        assert_eq!(
+            keys.wrap_with_recovery(&RecoveryKey::generate(), weak)
+                .unwrap_err(),
+            VaultError::WeakKdf
+        );
+        assert_eq!(
+            keys.wrap_with_passphrase("", KDF).unwrap_err(),
+            VaultError::EmptyPassphrase
+        );
+    }
+
+    #[test]
+    fn rewrapping_under_a_new_passphrase_keeps_the_pair() {
+        let new = create_user_keys("old", KDF).unwrap();
+        let public = new.keys.public();
+        let opened =
+            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase, "old", &public)
+                .unwrap();
+        let rewrapped = opened.wrap_with_passphrase("new", KDF).unwrap();
+        assert!(UserKeyPair::unwrap_with_passphrase(&rewrapped, "old", &public).is_err());
+        let back = UserKeyPair::unwrap_with_passphrase(&rewrapped, "new", &public).unwrap();
+        assert_eq!(back.public(), public);
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/core-vault/Cargo.toml crates/core-vault/src/header.rs crates/core-vault/src/lib.rs crates/core-vault/src/sealed.rs crates/core-vault/src/user_keys.rs
git commit -m "$(cat <<'MSG'
feat(server): add the user key pair and sealed boxes to core-vault

UserKeyPair (X25519 + Ed25519) with self-describing passphrase and Recovery
Key wraps, X25519 sealed boxes bound to a purpose and ids, the vault-key
seal helpers, and a key-check-only header for server vaults.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 2: feat(server): add halo-sync-http with the API client and single-flight refresh

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/server-api/src/auth.rs`
- Modify: `crates/server-api/src/lib.rs`
- Modify: `crates/server/src/api/auth.rs`
- Modify: `crates/server/src/api/mod.rs`
- Modify: `crates/server/src/store/devices.rs`
- Modify: `crates/server/src/store/mod.rs`
- Modify: `crates/server/tests/api_auth.rs`
- Create: `crates/sync-http/Cargo.toml`
- Create: `crates/sync-http/src/api.rs`
- Create: `crates/sync-http/src/auth.rs`
- Create: `crates/sync-http/src/error.rs`
- Create: `crates/sync-http/src/lib.rs`
- Create: `crates/sync-http/src/transport.rs`
- Create: `crates/sync-http/src/url.rs`
- Create: `crates/sync-http/tests/auth.rs`

**Interfaces:**
- Consumes: halo_server_api wire types (SignInRequest/Response, RefreshResponse, KeyPair, PassphraseUpdate, ChangePasswordRequest, VaultList, VaultSummary, CreateVaultRequest, ChangesResponse, PushRequest/Response, InviteInfo, ApiError/ErrorCode, API_VERSION, API_VERSION_HEADER); hyper 1 (client, http1), hyper-util, http-body-util, tokio-rustls (ring), rustls-platform-verifier 0.6 (all already linked into halo-ffi). Produces (crate halo-sync-http, lib halo_sync_http): `ServerUrl::parse(&str) -> Result<ServerUrl, UrlError>` (https assumed; http only for localhost, *.local, loopback, RFC1918, 100.64/10, link-local, fc00::/7), `host()`, `port()`, `is_tls()`, `is_plain_http()`, `is_local_or_private()`, `host_header()`, `api_path(route) -> String`, `stream_url() -> String`, `Display` = normalized URL; `enum UrlError { Invalid, InsecurePublic }`; `enum ClientError { Unreachable(String), Certificate(String), UpdateRequired(ApiVersion), Api { status: u16, error: ApiError }, Protocol(String), SignedOut(Option<ErrorCode>), Persist(String) }` with `code()`, `status()`, `is_offline()`, `is_signed_out()`, `retry_after()`; `ApiClient::new(ServerUrl)`, `with_timeout(Duration)`, `url()`, async `sign_in`, `refresh`, `sign_out`, `invite`, `change_password`, `key_pair -> Option<KeyPair>`, `put_key_pair`, `update_passphrase_wrap`, `vaults`, `create_vault`, `delete_vault`, `changes(access, vault, cursor, limit)`, `push(access, vault, &PushRequest)`; `pub const REQUEST_TIMEOUT: Duration` (60 s); `trait TokenSink: Send + Sync { fn save_refresh_token(&self, token: &str) -> Result<(), String>; }`; `Session::resume(ApiClient, refresh: String, Arc<dyn TokenSink>)`, `Session::signed_in(ApiClient, &SignInResponse, Arc<dyn TokenSink>)`, `api()`, async `settings()`, `last_settings() -> Option<SessionSettings>` (added in task 6), async `is_signed_out()`, `mark_signed_out(Option<ErrorCode>)`, `access() -> Result<Zeroizing<String>, ClientError>`, `refresh_after(stale: &str)`, `call(|access| fut)` (401 unauthorized -> one refresh and retry; requires_sign_in codes -> SignedOut). After review: server gains `PATCH /api/v1/me/device` (`halo_server_api::DeviceRename { name }`; trimmed, at most 100 chars, empty becomes "Unnamed device"; 204) via `halo_server::store::rename_device(conn, id, name) -> Result<bool, StoreError>`; client `ApiClient::rename_device(access, name)`; `pub struct RefreshTiming { request_timeout (15 s), window (50 s), backoff (1 s, doubling) }` + `Default`, `Session::with_refresh_timing(RefreshTiming) -> Session`, `Session::last_settings() -> Option<SessionSettings>` (sync), `Session::refresh_outcome_unknown() -> bool` (async). The refresh and the sink save run in a spawned task holding an owned lock on the token state; a refresh whose outcome is unknown is retried with the same token only while within `window` of the first send, then the outcome is recorded as unknown and the next refresh waits `backoff`. Only an error that is Halo JSON and carries `Halo-Api` is `ClientError::Api`; anything else is `Unreachable` (502-504) or `Protocol`. The bearer header string is Zeroizing.

**Tests:** URL parsing normalizes https addresses and base paths, allows http only for local and private hosts, and refuses junk. Against the in-process TestServer: sign-in works and a wrong TOTP is invalid_credentials (401) with no secret in the error text; the first access() refreshes and the rotated token reaches the sink before the access token is returned; a failing sink withholds the new access token (Persist) and a later call saves it first, and the saved token is the one the server accepts; eight concurrent refresh_after calls with the same stale token do one refresh (sink called once, device not revoked); an access token expired by the server's clock is refreshed and the call retried; a revoked device and a device idle 31 days become SignedOut (idle_expired); password change and sign-out work and a signed-out refresh token needs sign-in. A raw fake server shows a Halo-Api major 2 reply is UpdateRequired while 1.9 is accepted, a proxy 502 and a closed port read as Unreachable, and a self-signed TLS certificate is refused as Certificate. After review: a proxy page (HTML 404 / 403, or Halo-shaped JSON without the Halo-Api header) is Protocol, never a Halo code; a device renames itself (server API test: trim, 100-char cut, empty becomes "Unnamed device", 401 without a token; client test); through a raw proxy in front of the server, a refresh reply held past the request timeout or dropped is retried with the same token inside the grace window and the single saved token is the live one; when every reply is lost, retries stop inside the window and the outcome is reported unknown with nothing saved; aborting a caller mid-refresh still completes the refresh, saves the token once, and the next caller gets it.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index ac4af2b..956e43c 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1874,6 +1874,28 @@ dependencies = [
  "zeroize",
 ]
 
+[[package]]
+name = "halo-sync-http"
+version = "0.1.0"
+dependencies = [
+ "futures-util",
+ "halo-server",
+ "halo-server-api",
+ "http-body-util",
+ "hyper",
+ "hyper-util",
+ "rcgen",
+ "rustls-platform-verifier",
+ "serde",
+ "serde_json",
+ "thiserror 2.0.21",
+ "tokio",
+ "tokio-rustls",
+ "tokio-tungstenite",
+ "uuid",
+ "zeroize",
+]
+
 [[package]]
 name = "halo-tls"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 4e64105..545bb17 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -24,6 +24,7 @@ members = [
     "crates/server-api",
     "crates/server-auth",
     "crates/server",
+    "crates/sync-http",
 ]
 
 [workspace.package]
@@ -55,6 +56,7 @@ halo-session = { path = "crates/session" }
 halo-server-api = { path = "crates/server-api" }
 halo-server-auth = { path = "crates/server-auth" }
 halo-server = { path = "crates/server" }
+halo-sync-http = { path = "crates/sync-http" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
@@ -101,6 +103,11 @@ serde_urlencoded = "0.7"
 # Already linked into halo-ffi (ironrdp, russh); random bytes come from rand 0.8.
 x25519-dalek = { version = "3", default-features = false, features = ["static_secrets", "zeroize"] }
 ed25519-dalek = { version = "3", default-features = false, features = ["zeroize"] }
+# The app's HTTP stack (as in proto-proxmox and proto-pikvm): hyper over our own rustls (ring).
+hyper = { version = "1", features = ["client", "http1"] }
+hyper-util = { version = "0.1", features = ["tokio"] }
+http-body-util = "0.1"
+rustls-platform-verifier = "0.6"
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/server-api/src/auth.rs b/crates/server-api/src/auth.rs
index 4f24fb5..817bbad 100644
--- a/crates/server-api/src/auth.rs
+++ b/crates/server-api/src/auth.rs
@@ -144,6 +144,14 @@ pub struct KeyPair {
     pub wrapped_by_recovery: Blob,
 }
 
+/// `PATCH /me/device`: renames the calling device (as shown in the web
+/// admin). Same rules as at sign-in: trimmed, at most 100 characters, empty
+/// becomes "Unnamed device".
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct DeviceRename {
+    pub name: String,
+}
+
 /// `POST /me/keypair/passphrase`: replaces `wrapped_by_passphrase` only.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 pub struct PassphraseUpdate {
@@ -245,6 +253,8 @@ mod tests {
                 .unwrap();
         assert_eq!(change.new, "newer");
         assert!(!format!("{change:?}").contains("old"));
+        let rename: DeviceRename = serde_json::from_value(json!({ "name": "Desk Mac" })).unwrap();
+        assert_eq!(rename.name, "Desk Mac");
         let invite = InviteInfo {
             username: "ada".into(),
             server: "https://halo.example".into(),
diff --git a/crates/server-api/src/lib.rs b/crates/server-api/src/lib.rs
index 54042e6..72bd6a4 100644
--- a/crates/server-api/src/lib.rs
+++ b/crates/server-api/src/lib.rs
@@ -13,8 +13,8 @@ mod vaults;
 mod version;
 
 pub use auth::{
-    ChangePasswordRequest, DeviceInfo, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest,
-    RefreshResponse, SessionSettings, SignInRequest, SignInResponse,
+    ChangePasswordRequest, DeviceInfo, DeviceRename, InviteInfo, KeyPair, PassphraseUpdate,
+    RefreshRequest, RefreshResponse, SessionSettings, SignInRequest, SignInResponse,
 };
 pub use blob::Blob;
 pub use error::{ApiError, ErrorCode};
diff --git a/crates/server/src/api/auth.rs b/crates/server/src/api/auth.rs
index 85fc171..349ec1e 100644
--- a/crates/server/src/api/auth.rs
+++ b/crates/server/src/api/auth.rs
@@ -4,8 +4,8 @@ use axum::extract::{Path, State};
 use axum::http::StatusCode;
 use axum::Json;
 use halo_server_api::{
-    ChangePasswordRequest, ErrorCode, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest,
-    RefreshResponse, SignInRequest, SignInResponse,
+    ChangePasswordRequest, DeviceRename, ErrorCode, InviteInfo, KeyPair, PassphraseUpdate,
+    RefreshRequest, RefreshResponse, SignInRequest, SignInResponse,
 };
 use halo_server_auth::{
     check_password_strength, hash_token, invite_is_usable, new_token, AuthError, SIGN_IN_BACKOFF,
@@ -248,6 +248,20 @@ pub async fn signout(State(state): State<AppState>, auth: Authed) -> Result<Stat
     Ok(StatusCode::NO_CONTENT)
 }
 
+/// `PATCH /me/device`: renames the calling device (same rules as at sign-in).
+pub async fn rename_device(
+    State(state): State<AppState>,
+    auth: Authed,
+    ApiJson(req): ApiJson<DeviceRename>,
+) -> Result<StatusCode, Failure> {
+    let name = clip(&req.name, MAX_DEVICE_NAME, "Unnamed device");
+    state
+        .db()
+        .run(move |conn| store::rename_device(conn, auth.device_id, &name))
+        .await?;
+    Ok(StatusCode::NO_CONTENT)
+}
+
 /// `GET /invite/{token}`: who the invite is for. Failed lookups count
 /// against the caller's address.
 pub async fn invite(
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index b564dac..9cade95 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -10,7 +10,7 @@ mod vaults;
 use axum::extract::{DefaultBodyLimit, State};
 use axum::http::{HeaderName, HeaderValue, StatusCode};
 use axum::response::{IntoResponse, Response};
-use axum::routing::{delete, get, post};
+use axum::routing::{delete, get, patch, post};
 use axum::Router;
 use halo_server_api::{ErrorCode, API_VERSION, MAX_BODY_BYTES};
 
@@ -26,6 +26,7 @@ fn api_routes() -> Router<AppState> {
         .route("/auth/signout", post(auth::signout))
         .route("/invite/{token}", get(auth::invite))
         .route("/me/password", post(auth::change_password))
+        .route("/me/device", patch(auth::rename_device))
         .route("/me/keypair", get(auth::get_keypair).put(auth::put_keypair))
         .route("/me/keypair/passphrase", post(auth::update_passphrase))
         .route("/stream", get(stream::stream))
diff --git a/crates/server/src/store/devices.rs b/crates/server/src/store/devices.rs
index 9e28913..fe7e943 100644
--- a/crates/server/src/store/devices.rs
+++ b/crates/server/src/store/devices.rs
@@ -76,6 +76,14 @@ pub fn create_device(
     })
 }
 
+/// Renames a device; false if it is unknown.
+pub fn rename_device(conn: &Connection, id: Uuid, name: &str) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE devices SET name = ?2 WHERE id = ?1",
+        params![id, name],
+    )? == 1)
+}
+
 pub fn get_device(conn: &Connection, id: Uuid) -> Result<Option<Device>, StoreError> {
     Ok(conn
         .query_row(
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 91b316f..58afbd4 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -22,8 +22,8 @@ pub use admin_sessions::{
 pub use devices::{
     access_token_owner, create_access_token, create_device, device_by_refresh,
     device_by_retired_refresh, get_device, list_devices, purge_expired_access_tokens, purge_stale,
-    replace_current_refresh, revoke_device, revoke_user_devices, rotate_refresh, set_passphrase_at,
-    take_refresh_grace, Device, TokenOwner, REFRESH_GRACE_SECS,
+    rename_device, replace_current_refresh, revoke_device, revoke_user_devices, rotate_refresh,
+    set_passphrase_at, take_refresh_grace, Device, TokenOwner, REFRESH_GRACE_SECS,
 };
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
diff --git a/crates/server/tests/api_auth.rs b/crates/server/tests/api_auth.rs
index 3ecbd4b..6933ab3 100644
--- a/crates/server/tests/api_auth.rs
+++ b/crates/server/tests/api_auth.rs
@@ -720,3 +720,52 @@ async fn trusted_proxies_supply_the_client_address() {
         .unwrap();
     assert_eq!(device.last_ip.as_deref(), Some("203.0.113.5"));
 }
+
+#[tokio::test]
+async fn a_device_renames_itself() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let name = |server: &TestServer, id| {
+        server
+            .state
+            .db()
+            .run_blocking(move |conn| store::get_device(conn, id))
+            .unwrap()
+            .unwrap()
+            .name
+    };
+    let resp = client()
+        .patch(server.api("/me/device"))
+        .bearer_auth(&session.access)
+        .json(&json!({ "name": "  Desk Mac  " }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
+    assert_eq!(name(&server, session.device_id), "Desk Mac");
+    let long = "x".repeat(150);
+    client()
+        .patch(server.api("/me/device"))
+        .bearer_auth(&session.access)
+        .json(&json!({ "name": long }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(name(&server, session.device_id).chars().count(), 100);
+    client()
+        .patch(server.api("/me/device"))
+        .bearer_auth(&session.access)
+        .json(&json!({ "name": "   " }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(name(&server, session.device_id), "Unnamed device");
+    let resp = client()
+        .patch(server.api("/me/device"))
+        .json(&json!({ "name": "x" }))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+}
diff --git a/crates/sync-http/Cargo.toml b/crates/sync-http/Cargo.toml
new file mode 100644
index 0000000..2ada9e9
--- /dev/null
+++ b/crates/sync-http/Cargo.toml
@@ -0,0 +1,32 @@
+[package]
+name = "halo-sync-http"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+halo-server-api.workspace = true
+tokio.workspace = true
+serde.workspace = true
+serde_json.workspace = true
+uuid.workspace = true
+thiserror.workspace = true
+zeroize.workspace = true
+hyper.workspace = true
+hyper-util.workspace = true
+http-body-util.workspace = true
+# ring only (spec 2026-11-01 §2); the system trust store judges certificates.
+tokio-rustls.workspace = true
+rustls-platform-verifier.workspace = true
+tokio-tungstenite.workspace = true
+futures-util.workspace = true
+
+[dev-dependencies]
+halo-server = { workspace = true, features = ["test-support"] }
+tokio = { workspace = true, features = ["test-util"] }
+rcgen.workspace = true
+tokio-rustls.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/sync-http/src/api.rs b/crates/sync-http/src/api.rs
new file mode 100644
index 0000000..ff2750b
--- /dev/null
+++ b/crates/sync-http/src/api.rs
@@ -0,0 +1,329 @@
+//! Typed calls to `/api/v1` (one connection per request, like the app's
+//! other HTTP clients). Every reply's `Halo-Api` header is checked: a newer
+//! major version is [`ClientError::UpdateRequired`].
+
+use std::time::Duration;
+
+use halo_server_api::{
+    ApiError, ApiVersion, ChangePasswordRequest, ChangesResponse, CreateVaultRequest, DeviceRename,
+    ErrorCode, InviteInfo, KeyPair, PassphraseUpdate, PushRequest, PushResponse, RefreshRequest,
+    RefreshResponse, SignInRequest, SignInResponse, VaultList, VaultSummary, API_VERSION,
+    API_VERSION_HEADER,
+};
+use http_body_util::{BodyExt, Full, Limited};
+use hyper::body::Bytes;
+use hyper::header::{HeaderValue, ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST};
+use hyper::{Method, Request};
+use hyper_util::rt::TokioIo;
+use serde::de::DeserializeOwned;
+use serde::Serialize;
+use uuid::Uuid;
+use zeroize::Zeroizing;
+
+use crate::transport::connect;
+use crate::{ClientError, ServerUrl};
+
+/// Default limit for one request, connect to last byte.
+pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
+/// Largest reply accepted (a full `/changes` page is far smaller).
+const MAX_REPLY: usize = 64 * 1024 * 1024;
+
+/// Aborts the connection task when the request is dropped.
+struct AbortOnDrop(tokio::task::JoinHandle<()>);
+
+impl Drop for AbortOnDrop {
+    fn drop(&mut self) {
+        self.0.abort();
+    }
+}
+
+/// A server's `/api/v1`, without any token state (see [`crate::Session`]).
+#[derive(Debug, Clone)]
+pub struct ApiClient {
+    url: ServerUrl,
+    timeout: Duration,
+}
+
+/// A raw reply: status and body, after the version check.
+struct Reply {
+    status: u16,
+    body: Bytes,
+}
+
+impl ApiClient {
+    pub fn new(url: ServerUrl) -> Self {
+        ApiClient {
+            url,
+            timeout: REQUEST_TIMEOUT,
+        }
+    }
+
+    pub fn with_timeout(mut self, timeout: Duration) -> Self {
+        self.timeout = timeout;
+        self
+    }
+
+    pub fn url(&self) -> &ServerUrl {
+        &self.url
+    }
+
+    async fn send(
+        &self,
+        method: Method,
+        route: &str,
+        bearer: Option<&str>,
+        body: Option<Vec<u8>>,
+    ) -> Result<Reply, ClientError> {
+        tokio::time::timeout(self.timeout, self.send_once(method, route, bearer, body))
+            .await
+            .map_err(|_| ClientError::Unreachable("timed out".into()))?
+    }
+
+    async fn send_once(
+        &self,
+        method: Method,
+        route: &str,
+        bearer: Option<&str>,
+        body: Option<Vec<u8>>,
+    ) -> Result<Reply, ClientError> {
+        let io = connect(&self.url, self.timeout).await?;
+        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
+            .await
+            .map_err(|e| ClientError::Unreachable(e.to_string()))?;
+        let _connection = AbortOnDrop(tokio::spawn(async move {
+            let _ = conn.await;
+        }));
+        let mut request = Request::builder()
+            .method(method)
+            .uri(self.url.api_path(route))
+            .header(HOST, self.url.host_header())
+            .header(ACCEPT, "application/json")
+            .header(CONNECTION, "close");
+        if let Some(token) = bearer {
+            let header = Zeroizing::new(format!("Bearer {token}"));
+            let mut value = HeaderValue::from_str(&header)
+                .map_err(|_| ClientError::Protocol("token isn't valid in a header".into()))?;
+            value.set_sensitive(true);
+            request = request.header(AUTHORIZATION, value);
+        }
+        if body.is_some() {
+            request = request.header(CONTENT_TYPE, "application/json");
+        }
+        let request = request
+            .body(Full::new(Bytes::from(body.unwrap_or_default())))
+            .map_err(|_| ClientError::Protocol("bad request".into()))?;
+        let reply = sender
+            .send_request(request)
+            .await
+            .map_err(|e| ClientError::Unreachable(e.to_string()))?;
+        let status = reply.status().as_u16();
+        let version = reply
+            .headers()
+            .get(API_VERSION_HEADER)
+            .and_then(|v| v.to_str().ok())
+            .and_then(|v| v.parse::<ApiVersion>().ok());
+        if let Some(server) = version {
+            if !API_VERSION.is_compatible_with(server) {
+                return Err(ClientError::UpdateRequired(server));
+            }
+        }
+        let body = Limited::new(reply.into_body(), MAX_REPLY)
+            .collect()
+            .await
+            .map_err(|_| ClientError::Unreachable("the reply was cut short".into()))?
+            .to_bytes();
+        if (200..300).contains(&status) {
+            return Ok(Reply { status, body });
+        }
+        // Only a Halo error (JSON with the Halo-Api header) speaks for the
+        // server: a proxy's own 404 or 403 must never read as "vault gone".
+        let halo_error = version
+            .is_some()
+            .then(|| serde_json::from_slice::<ApiError>(&body).ok())
+            .flatten();
+        match halo_error {
+            Some(error) => Err(ClientError::Api { status, error }),
+            None if matches!(status, 502..=504) => {
+                Err(ClientError::Unreachable(format!("HTTP {status}")))
+            }
+            None => Err(ClientError::Protocol(format!(
+                "HTTP {status} without a Halo reply (a proxy in between?)"
+            ))),
+        }
+    }
+
+    async fn json<T: DeserializeOwned>(
+        &self,
+        method: Method,
+        route: &str,
+        bearer: Option<&str>,
+        body: Option<&impl Serialize>,
+    ) -> Result<T, ClientError> {
+        let body = body
+            .map(serde_json::to_vec)
+            .transpose()
+            .map_err(|e| ClientError::Protocol(e.to_string()))?;
+        let reply = self.send(method, route, bearer, body).await?;
+        serde_json::from_slice(&reply.body)
+            .map_err(|e| ClientError::Protocol(format!("HTTP {}: {e}", reply.status)))
+    }
+
+    async fn empty(
+        &self,
+        method: Method,
+        route: &str,
+        bearer: Option<&str>,
+        body: Option<&impl Serialize>,
+    ) -> Result<(), ClientError> {
+        let body = body
+            .map(serde_json::to_vec)
+            .transpose()
+            .map_err(|e| ClientError::Protocol(e.to_string()))?;
+        self.send(method, route, bearer, body).await.map(|_| ())
+    }
+
+    /// `POST /auth/signin`.
+    pub async fn sign_in(&self, request: &SignInRequest) -> Result<SignInResponse, ClientError> {
+        self.json(Method::POST, "/auth/signin", None, Some(request))
+            .await
+    }
+
+    /// `POST /auth/refresh`. The presented token is spent on success.
+    pub async fn refresh(&self, refresh: &str) -> Result<RefreshResponse, ClientError> {
+        let body = RefreshRequest {
+            refresh: refresh.to_owned(),
+        };
+        self.json(Method::POST, "/auth/refresh", None, Some(&body))
+            .await
+    }
+
+    /// `POST /auth/signout`: revokes the calling device.
+    pub async fn sign_out(&self, access: &str) -> Result<(), ClientError> {
+        self.empty(Method::POST, "/auth/signout", Some(access), None::<&()>)
+            .await
+    }
+
+    /// `GET /invite/{token}`.
+    pub async fn invite(&self, token: &str) -> Result<InviteInfo, ClientError> {
+        if !token
+            .chars()
+            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
+        {
+            return Err(ClientError::Protocol("not an invite token".into()));
+        }
+        self.json(Method::GET, &format!("/invite/{token}"), None, None::<&()>)
+            .await
+    }
+
+    /// `POST /me/password`.
+    pub async fn change_password(
+        &self,
+        access: &str,
+        request: &ChangePasswordRequest,
+    ) -> Result<(), ClientError> {
+        self.empty(Method::POST, "/me/password", Some(access), Some(request))
+            .await
+    }
+
+    /// `PATCH /me/device`: renames this device.
+    pub async fn rename_device(&self, access: &str, name: &str) -> Result<(), ClientError> {
+        let body = DeviceRename {
+            name: name.to_owned(),
+        };
+        self.empty(Method::PATCH, "/me/device", Some(access), Some(&body))
+            .await
+    }
+
+    /// `GET /me/keypair`; `None` when the user has none yet.
+    pub async fn key_pair(&self, access: &str) -> Result<Option<KeyPair>, ClientError> {
+        match self
+            .json(Method::GET, "/me/keypair", Some(access), None::<&()>)
+            .await
+        {
+            Ok(pair) => Ok(Some(pair)),
+            Err(e) if e.code() == Some(ErrorCode::NotFound) => Ok(None),
+            Err(e) => Err(e),
+        }
+    }
+
+    /// `PUT /me/keypair`: 409 (`Conflict`) when another device set one up first.
+    pub async fn put_key_pair(&self, access: &str, pair: &KeyPair) -> Result<(), ClientError> {
+        self.empty(Method::PUT, "/me/keypair", Some(access), Some(pair))
+            .await
+    }
+
+    /// `POST /me/keypair/passphrase`.
+    pub async fn update_passphrase_wrap(
+        &self,
+        access: &str,
+        update: &PassphraseUpdate,
+    ) -> Result<(), ClientError> {
+        self.empty(
+            Method::POST,
+            "/me/keypair/passphrase",
+            Some(access),
+            Some(update),
+        )
+        .await
+    }
+
+    /// `GET /vaults`.
+    pub async fn vaults(&self, access: &str) -> Result<VaultList, ClientError> {
+        self.json(Method::GET, "/vaults", Some(access), None::<&()>)
+            .await
+    }
+
+    /// `POST /vaults`.
+    pub async fn create_vault(
+        &self,
+        access: &str,
+        request: &CreateVaultRequest,
+    ) -> Result<VaultSummary, ClientError> {
+        self.json(Method::POST, "/vaults", Some(access), Some(request))
+            .await
+    }
+
+    /// `DELETE /vaults/{v}`.
+    pub async fn delete_vault(&self, access: &str, vault: Uuid) -> Result<(), ClientError> {
+        self.empty(
+            Method::DELETE,
+            &format!("/vaults/{vault}"),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
+    /// `GET /vaults/{v}/changes?cursor=&limit=`.
+    pub async fn changes(
+        &self,
+        access: &str,
+        vault: Uuid,
+        cursor: u64,
+        limit: u32,
+    ) -> Result<ChangesResponse, ClientError> {
+        self.json(
+            Method::GET,
+            &format!("/vaults/{vault}/changes?cursor={cursor}&limit={limit}"),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
+    /// `POST /vaults/{v}/records`.
+    pub async fn push(
+        &self,
+        access: &str,
+        vault: Uuid,
+        request: &PushRequest,
+    ) -> Result<PushResponse, ClientError> {
+        self.json(
+            Method::POST,
+            &format!("/vaults/{vault}/records"),
+            Some(access),
+            Some(request),
+        )
+        .await
+    }
+}
diff --git a/crates/sync-http/src/auth.rs b/crates/sync-http/src/auth.rs
new file mode 100644
index 0000000..131ad1e
--- /dev/null
+++ b/crates/sync-http/src/auth.rs
@@ -0,0 +1,304 @@
+//! One server's tokens: the access token in memory, the refresh token
+//! rotated through a single-flight refresh.
+//!
+//! The server rotates the refresh token on every refresh and treats reuse of
+//! a spent one as theft (it revokes the device), except that the token just
+//! rotated away is accepted again once within 60 seconds. So:
+//!
+//! - refreshes are serialized, one at a time per server;
+//! - the new refresh token goes to the [`TokenSink`] (the app's Keychain)
+//!   *before* the new access token is used; a save that fails keeps both in
+//!   memory, unused, and is retried before the next use;
+//! - the request and the save run in a spawned task that owns the token
+//!   state, so a caller that is cancelled mid-refresh (a vault worker being
+//!   stopped) can't lose a rotated token;
+//! - a refresh whose outcome is unknown (timeout, dropped connection) is
+//!   retried with the same token, with backoff, only while the server's grace
+//!   window can still accept it ([`RefreshTiming`]).
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use halo_server_api::{ErrorCode, SessionSettings, SignInResponse};
+use tokio::sync::{Mutex, OwnedMutexGuard};
+use tokio::time::Instant;
+use zeroize::Zeroizing;
+
+use crate::{ApiClient, ClientError};
+
+/// Where the rotated refresh token is persisted. Called on the sync runtime,
+/// never with a lock the app could need; must return only after the token
+/// is durably stored.
+pub trait TokenSink: Send + Sync {
+    fn save_refresh_token(&self, token: &str) -> Result<(), String>;
+}
+
+/// An access token is renewed this long before its lifetime ends.
+const EARLY: Duration = Duration::from_secs(60);
+
+/// How refreshes are timed. [`RefreshTiming::default`] fits the server's 60 s
+/// grace for the previous token; tests shorten it.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct RefreshTiming {
+    /// One `/auth/refresh` request, connect to last byte.
+    pub request_timeout: Duration,
+    /// Every retry of one refresh is sent within this long of the first send.
+    pub window: Duration,
+    /// The first retry delay; doubles after each unknown outcome.
+    pub backoff: Duration,
+}
+
+impl Default for RefreshTiming {
+    fn default() -> Self {
+        RefreshTiming {
+            request_timeout: Duration::from_secs(15),
+            window: Duration::from_secs(50),
+            backoff: Duration::from_secs(1),
+        }
+    }
+}
+
+struct Tokens {
+    refresh: Zeroizing<String>,
+    /// The refresh token still has to reach the sink; the access token that
+    /// came with it waits here until it has.
+    unsaved: Option<(Zeroizing<String>, Instant)>,
+    access: Option<(Zeroizing<String>, Instant)>,
+    settings: Option<SessionSettings>,
+    signed_out: Option<Option<ErrorCode>>,
+    /// The last refresh gave up without knowing whether the server rotated
+    /// (and when): the next one waits a backoff before presenting the token.
+    outcome_unknown_at: Option<Instant>,
+}
+
+/// One device's session with one server.
+pub struct Session {
+    api: ApiClient,
+    sink: Arc<dyn TokenSink>,
+    tokens: Arc<Mutex<Tokens>>,
+    timing: RefreshTiming,
+    /// A copy of the latest settings, readable without waiting for a refresh.
+    last_settings: Arc<std::sync::Mutex<Option<SessionSettings>>>,
+}
+
+fn lifetime(settings: &SessionSettings) -> Duration {
+    let ttl = Duration::from_secs(settings.access_ttl_secs.max(1));
+    if ttl > EARLY * 2 {
+        ttl - EARLY
+    } else {
+        ttl / 2
+    }
+}
+
+fn save_pending(sink: &dyn TokenSink, t: &mut Tokens) -> Result<(), ClientError> {
+    if t.unsaved.is_some() {
+        sink.save_refresh_token(&t.refresh)
+            .map_err(ClientError::Persist)?;
+        t.access = t.unsaved.take();
+    }
+    Ok(())
+}
+
+/// The refresh itself, run in its own task while holding the token state.
+/// `stale`: the access token a caller saw refused (skip the refresh if it was
+/// already replaced).
+async fn refresh_task(
+    api: ApiClient,
+    sink: Arc<dyn TokenSink>,
+    timing: RefreshTiming,
+    last_settings: Arc<std::sync::Mutex<Option<SessionSettings>>>,
+    mut t: OwnedMutexGuard<Tokens>,
+    stale: Option<String>,
+) -> Result<Zeroizing<String>, ClientError> {
+    if let Some(reason) = t.signed_out {
+        return Err(ClientError::SignedOut(reason));
+    }
+    save_pending(sink.as_ref(), &mut t)?;
+    if let Some((access, until)) = &t.access {
+        let replaced = stale.as_deref().is_some_and(|s| s != access.as_str());
+        if replaced || (stale.is_none() && Instant::now() < *until) {
+            return Ok(access.clone());
+        }
+    }
+    if let Some(at) = t.outcome_unknown_at {
+        // Don't hammer a server whose answer we never saw.
+        tokio::time::sleep_until(at + timing.backoff).await;
+    }
+    let api = api.with_timeout(timing.request_timeout);
+    let first_send = Instant::now();
+    let mut delay = timing.backoff;
+    let reply = loop {
+        match api.refresh(&t.refresh).await {
+            Ok(reply) => break reply,
+            Err(e) if e.is_offline() => {
+                // The server may have rotated: the same token is accepted
+                // again only within the grace window.
+                t.outcome_unknown_at = Some(Instant::now());
+                if Instant::now() + delay >= first_send + timing.window {
+                    return Err(e);
+                }
+                tokio::time::sleep(delay).await;
+                delay *= 2;
+            }
+            Err(e) if e.code().is_some_and(ErrorCode::requires_sign_in) => {
+                t.access = None;
+                t.signed_out = Some(e.code());
+                return Err(ClientError::SignedOut(e.code()));
+            }
+            Err(e) => return Err(e),
+        }
+    };
+    t.outcome_unknown_at = None;
+    t.refresh = Zeroizing::new(reply.refresh.clone());
+    t.access = None;
+    t.settings = Some(reply.settings);
+    *last_settings.lock().unwrap_or_else(|e| e.into_inner()) = Some(reply.settings);
+    let access = Zeroizing::new(reply.access.clone());
+    // Persist before use: until the sink has it, the new access token stays unused.
+    t.unsaved = Some((access.clone(), Instant::now() + lifetime(&reply.settings)));
+    save_pending(sink.as_ref(), &mut t)?;
+    Ok(access)
+}
+
+impl Session {
+    fn new(
+        api: ApiClient,
+        sink: Arc<dyn TokenSink>,
+        tokens: Tokens,
+        settings: Option<SessionSettings>,
+    ) -> Self {
+        Session {
+            api,
+            sink,
+            tokens: Arc::new(Mutex::new(tokens)),
+            timing: RefreshTiming::default(),
+            last_settings: Arc::new(std::sync::Mutex::new(settings)),
+        }
+    }
+
+    /// A session from a stored refresh token (app launch). The first call refreshes.
+    pub fn resume(api: ApiClient, refresh: String, sink: Arc<dyn TokenSink>) -> Self {
+        let tokens = Tokens {
+            refresh: Zeroizing::new(refresh),
+            unsaved: None,
+            access: None,
+            settings: None,
+            signed_out: None,
+            outcome_unknown_at: None,
+        };
+        Session::new(api, sink, tokens, None)
+    }
+
+    /// A session right after sign-in. The caller has already stored
+    /// `signed_in.refresh` (it gets it from the response).
+    pub fn signed_in(api: ApiClient, signed_in: &SignInResponse, sink: Arc<dyn TokenSink>) -> Self {
+        let tokens = Tokens {
+            refresh: Zeroizing::new(signed_in.refresh.clone()),
+            unsaved: None,
+            access: Some((
+                Zeroizing::new(signed_in.access.clone()),
+                Instant::now() + lifetime(&signed_in.settings),
+            )),
+            settings: Some(signed_in.settings),
+            signed_out: None,
+            outcome_unknown_at: None,
+        };
+        Session::new(api, sink, tokens, Some(signed_in.settings))
+    }
+
+    /// Replaces the refresh timing (tests).
+    pub fn with_refresh_timing(mut self, timing: RefreshTiming) -> Self {
+        self.timing = timing;
+        self
+    }
+
+    pub fn api(&self) -> &ApiClient {
+        &self.api
+    }
+
+    /// The session policy from the last token response.
+    pub async fn settings(&self) -> Option<SessionSettings> {
+        self.tokens.lock().await.settings
+    }
+
+    /// [`Self::settings`] without waiting for a refresh in progress.
+    pub fn last_settings(&self) -> Option<SessionSettings> {
+        *self.last_settings.lock().unwrap_or_else(|e| e.into_inner())
+    }
+
+    pub async fn is_signed_out(&self) -> bool {
+        self.tokens.lock().await.signed_out.is_some()
+    }
+
+    /// True while the last refresh gave up without an answer: the server may
+    /// already have rotated the token this device holds.
+    pub async fn refresh_outcome_unknown(&self) -> bool {
+        self.tokens.lock().await.outcome_unknown_at.is_some()
+    }
+
+    /// Forgets the tokens: every later call fails with `SignedOut`.
+    pub async fn mark_signed_out(&self, reason: Option<ErrorCode>) {
+        let mut t = self.tokens.lock().await;
+        t.access = None;
+        t.signed_out.get_or_insert(reason);
+    }
+
+    async fn refresh(&self, stale: Option<String>) -> Result<Zeroizing<String>, ClientError> {
+        let guard = self.tokens.clone().lock_owned().await;
+        let task = tokio::spawn(refresh_task(
+            self.api.clone(),
+            self.sink.clone(),
+            self.timing,
+            self.last_settings.clone(),
+            guard,
+            stale,
+        ));
+        task.await
+            .map_err(|_| ClientError::Protocol("the token refresh stopped unexpectedly".into()))?
+    }
+
+    /// A current access token, refreshing first when there is none or it is
+    /// about to expire.
+    pub async fn access(&self) -> Result<Zeroizing<String>, ClientError> {
+        {
+            let mut t = self.tokens.lock().await;
+            if let Some(reason) = t.signed_out {
+                return Err(ClientError::SignedOut(reason));
+            }
+            save_pending(self.sink.as_ref(), &mut t)?;
+            if let Some((access, until)) = &t.access {
+                if Instant::now() < *until {
+                    return Ok(access.clone());
+                }
+            }
+        }
+        self.refresh(None).await
+    }
+
+    /// Refreshes because `stale` was refused (401). If another caller already
+    /// replaced it, that token is returned without a second refresh.
+    pub async fn refresh_after(&self, stale: &str) -> Result<Zeroizing<String>, ClientError> {
+        self.refresh(Some(stale.to_owned())).await
+    }
+
+    /// Runs `call` with an access token; on `unauthorized` refreshes once and
+    /// retries. A refused refresh is `SignedOut`.
+    pub async fn call<T, F, Fut>(&self, call: F) -> Result<T, ClientError>
+    where
+        F: Fn(Zeroizing<String>) -> Fut,
+        Fut: std::future::Future<Output = Result<T, ClientError>>,
+    {
+        let access = self.access().await?;
+        match call(access.clone()).await {
+            Err(e) if e.code() == Some(ErrorCode::Unauthorized) => {
+                let fresh = self.refresh_after(&access).await?;
+                call(fresh).await
+            }
+            Err(e) if e.code().is_some_and(ErrorCode::requires_sign_in) => {
+                self.mark_signed_out(e.code()).await;
+                Err(ClientError::SignedOut(e.code()))
+            }
+            other => other,
+        }
+    }
+}
diff --git a/crates/sync-http/src/error.rs b/crates/sync-http/src/error.rs
new file mode 100644
index 0000000..e343c32
--- /dev/null
+++ b/crates/sync-http/src/error.rs
@@ -0,0 +1,64 @@
+use halo_server_api::{ApiError, ApiVersion, ErrorCode};
+
+/// Why a call to the server failed. Messages never contain tokens,
+/// passwords or key material.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum ClientError {
+    /// DNS, TCP, timeouts, a dropped connection, or a proxy saying the
+    /// server is down (502/503/504 without a Halo error body).
+    #[error("can't reach the server ({0})")]
+    Unreachable(String),
+    /// The TLS certificate isn't trusted by this device.
+    #[error("the server's certificate isn't trusted: {0}")]
+    Certificate(String),
+    /// The server speaks a newer major API version: sync pauses.
+    #[error("the server needs a newer version of Halo (API {0})")]
+    UpdateRequired(ApiVersion),
+    /// The server answered with a Halo error.
+    #[error("{}", .error.message)]
+    Api { status: u16, error: ApiError },
+    /// A reply that isn't what the API describes.
+    #[error("unexpected reply from the server: {0}")]
+    Protocol(String),
+    /// The device must sign in again (refresh refused, or signed out here).
+    #[error("signed out of the server")]
+    SignedOut(Option<ErrorCode>),
+    /// A rotated refresh token couldn't be saved; it is kept in memory and
+    /// saving is retried before the next use.
+    #[error("couldn't save the server sign-in: {0}")]
+    Persist(String),
+}
+
+impl ClientError {
+    /// The Halo error code, for [`ClientError::Api`].
+    pub fn code(&self) -> Option<ErrorCode> {
+        match self {
+            ClientError::Api { error, .. } => Some(error.code),
+            _ => None,
+        }
+    }
+
+    pub fn status(&self) -> Option<u16> {
+        match self {
+            ClientError::Api { status, .. } => Some(*status),
+            _ => None,
+        }
+    }
+
+    /// The server can't be reached right now (worth retrying later).
+    pub fn is_offline(&self) -> bool {
+        matches!(self, ClientError::Unreachable(_))
+    }
+
+    pub fn is_signed_out(&self) -> bool {
+        matches!(self, ClientError::SignedOut(_))
+    }
+
+    /// `retry_after` from a throttled or locked-out reply.
+    pub fn retry_after(&self) -> Option<u64> {
+        match self {
+            ClientError::Api { error, .. } => error.retry_after,
+            _ => None,
+        }
+    }
+}
diff --git a/crates/sync-http/src/lib.rs b/crates/sync-http/src/lib.rs
new file mode 100644
index 0000000..2f6a8d1
--- /dev/null
+++ b/crates/sync-http/src/lib.rs
@@ -0,0 +1,16 @@
+//! The app's client for a Halo server (spec 2026-11-08 §2.1, §5.2): typed
+//! calls to `/api/v1`, one session per server with single-flight token
+//! refresh, and the sync loops that drive the existing sync engine for
+//! server vaults. Linked into `halo-ffi`; no Swift networking is involved.
+#![forbid(unsafe_code)]
+
+mod api;
+mod auth;
+mod error;
+mod transport;
+mod url;
+
+pub use api::{ApiClient, REQUEST_TIMEOUT};
+pub use auth::{RefreshTiming, Session, TokenSink};
+pub use error::ClientError;
+pub use url::{ServerUrl, UrlError};
diff --git a/crates/sync-http/src/transport.rs b/crates/sync-http/src/transport.rs
new file mode 100644
index 0000000..f32d0a7
--- /dev/null
+++ b/crates/sync-http/src/transport.rs
@@ -0,0 +1,65 @@
+//! TCP and TLS connections to a Halo server. TLS is rustls with ring, judged
+//! by the system's trust store (rustls-platform-verifier), so a server with a
+//! Let's Encrypt or a privately trusted certificate works and anything else
+//! is refused: unlike the remote-desktop clients there is no "trust anyway".
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use tokio::io::{AsyncRead, AsyncWrite};
+use tokio::net::TcpStream;
+use tokio_rustls::rustls::crypto::ring;
+use tokio_rustls::rustls::pki_types::ServerName;
+use tokio_rustls::rustls::ClientConfig;
+use tokio_rustls::TlsConnector;
+
+use crate::{ClientError, ServerUrl};
+
+/// A connected byte stream, plain or TLS.
+pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
+impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
+
+pub type BoxIo = Box<dyn Io>;
+
+fn tls_config(alpn: &[&[u8]]) -> Result<ClientConfig, ClientError> {
+    let provider = Arc::new(ring::default_provider());
+    let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
+        .map_err(|e| ClientError::Certificate(e.to_string()))?;
+    let mut config = ClientConfig::builder_with_provider(provider)
+        .with_safe_default_protocol_versions()
+        .map_err(|e| ClientError::Certificate(e.to_string()))?
+        .dangerous()
+        .with_custom_certificate_verifier(Arc::new(verifier))
+        .with_no_client_auth();
+    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
+    config.key_log = Arc::new(tokio_rustls::rustls::NoKeyLog);
+    Ok(config)
+}
+
+/// Opens a connection to the server within `timeout`, with TLS for `https`.
+/// `alpn` is offered on TLS (`http/1.1` for both requests and the stream).
+pub(crate) async fn connect(url: &ServerUrl, timeout: Duration) -> Result<BoxIo, ClientError> {
+    tokio::time::timeout(timeout, connect_inner(url))
+        .await
+        .map_err(|_| ClientError::Unreachable("timed out".into()))?
+}
+
+async fn connect_inner(url: &ServerUrl) -> Result<BoxIo, ClientError> {
+    let tcp = TcpStream::connect((url.host(), url.port()))
+        .await
+        .map_err(|e| ClientError::Unreachable(format!("{:?}", e.kind())))?;
+    let _ = tcp.set_nodelay(true);
+    if !url.is_tls() {
+        return Ok(Box::new(tcp));
+    }
+    let name = ServerName::try_from(url.host().to_owned())
+        .map_err(|_| ClientError::Unreachable("invalid host name".into()))?;
+    let tls = TlsConnector::from(Arc::new(tls_config(&[b"http/1.1"])?))
+        .connect(name, tcp)
+        .await
+        .map_err(|e| match e.kind() {
+            std::io::ErrorKind::InvalidData => ClientError::Certificate(e.to_string()),
+            kind => ClientError::Unreachable(format!("{kind:?}")),
+        })?;
+    Ok(Box::new(tls))
+}
diff --git a/crates/sync-http/src/url.rs b/crates/sync-http/src/url.rs
new file mode 100644
index 0000000..5d06608
--- /dev/null
+++ b/crates/sync-http/src/url.rs
@@ -0,0 +1,274 @@
+//! Server addresses as the user types them (spec 2026-11-08 §5.1).
+
+use std::fmt;
+use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
+
+/// Why an address was refused.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum UrlError {
+    #[error("Enter the server's address, like https://halo.example.com.")]
+    Invalid,
+    #[error("Use https:// for this server. Plain http:// is only allowed on this computer or a private network.")]
+    InsecurePublic,
+}
+
+/// A parsed server URL: `http(s)://host[:port][/base]`, no query or fragment.
+#[derive(Debug, Clone, PartialEq, Eq, Hash)]
+pub struct ServerUrl {
+    tls: bool,
+    /// Without brackets for IPv6.
+    host: String,
+    port: u16,
+    /// Without a trailing slash; empty or starting with `/`.
+    base: String,
+}
+
+impl ServerUrl {
+    /// Parses and normalizes an address. A missing scheme means `https://`.
+    /// `http://` is refused unless the host is local or private (where the
+    /// app warns instead, see [`Self::is_plain_http`]).
+    pub fn parse(input: &str) -> Result<ServerUrl, UrlError> {
+        let input = input.trim();
+        let (tls, rest) = if let Some(rest) = strip_prefix_ci(input, "https://") {
+            (true, rest)
+        } else if let Some(rest) = strip_prefix_ci(input, "http://") {
+            (false, rest)
+        } else if input.contains("://") {
+            return Err(UrlError::Invalid);
+        } else {
+            (true, input)
+        };
+        if rest.contains(['?', '#', '@', ' ', '\\']) {
+            return Err(UrlError::Invalid);
+        }
+        let (authority, path) = match rest.find('/') {
+            Some(i) => (&rest[..i], &rest[i..]),
+            None => (rest, ""),
+        };
+        let (host, port) = split_host_port(authority)?;
+        let port = port.unwrap_or(if tls { 443 } else { 80 });
+        let host = host.to_ascii_lowercase();
+        if host.is_empty()
+            || !host
+                .chars()
+                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'))
+        {
+            return Err(UrlError::Invalid);
+        }
+        let base = path.trim_end_matches('/').to_owned();
+        if base.contains("//") {
+            return Err(UrlError::Invalid);
+        }
+        let url = ServerUrl {
+            tls,
+            host,
+            port,
+            base,
+        };
+        if !tls && !url.is_local_or_private() {
+            return Err(UrlError::InsecurePublic);
+        }
+        Ok(url)
+    }
+
+    pub fn host(&self) -> &str {
+        &self.host
+    }
+
+    pub fn port(&self) -> u16 {
+        self.port
+    }
+
+    pub fn is_tls(&self) -> bool {
+        self.tls
+    }
+
+    /// `http://` (allowed only for local and private hosts): show a warning.
+    pub fn is_plain_http(&self) -> bool {
+        !self.tls
+    }
+
+    /// `localhost`, `*.local`, loopback, private, link-local or unique-local addresses.
+    pub fn is_local_or_private(&self) -> bool {
+        if self.host == "localhost"
+            || self.host.ends_with(".localhost")
+            || self.host.ends_with(".local")
+        {
+            return true;
+        }
+        match self.host.parse::<IpAddr>() {
+            Ok(IpAddr::V4(ip)) => is_private_v4(ip),
+            Ok(IpAddr::V6(ip)) => is_private_v6(ip),
+            Err(_) => false,
+        }
+    }
+
+    /// `host[:port]` for the `Host` header (port only when not the default).
+    pub fn host_header(&self) -> String {
+        let host = self.bracketed_host();
+        let default = if self.tls { 443 } else { 80 };
+        if self.port == default {
+            host
+        } else {
+            format!("{host}:{}", self.port)
+        }
+    }
+
+    fn bracketed_host(&self) -> String {
+        if self.host.contains(':') {
+            format!("[{}]", self.host)
+        } else {
+            self.host.clone()
+        }
+    }
+
+    /// The request path for an API route: `<base>/api/v1<route>`.
+    pub fn api_path(&self, route: &str) -> String {
+        format!("{}/api/v1{route}", self.base)
+    }
+
+    /// `ws(s)://host[:port]<base>/api/v1/stream`.
+    pub fn stream_url(&self) -> String {
+        let scheme = if self.tls { "wss" } else { "ws" };
+        format!(
+            "{scheme}://{}{}",
+            self.host_header(),
+            self.api_path("/stream")
+        )
+    }
+}
+
+/// The normalized form, e.g. `https://halo.example.com` or `http://10.0.0.2:8080/halo`.
+impl fmt::Display for ServerUrl {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        let scheme = if self.tls { "https" } else { "http" };
+        write!(f, "{scheme}://{}{}", self.host_header(), self.base)
+    }
+}
+
+fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
+    (s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix))
+        .then(|| &s[prefix.len()..])
+}
+
+fn split_host_port(authority: &str) -> Result<(&str, Option<u16>), UrlError> {
+    let parse_port = |p: &str| {
+        p.parse::<u16>()
+            .ok()
+            .filter(|p| *p != 0)
+            .ok_or(UrlError::Invalid)
+    };
+    if let Some(rest) = authority.strip_prefix('[') {
+        let (host, after) = rest.split_once(']').ok_or(UrlError::Invalid)?;
+        if host.parse::<Ipv6Addr>().is_err() {
+            return Err(UrlError::Invalid);
+        }
+        return match after {
+            "" => Ok((host, None)),
+            p => Ok((
+                host,
+                Some(parse_port(p.strip_prefix(':').ok_or(UrlError::Invalid)?)?),
+            )),
+        };
+    }
+    match authority.rsplit_once(':') {
+        Some((host, port)) if !host.contains(':') => Ok((host, Some(parse_port(port)?))),
+        Some(_) => Err(UrlError::Invalid),
+        None => Ok((authority, None)),
+    }
+}
+
+fn is_private_v4(ip: Ipv4Addr) -> bool {
+    ip.is_loopback() || ip.is_private() || ip.is_link_local() || {
+        // 100.64.0.0/10 (carrier-grade NAT, also Tailscale).
+        let [a, b, ..] = ip.octets();
+        a == 100 && (64..128).contains(&b)
+    }
+}
+
+fn is_private_v6(ip: Ipv6Addr) -> bool {
+    let first = ip.segments()[0];
+    ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn https_addresses_normalize() {
+        let url = ServerUrl::parse(" HTTPS://Halo.Example.com/ ").unwrap();
+        assert_eq!(url.to_string(), "https://halo.example.com");
+        assert_eq!(url.port(), 443);
+        assert_eq!(url.api_path("/auth/signin"), "/api/v1/auth/signin");
+        assert_eq!(url.stream_url(), "wss://halo.example.com/api/v1/stream");
+        assert_eq!(
+            ServerUrl::parse("halo.example.com:8443/sub/")
+                .unwrap()
+                .to_string(),
+            "https://halo.example.com:8443/sub"
+        );
+        assert_eq!(
+            ServerUrl::parse("https://halo.example.com:8443/sub")
+                .unwrap()
+                .api_path("/vaults"),
+            "/sub/api/v1/vaults"
+        );
+    }
+
+    #[test]
+    fn plain_http_is_only_for_local_and_private_hosts() {
+        for ok in [
+            "http://localhost:8080",
+            "http://127.0.0.1:9000",
+            "http://10.1.2.3",
+            "http://192.168.1.20:8080",
+            "http://172.20.0.5",
+            "http://100.100.1.1",
+            "http://nas.local",
+            "http://[::1]:8080",
+            "http://[fd00::5]",
+        ] {
+            let url = ServerUrl::parse(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
+            assert!(url.is_plain_http(), "{ok}");
+        }
+        for bad in [
+            "http://halo.example.com",
+            "http://8.8.8.8",
+            "http://[2001:db8::1]",
+        ] {
+            assert_eq!(
+                ServerUrl::parse(bad).unwrap_err(),
+                UrlError::InsecurePublic,
+                "{bad}"
+            );
+        }
+        assert_eq!(
+            ServerUrl::parse("http://[::1]:8080").unwrap().stream_url(),
+            "ws://[::1]:8080/api/v1/stream"
+        );
+    }
+
+    #[test]
+    fn junk_is_refused() {
+        for bad in [
+            "",
+            "ftp://x",
+            "https://",
+            "https://a b",
+            "https://user@host",
+            "https://host?x=1",
+            "https://host:0",
+            "https://host:99999",
+            "https://[nothex]",
+            "https://a::b",
+            "https://host//x",
+        ] {
+            assert_eq!(
+                ServerUrl::parse(bad).unwrap_err(),
+                UrlError::Invalid,
+                "{bad:?}"
+            );
+        }
+    }
+}
diff --git a/crates/sync-http/tests/auth.rs b/crates/sync-http/tests/auth.rs
new file mode 100644
index 0000000..24d374a
--- /dev/null
+++ b/crates/sync-http/tests/auth.rs
@@ -0,0 +1,475 @@
+//! The API client and session against an in-process server.
+
+use std::sync::{Arc, Mutex};
+use std::time::Duration;
+
+use halo_server::testing::{TestServer, TestUser};
+use halo_server_api::{
+    ChangePasswordRequest, DeviceInfo, ErrorCode, SignInRequest, SignInResponse,
+};
+use halo_sync_http::{ApiClient, ClientError, RefreshTiming, ServerUrl, Session, TokenSink};
+
+#[derive(Default)]
+struct Sink {
+    saved: Mutex<Vec<String>>,
+    fail: Mutex<bool>,
+}
+
+impl TokenSink for Sink {
+    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
+        if *self.fail.lock().unwrap() {
+            return Err("disk full".into());
+        }
+        self.saved.lock().unwrap().push(token.to_owned());
+        Ok(())
+    }
+}
+
+fn client(server: &TestServer) -> ApiClient {
+    ApiClient::new(ServerUrl::parse(&server.url()).unwrap())
+}
+
+async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
+    client(server)
+        .sign_in(&SignInRequest {
+            username: user.username.clone(),
+            password: user.password.clone(),
+            totp: server.totp(user),
+            device: DeviceInfo {
+                name: "Test Mac".into(),
+                platform: "macOS".into(),
+            },
+        })
+        .await
+        .unwrap()
+}
+
+#[tokio::test]
+async fn sign_in_and_wrong_codes() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    assert_eq!(resp.user_id, ada.id);
+    assert!(!resp.has_keypair);
+    let wrong = client(&server)
+        .sign_in(&SignInRequest {
+            username: "ada".into(),
+            password: "password-1".into(),
+            totp: "000000".into(),
+            device: DeviceInfo {
+                name: "x".into(),
+                platform: "y".into(),
+            },
+        })
+        .await
+        .unwrap_err();
+    assert_eq!(wrong.code(), Some(ErrorCode::InvalidCredentials));
+    assert_eq!(wrong.status(), Some(401));
+    // Nothing secret in the error text.
+    assert!(!wrong.to_string().contains("password-1"));
+}
+
+#[tokio::test]
+async fn refresh_persists_the_rotated_token_before_using_it() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let sink = Arc::new(Sink::default());
+    let session = Session::resume(client(&server), resp.refresh.clone(), sink.clone());
+    let access = session.access().await.unwrap();
+    let saved = sink.saved.lock().unwrap().clone();
+    assert_eq!(saved.len(), 1);
+    assert_ne!(saved[0], resp.refresh);
+    assert_ne!(access.as_str(), resp.access);
+    // The cached token is reused while it is fresh.
+    assert_eq!(session.access().await.unwrap(), access);
+    // A save that fails withholds the new access token, then retries.
+    let refused = session.refresh_after(&access);
+    *sink.fail.lock().unwrap() = true;
+    let err = refused.await.unwrap_err();
+    assert!(matches!(err, ClientError::Persist(_)));
+    assert!(matches!(
+        session.access().await.unwrap_err(),
+        ClientError::Persist(_)
+    ));
+    *sink.fail.lock().unwrap() = false;
+    let next = session.access().await.unwrap();
+    let saved = sink.saved.lock().unwrap().clone();
+    assert_eq!(saved.len(), 2);
+    // The token saved last is the one the server now expects.
+    let list = client(&server).vaults(&next).await.unwrap();
+    assert!(list.vaults.is_empty());
+    let again = Session::resume(client(&server), saved[1].clone(), Arc::new(Sink::default()));
+    assert!(again.access().await.is_ok());
+}
+
+#[tokio::test]
+async fn concurrent_refreshes_are_single_flight() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let sink = Arc::new(Sink::default());
+    let session = Arc::new(Session::signed_in(client(&server), &resp, sink.clone()));
+    let stale = resp.access.clone();
+    let tasks: Vec<_> = (0..8)
+        .map(|_| {
+            let (s, stale) = (session.clone(), stale.clone());
+            tokio::spawn(async move { s.refresh_after(&stale).await.unwrap() })
+        })
+        .collect();
+    let mut tokens = Vec::new();
+    for t in tasks {
+        tokens.push(t.await.unwrap());
+    }
+    assert!(tokens.windows(2).all(|w| w[0] == w[1]));
+    assert_eq!(sink.saved.lock().unwrap().len(), 1);
+    // Still signed in: no spent token was presented.
+    assert!(client(&server).vaults(&tokens[0]).await.is_ok());
+}
+
+#[tokio::test]
+async fn an_expired_access_token_is_refreshed_and_retried() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let sink = Arc::new(Sink::default());
+    let session = Session::signed_in(client(&server), &resp, sink.clone());
+    // The server's clock passes the access lifetime; ours doesn't.
+    server.clock.advance(2 * 3600);
+    let list = session
+        .call(|access| {
+            let api = client(&server);
+            async move { api.vaults(&access).await }
+        })
+        .await
+        .unwrap();
+    assert!(list.vaults.is_empty());
+    assert_eq!(sink.saved.lock().unwrap().len(), 1);
+}
+
+#[tokio::test]
+async fn a_revoked_device_is_signed_out() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let session = Session::signed_in(client(&server), &resp, Arc::new(Sink::default()));
+    halo_server::admin::revoke_device(&server.state, resp.device_id)
+        .await
+        .unwrap();
+    let err = session
+        .call(|access| {
+            let api = client(&server);
+            async move { api.vaults(&access).await }
+        })
+        .await
+        .unwrap_err();
+    assert!(err.is_signed_out(), "{err:?}");
+    assert!(session.is_signed_out().await);
+    assert!(session.access().await.unwrap_err().is_signed_out());
+}
+
+#[tokio::test]
+async fn an_idle_device_is_signed_out() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let session = Session::resume(client(&server), resp.refresh, Arc::new(Sink::default()));
+    server.clock.advance(31 * 86_400);
+    let err = session.access().await.unwrap_err();
+    assert_eq!(err, ClientError::SignedOut(Some(ErrorCode::IdleExpired)));
+}
+
+#[tokio::test]
+async fn sign_out_and_password_change() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let api = client(&server);
+    api.change_password(
+        &resp.access,
+        &ChangePasswordRequest {
+            current: "password-1".into(),
+            new: "password-2".into(),
+            totp: server.totp(&ada),
+        },
+    )
+    .await
+    .unwrap();
+    api.sign_out(&resp.access).await.unwrap();
+    let err = api.refresh(&resp.refresh).await.unwrap_err();
+    assert!(
+        err.code().is_some_and(ErrorCode::requires_sign_in),
+        "{err:?}"
+    );
+}
+
+/// A raw HTTP server that answers every request with `reply`.
+async fn fake_server(reply: &'static str) -> String {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let addr = listener.local_addr().unwrap();
+    tokio::spawn(async move {
+        loop {
+            let Ok((mut s, _)) = listener.accept().await else {
+                return;
+            };
+            tokio::spawn(async move {
+                let mut buf = [0u8; 4096];
+                let _ = s.read(&mut buf).await;
+                let _ = s.write_all(reply.as_bytes()).await;
+            });
+        }
+    });
+    format!("http://{addr}")
+}
+
+#[tokio::test]
+async fn a_newer_major_version_pauses() {
+    let url = fake_server(
+        "HTTP/1.1 200 OK\r\nHalo-Api: 2.0\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
+    )
+    .await;
+    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+    let err = api.vaults("t").await.unwrap_err();
+    assert!(matches!(err, ClientError::UpdateRequired(v) if v.major == 2));
+    // A newer minor is fine.
+    let url = fake_server(
+        "HTTP/1.1 200 OK\r\nHalo-Api: 1.9\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
+    )
+    .await;
+    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+    assert!(api.vaults("t").await.unwrap().vaults.is_empty());
+}
+
+#[tokio::test]
+async fn a_proxys_own_404_or_403_is_not_a_halo_answer() {
+    for status in ["404 Not Found", "403 Forbidden"] {
+        let reply: &'static str = Box::leak(
+            format!(
+                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<h1>nope</h1>"
+            )
+            .into_boxed_str(),
+        );
+        let url = fake_server(reply).await;
+        let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+        let err = api.vaults("t").await.unwrap_err();
+        assert!(matches!(err, ClientError::Protocol(_)), "{status}: {err:?}");
+        assert_eq!(err.code(), None);
+    }
+    // JSON shaped like a Halo error, but no Halo-Api header: still not the server.
+    let url = fake_server(
+        "HTTP/1.1 404 Not Found\r\nContent-Length: 37\r\nConnection: close\r\n\r\n{\"code\":\"not_found\",\"message\":\"gone\"}",
+    )
+    .await;
+    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+    assert!(matches!(
+        api.vaults("t").await.unwrap_err(),
+        ClientError::Protocol(_)
+    ));
+}
+
+#[tokio::test]
+async fn a_device_renames_itself() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    client(&server)
+        .rename_device(&resp.access, "Desk Mac")
+        .await
+        .unwrap();
+    let devices = halo_server::admin::list_devices(&server.state)
+        .await
+        .unwrap();
+    assert_eq!(devices[0].device.name, "Desk Mac");
+}
+
+/// What the refresh proxy does with each `/auth/refresh` in turn (then passes).
+#[derive(Clone, Copy, Debug)]
+enum Mode {
+    /// Forward, then hold the server's reply this long.
+    Slow(Duration),
+    /// Forward, then drop the reply (the server did rotate).
+    Lose,
+}
+
+/// A raw HTTP proxy in front of the server that delays or drops refresh replies.
+async fn refresh_proxy(upstream: std::net::SocketAddr, modes: Vec<Mode>) -> String {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let addr = listener.local_addr().unwrap();
+    let modes = Arc::new(Mutex::new(modes.into_iter()));
+    tokio::spawn(async move {
+        while let Ok((mut down, _)) = listener.accept().await {
+            let modes = modes.clone();
+            tokio::spawn(async move {
+                let mut request = Vec::new();
+                let mut buf = [0u8; 8192];
+                loop {
+                    let Ok(n) = down.read(&mut buf).await else {
+                        return;
+                    };
+                    if n == 0 {
+                        return;
+                    }
+                    request.extend_from_slice(&buf[..n]);
+                    let text = String::from_utf8_lossy(&request).to_string();
+                    if let Some(end) = text.find("\r\n\r\n") {
+                        let length = text[..end]
+                            .lines()
+                            .find_map(|l| {
+                                l.to_ascii_lowercase()
+                                    .strip_prefix("content-length:")
+                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
+                            })
+                            .unwrap_or(0);
+                        if request.len() >= end + 4 + length {
+                            break;
+                        }
+                    }
+                }
+                let mut up = tokio::net::TcpStream::connect(upstream).await.unwrap();
+                up.write_all(&request).await.unwrap();
+                let mut reply = Vec::new();
+                let _ = up.read_to_end(&mut reply).await;
+                if request.starts_with(b"POST /api/v1/auth/refresh") {
+                    let mode = modes.lock().unwrap().next();
+                    match mode {
+                        Some(Mode::Slow(d)) => tokio::time::sleep(d).await,
+                        Some(Mode::Lose) => return,
+                        None => {}
+                    }
+                }
+                let _ = down.write_all(&reply).await;
+            });
+        }
+    });
+    format!("http://{addr}")
+}
+
+fn quick_refresh() -> RefreshTiming {
+    RefreshTiming {
+        request_timeout: Duration::from_millis(400),
+        window: Duration::from_secs(5),
+        backoff: Duration::from_millis(100),
+    }
+}
+
+async fn session_via(server: &TestServer, url: &str, sink: Arc<Sink>) -> (Session, SignInResponse) {
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(server, &ada).await;
+    let api = ApiClient::new(ServerUrl::parse(url).unwrap());
+    let session =
+        Session::resume(api, resp.refresh.clone(), sink).with_refresh_timing(quick_refresh());
+    (session, resp)
+}
+
+#[tokio::test]
+async fn a_slow_or_lost_refresh_reply_is_retried_with_the_same_token_in_the_grace_window() {
+    for mode in [Mode::Slow(Duration::from_millis(1500)), Mode::Lose] {
+        let server = TestServer::start().await;
+        let url = refresh_proxy(server.addr, vec![mode]).await;
+        let sink = Arc::new(Sink::default());
+        let (session, _) = session_via(&server, &url, sink.clone()).await;
+        let access = session.access().await.unwrap();
+        assert!(!session.refresh_outcome_unknown().await);
+        // The server rotated twice (the lost reply, then the grace retry); only
+        // the token that came back was saved, and it is the live one.
+        let saved = sink.saved.lock().unwrap().clone();
+        assert_eq!(saved.len(), 1, "{mode:?}");
+        assert!(client(&server).vaults(&access).await.is_ok());
+        let again = Session::resume(client(&server), saved[0].clone(), Arc::new(Sink::default()));
+        assert!(again.access().await.is_ok(), "{mode:?}");
+    }
+}
+
+#[tokio::test]
+async fn retries_stop_inside_the_window_and_the_outcome_stays_unknown() {
+    let server = TestServer::start().await;
+    let url = refresh_proxy(server.addr, vec![Mode::Lose; 20]).await;
+    let sink = Arc::new(Sink::default());
+    let (session, _) = session_via(&server, &url, sink.clone()).await;
+    let started = tokio::time::Instant::now();
+    let err = session.access().await.unwrap_err();
+    assert!(err.is_offline(), "{err:?}");
+    assert!(started.elapsed() < Duration::from_secs(5));
+    assert!(session.refresh_outcome_unknown().await);
+    assert!(sink.saved.lock().unwrap().is_empty());
+}
+
+#[tokio::test]
+async fn cancelling_a_caller_mid_refresh_keeps_the_rotated_token() {
+    let server = TestServer::start().await;
+    let url = refresh_proxy(server.addr, vec![Mode::Slow(Duration::from_millis(500))]).await;
+    let sink = Arc::new(Sink::default());
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada).await;
+    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+    let timing = RefreshTiming {
+        request_timeout: Duration::from_secs(5),
+        ..quick_refresh()
+    };
+    let session =
+        Arc::new(Session::signed_in(api, &resp, sink.clone()).with_refresh_timing(timing));
+    let caller = {
+        let (s, stale) = (session.clone(), resp.access.clone());
+        tokio::spawn(async move { s.refresh_after(&stale).await })
+    };
+    tokio::time::sleep(Duration::from_millis(150)).await;
+    caller.abort();
+    assert!(caller.await.unwrap_err().is_cancelled());
+    // The refresh finished on its own: the next caller gets its token.
+    let access = session.access().await.unwrap();
+    assert_ne!(access.as_str(), resp.access);
+    assert_eq!(sink.saved.lock().unwrap().len(), 1);
+    assert!(client(&server).vaults(&access).await.is_ok());
+}
+
+#[tokio::test]
+async fn proxies_and_closed_ports_read_as_unreachable() {
+    let url = fake_server(
+        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad",
+    )
+    .await;
+    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
+    assert!(api.vaults("t").await.unwrap_err().is_offline());
+    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
+    let addr = listener.local_addr().unwrap();
+    drop(listener);
+    let api = ApiClient::new(ServerUrl::parse(&format!("http://{addr}")).unwrap())
+        .with_timeout(Duration::from_secs(2));
+    assert!(api.vaults("t").await.unwrap_err().is_offline());
+}
+
+#[tokio::test]
+async fn an_untrusted_certificate_is_refused() {
+    use std::sync::Arc as A;
+    use tokio::net::TcpListener;
+    use tokio_rustls::rustls::crypto::ring;
+    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
+    use tokio_rustls::rustls::ServerConfig;
+    let key = rcgen::KeyPair::generate().unwrap();
+    let cert = rcgen::CertificateParams::new(vec!["localhost".to_owned()])
+        .unwrap()
+        .self_signed(&key)
+        .unwrap();
+    let config = ServerConfig::builder_with_provider(A::new(ring::default_provider()))
+        .with_safe_default_protocol_versions()
+        .unwrap()
+        .with_no_client_auth()
+        .with_single_cert(
+            vec![CertificateDer::from(cert.der().to_vec())],
+            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
+        )
+        .unwrap();
+    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let port = listener.local_addr().unwrap().port();
+    let acceptor = tokio_rustls::TlsAcceptor::from(A::new(config));
+    tokio::spawn(async move {
+        if let Ok((tcp, _)) = listener.accept().await {
+            let _ = acceptor.accept(tcp).await;
+        }
+    });
+    let api = ApiClient::new(ServerUrl::parse(&format!("https://localhost:{port}")).unwrap());
+    let err = api.vaults("t").await.unwrap_err();
+    assert!(matches!(err, ClientError::Certificate(_)), "{err:?}");
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server-api/src/auth.rs crates/server-api/src/lib.rs crates/server/src/api/auth.rs crates/server/src/api/mod.rs crates/server/src/store/devices.rs crates/server/src/store/mod.rs crates/server/tests/api_auth.rs crates/sync-http/Cargo.toml crates/sync-http/src/api.rs crates/sync-http/src/auth.rs crates/sync-http/src/error.rs crates/sync-http/src/lib.rs crates/sync-http/src/transport.rs crates/sync-http/src/url.rs crates/sync-http/tests/auth.rs
git commit -m "$(cat <<'MSG'
feat(server): add halo-sync-http with the API client and single-flight refresh

ServerUrl parsing (https, or http on local and private hosts), hyper over
rustls (ring, system trust), typed /api/v1 calls with the Halo-Api version
check (a proxy's own error page is never read as a Halo answer), and a
Session that serializes refreshes in a task that owns the token state,
retries a refresh with an unknown outcome only inside the server's grace
window, and persists the rotated refresh token through a TokenSink before
using the new access token. Adds PATCH /me/device to rename a device.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 3: feat(server): add the pull and push loops over an engine trait

**Files:**
- Create: `crates/sync-http/src/engine.rs`
- Modify: `crates/sync-http/src/lib.rs`
- Create: `crates/sync-http/src/loops.rs`
- Create: `crates/sync-http/tests/common/mod.rs`
- Create: `crates/sync-http/tests/loops.rs`

**Interfaces:**
- Consumes: Session, ApiClient::changes/push, MAX_BATCH_RECORDS, MAX_CHANGES_LIMIT. Produces (halo_sync_http): `trait Engine: Send + Sync { load_state, save_state(Vec<u8>), pending(limit: u32, excluded: &[String]) -> Vec<String>, outgoing(&str) -> Option<Outgoing>, apply_remote(Vec<Incoming>), remote_deleted(Vec<String>), push_succeeded(&str, version: Vec<u8>, generation: u64) -> bool, delete_succeeded(&str) -> bool, resolve_conflict(&str, Incoming) }` (all `-> Result<_, EngineError>`); `struct Incoming { id, rtype, schema, version, envelope }`; `struct Outgoing { id, rtype, schema, version: Option<Vec<u8>>, envelope, deleted, generation }`; `struct EngineError(pub String)`; `fn seq_to_version(u64) -> Vec<u8>` (8 bytes BE), `fn version_to_seq(Option<&[u8]>) -> u64` (0 unless 8 bytes); `struct ServerState { cursor: u64 }` with `decode(Option<&[u8]>)` (foreign bytes -> cursor 0) and `encode()` (`{"server_cursor":n}`); `async fn pull(&Session, Uuid, &dyn Engine) -> Result<PullReport, SyncError>` (pages of 500 from the saved cursor, cursor saved per page, a 409 resets the cursor to 0 once); `async fn push(&Session, Uuid, &dyn Engine) -> Result<PushReport, SyncError>` (batches of <= 200 records and 8 MiB, base_seq from version, conflicts -> resolve_conflict, or remote_deleted / delete_succeeded against a server tombstone, at most 20 rounds); `struct PullReport { saved, deleted, cursor }`, `struct PushReport { sent, conflicts }`; `enum SyncError { Client(ClientError), Engine(EngineError), VaultGone }` (404/403 on a vault call = VaultGone). After review: `Engine::reset(&self) -> Result<(), EngineError>` (start over: forget versions and state, queue everything); `PullReport.restarted: bool`; pull keys off `ErrorCode::CursorAhead`: reset the engine, pull from 0 (once), and the caller pushes next.

**Tests:** Unit tests: versions carry seq big-endian and stale CloudKit tags read as 0; the state encoding round-trips and tolerates foreign bytes. Two fake engines against the in-process server: records pushed by one are pulled by the other and the cursor is saved, edits and deletes flow back, and a second pull fetches nothing; a write based on a stale seq conflicts, is merged through resolve_conflict and sent again so the other device ends with it; an edit to a record deleted elsewhere follows the delete; 650 records go up in batches the server accepts (it refuses more than 200 per push) and come down over two /changes pages; an engine failure stops push with SyncError::Engine and a deleted vault is VaultGone for both pull and push. After review: after a push, the server is rewound as a restore from an older backup would leave it (records past seq 1 gone, head 1); the device whose cursor is ahead gets cursor_ahead, resets, pulls from 0 and pushes everything again, and a third device then pulls all three records.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/sync-http/src/engine.rs b/crates/sync-http/src/engine.rs
new file mode 100644
index 0000000..d91f329
--- /dev/null
+++ b/crates/sync-http/src/engine.rs
@@ -0,0 +1,129 @@
+//! The sync engine as `sync-http` sees it: the passive engine in
+//! `halo-ffi` (`SyncEngine`) behind a small trait, so the loops can be
+//! tested without UniFFI or a vault.
+//!
+//! Versions are the server's `seq`, carried as the engine's opaque
+//! `version`: 8 bytes, big-endian ([`seq_to_version`]).
+
+/// A record from the server, for `apply_remote` / `resolve_conflict`.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Incoming {
+    pub id: String,
+    pub rtype: String,
+    pub schema: u32,
+    /// [`seq_to_version`] of the server's `seq`.
+    pub version: Vec<u8>,
+    pub envelope: Vec<u8>,
+}
+
+/// A record to send, from `outgoing`.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Outgoing {
+    pub id: String,
+    pub rtype: String,
+    pub schema: u32,
+    /// The version last seen from the server; `None` for a new record.
+    pub version: Option<Vec<u8>>,
+    pub envelope: Vec<u8>,
+    pub deleted: bool,
+    pub generation: u64,
+}
+
+/// An engine call failed (storage, a locked vault, ...). The loop stops and
+/// tries again later; nothing is lost.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+#[error("{0}")]
+pub struct EngineError(pub String);
+
+/// The calls the pull and push loops make. Implemented by `halo-ffi` over
+/// `SyncEngine`; every method is quick, synchronous local work.
+pub trait Engine: Send + Sync {
+    /// The bytes last given to [`Engine::save_state`].
+    fn load_state(&self) -> Result<Option<Vec<u8>>, EngineError>;
+    fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError>;
+    /// Up to `limit` ids waiting to upload, leaving out `excluded`.
+    fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError>;
+    /// The record to send for `id`, or `None` when nothing needs sending.
+    fn outgoing(&self, id: &str) -> Result<Option<Outgoing>, EngineError>;
+    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError>;
+    fn remote_deleted(&self, ids: Vec<String>) -> Result<(), EngineError>;
+    /// True when `id` was edited again meanwhile (it stays pending).
+    fn push_succeeded(
+        &self,
+        id: &str,
+        version: Vec<u8>,
+        generation: u64,
+    ) -> Result<bool, EngineError>;
+    fn delete_succeeded(&self, id: &str) -> Result<bool, EngineError>;
+    /// The server holds a newer copy: merge it (the engine queues `id` again
+    /// if the merge differs from the server's copy).
+    fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError>;
+    /// Starts over: forgets every server version and the saved state and
+    /// queues every record (the server lost changes it had acknowledged).
+    fn reset(&self) -> Result<(), EngineError>;
+}
+
+/// The engine `version` for a server `seq`.
+pub fn seq_to_version(seq: u64) -> Vec<u8> {
+    seq.to_be_bytes().to_vec()
+}
+
+/// The `base_seq` for a version: 0 when absent or not 8 bytes (e.g. a stale
+/// CloudKit tag), which the server treats as "new".
+pub fn version_to_seq(version: Option<&[u8]>) -> u64 {
+    version
+        .and_then(|v| <[u8; 8]>::try_from(v).ok())
+        .map(u64::from_be_bytes)
+        .unwrap_or(0)
+}
+
+/// What `save_state` stores for a server vault.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
+pub struct ServerState {
+    /// The `next_cursor` of the last `/changes` page applied.
+    pub cursor: u64,
+}
+
+impl ServerState {
+    /// Unknown or foreign bytes (an iCloud engine's state) read as cursor 0.
+    pub fn decode(bytes: Option<&[u8]>) -> ServerState {
+        #[derive(serde::Deserialize)]
+        struct Wire {
+            server_cursor: u64,
+        }
+        bytes
+            .and_then(|b| serde_json::from_slice::<Wire>(b).ok())
+            .map(|w| ServerState {
+                cursor: w.server_cursor,
+            })
+            .unwrap_or_default()
+    }
+
+    pub fn encode(&self) -> Vec<u8> {
+        format!("{{\"server_cursor\":{}}}", self.cursor).into_bytes()
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn versions_carry_seq_big_endian() {
+        assert_eq!(seq_to_version(258), vec![0, 0, 0, 0, 0, 0, 1, 2]);
+        assert_eq!(version_to_seq(Some(&seq_to_version(u64::MAX))), u64::MAX);
+        assert_eq!(version_to_seq(None), 0);
+        assert_eq!(version_to_seq(Some(b"ck-system-fields")), 0);
+    }
+
+    #[test]
+    fn state_round_trips_and_tolerates_foreign_bytes() {
+        let s = ServerState { cursor: 42 };
+        assert_eq!(ServerState::decode(Some(&s.encode())), s);
+        assert_eq!(ServerState::decode(None), ServerState::default());
+        assert_eq!(
+            ServerState::decode(Some(b"\x01\x02bplist")),
+            ServerState::default()
+        );
+    }
+}
diff --git a/crates/sync-http/src/lib.rs b/crates/sync-http/src/lib.rs
index 2f6a8d1..8c5441b 100644
--- a/crates/sync-http/src/lib.rs
+++ b/crates/sync-http/src/lib.rs
@@ -6,11 +6,17 @@
 
 mod api;
 mod auth;
+mod engine;
 mod error;
+mod loops;
 mod transport;
 mod url;
 
 pub use api::{ApiClient, REQUEST_TIMEOUT};
 pub use auth::{RefreshTiming, Session, TokenSink};
+pub use engine::{
+    seq_to_version, version_to_seq, Engine, EngineError, Incoming, Outgoing, ServerState,
+};
 pub use error::ClientError;
+pub use loops::{pull, push, PullReport, PushReport, SyncError};
 pub use url::{ServerUrl, UrlError};
diff --git a/crates/sync-http/src/loops.rs b/crates/sync-http/src/loops.rs
new file mode 100644
index 0000000..1d80430
--- /dev/null
+++ b/crates/sync-http/src/loops.rs
@@ -0,0 +1,207 @@
+//! One vault's pull and push (spec 2026-11-08 §5.2): `/changes` from the
+//! saved cursor into `apply_remote` / `remote_deleted`, and the engine's
+//! pending changes out through `POST /records`.
+
+use std::collections::HashMap;
+
+use halo_server_api::{
+    ErrorCode, PushRequest, PushResult, RecordIn, RecordOut, MAX_BATCH_RECORDS, MAX_CHANGES_LIMIT,
+};
+use uuid::Uuid;
+
+use crate::engine::{seq_to_version, version_to_seq, Engine, EngineError, Incoming, ServerState};
+use crate::{ClientError, Session};
+
+/// Pushes stop at this many bytes of envelopes (the server takes 16 MiB).
+const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
+/// Push rounds per call; conflicts re-queue records, the engine flags
+/// records after repeated conflicts, and the next poke continues.
+const MAX_PUSH_ROUNDS: usize = 20;
+
+/// Why a pull or push stopped.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum SyncError {
+    #[error(transparent)]
+    Client(#[from] ClientError),
+    #[error("sync engine: {0}")]
+    Engine(#[from] EngineError),
+    /// The vault was deleted on the server or this user lost access.
+    #[error("the vault is no longer on the server")]
+    VaultGone,
+}
+
+impl SyncError {
+    fn from_vault_call(e: ClientError) -> SyncError {
+        match e.code() {
+            Some(ErrorCode::NotFound | ErrorCode::Forbidden) => SyncError::VaultGone,
+            _ => SyncError::Client(e),
+        }
+    }
+}
+
+/// What a pull did.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+pub struct PullReport {
+    pub saved: usize,
+    pub deleted: usize,
+    pub cursor: u64,
+    /// The server was behind the saved cursor (restored from a backup): the
+    /// engine was reset and everything pulled again. Push next, so what the
+    /// server lost is sent again.
+    pub restarted: bool,
+}
+
+/// What a push did.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+pub struct PushReport {
+    pub sent: usize,
+    pub conflicts: usize,
+}
+
+fn incoming(r: &RecordOut) -> Incoming {
+    Incoming {
+        id: r.id.clone(),
+        rtype: r.rtype.clone(),
+        schema: r.schema,
+        version: seq_to_version(r.seq),
+        envelope: r.envelope.as_bytes().to_vec(),
+    }
+}
+
+/// Pulls every change past the saved cursor, page by page, saving the
+/// cursor after each applied page. A cursor ahead of the server's head
+/// (`cursor_ahead`: the server was restored from a backup) resets the engine
+/// ([`Engine::reset`]) and pulls from 0; merging is idempotent, and the next
+/// push sends whatever the server lost.
+pub async fn pull(
+    session: &Session,
+    vault: Uuid,
+    engine: &dyn Engine,
+) -> Result<PullReport, SyncError> {
+    let mut state = ServerState::decode(engine.load_state()?.as_deref());
+    let mut report = PullReport::default();
+    let mut restarted = false;
+    loop {
+        let cursor = state.cursor;
+        let page = session
+            .call(|access| {
+                let api = session.api().clone();
+                async move { api.changes(&access, vault, cursor, MAX_CHANGES_LIMIT).await }
+            })
+            .await;
+        let page = match page {
+            Ok(page) => page,
+            Err(e) if e.code() == Some(ErrorCode::CursorAhead) && !restarted => {
+                // The server was restored from an older backup: start over as
+                // when sync was switched on, so every record goes up again.
+                restarted = true;
+                report.restarted = true;
+                engine.reset()?;
+                state.cursor = 0;
+                engine.save_state(state.encode())?;
+                continue;
+            }
+            Err(e) => return Err(SyncError::from_vault_call(e)),
+        };
+        let (gone, live): (Vec<&RecordOut>, Vec<&RecordOut>) =
+            page.records.iter().partition(|r| r.deleted);
+        if !live.is_empty() {
+            report.saved += live.len();
+            engine.apply_remote(live.into_iter().map(incoming).collect())?;
+        }
+        if !gone.is_empty() {
+            report.deleted += gone.len();
+            engine.remote_deleted(gone.into_iter().map(|r| r.id.clone()).collect())?;
+        }
+        if page.next_cursor != state.cursor {
+            state.cursor = page.next_cursor;
+            engine.save_state(state.encode())?;
+        }
+        if !page.more || page.records.is_empty() {
+            report.cursor = state.cursor;
+            return Ok(report);
+        }
+    }
+}
+
+/// Sends pending changes in batches of up to 200 until none are left (or after
+/// 20 rounds). Conflicts are merged through the engine and sent
+/// again in a later round.
+pub async fn push(
+    session: &Session,
+    vault: Uuid,
+    engine: &dyn Engine,
+) -> Result<PushReport, SyncError> {
+    let mut report = PushReport::default();
+    // Ids with nothing to send this time (flagged, or gone meanwhile).
+    let mut skip: Vec<String> = Vec::new();
+    for _ in 0..MAX_PUSH_ROUNDS {
+        let ids = engine.pending(MAX_BATCH_RECORDS as u32, &skip)?;
+        if ids.is_empty() {
+            break;
+        }
+        let mut records = Vec::new();
+        let mut meta: HashMap<String, (u64, bool)> = HashMap::new();
+        let mut bytes = 0;
+        for id in ids {
+            let Some(out) = engine.outgoing(&id)? else {
+                skip.push(id);
+                continue;
+            };
+            if !records.is_empty() && bytes + out.envelope.len() > MAX_BATCH_BYTES {
+                break;
+            }
+            bytes += out.envelope.len();
+            meta.insert(out.id.clone(), (out.generation, out.deleted));
+            records.push(RecordIn {
+                id: out.id,
+                rtype: out.rtype,
+                schema: out.schema,
+                base_seq: version_to_seq(out.version.as_deref()),
+                envelope: out.envelope.into(),
+                deleted: out.deleted,
+            });
+        }
+        if records.is_empty() {
+            continue;
+        }
+        let request = PushRequest { records };
+        let reply = session
+            .call(|access| {
+                let api = session.api().clone();
+                let request = &request;
+                async move { api.push(&access, vault, request).await }
+            })
+            .await
+            .map_err(SyncError::from_vault_call)?;
+        for result in reply.results {
+            match result {
+                PushResult::Ok { id, seq } => {
+                    report.sent += 1;
+                    let Some(&(generation, deleted)) = meta.get(&id) else {
+                        continue;
+                    };
+                    if deleted {
+                        engine.delete_succeeded(&id)?;
+                    } else {
+                        engine.push_succeeded(&id, seq_to_version(seq), generation)?;
+                    }
+                }
+                PushResult::Conflict { id, server } => {
+                    report.conflicts += 1;
+                    let deleting = meta.get(&id).is_some_and(|m| m.1);
+                    if server.deleted && deleting {
+                        engine.delete_succeeded(&id)?;
+                    } else if server.deleted {
+                        // Deleted elsewhere: the engine keeps an unpushed edit
+                        // aside (quarantine) and removes the record.
+                        engine.remote_deleted(vec![id])?;
+                    } else {
+                        engine.resolve_conflict(&id, incoming(&server))?;
+                    }
+                }
+            }
+        }
+    }
+    Ok(report)
+}
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
new file mode 100644
index 0000000..baca712
--- /dev/null
+++ b/crates/sync-http/tests/common/mod.rs
@@ -0,0 +1,255 @@
+//! A small in-memory engine with the sync engine's contract, and helpers
+//! for tests against an in-process server.
+#![allow(dead_code)]
+
+use std::collections::BTreeMap;
+use std::sync::{Arc, Mutex};
+
+use halo_server::testing::{TestServer, TestUser};
+use halo_server_api::{Blob, CreateVaultRequest, DeviceInfo, SignInRequest, SignInResponse};
+use halo_sync_http::{
+    ApiClient, Engine, EngineError, Incoming, Outgoing, ServerUrl, Session, TokenSink,
+};
+use uuid::Uuid;
+
+#[derive(Default)]
+pub struct Sink {
+    pub saved: Mutex<Vec<String>>,
+}
+
+impl TokenSink for Sink {
+    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
+        self.saved.lock().unwrap().push(token.to_owned());
+        Ok(())
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Rec {
+    pub envelope: Vec<u8>,
+    pub deleted: bool,
+    pub version: Option<Vec<u8>>,
+}
+
+#[derive(Default)]
+pub struct Inner {
+    pub state: Option<Vec<u8>>,
+    pub records: BTreeMap<String, Rec>,
+    /// id -> generation
+    pub dirty: BTreeMap<String, u64>,
+    pub generation: u64,
+    pub conflicts: Vec<String>,
+    pub fail: bool,
+}
+
+/// Merges by keeping the local copy when it has unsent edits (and queuing
+/// it again), like the real engine's "newer clock wins" for the tests' edits.
+#[derive(Default)]
+pub struct FakeEngine {
+    pub inner: Mutex<Inner>,
+}
+
+impl FakeEngine {
+    pub fn edit(&self, id: &str, envelope: &[u8]) {
+        let mut i = self.inner.lock().unwrap();
+        let version = i.records.get(id).and_then(|r| r.version.clone());
+        i.records.insert(
+            id.to_owned(),
+            Rec {
+                envelope: envelope.to_vec(),
+                deleted: false,
+                version,
+            },
+        );
+        i.generation += 1;
+        let g = i.generation;
+        i.dirty.insert(id.to_owned(), g);
+    }
+
+    pub fn delete(&self, id: &str) {
+        let mut i = self.inner.lock().unwrap();
+        if let Some(r) = i.records.get_mut(id) {
+            r.deleted = true;
+        }
+        i.generation += 1;
+        let g = i.generation;
+        i.dirty.insert(id.to_owned(), g);
+    }
+
+    pub fn envelope(&self, id: &str) -> Option<Vec<u8>> {
+        let i = self.inner.lock().unwrap();
+        i.records
+            .get(id)
+            .filter(|r| !r.deleted)
+            .map(|r| r.envelope.clone())
+    }
+
+    pub fn pending_count(&self) -> usize {
+        self.inner.lock().unwrap().dirty.len()
+    }
+}
+
+fn check(i: &Inner) -> Result<(), EngineError> {
+    if i.fail {
+        Err(EngineError("the vault is locked".into()))
+    } else {
+        Ok(())
+    }
+}
+
+impl Engine for FakeEngine {
+    fn load_state(&self) -> Result<Option<Vec<u8>>, EngineError> {
+        Ok(self.inner.lock().unwrap().state.clone())
+    }
+    fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError> {
+        self.inner.lock().unwrap().state = Some(state);
+        Ok(())
+    }
+    fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError> {
+        let i = self.inner.lock().unwrap();
+        check(&i)?;
+        Ok(i.dirty
+            .keys()
+            .filter(|k| !excluded.contains(k))
+            .take(limit as usize)
+            .cloned()
+            .collect())
+    }
+    fn outgoing(&self, id: &str) -> Result<Option<Outgoing>, EngineError> {
+        let i = self.inner.lock().unwrap();
+        let (Some(g), Some(r)) = (i.dirty.get(id), i.records.get(id)) else {
+            return Ok(None);
+        };
+        Ok(Some(Outgoing {
+            id: id.to_owned(),
+            rtype: "node".into(),
+            schema: 2,
+            version: r.version.clone(),
+            envelope: r.envelope.clone(),
+            deleted: r.deleted,
+            generation: *g,
+        }))
+    }
+    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
+        let mut i = self.inner.lock().unwrap();
+        check(&i)?;
+        for r in records {
+            if i.dirty.contains_key(&r.id) {
+                if let Some(local) = i.records.get_mut(&r.id) {
+                    local.version = Some(r.version);
+                    continue;
+                }
+            }
+            i.records.insert(
+                r.id,
+                Rec {
+                    envelope: r.envelope,
+                    deleted: false,
+                    version: Some(r.version),
+                },
+            );
+        }
+        Ok(())
+    }
+    fn remote_deleted(&self, ids: Vec<String>) -> Result<(), EngineError> {
+        let mut i = self.inner.lock().unwrap();
+        check(&i)?;
+        for id in ids {
+            i.records.remove(&id);
+            i.dirty.remove(&id);
+        }
+        Ok(())
+    }
+    fn push_succeeded(
+        &self,
+        id: &str,
+        version: Vec<u8>,
+        generation: u64,
+    ) -> Result<bool, EngineError> {
+        let mut i = self.inner.lock().unwrap();
+        if let Some(r) = i.records.get_mut(id) {
+            r.version = Some(version);
+        }
+        if i.dirty.get(id) == Some(&generation) {
+            i.dirty.remove(id);
+            Ok(false)
+        } else {
+            Ok(true)
+        }
+    }
+    fn delete_succeeded(&self, id: &str) -> Result<bool, EngineError> {
+        let mut i = self.inner.lock().unwrap();
+        i.records.remove(id);
+        i.dirty.remove(id);
+        Ok(false)
+    }
+    fn reset(&self) -> Result<(), EngineError> {
+        let mut i = self.inner.lock().unwrap();
+        i.state = None;
+        let ids: Vec<String> = i.records.keys().cloned().collect();
+        for id in ids {
+            if let Some(r) = i.records.get_mut(&id) {
+                r.version = None;
+            }
+            i.generation += 1;
+            let g = i.generation;
+            i.dirty.insert(id, g);
+        }
+        Ok(())
+    }
+    fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
+        let mut i = self.inner.lock().unwrap();
+        i.conflicts.push(id.to_owned());
+        if let Some(r) = i.records.get_mut(id) {
+            r.version = Some(server.version);
+        }
+        i.generation += 1;
+        let g = i.generation;
+        i.dirty.insert(id.to_owned(), g);
+        Ok(())
+    }
+}
+
+pub fn client(server: &TestServer) -> ApiClient {
+    ApiClient::new(ServerUrl::parse(&server.url()).unwrap())
+}
+
+pub async fn sign_in(server: &TestServer, user: &TestUser, device: &str) -> SignInResponse {
+    client(server)
+        .sign_in(&SignInRequest {
+            username: user.username.clone(),
+            password: user.password.clone(),
+            totp: server.totp(user),
+            device: DeviceInfo {
+                name: device.into(),
+                platform: "macOS".into(),
+            },
+        })
+        .await
+        .unwrap()
+}
+
+pub async fn session(
+    server: &TestServer,
+    user: &TestUser,
+    device: &str,
+) -> (Arc<Session>, SignInResponse) {
+    let resp = sign_in(server, user, device).await;
+    let s = Session::signed_in(client(server), &resp, Arc::new(Sink::default()));
+    (Arc::new(s), resp)
+}
+
+pub async fn create_vault(server: &TestServer, access: &str) -> Uuid {
+    let id = Uuid::new_v4();
+    client(server)
+        .create_vault(
+            access,
+            &CreateVaultRequest {
+                id,
+                wrapped_vk: Blob(vec![7; 80]),
+            },
+        )
+        .await
+        .unwrap();
+    id
+}
diff --git a/crates/sync-http/tests/loops.rs b/crates/sync-http/tests/loops.rs
new file mode 100644
index 0000000..29a0683
--- /dev/null
+++ b/crates/sync-http/tests/loops.rs
@@ -0,0 +1,190 @@
+//! Pull and push against an in-process server, with two simulated devices.
+
+mod common;
+
+use common::{create_vault, session, FakeEngine};
+use halo_server::testing::TestServer;
+use halo_sync_http::{pull, push, ServerState, SyncError};
+
+#[tokio::test]
+async fn records_sync_both_ways_and_the_cursor_is_saved() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let (phone, _) = session(&server, &ada, "iPhone").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let (a, b) = (FakeEngine::default(), FakeEngine::default());
+
+    a.edit("r1", b"one");
+    a.edit("r2", b"two");
+    let sent = push(&mac, vault, &a).await.unwrap();
+    assert_eq!(sent.sent, 2);
+    assert_eq!(a.pending_count(), 0);
+
+    let got = pull(&phone, vault, &b).await.unwrap();
+    assert_eq!(got.saved, 2);
+    assert_eq!(b.envelope("r1").unwrap(), b"one");
+    let state = ServerState::decode(b.inner.lock().unwrap().state.as_deref());
+    assert_eq!(state.cursor, got.cursor);
+    assert!(state.cursor >= 2);
+
+    // The other way, with an edit based on the pulled version.
+    b.edit("r1", b"one, edited");
+    b.delete("r2");
+    push(&phone, vault, &b).await.unwrap();
+    assert_eq!(b.pending_count(), 0);
+    let got = pull(&mac, vault, &a).await.unwrap();
+    assert_eq!((got.saved, got.deleted), (1, 1));
+    assert_eq!(a.envelope("r1").unwrap(), b"one, edited");
+    assert_eq!(a.envelope("r2"), None);
+
+    // Nothing new: the saved cursor means nothing is fetched again.
+    let again = pull(&mac, vault, &a).await.unwrap();
+    assert_eq!((again.saved, again.deleted), (0, 0));
+}
+
+#[tokio::test]
+async fn a_stale_write_conflicts_and_is_merged_then_sent_again() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let (phone, _) = session(&server, &ada, "iPhone").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let (a, b) = (FakeEngine::default(), FakeEngine::default());
+    a.edit("r1", b"base");
+    push(&mac, vault, &a).await.unwrap();
+    pull(&phone, vault, &b).await.unwrap();
+
+    a.edit("r1", b"mac");
+    push(&mac, vault, &a).await.unwrap();
+    // The phone hasn't seen the Mac's write.
+    b.edit("r1", b"phone");
+    let report = push(&phone, vault, &b).await.unwrap();
+    assert_eq!(report.conflicts, 1);
+    assert_eq!(b.inner.lock().unwrap().conflicts, vec!["r1".to_owned()]);
+    // Merged (the fake keeps the local copy) and sent again on the new base.
+    assert_eq!(b.pending_count(), 0);
+    pull(&mac, vault, &a).await.unwrap();
+    assert_eq!(a.envelope("r1").unwrap(), b"phone");
+}
+
+#[tokio::test]
+async fn an_edit_to_a_record_deleted_elsewhere_follows_the_delete() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let (phone, _) = session(&server, &ada, "iPhone").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let (a, b) = (FakeEngine::default(), FakeEngine::default());
+    a.edit("r1", b"base");
+    push(&mac, vault, &a).await.unwrap();
+    pull(&phone, vault, &b).await.unwrap();
+    a.delete("r1");
+    push(&mac, vault, &a).await.unwrap();
+    b.edit("r1", b"late edit");
+    let report = push(&phone, vault, &b).await.unwrap();
+    assert_eq!(report.conflicts, 1);
+    assert_eq!(b.envelope("r1"), None);
+    assert_eq!(b.pending_count(), 0);
+}
+
+#[tokio::test]
+async fn large_queues_go_in_batches_of_200() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let (phone, _) = session(&server, &ada, "iPhone").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let (a, b) = (FakeEngine::default(), FakeEngine::default());
+    for n in 0..650 {
+        a.edit(&format!("r{n:04}"), format!("v{n}").as_bytes());
+    }
+    let report = push(&mac, vault, &a).await.unwrap();
+    // The server refuses more than 200 per push, so this took four batches.
+    assert_eq!(report.sent, 650);
+    // Two /changes pages (500 each at most), following `more`.
+    let got = pull(&phone, vault, &b).await.unwrap();
+    assert_eq!(got.saved, 650);
+    assert_eq!(b.envelope("r0649").unwrap(), b"v649");
+}
+
+#[tokio::test]
+async fn a_deleted_vault_is_gone_and_engine_failures_stop_the_loop() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let a = FakeEngine::default();
+    a.edit("r1", b"x");
+    a.inner.lock().unwrap().fail = true;
+    assert!(matches!(
+        push(&mac, vault, &a).await.unwrap_err(),
+        SyncError::Engine(_)
+    ));
+    a.inner.lock().unwrap().fail = false;
+    halo_server::admin::delete_vault(&server.state, vault)
+        .await
+        .unwrap();
+    assert_eq!(
+        pull(&mac, vault, &a).await.unwrap_err(),
+        SyncError::VaultGone
+    );
+    assert_eq!(
+        push(&mac, vault, &a).await.unwrap_err(),
+        SyncError::VaultGone
+    );
+}
+
+#[tokio::test]
+async fn a_restored_server_gets_back_what_it_lost() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let (phone, _) = session(&server, &ada, "iPhone").await;
+    let (tablet, _) = session(&server, &ada, "iPad").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let (a, b, c) = (
+        FakeEngine::default(),
+        FakeEngine::default(),
+        FakeEngine::default(),
+    );
+    a.edit("r1", b"one");
+    push(&mac, vault, &a).await.unwrap();
+    a.edit("r2", b"two");
+    a.edit("r3", b"three");
+    push(&mac, vault, &a).await.unwrap();
+    let pulled = pull(&phone, vault, &b).await.unwrap();
+    assert_eq!(pulled.cursor, 3);
+
+    // The server is restored from a backup taken after r1: seq 2 and 3 are gone.
+    server
+        .state
+        .db()
+        .run(move |conn| -> Result<(), halo_server::StoreError> {
+            conn.execute(
+                "DELETE FROM records WHERE vault_id = ?1 AND seq > 1",
+                [vault],
+            )?;
+            conn.execute(
+                "UPDATE vault_seq SET next_seq = 2 WHERE vault_id = ?1",
+                [vault],
+            )?;
+            Ok(())
+        })
+        .await
+        .unwrap();
+
+    // The phone's cursor (3) is ahead of the server: it starts over and sends
+    // everything again.
+    let again = pull(&phone, vault, &b).await.unwrap();
+    assert!(again.restarted);
+    assert_eq!(again.saved, 1);
+    push(&phone, vault, &b).await.unwrap();
+    assert_eq!(b.pending_count(), 0);
+
+    // A new device gets every record.
+    let got = pull(&tablet, vault, &c).await.unwrap();
+    assert!(!got.restarted);
+    assert_eq!(got.saved, 3);
+    assert_eq!(c.envelope("r3").unwrap(), b"three");
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/sync-http/src/engine.rs crates/sync-http/src/lib.rs crates/sync-http/src/loops.rs crates/sync-http/tests/common/mod.rs crates/sync-http/tests/loops.rs
git commit -m "$(cat <<'MSG'
feat(server): add the pull and push loops over an engine trait

The Engine trait mirrors the passive sync engine; pull applies /changes
pages from the saved cursor (on cursor_ahead, from a server restored from
an older backup, the engine is reset and everything pulled and sent
again), push sends pending changes in batches of 200 and merges
conflicts through the engine.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 4: feat(server): add the per-server sync driver with stream, backoff and polling

**Files:**
- Modify: `Cargo.lock`
- Modify: `crates/sync-http/Cargo.toml`
- Create: `crates/sync-http/src/driver.rs`
- Modify: `crates/sync-http/src/lib.rs`
- Modify: `crates/sync-http/src/transport.rs`
- Modify: `crates/sync-http/tests/common/mod.rs`
- Create: `crates/sync-http/tests/driver.rs`

**Interfaces:**
- Consumes: Session, pull/push, Engine, StreamAuth/StreamEvent/SignOutReason, tokio-tungstenite (client_async over the crate's own TCP/TLS connection). Produces (halo_sync_http): `struct Timing { push_quiet (1 s), poll_interval (60 s), backoff_initial (1 s), backoff_max (300 s), ready_timeout (10 s) }` + `Default`; `enum SyncState { Synced, Syncing, Offline { host: String }, SignedOut, UpdateRequired { server: ApiVersion } }`; `trait SyncObserver: Send + Sync { fn server_state(&self, SyncState); fn vault_state(&self, Uuid, SyncState); fn vault_gone(&self, Uuid); }`; `ServerSync::start(&tokio::runtime::Handle, Arc<Session>, Arc<dyn SyncObserver>, Timing) -> ServerSync`, `session()`, `add_vault(Uuid, Arc<dyn Engine>)` (pull+push at once), `remove_vault(Uuid)`, `vaults()`, `engine(Uuid)`, `local_change(Uuid)` (debounced push), `sync_now(Option<Uuid>)`, `state()`, `vault_state(Uuid) -> Option<SyncState>`, `halted() -> Option<SyncState>`, `stop()` (also on Drop). Behaviour: one /stream per server (first message StreamAuth, wait for {ready:true}, then pull all vaults), `changed` pokes pull that vault (ignored after vault_gone), `vault_gone` stops the worker and reports once, `signed_out` invalid_token refreshes and reconnects at once, any other reason marks the session signed out and halts; while down: Offline{host}, every vault polls each poll_interval and reconnects follow the backoff; SignedOut / UpdateRequired halt all network work. After review: `Timing.stream_idle` (75 s = 2.5 x the 30 s ping; silence that long ends the stream session as lost), TCP keepalive (30 s / 10 s x 3, socket2) on every connection, `SyncState::Error { message }` (a rotated token the sink cannot save), the vault worker uses a `biased` select (pull before push) and retries a failed sync with backoff (`backoff_initial` doubling to `backoff_max`) without waiting for a poke, and `refused_in_a_row` resets once a stream session reached Ready.

**Tests:** Against the in-process server with two devices and short timings: once both streams are ready, five quick local edits are pushed once after the quiet period and the poke makes the other device pull the last one, and edits flow back; through a TCP proxy that cuts the stream and refuses upgrades, the device reports Offline{"127.0.0.1"}, still receives a change by polling, then reconnects (Synced) and gets pokes again; an admin-revoked device goes SignedOut via the stream, its session is signed out and its local edit stays queued; a device idle 31 days is SignedOut at its first refresh; a vault deleted by the admin is reported gone exactly once and later pokes or sync_now are ignored; a server answering Halo-Api 2.0 halts with UpdateRequired{major 2}. After review: a stream endpoint that says ready and then goes silent is dropped after `stream_idle` and reopened (Synced then Offline, at least 3 connections); a vault whose engine failed is synced again by its retry with no poke; a refresh whose token the sink cannot save shows `SyncState::Error` for the vault and the server.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 956e43c..3cc1c0b 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1888,6 +1888,7 @@ dependencies = [
  "rustls-platform-verifier",
  "serde",
  "serde_json",
+ "socket2",
  "thiserror 2.0.21",
  "tokio",
  "tokio-rustls",
diff --git a/crates/sync-http/Cargo.toml b/crates/sync-http/Cargo.toml
index 2ada9e9..1156874 100644
--- a/crates/sync-http/Cargo.toml
+++ b/crates/sync-http/Cargo.toml
@@ -21,6 +21,7 @@ tokio-rustls.workspace = true
 rustls-platform-verifier.workspace = true
 tokio-tungstenite.workspace = true
 futures-util.workspace = true
+socket2.workspace = true
 
 [dev-dependencies]
 halo-server = { workspace = true, features = ["test-support"] }
diff --git a/crates/sync-http/src/driver.rs b/crates/sync-http/src/driver.rs
new file mode 100644
index 0000000..63da213
--- /dev/null
+++ b/crates/sync-http/src/driver.rs
@@ -0,0 +1,570 @@
+//! Sync for one server (spec 2026-11-08 §5.2): one `/stream` WebSocket for
+//! all of the user's vaults, reconnecting with backoff (1 s doubling to
+//! 5 min) and polling every 60 s while it is down, and per vault a worker
+//! that pulls on pokes and pushes after 1 s without local edits.
+
+use std::collections::HashMap;
+use std::sync::{Arc, Mutex, MutexGuard};
+use std::time::Duration;
+
+use futures_util::{SinkExt, StreamExt};
+use halo_server_api::{ApiVersion, ErrorCode, SignOutReason, StreamAuth, StreamEvent};
+use tokio::runtime::Handle;
+use tokio::sync::Notify;
+use tokio::task::JoinHandle;
+use tokio::time::{sleep_until, timeout, Instant};
+use tokio_tungstenite::tungstenite::client::IntoClientRequest;
+use tokio_tungstenite::tungstenite::Message;
+use uuid::Uuid;
+
+use crate::loops::{pull, push, SyncError};
+use crate::transport::connect;
+use crate::{ClientError, Engine, Session};
+
+/// The waits the driver uses. [`Timing::default`] is the spec's; tests shorten them.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct Timing {
+    /// A local edit is pushed after this long without another one.
+    pub push_quiet: Duration,
+    /// While the stream is down, every vault pulls this often.
+    pub poll_interval: Duration,
+    /// First reconnect delay; doubles after each failure.
+    pub backoff_initial: Duration,
+    pub backoff_max: Duration,
+    /// How long the server gets to accept the stream's token.
+    pub ready_timeout: Duration,
+    /// A stream that delivers nothing (not even the server's 30 s pings) for
+    /// this long is dead: reconnect.
+    pub stream_idle: Duration,
+}
+
+impl Default for Timing {
+    fn default() -> Self {
+        Timing {
+            push_quiet: Duration::from_secs(1),
+            poll_interval: Duration::from_secs(60),
+            backoff_initial: Duration::from_secs(1),
+            backoff_max: Duration::from_secs(300),
+            ready_timeout: Duration::from_secs(10),
+            stream_idle: Duration::from_secs(75),
+        }
+    }
+}
+
+/// What the app shows for a server or one of its vaults.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum SyncState {
+    Synced,
+    Syncing,
+    /// "Can't reach `<host>`": edits queue and go out later.
+    Offline {
+        host: String,
+    },
+    /// "Sign in again": the session was refused; queued edits are kept.
+    SignedOut,
+    /// "Update Halo to keep syncing": the server speaks a newer major API.
+    UpdateRequired {
+        server: ApiVersion,
+    },
+    /// A local problem that keeps sync from working (the rotated sign-in
+    /// couldn't be saved to the Keychain); retried, `message` is for the user.
+    Error {
+        message: String,
+    },
+}
+
+/// Receives state changes, on the sync runtime. Implementations must not block.
+pub trait SyncObserver: Send + Sync {
+    /// The server-wide state (the stream, sign-in, the API version) changed.
+    fn server_state(&self, state: SyncState);
+    fn vault_state(&self, vault: Uuid, state: SyncState);
+    /// The vault was deleted on the server or access to it was removed. Its
+    /// worker has stopped; the local copy is untouched.
+    fn vault_gone(&self, vault: Uuid);
+}
+
+struct Worker {
+    engine: Arc<dyn Engine>,
+    pull: Arc<Notify>,
+    push: Arc<Notify>,
+    task: JoinHandle<()>,
+}
+
+struct Shared {
+    session: Arc<Session>,
+    observer: Arc<dyn SyncObserver>,
+    timing: Timing,
+    runtime: Handle,
+    host: String,
+    workers: Mutex<HashMap<Uuid, Worker>>,
+    /// Signed out or update required: no more network calls.
+    halted: Mutex<Option<SyncState>>,
+    server_state: Mutex<SyncState>,
+    vault_states: Mutex<HashMap<Uuid, SyncState>>,
+    /// Vaults reported gone: later pokes for them are ignored.
+    gone: Mutex<Vec<Uuid>>,
+}
+
+fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
+}
+
+impl Shared {
+    fn halted(&self) -> Option<SyncState> {
+        lock(&self.halted).clone()
+    }
+
+    fn set_server_state(&self, state: SyncState) {
+        let changed = {
+            let mut current = lock(&self.server_state);
+            let changed = *current != state;
+            *current = state.clone();
+            changed
+        };
+        if changed {
+            self.observer.server_state(state);
+        }
+    }
+
+    fn set_vault_state(&self, vault: Uuid, state: SyncState) {
+        let changed = lock(&self.vault_states).insert(vault, state.clone()) != Some(state.clone());
+        if changed {
+            self.observer.vault_state(vault, state);
+        }
+    }
+
+    /// Stops all network work: the session was refused or the API is too new.
+    fn halt(&self, state: SyncState) {
+        {
+            let mut halted = lock(&self.halted);
+            if halted.is_some() {
+                return;
+            }
+            *halted = Some(state.clone());
+        }
+        self.set_server_state(state.clone());
+        let vaults: Vec<Uuid> = lock(&self.workers).keys().copied().collect();
+        for vault in vaults {
+            self.set_vault_state(vault, state.clone());
+        }
+    }
+
+    fn pull_all(&self) {
+        for w in lock(&self.workers).values() {
+            w.pull.notify_one();
+        }
+    }
+
+    fn poke(&self, vault: Uuid) {
+        if lock(&self.gone).contains(&vault) {
+            return;
+        }
+        if let Some(w) = lock(&self.workers).get(&vault) {
+            w.pull.notify_one();
+        }
+    }
+
+    fn gone(&self, vault: Uuid) {
+        {
+            let mut gone = lock(&self.gone);
+            if gone.contains(&vault) {
+                return;
+            }
+            gone.push(vault);
+        }
+        if let Some(w) = lock(&self.workers).remove(&vault) {
+            w.task.abort();
+        }
+        lock(&self.vault_states).remove(&vault);
+        self.observer.vault_gone(vault);
+    }
+
+    /// Maps a failed pull or push onto the vault's (and server's) state.
+    fn failed(&self, vault: Uuid, e: SyncError) {
+        match e {
+            SyncError::VaultGone => self.gone(vault),
+            SyncError::Client(ClientError::SignedOut(_)) => self.halt(SyncState::SignedOut),
+            SyncError::Client(ClientError::UpdateRequired(server)) => {
+                self.halt(SyncState::UpdateRequired { server })
+            }
+            SyncError::Client(ClientError::Unreachable(_) | ClientError::Certificate(_)) => self
+                .set_vault_state(
+                    vault,
+                    SyncState::Offline {
+                        host: self.host.clone(),
+                    },
+                ),
+            SyncError::Client(ClientError::Persist(_)) => {
+                let state = SyncState::Error {
+                    message: "Halo couldn't save the server sign-in on this device.".into(),
+                };
+                self.set_server_state(state.clone());
+                self.set_vault_state(vault, state);
+            }
+            // A server error or a local storage problem: retried with backoff;
+            // the last state stands.
+            SyncError::Client(_) | SyncError::Engine(_) => {}
+        }
+    }
+
+    /// Pulls (optionally) and pushes; true when it worked or there is no
+    /// point retrying (halted, gone).
+    async fn sync_vault(&self, vault: Uuid, engine: &dyn Engine, pulling: bool) -> bool {
+        if self.halted().is_some() {
+            return true;
+        }
+        self.set_vault_state(vault, SyncState::Syncing);
+        let result = async {
+            if pulling {
+                pull(&self.session, vault, engine).await?;
+            }
+            push(&self.session, vault, engine).await?;
+            Ok::<(), SyncError>(())
+        }
+        .await;
+        match result {
+            Ok(()) => {
+                self.set_vault_state(vault, SyncState::Synced);
+                true
+            }
+            Err(e) => {
+                self.failed(vault, e);
+                self.halted().is_some() || lock(&self.gone).contains(&vault)
+            }
+        }
+    }
+}
+
+/// Runs one vault: a pull (then push) on every poke, a push after edits
+/// settle, and after a failure another try with backoff (even while the
+/// stream is up and no poke comes).
+async fn vault_worker(
+    shared: Arc<Shared>,
+    vault: Uuid,
+    engine: Arc<dyn Engine>,
+    pull_signal: Arc<Notify>,
+    push_signal: Arc<Notify>,
+) {
+    let timing = shared.timing;
+    let mut retry: Option<Duration> = None;
+    loop {
+        let wait = retry.unwrap_or(Duration::from_secs(86_400));
+        let ok = tokio::select! {
+            // Pulls first: a push never goes out on a base older than a poke.
+            biased;
+            _ = pull_signal.notified() => {
+                shared.sync_vault(vault, engine.as_ref(), true).await
+            }
+            _ = push_signal.notified() => {
+                // Wait for a quiet period: each new edit restarts it.
+                while timeout(timing.push_quiet, push_signal.notified()).await.is_ok() {}
+                shared.sync_vault(vault, engine.as_ref(), false).await
+            }
+            _ = tokio::time::sleep(wait), if retry.is_some() => {
+                shared.sync_vault(vault, engine.as_ref(), true).await
+            }
+        };
+        retry = if ok {
+            None
+        } else {
+            Some(match retry {
+                None => timing.backoff_initial,
+                Some(d) => (d * 2).min(timing.backoff_max),
+            })
+        };
+    }
+}
+
+/// Why a stream session ended.
+enum StreamEnd {
+    /// Dropped or failed: reconnect after the backoff.
+    Lost,
+    /// The access token was refused: refresh and reconnect at once.
+    TokenRefused,
+    /// Signed out or update required: stop.
+    Halted,
+}
+
+async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
+    let access = match shared.session.access().await {
+        Ok(a) => a,
+        Err(ClientError::SignedOut(_)) => {
+            shared.halt(SyncState::SignedOut);
+            return StreamEnd::Halted;
+        }
+        Err(ClientError::UpdateRequired(server)) => {
+            shared.halt(SyncState::UpdateRequired { server });
+            return StreamEnd::Halted;
+        }
+        Err(_) => return StreamEnd::Lost,
+    };
+    let url = shared.session.api().url().clone();
+    let Ok(io) = connect(&url, shared.timing.ready_timeout).await else {
+        return StreamEnd::Lost;
+    };
+    let Ok(request) = url.stream_url().into_client_request() else {
+        return StreamEnd::Lost;
+    };
+    let handshake = timeout(
+        shared.timing.ready_timeout,
+        tokio_tungstenite::client_async(request, io),
+    )
+    .await;
+    let mut ws = match handshake {
+        Ok(Ok((ws, response))) => {
+            let server = response
+                .headers()
+                .get(halo_server_api::API_VERSION_HEADER)
+                .and_then(|v| v.to_str().ok())
+                .and_then(|v| v.parse::<ApiVersion>().ok());
+            if let Some(server) = server {
+                if !halo_server_api::API_VERSION.is_compatible_with(server) {
+                    shared.halt(SyncState::UpdateRequired { server });
+                    return StreamEnd::Halted;
+                }
+            }
+            ws
+        }
+        _ => return StreamEnd::Lost,
+    };
+    let auth = StreamAuth {
+        access: access.to_string(),
+    };
+    let Ok(text) = serde_json::to_string(&auth) else {
+        return StreamEnd::Lost;
+    };
+    if ws.send(Message::text(text)).await.is_err() {
+        return StreamEnd::Lost;
+    }
+    let mut ready = false;
+    let deadline = Instant::now() + shared.timing.ready_timeout;
+    loop {
+        // Even the server's pings count: silence this long means a dead socket.
+        let until = if ready {
+            Instant::now() + shared.timing.stream_idle
+        } else {
+            deadline
+        };
+        let next = match tokio::time::timeout_at(until, ws.next()).await {
+            Ok(next) => next,
+            Err(_) => return StreamEnd::Lost,
+        };
+        let text = match next {
+            Some(Ok(Message::Text(text))) => text,
+            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return StreamEnd::Lost,
+            Some(Ok(_)) => continue,
+        };
+        let Ok(event) = serde_json::from_str::<StreamEvent>(text.as_str()) else {
+            continue;
+        };
+        match event {
+            StreamEvent::Ready { .. } => {
+                ready = true;
+                *connected = true;
+                shared.set_server_state(SyncState::Synced);
+                // Catch up on anything missed while disconnected.
+                shared.pull_all();
+            }
+            StreamEvent::Changed { changed, .. } => shared.poke(changed),
+            StreamEvent::VaultGone { vault_gone } => shared.gone(vault_gone),
+            StreamEvent::SignedOut { signed_out } => {
+                if signed_out == SignOutReason::InvalidToken {
+                    // The access token expired (or was never accepted): renew it.
+                    return match shared.session.refresh_after(&access).await {
+                        Ok(_) => StreamEnd::TokenRefused,
+                        Err(ClientError::SignedOut(_)) => {
+                            shared.halt(SyncState::SignedOut);
+                            StreamEnd::Halted
+                        }
+                        Err(_) => StreamEnd::Lost,
+                    };
+                }
+                let code = match signed_out {
+                    SignOutReason::Disabled => ErrorCode::UserDisabled,
+                    _ => ErrorCode::DeviceRevoked,
+                };
+                shared.session.mark_signed_out(Some(code)).await;
+                shared.halt(SyncState::SignedOut);
+                return StreamEnd::Halted;
+            }
+        }
+    }
+}
+
+/// Keeps the stream up; while it is down, polls every vault and retries
+/// with exponential backoff.
+async fn stream_loop(shared: Arc<Shared>) {
+    let timing = shared.timing;
+    let mut backoff = timing.backoff_initial;
+    let mut refused_in_a_row = 0;
+    loop {
+        if shared.halted().is_some() {
+            return;
+        }
+        let mut connected = false;
+        let end = stream_session(&shared, &mut connected).await;
+        if connected {
+            // A session that got going resets both counters.
+            backoff = timing.backoff_initial;
+            refused_in_a_row = 0;
+        }
+        match end {
+            StreamEnd::Halted => return,
+            StreamEnd::TokenRefused if refused_in_a_row < 3 => {
+                refused_in_a_row += 1;
+                continue;
+            }
+            StreamEnd::TokenRefused | StreamEnd::Lost => {}
+        }
+        if shared.halted().is_some() {
+            return;
+        }
+        shared.set_server_state(SyncState::Offline {
+            host: shared.host.clone(),
+        });
+        // Down: poll on schedule until the next reconnect attempt.
+        let reconnect_at = Instant::now() + backoff;
+        let mut next_poll = Instant::now();
+        while next_poll < reconnect_at {
+            sleep_until(next_poll).await;
+            shared.pull_all();
+            next_poll += timing.poll_interval;
+        }
+        sleep_until(reconnect_at).await;
+        backoff = (backoff * 2).min(timing.backoff_max);
+    }
+}
+
+/// Sync for one server and the vaults added to it. Dropping it (or
+/// [`ServerSync::stop`]) stops every task.
+pub struct ServerSync {
+    shared: Arc<Shared>,
+    stream: JoinHandle<()>,
+}
+
+impl ServerSync {
+    /// Starts the stream on `runtime`. Vaults sync once added.
+    pub fn start(
+        runtime: &Handle,
+        session: Arc<Session>,
+        observer: Arc<dyn SyncObserver>,
+        timing: Timing,
+    ) -> ServerSync {
+        let host = session.api().url().host().to_owned();
+        let shared = Arc::new(Shared {
+            session,
+            observer,
+            timing,
+            runtime: runtime.clone(),
+            host,
+            workers: Mutex::new(HashMap::new()),
+            halted: Mutex::new(None),
+            server_state: Mutex::new(SyncState::Syncing),
+            vault_states: Mutex::new(HashMap::new()),
+            gone: Mutex::new(Vec::new()),
+        });
+        let stream = runtime.spawn(stream_loop(shared.clone()));
+        ServerSync { shared, stream }
+    }
+
+    pub fn session(&self) -> &Arc<Session> {
+        &self.shared.session
+    }
+
+    /// Starts syncing `vault` through `engine`: a pull and push right away.
+    /// Adding a vault again replaces its engine.
+    pub fn add_vault(&self, vault: Uuid, engine: Arc<dyn Engine>) {
+        lock(&self.shared.gone).retain(|v| *v != vault);
+        let pull = Arc::new(Notify::new());
+        let push = Arc::new(Notify::new());
+        let task = self.shared.runtime.spawn(vault_worker(
+            self.shared.clone(),
+            vault,
+            engine.clone(),
+            pull.clone(),
+            push.clone(),
+        ));
+        pull.notify_one();
+        if let Some(old) = lock(&self.shared.workers).insert(
+            vault,
+            Worker {
+                engine,
+                pull,
+                push,
+                task,
+            },
+        ) {
+            old.task.abort();
+        }
+    }
+
+    /// Stops syncing `vault` (the local copy and its sync state stay).
+    pub fn remove_vault(&self, vault: Uuid) {
+        if let Some(w) = lock(&self.shared.workers).remove(&vault) {
+            w.task.abort();
+        }
+        lock(&self.shared.vault_states).remove(&vault);
+    }
+
+    pub fn vaults(&self) -> Vec<Uuid> {
+        lock(&self.shared.workers).keys().copied().collect()
+    }
+
+    /// The engine syncing `vault`, if it is added.
+    pub fn engine(&self, vault: Uuid) -> Option<Arc<dyn Engine>> {
+        lock(&self.shared.workers)
+            .get(&vault)
+            .map(|w| w.engine.clone())
+    }
+
+    /// The vault's outbox changed: push once edits settle.
+    pub fn local_change(&self, vault: Uuid) {
+        if let Some(w) = lock(&self.shared.workers).get(&vault) {
+            w.push.notify_one();
+        }
+    }
+
+    /// Pull and push now (`None`: every vault).
+    pub fn sync_now(&self, vault: Option<Uuid>) {
+        match vault {
+            Some(v) => self.shared.poke(v),
+            None => self.shared.pull_all(),
+        }
+    }
+
+    pub fn state(&self) -> SyncState {
+        lock(&self.shared.server_state).clone()
+    }
+
+    /// The vault's state; `None` when it isn't added.
+    pub fn vault_state(&self, vault: Uuid) -> Option<SyncState> {
+        if !lock(&self.shared.workers).contains_key(&vault) {
+            return None;
+        }
+        Some(
+            lock(&self.shared.vault_states)
+                .get(&vault)
+                .cloned()
+                .unwrap_or(SyncState::Syncing),
+        )
+    }
+
+    /// Signed out or update required: nothing syncs until a new `ServerSync`.
+    pub fn halted(&self) -> Option<SyncState> {
+        self.shared.halted()
+    }
+
+    /// Stops the stream and every vault worker.
+    pub fn stop(&self) {
+        self.stream.abort();
+        for (_, w) in lock(&self.shared.workers).drain() {
+            w.task.abort();
+        }
+    }
+}
+
+impl Drop for ServerSync {
+    fn drop(&mut self) {
+        self.stop();
+    }
+}
diff --git a/crates/sync-http/src/lib.rs b/crates/sync-http/src/lib.rs
index 8c5441b..f1b6729 100644
--- a/crates/sync-http/src/lib.rs
+++ b/crates/sync-http/src/lib.rs
@@ -6,6 +6,7 @@
 
 mod api;
 mod auth;
+mod driver;
 mod engine;
 mod error;
 mod loops;
@@ -14,6 +15,7 @@ mod url;
 
 pub use api::{ApiClient, REQUEST_TIMEOUT};
 pub use auth::{RefreshTiming, Session, TokenSink};
+pub use driver::{ServerSync, SyncObserver, SyncState, Timing};
 pub use engine::{
     seq_to_version, version_to_seq, Engine, EngineError, Incoming, Outgoing, ServerState,
 };
diff --git a/crates/sync-http/src/transport.rs b/crates/sync-http/src/transport.rs
index f32d0a7..fdb5b98 100644
--- a/crates/sync-http/src/transport.rs
+++ b/crates/sync-http/src/transport.rs
@@ -6,6 +6,7 @@
 use std::sync::Arc;
 use std::time::Duration;
 
+use socket2::{SockRef, TcpKeepalive};
 use tokio::io::{AsyncRead, AsyncWrite};
 use tokio::net::TcpStream;
 use tokio_rustls::rustls::crypto::ring;
@@ -49,6 +50,12 @@ async fn connect_inner(url: &ServerUrl) -> Result<BoxIo, ClientError> {
         .await
         .map_err(|e| ClientError::Unreachable(format!("{:?}", e.kind())))?;
     let _ = tcp.set_nodelay(true);
+    // A peer that vanished shows up within about a minute even when idle.
+    let keepalive = TcpKeepalive::new()
+        .with_time(Duration::from_secs(30))
+        .with_interval(Duration::from_secs(10))
+        .with_retries(3);
+    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
     if !url.is_tls() {
         return Ok(Box::new(tcp));
     }
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
index baca712..720fc44 100644
--- a/crates/sync-http/tests/common/mod.rs
+++ b/crates/sync-http/tests/common/mod.rs
@@ -253,3 +253,124 @@ pub async fn create_vault(server: &TestServer, access: &str) -> Uuid {
         .unwrap();
     id
 }
+
+/// Records every state the driver reports.
+#[derive(Default)]
+pub struct Observer {
+    pub server: Mutex<Vec<halo_sync_http::SyncState>>,
+    pub vaults: Mutex<Vec<(Uuid, halo_sync_http::SyncState)>>,
+    pub gone: Mutex<Vec<Uuid>>,
+}
+
+impl halo_sync_http::SyncObserver for Observer {
+    fn server_state(&self, state: halo_sync_http::SyncState) {
+        self.server.lock().unwrap().push(state);
+    }
+    fn vault_state(&self, vault: Uuid, state: halo_sync_http::SyncState) {
+        self.vaults.lock().unwrap().push((vault, state));
+    }
+    fn vault_gone(&self, vault: Uuid) {
+        self.gone.lock().unwrap().push(vault);
+    }
+}
+
+impl Observer {
+    pub fn last_server(&self) -> Option<halo_sync_http::SyncState> {
+        self.server.lock().unwrap().last().cloned()
+    }
+}
+
+/// Waits up to 10 s for `cond`.
+pub async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
+    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
+    while !cond() {
+        assert!(
+            tokio::time::Instant::now() < deadline,
+            "timed out waiting for {what}"
+        );
+        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
+    }
+}
+
+/// Fast timings for tests.
+pub fn quick() -> halo_sync_http::Timing {
+    use std::time::Duration;
+    halo_sync_http::Timing {
+        push_quiet: Duration::from_millis(100),
+        poll_interval: Duration::from_millis(300),
+        backoff_initial: Duration::from_millis(100),
+        backoff_max: Duration::from_millis(400),
+        ready_timeout: Duration::from_secs(5),
+        stream_idle: Duration::from_secs(5),
+    }
+}
+
+/// A TCP proxy in front of the server that can refuse WebSocket upgrades
+/// and cut open connections (a dropped stream), while plain requests pass.
+pub struct Proxy {
+    pub url: String,
+    block_ws: Arc<std::sync::atomic::AtomicBool>,
+    conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
+    accept: tokio::task::JoinHandle<()>,
+}
+
+impl Proxy {
+    pub async fn start(upstream: std::net::SocketAddr) -> Proxy {
+        use std::sync::atomic::Ordering;
+        use tokio::io::{AsyncReadExt, AsyncWriteExt};
+        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+        let url = format!("http://{}", listener.local_addr().unwrap());
+        let block_ws = Arc::new(std::sync::atomic::AtomicBool::new(false));
+        let conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::default();
+        let (b, c) = (block_ws.clone(), conns.clone());
+        let accept = tokio::spawn(async move {
+            while let Ok((mut down, _)) = listener.accept().await {
+                let b = b.clone();
+                let task = tokio::spawn(async move {
+                    let mut buf = vec![0u8; 8192];
+                    let Ok(n) = down.read(&mut buf).await else {
+                        return;
+                    };
+                    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
+                    if b.load(Ordering::SeqCst) && head.contains("upgrade: websocket") {
+                        return;
+                    }
+                    let Ok(mut up) = tokio::net::TcpStream::connect(upstream).await else {
+                        return;
+                    };
+                    if up.write_all(&buf[..n]).await.is_err() {
+                        return;
+                    }
+                    let _ = tokio::io::copy_bidirectional(&mut down, &mut up).await;
+                });
+                c.lock().unwrap().push(task);
+            }
+        });
+        Proxy {
+            url,
+            block_ws,
+            conns,
+            accept,
+        }
+    }
+
+    /// Drops every open connection and refuses new streams.
+    pub fn cut_streams(&self) {
+        self.block_ws
+            .store(true, std::sync::atomic::Ordering::SeqCst);
+        for t in self.conns.lock().unwrap().drain(..) {
+            t.abort();
+        }
+    }
+
+    pub fn allow_streams(&self) {
+        self.block_ws
+            .store(false, std::sync::atomic::Ordering::SeqCst);
+    }
+}
+
+impl Drop for Proxy {
+    fn drop(&mut self) {
+        self.accept.abort();
+    }
+}
diff --git a/crates/sync-http/tests/driver.rs b/crates/sync-http/tests/driver.rs
new file mode 100644
index 0000000..1806a46
--- /dev/null
+++ b/crates/sync-http/tests/driver.rs
@@ -0,0 +1,320 @@
+//! The per-server driver: pokes, debounced pushes, the polling fallback,
+//! reconnects and the stop states, against an in-process server.
+
+mod common;
+
+use std::sync::Arc;
+
+use common::{
+    create_vault, eventually, quick, session, sign_in, FakeEngine, Observer, Proxy, Sink,
+};
+use halo_server::testing::TestServer;
+use halo_sync_http::{ApiClient, Engine, ServerSync, ServerUrl, Session, SyncState};
+use tokio::runtime::Handle;
+
+fn start(session: Arc<Session>, observer: &Arc<Observer>) -> ServerSync {
+    ServerSync::start(&Handle::current(), session, observer.clone(), quick())
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn pokes_pull_and_local_edits_push_after_a_quiet_period() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let (phone, _) = session(&server, &ada, "iPhone").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let (a, b) = (
+        Arc::new(FakeEngine::default()),
+        Arc::new(FakeEngine::default()),
+    );
+    let (oa, ob) = (Arc::new(Observer::default()), Arc::new(Observer::default()));
+    let sa = start(mac, &oa);
+    let sb = start(phone, &ob);
+    sa.add_vault(vault, a.clone());
+    sb.add_vault(vault, b.clone());
+    eventually("both streams ready", || {
+        sa.state() == SyncState::Synced && sb.state() == SyncState::Synced
+    })
+    .await;
+
+    for n in 0..5 {
+        a.edit("r1", format!("draft {n}").as_bytes());
+        sa.local_change(vault);
+    }
+    // One push after the edits settle; the poke makes the phone pull.
+    eventually("the phone has the last draft", || {
+        b.envelope("r1").as_deref() == Some(&b"draft 4"[..])
+    })
+    .await;
+    assert_eq!(a.pending_count(), 0);
+    assert_eq!(sa.vault_state(vault), Some(SyncState::Synced));
+
+    b.edit("r2", b"from the phone");
+    sb.local_change(vault);
+    eventually("the Mac has the phone's edit", || {
+        a.envelope("r2").is_some()
+    })
+    .await;
+    let vault_states = oa.vaults.lock().unwrap().clone();
+    assert!(vault_states.contains(&(vault, SyncState::Syncing)));
+    sa.stop();
+    sb.stop();
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_dropped_stream_falls_back_to_polling_then_reconnects() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let proxy = Proxy::start(server.addr).await;
+    let resp = sign_in(&server, &ada, "iPhone").await;
+    let via_proxy = ApiClient::new(ServerUrl::parse(&proxy.url).unwrap());
+    let phone = Arc::new(Session::signed_in(
+        via_proxy,
+        &resp,
+        Arc::new(Sink::default()),
+    ));
+    let (mac, mac_resp) = session(&server, &ada, "Mac").await;
+    let vault = create_vault(&server, &mac_resp.access).await;
+    let (a, b) = (
+        Arc::new(FakeEngine::default()),
+        Arc::new(FakeEngine::default()),
+    );
+    let ob = Arc::new(Observer::default());
+    let sb = start(phone, &ob);
+    sb.add_vault(vault, b.clone());
+    eventually("stream ready", || sb.state() == SyncState::Synced).await;
+
+    proxy.cut_streams();
+    eventually("offline", || {
+        matches!(sb.state(), SyncState::Offline { .. })
+    })
+    .await;
+    assert_eq!(
+        sb.state(),
+        SyncState::Offline {
+            host: "127.0.0.1".into()
+        }
+    );
+    // No stream, so no poke: the 300 ms poll still brings the change.
+    a.edit("r1", b"while the stream is down");
+    halo_sync_http::push(&mac, vault, a.as_ref()).await.unwrap();
+    eventually("polled", || b.envelope("r1").is_some()).await;
+
+    proxy.allow_streams();
+    eventually("reconnected", || sb.state() == SyncState::Synced).await;
+    a.edit("r2", b"after");
+    halo_sync_http::push(&mac, vault, a.as_ref()).await.unwrap();
+    eventually("poked again", || b.envelope("r2").is_some()).await;
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_revoked_device_stops_with_signed_out() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let a = Arc::new(FakeEngine::default());
+    let oa = Arc::new(Observer::default());
+    let sa = start(mac.clone(), &oa);
+    sa.add_vault(vault, a.clone());
+    eventually("ready", || sa.state() == SyncState::Synced).await;
+    halo_server::admin::revoke_device(&server.state, resp.device_id)
+        .await
+        .unwrap();
+    eventually("signed out", || sa.state() == SyncState::SignedOut).await;
+    assert_eq!(sa.halted(), Some(SyncState::SignedOut));
+    assert!(mac.is_signed_out().await);
+    // Edits stay queued.
+    a.edit("r1", b"kept");
+    sa.local_change(vault);
+    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
+    assert_eq!(a.pending_count(), 1);
+    assert_eq!(sa.vault_state(vault), Some(SyncState::SignedOut));
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn an_idle_device_is_signed_out_at_its_next_refresh() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada, "Mac").await;
+    let mac = Arc::new(Session::resume(
+        common::client(&server),
+        resp.refresh.clone(),
+        Arc::new(Sink::default()),
+    ));
+    let vault = create_vault(&server, &resp.access).await;
+    server.clock.advance(31 * 86_400);
+    let oa = Arc::new(Observer::default());
+    let sa = start(mac, &oa);
+    sa.add_vault(vault, Arc::new(FakeEngine::default()));
+    eventually("signed out", || sa.state() == SyncState::SignedOut).await;
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_deleted_vault_is_reported_gone_once() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let oa = Arc::new(Observer::default());
+    let sa = start(mac, &oa);
+    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::default());
+    sa.add_vault(vault, engine);
+    eventually("ready", || sa.state() == SyncState::Synced).await;
+    halo_server::admin::delete_vault(&server.state, vault)
+        .await
+        .unwrap();
+    eventually("gone", || !oa.gone.lock().unwrap().is_empty()).await;
+    sa.sync_now(Some(vault));
+    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
+    assert_eq!(oa.gone.lock().unwrap().clone(), vec![vault]);
+    assert_eq!(sa.vault_state(vault), None);
+    assert!(sa.vaults().is_empty());
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_newer_server_pauses_with_update_required() {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let addr = listener.local_addr().unwrap();
+    tokio::spawn(async move {
+        while let Ok((mut s, _)) = listener.accept().await {
+            tokio::spawn(async move {
+                let mut buf = [0u8; 4096];
+                let _ = s.read(&mut buf).await;
+                let _ = s
+                    .write_all(
+                        b"HTTP/1.1 400 Bad Request\r\nHalo-Api: 2.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
+                    )
+                    .await;
+            });
+        }
+    });
+    let api = ApiClient::new(ServerUrl::parse(&format!("http://{addr}")).unwrap());
+    let session = Arc::new(Session::resume(api, "r".into(), Arc::new(Sink::default())));
+    let o = Arc::new(Observer::default());
+    let s = start(session, &o);
+    eventually("paused", || {
+        matches!(s.state(), SyncState::UpdateRequired { .. })
+    })
+    .await;
+    assert!(matches!(
+        s.halted(),
+        Some(SyncState::UpdateRequired { server }) if server.major == 2
+    ));
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_silent_stream_is_dropped_and_reopened() {
+    use futures_util::{SinkExt, StreamExt};
+    use std::sync::atomic::{AtomicUsize, Ordering};
+    use tokio_tungstenite::tungstenite::Message;
+    // A stream endpoint that accepts the token, says ready, then goes silent.
+    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let addr = listener.local_addr().unwrap();
+    let opened = Arc::new(AtomicUsize::new(0));
+    let count = opened.clone();
+    tokio::spawn(async move {
+        while let Ok((tcp, _)) = listener.accept().await {
+            count.fetch_add(1, Ordering::SeqCst);
+            tokio::spawn(async move {
+                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else {
+                    return;
+                };
+                let _ = ws.next().await;
+                let _ = ws.send(Message::text(r#"{"ready":true}"#)).await;
+                // Never reads again, so not even pings are answered; never sends.
+                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
+                drop(ws);
+            });
+        }
+    });
+    let api = ApiClient::new(ServerUrl::parse(&format!("http://{addr}")).unwrap());
+    let resp = halo_server_api::SignInResponse {
+        device_id: uuid::Uuid::new_v4(),
+        user_id: uuid::Uuid::new_v4(),
+        refresh: "r".into(),
+        access: "a".into(),
+        expires_at: 0,
+        settings: halo_server_api::SessionSettings {
+            access_ttl_secs: 3600,
+            idle_limit_days: None,
+            passphrase_every_days: None,
+        },
+        has_keypair: true,
+    };
+    let session = Arc::new(Session::signed_in(api, &resp, Arc::new(Sink::default())));
+    let o = Arc::new(Observer::default());
+    let timing = halo_sync_http::Timing {
+        stream_idle: std::time::Duration::from_millis(300),
+        ..quick()
+    };
+    let s = ServerSync::start(&Handle::current(), session, o.clone(), timing);
+    eventually("reconnected after silence", || {
+        opened.load(Ordering::SeqCst) >= 3
+    })
+    .await;
+    let states = o.server.lock().unwrap().clone();
+    assert!(states.contains(&SyncState::Synced));
+    assert!(states
+        .iter()
+        .any(|s| matches!(s, SyncState::Offline { .. })));
+    s.stop();
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_failed_sync_is_retried_without_a_poke() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let (mac, resp) = session(&server, &ada, "Mac").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let a = Arc::new(FakeEngine::default());
+    let oa = Arc::new(Observer::default());
+    let sa = start(mac, &oa);
+    sa.add_vault(vault, a.clone());
+    eventually("ready", || sa.state() == SyncState::Synced).await;
+    a.inner.lock().unwrap().fail = true;
+    a.edit("r1", b"x");
+    sa.local_change(vault);
+    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
+    assert_eq!(a.pending_count(), 1);
+    // The engine recovers; nothing pokes the worker, its retry sends it.
+    a.inner.lock().unwrap().fail = false;
+    eventually("retried", || a.pending_count() == 0).await;
+}
+
+/// A sink that always fails.
+struct BrokenSink;
+impl halo_sync_http::TokenSink for BrokenSink {
+    fn save_refresh_token(&self, _: &str) -> Result<(), String> {
+        Err("keychain unavailable".into())
+    }
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn a_token_that_cant_be_saved_shows_as_an_error() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = sign_in(&server, &ada, "Mac").await;
+    let vault = create_vault(&server, &resp.access).await;
+    let mac = Arc::new(Session::signed_in(
+        common::client(&server),
+        &resp,
+        Arc::new(BrokenSink),
+    ));
+    // The access token has expired on the server: the next call refreshes.
+    server.clock.advance(2 * 3600);
+    let oa = Arc::new(Observer::default());
+    let sa = start(mac, &oa);
+    sa.add_vault(vault, Arc::new(FakeEngine::default()));
+    eventually("error shown", || {
+        matches!(sa.vault_state(vault), Some(SyncState::Error { .. }))
+    })
+    .await;
+    assert!(oa
+        .server
+        .lock()
+        .unwrap()
+        .iter()
+        .any(|s| matches!(s, SyncState::Error { .. })));
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock crates/sync-http/Cargo.toml crates/sync-http/src/driver.rs crates/sync-http/src/lib.rs crates/sync-http/src/transport.rs crates/sync-http/tests/common/mod.rs crates/sync-http/tests/driver.rs
git commit -m "$(cat <<'MSG'
feat(server): add the per-server sync driver with stream, backoff and polling

ServerSync keeps one /stream WebSocket per server (reconnect backoff 1 s
doubling to 5 min, polling every 60 s while down, a socket silent for 75 s
and TCP keepalive count as dropped), runs a worker per vault that pulls on
pokes (pulls first), pushes after 1 s of quiet and retries a failed sync
with backoff, and reports Synced, Syncing, Offline, SignedOut,
UpdateRequired and Error plus vault_gone.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 5: feat(server): add the Server vault kind and grant-based unlock to the FFI

**Files:**
- Modify: `Cargo.lock`
- Modify: `crates/ffi/Cargo.toml`
- Modify: `crates/ffi/src/halo_core.rs`
- Modify: `crates/ffi/src/lib.rs`
- Modify: `crates/ffi/src/registry.rs`
- Create: `crates/ffi/src/server_vault.rs`
- Modify: `crates/ffi/src/sync.rs`

**Interfaces:**
- Consumes: VaultHeader::for_server_vault, open_vault_key, halo_sync_http::Engine, SyncEngine methods. Produces (halo-ffi): `VaultKind::Server { url: String, account_id: String }` (VaultKind is now Clone + Hash, not Copy; serde `{"server":{"url","account_id"}}`; vaults.json written as version 2 only while a server entry exists, else 1; old files read unchanged); pub(crate) `VaultRegistry::{entry(&str), entry_for_vault(Uuid) -> Option<VaultEntry>, add_server_entry(vault_id, url, account_id, name) -> VaultEntry (entry id = vault id unless taken), switch_to_server(id, url, account_id) -> VaultEntry, server_entries(account_id) -> Vec<VaultEntry>, root(), kdf()}`; pub(crate) `HaloCore::{create_server_vault(vault_id, VaultKey, grant: &[u8], user_id), save_server_grant(grant, user_id), unlock_with_grant(&UserKeyPair) -> KeyHandoff, vault_key() -> VaultKey, set_server_hook(Option<Arc<dyn Fn() + Send + Sync>>), locked_header, install, handoff_and_install}`; meta keys `server_grant`, `server_user`; `HaloCore::unlock_with_passphrase/unlock_with_recovery` refuse a key-check-only header (Invalid); pub(crate) `SyncEngine::{enable_server(label) (snapshot if records, reset, no header upload, account `server:<label>`, phase Active), is_server_mode()}`, `SERVER_ACCOUNT_PREFIX`; pub(crate) `struct ServerEngine { sync: Arc<SyncEngine> }` implementing halo_sync_http::Engine (never sends or takes the vault header record). Dependencies: halo-ffi gains halo-server-api, halo-sync-http, tokio; dev-dep halo-server (test-support). Task-7 items carried `#[allow(dead_code)]` here and lost it in tasks 6 and 7. After review: pub(crate) `SyncEngine::restart_server()` (as `enable_server`, keeping the label; Invalid when not in server mode) backs `ServerEngine::reset`.

**Tests:** A server vault created from a grant is unlocked with a key-check header; passphrase unlock is refused, another key pair is WrongVaultKey, the right one unlocks (also from disk, offline) and hands back the vault key, and a second create is refused. Server mode on an iCloud-enabled vault is Active, snapshots first, queues every record with no version but never the header, ignores a header record from the server, and is undone by disable. Two real cores sync a folder and a rename both ways through the in-process server with the pull/push loops and ServerEngine, with nothing left pending. Registry: an old vaults.json reads unchanged and is rewritten as version 1; a server entry is stored as {server:{url,account_id}} with version 2, reopens, is listed per account, and a repeated vault id gets a fresh folder; an iCloud entry switches to Server in place (same id, order and cached core), entry_for_vault finds it, and a new iCloud vault may then be added. After review: in server mode, a pushed record (version set) is queued again with no version after `Engine::reset`, the engine stays in server mode, and reset fails once sync is off.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 3cc1c0b..a727379 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1598,8 +1598,11 @@ dependencies = [
  "halo-proto-ssh",
  "halo-proxmox-testserver",
  "halo-rdp-testserver",
+ "halo-server",
+ "halo-server-api",
  "halo-session",
  "halo-ssh-testserver",
+ "halo-sync-http",
  "halo-vnc-testserver",
  "rusqlite",
  "serde",
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 2901b28..498bc4f 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -23,6 +23,9 @@ halo-proto-pikvm.workspace = true
 halo-h264.workspace = true
 halo-session.workspace = true
 halo-framebuffer.workspace = true
+halo-server-api.workspace = true
+halo-sync-http.workspace = true
+tokio.workspace = true
 uniffi.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
@@ -40,7 +43,7 @@ halo-rdp-testserver.workspace = true
 halo-proxmox-testserver.workspace = true
 halo-pikvm-testserver.workspace = true
 tempfile.workspace = true
-tokio.workspace = true
+halo-server = { workspace = true, features = ["test-support"] }
 
 [lints]
 workspace = true
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index f2d3f58..4dab9fe 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -120,6 +120,9 @@ pub struct HaloCore {
     /// The certificate `list_proxmox_guests` last saw for each host and port;
     /// `trust_proxmox_certificate` pins only one of these.
     pub(crate) proxmox_seen: Mutex<HashMap<(String, u16), halo_session::CertInfo>>,
+    /// Told when the outbox may have new entries, for server vaults: the
+    /// Rust sync driver pushes them (Swift's listener may be set too).
+    pub(crate) server_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
 }
 
 /// The header changed while a slow header update was running; retryable.
@@ -203,6 +206,7 @@ impl HaloCore {
             data_dir: data_dir.to_path_buf(),
             sync_listener: Mutex::new(None),
             proxmox_seen: Mutex::new(HashMap::new()),
+            server_hook: Mutex::new(None),
         }))
     }
 
@@ -279,6 +283,14 @@ impl HaloCore {
         if let Some(listener) = listener {
             listener.outbox_changed();
         }
+        let hook = self
+            .server_hook
+            .lock()
+            .unwrap_or_else(|e| e.into_inner())
+            .clone();
+        if let Some(hook) = hook {
+            hook();
+        }
     }
 
     pub(crate) fn vault_changed(&self) {
@@ -289,7 +301,7 @@ impl HaloCore {
         });
     }
 
-    fn locked_header(&self) -> Result<VaultHeader, HaloError> {
+    pub(crate) fn locked_header(&self) -> Result<VaultHeader, HaloError> {
         match &self.lock_inner()?.phase {
             Phase::Locked { store, header } => {
                 let bytes = store
@@ -311,7 +323,7 @@ impl HaloCore {
     }
 
     /// Installs a key already verified against `header` and loads the tree.
-    fn install(&self, header: &VaultHeader, key: VaultKey) -> Result<(), HaloError> {
+    pub(crate) fn install(&self, header: &VaultHeader, key: VaultKey) -> Result<(), HaloError> {
         {
             let mut inner = self.lock_inner()?;
             let (store, current) = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
@@ -376,7 +388,7 @@ impl HaloCore {
         Ok(())
     }
 
-    fn handoff_and_install(
+    pub(crate) fn handoff_and_install(
         &self,
         header: &VaultHeader,
         key: VaultKey,
@@ -717,6 +729,7 @@ impl HaloCore {
     pub fn unlock_with_passphrase(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
         let passphrase = Zeroizing::new(passphrase);
         let header = self.locked_header()?;
+        crate::server_vault::refuse_secret_unlock(&header)?;
         let result = header.unlock_with_passphrase(&passphrase);
         drop(passphrase);
         let key = result.map_err(from_header_unlock)?;
@@ -727,6 +740,7 @@ impl HaloCore {
     pub fn unlock_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
         let code = Zeroizing::new(code);
         let header = self.locked_header()?;
+        crate::server_vault::refuse_secret_unlock(&header)?;
         let parsed = RecoveryKey::parse(&code);
         drop(code);
         let recovery = parsed.map_err(HaloError::from_vault)?;
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 5a32ddc..f31d789 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -17,6 +17,9 @@ mod pikvm;
 mod proxmox;
 mod rdp;
 mod registry;
+// Wired into ServerAccount by the next task.
+#[allow(dead_code)]
+mod server_vault;
 mod session;
 mod sync;
 #[cfg(test)]
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
index b26ccc0..559322a 100644
--- a/crates/ffi/src/registry.rs
+++ b/crates/ffi/src/registry.rs
@@ -4,6 +4,8 @@
 //!
 //! ```text
 //! vaults.json                 { "version": 1, "vaults": [{ id, kind, name, order }] }
+//!                             (version 2 once a server vault is listed: older
+//!                             Halos then say "from a newer version" instead of failing)
 //! vaults/<entry id>/          halo.sqlite (+ -wal, -shm), snapshots/, halo.pre-vN.bak
 //! ```
 //!
@@ -40,18 +42,34 @@ use crate::halo_core::{HaloCore, VaultState};
 const REGISTRY_FILE: &str = "vaults.json";
 const VAULTS_DIR: &str = "vaults";
 const DB_FILE: &str = "halo.sqlite";
-const FORMAT_VERSION: u32 = 1;
+const FORMAT_VERSION: u32 = 2;
+/// Written while no server vault is listed, so older versions keep reading the file.
+const FORMAT_VERSION_LOCAL: u32 = 1;
 const DEFAULT_NAME: &str = "Halo";
 /// The entry id for an old install whose database or header can't be read, when
 /// no half-finished move names a folder. Fixed, so a crashed move resumes into
 /// the same folder. Its bytes spell "halo" and "legacy".
 const LEGACY_VAULT_ID: Uuid = Uuid::from_u128(0x6861_6c6f_0000_4000_8000_6c65_6761_6379);
 
-#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
+/// Where a vault syncs. In `vaults.json`: `"icloud"`, `"local"`, or
+/// `{ "server": { "url": ..., "account_id": ... } }`.
+#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
 #[serde(rename_all = "lowercase")]
 pub enum VaultKind {
     Icloud,
     Local,
+    /// Synced with a Halo server. `url` is the normalized server URL;
+    /// `account_id` names the signed-in account (the server's user id).
+    Server {
+        url: String,
+        account_id: String,
+    },
+}
+
+impl VaultKind {
+    pub(crate) fn is_server(&self) -> bool {
+        matches!(self, VaultKind::Server { .. })
+    }
 }
 
 /// What `move_nodes` did once the copy was written.
@@ -129,8 +147,13 @@ fn registry_path(root: &Path) -> PathBuf {
 
 /// Writes `vaults.json` atomically: temp file, fsync, rename, fsync of the folder.
 fn write_registry(root: &Path, entries: &[VaultEntry]) -> Result<(), HaloError> {
+    let version = if entries.iter().any(|e| e.kind.is_server()) {
+        FORMAT_VERSION
+    } else {
+        FORMAT_VERSION_LOCAL
+    };
     let file = RegistryFile {
-        version: FORMAT_VERSION,
+        version,
         vaults: entries.to_vec(),
     };
     let bytes = serde_json::to_vec_pretty(&file).map_err(|_| corrupt_registry())?;
@@ -460,6 +483,110 @@ impl VaultRegistry {
     }
 }
 
+// --- server vaults (spec 2026-11-08 §5) ------------------------------------
+
+// Wired into ServerAccount by the next task.
+#[allow(dead_code)]
+impl VaultRegistry {
+    /// The entry with `id`.
+    pub(crate) fn entry(&self, id: &str) -> Result<VaultEntry, HaloError> {
+        self.state()?
+            .entries
+            .iter()
+            .find(|e| e.id == id)
+            .cloned()
+            .ok_or_else(HaloError::not_found)
+    }
+
+    /// The registered entry whose vault (header id, or entry id before the
+    /// vault exists) is `vault_id`.
+    pub(crate) fn entry_for_vault(&self, vault_id: Uuid) -> Result<Option<VaultEntry>, HaloError> {
+        let mut state = self.state()?;
+        let found = self
+            .header_ids(&mut state)
+            .into_iter()
+            .find(|(_, header)| *header == vault_id)
+            .map(|(id, _)| id);
+        Ok(found.and_then(|id| state.entries.iter().find(|e| e.id == id).cloned()))
+    }
+
+    /// Registers a server vault and its (empty) folder. The entry id is the
+    /// vault id unless that folder name is taken.
+    pub(crate) fn add_server_entry(
+        &self,
+        vault_id: Uuid,
+        url: &str,
+        account_id: &str,
+        name: &str,
+    ) -> Result<VaultEntry, HaloError> {
+        let name = clean_name(name).unwrap_or_else(|_| DEFAULT_NAME.to_owned());
+        let mut state = self.state()?;
+        let id = if state.entries.iter().any(|e| e.id == vault_id.to_string())
+            || vault_dir(&self.root, &vault_id.to_string()).exists()
+        {
+            Uuid::new_v4()
+        } else {
+            vault_id
+        }
+        .to_string();
+        let dir = vault_dir(&self.root, &id);
+        fs::create_dir_all(&dir).map_err(HaloError::io)?;
+        let kind = VaultKind::Server {
+            url: url.to_owned(),
+            account_id: account_id.to_owned(),
+        };
+        match self.push_entry(&mut state, id.clone(), kind, name) {
+            Ok(entry) => Ok(entry),
+            Err(e) => {
+                state.cores.remove(&id);
+                let _ = fs::remove_dir_all(&dir);
+                Err(e)
+            }
+        }
+    }
+
+    /// Switches an entry to a server vault in place (same id, folder, name
+    /// and position), for Move to Server and for converting a moved vault.
+    pub(crate) fn switch_to_server(
+        &self,
+        id: &str,
+        url: &str,
+        account_id: &str,
+    ) -> Result<VaultEntry, HaloError> {
+        let mut state = self.state()?;
+        let mut next = state.entries.clone();
+        let entry = next
+            .iter_mut()
+            .find(|e| e.id == id)
+            .ok_or_else(HaloError::not_found)?;
+        entry.kind = VaultKind::Server {
+            url: url.to_owned(),
+            account_id: account_id.to_owned(),
+        };
+        let switched = entry.clone();
+        self.save(&mut state, next)?;
+        Ok(switched)
+    }
+
+    /// Entries of one server account.
+    pub(crate) fn server_entries(&self, account_id: &str) -> Vec<VaultEntry> {
+        self.vaults()
+            .into_iter()
+            .filter(
+                |e| matches!(&e.kind, VaultKind::Server { account_id: a, .. } if a == account_id),
+            )
+            .collect()
+    }
+
+    pub(crate) fn root(&self) -> &Path {
+        &self.root
+    }
+
+    pub(crate) fn kdf(&self) -> KdfParams {
+        self.kdf
+    }
+}
+
 fn backup_vault_id(path: &str) -> Result<Uuid, HaloError> {
     let header = check_backup(Path::new(path)).map_err(|e| match e {
         halo_core_store::StoreError::TooNew { .. } => {
@@ -1809,4 +1936,74 @@ mod tests {
         );
         assert!(p.to.children(None).unwrap().is_empty());
     }
+
+    #[test]
+    fn old_files_read_unchanged_and_server_entries_bump_the_version() {
+        let dir = tempfile::tempdir().unwrap();
+        let old = r#"{"version":1,"vaults":[{"id":"6b0d4b7e-5d1c-4c47-9a39-6f3d1e1f0a01","kind":"icloud","name":"Home","order":0},{"id":"6b0d4b7e-5d1c-4c47-9a39-6f3d1e1f0a02","kind":"local","name":"Work","order":1}]}"#;
+        std::fs::write(dir.path().join(REGISTRY_FILE), old).unwrap();
+        let reg = open(dir.path());
+        let kinds: Vec<VaultKind> = reg.vaults().into_iter().map(|e| e.kind).collect();
+        assert_eq!(kinds, [VaultKind::Icloud, VaultKind::Local]);
+        reg.rename(
+            "6b0d4b7e-5d1c-4c47-9a39-6f3d1e1f0a02".into(),
+            "Work 2".into(),
+        )
+        .unwrap();
+        let text = std::fs::read_to_string(dir.path().join(REGISTRY_FILE)).unwrap();
+        assert!(text.contains("\"version\": 1"), "{text}");
+
+        let vault = Uuid::new_v4();
+        let entry = reg
+            .add_server_entry(vault, "https://halo.example", "acct-1", "Team")
+            .unwrap();
+        assert_eq!(entry.id, vault.to_string());
+        assert!(vault_dir(dir.path(), &entry.id).is_dir());
+        let text = std::fs::read_to_string(dir.path().join(REGISTRY_FILE)).unwrap();
+        assert!(text.contains("\"version\": 2"), "{text}");
+        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
+        assert_eq!(
+            file["vaults"][2]["kind"],
+            serde_json::json!({ "server": { "url": "https://halo.example", "account_id": "acct-1" } })
+        );
+        let reopened = open(dir.path());
+        assert_eq!(reopened.vaults()[2].kind, entry.kind);
+        assert_eq!(reopened.server_entries("acct-1"), vec![entry.clone()]);
+        assert!(reopened.server_entries("other").is_empty());
+        // The same vault id again gets a fresh folder.
+        let second = reopened
+            .add_server_entry(vault, "https://halo.example", "acct-1", "")
+            .unwrap();
+        assert_ne!(second.id, entry.id);
+        assert_eq!(second.name, DEFAULT_NAME);
+    }
+
+    #[test]
+    fn an_entry_switches_to_server_in_place() {
+        let dir = tempfile::tempdir().unwrap();
+        let reg = open(dir.path());
+        let local = reg.create_local("First".into()).unwrap();
+        let cloud = reg.add_icloud().unwrap();
+        let core = reg.core(cloud.id.clone()).unwrap();
+        core.create_vault("pw".into()).unwrap();
+        let vault_id = core.header_vault_id().unwrap();
+        let switched = reg
+            .switch_to_server(&cloud.id, "https://h.example", "acct")
+            .unwrap();
+        assert_eq!((switched.id.clone(), switched.order), (cloud.id.clone(), 1));
+        assert!(switched.kind.is_server());
+        assert!(Arc::ptr_eq(&reg.core(cloud.id.clone()).unwrap(), &core));
+        assert_eq!(
+            reg.entry_for_vault(vault_id).unwrap(),
+            Some(switched.clone())
+        );
+        assert_eq!(reg.entry(&local.id).unwrap().kind, VaultKind::Local);
+        assert!(reg.entry_for_vault(Uuid::new_v4()).unwrap().is_none());
+        // A second iCloud vault may be added once the first moved away.
+        assert!(reg.add_icloud().is_ok());
+        assert_eq!(
+            kind(reg.switch_to_server("nope", "u", "a")),
+            ErrorKind::NotFound
+        );
+    }
 }
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
new file mode 100644
index 0000000..328d50f
--- /dev/null
+++ b/crates/ffi/src/server_vault.rs
@@ -0,0 +1,455 @@
+//! Server vaults inside one core (spec 2026-11-08 §5.2): no passphrase
+//! header; the vault key comes from the user's grant, sealed to their X25519
+//! key. The grant is cached in the vault's own database (it is sealed, so
+//! that is safe), which lets a server vault unlock offline. The local header
+//! only carries the key check ([`VaultHeader::for_server_vault`]), or is the
+//! old iCloud header for a moved vault.
+//!
+//! [`ServerEngine`] adapts the passive [`SyncEngine`] to `halo-sync-http`'s
+//! [`Engine`] trait. Server vaults never send or take the vault header record.
+
+use std::collections::BTreeMap;
+use std::sync::Arc;
+
+use halo_core_model::Tree;
+use halo_core_store::Repository;
+use halo_core_vault::{derive_cak, open_vault_key, UserKeyPair, VaultHeader, VaultKey};
+use halo_sync_http::{Engine, EngineError, Incoming, Outgoing};
+use uuid::Uuid;
+
+use crate::error::HaloError;
+use crate::halo_core::{ChangeSet, CoreStatus, HaloCore, KeyHandoff, Phase, META_HEADER};
+use crate::sync::{RemoteRecord, SyncEngine, HEADER_RECORD_ID, RTYPE_VAULT_HEADER};
+
+/// The vault key sealed to this user (the grant's `wrapped_vk`).
+pub(crate) const META_SERVER_GRANT: &str = "server_grant";
+/// The user id the grant is sealed for (its associated data).
+pub(crate) const META_SERVER_USER: &str = "server_user";
+
+/// Passphrase and Recovery Key unlocks don't apply to a server-only header.
+pub(crate) fn refuse_secret_unlock(header: &VaultHeader) -> Result<(), HaloError> {
+    if header.has_secret_wraps() {
+        Ok(())
+    } else {
+        Err(HaloError::invalid(
+            "This vault is on a server. Unlock it with your server account.",
+        ))
+    }
+}
+
+fn st(e: halo_core_store::StoreError) -> HaloError {
+    HaloError::from_store(e)
+}
+
+impl HaloCore {
+    /// Makes this empty core a server vault: a key-check header for
+    /// `vault_id`, the cached grant, and the vault unlocked with `key`.
+    /// For a new server vault and for attaching an existing one (its records
+    /// arrive with the first pull).
+    pub(crate) fn create_server_vault(
+        &self,
+        vault_id: Uuid,
+        key: VaultKey,
+        grant: &[u8],
+        user_id: Uuid,
+    ) -> Result<(), HaloError> {
+        let header =
+            VaultHeader::for_server_vault(vault_id, &key).map_err(HaloError::from_vault)?;
+        {
+            let mut inner = self.lock_inner()?;
+            let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
+                Phase::NoVault { store } => store,
+                other => {
+                    inner.phase = other;
+                    return Err(HaloError::invalid("A vault already exists."));
+                }
+            };
+            let written = store
+                .meta_set(META_SERVER_GRANT, grant)
+                .and_then(|_| store.meta_set(META_SERVER_USER, user_id.as_bytes()))
+                .and_then(|_| store.meta_set(META_HEADER, &header.to_json()));
+            if let Err(e) = written {
+                inner.phase = Phase::NoVault { store };
+                return Err(st(e));
+            }
+            let cak = derive_cak(&key, vault_id);
+            let repo = Repository::new_verified(store, key, header.key_id).with_cak(cak);
+            inner.phase = Phase::Unlocked {
+                repo,
+                header,
+                tree: Tree::new(),
+                credentials: BTreeMap::new(),
+                status: CoreStatus::default(),
+            };
+        }
+        self.notify(ChangeSet {
+            structure: true,
+            vault: true,
+            ..ChangeSet::default()
+        });
+        Ok(())
+    }
+
+    /// Caches the grant of an existing vault (Move to Server, converting a moved vault).
+    pub(crate) fn save_server_grant(&self, grant: &[u8], user_id: Uuid) -> Result<(), HaloError> {
+        let mut inner = self.lock_inner()?;
+        let store = match &mut inner.phase {
+            Phase::Locked { store, .. } => store,
+            Phase::Unlocked { repo, .. } => repo.store_mut(),
+            _ => return Err(HaloError::invalid("No vault exists yet.")),
+        };
+        store.meta_set(META_SERVER_GRANT, grant).map_err(st)?;
+        store
+            .meta_set(META_SERVER_USER, user_id.as_bytes())
+            .map_err(st)
+    }
+
+    /// Opens the cached grant with the user's key pair and unlocks. Works
+    /// offline. Returns the vault key so Swift may keep it like any other.
+    pub(crate) fn unlock_with_grant(&self, keys: &UserKeyPair) -> Result<KeyHandoff, HaloError> {
+        let header = self.locked_header()?;
+        let (grant, user) = {
+            let inner = self.lock_inner()?;
+            let Phase::Locked { store, .. } = &inner.phase else {
+                return Err(HaloError::invalid("The vault is already unlocked."));
+            };
+            (
+                store.meta_get(META_SERVER_GRANT).map_err(st)?,
+                store.meta_get(META_SERVER_USER).map_err(st)?,
+            )
+        };
+        let (Some(grant), Some(user)) = (grant, user) else {
+            return Err(HaloError::invalid(
+                "This vault has no server key yet. Sign in to the server again.",
+            ));
+        };
+        let user = Uuid::from_slice(&user).map_err(|_| HaloError::invalid("Bad server user."))?;
+        let key = open_vault_key(keys, header.vault_id, user, &grant).map_err(|_| {
+            HaloError::new(
+                crate::ErrorKind::WrongVaultKey,
+                "Your server key doesn't open this vault.",
+                false,
+            )
+        })?;
+        header.verify_key(&key).map_err(HaloError::from_vault)?;
+        self.handoff_and_install(&header, key)
+    }
+
+    /// The unlocked vault's key, to seal it for the server.
+    pub(crate) fn vault_key(&self) -> Result<VaultKey, HaloError> {
+        match &self.lock_inner()?.phase {
+            Phase::Unlocked { repo, .. } => Ok(repo.key().clone()),
+            _ => Err(HaloError::locked()),
+        }
+    }
+
+    /// Runs `hook` (with no lock held) whenever the outbox may have new
+    /// entries; `None` removes it.
+    pub(crate) fn set_server_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
+        *self.server_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
+    }
+}
+
+fn engine_error(e: HaloError) -> EngineError {
+    EngineError(e.to_string())
+}
+
+fn is_header(id: &str, rtype: &str) -> bool {
+    id == HEADER_RECORD_ID || rtype == RTYPE_VAULT_HEADER
+}
+
+/// The sync engine of one server vault, as `halo-sync-http` drives it.
+pub(crate) struct ServerEngine {
+    pub(crate) sync: Arc<SyncEngine>,
+}
+
+impl Engine for ServerEngine {
+    fn load_state(&self) -> Result<Option<Vec<u8>>, EngineError> {
+        self.sync.load_engine_state().map_err(engine_error)
+    }
+
+    fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError> {
+        self.sync.save_engine_state(state).map_err(engine_error)
+    }
+
+    fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError> {
+        let mut excluded = excluded.to_vec();
+        excluded.push(HEADER_RECORD_ID.to_owned());
+        Ok(self
+            .sync
+            .pending_changes_excluding(limit, excluded)
+            .map_err(engine_error)?
+            .into_iter()
+            .map(|c| c.id)
+            .collect())
+    }
+
+    fn outgoing(&self, id: &str) -> Result<Option<Outgoing>, EngineError> {
+        if id == HEADER_RECORD_ID {
+            return Ok(None);
+        }
+        Ok(self
+            .sync
+            .outgoing(id.to_owned())
+            .map_err(engine_error)?
+            .map(|o| Outgoing {
+                id: o.id,
+                rtype: o.record_type,
+                schema: o.schema,
+                version: o.version,
+                envelope: o.envelope,
+                deleted: o.deleted,
+                generation: o.generation,
+            }))
+    }
+
+    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
+        let records: Vec<RemoteRecord> = records
+            .into_iter()
+            .filter(|r| !is_header(&r.id, &r.rtype))
+            .map(|r| RemoteRecord {
+                id: r.id,
+                record_type: r.rtype,
+                schema: r.schema,
+                version: r.version,
+                envelope: r.envelope,
+            })
+            .collect();
+        if records.is_empty() {
+            return Ok(());
+        }
+        self.sync
+            .apply_remote(records)
+            .map(|_| ())
+            .map_err(engine_error)
+    }
+
+    fn remote_deleted(&self, ids: Vec<String>) -> Result<(), EngineError> {
+        let ids: Vec<String> = ids
+            .into_iter()
+            .filter(|id| id != HEADER_RECORD_ID)
+            .collect();
+        if ids.is_empty() {
+            return Ok(());
+        }
+        self.sync
+            .remote_deleted(ids)
+            .map(|_| ())
+            .map_err(engine_error)
+    }
+
+    fn push_succeeded(
+        &self,
+        id: &str,
+        version: Vec<u8>,
+        generation: u64,
+    ) -> Result<bool, EngineError> {
+        self.sync
+            .push_succeeded(id.to_owned(), version, generation)
+            .map_err(engine_error)
+    }
+
+    fn delete_succeeded(&self, id: &str) -> Result<bool, EngineError> {
+        self.sync
+            .delete_succeeded(id.to_owned())
+            .map_err(engine_error)
+    }
+
+    fn reset(&self) -> Result<(), EngineError> {
+        self.sync.restart_server().map_err(engine_error)
+    }
+
+    fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
+        if is_header(id, &server.rtype) {
+            return Ok(());
+        }
+        self.sync
+            .resolve_conflict(
+                id.to_owned(),
+                RemoteRecord {
+                    id: server.id,
+                    record_type: server.rtype,
+                    schema: server.schema,
+                    version: server.version,
+                    envelope: server.envelope,
+                },
+            )
+            .map_err(engine_error)
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::{ErrorKind, Position, VaultState};
+    use halo_core_vault::{seal_vault_key, KdfParams};
+    use halo_server::testing::TestServer;
+    use halo_server_api::{Blob, CreateVaultRequest, DeviceInfo, SignInRequest};
+    use halo_sync_http::{pull, push, ApiClient, ServerUrl, Session, TokenSink};
+
+    fn open(dir: &std::path::Path) -> Arc<HaloCore> {
+        HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
+    }
+
+    fn server_core(
+        keys: &UserKeyPair,
+        vault: Uuid,
+        user: Uuid,
+        vk: &VaultKey,
+    ) -> (tempfile::TempDir, Arc<HaloCore>, Vec<u8>) {
+        let dir = tempfile::tempdir().unwrap();
+        let core = open(dir.path());
+        let grant = seal_vault_key(&keys.public(), vault, user, vk).unwrap();
+        core.create_server_vault(vault, vk.clone(), &grant, user)
+            .unwrap();
+        (dir, core, grant)
+    }
+
+    #[test]
+    fn a_server_vault_unlocks_from_its_cached_grant_only() {
+        let keys = UserKeyPair::generate();
+        let (vault, user, vk) = (Uuid::new_v4(), Uuid::new_v4(), VaultKey::generate());
+        let (dir, core, _) = server_core(&keys, vault, user, &vk);
+        assert_eq!(core.state(), VaultState::Unlocked);
+        assert_eq!(core.header_vault_id(), Some(vault));
+        core.create_folder(None, "Servers".into(), Position::End)
+            .unwrap();
+        core.lock();
+        let refused = core.unlock_with_passphrase("anything".into()).unwrap_err();
+        assert_eq!(refused.kind(), ErrorKind::Invalid);
+        assert_eq!(
+            core.unlock_with_grant(&UserKeyPair::generate())
+                .unwrap_err()
+                .kind(),
+            ErrorKind::WrongVaultKey
+        );
+        let handoff = core.unlock_with_grant(&keys).unwrap();
+        assert_eq!(handoff.bytes, vk.as_bytes().to_vec());
+        assert_eq!(core.children(None).unwrap().len(), 1);
+        drop(core);
+        // From disk, offline.
+        let again = open(dir.path());
+        assert_eq!(again.state(), VaultState::Locked);
+        again.unlock_with_grant(&keys).unwrap();
+        assert_eq!(again.vault_key().unwrap().as_bytes(), vk.as_bytes());
+        // A second create is refused.
+        assert!(again
+            .create_server_vault(vault, vk.clone(), &[1], user)
+            .is_err());
+    }
+
+    #[test]
+    fn server_mode_queues_everything_but_never_the_header() {
+        let dir = tempfile::tempdir().unwrap();
+        let core = open(dir.path());
+        core.create_vault("pw".into()).unwrap();
+        let folder = core.create_folder(None, "A".into(), Position::End).unwrap();
+        let sync = core.clone().sync();
+        sync.enable("icloud-user".into()).unwrap();
+        sync.enable_server("http://localhost:8080#ada").unwrap();
+        assert!(sync.is_server_mode().unwrap());
+        assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
+        let engine = ServerEngine { sync: sync.clone() };
+        let pending = engine.pending(100, &[]).unwrap();
+        assert!(pending.contains(&folder));
+        assert!(!pending.contains(&HEADER_RECORD_ID.to_owned()));
+        assert!(engine.outgoing(HEADER_RECORD_ID).unwrap().is_none());
+        let out = engine.outgoing(&folder).unwrap().unwrap();
+        assert_eq!(out.version, None);
+        // A snapshot was taken before switching.
+        assert!(dir.path().join("snapshots").exists());
+        // A header record from the server is ignored.
+        engine
+            .apply_remote(vec![Incoming {
+                id: HEADER_RECORD_ID.into(),
+                rtype: RTYPE_VAULT_HEADER.into(),
+                schema: 1,
+                version: vec![0; 8],
+                envelope: b"{}".to_vec(),
+            }])
+            .unwrap();
+        assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
+        // A restored server: every version is forgotten and everything queued again.
+        let version = halo_sync_http::seq_to_version(7);
+        let gen = engine.outgoing(&folder).unwrap().unwrap().generation;
+        engine.push_succeeded(&folder, version, gen).unwrap();
+        assert!(!engine.pending(100, &[]).unwrap().contains(&folder));
+        engine.reset().unwrap();
+        assert!(engine.pending(100, &[]).unwrap().contains(&folder));
+        assert_eq!(engine.outgoing(&folder).unwrap().unwrap().version, None);
+        assert!(sync.is_server_mode().unwrap());
+        sync.disable().unwrap();
+        assert!(!sync.is_server_mode().unwrap());
+        assert!(engine.reset().is_err());
+    }
+
+    struct NoSink;
+    impl TokenSink for NoSink {
+        fn save_refresh_token(&self, _: &str) -> Result<(), String> {
+            Ok(())
+        }
+    }
+
+    #[test]
+    fn two_cores_sync_through_the_server() {
+        let rt = tokio::runtime::Runtime::new().unwrap();
+        let server = rt.block_on(TestServer::start());
+        let ada = rt.block_on(server.add_user("ada", "password-1"));
+        let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
+        let sign_in = |name: &str| {
+            let resp = rt
+                .block_on(api.sign_in(&SignInRequest {
+                    username: "ada".into(),
+                    password: "password-1".into(),
+                    totp: server.totp(&ada),
+                    device: DeviceInfo {
+                        name: name.into(),
+                        platform: "test".into(),
+                    },
+                }))
+                .unwrap();
+            Session::signed_in(api.clone(), &resp, Arc::new(NoSink))
+        };
+        let (mac, phone) = (sign_in("Mac"), sign_in("iPhone"));
+        let keys = UserKeyPair::generate();
+        let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
+        let (_da, a, grant) = server_core(&keys, vault, ada.id, &vk);
+        let access = rt.block_on(mac.access()).unwrap();
+        rt.block_on(api.create_vault(
+            &access,
+            &CreateVaultRequest {
+                id: vault,
+                wrapped_vk: Blob(grant),
+            },
+        ))
+        .unwrap();
+        let sa = a.clone().sync();
+        sa.enable_server("test#ada").unwrap();
+        let folder = a.create_folder(None, "Lab".into(), Position::End).unwrap();
+        let ea = ServerEngine { sync: sa };
+        rt.block_on(push(&mac, vault, &ea)).unwrap();
+
+        // The phone opens the grant from GET /vaults.
+        let access = rt.block_on(phone.access()).unwrap();
+        let list = rt.block_on(api.vaults(&access)).unwrap();
+        let wrapped = list.vaults[0].grant.wrapped_vk.as_bytes().to_vec();
+        let opened = open_vault_key(&keys, vault, ada.id, &wrapped).unwrap();
+        let db = tempfile::tempdir().unwrap();
+        let b = open(db.path());
+        b.create_server_vault(vault, opened, &wrapped, ada.id)
+            .unwrap();
+        let sb = b.clone().sync();
+        sb.enable_server("test#ada").unwrap();
+        let eb = ServerEngine { sync: sb };
+        rt.block_on(pull(&phone, vault, &eb)).unwrap();
+        rt.block_on(push(&phone, vault, &eb)).unwrap();
+        assert_eq!(b.node(folder.clone()).unwrap().name, "Lab");
+
+        b.rename(folder.clone(), "Lab 2".into()).unwrap();
+        rt.block_on(push(&phone, vault, &eb)).unwrap();
+        rt.block_on(pull(&mac, vault, &ea)).unwrap();
+        assert_eq!(a.node(folder).unwrap().name, "Lab 2");
+        assert_eq!(ea.pending(10, &[]).unwrap(), Vec::<String>::new());
+        drop(server);
+    }
+}
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
index e2c8f0f..12f7d42 100644
--- a/crates/ffi/src/sync.rs
+++ b/crates/ffi/src/sync.rs
@@ -678,6 +678,76 @@ impl SyncEngine {
     }
 }
 
+/// `sync_account` of a vault synced with a server: `server:<url>#<account id>`.
+#[allow(dead_code)] // Wired into ServerAccount by the next task.
+pub(crate) const SERVER_ACCOUNT_PREFIX: &str = "server:";
+
+#[allow(dead_code)] // Wired into ServerAccount by the next task.
+impl SyncEngine {
+    /// Switches the engine to a Halo server (spec 2026-11-08 §5.2, §5.4):
+    /// snapshots a vault that holds records, forgets every iCloud version
+    /// and the engine state, queues everything, and goes straight to
+    /// `Active`. The vault header is never uploaded. The driver's first pull
+    /// then drops whatever the server already holds unchanged from the queue.
+    pub(crate) fn enable_server(&self, label: &str) -> Result<(), HaloError> {
+        self.with(|inner, data_dir| {
+            let has_vault = local_header(&inner.phase).is_some();
+            let store = store_of(&mut inner.phase)?;
+            if has_vault && store.holds_rows().map_err(st)? {
+                presync_snapshot(store, data_dir)?;
+            }
+            reset(store, has_vault).map_err(st)?;
+            store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
+            store
+                .meta_set(
+                    META_ACCOUNT,
+                    format!("{SERVER_ACCOUNT_PREFIX}{label}").as_bytes(),
+                )
+                .map_err(st)?;
+            set_phase(store, SyncPhase::Active).map_err(st)?;
+            Ok((
+                (),
+                Effects {
+                    outbox: true,
+                    status: true,
+                    change: None,
+                },
+            ))
+        })
+    }
+
+    /// The server lost changes it had acknowledged (it was restored from a
+    /// backup): starts over as [`Self::enable_server`] does (snapshot, every
+    /// version forgotten, everything queued), keeping the account label.
+    pub(crate) fn restart_server(&self) -> Result<(), HaloError> {
+        let account = self.with(|inner, _| {
+            let account = store_of(&mut inner.phase)?
+                .meta_get(META_ACCOUNT)
+                .map_err(st)?;
+            Ok((account, Effects::default()))
+        })?;
+        let label = account
+            .as_deref()
+            .and_then(|a| a.strip_prefix(SERVER_ACCOUNT_PREFIX.as_bytes()))
+            .map(|l| String::from_utf8_lossy(l).into_owned())
+            .ok_or_else(|| HaloError::invalid("This vault doesn't sync with a server."))?;
+        self.enable_server(&label)
+    }
+
+    /// True once [`Self::enable_server`] ran (until sync is turned off).
+    pub(crate) fn is_server_mode(&self) -> Result<bool, HaloError> {
+        self.with(|inner, _| {
+            let store = store_of(&mut inner.phase)?;
+            let server = phase_of(store).map_err(st)? != SyncPhase::Off
+                && store
+                    .meta_get(META_ACCOUNT)
+                    .map_err(st)?
+                    .is_some_and(|a| a.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes()));
+            Ok((server, Effects::default()))
+        })
+    }
+}
+
 #[uniffi::export]
 impl HaloCore {
     /// The sync engine for this core.
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock crates/ffi/Cargo.toml crates/ffi/src/halo_core.rs crates/ffi/src/lib.rs crates/ffi/src/registry.rs crates/ffi/src/server_vault.rs crates/ffi/src/sync.rs
git commit -m "$(cat <<'MSG'
feat(server): add the Server vault kind and grant-based unlock to the FFI

VaultKind::Server { url, account_id } in vaults.json (version 2 only once a
server vault is listed), in-place switching, server vaults with a
key-check-only header and a cached sealed grant, the sync engine's server
mode (and its restart after a server restore), and the Engine adapter
halo-sync-http drives.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 6: feat(server): add ServerAccount and the sync status listener to the FFI

**Files:**
- Modify: `crates/ffi/src/error.rs`
- Modify: `crates/ffi/src/lib.rs`
- Modify: `crates/ffi/src/registry.rs`
- Create: `crates/ffi/src/server_account.rs`
- Create: `crates/ffi/src/server_testing.rs`
- Modify: `crates/ffi/src/server_vault.rs`
- Modify: `crates/ffi/src/sync.rs`

**Interfaces:**
- Consumes: ApiClient, Session, ServerSync, ServerEngine, VaultRegistry server helpers, HaloCore server-vault helpers, create_user_keys/UserKeyPair/seal_vault_key/open_vault_key. Produces (UniFFI): `#[derive(uniffi::Object)] ServerAccount` with `info() -> ServerAccountInfo`, `set_listener(Option<Arc<dyn ServerAccountListener>>)`, `resume(refresh_token: String, private_key: Option<Vec<u8>>) -> Result<()>`, `status() -> ServerStatus`, `vault_status(entry_id) -> Option<ServerStatus>`, `sync_now()`, `setup_key_pair(passphrase) -> KeyPairSetup`, `unlock_key_pair(passphrase) -> KeyHandoff`, `unlock_key_pair_with_recovery(code) -> KeyHandoff`, `change_passphrase(old, new)`, `change_password(current, new, totp)`, `sign_out()`, `list_vaults() -> Vec<ServerVaultInfo>`, `create_vault(name) -> VaultEntry`, `attach_vault(vault_id) -> VaultEntry`, `unlock_vault(entry_id) -> KeyHandoff`; `#[uniffi::export(with_foreign)] trait ServerAccountListener { save_refresh_token(account_id, token) -> bool; status_changed(account_id); vault_status_changed(entry_id); vault_gone(entry_id) }`; `VaultRegistry::{server_accounts() -> Vec<Arc<ServerAccount>>, server_account(account_id), sign_in_to_server(ServerSignIn) -> ServerSignedIn, remove_server_account(account_id)}` (self: Arc<Self> where needed); free fn `server_invite_info(url, token) -> ServerInvite`; records `ServerAccountInfo { account_id, url, host, username, device_id, plain_http, key_pair_unlocked, passphrase_every_days }`, `ServerSignIn { url, username, password, totp, device_name, platform }`, `ServerSignedIn { account, refresh_token, has_key_pair }`, `KeyPairSetup { recovery_code, private_key: KeyHandoff }`, `ServerVaultInfo { vault_id, created_at, entry_id }`, `ServerInvite { username, server }`; enum `ServerStatus { Synced, Syncing, Offline { host }, SignedOut, UpdateRequired }`; ErrorKind gains `SignInFailed, Throttled, ServerUnreachable, SignedOut, UpdateRequired, KeyPairExists, NoKeyPair`; `servers.json` `{version:1, accounts:[{account_id, url, username, user_id, device_id}]}`; a 2-thread `halo-sync` tokio runtime (blocking calls refuse to run on it). halo_sync_http gains `Session::last_settings()`. Test-only: `VaultRegistry::set_server_timing(Timing)`, `ServerAccount::sign_out_locally_for_tests()`, `server_testing::{Harness, Device, Recorder, eventually, quick}`. After review: `ServerAccount::rename_device(name)`, `sign_out() -> bool` (always stops, locks and notifies locally; returns whether the server revoked the device), `ServerStatus::Error { message }`, `resume` with an empty token throws SignedOut, `VaultRegistry::remove_server_account` revokes a signed-in device first (best effort), `VaultRegistry::remove` stops a server vault's worker and clears its hook before locking or deleting (pub(crate) `ServerAccount::detach`, `Accounts::get`), the account caches vault id to entry id, and `attach_vault` refuses (WrongVaultKey) when the grant's key opens none of the live records on the first /changes page (fresh devices trust the server's grant until slice 3).

**Tests:** Sign-in: a wrong code is SignInFailed, a public http:// URL is Invalid; a good sign-in returns the refresh token (not in Debug output), records the account in servers.json without secrets, lists it, reports plain_http and reaches Synced. Key pair: unlock before setup is NoKeyPair; setup returns 64 private bytes and a Recovery Key; a second setup is KeyPairExists; the other device unlocks with the passphrase or the (lower-cased) Recovery Key to the same bytes; a passphrase change makes the old one WrongPassphrase and a wrong old one is refused. Vaults: create needs the key pair (Locked), registers a Server entry that is unlocked and exists on the server; the other device lists it, attaches it once (twice is Invalid), pulls its name and folder, a rename flows back, vault status and listener updates arrive, and unlock_vault reopens it from the grant; an unknown id is NotFound. Relaunch: a new registry over the same folder resumes with the refresh token and private key, the rotated token reaches the listener, status becomes Synced and the vault unlocks; a malformed private key is Invalid. Sign-out locks the vault and forgets the keys (Locked, SignedOut), removing the account is refused while a vault uses it, signing in again with the changed password reuses the same account object and vault, and the account can be removed once its vault is. After review: removing a server vault stops its worker and clears its hook (vault status None, core locked); signing out while the server is down still locks and reports SignedOut, returning false; removing a signed-in account revokes its device on the server, and a device rename shows in the admin list; resume with no token is SignedOut; a vault whose grant seals a different key than its records (a hostile server) is refused on attach and leaves no entry, while the real vault attaches.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index a38fe53..86f696a 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -27,6 +27,20 @@ pub enum ErrorKind {
     UnsupportedKeyType,
     /// Replacement was attempted; restore a recovery snapshot before resuming sync.
     RestoreIncomplete,
+    /// Server sign-in: the username, password or code is wrong.
+    SignInFailed,
+    /// Too many attempts (or wrong codes); `message` says how long to wait.
+    Throttled,
+    /// The server can't be reached (or its certificate isn't trusted).
+    ServerUnreachable,
+    /// The server refused this device's session: sign in again.
+    SignedOut,
+    /// The server needs a newer version of Halo.
+    UpdateRequired,
+    /// Another device set up the key pair first: unlock it with the passphrase.
+    KeyPairExists,
+    /// The account has no key pair yet: set one up.
+    NoKeyPair,
 }
 
 /// The only error type that crosses into Swift. `message` is user-presentable.
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index f31d789..b2a5d03 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -17,8 +17,9 @@ mod pikvm;
 mod proxmox;
 mod rdp;
 mod registry;
-// Wired into ServerAccount by the next task.
-#[allow(dead_code)]
+mod server_account;
+#[cfg(test)]
+mod server_testing;
 mod server_vault;
 mod session;
 mod sync;
@@ -45,6 +46,10 @@ pub use keys::SshPublicKeyInfo;
 pub use pikvm::pikvm_untypable_characters;
 pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, ServerCertificate};
 pub use registry::{BackupAdd, VaultEntry, VaultKind, VaultRegistry};
+pub use server_account::{
+    server_invite_info, KeyPairSetup, ServerAccount, ServerAccountInfo, ServerAccountListener,
+    ServerInvite, ServerSignIn, ServerSignedIn, ServerStatus, ServerVaultInfo,
+};
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
index 559322a..fbb702f 100644
--- a/crates/ffi/src/registry.rs
+++ b/crates/ffi/src/registry.rs
@@ -123,6 +123,9 @@ pub struct VaultRegistry {
     root: PathBuf,
     kdf: KdfParams,
     state: Mutex<State>,
+    /// Server accounts opened so far (`servers.json` holds their records).
+    accounts: Mutex<crate::server_account::Accounts>,
+    server_timing: Mutex<halo_sync_http::Timing>,
 }
 
 fn storage(message: impl Into<String>) -> HaloError {
@@ -343,6 +346,8 @@ impl VaultRegistry {
                 entries,
                 cores: HashMap::new(),
             }),
+            accounts: Mutex::new(Default::default()),
+            server_timing: Mutex::new(halo_sync_http::Timing::default()),
         }))
     }
 
@@ -485,10 +490,9 @@ impl VaultRegistry {
 
 // --- server vaults (spec 2026-11-08 §5) ------------------------------------
 
-// Wired into ServerAccount by the next task.
-#[allow(dead_code)]
 impl VaultRegistry {
     /// The entry with `id`.
+    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn entry(&self, id: &str) -> Result<VaultEntry, HaloError> {
         self.state()?
             .entries
@@ -547,6 +551,7 @@ impl VaultRegistry {
 
     /// Switches an entry to a server vault in place (same id, folder, name
     /// and position), for Move to Server and for converting a moved vault.
+    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn switch_to_server(
         &self,
         id: &str,
@@ -585,6 +590,20 @@ impl VaultRegistry {
     pub(crate) fn kdf(&self) -> KdfParams {
         self.kdf
     }
+
+    pub(crate) fn server_accounts_slot(&self) -> &Mutex<crate::server_account::Accounts> {
+        &self.accounts
+    }
+
+    pub(crate) fn server_timing(&self) -> halo_sync_http::Timing {
+        *self.server_timing.lock().unwrap_or_else(|e| e.into_inner())
+    }
+
+    /// Shorter waits for tests; accounts opened afterwards use them.
+    #[cfg(test)]
+    pub(crate) fn set_server_timing(&self, timing: halo_sync_http::Timing) {
+        *self.server_timing.lock().unwrap_or_else(|e| e.into_inner()) = timing;
+    }
 }
 
 fn backup_vault_id(path: &str) -> Result<Uuid, HaloError> {
@@ -739,11 +758,16 @@ impl VaultRegistry {
     /// one). With `delete_data` the folder is deleted too.
     pub fn remove(&self, id: String, delete_data: bool) -> Result<(), HaloError> {
         // Locking the core calls its listeners: the registry is unlocked by then.
-        let core = {
+        let (core, kind) = {
             let mut state = self.state()?;
-            if !state.entries.iter().any(|e| e.id == id) {
+            let Some(kind) = state
+                .entries
+                .iter()
+                .find(|e| e.id == id)
+                .map(|e| e.kind.clone())
+            else {
                 return Err(HaloError::not_found());
-            }
+            };
             let next: Vec<VaultEntry> = state
                 .entries
                 .iter()
@@ -751,8 +775,15 @@ impl VaultRegistry {
                 .cloned()
                 .collect();
             self.save(&mut state, next)?;
-            state.cores.remove(&id)
+            (state.cores.remove(&id), kind)
         };
+        if let (Some(core), VaultKind::Server { account_id, .. }) = (&core, &kind) {
+            // A server vault stops syncing before it is locked or deleted.
+            let account = self.accounts()?.get(account_id);
+            if let Some(account) = account {
+                account.detach(core);
+            }
+        }
         if let Some(core) = core {
             core.lock();
             core.close_sessions();
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
new file mode 100644
index 0000000..f3ad127
--- /dev/null
+++ b/crates/ffi/src/server_account.rs
@@ -0,0 +1,1652 @@
+//! Signing in to a Halo server and everything the app does with that
+//! account (spec 2026-11-08 §5): the key pair, password and passphrase
+//! changes, signing out, the account's vaults, and the sync driver.
+//!
+//! One `ServerAccount` per server, owned by the registry. Its non-secret
+//! record lives in `servers.json` next to `vaults.json`:
+//!
+//! ```text
+//! { "version": 1, "accounts": [{ account_id, url, username, user_id, device_id }] }
+//! ```
+//!
+//! `account_id` is the server's user id. Secrets never touch the disk here:
+//! the refresh token and the private key bytes are handed to Swift for the
+//! Keychain ([`ServerAccountListener::save_refresh_token`], [`KeyHandoff`])
+//! and given back on launch ([`ServerAccount::resume`]).
+//!
+//! Like the rest of the FFI these calls block (network included): call them
+//! off the main thread, and never from inside a listener callback.
+
+use std::collections::HashMap;
+use std::fmt;
+use std::fs;
+use std::io::Write;
+use std::path::{Path, PathBuf};
+use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
+
+use halo_core_vault::{
+    create_user_keys, open_vault_key, seal_vault_key, RecoveryKey, UserKeyPair, UserPublicKeys,
+    VaultKey,
+};
+use halo_server_api::{
+    Blob, ChangePasswordRequest, CreateVaultRequest, DeviceInfo, ErrorCode, KeyPair,
+    PassphraseUpdate, SignInRequest, MAX_CHANGES_LIMIT,
+};
+use halo_sync_http::{
+    ApiClient, ClientError, ServerSync, ServerUrl, Session, SyncObserver, SyncState, Timing,
+    TokenSink,
+};
+use serde::{Deserialize, Serialize};
+use tokio::runtime::Runtime;
+use uuid::Uuid;
+use zeroize::{Zeroize, Zeroizing};
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::{HaloCore, KeyHandoff};
+use crate::registry::{VaultEntry, VaultRegistry};
+use crate::server_vault::ServerEngine;
+
+const ACCOUNTS_FILE: &str = "servers.json";
+const ACCOUNTS_VERSION: u32 = 1;
+
+// --- runtime -------------------------------------------------------------------
+
+static RUNTIME: OnceLock<Runtime> = OnceLock::new();
+
+fn runtime() -> Result<&'static Runtime, HaloError> {
+    if let Some(rt) = RUNTIME.get() {
+        return Ok(rt);
+    }
+    let rt = tokio::runtime::Builder::new_multi_thread()
+        .worker_threads(2)
+        .thread_name("halo-sync")
+        .enable_all()
+        .build()
+        .map_err(|e| HaloError::unexpected(&format!("Couldn't start server sync: {e}")))?;
+    let _ = RUNTIME.set(rt);
+    RUNTIME
+        .get()
+        .ok_or_else(|| HaloError::unexpected("Couldn't start server sync."))
+}
+
+/// Runs `fut` to completion on the sync runtime. Refuses to run on a
+/// runtime thread (a listener callback), where blocking would deadlock.
+fn block_on<F: std::future::Future>(fut: F) -> Result<F::Output, HaloError> {
+    if tokio::runtime::Handle::try_current().is_ok() {
+        return Err(HaloError::unexpected(
+            "Server calls can't run on Halo's sync thread. Call from a background task.",
+        ));
+    }
+    Ok(runtime()?.block_on(fut))
+}
+
+// --- records --------------------------------------------------------------------
+
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+struct AccountRecord {
+    account_id: String,
+    url: String,
+    username: String,
+    user_id: Uuid,
+    device_id: Uuid,
+}
+
+#[derive(Serialize, Deserialize)]
+struct AccountsFile {
+    version: u32,
+    accounts: Vec<AccountRecord>,
+}
+
+fn accounts_path(root: &Path) -> PathBuf {
+    root.join(ACCOUNTS_FILE)
+}
+
+fn read_accounts(root: &Path) -> Result<Vec<AccountRecord>, HaloError> {
+    let bytes = match fs::read(accounts_path(root)) {
+        Ok(b) => b,
+        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
+        Err(e) => return Err(HaloError::io(e)),
+    };
+    let file: AccountsFile = serde_json::from_slice(&bytes).map_err(|_| {
+        HaloError::new(
+            ErrorKind::Corrupt,
+            "Halo's list of servers is damaged.",
+            false,
+        )
+    })?;
+    if file.version > ACCOUNTS_VERSION {
+        return Err(HaloError::new(
+            ErrorKind::Corrupt,
+            "Halo's list of servers is from a newer version of Halo.",
+            false,
+        ));
+    }
+    Ok(file.accounts)
+}
+
+/// Atomic write: temp file, fsync, rename.
+fn write_accounts(root: &Path, accounts: &[AccountRecord]) -> Result<(), HaloError> {
+    let file = AccountsFile {
+        version: ACCOUNTS_VERSION,
+        accounts: accounts.to_vec(),
+    };
+    let bytes = serde_json::to_vec_pretty(&file)
+        .map_err(|_| HaloError::unexpected("Couldn't save the list of servers."))?;
+    let tmp = root.join("servers.json.tmp");
+    let write = || -> std::io::Result<()> {
+        let mut f = fs::File::create(&tmp)?;
+        f.write_all(&bytes)?;
+        f.sync_all()?;
+        fs::rename(&tmp, accounts_path(root))
+    };
+    write().map_err(|e| {
+        let _ = fs::remove_file(&tmp);
+        HaloError::io(e)
+    })
+}
+
+/// What Swift shows about an account. No secrets.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct ServerAccountInfo {
+    /// The server's user id; the `account_id` in `VaultKind::Server`.
+    pub account_id: String,
+    /// Normalized server URL, e.g. `https://halo.example.com`.
+    pub url: String,
+    pub host: String,
+    pub username: String,
+    pub device_id: String,
+    /// `http://` on a local or private address: show a warning.
+    pub plain_http: bool,
+    /// The key pair is unlocked in memory (server vaults can be unlocked).
+    pub key_pair_unlocked: bool,
+    /// From the last token response: ask for the passphrase every N days.
+    pub passphrase_every_days: Option<u32>,
+}
+
+/// Sync state shown per server and per vault.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
+pub enum ServerStatus {
+    Synced,
+    Syncing,
+    /// "Can't reach `host`".
+    Offline {
+        host: String,
+    },
+    /// "Sign in again". Queued edits are kept.
+    SignedOut,
+    /// "Update Halo to keep syncing".
+    UpdateRequired,
+    /// A local problem keeps sync from working (e.g. the Keychain refused the
+    /// rotated sign-in); retried. `message` is for the user.
+    Error {
+        message: String,
+    },
+}
+
+impl From<SyncState> for ServerStatus {
+    fn from(s: SyncState) -> Self {
+        match s {
+            SyncState::Synced => ServerStatus::Synced,
+            SyncState::Syncing => ServerStatus::Syncing,
+            SyncState::Offline { host } => ServerStatus::Offline { host },
+            SyncState::SignedOut => ServerStatus::SignedOut,
+            SyncState::UpdateRequired { .. } => ServerStatus::UpdateRequired,
+            SyncState::Error { message } => ServerStatus::Error { message },
+        }
+    }
+}
+
+/// Sign-in form.
+#[derive(Clone, uniffi::Record)]
+pub struct ServerSignIn {
+    /// As typed; `https://` is assumed. `http://` only for local and private hosts.
+    pub url: String,
+    pub username: String,
+    pub password: String,
+    pub totp: String,
+    /// Shown in the web admin, e.g. "Spencer's MacBook Pro".
+    pub device_name: String,
+    /// e.g. "macOS" or "iOS".
+    pub platform: String,
+}
+
+impl fmt::Debug for ServerSignIn {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("ServerSignIn")
+            .field("url", &self.url)
+            .field("username", &self.username)
+            .finish_non_exhaustive()
+    }
+}
+
+/// The result of signing in.
+#[derive(Clone, uniffi::Record)]
+pub struct ServerSignedIn {
+    pub account: Arc<ServerAccount>,
+    /// Store in the Keychain now; later rotations arrive through the listener.
+    pub refresh_token: String,
+    /// False: set up the key pair (`setup_key_pair`); true: unlock it.
+    pub has_key_pair: bool,
+}
+
+impl fmt::Debug for ServerSignedIn {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("ServerSignedIn")
+            .field("has_key_pair", &self.has_key_pair)
+            .finish_non_exhaustive()
+    }
+}
+
+/// A first device's new key pair.
+#[derive(Clone, uniffi::Record)]
+pub struct KeyPairSetup {
+    /// Show once (the existing Recovery Key screen); never stored by Halo.
+    pub recovery_code: String,
+    /// The 64 private bytes, for the Keychain (`resume` takes them back).
+    pub private_key: KeyHandoff,
+}
+
+impl fmt::Debug for KeyPairSetup {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("KeyPairSetup(***)")
+    }
+}
+
+/// One vault on the server.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct ServerVaultInfo {
+    pub vault_id: String,
+    pub created_at: i64,
+    /// The registry entry syncing it on this device, if any.
+    pub entry_id: Option<String>,
+}
+
+/// An invite link's details (`GET /invite/{token}`).
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct ServerInvite {
+    pub username: String,
+    pub server: String,
+}
+
+/// Implemented in Swift. Called on Halo's sync thread with no lock held:
+/// don't call blocking `ServerAccount` methods from inside.
+#[uniffi::export(with_foreign)]
+pub trait ServerAccountListener: Send + Sync {
+    /// Store the rotated refresh token (replacing the old one) and return
+    /// true only once it is stored. Until then the new session isn't used.
+    fn save_refresh_token(&self, account_id: String, token: String) -> bool;
+    /// `status()` or `info()` may have changed.
+    fn status_changed(&self, account_id: String);
+    /// `vault_status(entry_id)` may have changed.
+    fn vault_status_changed(&self, entry_id: String);
+    /// The vault was deleted on the server or access to it was removed:
+    /// offer an export, then remove the local copy.
+    fn vault_gone(&self, entry_id: String);
+}
+
+// --- errors ----------------------------------------------------------------------
+
+pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
+    use ErrorKind as K;
+    match e {
+        ClientError::Unreachable(_) => HaloError::new(
+            K::ServerUnreachable,
+            format!("Can't reach {host}. Check the address and your connection."),
+            true,
+        ),
+        ClientError::Certificate(_) => HaloError::new(
+            K::ServerUnreachable,
+            format!("{host}'s certificate isn't trusted by this device."),
+            false,
+        ),
+        ClientError::UpdateRequired(_) => HaloError::new(
+            K::UpdateRequired,
+            "Update Halo to keep using this server.",
+            false,
+        ),
+        ClientError::SignedOut(_) => {
+            HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
+        }
+        ClientError::Persist(_) => HaloError::new(
+            K::Storage,
+            "Halo couldn't save the server sign-in. Try again.",
+            true,
+        ),
+        ClientError::Protocol(_) => HaloError::new(
+            K::Unexpected,
+            format!("{host} sent a reply Halo doesn't understand."),
+            true,
+        ),
+        ClientError::Api { error, .. } => match error.code {
+            ErrorCode::InvalidCredentials => HaloError::new(
+                K::SignInFailed,
+                "The username, password or code is wrong.",
+                true,
+            ),
+            ErrorCode::TotpLocked => HaloError::new(
+                K::Throttled,
+                "Too many wrong codes. Try again in 15 minutes.",
+                true,
+            ),
+            ErrorCode::Throttled => HaloError::new(
+                K::Throttled,
+                match error.retry_after {
+                    Some(s) => format!("Too many attempts. Try again in {s} seconds."),
+                    None => "Too many attempts. Try again later.".into(),
+                },
+                true,
+            ),
+            code if code.requires_sign_in() => {
+                HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
+            }
+            ErrorCode::Unauthorized => {
+                HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
+            }
+            ErrorCode::WeakPassword | ErrorCode::BadRequest => {
+                HaloError::new(K::Invalid, error.message, false)
+            }
+            ErrorCode::NotFound | ErrorCode::InviteInvalid => {
+                HaloError::new(K::NotFound, error.message, false)
+            }
+            _ => HaloError::new(K::Unexpected, error.message, true),
+        },
+    }
+}
+
+/// True when the page is empty or at least one live record decrypts with
+/// `vk` (records sealed under per-credential keys don't count either way).
+fn first_page_opens(vk: &VaultKey, records: &[halo_server_api::RecordOut]) -> bool {
+    use halo_core_vault::{open, Envelope, RecordAad};
+    let mut tried = false;
+    for r in records.iter().filter(|r| !r.deleted) {
+        let (Ok(id), Ok(env)) = (
+            Uuid::parse_str(&r.id),
+            Envelope::from_bytes(r.envelope.as_bytes()),
+        ) else {
+            continue;
+        };
+        tried = true;
+        let aad = RecordAad {
+            record_id: id,
+            record_type: &r.rtype,
+            schema_version: r.schema,
+        };
+        if open(vk, env.key_id, &aad, &env).is_ok() {
+            return true;
+        }
+    }
+    !tried
+}
+
+fn vault_error(e: halo_core_vault::VaultError) -> HaloError {
+    HaloError::from_vault(e)
+}
+
+// --- the account -------------------------------------------------------------------
+
+struct Inner {
+    record: AccountRecord,
+    session: Option<Arc<Session>>,
+    keys: Option<UserKeyPair>,
+    sync: Option<ServerSync>,
+    /// Entry ids of vaults reported gone.
+    gone: Vec<String>,
+    /// Vault id -> entry id of the vaults syncing, so state changes don't
+    /// open every core to find their entry.
+    vault_entries: HashMap<Uuid, String>,
+}
+
+struct Shared {
+    registry: Weak<VaultRegistry>,
+    root: PathBuf,
+    url: ServerUrl,
+    api: ApiClient,
+    inner: Mutex<Inner>,
+    listener: Mutex<Option<Arc<dyn ServerAccountListener>>>,
+    timing: Timing,
+}
+
+/// A signed-in (or signed-out) account on one server. Get it from the
+/// registry (`sign_in_to_server`, `server_accounts`, `server_account`).
+#[derive(uniffi::Object)]
+pub struct ServerAccount {
+    shared: Arc<Shared>,
+}
+
+fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
+}
+
+impl fmt::Debug for ServerAccount {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("ServerAccount")
+    }
+}
+
+struct Sink {
+    shared: Weak<Shared>,
+}
+
+impl TokenSink for Sink {
+    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
+        let shared = self.shared.upgrade().ok_or("the account was closed")?;
+        let listener = lock(&shared.listener)
+            .clone()
+            .ok_or("no listener to store the token")?;
+        let account = shared.account_id();
+        if listener.save_refresh_token(account, token.to_owned()) {
+            Ok(())
+        } else {
+            Err("the Keychain refused the token".into())
+        }
+    }
+}
+
+struct Observer {
+    shared: Weak<Shared>,
+}
+
+impl SyncObserver for Observer {
+    fn server_state(&self, state: SyncState) {
+        let Some(shared) = self.shared.upgrade() else {
+            return;
+        };
+        if state == SyncState::SignedOut {
+            // "That server's vaults lock with Sign in again" (spec §5.3).
+            for core in shared.cores() {
+                core.lock();
+            }
+        }
+        if let Some(l) = shared.listener() {
+            l.status_changed(shared.account_id());
+        }
+    }
+
+    fn vault_state(&self, vault: Uuid, _state: SyncState) {
+        let Some(shared) = self.shared.upgrade() else {
+            return;
+        };
+        if let (Some(entry), Some(l)) = (shared.entry_for_vault(vault), shared.listener()) {
+            l.vault_status_changed(entry);
+        }
+    }
+
+    fn vault_gone(&self, vault: Uuid) {
+        let Some(shared) = self.shared.upgrade() else {
+            return;
+        };
+        let Some(entry) = shared.entry_for_vault(vault) else {
+            return;
+        };
+        if let Ok(registry) = shared.registry() {
+            if let Ok(core) = registry.core(entry.clone()) {
+                core.set_server_hook(None);
+            }
+        }
+        lock(&shared.inner).gone.push(entry.clone());
+        if let Some(l) = shared.listener() {
+            l.vault_gone(entry);
+        }
+    }
+}
+
+impl Shared {
+    /// The listener, cloned so no lock is held while calling it.
+    fn listener(&self) -> Option<Arc<dyn ServerAccountListener>> {
+        lock(&self.listener).clone()
+    }
+
+    fn account_id(&self) -> String {
+        lock(&self.inner).record.account_id.clone()
+    }
+
+    fn user_id(&self) -> Uuid {
+        lock(&self.inner).record.user_id
+    }
+
+    fn host(&self) -> String {
+        self.url.host().to_owned()
+    }
+
+    fn registry(&self) -> Result<Arc<VaultRegistry>, HaloError> {
+        self.registry
+            .upgrade()
+            .ok_or_else(|| HaloError::unexpected("Halo's vault list was closed."))
+    }
+
+    fn entries(&self) -> Vec<VaultEntry> {
+        self.registry
+            .upgrade()
+            .map(|r| r.server_entries(&self.account_id()))
+            .unwrap_or_default()
+    }
+
+    fn cores(&self) -> Vec<Arc<HaloCore>> {
+        let Ok(registry) = self.registry() else {
+            return Vec::new();
+        };
+        self.entries()
+            .into_iter()
+            .filter_map(|e| registry.core(e.id).ok())
+            .collect()
+    }
+
+    fn entry_for_vault(&self, vault: Uuid) -> Option<String> {
+        if let Some(id) = lock(&self.inner).vault_entries.get(&vault) {
+            return Some(id.clone());
+        }
+        let registry = self.registry().ok()?;
+        let found = self.entries().into_iter().find_map(|e| {
+            let core = registry.core(e.id.clone()).ok()?;
+            (core.header_vault_id() == Some(vault)).then_some(e.id)
+        })?;
+        lock(&self.inner).vault_entries.insert(vault, found.clone());
+        Some(found)
+    }
+
+    fn session(&self) -> Result<Arc<Session>, HaloError> {
+        lock(&self.inner).session.clone().ok_or_else(|| {
+            HaloError::new(
+                ErrorKind::SignedOut,
+                format!("Sign in to {} again.", self.host()),
+                false,
+            )
+        })
+    }
+
+    fn sync_label(&self) -> String {
+        format!("{}#{}", self.url, self.account_id())
+    }
+
+    /// Starts syncing one vault: the engine in server mode, the driver
+    /// worker, and the core's outbox hook.
+    fn attach_sync(
+        self: &Arc<Self>,
+        entry_id: &str,
+        core: &Arc<HaloCore>,
+    ) -> Result<(), HaloError> {
+        let Some(vault) = core.header_vault_id() else {
+            return Ok(());
+        };
+        let sync = core.clone().sync();
+        if !sync.is_server_mode()? {
+            return Ok(());
+        }
+        let mut inner = lock(&self.inner);
+        inner.vault_entries.insert(vault, entry_id.to_owned());
+        let Some(driver) = inner.sync.as_ref() else {
+            return Ok(());
+        };
+        driver.add_vault(vault, Arc::new(ServerEngine { sync }));
+        let weak = Arc::downgrade(self);
+        core.set_server_hook(Some(Arc::new(move || {
+            if let Some(shared) = weak.upgrade() {
+                if let Some(driver) = lock(&shared.inner).sync.as_ref() {
+                    driver.local_change(vault);
+                }
+            }
+        })));
+        Ok(())
+    }
+
+    /// (Re)starts the driver with `session` and every server vault of this account.
+    fn start(self: &Arc<Self>, session: Arc<Session>) -> Result<(), HaloError> {
+        let observer = Arc::new(Observer {
+            shared: Arc::downgrade(self),
+        });
+        let driver = ServerSync::start(runtime()?.handle(), session.clone(), observer, self.timing);
+        {
+            let mut inner = lock(&self.inner);
+            inner.session = Some(session);
+            inner.gone.clear();
+            if let Some(old) = inner.sync.replace(driver) {
+                old.stop();
+            }
+        }
+        let registry = self.registry()?;
+        for entry in self.entries() {
+            let core = registry.core(entry.id.clone())?;
+            self.attach_sync(&entry.id, &core)?;
+        }
+        Ok(())
+    }
+
+    /// Stops syncing one vault: its worker and the core's outbox hook. Before
+    /// the vault is removed or locked for good.
+    fn detach(&self, core: &Arc<HaloCore>) {
+        core.set_server_hook(None);
+        let Some(vault) = core.header_vault_id() else {
+            return;
+        };
+        let mut inner = lock(&self.inner);
+        inner.vault_entries.remove(&vault);
+        if let Some(driver) = inner.sync.as_ref() {
+            driver.remove_vault(vault);
+        }
+    }
+
+    fn stop(&self) {
+        let driver = {
+            let mut inner = lock(&self.inner);
+            inner.session = None;
+            inner.keys = None;
+            inner.sync.take()
+        };
+        if let Some(d) = driver {
+            d.stop();
+        }
+        for core in self.cores() {
+            core.set_server_hook(None);
+        }
+    }
+
+    /// `POST /auth/signout` with the current session, best effort. True when
+    /// the server revoked the device (or had already).
+    fn revoke_on_server(&self) -> bool {
+        let Ok(session) = self.session() else {
+            return false;
+        };
+        let api = self.api.clone();
+        let result = block_on(session.call(|access| {
+            let api = api.clone();
+            async move { api.sign_out(&access).await }
+        }));
+        matches!(result, Ok(Ok(())) | Ok(Err(ClientError::SignedOut(_))))
+    }
+
+    fn keys_public(&self) -> Result<UserPublicKeys, HaloError> {
+        lock(&self.inner)
+            .keys
+            .as_ref()
+            .map(UserKeyPair::public)
+            .ok_or_else(locked_keys)
+    }
+
+    fn with_keys<R>(&self, f: impl FnOnce(&UserKeyPair) -> R) -> Result<R, HaloError> {
+        let inner = lock(&self.inner);
+        let keys = inner.keys.as_ref().ok_or_else(locked_keys)?;
+        Ok(f(keys))
+    }
+
+    fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
+        let bytes = self.with_keys(|k| k.private_bytes())?;
+        UserKeyPair::from_private_bytes(&bytes).map_err(vault_error)
+    }
+
+    fn set_keys(&self, keys: UserKeyPair) -> KeyHandoff {
+        let handoff = KeyHandoff {
+            bytes: keys.private_bytes().to_vec(),
+        };
+        lock(&self.inner).keys = Some(keys);
+        handoff
+    }
+
+    /// Runs an authenticated call, mapping errors for Swift.
+    fn call<T, F, Fut>(&self, f: F) -> Result<T, HaloError>
+    where
+        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
+        Fut: std::future::Future<Output = Result<T, ClientError>>,
+    {
+        let session = self.session()?;
+        let host = self.host();
+        let api = self.api.clone();
+        block_on(session.call(|access| f(api.clone(), access)))?.map_err(|e| from_client(e, &host))
+    }
+
+    fn fetch_key_pair(&self) -> Result<(KeyPair, UserPublicKeys), HaloError> {
+        let pair = self
+            .call(|api, access| async move { api.key_pair(&access).await })?
+            .ok_or_else(|| {
+                HaloError::new(
+                    ErrorKind::NoKeyPair,
+                    "This account has no key pair yet. Set one up.",
+                    false,
+                )
+            })?;
+        let public = UserPublicKeys::from_slices(
+            pair.public_x25519.as_bytes(),
+            pair.public_ed25519.as_bytes(),
+        )
+        .map_err(vault_error)?;
+        Ok((pair, public))
+    }
+}
+
+fn locked_keys() -> HaloError {
+    HaloError::new(
+        ErrorKind::Locked,
+        "Unlock your server account with your Halo passphrase first.",
+        false,
+    )
+}
+
+impl ServerAccount {
+    fn new(
+        registry: &Arc<VaultRegistry>,
+        record: AccountRecord,
+        timing: Timing,
+    ) -> Result<Arc<Self>, HaloError> {
+        let url = ServerUrl::parse(&record.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
+        Ok(Arc::new(ServerAccount {
+            shared: Arc::new(Shared {
+                registry: Arc::downgrade(registry),
+                root: registry.root().to_path_buf(),
+                api: ApiClient::new(url.clone()),
+                url,
+                inner: Mutex::new(Inner {
+                    record,
+                    session: None,
+                    keys: None,
+                    sync: None,
+                    gone: Vec::new(),
+                    vault_entries: HashMap::new(),
+                }),
+                listener: Mutex::new(None),
+                timing,
+            }),
+        }))
+    }
+
+    fn save_record(&self) -> Result<(), HaloError> {
+        let record = lock(&self.shared.inner).record.clone();
+        let mut all = read_accounts(&self.shared.root)?;
+        match all.iter_mut().find(|a| a.account_id == record.account_id) {
+            Some(existing) => *existing = record,
+            None => all.push(record),
+        }
+        write_accounts(&self.shared.root, &all)
+    }
+
+    pub(crate) fn account_id(&self) -> String {
+        self.shared.account_id()
+    }
+
+    /// Stops syncing a vault that is about to be removed or locked for good.
+    pub(crate) fn detach(&self, core: &Arc<HaloCore>) {
+        self.shared.detach(core);
+    }
+
+    pub(crate) fn sync_label(&self) -> String {
+        self.shared.sync_label()
+    }
+}
+
+#[uniffi::export]
+impl ServerAccount {
+    pub fn info(&self) -> ServerAccountInfo {
+        let inner = lock(&self.shared.inner);
+        let settings = inner.session.as_ref().and_then(|s| s.last_settings());
+        ServerAccountInfo {
+            account_id: inner.record.account_id.clone(),
+            url: inner.record.url.clone(),
+            host: self.shared.host(),
+            username: inner.record.username.clone(),
+            device_id: inner.record.device_id.to_string(),
+            plain_http: self.shared.url.is_plain_http(),
+            key_pair_unlocked: inner.keys.is_some(),
+            passphrase_every_days: settings.and_then(|s| s.passphrase_every_days),
+        }
+    }
+
+    /// Retains the listener. Set it before `resume`, so rotated refresh
+    /// tokens can be stored. Capture the owner weakly, or clear with `None`.
+    pub fn set_listener(&self, listener: Option<Arc<dyn ServerAccountListener>>) {
+        *lock(&self.shared.listener) = listener;
+    }
+
+    /// On launch: the refresh token and (when unlocked with biometrics) the
+    /// private key bytes from the Keychain. Starts syncing. No network call
+    /// is needed; a refused session shows as `SignedOut`. An empty token (none
+    /// in the Keychain) is `SignedOut` at once: show "Sign in again".
+    pub fn resume(
+        &self,
+        refresh_token: String,
+        private_key: Option<Vec<u8>>,
+    ) -> Result<(), HaloError> {
+        let refresh_token = Zeroizing::new(refresh_token);
+        if refresh_token.trim().is_empty() && self.shared.session().is_err() {
+            return Err(HaloError::new(
+                ErrorKind::SignedOut,
+                format!("Sign in to {} again.", self.shared.host()),
+                false,
+            ));
+        }
+        if let Some(bytes) = private_key {
+            let bytes = Zeroizing::new(bytes);
+            let keys = UserKeyPair::from_private_bytes(&bytes)
+                .map_err(|_| HaloError::invalid("A server key is 64 bytes."))?;
+            lock(&self.shared.inner).keys = Some(keys);
+        }
+        if self.shared.session().is_ok() {
+            return Ok(());
+        }
+        let session = Arc::new(Session::resume(
+            self.shared.api.clone(),
+            refresh_token.to_string(),
+            Arc::new(Sink {
+                shared: Arc::downgrade(&self.shared),
+            }),
+        ));
+        self.shared.start(session)
+    }
+
+    pub fn status(&self) -> ServerStatus {
+        let inner = lock(&self.shared.inner);
+        match &inner.sync {
+            Some(d) => d.state().into(),
+            None => ServerStatus::SignedOut,
+        }
+    }
+
+    /// The vault's sync state; `None` when it isn't one of this account's
+    /// syncing vaults (e.g. not created yet, or gone).
+    pub fn vault_status(&self, entry_id: String) -> Option<ServerStatus> {
+        let registry = self.shared.registry().ok()?;
+        let vault = registry.core(entry_id).ok()?.header_vault_id()?;
+        let inner = lock(&self.shared.inner);
+        inner.sync.as_ref()?.vault_state(vault).map(Into::into)
+    }
+
+    /// Pull and push every vault now.
+    pub fn sync_now(&self) {
+        if let Some(d) = lock(&self.shared.inner).sync.as_ref() {
+            d.sync_now(None);
+        }
+    }
+
+    /// First device: makes the key pair, uploads both wraps, returns the
+    /// Recovery Key to show and the private bytes for the Keychain. Slow.
+    /// `KeyPairExists`: another device was first; use `unlock_key_pair`.
+    pub fn setup_key_pair(&self, passphrase: String) -> Result<KeyPairSetup, HaloError> {
+        let passphrase = Zeroizing::new(passphrase);
+        let kdf = self.shared.registry()?.kdf();
+        let new = create_user_keys(&passphrase, kdf).map_err(vault_error)?;
+        drop(passphrase);
+        let public = new.keys.public();
+        let pair = KeyPair {
+            public_x25519: Blob(public.x25519.to_vec()),
+            public_ed25519: Blob(public.ed25519.to_vec()),
+            wrapped_by_passphrase: Blob(new.wrapped_by_passphrase.clone()),
+            wrapped_by_recovery: Blob(new.wrapped_by_recovery.clone()),
+        };
+        let host = self.shared.host();
+        let session = self.shared.session()?;
+        let api = self.shared.api.clone();
+        let put = block_on(session.call(|access| {
+            let (api, pair) = (api.clone(), pair.clone());
+            async move { api.put_key_pair(&access, &pair).await }
+        }))?;
+        match put {
+            Ok(()) => {}
+            Err(e) if e.status() == Some(409) => {
+                return Err(HaloError::new(
+                    ErrorKind::KeyPairExists,
+                    "Another device already set up this account. Enter your Halo passphrase.",
+                    false,
+                ))
+            }
+            Err(e) => return Err(from_client(e, &host)),
+        }
+        let recovery_code = new.recovery_key.display();
+        Ok(KeyPairSetup {
+            recovery_code,
+            private_key: self.shared.set_keys(new.keys),
+        })
+    }
+
+    /// Later device (or after a sign-in): fetches the key pair and opens it
+    /// with the Halo passphrase. Slow. Returns the private bytes for the Keychain.
+    pub fn unlock_key_pair(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
+        let passphrase = Zeroizing::new(passphrase);
+        let (pair, public) = self.shared.fetch_key_pair()?;
+        let keys = UserKeyPair::unwrap_with_passphrase(
+            pair.wrapped_by_passphrase.as_bytes(),
+            &passphrase,
+            &public,
+        )
+        .map_err(vault_error)?;
+        Ok(self.shared.set_keys(keys))
+    }
+
+    /// "Use Recovery Key instead". Slow.
+    pub fn unlock_key_pair_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
+        let code = Zeroizing::new(code);
+        let recovery = RecoveryKey::parse(&code).map_err(vault_error)?;
+        drop(code);
+        let (pair, public) = self.shared.fetch_key_pair()?;
+        let keys = UserKeyPair::unwrap_with_recovery(
+            pair.wrapped_by_recovery.as_bytes(),
+            &recovery,
+            &public,
+        )
+        .map_err(vault_error)?;
+        Ok(self.shared.set_keys(keys))
+    }
+
+    /// Re-wraps the private keys under a new Halo passphrase (the old one
+    /// must open the server's current wrap). Slow. The private bytes, and so
+    /// the Keychain item, are unchanged.
+    pub fn change_passphrase(&self, old: String, new: String) -> Result<(), HaloError> {
+        let (old, new) = (Zeroizing::new(old), Zeroizing::new(new));
+        let kdf = self.shared.registry()?.kdf();
+        let (pair, public) = self.shared.fetch_key_pair()?;
+        let keys = UserKeyPair::unwrap_with_passphrase(
+            pair.wrapped_by_passphrase.as_bytes(),
+            &old,
+            &public,
+        )
+        .map_err(vault_error)?;
+        let wrapped = keys.wrap_with_passphrase(&new, kdf).map_err(vault_error)?;
+        let update = PassphraseUpdate {
+            wrapped_by_passphrase: Blob(wrapped),
+        };
+        self.shared.call(|api, access| {
+            let update = update.clone();
+            async move { api.update_passphrase_wrap(&access, &update).await }
+        })?;
+        lock(&self.shared.inner).keys = Some(keys);
+        Ok(())
+    }
+
+    /// Changes the account's password (TOTP required).
+    pub fn change_password(
+        &self,
+        current: String,
+        new: String,
+        totp: String,
+    ) -> Result<(), HaloError> {
+        let request = ChangePasswordRequest { current, new, totp };
+        let result = self.shared.call(|api, access| {
+            let request = request.clone();
+            async move { api.change_password(&access, &request).await }
+        });
+        let mut request = request;
+        request.current.zeroize();
+        request.new.zeroize();
+        result
+    }
+
+    /// Signs this device out: always stops syncing, forgets the keys, locks
+    /// this server's vaults and tells the listener, here and now. Local
+    /// copies stay; Swift then deletes the account's Keychain items. Returns
+    /// whether the server also revoked the device (false when it couldn't be
+    /// reached or refused: an admin can still revoke it in the web admin).
+    pub fn sign_out(&self) -> bool {
+        let revoked = self.shared.revoke_on_server();
+        self.shared.stop();
+        for core in self.shared.cores() {
+            core.lock();
+        }
+        if let Some(l) = self.shared.listener() {
+            l.status_changed(self.shared.account_id());
+        }
+        revoked
+    }
+
+    /// Renames this device on the server (as shown in the web admin). Empty
+    /// becomes "Unnamed device"; longer than 100 characters is cut.
+    pub fn rename_device(&self, name: String) -> Result<(), HaloError> {
+        self.shared.call(|api, access| {
+            let name = name.clone();
+            async move { api.rename_device(&access, &name).await }
+        })
+    }
+
+    /// The vaults this user has on the server.
+    pub fn list_vaults(&self) -> Result<Vec<ServerVaultInfo>, HaloError> {
+        let list = self
+            .shared
+            .call(|api, access| async move { api.vaults(&access).await })?;
+        let registry = self.shared.registry()?;
+        let mut out = Vec::new();
+        for v in list.vaults {
+            out.push(ServerVaultInfo {
+                vault_id: v.id.to_string(),
+                created_at: v.created_at,
+                entry_id: registry.entry_for_vault(v.id)?.map(|e| e.id),
+            });
+        }
+        Ok(out)
+    }
+
+    /// Creates a server vault named `name` and registers it, unlocked and syncing.
+    pub fn create_vault(&self, name: String) -> Result<VaultEntry, HaloError> {
+        let public = self.shared.keys_public()?;
+        let (vault, user) = (Uuid::new_v4(), self.shared.user_id());
+        let vk = VaultKey::generate();
+        let grant = seal_vault_key(&public, vault, user, &vk).map_err(vault_error)?;
+        let request = CreateVaultRequest {
+            id: vault,
+            wrapped_vk: Blob(grant.clone()),
+        };
+        self.shared.call(|api, access| {
+            let request = request.clone();
+            async move { api.create_vault(&access, &request).await }
+        })?;
+        self.register(vault, vk, &grant, &name, true)
+    }
+
+    /// Adds an existing server vault to this device (`list_vaults`), unlocked
+    /// and syncing. Its name arrives with the first pull: call
+    /// `VaultRegistry.set_cached_name` with `HaloCore.vault_name()` then.
+    pub fn attach_vault(&self, vault_id: String) -> Result<VaultEntry, HaloError> {
+        let vault = Uuid::parse_str(&vault_id).map_err(|_| HaloError::not_found())?;
+        let registry = self.shared.registry()?;
+        if let Some(existing) = registry.entry_for_vault(vault)? {
+            return Err(HaloError::invalid(&format!(
+                "This vault is already on this device as \"{}\".",
+                existing.name
+            )));
+        }
+        let list = self
+            .shared
+            .call(|api, access| async move { api.vaults(&access).await })?;
+        let summary = list
+            .vaults
+            .into_iter()
+            .find(|v| v.id == vault)
+            .ok_or_else(HaloError::not_found)?;
+        let grant = summary.grant.wrapped_vk.into_bytes();
+        let user = self.shared.user_id();
+        let vk = self
+            .shared
+            .with_keys(|keys| open_vault_key(keys, vault, user, &grant))?
+            .map_err(|_| {
+                HaloError::new(
+                    ErrorKind::WrongVaultKey,
+                    "Your server key doesn't open this vault.",
+                    false,
+                )
+            })?;
+        // Until grants are signed (slice 3) a new device trusts the server's
+        // grant. The cheap check: the key must open the vault's own records.
+        let page = self.shared.call(|api, access| async move {
+            api.changes(&access, vault, 0, MAX_CHANGES_LIMIT).await
+        })?;
+        if !first_page_opens(&vk, &page.records) {
+            return Err(HaloError::new(
+                ErrorKind::WrongVaultKey,
+                "The server's key for this vault doesn't open its records.",
+                false,
+            ));
+        }
+        self.register(vault, vk, &grant, "Halo", false)
+    }
+
+    /// Unlocks one of this account's vaults with the key pair (offline too).
+    /// Returns the vault key, which Swift may keep like any other vault's.
+    pub fn unlock_vault(&self, entry_id: String) -> Result<KeyHandoff, HaloError> {
+        let core = self.shared.registry()?.core(entry_id)?;
+        // A copy, so no account lock is held while the core unlocks (its
+        // outbox hook takes that lock).
+        let keys = self.shared.keys_copy()?;
+        core.unlock_with_grant(&keys)
+    }
+}
+
+impl ServerAccount {
+    /// Stops syncing without telling the server (as when the app quits).
+    #[cfg(test)]
+    pub(crate) fn sign_out_locally_for_tests(&self) {
+        self.shared.stop();
+    }
+
+    /// The vaults the driver is syncing (tests).
+    #[cfg(test)]
+    pub(crate) fn syncing_vaults(&self) -> Vec<Uuid> {
+        lock(&self.shared.inner)
+            .sync
+            .as_ref()
+            .map(|d| d.vaults())
+            .unwrap_or_default()
+    }
+
+    /// Registers a vault, makes its core a server vault and starts syncing.
+    fn register(
+        &self,
+        vault: Uuid,
+        vk: VaultKey,
+        grant: &[u8],
+        name: &str,
+        set_name: bool,
+    ) -> Result<VaultEntry, HaloError> {
+        let registry = self.shared.registry()?;
+        let url = self.shared.url.to_string();
+        let entry = registry.add_server_entry(vault, &url, &self.account_id(), name)?;
+        let result = (|| {
+            let core = registry.core(entry.id.clone())?;
+            core.create_server_vault(vault, vk, grant, self.shared.user_id())?;
+            core.clone().sync().enable_server(&self.sync_label())?;
+            if set_name {
+                core.set_vault_name(entry.name.clone())?;
+            }
+            self.shared.attach_sync(&entry.id, &core)?;
+            Ok::<_, HaloError>(core)
+        })();
+        match result {
+            Ok(_) => Ok(entry),
+            Err(e) => {
+                let _ = registry.remove(entry.id, true);
+                Err(e)
+            }
+        }
+    }
+}
+
+// --- registry glue -----------------------------------------------------------------
+
+/// The accounts the registry has opened, keyed by account id.
+#[derive(Default)]
+pub(crate) struct Accounts {
+    map: HashMap<String, Arc<ServerAccount>>,
+}
+
+impl Accounts {
+    pub(crate) fn get(&self, account_id: &str) -> Option<Arc<ServerAccount>> {
+        self.map.get(account_id).cloned()
+    }
+}
+
+impl VaultRegistry {
+    fn account_from(
+        self: &Arc<Self>,
+        accounts: &mut Accounts,
+        record: AccountRecord,
+    ) -> Result<Arc<ServerAccount>, HaloError> {
+        if let Some(a) = accounts.map.get(&record.account_id) {
+            return Ok(a.clone());
+        }
+        let account = ServerAccount::new(self, record.clone(), self.server_timing())?;
+        accounts.map.insert(record.account_id, account.clone());
+        Ok(account)
+    }
+}
+
+#[uniffi::export]
+impl VaultRegistry {
+    /// Every server account in `servers.json` (signed in or not).
+    pub fn server_accounts(self: Arc<Self>) -> Result<Vec<Arc<ServerAccount>>, HaloError> {
+        let records = read_accounts(self.root())?;
+        let mut accounts = self.accounts()?;
+        records
+            .into_iter()
+            .map(|r| self.account_from(&mut accounts, r))
+            .collect()
+    }
+
+    pub fn server_account(
+        self: Arc<Self>,
+        account_id: String,
+    ) -> Result<Arc<ServerAccount>, HaloError> {
+        let record = read_accounts(self.root())?
+            .into_iter()
+            .find(|r| r.account_id == account_id)
+            .ok_or_else(HaloError::not_found)?;
+        let mut accounts = self.accounts()?;
+        self.account_from(&mut accounts, record)
+    }
+
+    /// Signs in (registering this device) and starts syncing the account's
+    /// vaults on this device. Signing in again to the same server and user
+    /// (after `SignedOut`) reuses the account and its vaults. Another user on
+    /// a server that already has an account is refused: sign that one out
+    /// and remove it first.
+    pub fn sign_in_to_server(
+        self: Arc<Self>,
+        request: ServerSignIn,
+    ) -> Result<ServerSignedIn, HaloError> {
+        let url = ServerUrl::parse(&request.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
+        let api = ApiClient::new(url.clone());
+        let mut wire = SignInRequest {
+            username: request.username.trim().to_owned(),
+            password: request.password,
+            totp: request.totp.trim().to_owned(),
+            device: DeviceInfo {
+                name: request.device_name,
+                platform: request.platform,
+            },
+        };
+        let result = block_on(api.sign_in(&wire))?;
+        wire.password.zeroize();
+        let resp = result.map_err(|e| from_client(e, url.host()))?;
+        let record = AccountRecord {
+            account_id: resp.user_id.to_string(),
+            url: url.to_string(),
+            username: wire.username.clone(),
+            user_id: resp.user_id,
+            device_id: resp.device_id,
+        };
+        let existing = read_accounts(self.root())?;
+        if let Some(other) = existing
+            .iter()
+            .find(|a| a.url == record.url && a.account_id != record.account_id)
+        {
+            // Don't leave a registered device behind.
+            let _ = block_on(api.sign_out(&resp.access));
+            return Err(HaloError::invalid(&format!(
+                "This server already has an account on this Mac or iPhone ({}). Sign out of it and remove it first.",
+                other.username
+            )));
+        }
+        let account = {
+            let mut accounts = self.accounts()?;
+            self.account_from(&mut accounts, record.clone())?
+        };
+        lock(&account.shared.inner).record = record;
+        account.save_record()?;
+        let session = Arc::new(Session::signed_in(
+            api,
+            &resp,
+            Arc::new(Sink {
+                shared: Arc::downgrade(&account.shared),
+            }),
+        ));
+        {
+            // A new session replaces a refused one; the keys stay if unlocked.
+            let mut inner = lock(&account.shared.inner);
+            inner.session = None;
+        }
+        account.shared.start(session)?;
+        Ok(ServerSignedIn {
+            account,
+            refresh_token: resp.refresh.clone(),
+            has_key_pair: resp.has_keypair,
+        })
+    }
+
+    /// Forgets an account that no vault uses any more. A signed-in device is
+    /// revoked on the server first (best effort), so no live device is left
+    /// behind.
+    pub fn remove_server_account(&self, account_id: String) -> Result<(), HaloError> {
+        if !self.server_entries(&account_id).is_empty() {
+            return Err(HaloError::in_use(
+                "Remove this server's vaults from this device first.".into(),
+            ));
+        }
+        let account = self.accounts()?.map.remove(&account_id);
+        if let Some(account) = account {
+            account.shared.revoke_on_server();
+            account.shared.stop();
+        }
+        let mut all = read_accounts(self.root())?;
+        all.retain(|a| a.account_id != account_id);
+        write_accounts(self.root(), &all)
+    }
+}
+
+/// `GET /invite/{token}` for an invite link: who it is for.
+#[uniffi::export]
+pub fn server_invite_info(url: String, token: String) -> Result<ServerInvite, HaloError> {
+    let url = ServerUrl::parse(&url).map_err(|e| HaloError::invalid(&e.to_string()))?;
+    let host = url.host().to_owned();
+    let info = block_on(ApiClient::new(url).invite(&token))?.map_err(|e| from_client(e, &host))?;
+    Ok(ServerInvite {
+        username: info.username,
+        server: info.server,
+    })
+}
+
+impl VaultRegistry {
+    pub(crate) fn accounts(&self) -> Result<MutexGuard<'_, Accounts>, HaloError> {
+        self.server_accounts_slot()
+            .lock()
+            .map_err(|_| HaloError::unexpected("Halo's server list failed. Restart Halo."))
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::server_testing::{eventually, Device, Harness};
+    use crate::{Position, VaultKind, VaultState};
+
+    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
+        r.err().expect("expected an error").kind()
+    }
+
+    #[test]
+    fn sign_in_records_the_account() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let mut bad = h.sign_in_form("Mac");
+        bad.totp = "000000".into();
+        assert_eq!(
+            kind(mac.registry.clone().sign_in_to_server(bad)),
+            ErrorKind::SignInFailed
+        );
+        let mut public = h.sign_in_form("Mac");
+        public.url = "http://halo.example.com".into();
+        assert_eq!(
+            kind(mac.registry.clone().sign_in_to_server(public)),
+            ErrorKind::Invalid
+        );
+        let signed = h.sign_in(&mac);
+        assert!(!signed.has_key_pair);
+        assert!(!signed.refresh_token.is_empty());
+        let info = signed.account.info();
+        assert_eq!(info.account_id, h.user.id.to_string());
+        assert_eq!(info.username, "ada");
+        assert_eq!(info.host, "127.0.0.1");
+        assert!(info.plain_http);
+        assert!(!info.key_pair_unlocked);
+        assert!(!format!("{signed:?}").contains(&signed.refresh_token));
+        let listed = mac.registry.clone().server_accounts().unwrap();
+        assert_eq!(listed.len(), 1);
+        assert!(Arc::ptr_eq(&listed[0], &signed.account));
+        let text = std::fs::read_to_string(mac.dir.path().join(ACCOUNTS_FILE)).unwrap();
+        assert!(text.contains("\"username\": \"ada\""));
+        assert!(!text.contains(&signed.refresh_token));
+        eventually("synced", || signed.account.status() == ServerStatus::Synced);
+    }
+
+    #[test]
+    fn the_key_pair_is_set_up_once_and_unlocked_elsewhere() {
+        let h = Harness::new();
+        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+        let a = h.sign_in(&mac).account;
+        let b = h.sign_in(&phone).account;
+        assert_eq!(kind(b.unlock_key_pair("pw".into())), ErrorKind::NoKeyPair);
+        let setup = a.setup_key_pair("correct horse".into()).unwrap();
+        assert_eq!(setup.private_key.bytes.len(), 64);
+        assert!(a.info().key_pair_unlocked);
+        assert_eq!(
+            kind(b.setup_key_pair("other".into())),
+            ErrorKind::KeyPairExists
+        );
+        assert_eq!(
+            kind(b.unlock_key_pair("wrong".into())),
+            ErrorKind::WrongPassphrase
+        );
+        let opened = b.unlock_key_pair("correct horse".into()).unwrap();
+        assert_eq!(opened.bytes, setup.private_key.bytes);
+        let recovered = b
+            .unlock_key_pair_with_recovery(setup.recovery_code.to_lowercase())
+            .unwrap();
+        assert_eq!(recovered.bytes, setup.private_key.bytes);
+
+        a.change_passphrase("correct horse".into(), "battery staple".into())
+            .unwrap();
+        assert_eq!(
+            kind(b.unlock_key_pair("correct horse".into())),
+            ErrorKind::WrongPassphrase
+        );
+        assert!(b.unlock_key_pair("battery staple".into()).is_ok());
+        assert_eq!(
+            kind(a.change_passphrase("nope".into(), "x".into())),
+            ErrorKind::WrongPassphrase
+        );
+    }
+
+    #[test]
+    fn vaults_are_created_attached_and_unlocked_with_the_key_pair() {
+        let h = Harness::new();
+        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+        let a = h.sign_in(&mac).account;
+        let b = h.sign_in(&phone).account;
+        assert_eq!(kind(a.create_vault("Team".into())), ErrorKind::Locked);
+        a.setup_key_pair("pw".into()).unwrap();
+        let entry = a.create_vault("Team".into()).unwrap();
+        assert_eq!(
+            entry.kind,
+            VaultKind::Server {
+                url: h.server.url(),
+                account_id: h.user.id.to_string()
+            }
+        );
+        let core_a = mac.registry.core(entry.id.clone()).unwrap();
+        assert_eq!(core_a.state(), VaultState::Unlocked);
+        let on_server = h
+            .admin(halo_server::admin::list_vaults(&h.server.state))
+            .unwrap();
+        assert_eq!(on_server.len(), 1);
+        let folder = core_a
+            .create_folder(None, "Lab".into(), Position::End)
+            .unwrap();
+
+        b.unlock_key_pair("pw".into()).unwrap();
+        let listed = b.list_vaults().unwrap();
+        assert_eq!(listed.len(), 1);
+        assert_eq!(listed[0].vault_id, entry.id);
+        assert_eq!(listed[0].entry_id, None);
+        let attached = b.attach_vault(entry.id.clone()).unwrap();
+        assert_eq!(kind(b.attach_vault(entry.id.clone())), ErrorKind::Invalid);
+        let core_b = phone.registry.core(attached.id.clone()).unwrap();
+        eventually("the phone pulled", || {
+            core_b.vault_name().ok().flatten().as_deref() == Some("Team")
+                && core_b.node(folder.clone()).is_ok()
+        });
+        assert_eq!(
+            b.list_vaults().unwrap()[0].entry_id,
+            Some(attached.id.clone())
+        );
+
+        core_b.rename(folder.clone(), "Lab 2".into()).unwrap();
+        eventually("the Mac got the rename", || {
+            core_a.node(folder.clone()).map(|n| n.name).ok().as_deref() == Some("Lab 2")
+        });
+        eventually("statuses", || {
+            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
+                && !mac.listener.vault_status.lock().unwrap().is_empty()
+        });
+
+        core_b.lock();
+        let key = b.unlock_vault(attached.id.clone()).unwrap();
+        assert_eq!(key.bytes.len(), 32);
+        assert_eq!(core_b.state(), VaultState::Unlocked);
+        assert_eq!(
+            kind(b.attach_vault(Uuid::new_v4().to_string())),
+            ErrorKind::NotFound
+        );
+    }
+
+    #[test]
+    fn resume_on_launch_saves_rotated_tokens_through_the_listener() {
+        let h = Harness::new();
+        let mut mac = Device::new("Mac");
+        let signed = h.sign_in(&mac);
+        let setup = signed.account.setup_key_pair("pw".into()).unwrap();
+        let entry = signed.account.create_vault("Home".into()).unwrap();
+        let account_id = signed.account.info().account_id;
+        let refresh = signed.refresh_token.clone();
+        signed.account.sign_out_locally_for_tests();
+        drop(signed);
+        mac.relaunch();
+
+        let account = mac.registry.clone().server_account(account_id).unwrap();
+        assert_eq!(account.status(), ServerStatus::SignedOut);
+        account.set_listener(Some(mac.listener.clone()));
+        account
+            .resume(refresh, Some(setup.private_key.bytes.clone()))
+            .unwrap();
+        // The first use refreshes; the new token reaches the listener first.
+        eventually("token saved", || {
+            !mac.listener.tokens.lock().unwrap().is_empty()
+        });
+        eventually("synced", || account.status() == ServerStatus::Synced);
+        account.unlock_vault(entry.id.clone()).unwrap();
+        assert!(account.info().key_pair_unlocked);
+        assert_eq!(account.info().passphrase_every_days, None);
+        assert_eq!(
+            kind(account.resume("x".into(), Some(vec![1, 2, 3]))),
+            ErrorKind::Invalid
+        );
+    }
+
+    #[test]
+    fn sign_out_locks_the_vaults_and_forgets_the_keys() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let entry = a.create_vault("Home".into()).unwrap();
+        a.change_password(
+            "password-1".into(),
+            "password-2".into(),
+            h.server.totp(&h.user),
+        )
+        .unwrap();
+        assert!(a.sign_out());
+        assert_eq!(a.status(), ServerStatus::SignedOut);
+        let core = mac.registry.core(entry.id.clone()).unwrap();
+        assert_eq!(core.state(), VaultState::Locked);
+        assert_eq!(kind(a.unlock_vault(entry.id.clone())), ErrorKind::Locked);
+        assert_eq!(kind(a.list_vaults()), ErrorKind::SignedOut);
+        assert_eq!(
+            kind(mac.registry.remove_server_account(a.info().account_id)),
+            ErrorKind::InUse
+        );
+        // Signing in again (new password) reuses the account and its vault.
+        let mut form = h.sign_in_form("Mac");
+        form.password = "password-2".into();
+        let again = mac.registry.clone().sign_in_to_server(form).unwrap();
+        assert!(Arc::ptr_eq(&again.account, &a));
+        assert!(again.has_key_pair);
+        a.unlock_key_pair("pw".into()).unwrap();
+        a.unlock_vault(entry.id.clone()).unwrap();
+        eventually("synced", || {
+            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
+        });
+        mac.registry.remove(entry.id, true).unwrap();
+        assert!(a.sign_out());
+        mac.registry
+            .remove_server_account(a.info().account_id)
+            .unwrap();
+        assert!(mac.registry.clone().server_accounts().unwrap().is_empty());
+    }
+
+    #[test]
+    fn removing_a_server_vault_stops_its_sync_first() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let entry = a.create_vault("Home".into()).unwrap();
+        let core = mac.registry.core(entry.id.clone()).unwrap();
+        let vault = core.header_vault_id().unwrap();
+        assert_eq!(a.syncing_vaults(), vec![vault]);
+        mac.registry.remove(entry.id.clone(), false).unwrap();
+        assert!(a.syncing_vaults().is_empty());
+        assert!(core.server_hook.lock().unwrap().is_none());
+        assert_eq!(core.state(), VaultState::Locked);
+        assert_eq!(a.vault_status(entry.id), None);
+    }
+
+    #[test]
+    fn sign_out_is_local_even_when_the_server_cant_be_told() {
+        let rt = tokio::runtime::Runtime::new().unwrap();
+        let server = rt.block_on(halo_server::testing::TestServer::start());
+        let user = rt.block_on(server.add_user("ada", "password-1"));
+        let mac = Device::new("Mac");
+        let signed = mac
+            .registry
+            .clone()
+            .sign_in_to_server(ServerSignIn {
+                url: server.url(),
+                username: "ada".into(),
+                password: "password-1".into(),
+                totp: server.totp(&user),
+                device_name: "Mac".into(),
+                platform: "test".into(),
+            })
+            .unwrap();
+        let a = signed.account;
+        a.set_listener(Some(mac.listener.clone()));
+        a.setup_key_pair("pw".into()).unwrap();
+        let entry = a.create_vault("Home".into()).unwrap();
+        rt.block_on(server.stop());
+        assert!(!a.sign_out(), "the server was gone");
+        assert_eq!(a.status(), ServerStatus::SignedOut);
+        let core = mac.registry.core(entry.id).unwrap();
+        assert_eq!(core.state(), VaultState::Locked);
+        assert!(*mac.listener.status.lock().unwrap() > 0);
+    }
+
+    #[test]
+    fn removing_a_signed_in_account_revokes_its_device_and_renames_work() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        a.rename_device("Desk Mac".into()).unwrap();
+        let devices = h
+            .admin(halo_server::admin::list_devices(&h.server.state))
+            .unwrap();
+        assert_eq!(devices[0].device.name, "Desk Mac");
+        assert!(devices[0].device.revoked_at.is_none());
+        mac.registry
+            .remove_server_account(a.info().account_id)
+            .unwrap();
+        let devices = h
+            .admin(halo_server::admin::list_devices(&h.server.state))
+            .unwrap();
+        assert!(devices[0].device.revoked_at.is_some());
+        // A launch with no token in the Keychain means "sign in again".
+        let b = Device::new("iPhone");
+        let account = h.sign_in(&b).account;
+        account.sign_out_locally_for_tests();
+        assert_eq!(
+            kind(account.resume(String::new(), None)),
+            ErrorKind::SignedOut
+        );
+    }
+
+    #[test]
+    fn a_grant_that_doesnt_open_the_vaults_records_is_refused() {
+        let h = Harness::new();
+        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let entry = a.create_vault("Real".into()).unwrap();
+        let core = mac.registry.core(entry.id.clone()).unwrap();
+        core.create_folder(None, "Lab".into(), Position::End)
+            .unwrap();
+        // A second vault whose grant seals a different key, filled with the
+        // first vault's records (what a hostile server could serve).
+        let rows = core
+            .with_unlocked(|repo, _, _, _| {
+                repo.store().all_records().map_err(HaloError::from_store)
+            })
+            .unwrap();
+        let forged = Uuid::new_v4();
+        let public = a.shared.keys_public().unwrap();
+        let grant =
+            seal_vault_key(&public, forged, a.shared.user_id(), &VaultKey::generate()).unwrap();
+        let request = CreateVaultRequest {
+            id: forged,
+            wrapped_vk: Blob(grant),
+        };
+        a.shared
+            .call(|api, access| {
+                let request = request.clone();
+                async move { api.create_vault(&access, &request).await }
+            })
+            .unwrap();
+        let push = halo_server_api::PushRequest {
+            records: rows
+                .iter()
+                .map(|r| halo_server_api::RecordIn {
+                    id: r.id.to_string(),
+                    rtype: r.rtype.clone(),
+                    schema: r.schema,
+                    base_seq: 0,
+                    envelope: Blob(r.envelope.clone()),
+                    deleted: false,
+                })
+                .collect(),
+        };
+        a.shared
+            .call(|api, access| {
+                let push = push.clone();
+                async move { api.push(&access, forged, &push).await }
+            })
+            .unwrap();
+        let b = h.sign_in(&phone).account;
+        b.unlock_key_pair("pw".into()).unwrap();
+        assert_eq!(
+            kind(b.attach_vault(forged.to_string())),
+            ErrorKind::WrongVaultKey
+        );
+        assert!(phone.registry.vaults().is_empty());
+        // The real one attaches.
+        assert!(b.attach_vault(entry.id).is_ok());
+    }
+}
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
new file mode 100644
index 0000000..39e509e
--- /dev/null
+++ b/crates/ffi/src/server_testing.rs
@@ -0,0 +1,130 @@
+//! Test harness for server accounts: an in-process server on its own
+//! runtime, and "devices" (a registry each) that sign in to it.
+
+use std::path::Path;
+use std::sync::{Arc, Mutex};
+use std::time::{Duration, Instant};
+
+use halo_core_vault::KdfParams;
+use halo_server::testing::{TestServer, TestUser};
+use halo_sync_http::Timing;
+
+use crate::{ServerAccountListener, ServerSignIn, ServerSignedIn, VaultRegistry};
+
+pub(crate) struct Harness {
+    pub(crate) server: TestServer,
+    pub(crate) user: TestUser,
+    // Last: the server's tasks run here.
+    pub(crate) rt: tokio::runtime::Runtime,
+}
+
+impl Harness {
+    pub(crate) fn new() -> Harness {
+        let rt = tokio::runtime::Runtime::new().unwrap();
+        let server = rt.block_on(TestServer::start());
+        let user = rt.block_on(server.add_user("ada", "password-1"));
+        Harness { server, user, rt }
+    }
+
+    pub(crate) fn sign_in_form(&self, device: &str) -> ServerSignIn {
+        ServerSignIn {
+            url: self.server.url(),
+            username: "ada".into(),
+            password: "password-1".into(),
+            totp: self.server.totp(&self.user),
+            device_name: device.into(),
+            platform: "test".into(),
+        }
+    }
+
+    pub(crate) fn sign_in(&self, device: &Device) -> ServerSignedIn {
+        let signed = device
+            .registry
+            .clone()
+            .sign_in_to_server(self.sign_in_form(&device.name))
+            .unwrap();
+        signed.account.set_listener(Some(device.listener.clone()));
+        signed
+    }
+
+    pub(crate) fn admin<F: std::future::Future>(&self, f: F) -> F::Output {
+        self.rt.block_on(f)
+    }
+}
+
+/// Records what the account tells Swift.
+#[derive(Default)]
+pub(crate) struct Recorder {
+    pub(crate) tokens: Mutex<Vec<String>>,
+    pub(crate) status: Mutex<u32>,
+    pub(crate) vault_status: Mutex<Vec<String>>,
+    pub(crate) gone: Mutex<Vec<String>>,
+}
+
+impl ServerAccountListener for Recorder {
+    fn save_refresh_token(&self, _account_id: String, token: String) -> bool {
+        self.tokens.lock().unwrap().push(token);
+        true
+    }
+    fn status_changed(&self, _account_id: String) {
+        *self.status.lock().unwrap() += 1;
+    }
+    fn vault_status_changed(&self, entry_id: String) {
+        self.vault_status.lock().unwrap().push(entry_id);
+    }
+    fn vault_gone(&self, entry_id: String) {
+        self.gone.lock().unwrap().push(entry_id);
+    }
+}
+
+pub(crate) struct Device {
+    pub(crate) name: String,
+    pub(crate) dir: tempfile::TempDir,
+    pub(crate) registry: Arc<VaultRegistry>,
+    pub(crate) listener: Arc<Recorder>,
+}
+
+pub(crate) fn quick() -> Timing {
+    Timing {
+        push_quiet: Duration::from_millis(100),
+        poll_interval: Duration::from_millis(300),
+        backoff_initial: Duration::from_millis(100),
+        backoff_max: Duration::from_millis(400),
+        ready_timeout: Duration::from_secs(5),
+        stream_idle: Duration::from_secs(5),
+    }
+}
+
+impl Device {
+    pub(crate) fn new(name: &str) -> Device {
+        let dir = tempfile::tempdir().unwrap();
+        let registry = open_registry(dir.path());
+        Device {
+            name: name.into(),
+            dir,
+            registry,
+            listener: Arc::default(),
+        }
+    }
+
+    /// The same folder opened again, as after a relaunch.
+    pub(crate) fn relaunch(&mut self) {
+        self.registry = open_registry(self.dir.path());
+        self.listener = Arc::default();
+    }
+}
+
+fn open_registry(root: &Path) -> Arc<VaultRegistry> {
+    let registry = VaultRegistry::open_with_kdf(root, KdfParams::INSECURE_FOR_TESTS).unwrap();
+    registry.set_server_timing(quick());
+    registry
+}
+
+/// Waits up to 10 s for `cond`.
+pub(crate) fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
+    let deadline = Instant::now() + Duration::from_secs(10);
+    while !cond() {
+        assert!(Instant::now() < deadline, "timed out waiting for {what}");
+        std::thread::sleep(Duration::from_millis(20));
+    }
+}
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index 328d50f..089e812 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -91,6 +91,7 @@ impl HaloCore {
     }
 
     /// Caches the grant of an existing vault (Move to Server, converting a moved vault).
+    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn save_server_grant(&self, grant: &[u8], user_id: Uuid) -> Result<(), HaloError> {
         let mut inner = self.lock_inner()?;
         let store = match &mut inner.phase {
@@ -136,6 +137,7 @@ impl HaloCore {
     }
 
     /// The unlocked vault's key, to seal it for the server.
+    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn vault_key(&self) -> Result<VaultKey, HaloError> {
         match &self.lock_inner()?.phase {
             Phase::Unlocked { repo, .. } => Ok(repo.key().clone()),
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
index 12f7d42..4bedb98 100644
--- a/crates/ffi/src/sync.rs
+++ b/crates/ffi/src/sync.rs
@@ -679,10 +679,8 @@ impl SyncEngine {
 }
 
 /// `sync_account` of a vault synced with a server: `server:<url>#<account id>`.
-#[allow(dead_code)] // Wired into ServerAccount by the next task.
 pub(crate) const SERVER_ACCOUNT_PREFIX: &str = "server:";
 
-#[allow(dead_code)] // Wired into ServerAccount by the next task.
 impl SyncEngine {
     /// Switches the engine to a Halo server (spec 2026-11-08 §5.2, §5.4):
     /// snapshots a vault that holds records, forgets every iCloud version
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/ffi/src/error.rs crates/ffi/src/lib.rs crates/ffi/src/registry.rs crates/ffi/src/server_account.rs crates/ffi/src/server_testing.rs crates/ffi/src/server_vault.rs crates/ffi/src/sync.rs
git commit -m "$(cat <<'MSG'
feat(server): add ServerAccount and the sync status listener to the FFI

Sign-in (servers.json holds the non-secret account record), key pair setup
and unlock (passphrase or Recovery Key), password and passphrase changes,
device rename, a sign-out that always takes effect locally, listing,
creating, attaching (refused when the server's key opens none of the
vault's records) and unlocking server vaults, removing a server vault or
account cleanly, and a foreign listener that stores rotated refresh tokens
and hears status and vault-gone changes. Sync runs on a dedicated runtime.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 7: feat(server): add Move to Server and moved_to handling

**Files:**
- Modify: `crates/core-model/src/settings.rs`
- Modify: `crates/core-store/src/apply.rs`
- Modify: `crates/core-sync/src/clocks.rs`
- Modify: `crates/core-sync/src/merge.rs`
- Modify: `crates/ffi/src/halo_core.rs`
- Modify: `crates/ffi/src/lib.rs`
- Modify: `crates/ffi/src/registry.rs`
- Modify: `crates/ffi/src/server_account.rs`
- Create: `crates/ffi/src/server_move.rs`
- Modify: `crates/ffi/src/server_vault.rs`
- Modify: `crates/ffi/src/sync.rs`
- Modify: `crates/ffi/src/sync_e2e.rs`

**Interfaces:**
- Consumes: ServerAccount internals (call, call_raw, keys_public, keys_copy, user_id, url, host, registry, attach, sync_label), registry.entry/switch_to_server, HaloCore.vault_key/save_server_grant/unlock_with_grant, SyncEngine.enable_server. Produces: core-model `VaultSettings.moved_to: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`); core-sync `Rules.sticky: &'static [&'static str]` (a present non-null value beats a missing one regardless of clocks; two values merge by clock) with `SETTINGS_RULES.sticky = ["/moved_to"]` (NODE/CREDENTIAL/TRUST rules: `sticky: &[]`); `HaloCore::set_vault_name` keeps moved_to; UniFFI `ServerAccount::{move_vault_to_server(entry_id) -> ServerMoveProgress, finish_move_to_server(entry_id) -> VaultEntry, convert_moved_vault(entry_id) -> VaultEntry}`, record `ServerMoveProgress { uploaded: u32, total: u32, resumed: bool }`, `HaloCore::{has_icloud_copy() -> bool, forget_icloud_copy()}`, `SyncEngine::moved_to() -> Option<String>`; sync meta keys `sync_moved_to` (iCloud sync stops: pending_changes empty, outgoing None, server records ignored), `server_move` (progress JSON {url, account_id, last_id, uploaded} on the moving device), `server_icloud_copy`; detection runs after any drain that merged vault settings and on unlock; enable_server clears sync_moved_to. After review: `ServerAccount::pending_moves() -> Vec<String>`; `finish_move_to_server` refuses (Invalid, retryable, "Waiting for iCloud") until the settings record has no outbox entry and an iCloud version, and runs pub(crate) `FinishStep::{MarkCopy, EnableServer, SwitchEntry, ClearProgress, Attach}` in order (`finish_steps(entry_id, last)`); pub(crate) `repair_moves(registry, account_id, label)` runs at every account start (sign-in, resume) and finishes or tidies a half-done switch; `create_or_resume` keys off `ErrorCode::VaultExists` (its `vault` body, else a listing) and resumes only if that grant opens to the local VK, `VaultIdUnavailable` is Invalid; each upload batch checks the per-record results match the request; the `SyncEngine::moved_to()` doc says it is known only after a drain or unlock; `ServerAccount::attach(entry_id, core)`.

**Tests:** core-model: moved_to is absent on the wire unless set and round-trips. core-sync: a newer removal of moved_to by an app that doesn't know the field loses in either merge order, two values still merge by clock, and node fields are not sticky. FFI, with the in-process server: an iCloud vault with 250 folders moves (251 records in two batches), moved_to is set and queued for iCloud, finishing before the move is refused, finishing switches the entry in place and sets has_icloud_copy (cleared by forget_icloud_copy), a new iCloud vault may be added, everything syncs, and another device attaches the same vault id with the same key, name and 250 folders without being marked moved. An interrupted move (vault already created, first 10 records recorded) resumes and uploads the other 21, a repeat run is harmless, the first sync after finishing fills the server to 31 records, and moving a Server entry is refused. A vault id owned by another user is refused with a clear error and moved_to is not set; a Local vault can't move. With the fake CloudKit zone: the moving Mac doesn't mark itself moved, a locked phone detects moved_to when it unlocks, gets the notice, stops sending and receiving iCloud changes, and a rename keeps moved_to. After review: finishing before iCloud has the settings change is refused and pending_moves lists the vault until finished; a crash after each finish step (MarkCopy, EnableServer, SwitchEntry, ClearProgress) followed by a relaunch and resume ends with a Server entry, no progress record, the iCloud-copy flag and a syncing vault (after MarkCopy it waits in pending_moves for Swift to finish); a record deleted for good between two move attempts is deleted on the server after finishing; a server vault with the same id under another key refuses to resume.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/core-model/src/settings.rs b/crates/core-model/src/settings.rs
index 4e0e00a..36f6db2 100644
--- a/crates/core-model/src/settings.rs
+++ b/crates/core-model/src/settings.rs
@@ -6,6 +6,13 @@ use serde::{Deserialize, Serialize};
 pub struct VaultSettings {
     /// The vault's display name (trimmed, 1 to [`VaultSettings::MAX_NAME_CHARS`] characters).
     pub name: String,
+    /// Set when the vault moved from iCloud to a Halo server: the server's
+    /// URL (spec 2026-11-08 §5.4). Once set it stays set: the merge keeps a
+    /// present value over a missing one whatever the clocks say
+    /// (`SETTINGS_RULES.sticky`), so an older app that drops the field can't
+    /// clear it.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub moved_to: Option<String>,
 }
 
 impl VaultSettings {
@@ -25,6 +32,20 @@ impl VaultSettings {
 mod tests {
     use super::*;
 
+    #[test]
+    fn moved_to_is_optional_on_the_wire() {
+        let old: VaultSettings = serde_json::from_str(r#"{"name":"Home"}"#).unwrap();
+        assert_eq!(old.moved_to, None);
+        assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"name":"Home"}"#);
+        let moved = VaultSettings {
+            moved_to: Some("https://halo.example".into()),
+            ..old
+        };
+        let text = serde_json::to_string(&moved).unwrap();
+        assert_eq!(text, r#"{"name":"Home","moved_to":"https://halo.example"}"#);
+        assert_eq!(serde_json::from_str::<VaultSettings>(&text).unwrap(), moved);
+    }
+
     #[test]
     fn names_are_trimmed_and_bounded() {
         assert_eq!(
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 1464382..17d522f 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -1268,6 +1268,7 @@ mod tests {
         r.save_vault_settings(
             &VaultSettings {
                 name: "Home".into(),
+                moved_to: None,
             },
             1_000,
         )
@@ -1296,6 +1297,7 @@ mod tests {
         a.save_vault_settings(
             &VaultSettings {
                 name: "Base".into(),
+                moved_to: None,
             },
             1_000,
         )
@@ -1309,6 +1311,7 @@ mod tests {
         a.save_vault_settings(
             &VaultSettings {
                 name: "From A".into(),
+                moved_to: None,
             },
             5_000,
         )
@@ -1316,6 +1319,7 @@ mod tests {
         b.save_vault_settings(
             &VaultSettings {
                 name: "From B".into(),
+                moved_to: None,
             },
             6_000,
         )
@@ -1329,6 +1333,7 @@ mod tests {
         c.save_vault_settings(
             &VaultSettings {
                 name: "Old C".into(),
+                moved_to: None,
             },
             2_000,
         )
@@ -1343,8 +1348,14 @@ mod tests {
         use halo_core_model::VaultSettings;
         let vk = VaultKey::generate();
         let mut a = device(&vk);
-        a.save_vault_settings(&VaultSettings { name: "Lab".into() }, 1_000)
-            .unwrap();
+        a.save_vault_settings(
+            &VaultSettings {
+                name: "Lab".into(),
+                moved_to: None,
+            },
+            1_000,
+        )
+        .unwrap();
         let mut b = device(&vk);
         let incoming = sent(&a, crate::VAULT_SETTINGS_RECORD_ID, b"v1");
         b.store_mut().inbox_put(&incoming).unwrap();
diff --git a/crates/core-sync/src/clocks.rs b/crates/core-sync/src/clocks.rs
index 0a57fe2..1633050 100644
--- a/crates/core-sync/src/clocks.rs
+++ b/crates/core-sync/src/clocks.rs
@@ -58,6 +58,9 @@ pub struct Rules {
     pub atomic: &'static [&'static str],
     /// Objects whose entries come and go (a presence clock each, fields merged inside).
     pub maps: &'static [&'static str],
+    /// Set-once fields: a present (non-null) value beats a missing one
+    /// whatever the clocks say; two present values merge by clock as usual.
+    pub sticky: &'static [&'static str],
 }
 
 pub const NODE_RULES: Rules = Rules {
@@ -65,23 +68,28 @@ pub const NODE_RULES: Rules = Rules {
     // merging it field by field could pair one device's node with another's vmid.
     atomic: &["/kind/endpoints/*/settings/guest"],
     maps: &["/kind/endpoints"],
+    sticky: &[],
 };
 
 pub const CREDENTIAL_RULES: Rules = Rules {
     atomic: &["/secret"],
     maps: &[],
+    sticky: &[],
 };
 
 /// Trust records are replaced, never edited: the newest copy wins whole.
 pub const TRUST_RULES: Rules = Rules {
     atomic: &[""],
     maps: &[],
+    sticky: &[],
 };
 
 /// Vault settings merge field by field: each setting keeps its own clock.
+/// `moved_to` (the vault moved to a server) is never cleared by a merge.
 pub const SETTINGS_RULES: Rules = Rules {
     atomic: &[],
     maps: &[],
+    sticky: &["/moved_to"],
 };
 
 fn matches(pattern: &str, path: &str) -> bool {
@@ -97,6 +105,10 @@ fn matches(pattern: &str, path: &str) -> bool {
 }
 
 impl Rules {
+    pub(crate) fn is_sticky(&self, path: &str) -> bool {
+        self.sticky.iter().any(|m| matches(m, path))
+    }
+
     pub(crate) fn is_map(&self, path: &str) -> bool {
         self.maps.iter().any(|m| matches(m, path))
     }
diff --git a/crates/core-sync/src/merge.rs b/crates/core-sync/src/merge.rs
index 3c151d0..8b29a81 100644
--- a/crates/core-sync/src/merge.rs
+++ b/crates/core-sync/src/merge.rs
@@ -71,6 +71,12 @@ impl Merger<'_> {
                 (Some(_), Some(_)) => Some(self.children(path, x, y, out)),
             };
         }
+        if self.rules.is_sticky(path) {
+            let (px, py) = (x.filter(|v| !v.is_null()), y.filter(|v| !v.is_null()));
+            if let (Some(v), None) | (None, Some(v)) = (px, py) {
+                return Some(v.clone());
+            }
+        }
         if self.rules.is_leaf(path, x, y) {
             let (cx, cy) = (clock(self.a, path), clock(self.b, path));
             return match cx.cmp(&cy) {
@@ -190,6 +196,50 @@ mod tests {
         );
     }
 
+    #[test]
+    fn a_sticky_field_survives_a_newer_removal() {
+        use crate::clocks::SETTINGS_RULES;
+        let base = new_payload(&SETTINGS_RULES, json!({"name": "Home"}), at(1, 1));
+        let moved = edit(
+            &SETTINGS_RULES,
+            &base,
+            json!({"name": "Home", "moved_to": "https://h"}),
+            at(3, 1),
+        );
+        // An app that doesn't know the field renames later and drops it.
+        let old_app = edit(
+            &SETTINGS_RULES,
+            &moved,
+            json!({"name": "Renamed"}),
+            at(9, 2),
+        );
+        for m in [
+            merge(&SETTINGS_RULES, &moved, &old_app),
+            merge(&SETTINGS_RULES, &old_app, &moved),
+        ] {
+            assert_eq!(m.r, json!({"name": "Renamed", "moved_to": "https://h"}));
+        }
+        // Two values still merge by clock, in either order.
+        let other = edit(
+            &SETTINGS_RULES,
+            &base,
+            json!({"name": "Home", "moved_to": "https://other"}),
+            at(5, 2),
+        );
+        assert_eq!(
+            merge(&SETTINGS_RULES, &moved, &other).r["moved_to"],
+            "https://other"
+        );
+        assert_eq!(
+            merge(&SETTINGS_RULES, &other, &moved).r["moved_to"],
+            "https://other"
+        );
+        // Not sticky elsewhere: a newer removal of a node field still wins.
+        let n = new_payload(&NODE_RULES, json!({"name": "a", "notes": "x"}), at(1, 1));
+        let dropped = edit(&NODE_RULES, &n, json!({"name": "a"}), at(2, 1));
+        assert_eq!(merge(&NODE_RULES, &n, &dropped).r, json!({"name": "a"}));
+    }
+
     #[test]
     fn trust_records_merge_whole() {
         let a = new_payload(
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index 4dab9fe..dc94498 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -649,7 +649,12 @@ impl HaloCore {
         let name = VaultSettings::normalize_name(&name)
             .ok_or_else(|| HaloError::invalid("A vault name is 1 to 100 characters."))?;
         self.write(move |repo, _, _, now| {
-            repo.save_vault_settings(&VaultSettings { name }, now)
+            // Other settings (moved_to) are kept as they are.
+            let moved_to = repo
+                .load_vault_settings()
+                .map_err(HaloError::from_repo)?
+                .and_then(|s| s.moved_to);
+            repo.save_vault_settings(&VaultSettings { name, moved_to }, now)
                 .map_err(HaloError::from_repo)?;
             Ok((
                 (),
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index b2a5d03..844f48a 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -18,6 +18,7 @@ mod proxmox;
 mod rdp;
 mod registry;
 mod server_account;
+mod server_move;
 #[cfg(test)]
 mod server_testing;
 mod server_vault;
@@ -50,6 +51,7 @@ pub use server_account::{
     server_invite_info, KeyPairSetup, ServerAccount, ServerAccountInfo, ServerAccountListener,
     ServerInvite, ServerSignIn, ServerSignedIn, ServerStatus, ServerVaultInfo,
 };
+pub use server_move::ServerMoveProgress;
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
diff --git a/crates/ffi/src/registry.rs b/crates/ffi/src/registry.rs
index fbb702f..3563387 100644
--- a/crates/ffi/src/registry.rs
+++ b/crates/ffi/src/registry.rs
@@ -492,7 +492,6 @@ impl VaultRegistry {
 
 impl VaultRegistry {
     /// The entry with `id`.
-    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn entry(&self, id: &str) -> Result<VaultEntry, HaloError> {
         self.state()?
             .entries
@@ -551,7 +550,6 @@ impl VaultRegistry {
 
     /// Switches an entry to a server vault in place (same id, folder, name
     /// and position), for Move to Server and for converting a moved vault.
-    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn switch_to_server(
         &self,
         id: &str,
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index f3ad127..ce941ce 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -604,6 +604,7 @@ impl Shared {
             }
         }
         let registry = self.registry()?;
+        crate::server_move::repair_moves(&registry, &self.account_id(), &self.sync_label())?;
         for entry in self.entries() {
             let core = registry.core(entry.id.clone())?;
             self.attach_sync(&entry.id, &core)?;
@@ -769,6 +770,54 @@ impl ServerAccount {
     pub(crate) fn sync_label(&self) -> String {
         self.shared.sync_label()
     }
+
+    pub(crate) fn url(&self) -> &ServerUrl {
+        &self.shared.url
+    }
+
+    pub(crate) fn user_id(&self) -> Uuid {
+        self.shared.user_id()
+    }
+
+    pub(crate) fn host(&self) -> String {
+        self.shared.host()
+    }
+
+    pub(crate) fn registry(&self) -> Result<Arc<VaultRegistry>, HaloError> {
+        self.shared.registry()
+    }
+
+    pub(crate) fn keys_public(&self) -> Result<UserPublicKeys, HaloError> {
+        self.shared.keys_public()
+    }
+
+    pub(crate) fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
+        self.shared.keys_copy()
+    }
+
+    pub(crate) fn attach(&self, entry_id: &str, core: &Arc<HaloCore>) -> Result<(), HaloError> {
+        self.shared.attach_sync(entry_id, core)
+    }
+
+    /// An authenticated call; errors mapped for Swift.
+    pub(crate) fn call<T, F, Fut>(&self, f: F) -> Result<T, HaloError>
+    where
+        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
+        Fut: std::future::Future<Output = Result<T, ClientError>>,
+    {
+        self.shared.call(f)
+    }
+
+    /// Like [`Self::call`], with the raw client error.
+    pub(crate) fn call_raw<T, F, Fut>(&self, f: F) -> Result<Result<T, ClientError>, HaloError>
+    where
+        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
+        Fut: std::future::Future<Output = Result<T, ClientError>>,
+    {
+        let session = self.shared.session()?;
+        let api = self.shared.api.clone();
+        block_on(session.call(|access| f(api.clone(), access)))
+    }
 }
 
 #[uniffi::export]
@@ -1091,6 +1140,18 @@ impl ServerAccount {
         self.shared.stop();
     }
 
+    /// Sets up the key pair, or unlocks it when it exists; the private bytes (tests).
+    #[cfg(test)]
+    pub(crate) fn setup_key_pair_or_unlock_for_tests(&self, passphrase: &str) -> Vec<u8> {
+        match self.setup_key_pair(passphrase.into()) {
+            Ok(setup) => setup.private_key.bytes.clone(),
+            Err(_) => self
+                .unlock_key_pair(passphrase.into())
+                .map(|k| k.bytes.clone())
+                .unwrap_or_default(),
+        }
+    }
+
     /// The vaults the driver is syncing (tests).
     #[cfg(test)]
     pub(crate) fn syncing_vaults(&self) -> Vec<Uuid> {
diff --git a/crates/ffi/src/server_move.rs b/crates/ffi/src/server_move.rs
new file mode 100644
index 0000000..9b16f55
--- /dev/null
+++ b/crates/ffi/src/server_move.rs
@@ -0,0 +1,867 @@
+//! Moving the iCloud vault to a server (spec 2026-11-08 §5.4).
+//!
+//! On the moving device:
+//! 1. [`ServerAccount::move_vault_to_server`] creates the vault on the server
+//!    with the **same vault id** and the VK sealed to the user (a 409 for a
+//!    vault this user already owns means an earlier move was interrupted: it
+//!    resumes), uploads every record in batches of 200 (progress is saved, so
+//!    a new call resumes), then sets `moved_to` in the vault settings, which
+//!    the iCloud driver pushes like any edit.
+//! 2. Once that push went out, [`ServerAccount::finish_move_to_server`]
+//!    switches the engine to the server and the registry entry to
+//!    `VaultKind::Server` in place (same id, folder, tabs and selection). The
+//!    iCloud data stays as a backup until "Delete iCloud Copy" (Swift and
+//!    CloudKit; [`HaloCore::has_icloud_copy`] says whether to offer it).
+//!
+//! On another device the iCloud engine merges the settings, sees `moved_to`
+//! and stops syncing with iCloud (`SyncEngine::moved_to`). Signing in and
+//! [`ServerAccount::convert_moved_vault`] converts its entry in place; its
+//! unsent edits are pushed to the server and merge as usual.
+
+use std::sync::Arc;
+
+use halo_core_store::RecordRow;
+use halo_core_vault::{open_vault_key, seal_vault_key, VaultKey};
+use halo_server_api::{
+    Blob, CreateVaultRequest, ErrorCode, PushRequest, PushResult, RecordIn, MAX_BATCH_RECORDS,
+};
+use halo_sync_http::{ClientError, ServerUrl};
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::{ChangeSet, HaloCore, Phase};
+use crate::registry::{VaultEntry, VaultKind};
+use crate::server_account::{from_client, ServerAccount};
+use crate::sync::{META_MOVED_TO, META_SERVER_MOVE};
+
+/// Set on the device that moved the vault, until "Delete iCloud Copy".
+const META_ICLOUD_COPY: &str = "server_icloud_copy";
+/// Envelopes per upload request stay well under the server's 16 MiB.
+const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
+
+/// Saved in `server_move` while a move runs.
+#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
+pub(crate) struct MoveProgress {
+    pub(crate) url: String,
+    pub(crate) account_id: String,
+    /// Records are uploaded in id order; everything up to this id is on the server.
+    pub(crate) last_id: Option<String>,
+    /// Every record is up and `moved_to` is set: only `finish` remains.
+    pub(crate) uploaded: bool,
+}
+
+/// What `move_vault_to_server` did.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct ServerMoveProgress {
+    /// Records uploaded by this call.
+    pub uploaded: u32,
+    /// Records the vault holds.
+    pub total: u32,
+    /// True when this call resumed an interrupted move.
+    pub resumed: bool,
+}
+
+fn st(e: halo_core_store::StoreError) -> HaloError {
+    HaloError::from_store(e)
+}
+
+impl HaloCore {
+    fn meta(&self, key: &str) -> Result<Option<Vec<u8>>, HaloError> {
+        self.with_vault_store(|store| store.meta_get(key).map_err(st))
+            .map(Option::flatten)
+    }
+
+    fn set_meta(&self, key: &str, value: Option<&[u8]>) -> Result<(), HaloError> {
+        let mut inner = self.lock_inner()?;
+        let store = match &mut inner.phase {
+            Phase::Locked { store, .. } => store,
+            Phase::Unlocked { repo, .. } => repo.store_mut(),
+            _ => return Err(HaloError::invalid("No vault exists yet.")),
+        };
+        match value {
+            Some(v) => store.meta_set(key, v),
+            None => store.meta_remove(key),
+        }
+        .map_err(st)
+    }
+
+    fn move_progress(&self) -> Result<Option<MoveProgress>, HaloError> {
+        Ok(self
+            .meta(META_SERVER_MOVE)?
+            .and_then(|b| serde_json::from_slice(&b).ok()))
+    }
+
+    pub(crate) fn save_move_progress(&self, progress: &MoveProgress) -> Result<(), HaloError> {
+        let bytes = serde_json::to_vec(progress)
+            .map_err(|_| HaloError::unexpected("Couldn't save the move's progress."))?;
+        self.set_meta(META_SERVER_MOVE, Some(&bytes))
+    }
+
+    /// Sets `moved_to` in the vault settings (an edit that syncs to iCloud).
+    pub(crate) fn set_moved_to(&self, url: &str) -> Result<(), HaloError> {
+        let url = url.to_owned();
+        self.write(move |repo, _, _, now| {
+            let mut settings = repo
+                .load_vault_settings()
+                .map_err(HaloError::from_repo)?
+                .unwrap_or(halo_core_model::VaultSettings {
+                    name: "Halo".into(),
+                    moved_to: None,
+                });
+            settings.moved_to = Some(url);
+            repo.save_vault_settings(&settings, now)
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
+    /// `moved_to` from the unlocked vault's settings.
+    #[cfg(test)]
+    pub(crate) fn settings_moved_to(&self) -> Result<Option<String>, HaloError> {
+        self.with_unlocked(|repo, _, _, _| {
+            Ok(repo
+                .load_vault_settings()
+                .map_err(HaloError::from_repo)?
+                .and_then(|s| s.moved_to))
+        })
+    }
+
+    /// The vault settings (and so `moved_to`) reached iCloud: nothing of
+    /// them waits to upload and the record carries an iCloud version.
+    fn icloud_has_settings(&self) -> Result<bool, HaloError> {
+        let id = halo_core_store::VAULT_SETTINGS_RECORD_ID;
+        Ok(self
+            .with_vault_store(|store| {
+                Ok(store.outbox_entry(id).map_err(st)?.is_none()
+                    && store
+                        .get(id)
+                        .map_err(st)?
+                        .is_some_and(|r| r.version.is_some()))
+            })?
+            .unwrap_or(false))
+    }
+
+    /// Proves `key` is this vault's (locked or unlocked).
+    fn verify_vault_key(&self, key: &VaultKey) -> Result<(), HaloError> {
+        match &self.lock_inner()?.phase {
+            Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => {
+                header.verify_key(key).map_err(HaloError::from_vault)
+            }
+            _ => Err(HaloError::invalid("No vault exists yet.")),
+        }
+    }
+}
+
+#[uniffi::export]
+impl HaloCore {
+    /// True on the device that moved this vault to a server, until
+    /// `forget_icloud_copy`: offer "Delete iCloud Copy…".
+    pub fn has_icloud_copy(&self) -> Result<bool, HaloError> {
+        Ok(self.meta(META_ICLOUD_COPY)?.is_some())
+    }
+
+    /// Call after Swift deleted the CloudKit zone (or the user declined for good).
+    pub fn forget_icloud_copy(&self) -> Result<(), HaloError> {
+        self.set_meta(META_ICLOUD_COPY, None)
+    }
+}
+
+fn record_in(row: &RecordRow) -> RecordIn {
+    RecordIn {
+        id: row.id.to_string(),
+        rtype: row.rtype.clone(),
+        schema: row.schema,
+        base_seq: 0,
+        envelope: Blob(row.envelope.clone()),
+        deleted: false,
+    }
+}
+
+impl ServerAccount {
+    fn icloud_core(&self, entry_id: &str) -> Result<(VaultEntry, Arc<HaloCore>), HaloError> {
+        let registry = self.registry()?;
+        let entry = registry.entry(entry_id)?;
+        if entry.kind != VaultKind::Icloud {
+            return Err(HaloError::invalid(
+                "Only the iCloud vault can move to a server.",
+            ));
+        }
+        let core = registry.core(entry.id.clone())?;
+        Ok((entry, core))
+    }
+
+    /// Creates the vault on the server, or finds it there from an earlier
+    /// attempt (`vault_exists`: resume, once its grant is shown to open to
+    /// this vault's key). Returns true when resuming.
+    fn create_or_resume(
+        &self,
+        vault: Uuid,
+        grant: &[u8],
+        vk: &VaultKey,
+    ) -> Result<bool, HaloError> {
+        let request = CreateVaultRequest {
+            id: vault,
+            wrapped_vk: Blob(grant.to_vec()),
+        };
+        let created = self.call_raw(|api, access| {
+            let request = request.clone();
+            async move { api.create_vault(&access, &request).await }
+        })?;
+        let error = match created {
+            Ok(_) => return Ok(false),
+            Err(ClientError::Api { error, .. }) => error,
+            Err(e) => return Err(from_client(e, &self.host())),
+        };
+        match error.code {
+            ErrorCode::VaultExists => {
+                let existing = match error.vault {
+                    Some(summary) => summary.grant.wrapped_vk.into_bytes(),
+                    None => {
+                        let list =
+                            self.call(|api, access| async move { api.vaults(&access).await })?;
+                        list.vaults
+                            .into_iter()
+                            .find(|v| v.id == vault)
+                            .map(|v| v.grant.wrapped_vk.into_bytes())
+                            .ok_or_else(HaloError::not_found)?
+                    }
+                };
+                let keys = self.keys_copy()?;
+                let same = open_vault_key(&keys, vault, self.user_id(), &existing)
+                    .is_ok_and(|k| k.as_bytes() == vk.as_bytes());
+                if same {
+                    Ok(true)
+                } else {
+                    Err(HaloError::invalid(
+                        "Your vault on this server with this id uses a different key. Delete it on the server first.",
+                    ))
+                }
+            }
+            ErrorCode::VaultIdUnavailable => Err(HaloError::invalid(
+                "Another account on this server already has a vault with this id.",
+            )),
+            _ => Err(from_client(
+                ClientError::Api {
+                    status: error.code.http_status(),
+                    error,
+                },
+                &self.host(),
+            )),
+        }
+    }
+
+    fn upload(
+        &self,
+        core: &HaloCore,
+        vault: Uuid,
+        progress: &mut MoveProgress,
+    ) -> Result<(u32, u32), HaloError> {
+        let mut rows =
+            core.with_unlocked(|repo, _, _, _| repo.store().all_records().map_err(st))?;
+        rows.retain(|r| !r.deleted);
+        rows.sort_by_key(|r| r.id.to_string());
+        let total = rows.len() as u32;
+        let mut uploaded = 0;
+        let pending: Vec<&RecordRow> = rows
+            .iter()
+            .filter(|r| {
+                progress
+                    .last_id
+                    .as_deref()
+                    .is_none_or(|last| r.id.to_string().as_str() > last)
+            })
+            .collect();
+        let mut rest = pending.as_slice();
+        while !rest.is_empty() {
+            let mut take = 0;
+            let mut bytes = 0;
+            while take < rest.len() && take < MAX_BATCH_RECORDS {
+                let size = rest[take].envelope.len();
+                if take > 0 && bytes + size > MAX_BATCH_BYTES {
+                    break;
+                }
+                bytes += size;
+                take += 1;
+            }
+            let (batch, next) = rest.split_at(take);
+            let request = PushRequest {
+                records: batch.iter().map(|r| record_in(r)).collect(),
+            };
+            // `conflict` results are records an interrupted attempt already
+            // sent: the first sync after the switch merges them.
+            let reply = self.call(|api, access| {
+                let request = request.clone();
+                async move { api.push(&access, vault, &request).await }
+            })?;
+            let matches = reply.results.len() == batch.len()
+                && reply.results.iter().zip(batch).all(|(result, row)| {
+                    let id = match result {
+                        PushResult::Ok { id, .. } | PushResult::Conflict { id, .. } => id,
+                    };
+                    *id == row.id.to_string()
+                });
+            if !matches {
+                return Err(HaloError::unexpected(
+                    "The server's answer to the upload didn't match what was sent. Try again.",
+                ));
+            }
+            uploaded += batch.len() as u32;
+            progress.last_id = batch.last().map(|r| r.id.to_string());
+            core.save_move_progress(progress)?;
+            rest = next;
+        }
+        Ok((uploaded, total))
+    }
+}
+
+/// The steps of `finish_move_to_server`, in order. Each leaves a state the
+/// next launch can repair ([`repair_moves`]).
+#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
+pub(crate) enum FinishStep {
+    /// Remember that an iCloud copy exists (for Delete iCloud Copy).
+    MarkCopy,
+    /// The engine syncs with the server from now on.
+    EnableServer,
+    /// The registry entry becomes `Server`.
+    SwitchEntry,
+    /// The move's progress record is gone.
+    ClearProgress,
+    /// The vault syncs.
+    Attach,
+}
+
+impl ServerAccount {
+    /// Runs `finish_move_to_server` up to and including `last` (tests stop
+    /// part way to stand for a crash).
+    pub(crate) fn finish_steps(
+        &self,
+        entry_id: &str,
+        last: FinishStep,
+    ) -> Result<VaultEntry, HaloError> {
+        let (entry, core) = self.icloud_core(entry_id)?;
+        let progress = core
+            .move_progress()?
+            .filter(|p| p.uploaded && p.account_id == self.account_id())
+            .ok_or_else(|| HaloError::invalid("Move the vault to the server first."))?;
+        if !core.icloud_has_settings()? {
+            return Err(HaloError::new(
+                ErrorKind::Invalid,
+                "Waiting for iCloud to receive the move. Try again once iCloud has synced.",
+                true,
+            ));
+        }
+        core.set_meta(META_ICLOUD_COPY, Some(b"1"))?;
+        if last == FinishStep::MarkCopy {
+            return Ok(entry);
+        }
+        core.clone().sync().enable_server(&self.sync_label())?;
+        if last == FinishStep::EnableServer {
+            return Ok(entry);
+        }
+        let switched =
+            self.registry()?
+                .switch_to_server(&entry.id, &progress.url, &progress.account_id)?;
+        if last == FinishStep::SwitchEntry {
+            return Ok(switched);
+        }
+        core.set_meta(META_SERVER_MOVE, None)?;
+        if last == FinishStep::ClearProgress {
+            return Ok(switched);
+        }
+        self.attach(&entry.id, &core)?;
+        Ok(switched)
+    }
+}
+
+/// Finishes or tidies moves to this account's server that a crash left
+/// half done; runs when the account starts syncing (sign-in, `resume`).
+/// - An iCloud entry whose engine already syncs with the server (crash after
+///   `EnableServer`) becomes a `Server` entry.
+/// - A `Server` entry of this account whose engine isn't in server mode is
+///   switched to it.
+/// - A leftover progress record on a `Server` entry is removed.
+pub(crate) fn repair_moves(
+    registry: &crate::VaultRegistry,
+    account_id: &str,
+    label: &str,
+) -> Result<(), HaloError> {
+    for entry in registry.vaults() {
+        let Ok(core) = registry.core(entry.id.clone()) else {
+            continue;
+        };
+        if core.header_vault_id().is_none() {
+            continue;
+        }
+        let progress = core.move_progress().ok().flatten();
+        let server_mode = core.clone().sync().is_server_mode()?;
+        match &entry.kind {
+            VaultKind::Icloud => {
+                if let Some(p) = progress.filter(|p| p.account_id == account_id && server_mode) {
+                    registry.switch_to_server(&entry.id, &p.url, &p.account_id)?;
+                    core.set_meta(META_ICLOUD_COPY, Some(b"1"))?;
+                    core.set_meta(META_SERVER_MOVE, None)?;
+                }
+            }
+            VaultKind::Server { account_id: a, .. } if a == account_id => {
+                if !server_mode {
+                    core.clone().sync().enable_server(label)?;
+                }
+                if progress.is_some() {
+                    core.set_meta(META_SERVER_MOVE, None)?;
+                }
+            }
+            _ => {}
+        }
+    }
+    Ok(())
+}
+
+#[uniffi::export]
+impl ServerAccount {
+    /// Move to Server, steps 1–3: create the vault on this server under the
+    /// same id and key, upload every record (resumable: call again after an
+    /// interruption), then set `moved_to`, which the iCloud driver pushes.
+    /// Needs the vault and the key pair unlocked. Then, once the iCloud
+    /// driver has sent the settings change, call `finish_move_to_server`.
+    pub fn move_vault_to_server(&self, entry_id: String) -> Result<ServerMoveProgress, HaloError> {
+        let (_, core) = self.icloud_core(&entry_id)?;
+        let vault = core
+            .header_vault_id()
+            .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
+        let url = self.url().to_string();
+        let account_id = self.account_id();
+        let previous = core
+            .move_progress()?
+            .filter(|p| p.url == url && p.account_id == account_id);
+        let mut progress = previous.clone().unwrap_or(MoveProgress {
+            url: url.clone(),
+            account_id,
+            ..MoveProgress::default()
+        });
+        let vk = core.vault_key()?;
+        let user = self.user_id();
+        let grant = seal_vault_key(&self.keys_public()?, vault, user, &vk)
+            .map_err(HaloError::from_vault)?;
+        let resumed = self.create_or_resume(vault, &grant, &vk)?;
+        drop(vk);
+        if !resumed {
+            // A fresh vault on the server: whatever an old attempt recorded is moot.
+            progress.last_id = None;
+            progress.uploaded = false;
+        }
+        core.save_move_progress(&progress)?;
+        core.save_server_grant(&grant, user)?;
+        let (uploaded, total) = self.upload(&core, vault, &mut progress)?;
+        core.set_moved_to(&url)?;
+        progress.uploaded = true;
+        core.save_move_progress(&progress)?;
+        Ok(ServerMoveProgress {
+            uploaded,
+            total,
+            resumed: resumed || previous.is_some(),
+        })
+    }
+
+    /// Move to Server, step 4: switches the vault's sync to this server and
+    /// its registry entry to `Server` in place. Swift stops the CloudKit
+    /// driver for it first. Refused until `move_vault_to_server` completed,
+    /// and while the settings change carrying `moved_to` hasn't reached
+    /// iCloud yet (`Invalid`, retryable: other devices would never learn of
+    /// the move). Every step can be repaired after a crash: the next sign-in
+    /// or launch (`resume`) finishes a half-done switch, and `pending_moves`
+    /// lists moves waiting for this call.
+    pub fn finish_move_to_server(&self, entry_id: String) -> Result<VaultEntry, HaloError> {
+        self.finish_steps(&entry_id, FinishStep::Attach)
+    }
+
+    /// iCloud vaults whose move to this server uploaded everything and now
+    /// waits for `finish_move_to_server` (e.g. after a relaunch).
+    pub fn pending_moves(&self) -> Vec<String> {
+        let Ok(registry) = self.registry() else {
+            return Vec::new();
+        };
+        let account = self.account_id();
+        registry
+            .vaults()
+            .into_iter()
+            .filter(|e| e.kind == VaultKind::Icloud)
+            .filter(|e| {
+                registry.core(e.id.clone()).is_ok_and(|core| {
+                    core.move_progress()
+                        .ok()
+                        .flatten()
+                        .is_some_and(|p| p.uploaded && p.account_id == account)
+                })
+            })
+            .map(|e| e.id)
+            .collect()
+    }
+
+    /// On another device: converts an iCloud vault whose settings say it
+    /// moved to this server (`SyncEngine.moved_to`) into a server vault in
+    /// place. Needs the key pair unlocked; unlocks the vault if it was locked.
+    /// Local edits not yet sent are pushed to the server and merge as usual.
+    pub fn convert_moved_vault(&self, entry_id: String) -> Result<VaultEntry, HaloError> {
+        let (entry, core) = self.icloud_core(&entry_id)?;
+        let moved = core
+            .meta(META_MOVED_TO)?
+            .map(|b| String::from_utf8_lossy(&b).into_owned());
+        let same_server = moved
+            .as_deref()
+            .and_then(|m| ServerUrl::parse(m).ok())
+            .is_some_and(|m| m == *self.url());
+        if !same_server {
+            return Err(HaloError::invalid(&format!(
+                "This vault didn't move to {}.",
+                self.host()
+            )));
+        }
+        let vault = core
+            .header_vault_id()
+            .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
+        let list = self.call(|api, access| async move { api.vaults(&access).await })?;
+        let summary = list
+            .vaults
+            .into_iter()
+            .find(|v| v.id == vault)
+            .ok_or_else(|| {
+                HaloError::new(
+                    ErrorKind::NotFound,
+                    "This vault isn't on the server for this account.",
+                    false,
+                )
+            })?;
+        let grant = summary.grant.wrapped_vk.into_bytes();
+        let user = self.user_id();
+        let keys = self.keys_copy()?;
+        let vk = open_vault_key(&keys, vault, user, &grant).map_err(|_| {
+            HaloError::new(
+                ErrorKind::WrongVaultKey,
+                "Your server key doesn't open this vault.",
+                false,
+            )
+        })?;
+        core.verify_vault_key(&vk)?;
+        drop(vk);
+        core.save_server_grant(&grant, user)?;
+        core.clone().sync().enable_server(&self.sync_label())?;
+        let switched = self.registry()?.switch_to_server(
+            &entry.id,
+            &self.url().to_string(),
+            &self.account_id(),
+        )?;
+        if core.state() == crate::VaultState::Locked {
+            core.unlock_with_grant(&keys)?;
+        }
+        self.attach(&entry.id, &core)?;
+        Ok(switched)
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::server_testing::{eventually, Device, Harness};
+    use crate::{Position, ServerStatus, VaultState};
+
+    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
+        r.err().expect("expected an error").kind()
+    }
+
+    /// An iCloud vault with some folders, sync on (as the driver would leave it).
+    fn icloud_vault(device: &Device, folders: usize) -> (VaultEntry, Arc<HaloCore>) {
+        let entry = device.registry.add_icloud().unwrap();
+        let core = device.registry.core(entry.id.clone()).unwrap();
+        core.create_vault("pw".into()).unwrap();
+        core.set_vault_name("Home".into()).unwrap();
+        for n in 0..folders {
+            core.create_folder(None, format!("F{n:03}"), Position::End)
+                .unwrap();
+        }
+        let sync = core.clone().sync();
+        sync.enable("icloud-user".into()).unwrap();
+        sync.initial_fetch_done().unwrap();
+        // The driver uploads the header: sync is Active.
+        let header = sync
+            .outgoing(crate::HEADER_RECORD_ID.into())
+            .unwrap()
+            .unwrap();
+        sync.push_succeeded(header.id, b"tag-1".to_vec(), header.generation)
+            .unwrap();
+        assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
+        (entry, core)
+    }
+
+    /// What the CloudKit driver does with the pending changes: saved, with a tag.
+    fn send_to_icloud(core: &Arc<HaloCore>) {
+        let sync = core.clone().sync();
+        for change in sync.pending_changes(10_000).unwrap() {
+            if let Some(out) = sync.outgoing(change.id.clone()).unwrap() {
+                sync.push_succeeded(change.id, b"tag-2".to_vec(), out.generation)
+                    .unwrap();
+            }
+        }
+    }
+
+    #[test]
+    fn every_crash_point_of_finishing_is_repaired_on_the_next_start() {
+        let h = Harness::new();
+        for step in [
+            FinishStep::MarkCopy,
+            FinishStep::EnableServer,
+            FinishStep::SwitchEntry,
+            FinishStep::ClearProgress,
+        ] {
+            let mut mac = Device::new("Mac");
+            let signed = h.sign_in(&mac);
+            let a = signed.account.clone();
+            let key = a.setup_key_pair_or_unlock_for_tests("pw");
+            let (entry, core) = icloud_vault(&mac, 3);
+            a.move_vault_to_server(entry.id.clone()).unwrap();
+            send_to_icloud(&core);
+            a.finish_steps(&entry.id, step).unwrap();
+            // The app dies here; on the next launch the account resumes.
+            let account_id = a.account_id();
+            a.sign_out_locally_for_tests();
+            drop((a, signed.account, core));
+            mac.relaunch();
+            let a = mac.registry.clone().server_account(account_id).unwrap();
+            a.set_listener(Some(mac.listener.clone()));
+            a.resume(signed.refresh_token.clone(), Some(key.clone()))
+                .unwrap();
+            let core = mac.registry.core(entry.id.clone()).unwrap();
+            if step == FinishStep::MarkCopy {
+                // Not switched yet: Swift finishes it.
+                assert_eq!(mac.registry.vaults()[0].kind, VaultKind::Icloud, "{step:?}");
+                assert_eq!(a.pending_moves(), vec![entry.id.clone()]);
+                a.finish_move_to_server(entry.id.clone()).unwrap();
+            }
+            assert!(mac.registry.vaults()[0].kind.is_server(), "{step:?}");
+            assert!(a.pending_moves().is_empty(), "{step:?}");
+            assert!(core.move_progress().unwrap().is_none(), "{step:?}");
+            assert!(core.has_icloud_copy().unwrap(), "{step:?}");
+            a.unlock_vault(entry.id.clone()).unwrap();
+            core.create_folder(None, "After".into(), Position::End)
+                .unwrap();
+            eventually("syncing", || {
+                a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
+                    && core.clone().sync().status().unwrap().pending == 0
+            });
+        }
+    }
+
+    #[test]
+    fn a_resumed_move_checks_the_key_and_records_deleted_meanwhile_follow() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let (entry, core) = icloud_vault(&mac, 5);
+        let vault = core.header_vault_id().unwrap();
+        a.move_vault_to_server(entry.id.clone()).unwrap();
+        // A folder is deleted for good before the move is run again.
+        let gone = core.children(None).unwrap()[0].id.clone();
+        core.trash_nodes(vec![gone.clone()]).unwrap();
+        core.empty_trash().unwrap();
+        let again = a.move_vault_to_server(entry.id.clone()).unwrap();
+        assert!(again.resumed);
+        send_to_icloud(&core);
+        a.finish_move_to_server(entry.id.clone()).unwrap();
+        eventually("the delete reached the server", || {
+            let stats = h
+                .admin(halo_server::admin::list_vaults(&h.server.state))
+                .unwrap();
+            // 4 folders and the settings record.
+            stats.iter().any(|v| v.id == vault && v.record_count == 5)
+                && core.clone().sync().status().unwrap().pending == 0
+        });
+
+        // The same vault id on the server under another key: no resuming.
+        let phone = Device::new("iPhone");
+        let b = h.sign_in(&phone).account;
+        b.unlock_key_pair("pw".into()).unwrap();
+        let (other_entry, other) = icloud_vault(&phone, 1);
+        let other_id = other.header_vault_id().unwrap();
+        let grant = seal_vault_key(
+            &b.keys_public().unwrap(),
+            other_id,
+            b.user_id(),
+            &VaultKey::generate(),
+        )
+        .unwrap();
+        let request = CreateVaultRequest {
+            id: other_id,
+            wrapped_vk: Blob(grant),
+        };
+        b.call(|api, access| {
+            let request = request.clone();
+            async move { api.create_vault(&access, &request).await }
+        })
+        .unwrap();
+        let err = b.move_vault_to_server(other_entry.id).unwrap_err();
+        assert_eq!(err.kind(), ErrorKind::Invalid);
+        assert!(err.to_string().contains("different key"), "{err}");
+    }
+
+    #[test]
+    fn the_icloud_vault_moves_with_its_id_and_key_and_switches_in_place() {
+        let h = Harness::new();
+        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let (entry, core) = icloud_vault(&mac, 250);
+        let vault = core.header_vault_id().unwrap();
+        assert_eq!(
+            kind(a.finish_move_to_server(entry.id.clone())),
+            ErrorKind::Invalid
+        );
+
+        let moved = a.move_vault_to_server(entry.id.clone()).unwrap();
+        // 250 folders and the settings record, in two batches.
+        assert_eq!(
+            (moved.uploaded, moved.total, moved.resumed),
+            (251, 251, false)
+        );
+        assert_eq!(core.settings_moved_to().unwrap(), Some(h.server.url()));
+        // The settings change waits for the iCloud driver.
+        let pending = core.clone().sync().pending_changes(1000).unwrap();
+        assert!(pending
+            .iter()
+            .any(|c| c.id == halo_core_store::VAULT_SETTINGS_RECORD_ID.to_string()));
+        assert!(!core.has_icloud_copy().unwrap());
+        // Not before iCloud has the settings change.
+        let waiting = a.finish_move_to_server(entry.id.clone()).unwrap_err();
+        assert_eq!(waiting.kind(), ErrorKind::Invalid);
+        assert!(waiting.to_string().contains("Waiting for iCloud"));
+        assert_eq!(a.pending_moves(), vec![entry.id.clone()]);
+        send_to_icloud(&core);
+
+        let switched = a.finish_move_to_server(entry.id.clone()).unwrap();
+        assert!(a.pending_moves().is_empty());
+        assert_eq!((switched.id.clone(), switched.order), (entry.id.clone(), 0));
+        assert!(switched.kind.is_server());
+        assert!(core.has_icloud_copy().unwrap());
+        core.forget_icloud_copy().unwrap();
+        assert!(!core.has_icloud_copy().unwrap());
+        // A new iCloud vault may be added now.
+        assert!(mac.registry.add_icloud().is_ok());
+        eventually("synced", || {
+            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
+                && core.clone().sync().status().unwrap().pending == 0
+        });
+
+        // Another device attaches it: same vault id and key.
+        let b = h.sign_in(&phone).account;
+        b.unlock_key_pair("pw".into()).unwrap();
+        assert_eq!(b.list_vaults().unwrap()[0].vault_id, vault.to_string());
+        let attached = b.attach_vault(vault.to_string()).unwrap();
+        let core_b = phone.registry.core(attached.id.clone()).unwrap();
+        eventually("everything arrived", || {
+            core_b.children(None).map(|c| c.len()).unwrap_or(0) == 250
+        });
+        assert_eq!(
+            core_b.vault_key().unwrap().as_bytes(),
+            core.vault_key().unwrap().as_bytes()
+        );
+        assert_eq!(core_b.vault_name().unwrap().as_deref(), Some("Home"));
+        // The moved vault's own settings carry moved_to, but it is a server
+        // vault now: nothing is paused.
+        assert_eq!(core_b.clone().sync().moved_to().unwrap(), None);
+    }
+
+    #[test]
+    fn an_interrupted_move_resumes() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let (entry, core) = icloud_vault(&mac, 30);
+        let vault = core.header_vault_id().unwrap();
+        // An earlier attempt created the vault and sent the first 10 records.
+        let mut ids: Vec<String> = core
+            .with_unlocked(|repo, _, _, _| repo.store().all_records().map_err(st))
+            .unwrap()
+            .iter()
+            .map(|r| r.id.to_string())
+            .collect();
+        ids.sort();
+        let grant = seal_vault_key(
+            &a.keys_public().unwrap(),
+            vault,
+            a.user_id(),
+            &core.vault_key().unwrap(),
+        )
+        .unwrap();
+        a.create_or_resume(vault, &grant, &core.vault_key().unwrap())
+            .unwrap();
+        core.save_move_progress(&MoveProgress {
+            url: h.server.url(),
+            account_id: a.account_id(),
+            last_id: Some(ids[9].clone()),
+            uploaded: false,
+        })
+        .unwrap();
+        let moved = a.move_vault_to_server(entry.id.clone()).unwrap();
+        assert!(moved.resumed);
+        assert_eq!((moved.uploaded, moved.total), (21, 31));
+        // Running it again is harmless (everything conflicts or is skipped).
+        let again = a.move_vault_to_server(entry.id.clone()).unwrap();
+        assert!(again.resumed);
+        send_to_icloud(&core);
+        a.finish_move_to_server(entry.id.clone()).unwrap();
+        // The first sync after the switch sends what the interrupted attempt missed.
+        eventually("all on the server", || {
+            let stats = h
+                .admin(halo_server::admin::list_vaults(&h.server.state))
+                .unwrap();
+            stats.iter().any(|v| v.id == vault && v.record_count >= 31)
+        });
+        assert_eq!(kind(a.move_vault_to_server(entry.id)), ErrorKind::Invalid);
+    }
+
+    #[test]
+    fn a_vault_id_owned_by_someone_else_is_refused() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        a.setup_key_pair("pw".into()).unwrap();
+        let (entry, core) = icloud_vault(&mac, 1);
+        let vault = core.header_vault_id().unwrap();
+        let bob = h.admin(h.server.add_user("bob", "password-2"));
+        let api = halo_sync_http::ApiClient::new(ServerUrl::parse(&h.server.url()).unwrap());
+        let signed = h
+            .admin(api.sign_in(&halo_server_api::SignInRequest {
+                username: "bob".into(),
+                password: "password-2".into(),
+                totp: h.server.totp(&bob),
+                device: halo_server_api::DeviceInfo {
+                    name: "x".into(),
+                    platform: "y".into(),
+                },
+            }))
+            .unwrap();
+        h.admin(api.create_vault(
+            &signed.access,
+            &CreateVaultRequest {
+                id: vault,
+                wrapped_vk: Blob(vec![1; 80]),
+            },
+        ))
+        .unwrap();
+        let err = a.move_vault_to_server(entry.id.clone()).unwrap_err();
+        assert_eq!(err.kind(), ErrorKind::Invalid);
+        assert!(err.to_string().contains("already has a vault"));
+        assert_eq!(core.settings_moved_to().unwrap(), None);
+        // A Local vault can't use this path.
+        let local = mac.registry.create_local("L".into()).unwrap();
+        assert_eq!(kind(a.move_vault_to_server(local.id)), ErrorKind::Invalid);
+        assert_eq!(core.state(), VaultState::Unlocked);
+    }
+}
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index 089e812..328d50f 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -91,7 +91,6 @@ impl HaloCore {
     }
 
     /// Caches the grant of an existing vault (Move to Server, converting a moved vault).
-    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn save_server_grant(&self, grant: &[u8], user_id: Uuid) -> Result<(), HaloError> {
         let mut inner = self.lock_inner()?;
         let store = match &mut inner.phase {
@@ -137,7 +136,6 @@ impl HaloCore {
     }
 
     /// The unlocked vault's key, to seal it for the server.
-    #[allow(dead_code)] // Used by Move to Server (next task).
     pub(crate) fn vault_key(&self) -> Result<VaultKey, HaloError> {
         match &self.lock_inner()?.phase {
             Phase::Unlocked { repo, .. } => Ok(repo.key().clone()),
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
index 4bedb98..7702971 100644
--- a/crates/ffi/src/sync.rs
+++ b/crates/ffi/src/sync.rs
@@ -351,7 +351,54 @@ fn ignores_server(store: &Store) -> Result<bool, HaloError> {
             | SyncPhase::Paused {
                 reason: PauseReason::AccountChanged | PauseReason::NoAccount
             }
-    ))
+    ) || moved_away(store)?)
+}
+
+/// The server URL an iCloud vault moved to, as its synced settings said
+/// (spec 2026-11-08 §5.4 step 4). While set, iCloud sync stops: nothing is
+/// sent or taken in. Cleared when the vault is converted to the server.
+pub(crate) const META_MOVED_TO: &str = "sync_moved_to";
+/// Progress of Move to Server on the moving device (see `server_move`);
+/// its own `moved_to` is then not a "moved" notice.
+pub(crate) const META_SERVER_MOVE: &str = "server_move";
+
+fn moved_away(store: &Store) -> Result<bool, HaloError> {
+    Ok(store.meta_get(META_MOVED_TO).map_err(st)?.is_some())
+}
+
+fn server_store(store: &Store) -> Result<bool, HaloError> {
+    Ok(phase_of(store).map_err(st)? != SyncPhase::Off
+        && store
+            .meta_get(META_ACCOUNT)
+            .map_err(st)?
+            .is_some_and(|a| a.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes())))
+}
+
+/// After remote settings merged into an iCloud vault: if they now say the
+/// vault moved to a server, stop syncing it with iCloud and tell the user.
+fn check_moved(repo: &mut Repository) -> Result<(), HaloError> {
+    let store = repo.store();
+    if moved_away(store)?
+        || store.meta_get(META_SERVER_MOVE).map_err(st)?.is_some()
+        || server_store(store)?
+    {
+        return Ok(());
+    }
+    let Some(url) = repo
+        .load_vault_settings()
+        .ok()
+        .flatten()
+        .and_then(|s| s.moved_to)
+    else {
+        return Ok(());
+    };
+    let store = repo.store_mut();
+    store.meta_set(META_MOVED_TO, url.as_bytes()).map_err(st)?;
+    set_notice(
+        store,
+        &format!("This vault moved to {url}. Sign in to keep using it."),
+    )
+    .map_err(st)
 }
 
 /// A failure while tidying up on unlock never blocks unlocking: it becomes
@@ -428,6 +475,8 @@ pub(crate) fn on_unlock(
             .map(|_| ())
             .map_err(HaloError::from_repo);
         best_effort(repo.store_mut(), drained);
+        let moved = check_moved(repo);
+        best_effort(repo.store_mut(), moved);
     }
     Ok(())
 }
@@ -461,6 +510,9 @@ fn drain(phase: &mut Phase, now: i64) -> Result<(Vec<Uuid>, Option<ChangeSet>),
         return Ok((Vec::new(), None));
     }
     let report = repo.drain_inbox(now).map_err(HaloError::from_repo)?;
+    if report.types.contains(halo_core_store::RTYPE_VAULT_SETTINGS) {
+        check_moved(repo)?;
+    }
     if report.changed.is_empty() && report.queued.is_empty() && report.quarantined == 0 {
         return Ok((report.queued, None));
     }
@@ -696,6 +748,7 @@ impl SyncEngine {
             }
             reset(store, has_vault).map_err(st)?;
             store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
+            store.meta_remove(META_MOVED_TO).map_err(st)?;
             store
                 .meta_set(
                     META_ACCOUNT,
@@ -735,12 +788,7 @@ impl SyncEngine {
     /// True once [`Self::enable_server`] ran (until sync is turned off).
     pub(crate) fn is_server_mode(&self) -> Result<bool, HaloError> {
         self.with(|inner, _| {
-            let store = store_of(&mut inner.phase)?;
-            let server = phase_of(store).map_err(st)? != SyncPhase::Off
-                && store
-                    .meta_get(META_ACCOUNT)
-                    .map_err(st)?
-                    .is_some_and(|a| a.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes()));
+            let server = server_store(store_of(&mut inner.phase)?)?;
             Ok((server, Effects::default()))
         })
     }
@@ -782,6 +830,21 @@ impl SyncEngine {
         })
     }
 
+    /// The server this iCloud vault moved to, readable while locked. Known
+    /// only once the settings record carrying it was merged: after an iCloud
+    /// fetch while unlocked, or at the next unlock (records fetched while
+    /// locked wait in the inbox). While set, iCloud sync has stopped for it:
+    /// offer "Sign in to keep using it" (`ServerAccount.convert_moved_vault`).
+    pub fn moved_to(&self) -> Result<Option<String>, HaloError> {
+        self.with(|inner, _| {
+            let url = store_of(&mut inner.phase)?
+                .meta_get(META_MOVED_TO)
+                .map_err(st)?
+                .map(|b| String::from_utf8_lossy(&b).into_owned());
+            Ok((url, Effects::default()))
+        })
+    }
+
     pub fn clear_notice(&self) -> Result<(), HaloError> {
         self.with(|inner, _| {
             store_of(&mut inner.phase)?
@@ -918,8 +981,9 @@ impl SyncEngine {
         self.with(|inner, _| {
             let store = store_of(&mut inner.phase)?;
             let mut ids = Vec::new();
-            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() {
-                // Nothing uploads until a restored vault is re-stamped on unlock.
+            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() || moved_away(store)? {
+                // Nothing uploads until a restored vault is re-stamped on
+                // unlock, or once the vault moved to a server.
                 return Ok((ids, Effects::default()));
             }
             let phase = phase_of(store).map_err(st)?;
@@ -971,7 +1035,7 @@ impl SyncEngine {
             let header = local_header(&inner.phase).cloned();
             let store = store_of(&mut inner.phase)?;
             let phase = phase_of(store).map_err(st)?;
-            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() {
+            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() || moved_away(store)? {
                 return Ok((None, Effects::default()));
             }
             if id == HEADER_RECORD_ID {
diff --git a/crates/ffi/src/sync_e2e.rs b/crates/ffi/src/sync_e2e.rs
index 2eaadd2..6a412a1 100644
--- a/crates/ffi/src/sync_e2e.rs
+++ b/crates/ffi/src/sync_e2e.rs
@@ -716,3 +716,49 @@ fn token_schema_survives_sync_and_concurrent_edits() {
     assert!(matches!(&token.secret,
         halo_core_model::CredentialSecret::ApiToken { secret } if secret.expose() == "secret"));
 }
+
+#[test]
+fn a_vault_moved_to_a_server_stops_icloud_sync_on_other_devices() {
+    let mut server = Server::default();
+    let (mut mac, mut phone) = mac_and_phone(&mut server);
+    phone.core.lock();
+    // The Mac moves the vault: its own move is in progress, then moved_to goes out.
+    mac.core
+        .save_move_progress(&crate::server_move::MoveProgress {
+            url: "https://halo.example".into(),
+            account_id: "a".into(),
+            last_id: None,
+            uploaded: true,
+        })
+        .unwrap();
+    mac.core.set_moved_to("https://halo.example").unwrap();
+    mac.sync_with(&mut server);
+    mac.sync_with(&mut server);
+    assert_eq!(mac.sync.moved_to().unwrap(), None, "its own change");
+
+    // The locked phone holds the settings in its inbox; unlocking merges them.
+    phone.sync_with(&mut server);
+    assert_eq!(phone.sync.moved_to().unwrap(), None);
+    phone.core.unlock_with_passphrase("pw".into()).unwrap();
+    assert_eq!(
+        phone.sync.moved_to().unwrap().as_deref(),
+        Some("https://halo.example")
+    );
+    let notice = phone.sync.status().unwrap().notice.unwrap();
+    assert!(notice.contains("moved to https://halo.example"), "{notice}");
+
+    // From now on nothing goes to or comes from iCloud on the phone.
+    phone.folder("Phone only");
+    assert!(phone.sync.pending_changes(100).unwrap().is_empty());
+    mac.folder("Mac only");
+    mac.sync_with(&mut server);
+    phone.sync_with(&mut server);
+    assert!(!phone.nodes().values().any(|n| n.name == "Mac only"));
+    assert!(!record_ids(&server).is_empty());
+    // A rename keeps moved_to.
+    phone.core.set_vault_name("Renamed".into()).unwrap();
+    assert_eq!(
+        phone.core.settings_moved_to().unwrap().as_deref(),
+        Some("https://halo.example")
+    );
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/core-model/src/settings.rs crates/core-store/src/apply.rs crates/core-sync/src/clocks.rs crates/core-sync/src/merge.rs crates/ffi/src/halo_core.rs crates/ffi/src/lib.rs crates/ffi/src/registry.rs crates/ffi/src/server_account.rs crates/ffi/src/server_move.rs crates/ffi/src/server_vault.rs crates/ffi/src/sync.rs crates/ffi/src/sync_e2e.rs
git commit -m "$(cat <<'MSG'
feat(server): add Move to Server and moved_to handling

VaultSettings.moved_to with a sticky merge rule, a resumable upload of the
iCloud vault under its own id and key (vault_exists resumes once its grant
opens to the same key), a finish that waits for iCloud to have moved_to and
whose every crash point is repaired on the next start (pending_moves lists
moves to finish), detecting moved_to on other devices (iCloud sync stops,
SyncEngine.moved_to) and converting them, and has_icloud_copy for Delete
iCloud Copy.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 8: feat(server): add test-halo-server and two-device end-to-end tests

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/ffi/src/lib.rs`
- Create: `crates/ffi/src/server_e2e.rs`
- Modify: `crates/ffi/src/sync_e2e.rs`
- Create: `crates/server-testserver/Cargo.toml`
- Create: `crates/server-testserver/src/bin/test-halo-server.rs`
- Create: `crates/server-testserver/src/lib.rs`
- Create: `crates/server-testserver/tests/sign_in.rs`

**Interfaces:**
- Consumes: halo_server public API (AppState, ServerParts, Db, Config, DataDir, SystemClock, api::app, serve::serve_on, store::create_user/set_credentials), halo_server_auth (PasswordParams::DEFAULT, TotpSecret, totp_at); in ffi tests: Harness, Device, the fake CloudKit zone. Produces: crate `halo-server-testserver` (crates/server-testserver, lib halo_server_testserver, bin `test-halo-server [--port N]`, env `HALO_TEST_SERVER_PORT`, default 8787): `TestHaloServer::start(port: u16) -> Result<TestHaloServer, StartError>` with `api: SocketAddr`, `codes: SocketAddr` (port + 1; any when port 0), `state: AppState`, `url() -> String`; consts `USERNAME = "ada"`, `PASSWORD = "halo-test-password"`, `TOTP_SECRET_BASE32 = "JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB"`, `DEFAULT_PORT = 8787`; `fn current_code() -> String`. The code port answers each connection with the current TOTP code and a newline. System clock, default argon2 params, temp data dir removed on exit, 127.0.0.1 only; no test-support feature (so the shipped server's features are unaffected). sync_e2e gains pub(crate) `Server` (records field), `fetch(&SyncEngine, &mut u64, &Server)` and `send(&SyncEngine, &mut Server)`. After review: the code port hands out only a code the server has not accepted (`pub async fn next_code(&AppState) -> String`, waiting for the next 30 s step when the current code was used); `current_code()` is gone; seeding uses the fixed S1 store API.

**Tests:** test-halo-server: the seeded user signs in with the code read from the code port (or the next code if the step ticked), has no key pair and no vaults; a fixed port puts the code port right above it. FFI end to end, two devices signed in through ServerAccount with the driver running: a folder and a host sync both ways, and a rename on one device with a move into a new parent on the other converge with both edits; an admin-revoked phone goes SignedOut, its vault locks and the listener hears it while the Mac stays Synced, then signing in again reuses the account and its edit reaches the Mac; a device idle 31 days is signed out at its next sync and its vault locks; after the server's clock passes the access lifetime the rotated refresh token reaches the listener before the next push, and a relaunch with that saved token resumes, unlocks and pulls; a vault deleted on the server is reported gone on both devices exactly once while the local copy stays; and the full move: a Mac's iCloud vault joined by a phone moves to the server, the phone's next iCloud round detects moved_to and sends nothing more to iCloud, its offline folder reaches the Mac after signing in and convert_moved_vault (same entry id, now Server), the Mac's rename reaches the phone, and only the Mac offers Delete iCloud Copy. After review: the code from the port signs in, the same code is refused the second time, and the next read waits for a fresh code (at most 31 s) that signs in.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index a727379..00ff5c5 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1845,6 +1845,18 @@ dependencies = [
  "zeroize",
 ]
 
+[[package]]
+name = "halo-server-testserver"
+version = "0.1.0"
+dependencies = [
+ "halo-server",
+ "halo-server-api",
+ "halo-server-auth",
+ "halo-sync-http",
+ "tempfile",
+ "tokio",
+]
+
 [[package]]
 name = "halo-session"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 545bb17..97ea22c 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -25,6 +25,7 @@ members = [
     "crates/server-auth",
     "crates/server",
     "crates/sync-http",
+    "crates/server-testserver",
 ]
 
 [workspace.package]
@@ -57,6 +58,7 @@ halo-server-api = { path = "crates/server-api" }
 halo-server-auth = { path = "crates/server-auth" }
 halo-server = { path = "crates/server" }
 halo-sync-http = { path = "crates/sync-http" }
+halo-server-testserver = { path = "crates/server-testserver" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 844f48a..0480468 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -18,6 +18,8 @@ mod proxmox;
 mod rdp;
 mod registry;
 mod server_account;
+#[cfg(test)]
+mod server_e2e;
 mod server_move;
 #[cfg(test)]
 mod server_testing;
diff --git a/crates/ffi/src/server_e2e.rs b/crates/ffi/src/server_e2e.rs
new file mode 100644
index 0000000..847293a
--- /dev/null
+++ b/crates/ffi/src/server_e2e.rs
@@ -0,0 +1,283 @@
+//! Two devices end to end through an in-process Halo server, driven only
+//! through the FFI (`VaultRegistry`, `ServerAccount`, `HaloCore`), with the
+//! sync driver running on its own (spec 2026-11-08 §7, `sync-http` row).
+//! The iCloud side of a move uses the fake CloudKit zone of `sync_e2e`.
+
+use std::sync::Arc;
+
+use uuid::Uuid;
+
+use crate::server_testing::{eventually, Device, Harness};
+use crate::sync_e2e::{fetch, send, Server as CloudZone};
+use crate::{
+    HaloCore, Position, ServerAccount, ServerStatus, SyncEngine, VaultEntry, VaultKind, VaultState,
+};
+
+/// Signs both devices in; the Mac sets up the key pair and creates a
+/// vault, the phone unlocks the key pair and attaches it.
+struct TwoDevices {
+    h: Harness,
+    mac: Device,
+    phone: Device,
+    a: Arc<ServerAccount>,
+    b: Arc<ServerAccount>,
+    entry_a: VaultEntry,
+    entry_b: VaultEntry,
+    core_a: Arc<HaloCore>,
+    core_b: Arc<HaloCore>,
+    refresh_a: String,
+}
+
+fn two_devices() -> TwoDevices {
+    let h = Harness::new();
+    let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+    let signed = h.sign_in(&mac);
+    let a = signed.account.clone();
+    a.setup_key_pair("pw".into()).unwrap();
+    let entry_a = a.create_vault("Team".into()).unwrap();
+    let b = h.sign_in(&phone).account;
+    b.unlock_key_pair("pw".into()).unwrap();
+    let entry_b = b.attach_vault(entry_a.id.clone()).unwrap();
+    let core_a = mac.registry.core(entry_a.id.clone()).unwrap();
+    let core_b = phone.registry.core(entry_b.id.clone()).unwrap();
+    eventually("the phone has the vault", || {
+        core_b.vault_name().ok().flatten().as_deref() == Some("Team")
+    });
+    TwoDevices {
+        h,
+        mac,
+        phone,
+        a,
+        b,
+        entry_a,
+        entry_b,
+        core_a,
+        core_b,
+        refresh_a: signed.refresh_token,
+    }
+}
+
+fn name_of(core: &HaloCore, id: &str) -> Option<String> {
+    core.node(id.to_owned()).ok().map(|n| n.name)
+}
+
+#[test]
+fn edits_sync_both_ways_and_concurrent_edits_merge() {
+    let t = two_devices();
+    let folder = t
+        .core_a
+        .create_folder(None, "Prod".into(), Position::End)
+        .unwrap();
+    eventually("to the phone", || name_of(&t.core_b, &folder).is_some());
+    t.core_b
+        .create_host(
+            Some(folder.clone()),
+            "db01".into(),
+            "10.0.0.5".into(),
+            vec![crate::ProtocolTag::Ssh],
+            Position::End,
+        )
+        .unwrap();
+    eventually("to the Mac", || {
+        t.core_a.children(Some(folder.clone())).unwrap().len() == 1
+    });
+
+    // The same folder, edited on both devices at once: a rename on one and
+    // a move into a new parent on the other. Both edits survive the merge.
+    let parent = t
+        .core_b
+        .create_folder(None, "Datacenter".into(), Position::End)
+        .unwrap();
+    t.core_a
+        .rename(folder.clone(), "Production".into())
+        .unwrap();
+    t.core_b
+        .move_nodes(vec![folder.clone()], Some(parent.clone()), Position::End)
+        .unwrap();
+    let same = || {
+        let (na, nb) = (t.core_a.node(folder.clone()), t.core_b.node(folder.clone()));
+        matches!((na, nb), (Ok(x), Ok(y)) if x == y
+            && x.name == "Production"
+            && x.parent_id.as_deref() == Some(parent.as_str()))
+    };
+    eventually("converged", same);
+    eventually("both synced", || {
+        t.a.vault_status(t.entry_a.id.clone()) == Some(ServerStatus::Synced)
+            && t.b.vault_status(t.entry_b.id.clone()) == Some(ServerStatus::Synced)
+            && t.core_a.clone().sync().status().unwrap().pending == 0
+            && t.core_b.clone().sync().status().unwrap().pending == 0
+    });
+}
+
+#[test]
+fn a_revoked_device_is_signed_out_its_vaults_lock_and_edits_wait() {
+    let t = two_devices();
+    let folder = t
+        .core_a
+        .create_folder(None, "Before".into(), Position::End)
+        .unwrap();
+    eventually("synced", || name_of(&t.core_b, &folder).is_some());
+    // The phone edits while the server is about to revoke it.
+    let device = Uuid::parse_str(&t.b.info().device_id).unwrap();
+    t.h.admin(halo_server::admin::revoke_device(&t.h.server.state, device))
+        .unwrap();
+    eventually("signed out", || t.b.status() == ServerStatus::SignedOut);
+    assert_eq!(t.core_b.state(), VaultState::Locked);
+    assert!(*t.phone.listener.status.lock().unwrap() > 0);
+    // The Mac is unaffected.
+    assert_eq!(t.a.status(), ServerStatus::Synced);
+
+    // Sign in again: the same account and vault; the key pair is unlocked again.
+    let again = t.h.sign_in(&t.phone);
+    assert!(Arc::ptr_eq(&again.account, &t.b));
+    t.b.unlock_key_pair("pw".into()).unwrap();
+    t.b.unlock_vault(t.entry_b.id.clone()).unwrap();
+    t.core_b.rename(folder.clone(), "After".into()).unwrap();
+    eventually("the edit arrives", || {
+        name_of(&t.core_a, &folder).as_deref() == Some("After")
+    });
+}
+
+#[test]
+fn an_idle_device_is_signed_out_at_its_next_refresh() {
+    let t = two_devices();
+    t.h.server.clock.advance(31 * 86_400);
+    t.a.sync_now();
+    eventually("signed out", || t.a.status() == ServerStatus::SignedOut);
+    assert_eq!(t.core_a.state(), VaultState::Locked);
+    // Local data stays.
+    assert_eq!(t.mac.registry.vaults().len(), 1);
+}
+
+#[test]
+fn rotated_refresh_tokens_are_saved_before_use_and_survive_a_relaunch() {
+    let mut t = two_devices();
+    assert!(t.mac.listener.tokens.lock().unwrap().is_empty());
+    // An hour later the access token has expired on the server: the next
+    // call refreshes, and the new token reaches the Keychain first.
+    t.h.server.clock.advance(2 * 3600);
+    let folder = t
+        .core_a
+        .create_folder(None, "After an hour".into(), Position::End)
+        .unwrap();
+    eventually("refreshed and pushed", || {
+        !t.mac.listener.tokens.lock().unwrap().is_empty() && name_of(&t.core_b, &folder).is_some()
+    });
+    let saved = t
+        .mac
+        .listener
+        .tokens
+        .lock()
+        .unwrap()
+        .last()
+        .cloned()
+        .unwrap();
+    assert_ne!(saved, t.refresh_a);
+
+    // Relaunch with what the Keychain holds now.
+    let account_id = t.a.info().account_id;
+    let key = t.a.unlock_key_pair("pw".into()).unwrap();
+    t.a.sign_out_locally_for_tests();
+    t.mac.relaunch();
+    let a = t.mac.registry.clone().server_account(account_id).unwrap();
+    a.set_listener(Some(t.mac.listener.clone()));
+    a.resume(saved, Some(key.bytes.clone())).unwrap();
+    a.unlock_vault(t.entry_a.id.clone()).unwrap();
+    eventually("synced after relaunch", || {
+        a.status() == ServerStatus::Synced
+    });
+    let core = t.mac.registry.core(t.entry_a.id.clone()).unwrap();
+    t.core_b.rename(folder.clone(), "Seen".into()).unwrap();
+    eventually("pulled after relaunch", || {
+        name_of(&core, &folder).as_deref() == Some("Seen")
+    });
+}
+
+#[test]
+fn a_deleted_vault_is_reported_gone() {
+    let t = two_devices();
+    let vault = Uuid::parse_str(&t.entry_a.id).unwrap();
+    t.h.admin(halo_server::admin::delete_vault(&t.h.server.state, vault))
+        .unwrap();
+    eventually("gone on both", || {
+        t.mac.listener.gone.lock().unwrap().as_slice() == [t.entry_a.id.clone()]
+            && t.phone.listener.gone.lock().unwrap().as_slice() == [t.entry_b.id.clone()]
+    });
+    assert_eq!(t.a.vault_status(t.entry_a.id.clone()), None);
+    // The local copy stays until the app removes it.
+    assert_eq!(t.core_a.state(), VaultState::Unlocked);
+    t.mac.registry.remove(t.entry_a.id.clone(), true).unwrap();
+}
+
+/// One CloudKit sync round for a core: fetch, first-fetch decision, send.
+fn icloud_round(sync: &SyncEngine, seen: &mut u64, zone: &mut CloudZone) {
+    fetch(sync, seen, zone);
+    sync.initial_fetch_done().unwrap();
+    send(sync, zone);
+}
+
+#[test]
+fn the_icloud_vault_moves_and_a_second_device_converts() {
+    let h = Harness::new();
+    let mut zone = CloudZone::default();
+    let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
+
+    // The Mac's iCloud vault, joined by the phone.
+    let entry_m = mac.registry.add_icloud().unwrap();
+    let core_m = mac.registry.core(entry_m.id.clone()).unwrap();
+    core_m.create_vault("pw".into()).unwrap();
+    core_m.set_vault_name("Home".into()).unwrap();
+    let prod = core_m
+        .create_folder(None, "Prod".into(), Position::End)
+        .unwrap();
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
+    assert!(core_p.node(prod.clone()).is_ok());
+
+    // The Mac moves it; the moved_to change goes out through iCloud.
+    let a = h.sign_in(&mac).account;
+    a.setup_key_pair("server pw".into()).unwrap();
+    a.move_vault_to_server(entry_m.id.clone()).unwrap();
+    icloud_round(&sync_m, &mut seen_m, &mut zone);
+    let switched = a.finish_move_to_server(entry_m.id.clone()).unwrap();
+    assert_eq!(switched.id, entry_m.id);
+    assert!(matches!(switched.kind, VaultKind::Server { .. }));
+    core_m.rename(prod.clone(), "Production".into()).unwrap();
+
+    // The phone edits offline, then its next iCloud round sees the move.
+    let lab = core_p
+        .create_folder(None, "Phone lab".into(), Position::End)
+        .unwrap();
+    icloud_round(&sync_p, &mut seen_p, &mut zone);
+    assert_eq!(sync_p.moved_to().unwrap(), Some(h.server.url()));
+    assert!(
+        !zone.records.contains_key(&lab),
+        "nothing more goes to iCloud"
+    );
+
+    // Signing in on the phone converts its entry in place; its edit reaches the Mac.
+    let b = h.sign_in(&phone).account;
+    b.unlock_key_pair("server pw".into()).unwrap();
+    let converted = b.convert_moved_vault(entry_p.id.clone()).unwrap();
+    assert_eq!(converted.id, entry_p.id);
+    assert!(matches!(converted.kind, VaultKind::Server { .. }));
+    assert_eq!(sync_p.moved_to().unwrap(), None);
+    eventually("merged both ways", || {
+        name_of(&core_m, &lab).is_some() && name_of(&core_p, &prod).as_deref() == Some("Production")
+    });
+    assert_eq!(core_p.vault_name().unwrap().as_deref(), Some("Home"));
+    assert!(core_m.has_icloud_copy().unwrap());
+    assert!(!core_p.has_icloud_copy().unwrap());
+    // Converting twice is refused (it is a server vault now).
+    assert!(b.convert_moved_vault(entry_p.id.clone()).is_err());
+}
diff --git a/crates/ffi/src/sync_e2e.rs b/crates/ffi/src/sync_e2e.rs
index 6a412a1..2718d63 100644
--- a/crates/ffi/src/sync_e2e.rs
+++ b/crates/ffi/src/sync_e2e.rs
@@ -17,10 +17,10 @@ use crate::sync::{
 use crate::{CredentialInput, CredentialUpdate, HaloCore, Position, SecretInput, VaultState};
 
 #[derive(Default)]
-struct Server {
+pub(crate) struct Server {
     seq: u64,
     /// id -> (record, change tag, seq of last change)
-    records: BTreeMap<String, (RemoteRecord, u64, u64)>,
+    pub(crate) records: BTreeMap<String, (RemoteRecord, u64, u64)>,
     /// id -> seq of deletion
     deleted: BTreeMap<String, u64>,
 }
@@ -100,6 +100,60 @@ impl Server {
     }
 }
 
+/// What `CKSyncEngine` does on a fetch: changes since `seen`, applied.
+pub(crate) fn fetch(sync: &SyncEngine, seen: &mut u64, server: &Server) {
+    let (saved, deleted, seq) = server.changes_since(*seen);
+    if !saved.is_empty() {
+        sync.apply_remote(saved).unwrap();
+    }
+    if !deleted.is_empty() {
+        sync.remote_deleted(deleted).unwrap();
+    }
+    *seen = seq;
+}
+
+/// What `CKSyncEngine` does on a send: every pending change, until settled.
+pub(crate) fn send(sync: &SyncEngine, server: &mut Server) {
+    for _round in 0..10 {
+        let changes = sync.pending_changes(1000).unwrap();
+        if changes.is_empty() {
+            return;
+        }
+        let mut progressed = false;
+        for change in changes {
+            let id = change.id;
+            if change.delete {
+                // CKSyncEngine sends deletes itself; it never asks for a record.
+                server.delete(&id);
+                sync.delete_succeeded(id).unwrap();
+                progressed = true;
+                continue;
+            }
+            let Some(out) = sync.outgoing(id.clone()).unwrap() else {
+                continue;
+            };
+            progressed = true;
+            match server.save(
+                &id,
+                &out.record_type,
+                out.schema,
+                &out.envelope,
+                out.version.as_deref(),
+            ) {
+                Saved::Ok(tag) => {
+                    sync.push_succeeded(id, tag, out.generation).unwrap();
+                }
+                Saved::Conflict(current) => sync.resolve_conflict(id, current).unwrap(),
+                Saved::Gone => sync.record_gone(id).unwrap(),
+            }
+        }
+        if !progressed {
+            return;
+        }
+    }
+    panic!("sending never settled");
+}
+
 /// One device: a core plus the bits of `CKSyncEngine` the driver relies on.
 struct Device {
     _dir: tempfile::TempDir,
@@ -132,55 +186,11 @@ impl Device {
     }
 
     fn fetch(&mut self, server: &Server) {
-        let (saved, deleted, seq) = server.changes_since(self.seen);
-        if !saved.is_empty() {
-            self.sync.apply_remote(saved).unwrap();
-        }
-        if !deleted.is_empty() {
-            self.sync.remote_deleted(deleted).unwrap();
-        }
-        self.seen = seq;
+        fetch(&self.sync, &mut self.seen, server);
     }
 
     fn send(&mut self, server: &mut Server) {
-        for _round in 0..10 {
-            let changes = self.sync.pending_changes(1000).unwrap();
-            if changes.is_empty() {
-                return;
-            }
-            let mut progressed = false;
-            for change in changes {
-                let id = change.id;
-                if change.delete {
-                    // CKSyncEngine sends deletes itself; it never asks for a record.
-                    server.delete(&id);
-                    self.sync.delete_succeeded(id).unwrap();
-                    progressed = true;
-                    continue;
-                }
-                let Some(out) = self.sync.outgoing(id.clone()).unwrap() else {
-                    continue;
-                };
-                progressed = true;
-                match server.save(
-                    &id,
-                    &out.record_type,
-                    out.schema,
-                    &out.envelope,
-                    out.version.as_deref(),
-                ) {
-                    Saved::Ok(tag) => {
-                        self.sync.push_succeeded(id, tag, out.generation).unwrap();
-                    }
-                    Saved::Conflict(current) => self.sync.resolve_conflict(id, current).unwrap(),
-                    Saved::Gone => self.sync.record_gone(id).unwrap(),
-                }
-            }
-            if !progressed {
-                return;
-            }
-        }
-        panic!("sending never settled");
+        send(&self.sync, server);
     }
 
     /// One automatic sync: fetch, finish a first fetch, then send.
diff --git a/crates/server-testserver/Cargo.toml b/crates/server-testserver/Cargo.toml
new file mode 100644
index 0000000..329cfca
--- /dev/null
+++ b/crates/server-testserver/Cargo.toml
@@ -0,0 +1,24 @@
+[package]
+name = "halo-server-testserver"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+description = "The test-halo-server binary for Halo's UI tests: a seeded Halo server on a fixed port. Never shipped."
+
+[dependencies]
+halo-server.workspace = true
+halo-server-auth.workspace = true
+tokio = { workspace = true, features = ["signal"] }
+tempfile.workspace = true
+
+[dev-dependencies]
+halo-sync-http.workspace = true
+halo-server-api.workspace = true
+
+[[bin]]
+name = "test-halo-server"
+path = "src/bin/test-halo-server.rs"
+
+[lints]
+workspace = true
diff --git a/crates/server-testserver/src/bin/test-halo-server.rs b/crates/server-testserver/src/bin/test-halo-server.rs
new file mode 100644
index 0000000..1c7fdd1
--- /dev/null
+++ b/crates/server-testserver/src/bin/test-halo-server.rs
@@ -0,0 +1,45 @@
+//! TEST-ONLY Halo server for the app's UI tests:
+//! `test-halo-server [--port N]` (default 8787, or `HALO_TEST_SERVER_PORT`).
+//! Listens on 127.0.0.1 only, in a temporary folder deleted on exit.
+//! Sign in with user `ada`, password `halo-test-password`, and a code from
+//! the code port (N + 1): each connection gets a TOTP code the server hasn't
+//! accepted yet (waiting up to 30 s for the next one). Read it for every sign-in.
+//! TOTP secret (base32): JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB.
+
+use halo_server_testserver::{TestHaloServer, DEFAULT_PORT};
+
+#[tokio::main]
+async fn main() {
+    let mut port = std::env::var("HALO_TEST_SERVER_PORT")
+        .ok()
+        .and_then(|p| p.parse().ok())
+        .unwrap_or(DEFAULT_PORT);
+    let mut args = std::env::args().skip(1);
+    while let Some(arg) = args.next() {
+        match arg.as_str() {
+            "--port" => match args.next().and_then(|p| p.parse().ok()) {
+                Some(p) => port = p,
+                None => {
+                    eprintln!("--port needs a number");
+                    std::process::exit(2);
+                }
+            },
+            other => {
+                eprintln!("unknown argument {other}");
+                std::process::exit(2);
+            }
+        }
+    }
+    let server = match TestHaloServer::start(port).await {
+        Ok(s) => s,
+        Err(e) => {
+            eprintln!("test-halo-server: {e}");
+            std::process::exit(1);
+        }
+    };
+    println!(
+        "test-halo-server listening on {}, codes on {}",
+        server.api, server.codes
+    );
+    let _ = tokio::signal::ctrl_c().await;
+}
diff --git a/crates/server-testserver/src/lib.rs b/crates/server-testserver/src/lib.rs
new file mode 100644
index 0000000..f78eae1
--- /dev/null
+++ b/crates/server-testserver/src/lib.rs
@@ -0,0 +1,193 @@
+//! TEST-ONLY Halo server for the app's UI tests (spec 2026-11-08 §7).
+//!
+//! A real `halo-server` (system clock, default password hashing) in a
+//! temporary data folder, listening on `127.0.0.1` only, seeded with one
+//! user whose password and TOTP secret are fixed and public:
+//!
+//! | | |
+//! |---|---|
+//! | username | [`USERNAME`] (`ada`) |
+//! | password | [`PASSWORD`] (`halo-test-password`) |
+//! | TOTP secret (base32) | [`TOTP_SECRET_BASE32`] |
+//!
+//! UI tests get a six-digit code from the **code port** (the API port + 1):
+//! every connection receives a code and a newline, then is closed
+//! (`nc 127.0.0.1 8788`). The server accepts each code only once, so the
+//! port hands out only a code the server hasn't accepted yet: when the
+//! current one was used, it waits for the next 30-second step (up to 30 s).
+//! **Read the port again for every sign-in** (and every password change).
+//! Computing codes from the secret (RFC 6238, HMAC-SHA1, 30-second steps,
+//! 6 digits) works too, with the same once-per-step rule.
+#![forbid(unsafe_code)]
+
+use std::net::SocketAddr;
+use std::sync::Arc;
+use std::time::{Duration, SystemTime, UNIX_EPOCH};
+
+use halo_server::state::ServerParts;
+use halo_server::{api, serve, store, AppState, Config, DataDir, Db, SystemClock};
+use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
+use tokio::io::AsyncWriteExt;
+use tokio::net::TcpListener;
+use tokio::task::JoinHandle;
+
+pub const USERNAME: &str = "ada";
+pub const PASSWORD: &str = "halo-test-password";
+/// 20 bytes: "Halo test TOTP key!!".
+pub const TOTP_SECRET_BASE32: &str = "JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB";
+/// The API port when none is given (`--port`, or `HALO_TEST_SERVER_PORT`).
+pub const DEFAULT_PORT: u16 = 8787;
+
+/// Why the server couldn't start.
+#[derive(Debug)]
+pub struct StartError(pub String);
+
+impl std::fmt::Display for StartError {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.write_str(&self.0)
+    }
+}
+
+impl std::error::Error for StartError {}
+
+fn fail(what: &str) -> impl Fn(String) -> StartError + '_ {
+    move |e| StartError(format!("{what}: {e}"))
+}
+
+fn now_secs() -> u64 {
+    SystemTime::now()
+        .duration_since(UNIX_EPOCH)
+        .map(|d| d.as_secs())
+        .unwrap_or(0)
+}
+
+fn code_at(step: u64) -> String {
+    let secret = TotpSecret::from_base32(TOTP_SECRET_BASE32).map(|s| s.as_bytes().to_vec());
+    format!(
+        "{:06}",
+        totp_at(&secret.unwrap_or_default(), step * TOTP_STEP_SECS)
+    )
+}
+
+/// A code for [`USERNAME`] that the server hasn't accepted yet: the current
+/// step's, or (when that one was used) the next step's, after waiting for it.
+pub async fn next_code(state: &AppState) -> String {
+    let last = state
+        .db()
+        .run(|conn| -> Result<Option<u64>, halo_server::StoreError> {
+            Ok(store::user_secrets_by_name(conn, USERNAME)?.and_then(|s| s.totp_last_step))
+        })
+        .await
+        .ok()
+        .flatten();
+    let mut step = now_secs() / TOTP_STEP_SECS;
+    if last.is_some_and(|used| step <= used) {
+        step = last.unwrap_or(step) + 1;
+        let wait = (step * TOTP_STEP_SECS).saturating_sub(now_secs());
+        tokio::time::sleep(Duration::from_secs(wait)).await;
+    }
+    code_at(step)
+}
+
+/// A running test server. Dropping it stops both ports and deletes its data.
+pub struct TestHaloServer {
+    pub api: SocketAddr,
+    pub codes: SocketAddr,
+    pub state: AppState,
+    tasks: Vec<JoinHandle<()>>,
+    _dir: tempfile::TempDir,
+}
+
+impl TestHaloServer {
+    /// Starts on `127.0.0.1:port` (0 = any) with the code port right above
+    /// it (any free port when `port` is 0).
+    pub async fn start(port: u16) -> Result<TestHaloServer, StartError> {
+        let listener = TcpListener::bind(("127.0.0.1", port))
+            .await
+            .map_err(|e| fail("bind the API port")(e.to_string()))?;
+        let api_addr = listener
+            .local_addr()
+            .map_err(|e| fail("API port")(e.to_string()))?;
+        let code_port = if port == 0 { 0 } else { port.saturating_add(1) };
+        let codes = TcpListener::bind(("127.0.0.1", code_port))
+            .await
+            .map_err(|e| fail("bind the code port")(e.to_string()))?;
+        let codes_addr = codes
+            .local_addr()
+            .map_err(|e| fail("code port")(e.to_string()))?;
+
+        let dir = tempfile::tempdir().map_err(|e| fail("temp dir")(e.to_string()))?;
+        let data_dir = DataDir(dir.path().to_path_buf());
+        let config = Config::parse(&format!("public_url = \"http://{api_addr}\"\n"))
+            .map_err(|e| fail("config")(e.to_string()))?;
+        let db = Db::open(&data_dir.db_path()).map_err(|e| fail("database")(e.to_string()))?;
+        let state = AppState::new(ServerParts {
+            db,
+            config,
+            data_dir,
+            clock: Arc::new(SystemClock),
+            password_params: PasswordParams::DEFAULT,
+            ping_interval: Duration::from_secs(30),
+        })
+        .map_err(|e| fail("server state")(e.to_string()))?;
+        seed(&state).await?;
+
+        let app = api::app(state.clone());
+        let server = tokio::spawn(async move {
+            let _ = serve::serve_on(listener, app, std::future::pending()).await;
+        });
+        let code_state = state.clone();
+        let code_task = tokio::spawn(async move {
+            while let Ok((mut stream, _)) = codes.accept().await {
+                let state = code_state.clone();
+                tokio::spawn(async move {
+                    let code = next_code(&state).await;
+                    let _ = stream.write_all(format!("{code}\n").as_bytes()).await;
+                    let _ = stream.shutdown().await;
+                });
+            }
+        });
+        Ok(TestHaloServer {
+            api: api_addr,
+            codes: codes_addr,
+            state,
+            tasks: vec![server, code_task],
+            _dir: dir,
+        })
+    }
+
+    /// `http://127.0.0.1:<port>`: the URL to sign in with.
+    pub fn url(&self) -> String {
+        format!("http://{}", self.api)
+    }
+}
+
+impl Drop for TestHaloServer {
+    fn drop(&mut self) {
+        for t in &self.tasks {
+            t.abort();
+        }
+    }
+}
+
+async fn seed(state: &AppState) -> Result<(), StartError> {
+    let hash = state
+        .identity()
+        .hasher()
+        .hash(PASSWORD)
+        .map_err(|e| fail("hash")(e.to_string()))?;
+    let secret = TotpSecret::from_base32(TOTP_SECRET_BASE32)
+        .map_err(|e| fail("TOTP secret")(e.to_string()))?
+        .as_bytes()
+        .to_vec();
+    let now = state.now();
+    state
+        .db()
+        .run(move |conn| -> Result<(), halo_server::StoreError> {
+            let user = store::create_user(conn, USERNAME, false, now)?;
+            store::set_credentials(conn, user.id, Some(&hash), Some(&secret))?;
+            Ok(())
+        })
+        .await
+        .map_err(|e| fail("seed the user")(e.to_string()))
+}
diff --git a/crates/server-testserver/tests/sign_in.rs b/crates/server-testserver/tests/sign_in.rs
new file mode 100644
index 0000000..6881a9b
--- /dev/null
+++ b/crates/server-testserver/tests/sign_in.rs
@@ -0,0 +1,53 @@
+//! The seeded account works with the app's client, using the code port.
+
+use halo_server_api::{DeviceInfo, SignInRequest};
+use halo_server_testserver::{TestHaloServer, PASSWORD, USERNAME};
+use halo_sync_http::{ApiClient, ServerUrl};
+use tokio::io::AsyncReadExt;
+
+#[tokio::test]
+async fn the_seeded_user_signs_in_with_the_code_port() {
+    let server = TestHaloServer::start(0).await.unwrap();
+    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
+    let mut text = String::new();
+    stream.read_to_string(&mut text).await.unwrap();
+    let code = text.trim().to_owned();
+    assert_eq!(code.len(), 6);
+    assert!(code.chars().all(|c| c.is_ascii_digit()));
+    let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
+    let request = |totp: String| SignInRequest {
+        username: USERNAME.into(),
+        password: PASSWORD.into(),
+        totp,
+        device: DeviceInfo {
+            name: "UI test".into(),
+            platform: "test".into(),
+        },
+    };
+    let signed = api.sign_in(&request(code.clone())).await.unwrap();
+    assert!(!signed.has_keypair);
+    assert!(api.vaults(&signed.access).await.unwrap().vaults.is_empty());
+    // The same code doesn't work twice; the port now waits for the next step.
+    assert!(api.sign_in(&request(code.clone())).await.is_err());
+    let started = std::time::Instant::now();
+    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
+    let mut next = String::new();
+    stream.read_to_string(&mut next).await.unwrap();
+    assert_ne!(next.trim(), code);
+    assert!(started.elapsed() <= std::time::Duration::from_secs(31));
+    assert!(api.sign_in(&request(next.trim().to_owned())).await.is_ok());
+}
+
+#[tokio::test]
+async fn a_fixed_port_gets_the_code_port_above_it() {
+    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
+    let port = probe.local_addr().unwrap().port();
+    drop(probe);
+    let Ok(server) = TestHaloServer::start(port).await else {
+        // The next port up was taken: nothing to check on this machine.
+        return;
+    };
+    assert_eq!(server.api.port(), port);
+    assert_eq!(server.codes.port(), port + 1);
+    assert_eq!(server.url(), format!("http://127.0.0.1:{port}"));
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/ffi/src/lib.rs crates/ffi/src/server_e2e.rs crates/ffi/src/sync_e2e.rs crates/server-testserver/Cargo.toml crates/server-testserver/src/bin/test-halo-server.rs crates/server-testserver/src/lib.rs crates/server-testserver/tests/sign_in.rs
git commit -m "$(cat <<'MSG'
feat(server): add test-halo-server and two-device end-to-end tests

test-halo-server runs a seeded Halo server on a fixed port (user ada,
password halo-test-password, a fixed TOTP secret) with a code port that
hands out a TOTP code the server hasn't accepted yet, for the app's UI
tests. The FFI's end-to-end tests run two devices through an in-process
server: syncing both ways with merging edits, a revoked device, idle
expiry, refresh rotation saved before use across a relaunch, a deleted
vault, and the iCloud move with a second device converting.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 9: docs(server): record the server FFI's Swift API for the app

**Files:**
- Modify: `crates/ffi/src/server_account.rs`
- Create: `docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt`

**Interfaces:**
- Consumes: the generated halo_ffi.swift (debug host build, uniffi-bindgen as in scripts/build-xcframework.sh). Produces: docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt — the semantics S4 relies on (threads, Keychain hand-offs, statuses, move/convert order, error kinds, test-halo-server credentials) followed by every new Swift declaration with its line number: ServerAccountProtocol and class ServerAccount, ServerAccountListener, VaultRegistry.serverAccounts/serverAccount/signInToServer/removeServerAccount, HaloCore.hasIcloudCopy/forgetIcloudCopy, SyncEngine.movedTo, serverInviteInfo, the records ServerAccountInfo, ServerSignIn, ServerSignedIn, KeyPairSetup, ServerVaultInfo, ServerInvite, ServerMoveProgress, and the enums ServerStatus, VaultKind (new .server(url:accountId:)), ErrorKind (seven new cases). Regenerated after review on the final S2: adds renameDevice, pendingMoves, signOut() -> Bool, ServerStatus.error(message:), and the review semantics (refresh window, sign-out, attach check, finishing and repair, code port).

**Tests:** A unit test in halo-ffi includes the record and checks that it lists every server-related Swift declaration (all ServerAccount methods, the listener's saveRefreshToken, the registry and core additions, movedTo, serverInviteInfo, VaultKind.server and ErrorKind.keyPairExists), so the record can't silently fall behind the bindings. The list now also covers signOut() -> Bool, renameDevice, pendingMoves and ServerStatus.error.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index ce941ce..2dd78b5 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -1711,3 +1711,50 @@ mod tests {
         assert!(b.attach_vault(entry.id).is_ok());
     }
 }
+
+#[cfg(test)]
+mod swift_api_record {
+    /// The Swift API record S4 builds on names every server call.
+    #[test]
+    fn the_record_lists_every_server_call() {
+        let record = include_str!(
+            "../../../docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt"
+        );
+        for name in [
+            "func attachVault(vaultId: String)",
+            "func changePassphrase(old: String, new: String)",
+            "func changePassword(current: String, new: String, totp: String)",
+            "func createVault(name: String)",
+            "func info()",
+            "func listVaults()",
+            "func resume(refreshToken: String, privateKey: Data?)",
+            "func setListener(listener: ServerAccountListener?)",
+            "func setupKeyPair(passphrase: String)",
+            "func signOut()  -> Bool",
+            "func renameDevice(name: String)",
+            "func pendingMoves()  -> [String]",
+            "case error(message: String",
+            "func status()",
+            "func syncNow()",
+            "func unlockKeyPair(passphrase: String)",
+            "func unlockKeyPairWithRecovery(code: String)",
+            "func unlockVault(entryId: String)",
+            "func vaultStatus(entryId: String)",
+            "func convertMovedVault(entryId: String)",
+            "func finishMoveToServer(entryId: String)",
+            "func moveVaultToServer(entryId: String)",
+            "func saveRefreshToken(accountId: String, token: String)",
+            "func signInToServer(request: ServerSignIn)",
+            "func serverAccounts()",
+            "func removeServerAccount(accountId: String)",
+            "func hasIcloudCopy()",
+            "func forgetIcloudCopy()",
+            "func movedTo()",
+            "public func serverInviteInfo(url: String, token: String)",
+            "case server(url: String, accountId: String",
+            "case keyPairExists",
+        ] {
+            assert!(record.contains(name), "missing {name}");
+        }
+    }
+}
diff --git a/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt b/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
new file mode 100644
index 0000000..0d4bbcd
--- /dev/null
+++ b/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
@@ -0,0 +1,287 @@
+# Swift API added by the server client FFI (S3: client crypto and sync, tasks 5-8; after review, on the final S2).
+# Generated: `cargo build --locked -p halo-ffi --lib` (debug host build), then
+#   `cargo run --locked -p halo-ffi --bin uniffi-bindgen -- generate --library target/debug/libhalo_ffi.dylib
+#   --language swift --out-dir <dir>` (the command scripts/build-xcframework.sh runs, on the release build),
+#   then grepped for the new declarations. Line numbers are those of that generated halo_ffi.swift.
+#
+# Not generated Swift: semantics the app relies on.
+# Threads and blocking
+# - Every ServerAccount / VaultRegistry server call blocks (network included; key derivation for
+#   setupKeyPair, unlockKeyPair*, changePassphrase). Call them from background tasks, never the main thread.
+# - ServerAccountListener callbacks arrive on Halo's sync thread with no lock held. Don't call blocking
+#   ServerAccount methods inside a callback (they fail with kind .unexpected); hop to a Task first.
+#   info(), status(), vaultStatus(entryId:), syncNow(), pendingMoves() and setListener are cheap and safe
+#   anywhere.
+# Accounts
+# - One account per server. accountId is the server's user id; VaultKind.server(url:accountId:) carries it.
+#   servers.json (next to vaults.json) holds only url, username, user id and device id. No secrets on disk.
+# - signInToServer(request:) validates the URL (https assumed; http only for localhost / private / *.local
+#   hosts: ServerAccountInfo.plainHttp == true, show a warning), signs in, starts syncing the account's vaults
+#   and returns ServerSignedIn { account, refreshToken, hasKeyPair }. Store refreshToken in the Keychain now,
+#   then call account.setListener(...). Signing in again to the same server and user (after .signedOut)
+#   returns the same ServerAccount object and resumes its vaults. A different user on a server that already
+#   has an account throws .invalid.
+# - Errors: .signInFailed (wrong username/password/code), .throttled (message says how long; TOTP lockout is
+#   "Too many wrong codes. Try again in 15 minutes."), .serverUnreachable (also an untrusted certificate),
+#   .signedOut (sign in again), .updateRequired (newer server API), .invalid / .notFound with the server's text.
+# - hasKeyPair == false: setupKeyPair(passphrase:) (show KeyPairSetup.recoveryCode once with the existing
+#   Recovery Key screen; keep KeyPairSetup.privateKey.bytes (64 bytes) in the Keychain). .keyPairExists means
+#   another device finished first: ask for the passphrase and call unlockKeyPair(passphrase:).
+#   hasKeyPair == true: unlockKeyPair(passphrase:) or unlockKeyPairWithRecovery(code:) -> KeyHandoff (64 bytes)
+#   for the Keychain. Wrong passphrase: .wrongPassphrase; .noKeyPair if none exists yet.
+# - On launch: registry.serverAccounts(), then for each: setListener(...) FIRST, then
+#   resume(refreshToken:privateKey:) with the Keychain items (privateKey nil if the user hasn't unlocked yet;
+#   unlockKeyPair later). resume makes no network call itself; a refused session shows as status .signedOut.
+#   No refresh token in the Keychain: resume(refreshToken: "") throws .signedOut -> show "Sign in again".
+#   resume also repairs a Move to Server that a crash interrupted after it started switching (see below).
+# - ServerAccountListener.saveRefreshToken(accountId:token:) is called on every rotation, BEFORE the new
+#   session is used. Replace the Keychain item (delete + add, as KeychainVault.save does, so no prompt) and
+#   return true only once stored; false keeps the new token in memory and retries before the next use.
+#   Presenting an old refresh token later revokes the device (the server allows a 60 s grace for retries only).
+#   Rust retries a refresh whose answer was lost with the same token only inside that window, and runs the
+#   refresh and this save in a task of its own, so cancelled callers never lose a rotated token.
+# - changePassword(current:new:totp:) needs a fresh TOTP code. changePassphrase(old:new:) re-wraps the key pair
+#   on the server; the private key bytes (and the Keychain item) are unchanged.
+# - signOut() -> Bool: always stops sync, forgets the key pair, locks this server's vaults and calls
+#   statusChanged, locally and at once; returns whether the server also revoked the device (false: offline or
+#   refused; say an admin can revoke it in the web admin). Then delete the account's Keychain items.
+#   "Remove local copies" = registry.remove(id:deleteData:true) per vault (it stops that vault's sync first);
+#   removeServerAccount(accountId:) revokes a still signed-in device (best effort) and forgets the account once
+#   no vault uses it (else .inUse).
+# - renameDevice(name:): the device name shown in the web admin (trimmed, <= 100 characters, empty becomes
+#   "Unnamed device"); also set at sign-in.
+# - info().passphraseEveryDays: from the server's session settings (nil = off); the app enforces it.
+# Server vaults
+# - createVault(name:) needs the key pair unlocked (.locked otherwise); returns the VaultEntry, already
+#   unlocked and syncing. listVaults() -> [ServerVaultInfo] (entryId set when this device has it).
+#   attachVault(vaultId:) adds one to this device (unlocked, syncing; .invalid if already here). Its name
+#   arrives with the first pull: when HaloCore.vaultName() changes, call registry.setCachedName.
+#   Until grants are signed (slice 3) a new device trusts the key the server hands it; attachVault refuses
+#   (.wrongVaultKey) when that key opens none of the vault's first records.
+# - Unlock: unlockVault(entryId:) opens the grant cached in the vault's database with the key pair; works
+#   offline. Returns the 32-byte vault key, which Swift may keep under vault-key.<entry id> like any vault
+#   and later pass to HaloCore.unlockWithKey(key:). HaloCore.unlockWithPassphrase / unlockWithRecovery throw
+#   .invalid on a server vault that never was an iCloud vault (no passphrase header).
+# - Status: account.status() and account.vaultStatus(entryId:) -> ServerStatus (.synced, .syncing,
+#   .offline(host:) = "Can't reach <host>", .signedOut = "Sign in again", .updateRequired = "Update Halo",
+#   .error(message:) = a local problem, e.g. the Keychain refused the rotated sign-in; retried).
+#   statusChanged / vaultStatusChanged tell when to re-read. On .signedOut the account's vaults are locked
+#   by Rust; queued edits stay and are sent after signing in again.
+# - vaultGone(entryId:): the vault was deleted on the server or access was removed. Sync for it stopped; the
+#   local copy is untouched: offer an export, then registry.remove(id:deleteData:true).
+# - Sync runs in Rust: one WebSocket per server, polling every 60 s while it is down, reconnect backoff 1 s
+#   doubling to 5 min, a socket silent for 75 s counts as dropped, pushes 1 s after the last local edit, a
+#   failed sync is retried with backoff, and a server restored from an older backup gets everything sent
+#   again. Swift doesn't drive a SyncEngine for server
+#   vaults (don't attach the CloudKit driver to them); syncNow() asks for an immediate pull and push.
+# Move to Server (iCloud vault only)
+# - moveVaultToServer(entryId:) (vault and key pair unlocked): creates the vault on the server under the same
+#   vault id and key, uploads every record in batches of 200, then sets moved_to in the vault settings.
+#   Resumable: after any failure call it again (ServerMoveProgress.resumed; the server's copy must open to the
+#   same vault key). .invalid when the id belongs to another account on the server, or the server's copy with
+#   this id uses another key.
+# - Then let the CloudKit driver send the settings change (SyncEngine.status().pending reaches 0), stop the
+#   CloudKit driver for this vault, and call finishMoveToServer(entryId:): the entry becomes
+#   .server(url:accountId:) in place (same id, folder, name, order, tabs). Refused (.invalid) before the upload
+#   finished, and (.invalid, retryable, "Waiting for iCloud") while the settings change carrying moved_to
+#   hasn't reached iCloud. A new iCloud vault may be added afterwards.
+# - On launch, pendingMoves() lists iCloud entries whose upload finished but whose finish didn't run: let the
+#   CloudKit driver sync, then call finishMoveToServer. A crash part way through finishing is repaired by the
+#   next resume / sign-in (the entry ends up .server).
+# - Delete iCloud Copy: offer while HaloCore.hasIcloudCopy() is true (only on the device that moved it). Swift
+#   deletes the CloudKit zone after the typed confirmation, then calls HaloCore.forgetIcloudCopy().
+# - Another device: SyncEngine.movedTo() returns the server URL (readable while locked) once the settings
+#   record was merged: after an iCloud fetch while unlocked, or at the next unlock (the sync notice says so). From then on the engine sends and takes nothing from iCloud. Show "This
+#   vault moved to <server>. Sign in to keep using it.", sign in to that server, unlock the key pair, then
+#   account.convertMovedVault(entryId:): the entry becomes .server in place and is unlocked; its unsent local
+#   edits are pushed and merge as usual. .invalid if it didn't move to this account's server.
+# Invite links
+# - serverInviteInfo(url:token:) -> ServerInvite { username, server } (GET /invite/{token}); halo://server
+#   links carry url and user directly and need no call.
+# ServerStatus gains .error(message:) after review.
+# New HaloError kinds: signInFailed, throttled, serverUnreachable, signedOut, updateRequired, keyPairExists,
+# noKeyPair (switches over ErrorKind need these cases).
+# VaultKind gains .server(url:accountId:) (switches over VaultKind need it; `kind == .icloud` still compiles).
+# UI tests: `test-halo-server [--port N]` (crate halo-server-testserver; default 8787 or
+# HALO_TEST_SERVER_PORT), user ada / halo-test-password, a TOTP code from port N+1 (`nc 127.0.0.1 8788`).
+# Each code works once: read the port again for every sign-in (it waits up to 30 s for an unused code).
+# TOTP secret JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB.
+#
+# ServerAccount (protocol, then class):
+2277: public protocol ServerAccountProtocol: AnyObject, Sendable {
+2284:     func attachVault(vaultId: String) throws  -> VaultEntry
+2291:     func changePassphrase(old: String, new: String) throws
+2296:     func changePassword(current: String, new: String, totp: String) throws
+2301:     func createVault(name: String) throws  -> VaultEntry
+2303:     func info()  -> ServerAccountInfo
+2308:     func listVaults() throws  -> [ServerVaultInfo]
+2314:     func renameDevice(name: String) throws
+2322:     func resume(refreshToken: String, privateKey: Data?) throws
+2328:     func setListener(listener: ServerAccountListener?)
+2335:     func setupKeyPair(passphrase: String) throws  -> KeyPairSetup
+2344:     func signOut()  -> Bool
+2346:     func status()  -> ServerStatus
+2351:     func syncNow()
+2357:     func unlockKeyPair(passphrase: String) throws  -> KeyHandoff
+2362:     func unlockKeyPairWithRecovery(code: String) throws  -> KeyHandoff
+2368:     func unlockVault(entryId: String) throws  -> KeyHandoff
+2374:     func vaultStatus(entryId: String)  -> ServerStatus?
+2382:     func convertMovedVault(entryId: String) throws  -> VaultEntry
+2394:     func finishMoveToServer(entryId: String) throws  -> VaultEntry
+2403:     func moveVaultToServer(entryId: String) throws  -> ServerMoveProgress
+2409:     func pendingMoves()  -> [String]
+#
+2416: open class ServerAccount: ServerAccountProtocol, @unchecked Sendable {
+2474: open func attachVault(vaultId: String)throws  -> VaultEntry  {
+2489: open func changePassphrase(old: String, new: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2502: open func changePassword(current: String, new: String, totp: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2516: open func createVault(name: String)throws  -> VaultEntry  {
+2526: open func info() -> ServerAccountInfo  {
+2538: open func listVaults()throws  -> [ServerVaultInfo]  {
+2551: open func renameDevice(name: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2566: open func resume(refreshToken: String, privateKey: Data?)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2580: open func setListener(listener: ServerAccountListener?)  {try! rustCall() {
+2594: open func setupKeyPair(passphrase: String)throws  -> KeyPairSetup  {
+2611: open func signOut() -> Bool  {
+2620: open func status() -> ServerStatus  {
+2632: open func syncNow()  {try! rustCall() {
+2644: open func unlockKeyPair(passphrase: String)throws  -> KeyHandoff  {
+2657: open func unlockKeyPairWithRecovery(code: String)throws  -> KeyHandoff  {
+2671: open func unlockVault(entryId: String)throws  -> KeyHandoff  {
+2685: open func vaultStatus(entryId: String) -> ServerStatus?  {
+2701: open func convertMovedVault(entryId: String)throws  -> VaultEntry  {
+2721: open func finishMoveToServer(entryId: String)throws  -> VaultEntry  {
+2738: open func moveVaultToServer(entryId: String)throws  -> ServerMoveProgress  {
+2752: open func pendingMoves() -> [String]  {
+#
+# ServerAccountListener (foreign protocol; implement in Swift):
+2815: public protocol ServerAccountListener: AnyObject, Sendable {
+2821:     func saveRefreshToken(accountId: String, token: String)  -> Bool
+2826:     func statusChanged(accountId: String)
+2831:     func vaultStatusChanged(entryId: String)
+2837:     func vaultGone(entryId: String)
+#
+# VaultRegistry additions (existing class):
+4305:     func removeServerAccount(accountId: String) throws
+4307:     func serverAccount(accountId: String) throws  -> ServerAccount
+4312:     func serverAccounts() throws  -> [ServerAccount]
+4321:     func signInToServer(request: ServerSignIn) throws  -> ServerSignedIn
+4577: open func removeServerAccount(accountId: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+4586: open func serverAccount(accountId: String)throws  -> ServerAccount  {
+4599: open func serverAccounts()throws  -> [ServerAccount]  {
+4615: open func signInToServer(request: ServerSignIn)throws  -> ServerSignedIn  {
+#
+# HaloCore additions (existing class):
+1360:     func forgetIcloudCopy() throws
+1366:     func hasIcloudCopy() throws  -> Bool
+1954: open func forgetIcloudCopy()throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+1966: open func hasIcloudCopy()throws  -> Bool  {
+#
+# SyncEngine additions (existing class):
+3455:     func movedTo() throws  -> String?
+3715: open func movedTo()throws  -> String?  {
+#
+# Free function:
+11968: public func serverInviteInfo(url: String, token: String)throws  -> ServerInvite  {
+#
+# ServerAccountInfo (record):
+6570: public struct ServerAccountInfo: Equatable, Hashable {
+6574:     public var accountId: String
+6578:     public var url: String
+6579:     public var host: String
+6580:     public var username: String
+6581:     public var deviceId: String
+6585:     public var plainHttp: Bool
+6589:     public var keyPairUnlocked: Bool
+6593:     public var passphraseEveryDays: UInt32?
+6629: extension ServerAccountInfo: Sendable {}
+#
+# ServerSignIn (record):
+6902: public struct ServerSignIn: Equatable, Hashable {
+6906:     public var url: String
+6907:     public var username: String
+6908:     public var password: String
+6909:     public var totp: String
+6913:     public var deviceName: String
+6917:     public var platform: String
+6945: extension ServerSignIn: Sendable {}
+#
+# ServerSignedIn (record):
+6993: public struct ServerSignedIn {
+6994:     public var account: ServerAccount
+6998:     public var refreshToken: String
+7002:     public var hasKeyPair: Bool
+7024: extension ServerSignedIn: Sendable {}
+#
+# KeyPairSetup (record):
+5930: public struct KeyPairSetup: Equatable, Hashable {
+5934:     public var recoveryCode: String
+5938:     public var privateKey: KeyHandoff
+5959: extension KeyPairSetup: Sendable {}
+#
+# ServerVaultInfo (record):
+7066: public struct ServerVaultInfo: Equatable, Hashable {
+7067:     public var vaultId: String
+7068:     public var createdAt: Int64
+7072:     public var entryId: String?
+7091: extension ServerVaultInfo: Sendable {}
+#
+# ServerInvite (record):
+6766: public struct ServerInvite: Equatable, Hashable {
+6767:     public var username: String
+6768:     public var server: String
+6783: extension ServerInvite: Sendable {}
+#
+# ServerMoveProgress (record):
+6823: public struct ServerMoveProgress: Equatable, Hashable {
+6827:     public var uploaded: UInt32
+6831:     public var total: UInt32
+6835:     public var resumed: Bool
+6860: extension ServerMoveProgress: Sendable {}
+#
+# ServerStatus (enum):
+10177: public enum ServerStatus: Equatable, Hashable {
+10179:     case synced
+10180:     case syncing
+10184:     case offline(host: String
+10189:     case signedOut
+10193:     case updateRequired
+10198:     case error(message: String
+10208: extension ServerStatus: Sendable {}
+#
+# VaultKind (enum, changed: .server is new):
+10918: public enum VaultKind: Equatable, Hashable {
+10920:     case icloud
+10921:     case local
+10926:     case server(url: String, accountId: String
+10936: extension VaultKind: Sendable {}
+#
+# ErrorKind (enum, changed: the last seven cases are new):
+8071: public enum ErrorKind: Equatable, Hashable {
+8076:     case corruptHeader
+8077:     case wrongPassphrase
+8078:     case recoveryKeyTypo
+8079:     case recoveryKeyFormat
+8080:     case wrongVaultKey
+8081:     case weakPassphrase
+8082:     case weakKdf
+8083:     case locked
+8084:     case notFound
+8085:     case inUse
+8086:     case invalid
+8087:     case storage
+8088:     case corrupt
+8089:     case unexpected
+8093:     case noAddress
+8094:     case invalidKey
+8098:     case wrongKeyPassphrase
+8099:     case unsupportedKeyType
+8103:     case restoreIncomplete
+8107:     case signInFailed
+8111:     case throttled
+8115:     case serverUnreachable
+8119:     case signedOut
+8123:     case updateRequired
+8127:     case keyPairExists
+8131:     case noKeyPair
+8140: extension ErrorKind: Sendable {}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/ffi/src/server_account.rs docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
git commit -m "$(cat <<'MSG'
docs(server): record the server FFI's Swift API for the app

The generated declarations S4 writes Swift against, with the semantics
the bindings can't show: threads, Keychain hand-offs, statuses, the move
and conversion order, and the test-halo-server credentials. A test keeps
the record listing every server call.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

