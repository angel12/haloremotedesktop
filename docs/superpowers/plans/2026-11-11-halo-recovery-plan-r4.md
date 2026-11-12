# Halo Server Recovery and Audit — Plan R4: app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the SwiftUI screens of slice 5 (spec §8.2): the lost-keys request and waiting screen, Set New Passphrase… and New Recovery Key…, Account Activity, the Recovery admin screens (set up, break-glass, holders, requests with approval, replace), Members ▸ Recovery and History, the Managers' re-add prompt, the "Keys reset" badge and the new notices — with unit tests and a UI test against `test-halo-server`.

**Architecture:** follow the app's existing patterns exactly:
- slow FFI calls use `Task.detached { try account.x() }.value` (copy `account` out first);
- errors are shown through `presentableMessage`;
- listener callbacks go ServerBridge → ServerStore (`Task { @MainActor in … }`) → AppStore handler → VaultStore or ServerStore observable state;
- notices are `SharedVaultNotice` cases rendered by `ServerBanners`;
- every new view and button has an `accessibilityIdentifier`.

New files go under `app/Halo/Server/`; XcodeGen picks them up from the folder globs.

**Tech Stack:** Swift 6.0 (strict concurrency complete), SwiftUI, XcodeGen, the regenerated `HaloCore.xcframework` and `app/Generated/halo_ffi.swift`.

**Spec:** `docs/superpowers/specs/2026-11-11-halo-server-recovery-audit-design.md` §5, §8.2, §10 (App UI tests), §12.

**Builds on:** Plan R3. The FFI surface is recorded in `docs/superpowers/plans/2026-11-11-halo-ffi-recovery-swift-api.txt`; read it first, it lists every new method, listener callback, `ErrorKind` and `KeyTrust` case.

## Global Constraints

- **Rust gate** (Plan R1) stays green: this plan changes no Rust except where a task says so.
- **App gates** (every task):
  1. `scripts/build-xcframework.sh` with `CARGO_TARGET_DIR` unset;
  2. `cd app && xcodegen generate --spec project.yml`;
  3. a macOS build of scheme `Halo`;
  4. an iPhone 17 Pro simulator build;
  5. macOS `HaloTests`.

  Task 7 also runs the iPhone `HaloUITests` with `test-halo-server` running (`cargo run -p halo-server-testserver --bin test-halo-server`, ports 8787/8788). Stop only servers you started. The exact `xcodebuild` lines are in `README.md` (around the "Testing" section); use them verbatim.
- **Strings** are plain English literals (no localisation catalog), in the spec's wording.
- **Swift 6 strict concurrency:** no new warnings.
- **Files:** don't grow `AppStore.swift` (1,358 lines) beyond thin handlers. Put models in their own files (`RecoveryModel.swift`, `LostKeysModel.swift`, `VaultRecoveryModel.swift`, `HistoryModel.swift`, `AccountActivityModel.swift`).
- **Commits:** zsh, the trailer, never push, as Plan R1.
- No subagents; no MCP or connector tools.

---

### Task 1: Bridge, state and wording

**Files:** `app/Halo/Core/ServerStore.swift` (seven new `ServerBridge` callbacks: `recoveryRequestsChanged`, `recoveryHoldersChanged`, `pendingRecoversChanged`, `recoveryRequestChanged`, `recoveryTurnedOn`, `recoveryKeyChanged`, `recoveryProgress`; matching `onX` handlers and wiring; ServerStore observable `recoveryRequestCount`, `waitingHolderCount`, `recoveryRequestState`, `recoveryProgress`), `app/Halo/Core/AppStore.swift` (assign handlers), `app/Halo/Core/VaultStore.swift` (`SharedVaultNotice` cases `.recoveryTurnedOn` (dismissible, with a Turn off action), `.recoveryKeyChanged(fingerprint:)` (Managers; action Trust New Key), `.pendingRecovers(count:)` ("Waiting for you: *n* member(s) with reset keys"), `pendingRecoverCount`), `app/Halo/Server/ServerBanners.swift` (symbols/colours), `app/Halo/Server/MembersModel.swift` (`Badge.keysReset(Date)` → "Keys reset *date*", not a warning; `badge(for: KeyTrust)` arm), `app/Halo/Core/HaloError+Presentation.swift` (messages for the new `ErrorKind`s: `recoveryNotSetUp` "No recovery key is set up on this server yet.", `notRecoveryAdmin` "Only Recovery admins can do that.", `recoveryRequestPending` "You already asked for recovery. Wait for a Recovery admin, or cancel the request.", `keysReset` "An administrator reset your keys. Ask for recovery to set up new ones.", `recoveryKeyChanged` "The server's recovery key changed.", `escrowMismatch` "This vault's recovery copy doesn't match its signed member list.", `breakGlassMismatch` "That code doesn't match this server's recovery key."); tests in `app/HaloTests/ServerStoreTests.swift`, `MembersModelTests.swift`, `SharedVaultStateTests.swift`.

- [ ] **Step 1: Write the failing tests:** each new bridge callback reaches its ServerStore handler on the main actor (the existing bridge test pattern); `badge(for: .keysReset(at:))` is "Keys reset …" and not a warning; the new notices' titles, identifiers and dismissibility; the error messages.
- [ ] **Step 2–4:** fail, implement, app gates.
- [ ] **Step 5: Commit** — `feat(app): recovery listener state, notices and wording`.

---

### Task 2: Lost keys — request and waiting screen

**Files:** `app/Halo/Server/ServerSignInSheet.swift` (new `Step` cases `.lostKeys`, `.lostKeysPassphrase`, `.lostKeysRecoveryKey(String)`, `.waiting`; a button **I lost my passphrase and Recovery Key…** (id `lostKeys`) in `KeyPairUnlockStep`; sign-in with `keysReset` goes straight to `.lostKeys`; an open request at sign-in goes to `.waiting`), new `app/Halo/Server/LostKeysView.swift` (explanation text from spec §5.2 step 2, a username field that must equal the account's username (id `lostKeysUsername`), Continue (id `lostKeysContinue`); then `CreateVaultFlow` for the new passphrase; then `RecoveryKeyConfirmation`; then `RecoveryWaitingView`: "Waiting for a Recovery admin", per-vault rows "Recovered" / "Waiting for a Recovery admin" / "Waiting for a Manager of *vault*" (id `recoveryVault-<vault short id>`), **Cancel Request** (id `cancelRecoveryRequest`, confirmation), and the denied / expired states with **Ask Again**), new `app/Halo/Server/LostKeysModel.swift` (calls `requestRecovery`, `recoveryRequestStatus`, `cancelRecoveryRequest`; refreshes on `recoveryRequestChanged`; on approval runs the existing "keys ready" path so vaults attach and open); the private key arrives once in `RecoveryRequestInfo.private_key` from `recoveryRequestStatus()` after adoption — call it on `recoveryRequestChanged(approved)` AND again on `statusChanged` while the key pair just unlocked, save it to the Keychain through the existing path, then attach each vault whose state is Recovered by its `entryId`, `app/Halo/Core/AppStore.swift` (thin calls); tests `app/HaloTests/LostKeysModelTests.swift` (a fake account protocol as `MembersModelTests` does).

- [ ] **Step 1: Write the failing tests:** the username check (case-insensitive, trimmed); state transitions open → approved → vault rows; denied shows Ask Again; cancel calls the account; the waiting screen is shown when sign-in reports an open request.
- [ ] **Step 2–4:** fail, implement, app gates.
- [ ] **Step 5: Commit** — `feat(app): ask for recovery after losing passphrase and Recovery Key`.

---

### Task 3: Server Account — passphrase, Recovery Key, activity

**Files:** `app/Halo/Server/ServerAccountSheet.swift` (Security section: **Set New Passphrase…** (id `setNewPassphrase`; shown when the key pair is unlocked; Face ID / Touch ID prompt first through the existing biometric helper; then `CreateVaultFlow`-style passphrase entry; calls `setNewPassphrase`), **New Recovery Key…** (id `newRecoveryKey`; calls `newRecoveryKey`, shows `RecoveryKeyConfirmation`); a new Section with **Account Activity** (NavigationLink, id `accountActivity`) and **Recovery** (NavigationLink, id `serverRecovery`, badge with `recoveryRequestCount + waitingHolderCount` when > 0)), new `app/Halo/Server/AccountActivityView.swift` + `AccountActivityModel.swift` (list: text, device name, IP, relative time; "Load More" when `next` exists; empty state "No recent activity"); tests `app/HaloTests/AccountActivityModelTests.swift`.

- [ ] **Step 1: Write the failing tests:** paging appends and stops when `next` is nil; errors surface through `presentableMessage`.
- [ ] **Step 2–4:** fail, implement, app gates.
- [ ] **Step 5: Commit** — `feat(app): new passphrase, new Recovery Key and account activity`.

---

### Task 4: Recovery admin screens

**Files:** new `app/Halo/Server/RecoveryView.swift` + `RecoveryModel.swift` (+ `HaloTests/RecoveryModelTests.swift`).

**Screen** (a Form, pushed from Server Account ▸ Recovery):
- **Status:** "Not set up" or the fingerprint (6×5 digits, and the QR via `FingerprintQR`), with the role (Holder, Waiting for a holder, Break-glass session).
- **Set Up Recovery** (id `setUpRecovery`; Recovery admins while not set up): shows the break-glass code with "Print it or write it down. It's the only copy outside Halo." (Copy and ShareLink as `RecoveryKeyConfirmation` does), then asks for it to be typed back in full (id `breakGlassConfirm`).
- **Holders to Confirm:** a row per waiting holder with fingerprint and trust badge, and **Share** (id `shareRecovery-<username>`).
- **Requests:** a row per request (username, when, device, IP) → a sheet with the new fingerprint, "Check with *name* in person or by phone and compare this fingerprint with the one on their screen.", "*n* recoverable, *m* need a Manager", **Approve** (id `approveRecovery`; progress from `recoveryProgress`) and **Deny** (id `denyRecovery`, confirmation).
- **Replace Recovery Key…** (id `replaceRecoveryKey`; confirmation, then the same code display and confirmation as setup).
- **Use Break-Glass Code…** (id `useBreakGlass`; offered to everyone): a text field, then the screen acts as a holder until lock; **Make Me a Holder** when the account is flagged and waiting.

- [ ] **Step 1: Write the failing tests** (`RecoveryModelTests`, with a fake account): sections shown per role; setup refuses a mistyped confirmation; approve updates progress and removes the request; deny; break-glass mismatch error text; badge count.
- [ ] **Step 2–4:** fail, implement, app gates.
- [ ] **Step 5: Commit** — `feat(app): recovery admin screens`.

---

### Task 5: Members — Recovery, History, re-add

**Files:** `app/Halo/Server/MembersSheet.swift` (sections: **Recovery** (all members: "Recoverable by admins" / "Not recoverable", fingerprint; Managers get a Toggle (id `vaultRecoveryToggle`) whose turn-off confirmation says "Admins won't be able to recover this vault. Keys will rotate."; "The server's recovery key changed" row with **Trust New Key** (id `trustRecoveryKey`) for Managers, which passes the fingerprint shown to `trustNewRecoveryKey(fingerprint:)`); **Waiting for you** (Managers, when `pendingRecovers` is non-empty): rows "*bob* (keys reset)" with **Re-add** (id `readd-<username>`), **Not now**, **Remove Instead** (confirmation); a **History** NavigationLink (id `vaultHistory`)), new `app/Halo/Server/VaultRecoveryModel.swift` and `HistoryView.swift` + `HistoryModel.swift` (list of `HistoryItem.text` with dates, newest first), the `.recoveryTurnedOn` notice's Turn off action calling `setRecovery(false)` after the same confirmation; tests `HaloTests/VaultRecoveryModelTests.swift`, `HistoryModelTests.swift` (a `FakeMembers` extension).

- [ ] **Step 1: Write the failing tests:** the toggle is shown only to Managers; turning off asks first and calls `setRecovery(false)`; `readd` removes the row and refreshes members; the re-add prompt appears when `pendingRecoversChanged` fires for the vault; History lists items in order.
- [ ] **Step 2–4:** fail, implement, app gates.
- [ ] **Step 5: Commit** — `feat(app): vault recovery, history and re-add prompt in Members`.

---

### Task 6: Swift API notes and spec change log for R4

**Files:** append an "App changes made (R4)" note to `docs/superpowers/plans/2026-11-11-halo-ffi-recovery-swift-api.txt`; the spec's §13 "Plan R4 (app):" list (decisions settled while building: entry points, identifiers worth knowing, anything that differs from §8.2).

- [ ] **Step 1:** write both.
- [ ] **Step 2: Commit** — `docs: slice 5 app notes and spec change log for R4`.

---

### Task 7: UI test — recovery end to end

**Files:** new `app/HaloUITests/RecoveryFlowTests.swift` (`#if os(iOS)`, skipped unless `TestServer.haloServerIsRunning`, like `SharedVaultFlowTests`); helpers in `UITestSupport.swift` only if shared.

**Test** (one XCUITest, devices one after another as in `ServerFlowTests`):
1. **bea** on a fresh data folder: sign in, unlock with `halo-test-passphrase`, create a server vault "Bea Vault" (recovery turns on because `test-halo-server` has a recovery key), add a computer "bea-box"; Members ▸ Recovery shows "Recoverable by admins"; terminate.
2. **bea** on another fresh folder: sign in; at the passphrase step choose **I lost my passphrase and Recovery Key…**; type `bea`; set the passphrase "bea new passphrase"; confirm the new Recovery Key; the waiting screen shows "Waiting for a Recovery admin"; terminate.
3. **cy** on a fresh folder: sign in, unlock with `halo-test-passphrase`; Settings ▸ `serverAccount-127.0.0.1` ▸ Recovery shows one request from bea; open it, **Approve**; wait until the request disappears; terminate.
4. **bea** relaunched on folder 2 (`reset: false`; test builds have no Keychain, so sign in again and unlock with "bea new passphrase"): "Bea Vault" is listed and opens, showing "bea-box"; Members ▸ History contains "Admin recovery gave bea new keys"; Settings ▸ Server Account ▸ Account Activity lists "Recovery approved" and "Signed in".

Because `test-halo-server` keeps state between runs, use a vault name with a UUID suffix and tolerate an earlier run's leftover requests (cancel or approve only bea's latest). Note in the test's header that it needs a freshly started `test-halo-server`.

- [ ] **Step 1:** write the test.
- [ ] **Step 2:** start `test-halo-server` (record that you started it), run the iPhone `HaloUITests` (all of them, as the gate says), fix anything this test exposes in the module at fault (Swift here; if a Rust bug, fix it in Rust with a test and rerun the Rust gate), stop the server you started.
- [ ] **Step 3: Commit** — `test(app): recovery flow UI test`.
