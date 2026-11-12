# Halo Server Recovery and Audit — Plan R1: keys and log

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the cryptographic foundations both the server (Plan R2) and the client (Plan R3) build on: the server's recovery key (seed, break-glass code, derived keys, fingerprint QR), the escrow and seed sealing purposes, the signed `successor` and `key_reset` statements, and the membership log's `recovery_on`, `recovery_off` and `recover` entries with their replay rules.

**Architecture:**
- **`halo-core-vault`** gains `RecoverySeed` (32 random bytes; its break-glass code shares the Recovery Key's printable format, factored into a private `printable` module) whose `key_pair()` is an ordinary `UserKeyPair`. Every existing seal, open and sign function then works for the recovery key unchanged. New sealing helpers add the purposes `"recovery-seed"`, `"recovery-vault-key"` and `"recovery-cak"`.
- **`halo-vault-log`** gains a `statement` module (fixed binary encodings, Ed25519 over a context string, like log entries) and three entry kinds (10–12). The **recovery signer** is the nil UUID. Replay keeps `recovery: Option<PublicKeys>` and `recovery_ever_set`.
- Statements live in `vault-log` rather than `core-vault` because, like entries, they are bytes plus a signature check that the server verifies; `vault-log` already depends on `ed25519-dalek`, and signing stays with the caller (`UserKeyPair::sign`).

**Tech Stack:** Rust 1.94; existing dependencies only (`ed25519-dalek`, `x25519-dalek`, `hkdf`, `sha2`, `data-encoding`, `zeroize`, `uuid`, `proptest`). `Cargo.lock` and `ThirdPartyNotices.txt` must not change.

**Spec:** `docs/superpowers/specs/2026-11-11-halo-server-recovery-audit-design.md`, §3.1, §3.2 (sealing), §3.4, §4.1–4.4.

**Builds on:** `main` at c080002 (slices 1–4) plus the spec commits.

**How this plan is written:** unlike slices 2–4, the code is not pre-run on a draft branch. Each task gives the exact files, public interfaces, encodings and tests; the implementer writes the code test-first and the reviewer checks it against this plan and the spec. If the plan and the code base disagree, stop and report the difference rather than improvising.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`.
- **Per-task gate** (all must pass before committing):
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `ulimit -n 4096; cargo test --workspace --locked` (macOS's default 256 open files breaks some `halo-ffi` server tests)
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check`
- **Known flaky test:** `halo-session`'s Proxmox console uptime test compares wall-clock time. If it alone fails, rerun it once.
- **Committing:** under zsh, one commit per task, message `feat(<crate>): …` or `refactor(<crate>): …`, ending with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never push.
- **Style:** `#![forbid(unsafe_code)]` stays; every public item has rustdoc; secrets are `Zeroizing` and their `Debug` prints `***`; no `unwrap`/`expect` outside tests except on proven-infallible operations with a comment (match the existing code).
- **Compatibility:** every existing log entry (kinds 1–9) keeps its exact bytes and hash, and every existing replay test still passes unchanged.

---

### Task 1: Recovery seed and break-glass code (`core-vault`)

**Files:**
- Create: `crates/core-vault/src/printable.rs` (the code format shared by Recovery Key and break-glass code)
- Create: `crates/core-vault/src/recovery_seed.rs`
- Modify: `crates/core-vault/src/recovery.rs` (use `printable`; behaviour and output unchanged)
- Modify: `crates/core-vault/src/fingerprint.rs` (recovery QR payload)
- Modify: `crates/core-vault/src/lib.rs` (modules, re-exports)

**Interfaces:**
- Consumes: `UserKeyPair::from_private_bytes(&[u8]) -> Result<UserKeyPair, VaultError>` (64 bytes: X25519 secret ‖ Ed25519 seed), `fingerprint(&UserPublicKeys) -> Fingerprint`.
- Produces:
  ```rust
  // printable.rs (crate-private)
  /// `bytes ‖ first 2 bytes of SHA-256(bytes)`, base32 without padding, groups of 5 joined by '-'.
  pub(crate) fn encode(bytes: &[u8]) -> String;
  /// Forgiving parse (case, any non-alphanumerics ignored, 0→O, 1→I, 8→B, trailing bits
  /// ignored). Wrong length → BadRecoveryKeyFormat; checksum mismatch → RecoveryKeyTypo.
  pub(crate) fn decode(input: &str, len: usize) -> Result<Zeroizing<Vec<u8>>, VaultError>;

  // recovery_seed.rs
  pub const RECOVERY_SEED_LEN: usize = 32;
  pub struct RecoverySeed(Zeroizing<[u8; RECOVERY_SEED_LEN]>);   // Debug prints "RecoverySeed(***)"
  impl RecoverySeed {
      pub fn generate() -> Self;
      pub fn from_bytes(bytes: &[u8]) -> Result<Self, VaultError>;   // exactly 32 bytes, else Malformed
      pub fn as_bytes(&self) -> &[u8; RECOVERY_SEED_LEN];
      /// The break-glass code: `printable::encode` of the seed (55 characters, 11 groups).
      pub fn break_glass_code(&self) -> Zeroizing<String>;
      pub fn parse_break_glass_code(input: &str) -> Result<Self, VaultError>;
      /// X25519 secret = HKDF-SHA256(salt = none, ikm = seed, info = "halo recovery x25519 v1"),
      /// Ed25519 seed  = HKDF-SHA256(salt = none, ikm = seed, info = "halo recovery ed25519 v1"),
      /// as a UserKeyPair (from_private_bytes of x ‖ e).
      pub fn key_pair(&self) -> UserKeyPair;
  }
  // fingerprint.rs
  impl Fingerprint {
      /// "halo-recovery-fp:<64 lowercase hex>"
      pub fn recovery_qr_payload(&self) -> String;
      /// Exactly that form, else None.
      pub fn parse_recovery_qr(payload: &str) -> Option<Fingerprint>;
  }
  ```
  Re-export `RecoverySeed` and `RECOVERY_SEED_LEN` from `lib.rs`.

- [ ] **Step 1: Write the failing tests** (in `recovery_seed.rs` `#[cfg(test)] mod tests`, `printable.rs` tests, `fingerprint.rs` tests):
  - `printable`: `encode` of 16 bytes equals what `RecoveryKey::display` produced before the refactor for the same bytes (copy one existing `recovery.rs` test vector, or compute one from the current code before changing it and pin the string); `decode(encode(b), b.len())` round-trips for lengths 16 and 32; a flipped character in the body is `RecoveryKeyTypo`; a dropped group is `BadRecoveryKeyFormat`; lower case, spaces and the 0/1/8 substitutions parse.
  - `RecoverySeed`: `break_glass_code()` is 11 groups of 5 (55 characters plus 10 dashes); parse round-trips; a typo is `RecoveryKeyTypo`; a 16-byte Recovery Key's code is `BadRecoveryKeyFormat` when parsed as a break-glass code.
  - `key_pair()` is deterministic and matches an independent computation in the test: build HKDF-SHA256 with the two info strings directly in the test, feed `x ‖ e` to `UserKeyPair::from_private_bytes`, compare `public()`. Also pin a vector: seed `[7u8; 32]` → the hex of `public().x25519` and `public().ed25519` (compute once, paste into the test).
  - Two different seeds give different public keys; `format!("{:?}", seed)` contains no key bytes.
  - `recovery_qr_payload` / `parse_recovery_qr` round-trip; a user QR payload (`halo-fp:…`) and an upper-case hex payload are `None`.
  - All existing `recovery.rs` tests still pass unchanged.
- [ ] **Step 2: Run them and see them fail** — `cargo test -p halo-core-vault` (compile errors are the expected failure).
- [ ] **Step 3: Implement.** Move the encode/decode bodies of `RecoveryKey::display`/`parse` into `printable.rs` generalised over the length; `RecoveryKey` calls them with `KEY_LEN = 16`. Derive the seed's keys with `Hkdf::<Sha256>::new(None, seed)` and `expand(info, &mut [u8; 32])`; keep the intermediate arrays in `Zeroizing`.
- [ ] **Step 4: Run the per-task gate.**
- [ ] **Step 5: Commit** — `feat(core-vault): recovery seed and break-glass code`.

---

### Task 2: Escrow and seed sealing (`core-vault`)

**Files:**
- Modify: `crates/core-vault/src/sealed.rs`
- Modify: `crates/core-vault/src/lib.rs`

**Interfaces:**
- Consumes: `seal_to`, `open_sealed`, `RecoverySeed` (Task 1).
- Produces:
  ```rust
  /// The recovery seed sealed to a holder (ids: holder user id).
  pub const PURPOSE_RECOVERY_SEED: &str = "recovery-seed";
  /// A vault key escrowed to the recovery key (ids: vault id).
  pub const PURPOSE_RECOVERY_VAULT_KEY: &str = "recovery-vault-key";
  /// A CAK escrowed to the recovery key (ids: vault id).
  pub const PURPOSE_RECOVERY_CAK: &str = "recovery-cak";

  pub fn seal_recovery_seed(holder: &UserPublicKeys, holder_id: Uuid, seed: &RecoverySeed) -> Result<Vec<u8>, VaultError>;
  pub fn open_recovery_seed(holder: &UserKeyPair, holder_id: Uuid, sealed: &[u8]) -> Result<RecoverySeed, VaultError>;
  pub fn seal_escrow_vault_key(recovery: &UserPublicKeys, vault_id: Uuid, vk: &VaultKey) -> Result<Vec<u8>, VaultError>;
  pub fn open_escrow_vault_key(recovery: &UserKeyPair, vault_id: Uuid, sealed: &[u8]) -> Result<VaultKey, VaultError>;
  pub fn seal_escrow_cak(recovery: &UserPublicKeys, vault_id: Uuid, cak: &VaultKey) -> Result<Vec<u8>, VaultError>;
  pub fn open_escrow_cak(recovery: &UserKeyPair, vault_id: Uuid, sealed: &[u8]) -> Result<VaultKey, VaultError>;
  ```
  Re-export all of them.
- **Spec note:** the spec (§3.2) lists the recovery fingerprint among the seed's sealing ids; the ids here are the holder's user id only, because sealing ids are UUIDs. The seed is bound to its key anyway: the client checks that the opened seed's `key_pair().public()` equals the server's current recovery key before using it (Plan R3). Record this in the spec's change log at the end of R1 (Task 6).

- [ ] **Step 1: Write the failing tests** (in `sealed.rs` tests):
  - each pair round-trips;
  - purposes don't cross: an escrowed VK doesn't open as a CAK, nor as a member's `open_vault_key`, and a member's sealed VK doesn't open with `open_escrow_vault_key`;
  - ids bind: an escrow sealed for vault A fails to open for vault B; a seed sealed for holder X fails for holder Y (`Decrypt`);
  - the wrong recovery key (another seed's `key_pair()`) fails with `Decrypt`;
  - escrow works end to end through `RecoverySeed::key_pair()` (seal to `seed.key_pair().public()`, open with `seed.key_pair()`).
- [ ] **Step 2: Run them and see them fail.**
- [ ] **Step 3: Implement** as thin wrappers over `seal_to` / `open_sealed`, like `seal_cak` / `open_cak`. `open_recovery_seed` passes the plaintext to `RecoverySeed::from_bytes`.
- [ ] **Step 4: Run the per-task gate.**
- [ ] **Step 5: Commit** — `feat(core-vault): escrow and recovery seed sealing`.

---

### Task 3: Signed statements (`vault-log`)

**Files:**
- Create: `crates/vault-log/src/statement.rs` (with `#[cfg(test)] mod tests` inline or in `statement/tests.rs`, following `entry`)
- Modify: `crates/vault-log/src/error.rs`, `crates/vault-log/src/lib.rs` (module, re-exports, crate docs: a "Statements" section with the encodings below)

**Interfaces:**
- Consumes: `PublicKeys`, `LogError`.
- Produces:
  ```rust
  pub const SUCCESSOR_CONTEXT: &[u8] = b"halo recovery successor v1";
  pub const KEY_RESET_CONTEXT: &[u8] = b"halo key reset v1";

  /// The recovery key moving from `old` to `new`, signed by `old`.
  pub struct SuccessorStatement { pub old: PublicKeys, pub new: PublicKeys, pub time: u64 }
  /// A user's keys reset from `old` to `new` by an approved request, signed by the recovery key.
  pub struct KeyResetStatement { pub request_id: Uuid, pub user_id: Uuid, pub old: PublicKeys, pub new: PublicKeys, pub time: u64 }

  impl SuccessorStatement {
      /// SUCCESSOR_CONTEXT ‖ old.x25519 ‖ old.ed25519 ‖ new.x25519 ‖ new.ed25519 ‖ time u64 BE.
      pub fn signing_message(&self) -> Vec<u8>;
      pub fn into_signed(self, signature: [u8; 64]) -> SignedSuccessor;
  }
  impl KeyResetStatement {
      /// KEY_RESET_CONTEXT ‖ request_id ‖ user_id ‖ old.x ‖ old.ed ‖ new.x ‖ new.ed ‖ time u64 BE.
      pub fn signing_message(&self) -> Vec<u8>;
      pub fn into_signed(self, signature: [u8; 64]) -> SignedKeyReset;
  }

  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct SignedSuccessor { pub statement: SuccessorStatement, pub signature: [u8; 64] }
  impl SignedSuccessor {
      /// signing_message ‖ signature.
      pub fn to_bytes(&self) -> Vec<u8>;
      /// Exact length and context, else Malformed. Signature not checked.
      pub fn from_bytes(bytes: &[u8]) -> Result<Self, LogError>;
      /// verify_strict against statement.old.ed25519; BadSignature otherwise.
      pub fn verify(&self) -> Result<(), LogError>;
  }

  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct SignedKeyReset { pub statement: KeyResetStatement, pub signature: [u8; 64] }
  impl SignedKeyReset {
      pub fn to_bytes(&self) -> Vec<u8>;
      pub fn from_bytes(bytes: &[u8]) -> Result<Self, LogError>;
      /// verify_strict against the given recovery Ed25519 key.
      pub fn verify(&self, recovery_ed25519: &[u8; 32]) -> Result<(), LogError>;
  }

  /// Follows a successor chain (oldest first) from `pinned`: skips links before the one
  /// whose `old` equals `pinned`, then requires every later link to start where the
  /// previous one ended and to verify. Returns the last `new`, or `pinned` itself when
  /// `pinned` is already the last key in the chain. `BadSuccession` when `pinned` is
  /// neither in the chain nor its end, or a link is broken; `BadSignature` when a
  /// signature fails.
  pub fn follow_successors(pinned: &PublicKeys, chain: &[SignedSuccessor]) -> Result<PublicKeys, LogError>;
  ```
  Derive `Debug, Clone, Copy?, PartialEq, Eq` on the statement structs as the fields allow (`SuccessorStatement` can be `Copy`).
  New `LogError` variant: `BadSuccession` ("the recovery key's successor chain is broken").

- [ ] **Step 1: Write the failing tests**, signing with `ed25519_dalek::SigningKey` built from fixed bytes (`vault-log` has no `core-vault` dependency; tests use `SigningKey::from_bytes(&[n; 32])` as `entry/tests.rs` does):
  - `to_bytes`/`from_bytes` round-trip for both; lengths are exactly context + 128 + 8 + 64 (successor) and context + 32 + 128 + 8 + 64 (key reset);
  - `from_bytes` refuses a wrong context, a truncated or extended buffer (`Malformed`);
  - `verify` passes for the right key and fails (`BadSignature`) after flipping any one byte of the message part (loop over every byte) or the signature;
  - a `SignedKeyReset` doesn't verify against the old user key, only the recovery key;
  - `follow_successors`, with these cases:
    - chain `[A→B, B→C]`, pinned A → C; pinned B → C; pinned C → C;
    - pinned D (unknown) → `BadSuccession`;
    - chain `[A→B, X→C]` (broken), pinned A → `BadSuccession`;
    - chain `[A→B]` with B's link signed by B instead of A → `BadSignature`;
    - empty chain, pinned A → `BadSuccession` (the caller compares the pin with the current key first and calls this only on a mismatch).
- [ ] **Step 2: Run them and see them fail.**
- [ ] **Step 3: Implement.** Reuse the entry module's helpers where they fit; `verify` uses `VerifyingKey::from_bytes(...)` then `verify_strict` exactly as `LogEntry::verify_signature` does.
- [ ] **Step 4: Run the per-task gate.**
- [ ] **Step 5: Commit** — `feat(vault-log): successor and key-reset statements`.

---

### Task 4: Recovery entry kinds in the codec (`vault-log`)

**Files:**
- Modify: `crates/vault-log/src/entry.rs`, `crates/vault-log/src/entry/tests.rs`, `crates/vault-log/src/lib.rs` (crate docs: kinds 10–12 and the recovery signer)
- Modify (to keep the workspace compiling only): every exhaustive `match` on `EntryBody` outside `vault-log`. Known sites: `crates/server/src/api/members.rs` (`append_entry`), `crates/server/src/api/rotations.rs:260`, `crates/ffi/src/server_trust.rs:491`, `crates/ffi/src/server_rotation.rs:522`, `crates/ffi/src/server_rules.rs:56`. In the server's `append_entry` the three new kinds are refused with `Failure::new(ErrorCode::LogInvalid, "recovery entries are not supported yet")`; elsewhere add the arm that keeps today's behaviour for "an entry this code doesn't act on" (read each site; most already have a catch-all or ignore non-membership kinds). Plans R2/R3 replace these arms.

**Interfaces:**
- Produces, in `EntryBody`:
  ```rust
  /// Kind 10: turns admin recovery on, or replaces the recovery key while on.
  RecoveryOn { keys: PublicKeys },
  /// Kind 11: turns admin recovery off.
  RecoveryOff,
  /// Kind 12: gives an existing member new keys (same role and scope). Signed by a
  /// Manager, or by the recovery signer while recovery is on.
  Recover { user: Uuid, keys: PublicKeys },
  ```
  Bodies: `RecoveryOn` = `x25519 32 ‖ ed25519 32`; `RecoveryOff` = empty (body_len 0); `Recover` = `user 16 ‖ x25519 32 ‖ ed25519 32`. `kind_name()`: `"recovery_on"`, `"recovery_off"`, `"recover"`.
  ```rust
  /// The signer id of entries signed by the vault's recovery key (spec 2026-11-11 §4.1).
  pub const RECOVERY_SIGNER: Uuid = Uuid::nil();
  ```
  exported from `lib.rs`.

- [ ] **Step 1: Write the failing tests** (`entry/tests.rs`): round trips of the three kinds (encode → `into_signed` → `to_bytes` → `from_bytes` equal, hash stable); a `RecoveryOff` with a non-empty body, a `RecoveryOn` or `Recover` with a short or long body are `Malformed`; an unknown kind 13 is still `Malformed`; an entry with `signer = RECOVERY_SIGNER` encodes and decodes (the codec doesn't judge signers); a regression test that a fixed kind 2 and kind 6 entry (build them in the test with fixed keys and time) still hash to the same value as before this change — compute the hashes on the unmodified code first and pin them.
- [ ] **Step 2: Run them and see them fail.**
- [ ] **Step 3: Implement** (constants `KIND_RECOVERY_ON = 10`, `KIND_RECOVERY_OFF = 11`, `KIND_RECOVER = 12`; `check_canonical` has nothing to check for them). Then fix the downstream matches listed above so `cargo build --workspace` passes; replay (`replay.rs`) temporarily refuses the new kinds with `LogError::NotAuthorized` in `validate` — Task 5 replaces that.
- [ ] **Step 4: Run the per-task gate.**
- [ ] **Step 5: Commit** — `feat(vault-log): recovery entry kinds`.

---

### Task 5: Replay rules for recovery (`vault-log`)

**Files:**
- Modify: `crates/vault-log/src/replay.rs`, `crates/vault-log/src/replay/tests.rs`, `crates/vault-log/src/error.rs`, `crates/vault-log/src/lib.rs` (crate docs: the replay rules below)

**Interfaces:**
- Produces, on `LogState`:
  ```rust
  /// The recovery key while admin recovery is on.
  pub recovery: Option<PublicKeys>,
  /// Whether the log ever held a `recovery_on` or `recovery_off`.
  pub recovery_ever_set: bool,
  ```
  (both start `None` / `false` in `from_genesis`). New `LogError` variants:
  - `RecoveryNotOn` — "admin recovery is not on" (`recovery_off` while off; a recovery-signed entry while off);
  - `RecoveryKeyUnchanged` — "the recovery key is already that key";
  - `KeysUnchanged` — "the member already has these keys";
  - `ReservedId` — "the nil id is reserved for the recovery signer" (an `add` of the nil user).

**Rules** (spec §4.2), checked in `validate` before anything else that depends on the signer:
1. If `u.signer == RECOVERY_SIGNER`: the body must be `Recover` (else `NotAuthorized`); `self.recovery` must be `Some(keys)` (else `RecoveryNotOn`); verify the signature against `keys.ed25519`. Then the `Recover` checks below. Never look the nil id up in `members`.
2. Otherwise the existing signer rule applies (a Manager, or a member removing themself), with the existing signature check.
3. `RecoveryOn { keys }`: signer is a Manager (rule 2 covers it); if `self.recovery == Some(keys)` → `RecoveryKeyUnchanged`. Effect: `recovery = Some(keys)`, `recovery_ever_set = true`.
4. `RecoveryOff`: needs `self.recovery.is_some()` (else `RecoveryNotOn`). Effect: `recovery = None`, `recovery_ever_set = true`.
5. `Recover { user, keys }`: `user` is a member (else `UnknownMember`); `user != u.signer` (else `NotAuthorized`); `keys != member.keys` (else `KeysUnchanged`). Effect: that member's `keys = keys`; role, scope, `ck_commits` and `via_rules` unchanged.
6. `Add` of `Uuid::nil()` → `ReservedId`.

- [ ] **Step 1: Write the failing tests** (`replay/tests.rs`, using the file's existing helpers for signing and building logs):
  - `recovery_on` by a Manager sets `recovery` and `recovery_ever_set`; by an Editor → `NotAuthorized`; the same key twice → `RecoveryKeyUnchanged`; a different key while on replaces it;
  - `recovery_off` while on clears `recovery` and keeps `recovery_ever_set`; while off (never set, or already off) → `RecoveryNotOn`;
  - a Manager-signed `recover` of an Editor replaces the Editor's keys and keeps role, scope, commits and `via_rules`; afterwards an entry signed with the Editor's **old** key fails `BadSignature` and with the new key (as a Manager, in a variant where the subject is a Manager) succeeds;
  - a recovery-signed `recover` of the only Manager works while on; afterwards that Manager signs a `rotate` with the new key;
  - the recovery signer: signing `add`, `remove`, `change`, `rotate`, `rule_add`, `recovery_on`, `recovery_off` → `NotAuthorized`; signing `recover` while recovery is off (never on, or after `recovery_off`) → `RecoveryNotOn`; signed by a key other than the logged recovery key → `BadSignature`; after a `recovery_on` replacement, the old recovery key's `recover` fails `BadSignature` and the new one's succeeds;
  - `recover` of a non-member → `UnknownMember`; of oneself (a Manager recovering themself) → `NotAuthorized`; with unchanged keys → `KeysUnchanged`;
  - `add` of the nil user → `ReservedId`;
  - a failed entry leaves the state unchanged (compare the whole `LogState` before and after, as the existing tests do);
  - a proptest in the style of the file's existing ones: a random sequence of valid recovery operations interleaved with adds and removes replays, and replaying any prefix then applying the rest gives the same state as a full replay;
  - every existing test in `replay/tests.rs` passes unchanged.
- [ ] **Step 2: Run them and see them fail.**
- [ ] **Step 3: Implement** with new `Effect` variants (`RecoveryOn(PublicKeys)`, `RecoveryOff`, `Recover(Uuid, PublicKeys)`), keeping `validate` side-effect free and `apply` infallible.
- [ ] **Step 4: Run the per-task gate.**
- [ ] **Step 5: Commit** — `feat(vault-log): replay rules for admin recovery`.

---

### Task 6: Spec change log for R1

**Files:**
- Modify: `docs/superpowers/specs/2026-11-11-halo-server-recovery-audit-design.md` — add `## 13. Changes made while planning and building R1–R4` with a "Plan R1 (keys and log):" list recording every place the implementation differs from or settles the spec, at least:
  - the seed's sealing ids are the holder id only, with the public-key check in the client (Task 2);
  - statements live in `vault-log`;
  - `follow_successors`' contract;
  - the new `LogError` variants;
  - the nil-user `add` refusal.
  Write it in the spec's plain style (short bold lead, one sentence).

- [ ] **Step 1: Write the section.**
- [ ] **Step 2: Commit** — `docs: slice 5 spec change log for R1`.
