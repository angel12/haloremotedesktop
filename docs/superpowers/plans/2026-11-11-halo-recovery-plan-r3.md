# Halo Server Recovery and Audit — Plan R3: client (`sync-http`, `ffi`)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the client half of slice 5 for the app to call: Recovery admin flows (set up, break-glass, holders, replace, approve and deny with the escrow re-grants), the lost-keys request, Set New Passphrase and New Recovery Key, escrow at vault creation, auto-on and rotation, recovery on/off, the Managers' re-add prompt, pin moves on `recover` and `key_reset`, Members ▸ History and Account Activity — with end-to-end and lying-server tests.

**Architecture:**
- **`sync-http`:** one `ApiClient` method per new endpoint (Plan R2 §7.3), the new `StreamEvent`s dispatched through new `SyncObserver` methods with default no-op bodies.
- **`ffi`:** a new module `server_recovery.rs` (holder and requester flows, the background holder pass) and `server_history.rs` (History, Account Activity); smaller changes in `server_account.rs` (methods, listener, status), `server_trust.rs` (recovery-signer and pin handling in `verify`, recovery pin), `server_members.rs` (recovery switch, pending recovers), `server_rotation.rs` (escrow in the commit), vault creation (escrow + `recovery_on`). The holder pass copies `server_grants.rs`'s debounced pass design.
- **Trust rules (spec §3.3, §4.3, §8.1):** every signature or seal the device makes is preceded by its checks; a failed check is reported, never signed.

**Tech Stack:** Rust 1.94; UniFFI as used today; no new dependencies.

**Spec:** `docs/superpowers/specs/2026-11-11-halo-server-recovery-audit-design.md` §3, §4.3–4.5, §5, §8.1, §9, §10 (client rows).

**Builds on:** Plan R1 (crypto and log types) and Plan R2 (the server; every test here runs against the in-process `halo_server::testing::TestServer`).

**How this plan is written:** task-level. Implementers read the named files first; reviewers check against this plan and the spec.

## Global Constraints

- Everything in Plan R1's Global Constraints applies.
- **New code goes in new modules** (`server_recovery.rs`, `server_history.rs`, and their `*_tests.rs`); `server_account.rs` (≈2,500 lines) only gains thin exported wrappers and wiring.
- **Listener changes are breaking for Swift:** every new `ServerAccountListener` method must also be implemented by the test `Recorder` (`server_testing.rs`); the app's `ServerBridge` is updated in Plan R4. Record every new or changed Swift declaration in `docs/superpowers/plans/2026-11-11-halo-ffi-recovery-swift-api.txt` (Task 8), generated as the header of `2026-11-10-halo-ffi-ldap-swift-api.txt` describes.
- **Error mapping:** every new server `ErrorCode` gets an explicit arm in `from_client` (`server_account.rs`); new `ErrorKind`s get doc comments.
- **Tests** reuse `server_testing.rs` (`Harness`, `Device`, `Recorder`, `eventually`), `server_members_tests.rs` (`trio()`), and the lying technique of `server_lying_tests.rs` (SQL edits through `tamper`). The server's test seed for recovery is `RecoverySeed::from_bytes(&[0x5a; 32])` (R2 Task 10) — but the in-process `TestServer` starts without a recovery key: tests set one up through the client's own Set Up Recovery unless stated otherwise.
- **Blocking calls:** exported methods that do network or crypto work are documented "Slow." like the existing ones; background passes run on their own named thread like `server_grants.rs`.

---

### Task 1: `sync-http` endpoints and stream events

**Files:** `crates/sync-http/src/api.rs`, `crates/sync-http/src/driver.rs`, `crates/sync-http/tests/recovery.rs` (new), `crates/sync-http/tests/common/mod.rs` (helpers only).

**Interfaces (produce)** — on `ApiClient`, each `async fn x(&self, access: &str, …) -> Result<_, ClientError>` with R2's wire types:
`recovery_key`, `put_recovery_key`, `post_successor`, `recovery_holders`, `share_recovery_seed(user, &ShareSeed)`, `my_recovery_seed`, `recovery_challenge`, `answer_recovery_challenge`, `create_recovery_request`, `my_recovery_request`, `cancel_recovery_request`, `recovery_requests`, `approve_recovery_request(id, &ApproveRequest)`, `deny_recovery_request(id)`, `recovery_pending`, `recovery_material(vault, user)`, `post_recovery_recover(vault, &RecoverRequest)`, `manager_pending_recovers(vault)`, `put_escrow(vault, &PutEscrow)`, `key_reset_of(user)`, `update_recovery_wrap(&RecoveryKeyUpdate)`, `activity(before: Option<u64>)`.
On `SyncObserver` (default no-op bodies): `recovery_requests(count: u32)`, `recovery_holders(count: u32)`, `pending_recovers(vault: Uuid)`, `recovery_request(state: RequestState)`; the driver's `StreamEvent` match dispatches them.

- [ ] **Step 1: Write the failing tests** (`tests/recovery.rs`, against `TestServer`): each method's happy path and one refusal mapped to the right `ClientError::Api` code (e.g. `recovery_key` before setup → `RecoveryNotSetUp`; `create_recovery_request` twice → `RequestPending`); a stream test where approving a request delivers `recovery_request(Approved)` to the requester's observer and `recovery_requests` to a holder's observer.
- [ ] **Step 2–4:** fail, implement, gate.
- [ ] **Step 5: Commit** — `feat(sync-http): recovery and activity endpoints`.

---

### Task 2: FFI plumbing — errors, account state, listener

**Files:** `crates/ffi/src/error.rs`, `crates/ffi/src/server_account.rs` (`from_client` arms; `ServerAccountInfo` / status fields; `Observer` forwarding the four new observer calls; listener trait), `crates/ffi/src/server_testing.rs` (`Recorder`), tests in `crates/ffi/src/server_recovery_tests.rs` (new; register the module in `lib.rs` under `#[cfg(test)]`).

**Interfaces (produce):**
- `ErrorKind` adds `RecoveryNotSetUp`, `NotRecoveryAdmin`, `RecoveryRequestPending`, `KeysReset`, `RecoveryKeyChanged`, `EscrowMismatch`, `BreakGlassMismatch`. `from_client` maps `RecoveryNotSetUp`, `NotRecoveryAdmin`, `RequestPending`, `KeysReset` to them; `RecoveryExists`, `StatementInvalid`, `EscrowRequired`, `EscrowInvalid`, `NoRequest`, `NoPendingRecover`, `RequestExpired` (or its R2 mapping) to `Invalid`/`Unexpected` with sensible retryable flags (escrow ones retryable).
- `ServerAccountInfo` (or the existing account record) gains `recovery_admin: bool`, `keys_reset: bool`, `recovery_request: Option<RecoveryRequestState>` (a `uniffi::Enum` mirroring `RequestState`), refreshed from sign-in and refresh responses.
- `ServerAccountListener` adds: `recovery_requests_changed(count: u32)`, `recovery_holders_changed(count: u32)`, `pending_recovers_changed(entry_id: String)`, `recovery_request_changed(state: RecoveryRequestState)`, `recovery_turned_on(entry_id: String)`, `recovery_key_changed(entry_id: String, fingerprint: String)`, `recovery_progress(done: u32, total: u32)`. (`entry_id` is the registry entry id the other listener methods use for a vault.)
- [ ] **Step 1: Write the failing tests:** sign-in of a flagged user shows `recovery_admin`; after an admin Reset keys (through the harness's admin access) a sign-in shows `keys_reset` and `ErrorKind::KeysReset` on `setup_key_pair`; the `Recorder` receives `recovery_request_changed` after a request is approved (drive the server side directly).
- [ ] **Step 2–4:** fail, implement, gate.
- [ ] **Step 5: Commit** — `feat(ffi): recovery errors, account state and listener`.

---

### Task 3: Recovery admin — set up, break-glass, holders, replace

**Files:** `crates/ffi/src/server_recovery.rs` (new), `crates/ffi/src/server_trust.rs` (recovery pin in `PinStore`: `recovery_pin() -> Option<PublicKeys>`, `pin_recovery(keys)`, `move_recovery_pin(keys)`), `crates/ffi/src/server_account.rs` (exported wrappers), tests in `server_recovery_tests.rs`.

**Interfaces (produce)** — exported on `ServerAccount` (all "Slow."):
```rust
pub fn recovery_status(&self) -> Result<RecoveryStatus, HaloError>;
// RecoveryStatus { set_up: bool, fingerprint: Option<String> /* 6×5 digits */, qr: Option<String>, role: RecoveryRole /* none | waiting | holder | break_glass */, waiting_holders: u32, open_requests: u32 }
pub fn set_up_recovery(&self) -> Result<String, HaloError>;            // returns the break-glass code; nothing uploaded yet
pub fn confirm_break_glass_code(&self, typed: String) -> Result<(), HaloError>; // must equal the code from set_up; then PUT /recovery/key
pub fn use_break_glass_code(&self, code: String) -> Result<(), HaloError>;      // challenge-answer; BreakGlassMismatch if the derived keys aren't the server's
pub fn make_me_a_holder(&self) -> Result<(), HaloError>;               // break-glass session + flagged → shares the seed to self
pub fn waiting_holders(&self) -> Result<Vec<HolderInfo>, HaloError>;   // HolderInfo { user_id, username, fingerprint, trust: KeyTrust }
pub fn share_recovery_key(&self, user_id: String) -> Result<(), HaloError>;
pub fn replace_recovery_key(&self) -> Result<String, HaloError>;       // new code; confirm with confirm_break_glass_code
```
**Behaviour:**
- The seed is held in memory only (`Zeroizing`), in the account's `Inner`, cleared by `lock_key_pair` and sign-out. A holder's seed is fetched with `GET /recovery/seed` and opened with `open_recovery_seed`; **before use** its `key_pair().public()` must equal the server's current recovery key (from `GET /recovery/key`), else refuse with `RecoveryKeyChanged`.
- Set up: generate a `RecoverySeed`, keep it pending; `confirm_break_glass_code` compares with `RecoverySeed::parse_break_glass_code` (forgiving) and then `PUT /recovery/key` with the seed sealed to the caller. On `RecoveryExists` fetch the existing key and report `Invalid` ("Another Recovery admin finished first").
- Pin the recovery key on first sight (`GET /recovery/key` anywhere in this module, and in Task 5's verify). When the server's key differs from the pin: accept and move the pin if `follow_successors(pin, chain)` reaches the server's key; otherwise don't move it and fire `recovery_key_changed` for each affected vault (Task 5).
- Share: pin-check the user (`PinStore::observe_all`, refuse on `Changed`), seal the seed with `seal_recovery_seed`, `PUT /recovery/holders/{user}`.
- Replace: needs the current seed (holder or break-glass); new seed, `SuccessorStatement { old, new, time }` signed by the old seed's key pair, sealed seeds for every confirmed holder (pin-checked; a holder whose pin changed is skipped and reported) and self; posted after `confirm_break_glass_code` of the new code. The pin moves to the new key.
- Break-glass: `POST /recovery/challenge`, sign `b"halo recovery proof v1" ‖ nonce ‖ device_id` with the code's key pair, answer; role `break_glass` until lock.
- [ ] **Step 1: Write the failing tests:** set up as a flagged user (harness admin flags `ada`), wrong confirmation refused, status shows holder and fingerprint; second user flagged, shows in `waiting_holders`, shared, then `recovery_status().role == holder` for them; break-glass with the right code works for an unflagged third user and a wrong code gives `BreakGlassMismatch`; replace: the other holder's next status still `holder` and both devices' pins moved; a device whose pin is A seeing key C with no successor chain does not move its pin.
- [ ] **Step 2–4:** fail, implement, gate.
- [ ] **Step 5: Commit** — `feat(ffi): recovery admin set-up, break-glass, holders and replacement`.

---

### Task 4: Lost keys — request, approval, re-grants by holders

**Files:** `crates/ffi/src/server_recovery.rs`, `crates/ffi/src/server_account.rs` (wrappers; `setup_key_pair` refuses while a request is open), possibly `crates/core-store` (a helper to read a credential's CK from a credential record's envelope with a VK and CAK, without a local vault — reuse the existing slice 1 framing code; add it as a pure function next to it if none exists), tests.

**Interfaces (produce):**
```rust
pub fn request_recovery(&self, passphrase: String) -> Result<KeyPairSetup, HaloError>;  // new key pair; returns the new Recovery Key code like setup_key_pair; keys stay pending until approval
pub fn recovery_request_status(&self) -> Result<Option<RecoveryRequestInfo>, HaloError>; // { state, created_at, expires_at, vaults: Vec<RequestVaultInfo { entry_id: Option<String>, vault_id, state }> }
pub fn cancel_recovery_request(&self) -> Result<(), HaloError>;
pub fn recovery_requests(&self) -> Result<Vec<RecoveryRequestView>, HaloError>; // holder: { id, username, created_at, device_name, ip, fingerprint, recoverable_vaults, manager_vaults }
pub fn approve_recovery_request(&self, id: String) -> Result<(), HaloError>;   // signs key_reset, then re-grants recoverable vaults (progress via recovery_progress)
pub fn deny_recovery_request(&self, id: String) -> Result<(), HaloError>;
```
**Behaviour:**
- `request_recovery`: generate a key pair with `create_user_keys(passphrase, kdf)`, post it; keep the private bytes in the account (as `setup_key_pair` does with its handoff) but **don't** adopt them as the account's keys until the server reports approval (`recovery_request_changed(Approved)` or a status poll): then fetch `GET /me/keypair`, check its publics equal the pending ones, adopt them, save to the Keychain through the existing handoff path, and re-attach vaults as their grants appear (existing attach flow).
- `approve_recovery_request`: needs the seed (holder or break-glass). Build `KeyResetStatement { request_id, user_id, old: <the user's current publics from GET /users/{id}/… or the request's old_public fields>, new, time }`, sign with the seed's key pair, `POST …/approve`. Then run the holder pass once (below) and return when it finishes.
- **Holder pass** (`server_recovery::holder_pass`, debounced on its own thread like `server_grants.rs`; triggers: `recovery_requests` event, unlock, after approve): for each `GET /recovery/pending` item: fetch material; `replay` the log; require `state.recovery == Some(seed public)` (else skip and report); open the escrow (`open_escrow_vault_key` / `open_escrow_cak`) and check `commit_vault_key` / `commit_cak` against the state (else report `EscrowMismatch`, skip); verify the material's `key_reset` with the seed's Ed25519 key and that its `new` keys equal the material's new publics; seal VK, and CAK (scope All, non-derived CAK) or each selected CK (unwrapped from the served credential records with the VK and CAK); sign `Recover { user, keys }` as `RECOVERY_SIGNER` via `state.next_entry(RECOVERY_SIGNER, now, body)` and the seed's key pair; `POST /recovery/vaults/{v}/recover`. `log_conflict` refetches and retries (max 4, as fulfilment does). Progress through `recovery_progress`.
- [ ] **Step 1: Write the failing tests** (`server_recovery_tests.rs`): `ada` holder (Task 3 setup), `bob` owns a vault alone with recovery on (Task 5's create path — if Task 5 isn't done, turn it on through a direct `recovery_on` append helper in the test) and is a Selected member of `ada`'s vault; `bob` on a fresh device requests recovery; `ada` sees the request with counts, approves; `bob`'s own vault comes back on the new device (attach, open, read a credential), and the Selected credentials of the shared vault decrypt; `bob`'s old device is signed out; a request can be cancelled; deny reaches `bob` as `Denied`.
- [ ] **Step 2–4:** fail, implement, gate.
- [ ] **Step 5: Commit** — `feat(ffi): recovery requests and holder re-grants`.

---

### Task 5: Vault side — escrow at creation, auto-on, switch, rotation, recovery-signed entries

**Files:** `crates/ffi/src/server_trust.rs` (`new_server_vault` adds `recovery_on` + escrow when a recovery key is pinned/known; `verify` handles `RECOVERY_SIGNER` signers — never pin-checked — and a `recovery_on` naming a key ≠ the recovery pin: members accept it and update the pin display; Managers' write paths check it), `crates/ffi/src/server_members.rs` (`recovery()`, `set_recovery(on)`; auto-on at Manager open; successor move), `crates/ffi/src/server_rotation.rs` (`Plan.escrow`, filled in `plan` from the new VK/CAK when `state.recovery` is `Some`, sealed to the logged recovery key; sent in `CommitRotationRequest.escrow`), `crates/ffi/src/server_account.rs` (`create_vault` path), tests `crates/ffi/src/server_recovery_vault_tests.rs` (new).

**Interfaces (produce)** on `VaultMembers`:
```rust
pub fn recovery(&self) -> Result<VaultRecovery, HaloError>; // { state: on | off | not_set, fingerprint: Option<String> }
pub fn set_recovery(&self, on: bool) -> Result<(), HaloError>;   // Manager only (NotAllowed otherwise); off → server sets rotation_due, rotation follows as usual
pub fn trust_new_recovery_key(&self, fingerprint: String) -> Result<(), HaloError>;   // Manager confirms the key whose fingerprint they compared; refused unless the server's key still has that fingerprint
```
**Behaviour:**
- **Creation:** if the server has a recovery key (`GET /recovery/key`; pin it or check it against the pin), append `recovery_on { keys }` with escrow (`seal_escrow_vault_key`, `seal_escrow_cak` at `key_id` 1, `cak_key_id` 2) right after `POST /vaults`, in the same call; a failure there leaves the vault created without recovery (the auto-on rule retries at next open).
- **Auto-on** (spec §4.5): when a Manager's device opens (refreshes) a vault whose replayed state has `recovery_ever_set == false` and the server has a recovery key that equals the pin (or follows it), append `recovery_on` with escrow at the current keys and fire `recovery_turned_on(entry)` once (remember per vault in the core's meta that the notice fired). Never for a vault with `recovery_ever_set == true`.
- **Successor move:** when the vault's logged key ≠ the server's current key and the device's pin follows to the current key, a Manager's open appends `recovery_on { new keys }` with fresh escrow (`PUT /vaults/{v}/escrow`). When it doesn't follow, fire `recovery_key_changed(entry, fingerprint)` and do nothing until `trust_new_recovery_key`.
- **Rotation:** escrow added whenever `state.recovery.is_some()`.
- `set_recovery(false)` appends `recovery_off`; `set_recovery(true)` appends `recovery_on` with escrow (refused with `RecoveryNotSetUp` when the server has no key).
- [ ] **Step 1: Write the failing tests:** with a recovery key set up first, a new vault's log is `genesis, recovery_on` and the server's escrow opens to the VK with the seed; a vault created before setup is turned on at its Manager's next open and `recovery_turned_on` fires once; after `set_recovery(false)` it is never auto-on again and a rotation follows; a rotation in an `on` vault sends escrow at the new key id (open it with the seed and compare with the new VK commitment); a successor key moves the vault to the new key at open; a key without successor fires `recovery_key_changed` and `trust_new_recovery_key` resolves it; a Viewer's `set_recovery` → `NotAllowed`.
- [ ] **Step 2–4:** fail, implement, gate.
- [ ] **Step 5: Commit** — `feat(ffi): vault recovery switch, escrow and auto-on`.

---

### Task 6: Managers' re-add, pin moves, History and Account Activity

**Files:** `crates/ffi/src/server_members.rs` (pending recovers), `crates/ffi/src/server_trust.rs` (pin moves), `crates/ffi/src/server_history.rs` (new), `crates/ffi/src/server_account.rs` (wrappers; `set_new_passphrase`, `new_recovery_key`, `account_activity`), tests `crates/ffi/src/server_history_tests.rs` (new) and additions to `server_recovery_tests.rs`.

**Interfaces (produce):**
```rust
// VaultMembers
pub fn pending_recovers(&self) -> Result<Vec<PendingRecoverInfo>, HaloError>; // { user_id, username, fingerprint, approved_at, approved_by: Option<String> }
pub fn readd(&self, user_id: String) -> Result<(), HaloError>;             // Manager: seal to the new keys, sign recover, POST /log
pub fn remove_instead(&self, user_id: String) -> Result<(), HaloError>;   // the existing remove
pub fn history(&self) -> Result<Vec<HistoryItem>, HaloError>;            // newest first: { seq, time, text, kind }
// ServerAccount
pub fn set_new_passphrase(&self, passphrase: String) -> Result<(), HaloError>; // key pair must be unlocked; rewrap, POST /me/keypair/passphrase
pub fn new_recovery_key(&self) -> Result<String, HaloError>;                  // rewrap under a new RecoveryKey, POST /me/keypair/recovery; returns its code
pub fn account_activity(&self, before: Option<u64>) -> Result<ActivityPage, HaloError>; // { items: Vec<ActivityItem { time, text, device_name, ip }>, next: Option<u64> }
```
**Behaviour:**
- `readd`: refresh (verified state); the user must be a member and the pending recover's new keys must equal the server's `user_keys` for them; if the server served a `key_reset` statement and the recovery key is pinned, verify it (a failure → refuse with `KeysMismatch`); seal per the member's current role and scope (`seal_for`); sign `Recover`; post with the grant. The `pending_recovers` event triggers `pending_recovers_changed(entry)` (no automatic re-add, ever).
- **Catch-all arms to revisit (from R1's review):** `keys_in_log` (`crates/ffi/src/server_trust.rs` ~491) must take a `Recover` entry's new keys as that user's current keys (later entries in the log, and pin checks, use them); `log_rotation_due` (`crates/ffi/src/server_rotation.rs` ~522) must treat a `Recover` as making a rotation due (like a `remove`), and a `RecoveryOff` too; add tests for both.
- **Pin moves:** in `verify`, after replay, for each `Recover` entry in the verified log, call a new `PinStore::move_pin(user, new_keys, reason = keys_reset, at = entry.time)` that replaces the pinned keys, clears `verified` and `changed`, and records `keys_reset_at`; `trust_of` maps it to a new `KeyTrust::KeysReset { at }` variant (shown "Keys reset *date*"). Outside vaults, when `observe_all` sees a changed key for a user and the device has a recovery pin, fetch `GET /users/{id}/key-reset`, verify it with the recovery pin and that its `old`/`new` match the pinned/observed keys, and move the pin the same way.
- **History:** from the verified log (no extra network beyond the refresh), plain English with usernames from `member_names` (falling back to a short id): `"ada created the vault"`, `"ada added bob as Editor (3 credentials)"`, `"ada changed bob to Viewer (no credentials)"`, `"ada removed cy"`, `"cy left"`, `"Keys rotated"`, `"ada added the group rule halo-ops"`, `"ada removed a group rule"`, `"ada turned recovery on"`, `"ada turned recovery off"`, `"Admin recovery gave bob new keys"` (signer `RECOVERY_SIGNER`), `"ada gave bob new keys"` (Manager-signed recover). Scope text: `All credentials` / `no credentials` / `n credentials`. `time` is the entry's claimed time.
- **Account Activity:** `GET /me/activity` mapped straight through (`summary` → `text`), `next` = the last seq when `more`.
- [ ] **Step 1: Write the failing tests:** a recovery-off vault where `bob` is an Editor: after approval `ada` (Manager) gets `pending_recovers_changed`, sees `bob` pending, `readd` works, and `bob` opens the vault on the new device; `remove_instead` removes; another member's device moves its pin for `bob` and shows `KeysReset` (not `Changed`); History texts for a log with each kind (exact strings); `set_new_passphrase` then unlock with the new passphrase on a fresh device; `new_recovery_key` then unlock with the new code; activity lists the sign-in and the passphrase change.
- [ ] **Step 2–4:** fail, implement, gate.
- [ ] **Step 5: Commit** — `feat(ffi): re-add prompt, pin moves, history and account activity`.

---

### Task 7: End-to-end and lying-server tests

**Files:** `crates/ffi/src/server_recovery_e2e_tests.rs` (new), `crates/ffi/src/server_recovery_lying_tests.rs` (new).

- [ ] **Step 1: Write the tests** (they should pass if Tasks 1–6 are right; any failure is a bug to fix in this task):
  - **E2E:** a sole-Manager vault recovered through escrow, then the recovered user's own device rotates it (rotation due) and the old key opens nothing new (use the old private bytes to try `open_vault_key` on the new grant/escrow → fails); a recovery-off vault re-added by a second Manager after the prompt; Selected scope recovered with exactly the selected credentials readable; auto-on of an existing vault and Turn off; successor key moved into vaults; approval from a break-glass session by a non-holder.
  - **Lying server:** swapped escrow (`UPDATE vault_escrow SET sealed_vk = <a sealed random key>`) → the holder pass reports `EscrowMismatch` and posts nothing; forged `key_reset` (a statement signed by another key, served by editing `user_keys.key_reset_statement`) → no pin moves and `readd` refuses; a recovery key replaced in `recovery_keys` without a successor → no pin moves, Managers get `recovery_key_changed`, no `recovery_on` is written; a pending recover whose `user_keys` were swapped to other keys after approval → the holder pass refuses (keys ≠ statement) and `readd` refuses; material served for a vault whose log has `recovery_off` → refused.
- [ ] **Step 2–4:** run, fix whatever fails (in the module at fault), gate.
- [ ] **Step 5: Commit** — `test(ffi): recovery end-to-end and lying-server tests`.

---

### Task 8: Swift API record and spec change log

**Files:** `docs/superpowers/plans/2026-11-11-halo-ffi-recovery-swift-api.txt` (new, in the format of `2026-11-10-halo-ffi-ldap-swift-api.txt`: how it was generated, every new or changed declaration from the generated `halo_ffi.swift`, "THE APP DOES NOT COMPILE until…" with the seven new listener methods, the new `ErrorKind` cases and the new `KeyTrust` case, and blocking/thread notes per method); the spec's §13 "Plan R3 (client):" list.

- [ ] **Step 1:** build and generate as the ldap record's header says; write the record; write the change log entries (every decision this plan or the implementation settled).
- [ ] **Step 2: Commit** — `docs: Swift API record and spec change log for R3`.
