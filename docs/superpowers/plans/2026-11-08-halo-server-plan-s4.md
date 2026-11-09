# Halo Server Core — Plan S4: the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Halo's SwiftUI app on a Halo server, on the Rust from Plans S1–S3:
- server accounts in `AppStore`, their Keychain items (refresh token, private key) and resume at launch;
- the Server… sign-in sheet, `halo://server` and invite links, and the key pair setup and unlock screens;
- server vault sections with their kind and status, Sign In Again, and vaults gone from the server;
- the Server Account sheet (password, Halo passphrase, device name, sign out, remove local copies);
- Move to Server, the "This vault moved" prompt on other devices, and Delete iCloud Copy;
- UI tests against `test-halo-server`, the manual checklist, and the spec's change log for the whole slice.

**Architecture:**
- **`ServerStore`** (one per account) wraps S3's `ServerAccount`.
- **`ServerBridge`** implements `ServerAccountListener`:
  - it saves rotated refresh tokens inline with delete + add, so saving never prompts;
  - it hops every other callback to the main actor;
  - blocking FFI calls run in `Task.detached`.
- **Server vaults** are `VaultStore`s with no per-vault Keychain item. They open from their grant with the account's private key.
- **Unlocking:** the one "Unlock Halo" prompt reads vault keys, refresh tokens and private keys together.
- **Locking:** Halo calls the new `ServerAccount.lockKeyPair()` for every account, so a lock really forgets the key pair.
- **Move to Server** waits for the CloudKit driver to send the `moved_to` change, then finishes in Rust. It runs one finish at a time per vault. At launch, and after the server repairs a move, Halo reconciles registry kinds with its stores.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, Security, LocalAuthentication, XCTest and XCUITest; XcodeGen; the XCFramework built from S3's result (UniFFI 0.32). Task 1 makes one small change to `crates/ffi`.

**Spec:** `docs/superpowers/specs/2026-11-08-halo-server-core-design.md`: §5, and the App and Manual rows of §7. Task 7 adds the manual checklist and the change log (§9, §10). The Swift contract is `docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt`, from S3 Task 9; Task 1 regenerates it.

**Builds on:** the result of Plans S1, S2 and S3, applied in that order.

**Provenance:** every diff in this plan was written and run before the plan, in a throwaway checkout of S3's result, one task per commit, with the gate passing after each.
- macOS unit test totals (`HaloTests`) after each task: 269, 277, 281, 282, 286, 286 and 286. There were 258 before, and 4 tests skip throughout because their test servers aren't running. Task 1 also passed the Rust gate, with 1331 workspace tests.
- **iPhone UI suite on the final tree, with `test-halo-server` running:** 25 run, 18 passed, 7 skipped (other test servers not running), 0 failed.
- An independent review found:
  - **one critical issue:** two Move to Server finishes could run at once, restarting iCloud sync on a server-mode vault;
  - **seven important ones:**
    - a repaired move wasn't picked up at launch;
    - the passphrase period was skipped on every relaunch;
    - removing a server vault could drop unsent edits;
    - a cancelled Face ID prompt led to a misleading "Sign in again";
    - "Vault from *host*…" dead-ended without a key pair;
    - the refresh token couldn't be saved while an iPhone was locked;
    - Delete iCloud Copy could strand devices that hadn't seen the move;
  - **eight minor ones.**

  All were fixed inside their tasks. Only the `.noKeyPair` fall-through lacks a unit test, because it lives in a view.
- **Not run:** the Mac UI tests, the real Keychain, a real iCloud move, and Delete iCloud Copy against CloudKit. All of them are on the spec's manual checklist.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. Use no API newer than the iOS 26 / macOS 26 SDKs and no deprecated Keychain keys: deprecation warnings fail the gate. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **XCFramework:** build it from the repository root, with `CARGO_TARGET_DIR` unset, by running `scripts/build-xcframework.sh`:
  - once from S3's result, before Task 1;
  - again inside Task 1, after its `crates/ffi` change.

  `app/Generated` is not committed. No other task changes `crates/`.
- **Rust gate (Task 1 only):**
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check`
- **App gate** (every task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Neither build may print `warning:` or `error:` lines from `app/Halo/`. SwiftTerm's "missing creator for mutated node" warning comes from Xcode and doesn't count.
- **UI tests** (Tasks 1–6): run the iPhone suite after any task that changes the sidebar, Welcome, the lock screen or sign-in. Start `test-halo-server` first with `cargo run -p halo-server-testserver` in the background, and stop it afterwards.

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

  Tests that need the other `test-*` servers skip without them. The vault, library, sync and server flows must pass. Never run two `xcodebuild test` runs on one simulator at once.
- **Test data:** DEBUG builds keep `-HaloTestDataName`, `-HaloResetData` and `-HaloNoKeychain` (`NullKeyStore`). Unit tests use `EphemeralKeyStore` and fresh temp roots; they never touch the real Keychain. Every sign-in to `test-halo-server` needs a fresh code from its code port, which can wait up to 30 s.
- **Keychain:** all items are data-protection items, `ThisDeviceOnly`, behind `.userPresence`.
  - `server-refresh.<account>` is `AfterFirstUnlock`, so a rotation can be saved while an iPhone is locked.
  - `server-key.<account>` and `vault-key.<id>` are `WhenUnlocked`.
  - A rotated token is saved with delete + add, never `SecItemUpdate`.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

Task 7 records these in the spec's §10 under "Plan S4":
- **`ServerAccount.lockKeyPair()` is new in `crates/ffi`** (Task 1), because S3 is final. Locking Halo forgets every account's key pair, so Sign In Again on the lock screen doesn't reopen vaults by itself.
- **Server vaults have no `vault-key.<id>` item.** One prompt reads the refresh tokens and private keys. A server vault opens at Face ID only when its account's key was read in that prompt (Task 1).
- **Passphrase every N days** is tracked per account. The last known period is kept, so a relaunch still enforces it. When the period is due, the prompt skips the account's key item (Task 1).
- **The Halo passphrase unlock needs the server,** because the wrapped key pair is fetched. Offline, only Face ID opens a server vault. An account the prompt didn't reconnect first asks for Face ID / Touch ID (Tasks 1, 2).
- **Entry points:** Welcome gains "Sign in to a server". Add Vault gains Server… and "Vault from *host*…" for signed-in servers. The picker lists vaults newest first by short id and date, because names stay encrypted until pulled (Tasks 2, 3).
- **Links:** `halo://server` opens the app. Invite links (`https://…/invite/<token>`) are recognised when pasted ("Use Invite Link"), because https links can't open the app without universal links. A link is ignored while a sign-in sheet is past its first step (Task 2).
- **A plain `http://` address is allowed for private ranges,** including 100.64.0.0/10 (Tailscale), matching S3, and shows a warning (Task 2).
- **A vault gone from the server isn't removed automatically.** Its notice offers "Export or Remove…". Removing a server vault with unsent or unknown pending edits asks first (Tasks 3, 4).
- **Server Account** is in the vault's header menu and in Settings ▸ Servers. Its device name field starts with this device's name, because the FFI doesn't return the name the server has (Task 4).
- **Move to Server:**
  - progress is a spinner, then "Uploaded *n* items";
  - the finish waits until iCloud has the change, then runs once per vault, at launch and after sign-in as well;
  - Join iCloud Vault… is hidden while any vault still has an iCloud copy;
  - the Delete iCloud Copy sheet says to open Halo on the other devices first (Task 5).
- **UI tests:** a second launch with a fresh data folder on the same simulator stands in for the second device, one device after the other (Task 6).

---


### Task 1: feat(app): add server accounts, their Keychain items and launch resume

**Files:**
- Modify: `app/Halo/Core/AppStore.swift`
- Create: `app/Halo/Core/ServerStore.swift`
- Modify: `app/Halo/Core/VaultKeyStore.swift`
- Modify: `app/Halo/Core/VaultStore.swift`
- Create: `app/HaloTests/ServerStoreTests.swift`
- Modify: `app/HaloTests/TestSupport.swift`
- Modify: `crates/ffi/src/server_account.rs`
- Modify: `docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt`

**Interfaces:**
- Consumes (S3 FFI): `VaultRegistry.serverAccounts()`, `.signInToServer(request: ServerSignIn) -> ServerSignedIn`; `ServerAccount.info() -> ServerAccountInfo`, `.status()`, `.vaultStatus(entryId:)`, `.setListener(listener:)`, `.resume(refreshToken:privateKey:)`, `.setupKeyPair(passphrase:) -> KeyPairSetup`, `.unlockKeyPair(passphrase:)`, `.unlockKeyPairWithRecovery(code:) -> KeyHandoff`, `.listVaults() -> [ServerVaultInfo]`, `.createVault(name:)`, `.attachVault(vaultId:) -> VaultEntry`, `.unlockVault(entryId:) -> KeyHandoff`; protocol `ServerAccountListener`; `VaultKind.server(url:accountId:)`; `ErrorKind.signedOut`, `.keyPairExists`. Produces: `VaultKeyAccount.refreshToken(_ accountId:) -> "server-refresh.<id>"`, `VaultKeyAccount.serverKey(_:) -> "server-key.<id>"`; `VaultKeyStore.contains(account:) -> Bool` (KeychainVault: attributes-only query; EphemeralKeyStore; default false for NullKeyStore and test doubles); `final class ServerBridge: ServerAccountListener` (`init(keyStore:onStatus:onVaultStatus:onVaultGone:)`, saves rotated tokens inline with delete + add, hops the rest); `@MainActor @Observable final class ServerStore: Identifiable` (`id`, `info`, `status`, `vaultStatuses`, `resumed`, `needsSignIn`, `account`, `host`, `url`, `username`, `keyPairUnlocked`, `refreshTokenAccount`, `privateKeyAccount`, `status(ofVault:) -> ServerStatus?`, `refresh()`, `refreshVault(_:)`, `resume(refreshToken:privateKey:) async`, `signedIn()`, `savePrivateKey(_:) -> Bool`, `deleteKeychainItems()`, `markSignedOut()`, callbacks `onStatusChange`, `onVaultGone`, `onVaultStatusChange`); `extension VaultEntry { serverAccountId: String?, isServer: Bool }`; `enum DeviceIdentity { name, platform }`; `struct PassphraseSchedule(defaults:)` (`lastEntered`, `record`, `forget`, `isDue`, static `isDue(lastEntered:everyDays:now:)`); `VaultStore.gone`, `.isServer`, `.serverAccountId`, `.onVaultChange`, `.unlock(fromGrantOf:) async throws`, `.openLibraryIfUnlocked()`; `AppStore.servers`, `.passphrases`, `init(..., defaults: UserDefaults = .standard)`, `.server(_ accountId:)`, `.server(of:)`, `.signInToServer(url:username:password:totp:) async throws -> (server: ServerStore, hasKeyPair: Bool)`, `.setUpKeyPair(_:passphrase:) async throws -> String`, `.unlockKeyPair(_:secret:isRecoveryKey:) async throws`, `.serverVaults(_:) async throws -> [ServerVaultInfo]`, `.createServerVault(_:name:)`, `.attachServerVault(_:vaultId:) async throws -> VaultStore`; `unlockWithBiometrics()` reads tokens + private keys in the same prompt and resumes accounts; `unlockWithPassphrase/Recovery` on a server vault go to the key pair. Test support: `TestHaloServer` (url, username, password, passphrase, isRunning, code(), signIn(_:)). After review: Rust `ServerAccount::lock_key_pair(&self)` in crates/ffi (Swift `ServerAccount.lockKeyPair()`), record regenerated in docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt; `ServerStore.lockKeyPair()`, `.stopSavingTokens()`, `.passphraseEveryDays`, `.passphraseDue`, `init(account:keyStore:passphrases:)`; `ServerBridge.setSaving(_:)`; `PassphraseSchedule.period(_:)`, `.recordPeriod(_:everyDays:)`; `KeychainVault.accessibility(for:) -> CFString`; `AppStore.serverItems(resuming:)` (internal); `AppStore.lock()` locks every key pair.

**Tests:** Rust gate on this commit (build, fmt, clippy -D warnings, doc -D warnings, workspace tests 1331 passed incl. `locking_the_key_pair_forgets_it_until_it_is_unlocked_again`, rust-policy, third-party notices). App gate: macOS + iOS builds clean; HaloTests 269 passed (258 + 11: ServerStoreTests — item naming, rotation saved / refused / NullKeyStore, a signed-out bridge refuses saves, refresh tokens AfterFirstUnlock, callbacks hop, passphrase schedule x3 incl. the kept period, and the server launch test: sign in, key pair, create, lock forgets the key pair, a second AppStore on the same root skips the key when the passphrase is due, one prompt resumes and opens the vault from its grant, a missing token → signed out).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index 33383ae..a1ee682 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -39,6 +39,8 @@ final class AppStore {
     }
     /// In sidebar order.
     private(set) var vaults: [VaultStore] = []
+    /// Server accounts, one per server (server spec §5.1).
+    private(set) var servers: [ServerStore] = []
     /// The open tabs; they keep running while vaults are locked.
     private(set) var sessions: SessionStore?
     private(set) var busy = false
@@ -72,13 +74,16 @@ final class AppStore {
     /// can't flash before the Recovery Key screen.
     @ObservationIgnored private var creating = false
     @ObservationIgnored private var wasInBackground = false
+    /// When each server account's Halo passphrase was last entered.
+    @ObservationIgnored let passphrases: PassphraseSchedule
 
     /// `root` is Halo's folder (`vaults.json`, `vaults/`, `session-tabs.json`).
     /// `remembersTabs` false keeps tabs in memory (tests). `cloudContainer` nil or empty
     /// leaves iCloud sync unavailable (tests, ad-hoc builds).
     init(root: URL, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), cloudContainer: String? = nil,
-         remembersTabs: Bool = false) {
+         remembersTabs: Bool = false, defaults: UserDefaults = .standard) {
         self.root = root
+        passphrases = PassphraseSchedule(defaults: defaults)
         self.keyStore = keyStore
         self.autoLock = autoLock
         self.cloudContainer = cloudContainer
@@ -96,6 +101,12 @@ final class AppStore {
         sessions?.showsVaultNames = { [weak self] in (self?.vaults.count ?? 0) > 1 }
         if let registry {
             vaults = registry.vaults().map { makeVault($0, registry: registry) }
+            // Listeners first: `resume` (at the first unlock) may rotate a token at once.
+            do {
+                servers = try registry.serverAccounts().map(makeServer)
+            } catch {
+                message = presentableMessage(error)
+            }
         }
     }
 
@@ -336,7 +347,8 @@ final class AppStore {
     /// and moves to the vault it opens (spec §6 step 4).
     func unlockWithBiometrics() async {
         let locked = vaults.filter { $0.phase == .locked }
-        guard !busy, !locked.isEmpty else { return }
+        let waiting = servers.filter { !$0.resumed && !$0.needsSignIn }
+        guard !busy, !locked.isEmpty || !waiting.isEmpty else { return }
         busy = true
         authenticating = true
         defer {
@@ -345,7 +357,8 @@ final class AppStore {
         }
         let keys: [String: Data]
         do {
-            keys = try await keyStore.load(accounts: locked.map(\.key.account) + [VaultKeyAccount.legacy],
+            keys = try await keyStore.load(accounts: locked.map(\.key.account) + [VaultKeyAccount.legacy]
+                                           + serverItems(resuming: waiting),
                                            reason: "Unlock Halo")
         } catch {
             message = presentableMessage(error)
@@ -356,8 +369,13 @@ final class AppStore {
         var legacy = keys[VaultKeyAccount.legacy]
         var legacyFailed = false
         var notices: [(VaultStore, String)] = []
+        let unlockedServers = await resumeServers(waiting, keys: keys)
         for vault in locked {
-            if let own = keys[vault.key.account] {
+            if let accountId = vault.serverAccountId {
+                guard unlockedServers.contains(accountId), let server = server(accountId) else { continue }
+                do { try await vault.unlock(fromGrantOf: server.account) }
+                catch { notices.append((vault, presentableMessage(error))) }
+            } else if let own = keys[vault.key.account] {
                 switch await vault.unlock(withKey: own) {
                 case .unlocked: break
                 case .wrongKey:
@@ -391,18 +409,27 @@ final class AppStore {
         }
     }
 
-    /// Unlocks vault `id`, else the first locked vault.
+    /// Unlocks vault `id`, else the first locked vault. A server vault takes its account's
+    /// Halo passphrase, which unlocks every vault of that server.
     func unlockWithPassphrase(_ passphrase: String, vault id: String? = nil) async -> Bool {
-        await unlock(id) { core in try core.unlockWithPassphrase(passphrase: passphrase) }
+        if let server = server(of: unlockCandidate(id)) {
+            return await unlockServerVaults(server, secret: passphrase, isRecoveryKey: false)
+        }
+        return await unlock(id) { core in try core.unlockWithPassphrase(passphrase: passphrase) }
     }
 
     func unlockWithRecovery(_ code: String, vault id: String? = nil) async -> Bool {
-        await unlock(id) { core in try core.unlockWithRecovery(code: code) }
+        if let server = server(of: unlockCandidate(id)) {
+            return await unlockServerVaults(server, secret: code, isRecoveryKey: true)
+        }
+        return await unlock(id) { core in try core.unlockWithRecovery(code: code) }
     }
 
     /// Lock and auto-lock lock every vault.
+    /// Server accounts forget their unlocked key pairs too; the Keychain keeps the bytes.
     func lock() {
         for vault in vaults { vault.lock() }
+        for server in servers { server.lockKeyPair() }
         derivePhase()
     }
 
@@ -600,6 +627,110 @@ final class AppStore {
         }
     }
 
+    // MARK: Server accounts (server spec §5.1, §5.2)
+
+    func server(_ accountId: String?) -> ServerStore? {
+        guard let accountId else { return nil }
+        return servers.first { $0.id == accountId }
+    }
+
+    /// A server vault's account.
+    func server(of vault: VaultStore?) -> ServerStore? {
+        server(vault?.serverAccountId)
+    }
+
+    /// Signs in to a server: the device is registered under this Mac's or iPhone's name,
+    /// the refresh token goes into the Keychain, and the account starts syncing. Signing
+    /// in again to the same server and user reuses its account (and resumes its vaults).
+    /// Returns the account and whether it already has a key pair.
+    func signInToServer(url: String, username: String, password: String, totp: String) async throws
+        -> (server: ServerStore, hasKeyPair: Bool) {
+        guard let registry else { throw Self.noRegistry }
+        let request = ServerSignIn(url: url, username: username, password: password, totp: totp,
+                                   deviceName: DeviceIdentity.name, platform: DeviceIdentity.platform)
+        let signedIn = try await Task.detached { try registry.signInToServer(request: request) }.value
+        let accountId = signedIn.account.info().accountId
+        do {
+            try keyStore.save(key: Data(signedIn.refreshToken.utf8), account: VaultKeyAccount.refreshToken(accountId))
+        } catch {
+            message = "Halo couldn't keep the sign-in in the Keychain; you'll sign in again next time."
+        }
+        let server: ServerStore
+        if let existing = self.server(accountId) {
+            server = existing
+        } else {
+            server = makeServer(signedIn.account)
+            servers.append(server)
+        }
+        server.signedIn()
+        return (server, signedIn.hasKeyPair)
+    }
+
+    /// First device: makes the key pair under a new Halo passphrase and uploads it. Returns
+    /// the Recovery Key to confirm. Throws `.keyPairExists` when another device finished
+    /// first: ask for the passphrase instead.
+    func setUpKeyPair(_ server: ServerStore, passphrase: String) async throws -> String {
+        let account = server.account
+        let setup = try await Task.detached { try account.setupKeyPair(passphrase: passphrase) }.value
+        if !server.savePrivateKey(setup.privateKey) { message = Self.biometricsUnavailable }
+        passphrases.record(server.id)
+        server.refresh()
+        return setup.recoveryCode
+    }
+
+    /// Later device, or a locked account: the Halo passphrase (or the key pair's Recovery
+    /// Key) unlocks the key pair; its private bytes go into the Keychain and every locked
+    /// vault of that server opens.
+    func unlockKeyPair(_ server: ServerStore, secret: String, isRecoveryKey: Bool) async throws {
+        let account = server.account
+        let handoff = try await Task.detached {
+            isRecoveryKey ? try account.unlockKeyPairWithRecovery(code: secret)
+                          : try account.unlockKeyPair(passphrase: secret)
+        }.value
+        if !server.savePrivateKey(handoff) { message = Self.biometricsUnavailable }
+        passphrases.record(server.id)
+        server.refresh()
+        for vault in vaults where vault.serverAccountId == server.id && vault.phase == .locked {
+            do { try await vault.unlock(fromGrantOf: account) }
+            catch { vault.message = presentableMessage(error) }
+        }
+        derivePhase()
+    }
+
+    /// The account's vaults on the server (`entryId` set for those on this device).
+    func serverVaults(_ server: ServerStore) async throws -> [ServerVaultInfo] {
+        let account = server.account
+        return try await Task.detached { try account.listVaults() }.value
+    }
+
+    /// A new server vault, unlocked and syncing (the key pair must be unlocked).
+    @discardableResult
+    func createServerVault(_ server: ServerStore, name: String) async throws -> VaultStore {
+        let account = server.account
+        let entry = try await Task.detached { try account.createVault(name: name) }.value
+        return try adopt(entry)
+    }
+
+    /// Adds a vault from the server to this device, unlocked and syncing. Its name
+    /// arrives with the first pull.
+    @discardableResult
+    func attachServerVault(_ server: ServerStore, vaultId: String) async throws -> VaultStore {
+        let account = server.account
+        let entry = try await Task.detached { try account.attachVault(vaultId: vaultId) }.value
+        return try adopt(entry)
+    }
+
+    /// A registry entry Rust just made: its section, then the app's phase.
+    private func adopt(_ entry: VaultEntry) throws -> VaultStore {
+        guard let registry else { throw Self.noRegistry }
+        let vault = makeVault(entry, registry: registry)
+        vaults.append(vault)
+        vault.openLibraryIfUnlocked()
+        server(entry.serverAccountId)?.refreshVault(entry.id)
+        derivePhase()
+        return vault
+    }
+
     // MARK: Private
 
     static let biometricsUnavailable =
@@ -613,12 +744,106 @@ final class AppStore {
         return recoveryKeyGateShown && phase == .unlocked
     }
 
+    private func makeServer(_ account: ServerAccount) -> ServerStore {
+        let server = ServerStore(account: account, keyStore: keyStore, passphrases: passphrases)
+        server.onStatusChange = { [weak self, weak server] in
+            guard let self, let server else { return }
+            // A sign-out or a refused session locks the account's vaults in Rust.
+            for vault in self.vaults where vault.serverAccountId == server.id { vault.refreshPhase() }
+            self.derivePhase()
+        }
+        // Not persisted: sync for the vault stopped, and the next launch's sync finds it gone
+        // again and calls back, so the notice returns until the copy is removed.
+        server.onVaultGone = { [weak self] entry in self?.vault(entry)?.gone = true }
+        // An attached vault's name arrives with its first pull.
+        server.onVaultStatusChange = { [weak self] entry in
+            guard let self, let vault = self.vault(entry) else { return }
+            self.adoptName(of: vault)
+        }
+        return server
+    }
+
+    /// The Keychain items the unlock prompt reads for server accounts: the refresh token
+    /// of each account not resumed yet, and every account's private key unless its
+    /// passphrase is due. Server vaults open only when their key was read in this prompt.
+    func serverItems(resuming waiting: [ServerStore]) -> [String] {
+        var items = waiting.map(\.refreshTokenAccount)
+        for server in servers where !server.passphraseDue {
+            items.append(server.privateKeyAccount)
+        }
+        return items
+    }
+
+    /// Resumes the accounts in `waiting` with what the prompt read (launch: the
+    /// listener is already set), and hands the key pair to accounts already running.
+    /// Returns the accounts whose key pair is now unlocked from the Keychain.
+    private func resumeServers(_ waiting: [ServerStore], keys: [String: Data]) async -> Set<String> {
+        var unlocked: Set<String> = []
+        for server in servers {
+            let key = keys[server.privateKeyAccount]
+            if waiting.contains(where: { $0 === server }) {
+                let token = keys[server.refreshTokenAccount].map { String(decoding: $0, as: UTF8.self) }
+                // The item is there but wasn't read: the prompt was cancelled.
+                if token == nil, keyStore.contains(account: server.refreshTokenAccount) { continue }
+                await server.resume(refreshToken: token, privateKey: key)
+            } else if key != nil, !server.keyPairUnlocked, server.resumed {
+                await server.resume(refreshToken: "", privateKey: key)
+            }
+            if key != nil, server.keyPairUnlocked { unlocked.insert(server.id) }
+        }
+        return unlocked
+    }
+
+    /// The vault a passphrase or Recovery Key unlocks: `id`, the lock screen's target, or
+    /// the first locked vault.
+    private func unlockCandidate(_ id: String?) -> VaultStore? {
+        let target = vault(unlockTargetId).flatMap { $0.phase == .locked ? $0 : nil }
+        return vault(id) ?? target ?? vaults.first(where: { $0.phase == .locked })
+    }
+
+    /// The lock screen and a server vault's section: the Halo passphrase (or Recovery
+    /// Key) unlocks the key pair, then every locked vault of that server.
+    private func unlockServerVaults(_ server: ServerStore, secret: String, isRecoveryKey: Bool) async -> Bool {
+        guard !busy else { return false }
+        busy = true
+        defer { busy = false }
+        // Never reconnected this launch (the prompt was cancelled): read its refresh token
+        // first, with a prompt of its own. The key pair needs the session.
+        if !server.resumed, !server.needsSignIn {
+            let keys = (try? await keyStore.load(accounts: [server.refreshTokenAccount], reason: "Unlock Halo")) ?? [:]
+            _ = await resumeServers([server], keys: keys)
+            if !server.resumed, !server.needsSignIn {
+                let text = "Unlock with Face ID / Touch ID first to reconnect to \(server.host)."
+                if phase == .locked { message = text } else { notify(server, text) }
+                return false
+            }
+        }
+        do {
+            try await unlockKeyPair(server, secret: secret, isRecoveryKey: isRecoveryKey)
+            return true
+        } catch {
+            let text = presentableMessage(error)
+            if phase == .locked { message = text } else { notify(server, text) }
+            return false
+        }
+    }
+
+    /// A notice in each locked section of `server`'s vaults.
+    private func notify(_ server: ServerStore, _ text: String) {
+        for vault in vaults where vault.serverAccountId == server.id && vault.phase == .locked {
+            vault.message = text
+        }
+    }
+
     private func makeVault(_ entry: VaultEntry, registry: VaultRegistry) -> VaultStore {
         let vault = VaultStore(
             entry: entry, registry: registry, keyStore: keyStore,
             dataDir: root.appending(path: "vaults/\(entry.id)", directoryHint: .isDirectory),
             cloudContainer: cloudContainer, workspace: workspace)
         vault.onPhaseChange = { [weak self] in self?.derivePhase() }
+        vault.onVaultChange = { [weak self, weak vault] in
+            if let self, let vault { self.adoptName(of: vault) }
+        }
         vault.onLibrary = { [weak self, weak vault] library in
             guard let self else { return }
             if let vault { self.adoptName(of: vault) }
diff --git a/app/Halo/Core/ServerStore.swift b/app/Halo/Core/ServerStore.swift
new file mode 100644
index 0000000..9be774e
--- /dev/null
+++ b/app/Halo/Core/ServerStore.swift
@@ -0,0 +1,260 @@
+import Foundation
+import Observation
+#if os(iOS)
+import UIKit
+#endif
+
+/// Receives a server account's callbacks on Halo's sync thread (server spec §5.1 step 4).
+/// A rotated refresh token is written inline: a Keychain delete + add, which never
+/// prompts. Everything else hops to the main actor; nothing here calls the account
+/// (its blocking methods fail inside a callback).
+final class ServerBridge: ServerAccountListener, @unchecked Sendable {
+    private let keyStore: VaultKeyStore
+    /// Guards `saving`.
+    private let lock = NSLock()
+    private var saving = true
+    private let onStatus: @Sendable () -> Void
+    private let onVaultStatus: @Sendable (String) -> Void
+    private let onVaultGone: @Sendable (String) -> Void
+
+    init(keyStore: VaultKeyStore, onStatus: @escaping @Sendable () -> Void,
+         onVaultStatus: @escaping @Sendable (String) -> Void, onVaultGone: @escaping @Sendable (String) -> Void) {
+        self.keyStore = keyStore
+        self.onStatus = onStatus
+        self.onVaultStatus = onVaultStatus
+        self.onVaultGone = onVaultGone
+    }
+
+    /// True only once stored: Rust keeps the new token unused until then and asks again.
+    /// Refused once the account signed out or was removed, so a late rotation can't put
+    /// back the item the sign-out deleted.
+    func saveRefreshToken(accountId: String, token: String) -> Bool {
+        guard lock.withLock({ saving }) else { return false }
+        do {
+            try keyStore.save(key: Data(token.utf8), account: VaultKeyAccount.refreshToken(accountId))
+            return true
+        } catch {
+            return false
+        }
+    }
+
+    /// Sign-out or removal: no more tokens are saved. A new sign-in turns saving back on.
+    func setSaving(_ on: Bool) { lock.withLock { saving = on } }
+
+    func statusChanged(accountId: String) { onStatus() }
+    func vaultStatusChanged(entryId: String) { onVaultStatus(entryId) }
+    func vaultGone(entryId: String) { onVaultGone(entryId) }
+}
+
+/// One server account (one per server): its sign-in state, its sync status and its
+/// vaults' statuses. Owned by `AppStore`; blocking `ServerAccount` calls run in
+/// detached tasks.
+@MainActor
+@Observable
+final class ServerStore: Identifiable {
+    /// The server's user id (`VaultKind.server(url:accountId:)`).
+    let id: String
+    private(set) var info: ServerAccountInfo
+    private(set) var status: ServerStatus
+    /// Per server vault entry, as last reported.
+    private(set) var vaultStatuses: [String: ServerStatus] = [:]
+    /// Resumed or signed in during this launch.
+    private(set) var resumed = false
+    /// There was no refresh token, or the server refused it: "Sign in again".
+    private(set) var needsSignIn = false
+
+    @ObservationIgnored let account: ServerAccount
+    @ObservationIgnored let keyStore: VaultKeyStore
+    @ObservationIgnored let passphrases: PassphraseSchedule
+    @ObservationIgnored private var bridge: ServerBridge?
+    /// Called after the account's status changes (a sign-out locks its vaults in Rust).
+    @ObservationIgnored var onStatusChange: (() -> Void)?
+    /// Called with an entry id the server deleted or took away.
+    @ObservationIgnored var onVaultGone: ((String) -> Void)?
+    /// Called after a vault's status changed (a pull may have brought its name).
+    @ObservationIgnored var onVaultStatusChange: ((String) -> Void)?
+
+    /// Sets the listener first, as `resume` and token rotation need it.
+    init(account: ServerAccount, keyStore: VaultKeyStore, passphrases: PassphraseSchedule) {
+        self.account = account
+        self.keyStore = keyStore
+        self.passphrases = passphrases
+        let info = account.info()
+        id = info.accountId
+        self.info = info
+        status = account.status()
+        let bridge = ServerBridge(
+            keyStore: keyStore,
+            onStatus: { [weak self] in Task { @MainActor in self?.refresh() } },
+            onVaultStatus: { [weak self] entry in Task { @MainActor in self?.refreshVault(entry) } },
+            onVaultGone: { [weak self] entry in Task { @MainActor in self?.onVaultGone?(entry) } }
+        )
+        self.bridge = bridge
+        account.setListener(listener: bridge)
+    }
+
+    var host: String { info.host }
+    var url: String { info.url }
+    var username: String { info.username }
+    var keyPairUnlocked: Bool { info.keyPairUnlocked }
+    var refreshTokenAccount: String { VaultKeyAccount.refreshToken(id) }
+    var privateKeyAccount: String { VaultKeyAccount.serverKey(id) }
+    /// "Require passphrase every N days": the server's latest answer, else the one kept
+    /// from the last live session (at launch nothing has been refreshed yet).
+    var passphraseEveryDays: UInt32? { info.passphraseEveryDays ?? passphrases.period(id) }
+    var passphraseDue: Bool { passphrases.isDue(id, everyDays: passphraseEveryDays) }
+
+    /// What a vault of this account shows: nil before the account was resumed (its
+    /// vaults are locked anyway), signed out without a token, else its own status.
+    func status(ofVault entryId: String) -> ServerStatus? {
+        if needsSignIn { return .signedOut }
+        guard resumed else { return nil }
+        return vaultStatuses[entryId] ?? status
+    }
+
+    /// Reads `info` and `status` again (cheap; safe on the main actor).
+    func refresh() {
+        info = account.info()
+        status = account.status()
+        // While a session is live, `info` carries the server's setting (nil = off).
+        if resumed, status != .signedOut { passphrases.recordPeriod(id, everyDays: info.passphraseEveryDays) }
+        if resumed { needsSignIn = status == .signedOut }
+        for entry in Array(vaultStatuses.keys) { vaultStatuses[entry] = account.vaultStatus(entryId: entry) }
+        onStatusChange?()
+    }
+
+    func refreshVault(_ entryId: String) {
+        vaultStatuses[entryId] = account.vaultStatus(entryId: entryId)
+        onVaultStatusChange?(entryId)
+    }
+
+    /// Starts syncing with the Keychain's refresh token (nil: none there, so "Sign in
+    /// again") and, when it was read, the key pair's private bytes.
+    func resume(refreshToken: String?, privateKey: Data?) async {
+        let account = account
+        let token = refreshToken ?? ""
+        do {
+            try await Task.detached { try account.resume(refreshToken: token, privateKey: privateKey) }.value
+            resumed = true
+            needsSignIn = false
+        } catch let error as HaloError where error.kind == .signedOut {
+            needsSignIn = true
+        } catch {
+            // A damaged key item (`.invalid`) goes; anything else keeps it for next time.
+            // Either way resume without it: the passphrase unlocks the key pair.
+            if (error as? HaloError)?.kind == .invalid { keyStore.delete(account: privateKeyAccount) }
+            resumed = (try? await Task.detached { try account.resume(refreshToken: token, privateKey: nil) }.value) != nil
+            needsSignIn = !resumed
+        }
+        refresh()
+    }
+
+    /// After a sign-in: the new refresh token is already in the Keychain.
+    func signedIn() {
+        bridge?.setSaving(true)
+        resumed = true
+        needsSignIn = false
+        refresh()
+    }
+
+    /// Keeps the key pair's private bytes for Face ID / Touch ID. Returns whether saved.
+    @discardableResult
+    func savePrivateKey(_ handoff: KeyHandoff) -> Bool {
+        (try? keyStore.save(key: handoff.bytes, account: privateKeyAccount)) != nil
+    }
+
+    /// Forgets this account's Keychain items (sign-out, removal).
+    func deleteKeychainItems() {
+        keyStore.delete(account: refreshTokenAccount)
+        keyStore.delete(account: privateKeyAccount)
+    }
+
+    /// Before signing out or removing the account: rotated tokens are no longer saved.
+    func stopSavingTokens() { bridge?.setSaving(false) }
+
+    /// Halo locked: Rust forgets the unlocked key pair (the Keychain keeps its bytes).
+    func lockKeyPair() {
+        account.lockKeyPair()
+        refresh()
+    }
+
+    /// Marks the account signed out locally (after `signOut()`).
+    func markSignedOut() {
+        stopSavingTokens()
+        needsSignIn = true
+        refresh()
+    }
+}
+
+extension VaultEntry {
+    /// The server account of a server vault.
+    var serverAccountId: String? {
+        if case .server(_, let accountId) = kind { return accountId }
+        return nil
+    }
+
+    var isServer: Bool { serverAccountId != nil }
+}
+
+/// The device name the server shows in its web admin (server spec §5.1 step 2), and the
+/// platform it records.
+enum DeviceIdentity {
+    @MainActor
+    static var name: String {
+        #if os(macOS)
+        Host.current().localizedName ?? "Mac"
+        #else
+        UIDevice.current.name
+        #endif
+    }
+
+    static var platform: String {
+        #if os(macOS)
+        "macOS"
+        #else
+        "iOS"
+        #endif
+    }
+}
+
+/// "Require passphrase every N days" (server spec §3.3): the server sends the period, the
+/// app enforces it. Until it's due, Face ID / Touch ID may use the key pair's Keychain item.
+struct PassphraseSchedule {
+    let defaults: UserDefaults
+
+    private static func key(_ accountId: String) -> String { "HaloServerPassphraseAt.\(accountId)" }
+
+    func lastEntered(_ accountId: String) -> Date? {
+        defaults.object(forKey: Self.key(accountId)) as? Date
+    }
+
+    func record(_ accountId: String, at date: Date = .now) {
+        defaults.set(date, forKey: Self.key(accountId))
+    }
+
+    func forget(_ accountId: String) {
+        defaults.removeObject(forKey: Self.key(accountId))
+        defaults.removeObject(forKey: Self.periodKey(accountId))
+    }
+
+    private static func periodKey(_ accountId: String) -> String { "HaloServerPassphraseDays.\(accountId)" }
+
+    /// The period last seen while a session was live (0 = off), for launch.
+    func period(_ accountId: String) -> UInt32? {
+        (defaults.object(forKey: Self.periodKey(accountId)) as? Int).map { UInt32(clamping: $0) }
+    }
+
+    func recordPeriod(_ accountId: String, everyDays: UInt32?) {
+        defaults.set(Int(everyDays ?? 0), forKey: Self.periodKey(accountId))
+    }
+
+    func isDue(_ accountId: String, everyDays: UInt32?, now: Date = .now) -> Bool {
+        Self.isDue(lastEntered: lastEntered(accountId), everyDays: everyDays, now: now)
+    }
+
+    static func isDue(lastEntered: Date?, everyDays: UInt32?, now: Date) -> Bool {
+        guard let everyDays, everyDays > 0 else { return false }
+        guard let lastEntered else { return true }
+        return now.timeIntervalSince(lastEntered) >= Double(everyDays) * 86_400
+    }
+}
diff --git a/app/Halo/Core/VaultKeyStore.swift b/app/Halo/Core/VaultKeyStore.swift
index 3ed839b..be95d33 100644
--- a/app/Halo/Core/VaultKeyStore.swift
+++ b/app/Halo/Core/VaultKeyStore.swift
@@ -3,10 +3,13 @@ import LocalAuthentication
 import Security
 
 /// Keychain account names: one item per vault (spec §4.2), and the one item Halo kept
-/// before multiple vaults, moved on the first unlock (§6 step 4).
+/// before multiple vaults, moved on the first unlock (§6 step 4). A server account has two
+/// (server spec §5.1 step 4): its refresh token and its key pair's 64 private bytes.
 enum VaultKeyAccount {
     static let legacy = "vault-key"
     static func of(_ vaultId: String) -> String { "vault-key.\(vaultId)" }
+    static func refreshToken(_ accountId: String) -> String { "server-refresh.\(accountId)" }
+    static func serverKey(_ accountId: String) -> String { "server-key.\(accountId)" }
 }
 
 /// Where vault keys live between unlocks.
@@ -16,6 +19,14 @@ protocol VaultKeyStore: Sendable {
     /// left out; a cancelled prompt gives an empty result.
     func load(accounts: [String], reason: String) async throws -> [String: Data]
     func delete(account: String)
+    /// Whether the item exists, without authentication (a refresh token that wasn't read
+    /// because the prompt was cancelled is not a signed-out account).
+    func contains(account: String) -> Bool
+}
+
+extension VaultKeyStore {
+    /// Stores that can't tell (test doubles) say no.
+    func contains(account: String) -> Bool { false }
 }
 
 /// One vault's Keychain item.
@@ -55,7 +66,7 @@ struct KeychainVault: VaultKeyStore {
         delete(account: account)
         var cfError: Unmanaged<CFError>?
         guard let access = SecAccessControlCreateWithFlags(
-            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, .userPresence, &cfError
+            nil, Self.accessibility(for: account), .userPresence, &cfError
         ) else {
             throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
         }
@@ -105,6 +116,17 @@ struct KeychainVault: VaultKeyStore {
         SecItemDelete(Self.query(account) as CFDictionary)
     }
 
+    func contains(account: String) -> Bool { Self.exists(account) }
+
+    /// Refresh tokens are rotated by sync while the device may be locked (Halo in the
+    /// background), so they are writable after the first unlock; reading still needs
+    /// `.userPresence`. Vault keys and server private keys stay WhenUnlocked.
+    static func accessibility(for account: String) -> CFString {
+        account.hasPrefix(VaultKeyAccount.refreshToken(""))
+            ? kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
+            : kSecAttrAccessibleWhenUnlockedThisDeviceOnly
+    }
+
     /// Whether an item exists. Asks for attributes only, which needs no authentication.
     private static func exists(_ account: String) -> Bool {
         var query = query(account)
@@ -150,6 +172,8 @@ final class EphemeralKeyStore: VaultKeyStore, @unchecked Sendable {
     }
 
     func delete(account: String) { lock.withLock { _ = _items.removeValue(forKey: account) } }
+
+    func contains(account: String) -> Bool { lock.withLock { _items[account] != nil } }
 }
 
 /// Never stores anything: unlocking always goes through the passphrase (UI tests).
diff --git a/app/Halo/Core/VaultStore.swift b/app/Halo/Core/VaultStore.swift
index 37b2502..a208f81 100644
--- a/app/Halo/Core/VaultStore.swift
+++ b/app/Halo/Core/VaultStore.swift
@@ -39,7 +39,9 @@ enum VaultPhase: Equatable {
 }
 
 /// One vault: its core, its Keychain item, its library while unlocked and, for the
-/// iCloud vault, its sync. Owned by `AppStore`; slow Rust calls run in detached tasks.
+/// iCloud vault, its sync. A server vault syncs in Rust (its `ServerStore` reports the
+/// status) and opens from its grant with the account's key pair. Owned by `AppStore`;
+/// slow Rust calls run in detached tasks.
 @MainActor
 @Observable
 final class VaultStore: Identifiable {
@@ -59,6 +61,9 @@ final class VaultStore: Identifiable {
     private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
     /// A notice for this vault's own section (a failed unlock, a restore).
     var message: String?
+    /// A server vault the server deleted, or whose access was removed: its sync stopped and
+    /// the local copy waits to be exported and removed (server spec §5.3).
+    var gone = false
 
     /// Nil when the database couldn't be opened (`phase` is `.failed`).
     @ObservationIgnored private(set) var core: HaloCore?
@@ -73,6 +78,9 @@ final class VaultStore: Identifiable {
     @ObservationIgnored var onPhaseChange: (() -> Void)?
     /// Called with each new library (the app restores tabs into it).
     @ObservationIgnored var onLibrary: ((LibraryStore) -> Void)?
+    /// Called after the vault's own record changed (a server vault's name arrives with its
+    /// first pull).
+    @ObservationIgnored var onVaultChange: (() -> Void)?
     @ObservationIgnored private let workspace: Workspace
 
     init(entry: VaultEntry, registry: VaultRegistry, keyStore: VaultKeyStore, dataDir: URL?,
@@ -106,6 +114,9 @@ final class VaultStore: Identifiable {
 
     var name: String { entry.name }
     var isICloud: Bool { entry.kind == .icloud }
+    var isServer: Bool { entry.isServer }
+    /// A server vault's account.
+    var serverAccountId: String? { entry.serverAccountId }
 
     static func phase(of core: HaloCore) -> VaultPhase {
         switch core.state() {
@@ -125,6 +136,14 @@ final class VaultStore: Identifiable {
 
     func updateEntry(_ entry: VaultEntry) { self.entry = entry }
 
+    /// A vault Rust handed over already unlocked (a new or attached server vault): `phase`
+    /// was set in `init`, which runs no observer, so its library is made here.
+    func openLibraryIfUnlocked() {
+        guard phase == .unlocked, library == nil else { return }
+        syncLibrary()
+        onPhaseChange?()
+    }
+
     // MARK: Creating, unlocking, locking
 
     /// Creates the vault. Returns its Recovery Key and whether its key reached the Keychain.
@@ -176,6 +195,16 @@ final class VaultStore: Identifiable {
         return saved
     }
 
+    /// A server vault: opens the grant cached in its database with the account's key
+    /// pair (works offline). Nothing is kept in the Keychain for the vault itself.
+    func unlock(fromGrantOf account: ServerAccount) async throws {
+        guard core != nil else { throw Self.noCore }
+        let id = id
+        _ = try await Task.detached { try account.unlockVault(entryId: id) }.value
+        refreshPhase()
+        snapshotIfDue()
+    }
+
     func lock() {
         core?.lock()
         refreshPhase()
@@ -296,6 +325,7 @@ final class VaultStore: Identifiable {
         if change.vault {
             sync?.refresh()
             refreshPhase()
+            onVaultChange?()
         }
     }
 
diff --git a/app/HaloTests/ServerStoreTests.swift b/app/HaloTests/ServerStoreTests.swift
new file mode 100644
index 0000000..e463b08
--- /dev/null
+++ b/app/HaloTests/ServerStoreTests.swift
@@ -0,0 +1,179 @@
+import Security
+import XCTest
+@testable import Halo
+
+@MainActor
+final class ServerStoreTests: XCTestCase {
+    // MARK: Keychain items (server spec §5.1 step 4)
+
+    func testServerItemsAreNamedPerAccount() {
+        XCTAssertEqual(VaultKeyAccount.refreshToken("u1"), "server-refresh.u1")
+        XCTAssertEqual(VaultKeyAccount.serverKey("u1"), "server-key.u1")
+        XCTAssertNotEqual(VaultKeyAccount.serverKey("u1"), VaultKeyAccount.of("u1"))
+    }
+
+    func testARotatedTokenReplacesTheItemAndReportsSaved() {
+        let keys = EphemeralKeyStore()
+        let bridge = ServerBridge(keyStore: keys, onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in })
+        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", token: "first"))
+        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", token: "second"))
+        XCTAssertEqual(keys.items, [VaultKeyAccount.refreshToken("u1"): Data("second".utf8)])
+        XCTAssertEqual(keys.loads, 0, "saving never prompts")
+    }
+
+    /// After a sign-out a late rotation must not put back the deleted item.
+    func testASignedOutBridgeRefusesTokensUntilSignedInAgain() {
+        let keys = EphemeralKeyStore()
+        let bridge = ServerBridge(keyStore: keys, onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in })
+        bridge.setSaving(false)
+        XCTAssertFalse(bridge.saveRefreshToken(accountId: "u1", token: "late"))
+        XCTAssertTrue(keys.items.isEmpty)
+        bridge.setSaving(true)
+        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", token: "new"))
+    }
+
+    /// Refresh tokens rotate while the device may be locked; keys stay WhenUnlocked.
+    func testRefreshTokensAreWritableAfterFirstUnlock() {
+        XCTAssertEqual(KeychainVault.accessibility(for: VaultKeyAccount.refreshToken("u1")) as String,
+                       kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String)
+        XCTAssertEqual(KeychainVault.accessibility(for: VaultKeyAccount.serverKey("u1")) as String,
+                       kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
+        XCTAssertEqual(KeychainVault.accessibility(for: VaultKeyAccount.of("v1")) as String,
+                       kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
+    }
+
+    func testATokenTheKeychainRefusesIsReportedUnsaved() {
+        let bridge = ServerBridge(keyStore: RefusingKeyStore(), onStatus: {}, onVaultStatus: { _ in },
+                                  onVaultGone: { _ in })
+        XCTAssertFalse(bridge.saveRefreshToken(accountId: "u1", token: "t"))
+    }
+
+    func testWithoutAKeychainTokensStayInMemoryAndNothingIsFound() {
+        let keys = NullKeyStore()
+        let bridge = ServerBridge(keyStore: keys, onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in })
+        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", token: "t"))
+        XCTAssertFalse(keys.contains(account: VaultKeyAccount.refreshToken("u1")))
+    }
+
+    func testCallbacksHopWithoutCallingTheAccount() async {
+        let gone = expectation(description: "gone")
+        let bridge = ServerBridge(keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in },
+                                  onVaultGone: { entry in
+                                      XCTAssertEqual(entry, "e1")
+                                      gone.fulfill()
+                                  })
+        // Rust calls from its sync thread.
+        DispatchQueue.global().async { bridge.vaultGone(entryId: "e1") }
+        await fulfillment(of: [gone], timeout: 5)
+    }
+
+    // MARK: Passphrase every N days
+
+    func testThePassphraseIsDueOnlyWhenTheServerAsksAndTheTimeIsUp() {
+        let now = Date(timeIntervalSince1970: 1_000_000)
+        XCTAssertFalse(PassphraseSchedule.isDue(lastEntered: nil, everyDays: nil, now: now))
+        XCTAssertFalse(PassphraseSchedule.isDue(lastEntered: nil, everyDays: 0, now: now))
+        XCTAssertTrue(PassphraseSchedule.isDue(lastEntered: nil, everyDays: 7, now: now))
+        XCTAssertFalse(PassphraseSchedule.isDue(lastEntered: now.addingTimeInterval(-6 * 86_400), everyDays: 7, now: now))
+        XCTAssertTrue(PassphraseSchedule.isDue(lastEntered: now.addingTimeInterval(-7 * 86_400), everyDays: 7, now: now))
+    }
+
+    func testTheScheduleRemembersEachAccount() throws {
+        let defaults = try XCTUnwrap(UserDefaults(suiteName: "halo-test-\(UUID().uuidString)"))
+        let schedule = PassphraseSchedule(defaults: defaults)
+        let then = Date(timeIntervalSince1970: 5)
+        schedule.record("u1", at: then)
+        XCTAssertEqual(schedule.lastEntered("u1"), then)
+        XCTAssertNil(schedule.lastEntered("u2"))
+        schedule.forget("u1")
+        XCTAssertNil(schedule.lastEntered("u1"))
+    }
+
+    /// At launch the server hasn't answered yet: the period kept from the last session counts.
+    func testTheKeptPeriodCountsWhenTheServerHasntAnswered() throws {
+        let defaults = try XCTUnwrap(UserDefaults(suiteName: "halo-test-\(UUID().uuidString)"))
+        let schedule = PassphraseSchedule(defaults: defaults)
+        schedule.record("u1", at: .now.addingTimeInterval(-2 * 86_400))
+        XCTAssertFalse(schedule.isDue("u1", everyDays: schedule.period("u1")))
+        schedule.recordPeriod("u1", everyDays: 1)
+        XCTAssertTrue(schedule.isDue("u1", everyDays: schedule.period("u1")))
+        schedule.recordPeriod("u1", everyDays: nil)
+        XCTAssertEqual(schedule.period("u1"), 0, "off")
+        XCTAssertFalse(schedule.isDue("u1", everyDays: schedule.period("u1")))
+    }
+
+    // MARK: Against test-halo-server
+
+    /// Sign in, key pair, a new server vault; then a relaunch resumes the account and opens
+    /// the vault from its grant with one prompt; without the refresh token it asks to sign in.
+    func testSignInCreateAVaultAndResumeOnRelaunch() async throws {
+        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
+        let keys = EphemeralKeyStore()
+        let root = URL(filePath: TestVault.freshDir())
+        let first = AppStore(root: root, keyStore: keys, defaults: try Self.freshDefaults())
+        await first.start()
+        XCTAssertEqual(first.phase, .welcome)
+        let server = try await TestHaloServer.signIn(first)
+        XCTAssertTrue(server.keyPairUnlocked)
+        XCTAssertEqual(server.host, "127.0.0.1")
+        XCTAssertNotNil(keys.items[VaultKeyAccount.refreshToken(server.id)])
+        XCTAssertEqual(keys.items[VaultKeyAccount.serverKey(server.id)]?.count, 64)
+
+        let vault = try await first.createServerVault(server, name: "Team")
+        XCTAssertTrue(vault.isServer)
+        XCTAssertEqual(vault.serverAccountId, server.id)
+        XCTAssertEqual(vault.phase, .unlocked)
+        XCTAssertNotNil(vault.library)
+        XCTAssertEqual(first.phase, .unlocked)
+        XCTAssertNotNil(first.library)
+        XCTAssertNil(keys.items[VaultKeyAccount.of(vault.id)], "a server vault opens from its grant")
+        let listed = try await first.serverVaults(server)
+        XCTAssertTrue(listed.contains { $0.entryId == vault.id })
+        first.lock()
+        XCTAssertFalse(server.keyPairUnlocked, "locking forgets the key pair")
+        XCTAssertEqual(vault.phase, .locked)
+
+        // A relaunch: a second store on the same root.
+        let defaults = try Self.freshDefaults()
+        let second = AppStore(root: root, keyStore: keys, defaults: defaults)
+        XCTAssertEqual(second.servers.map(\.id), [server.id])
+        // Passphrase every day, last entered two days ago: the prompt skips the key.
+        second.passphrases.recordPeriod(server.id, everyDays: 1)
+        second.passphrases.record(server.id, at: .now.addingTimeInterval(-2 * 86_400))
+        XCTAssertFalse(second.serverItems(resuming: second.servers).contains(VaultKeyAccount.serverKey(server.id)))
+        XCTAssertTrue(second.serverItems(resuming: second.servers).contains(VaultKeyAccount.refreshToken(server.id)))
+        second.passphrases.forget(server.id)
+        XCTAssertTrue(second.serverItems(resuming: []).contains(VaultKeyAccount.serverKey(server.id)))
+        let before = keys.loads
+        await second.start()
+        XCTAssertEqual(keys.loads - before, 1, "one prompt")
+        let resumed = try XCTUnwrap(second.servers.first)
+        XCTAssertTrue(resumed.resumed)
+        XCTAssertTrue(resumed.keyPairUnlocked)
+        XCTAssertEqual(second.vault(vault.id)?.phase, .unlocked)
+        XCTAssertEqual(second.phase, .unlocked)
+
+        // Its own copy: the running second store saves rotated tokens into `keys`.
+        let noToken = EphemeralKeyStore()
+        noToken.items = keys.items
+        noToken.delete(account: VaultKeyAccount.refreshToken(server.id))
+        let third = AppStore(root: root, keyStore: noToken, defaults: try Self.freshDefaults())
+        await third.start()
+        let signedOut = try XCTUnwrap(third.servers.first)
+        XCTAssertTrue(signedOut.needsSignIn)
+        XCTAssertEqual(signedOut.status(ofVault: vault.id), .signedOut)
+    }
+}
+
+extension ServerStoreTests {
+    static func freshDefaults() throws -> UserDefaults {
+        try XCTUnwrap(UserDefaults(suiteName: "halo-test-\(UUID().uuidString)"))
+    }
+}
+
+/// Every save fails.
+private struct RefusingKeyStore: VaultKeyStore {
+    func save(key: Data, account: String) throws { throw KeychainError(status: -25293) }
+    func load(accounts: [String], reason: String) async throws -> [String: Data] { [:] }
+    func delete(account: String) {}
+}
diff --git a/app/HaloTests/TestSupport.swift b/app/HaloTests/TestSupport.swift
index 26b8b28..6baa6c5 100644
--- a/app/HaloTests/TestSupport.swift
+++ b/app/HaloTests/TestSupport.swift
@@ -85,3 +85,60 @@ enum TestServer {
         return ok ? fd : -1
     }
 }
+
+/// `test-halo-server` (from `crates/server-testserver`) on 127.0.0.1:8787, with a TOTP code
+/// for its user on 8788. Each code works once: read the port again for every sign-in (it
+/// may wait up to 30 s for an unused code). Its data lives until it stops, so its user may
+/// already have a key pair: tests use one Halo passphrase throughout.
+enum TestHaloServer {
+    static let url = "http://127.0.0.1:8787"
+    static let username = "ada"
+    static let password = "halo-test-password"
+    static let passphrase = "halo server passphrase"
+
+    static var isRunning: Bool { TestServer.portOpen(8787) }
+
+    /// A code the server hasn't accepted yet.
+    static func code() -> String {
+        let fd = socket(AF_INET, SOCK_STREAM, 0)
+        guard fd >= 0 else { return "" }
+        defer { close(fd) }
+        var addr = sockaddr_in()
+        addr.sin_family = sa_family_t(AF_INET)
+        addr.sin_port = UInt16(8788).bigEndian
+        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
+        let ok = withUnsafePointer(to: &addr) {
+            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
+                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
+            }
+        }
+        guard ok else { return "" }
+        var timeout = timeval(tv_sec: 40, tv_usec: 0)
+        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
+        var out = Data()
+        var buffer = [UInt8](repeating: 0, count: 64)
+        while true {
+            let n = read(fd, &buffer, buffer.count)
+            if n <= 0 { break }
+            out.append(contentsOf: buffer[..<n])
+        }
+        return String(decoding: out, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
+    }
+
+    /// Signs `store` in and unlocks the key pair, setting it up when this server's user has
+    /// none yet (or unlocking it when another device finished first).
+    @MainActor
+    static func signIn(_ store: AppStore) async throws -> ServerStore {
+        let totp = await Task.detached { code() }.value
+        let (server, hasKeyPair) = try await store.signInToServer(
+            url: url, username: username, password: password, totp: totp)
+        if !hasKeyPair {
+            do {
+                _ = try await store.setUpKeyPair(server, passphrase: passphrase)
+                return server
+            } catch let error as HaloError where error.kind == .keyPairExists {}
+        }
+        try await store.unlockKeyPair(server, secret: passphrase, isRecoveryKey: false)
+        return server
+    }
+}
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 2dd78b5..b671584 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -1032,6 +1032,19 @@ impl ServerAccount {
         revoked
     }
 
+    /// Halo locked: forgets the unlocked key pair (its secrets are zeroized
+    /// on drop) and nothing else. Sync keeps running and unlocked vaults stay
+    /// as they are; opening a vault from its grant, creating or attaching one
+    /// needs `unlock_key_pair` (or `resume` with the Keychain's private key)
+    /// again. Cheap; safe anywhere.
+    pub fn lock_key_pair(&self) {
+        let keys = lock(&self.shared.inner).keys.take();
+        drop(keys);
+        if let Some(l) = self.shared.listener() {
+            l.status_changed(self.shared.account_id());
+        }
+    }
+
     /// Renames this device on the server (as shown in the web admin). Empty
     /// becomes "Unnamed device"; longer than 100 characters is cut.
     pub fn rename_device(&self, name: String) -> Result<(), HaloError> {
@@ -1438,6 +1451,34 @@ mod tests {
         );
     }
 
+    #[test]
+    fn locking_the_key_pair_forgets_it_until_it_is_unlocked_again() {
+        let h = Harness::new();
+        let mac = Device::new("Mac");
+        let a = h.sign_in(&mac).account;
+        let setup = a.setup_key_pair("pw".into()).unwrap();
+        let entry = a.create_vault("Team".into()).unwrap();
+        let core = mac.registry.core(entry.id.clone()).unwrap();
+        core.lock();
+
+        a.lock_key_pair();
+        assert!(!a.info().key_pair_unlocked);
+        assert_eq!(kind(a.unlock_vault(entry.id.clone())), ErrorKind::Locked);
+        assert_eq!(kind(a.create_vault("Other".into())), ErrorKind::Locked);
+        assert_eq!(core.state(), VaultState::Locked);
+        eventually("still syncing", || a.status() == ServerStatus::Synced);
+
+        // The Keychain's bytes (resume) open it again, as the passphrase does.
+        a.resume(String::new(), Some(setup.private_key.bytes.clone()))
+            .unwrap();
+        assert!(a.info().key_pair_unlocked);
+        a.unlock_vault(entry.id.clone()).unwrap();
+        assert_eq!(core.state(), VaultState::Unlocked);
+        a.lock_key_pair();
+        a.unlock_key_pair("pw".into()).unwrap();
+        assert!(a.info().key_pair_unlocked);
+    }
+
     #[test]
     fn vaults_are_created_attached_and_unlocked_with_the_key_pair() {
         let h = Harness::new();
@@ -1732,6 +1773,7 @@ mod swift_api_record {
             "func setupKeyPair(passphrase: String)",
             "func signOut()  -> Bool",
             "func renameDevice(name: String)",
+            "func lockKeyPair()",
             "func pendingMoves()  -> [String]",
             "case error(message: String",
             "func status()",
diff --git a/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt b/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
index 0d4bbcd..85af84c 100644
--- a/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
+++ b/docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
@@ -1,4 +1,5 @@
-# Swift API added by the server client FFI (S3: client crypto and sync, tasks 5-8; after review, on the final S2).
+# Swift API added by the server client FFI (S3: client crypto and sync, tasks 5-8; after review, on the final S2;
+#   S4 task 1 adds ServerAccount.lockKeyPair()).
 # Generated: `cargo build --locked -p halo-ffi --lib` (debug host build), then
 #   `cargo run --locked -p halo-ffi --bin uniffi-bindgen -- generate --library target/debug/libhalo_ffi.dylib
 #   --language swift --out-dir <dir>` (the command scripts/build-xcframework.sh runs, on the release build),
@@ -48,6 +49,10 @@
 #   "Remove local copies" = registry.remove(id:deleteData:true) per vault (it stops that vault's sync first);
 #   removeServerAccount(accountId:) revokes a still signed-in device (best effort) and forgets the account once
 #   no vault uses it (else .inUse).
+# - lockKeyPair() (added in S4): Halo locked. Forgets (zeroizes) the unlocked key pair and nothing else: sync
+#   keeps running, unlocked vaults stay unlocked; unlockVault / createVault / attachVault then need
+#   unlockKeyPair(...) or resume(refreshToken:privateKey:) with the Keychain bytes again. Calls statusChanged.
+#   Cheap and safe anywhere.
 # - renameDevice(name:): the device name shown in the web admin (trimmed, <= 100 characters, empty becomes
 #   "Unnamed device"); also set at sign-in.
 # - info().passphraseEveryDays: from the server's session settings (nil = off); the app enforces it.
@@ -115,61 +120,63 @@
 2301:     func createVault(name: String) throws  -> VaultEntry
 2303:     func info()  -> ServerAccountInfo
 2308:     func listVaults() throws  -> [ServerVaultInfo]
-2314:     func renameDevice(name: String) throws
-2322:     func resume(refreshToken: String, privateKey: Data?) throws
-2328:     func setListener(listener: ServerAccountListener?)
-2335:     func setupKeyPair(passphrase: String) throws  -> KeyPairSetup
-2344:     func signOut()  -> Bool
-2346:     func status()  -> ServerStatus
-2351:     func syncNow()
-2357:     func unlockKeyPair(passphrase: String) throws  -> KeyHandoff
-2362:     func unlockKeyPairWithRecovery(code: String) throws  -> KeyHandoff
-2368:     func unlockVault(entryId: String) throws  -> KeyHandoff
-2374:     func vaultStatus(entryId: String)  -> ServerStatus?
-2382:     func convertMovedVault(entryId: String) throws  -> VaultEntry
-2394:     func finishMoveToServer(entryId: String) throws  -> VaultEntry
-2403:     func moveVaultToServer(entryId: String) throws  -> ServerMoveProgress
-2409:     func pendingMoves()  -> [String]
+2317:     func lockKeyPair()
+2323:     func renameDevice(name: String) throws
+2331:     func resume(refreshToken: String, privateKey: Data?) throws
+2337:     func setListener(listener: ServerAccountListener?)
+2344:     func setupKeyPair(passphrase: String) throws  -> KeyPairSetup
+2353:     func signOut()  -> Bool
+2355:     func status()  -> ServerStatus
+2360:     func syncNow()
+2366:     func unlockKeyPair(passphrase: String) throws  -> KeyHandoff
+2371:     func unlockKeyPairWithRecovery(code: String) throws  -> KeyHandoff
+2377:     func unlockVault(entryId: String) throws  -> KeyHandoff
+2383:     func vaultStatus(entryId: String)  -> ServerStatus?
+2391:     func convertMovedVault(entryId: String) throws  -> VaultEntry
+2403:     func finishMoveToServer(entryId: String) throws  -> VaultEntry
+2412:     func moveVaultToServer(entryId: String) throws  -> ServerMoveProgress
+2418:     func pendingMoves()  -> [String]
 #
-2416: open class ServerAccount: ServerAccountProtocol, @unchecked Sendable {
-2474: open func attachVault(vaultId: String)throws  -> VaultEntry  {
-2489: open func changePassphrase(old: String, new: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
-2502: open func changePassword(current: String, new: String, totp: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
-2516: open func createVault(name: String)throws  -> VaultEntry  {
-2526: open func info() -> ServerAccountInfo  {
-2538: open func listVaults()throws  -> [ServerVaultInfo]  {
-2551: open func renameDevice(name: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
-2566: open func resume(refreshToken: String, privateKey: Data?)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
-2580: open func setListener(listener: ServerAccountListener?)  {try! rustCall() {
-2594: open func setupKeyPair(passphrase: String)throws  -> KeyPairSetup  {
-2611: open func signOut() -> Bool  {
-2620: open func status() -> ServerStatus  {
-2632: open func syncNow()  {try! rustCall() {
-2644: open func unlockKeyPair(passphrase: String)throws  -> KeyHandoff  {
-2657: open func unlockKeyPairWithRecovery(code: String)throws  -> KeyHandoff  {
-2671: open func unlockVault(entryId: String)throws  -> KeyHandoff  {
-2685: open func vaultStatus(entryId: String) -> ServerStatus?  {
-2701: open func convertMovedVault(entryId: String)throws  -> VaultEntry  {
-2721: open func finishMoveToServer(entryId: String)throws  -> VaultEntry  {
-2738: open func moveVaultToServer(entryId: String)throws  -> ServerMoveProgress  {
-2752: open func pendingMoves() -> [String]  {
+2425: open class ServerAccount: ServerAccountProtocol, @unchecked Sendable {
+2483: open func attachVault(vaultId: String)throws  -> VaultEntry  {
+2498: open func changePassphrase(old: String, new: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2511: open func changePassword(current: String, new: String, totp: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2525: open func createVault(name: String)throws  -> VaultEntry  {
+2535: open func info() -> ServerAccountInfo  {
+2547: open func listVaults()throws  -> [ServerVaultInfo]  {
+2563: open func lockKeyPair()  {try! rustCall() {
+2575: open func renameDevice(name: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2590: open func resume(refreshToken: String, privateKey: Data?)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+2604: open func setListener(listener: ServerAccountListener?)  {try! rustCall() {
+2618: open func setupKeyPair(passphrase: String)throws  -> KeyPairSetup  {
+2635: open func signOut() -> Bool  {
+2644: open func status() -> ServerStatus  {
+2656: open func syncNow()  {try! rustCall() {
+2668: open func unlockKeyPair(passphrase: String)throws  -> KeyHandoff  {
+2681: open func unlockKeyPairWithRecovery(code: String)throws  -> KeyHandoff  {
+2695: open func unlockVault(entryId: String)throws  -> KeyHandoff  {
+2709: open func vaultStatus(entryId: String) -> ServerStatus?  {
+2725: open func convertMovedVault(entryId: String)throws  -> VaultEntry  {
+2745: open func finishMoveToServer(entryId: String)throws  -> VaultEntry  {
+2762: open func moveVaultToServer(entryId: String)throws  -> ServerMoveProgress  {
+2776: open func pendingMoves() -> [String]  {
 #
 # ServerAccountListener (foreign protocol; implement in Swift):
-2815: public protocol ServerAccountListener: AnyObject, Sendable {
-2821:     func saveRefreshToken(accountId: String, token: String)  -> Bool
-2826:     func statusChanged(accountId: String)
-2831:     func vaultStatusChanged(entryId: String)
-2837:     func vaultGone(entryId: String)
+2839: public protocol ServerAccountListener: AnyObject, Sendable {
+2845:     func saveRefreshToken(accountId: String, token: String)  -> Bool
+2850:     func statusChanged(accountId: String)
+2855:     func vaultStatusChanged(entryId: String)
+2861:     func vaultGone(entryId: String)
 #
 # VaultRegistry additions (existing class):
-4305:     func removeServerAccount(accountId: String) throws
-4307:     func serverAccount(accountId: String) throws  -> ServerAccount
-4312:     func serverAccounts() throws  -> [ServerAccount]
-4321:     func signInToServer(request: ServerSignIn) throws  -> ServerSignedIn
-4577: open func removeServerAccount(accountId: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
-4586: open func serverAccount(accountId: String)throws  -> ServerAccount  {
-4599: open func serverAccounts()throws  -> [ServerAccount]  {
-4615: open func signInToServer(request: ServerSignIn)throws  -> ServerSignedIn  {
+4329:     func removeServerAccount(accountId: String) throws
+4331:     func serverAccount(accountId: String) throws  -> ServerAccount
+4336:     func serverAccounts() throws  -> [ServerAccount]
+4345:     func signInToServer(request: ServerSignIn) throws  -> ServerSignedIn
+4601: open func removeServerAccount(accountId: String)throws   {try rustCallWithError(FfiConverterTypeHaloError_lift) {
+4610: open func serverAccount(accountId: String)throws  -> ServerAccount  {
+4623: open func serverAccounts()throws  -> [ServerAccount]  {
+4639: open func signInToServer(request: ServerSignIn)throws  -> ServerSignedIn  {
 #
 # HaloCore additions (existing class):
 1360:     func forgetIcloudCopy() throws
@@ -178,110 +185,110 @@
 1966: open func hasIcloudCopy()throws  -> Bool  {
 #
 # SyncEngine additions (existing class):
-3455:     func movedTo() throws  -> String?
-3715: open func movedTo()throws  -> String?  {
+3479:     func movedTo() throws  -> String?
+3739: open func movedTo()throws  -> String?  {
 #
 # Free function:
-11968: public func serverInviteInfo(url: String, token: String)throws  -> ServerInvite  {
+11992: public func serverInviteInfo(url: String, token: String)throws  -> ServerInvite  {
 #
 # ServerAccountInfo (record):
-6570: public struct ServerAccountInfo: Equatable, Hashable {
-6574:     public var accountId: String
-6578:     public var url: String
-6579:     public var host: String
-6580:     public var username: String
-6581:     public var deviceId: String
-6585:     public var plainHttp: Bool
-6589:     public var keyPairUnlocked: Bool
-6593:     public var passphraseEveryDays: UInt32?
-6629: extension ServerAccountInfo: Sendable {}
+6594: public struct ServerAccountInfo: Equatable, Hashable {
+6598:     public var accountId: String
+6602:     public var url: String
+6603:     public var host: String
+6604:     public var username: String
+6605:     public var deviceId: String
+6609:     public var plainHttp: Bool
+6613:     public var keyPairUnlocked: Bool
+6617:     public var passphraseEveryDays: UInt32?
+6653: extension ServerAccountInfo: Sendable {}
 #
 # ServerSignIn (record):
-6902: public struct ServerSignIn: Equatable, Hashable {
-6906:     public var url: String
-6907:     public var username: String
-6908:     public var password: String
-6909:     public var totp: String
-6913:     public var deviceName: String
-6917:     public var platform: String
-6945: extension ServerSignIn: Sendable {}
+6926: public struct ServerSignIn: Equatable, Hashable {
+6930:     public var url: String
+6931:     public var username: String
+6932:     public var password: String
+6933:     public var totp: String
+6937:     public var deviceName: String
+6941:     public var platform: String
+6969: extension ServerSignIn: Sendable {}
 #
 # ServerSignedIn (record):
-6993: public struct ServerSignedIn {
-6994:     public var account: ServerAccount
-6998:     public var refreshToken: String
-7002:     public var hasKeyPair: Bool
-7024: extension ServerSignedIn: Sendable {}
+7017: public struct ServerSignedIn {
+7018:     public var account: ServerAccount
+7022:     public var refreshToken: String
+7026:     public var hasKeyPair: Bool
+7048: extension ServerSignedIn: Sendable {}
 #
 # KeyPairSetup (record):
-5930: public struct KeyPairSetup: Equatable, Hashable {
-5934:     public var recoveryCode: String
-5938:     public var privateKey: KeyHandoff
-5959: extension KeyPairSetup: Sendable {}
+5954: public struct KeyPairSetup: Equatable, Hashable {
+5958:     public var recoveryCode: String
+5962:     public var privateKey: KeyHandoff
+5983: extension KeyPairSetup: Sendable {}
 #
 # ServerVaultInfo (record):
-7066: public struct ServerVaultInfo: Equatable, Hashable {
-7067:     public var vaultId: String
-7068:     public var createdAt: Int64
-7072:     public var entryId: String?
-7091: extension ServerVaultInfo: Sendable {}
+7090: public struct ServerVaultInfo: Equatable, Hashable {
+7091:     public var vaultId: String
+7092:     public var createdAt: Int64
+7096:     public var entryId: String?
+7115: extension ServerVaultInfo: Sendable {}
 #
 # ServerInvite (record):
-6766: public struct ServerInvite: Equatable, Hashable {
-6767:     public var username: String
-6768:     public var server: String
-6783: extension ServerInvite: Sendable {}
+6790: public struct ServerInvite: Equatable, Hashable {
+6791:     public var username: String
+6792:     public var server: String
+6807: extension ServerInvite: Sendable {}
 #
 # ServerMoveProgress (record):
-6823: public struct ServerMoveProgress: Equatable, Hashable {
-6827:     public var uploaded: UInt32
-6831:     public var total: UInt32
-6835:     public var resumed: Bool
-6860: extension ServerMoveProgress: Sendable {}
+6847: public struct ServerMoveProgress: Equatable, Hashable {
+6851:     public var uploaded: UInt32
+6855:     public var total: UInt32
+6859:     public var resumed: Bool
+6884: extension ServerMoveProgress: Sendable {}
 #
 # ServerStatus (enum):
-10177: public enum ServerStatus: Equatable, Hashable {
-10179:     case synced
-10180:     case syncing
-10184:     case offline(host: String
-10189:     case signedOut
-10193:     case updateRequired
-10198:     case error(message: String
-10208: extension ServerStatus: Sendable {}
+10201: public enum ServerStatus: Equatable, Hashable {
+10203:     case synced
+10204:     case syncing
+10208:     case offline(host: String
+10213:     case signedOut
+10217:     case updateRequired
+10222:     case error(message: String
+10232: extension ServerStatus: Sendable {}
 #
 # VaultKind (enum, changed: .server is new):
-10918: public enum VaultKind: Equatable, Hashable {
-10920:     case icloud
-10921:     case local
-10926:     case server(url: String, accountId: String
-10936: extension VaultKind: Sendable {}
+10942: public enum VaultKind: Equatable, Hashable {
+10944:     case icloud
+10945:     case local
+10950:     case server(url: String, accountId: String
+10960: extension VaultKind: Sendable {}
 #
 # ErrorKind (enum, changed: the last seven cases are new):
-8071: public enum ErrorKind: Equatable, Hashable {
-8076:     case corruptHeader
-8077:     case wrongPassphrase
-8078:     case recoveryKeyTypo
-8079:     case recoveryKeyFormat
-8080:     case wrongVaultKey
-8081:     case weakPassphrase
-8082:     case weakKdf
-8083:     case locked
-8084:     case notFound
-8085:     case inUse
-8086:     case invalid
-8087:     case storage
-8088:     case corrupt
-8089:     case unexpected
-8093:     case noAddress
-8094:     case invalidKey
-8098:     case wrongKeyPassphrase
-8099:     case unsupportedKeyType
-8103:     case restoreIncomplete
-8107:     case signInFailed
-8111:     case throttled
-8115:     case serverUnreachable
-8119:     case signedOut
-8123:     case updateRequired
-8127:     case keyPairExists
-8131:     case noKeyPair
-8140: extension ErrorKind: Sendable {}
+8095: public enum ErrorKind: Equatable, Hashable {
+8100:     case corruptHeader
+8101:     case wrongPassphrase
+8102:     case recoveryKeyTypo
+8103:     case recoveryKeyFormat
+8104:     case wrongVaultKey
+8105:     case weakPassphrase
+8106:     case weakKdf
+8107:     case locked
+8108:     case notFound
+8109:     case inUse
+8110:     case invalid
+8111:     case storage
+8112:     case corrupt
+8113:     case unexpected
+8117:     case noAddress
+8118:     case invalidKey
+8122:     case wrongKeyPassphrase
+8123:     case unsupportedKeyType
+8127:     case restoreIncomplete
+8131:     case signInFailed
+8135:     case throttled
+8139:     case serverUnreachable
+8143:     case signedOut
+8147:     case updateRequired
+8151:     case keyPairExists
+8155:     case noKeyPair
+8164: extension ErrorKind: Sendable {}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/AppStore.swift app/Halo/Core/ServerStore.swift app/Halo/Core/VaultKeyStore.swift app/Halo/Core/VaultStore.swift app/HaloTests/ServerStoreTests.swift app/HaloTests/TestSupport.swift crates/ffi/src/server_account.rs docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt
git commit -m "$(cat <<'MSG'
feat(app): add server accounts, their Keychain items and launch resume

ServerStore wraps each ServerAccount (one per server): info, status, per-vault
statuses, resumed / needs-sign-in state. ServerBridge is the ServerAccountListener:
a rotated refresh token is written inline with the store's delete + add (no
prompt), everything else hops to the main actor. VaultKeyAccount names the
server-refresh.<account> and server-key.<account> items; VaultKeyStore gains
contains(account:) so a cancelled prompt isn't a signed-out account.

AppStore loads serverAccounts() with listeners set, and unlockWithBiometrics
reads the refresh tokens and private keys in the same one prompt, resumes each
account, then opens server vaults from their grants. A server vault's
passphrase / Recovery Key unlock goes to its account's key pair. Store API for
the sign-in UI: signInToServer, setUpKeyPair, unlockKeyPair, serverVaults,
createServerVault, attachServerVault. PassphraseSchedule enforces the server's
passphrase-every-N-days.

ServerAccount.lockKeyPair() is added to crates/ffi (S3 was final): it
forgets the unlocked key pair and nothing else; AppStore.lock() calls it for
every account, so server vaults reopen only through the prompt or the Halo
passphrase. The Swift API record is regenerated with it. Refresh-token items
are written AfterFirstUnlockThisDeviceOnly (sync rotates them while the
device may be locked); ServerBridge refuses saves once signed out. The
passphrase period seen in a live session is kept for launch; a passphrase
unlock of an account not reconnected yet asks for its token first.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 2: feat(app): add the Server sign-in sheet, halo://server links and key pair screens

**Files:**
- Modify: `app/Halo/Core/AppStore.swift`
- Modify: `app/Halo/Resources/Halo-Info.plist`
- Modify: `app/Halo/RootView.swift`
- Create: `app/Halo/Server/ServerAddress.swift`
- Create: `app/Halo/Server/ServerSignInSheet.swift`
- Modify: `app/Halo/Sidebar/VaultSheets.swift`
- Modify: `app/Halo/Vault/CreateVaultFlow.swift`
- Modify: `app/Halo/Vault/WelcomeView.swift`
- Create: `app/HaloTests/ServerAddressTests.swift`

**Interfaces:**
- Consumes: Task 1's AppStore server API; `serverInviteInfo(url:token:) -> ServerInvite`; `CreateVaultFlow`, `RecoveryKeyConfirmation`. Produces: `enum ServerAddress { enum Check { ok(url:warning:), refused(String) }, plainHttpWarning, check(_:), isPrivate(host:) }`; `enum ServerLink { signIn(url:username:), invite(server:token:), parse(String/URL) }`; `struct ServerSignInRequest: Identifiable { url, username, purpose: Purpose { addVault, signInAgain(accountId:), addVaultFrom(accountId:) }, init(link:) }`; `AppStore.serverSignIn: ServerSignInRequest?`, `AppStore.open(_ url: URL)`; views `ServerSignInSheet(request:)`, `ServerSignInForm`, `KeyPairSetupStep`, `KeyPairUnlockStep`, `ServerVaultPicker` (newest first), `ServerVaultRow`; `CreateVaultFlow(heading:explanation:createTitle:busyTitle:error:)`; RootView `.sheet(item: $store.serverSignIn)` + `.onOpenURL`; Info.plist `CFBundleURLTypes` `halo`; Welcome button `signInToServer`; Add Vault `Server…` (`addServerVault`) and `Vault from <host>…`. Accessibility ids: serverURL, serverUseInvite, serverPlainHttpWarning, serverUsername, serverPassword, serverCode, serverSignIn, serverError, serverPassphrase, serverRecoveryInput, useRecoveryKeyInstead, serverUnlock, keyPairNotice, newServerVaultName, createServerVault, addServerVault-<shortid>, serverVaultsDone. After review: `KeyPairUnlockStep(onNoKeyPair:)`; `AppStore.serverSignInInProgress`; 100.64.0.0/10 private.

**Tests:** App gate: HaloTests 277 passed (+8: ServerAddressTests incl. CGNAT, and a link ignored while a sign-in is past its form).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index a1ee682..51720f2 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -41,6 +41,10 @@ final class AppStore {
     private(set) var vaults: [VaultStore] = []
     /// Server accounts, one per server (server spec §5.1).
     private(set) var servers: [ServerStore] = []
+    /// The Server… sheet: Add Vault, Welcome, a `halo://server` link or Sign In Again.
+    var serverSignIn: ServerSignInRequest?
+    /// The sheet is past its form (signed in, setting up): links are ignored meanwhile.
+    var serverSignInInProgress = false
     /// The open tabs; they keep running while vaults are locked.
     private(set) var sessions: SessionStore?
     private(set) var busy = false
@@ -639,6 +643,13 @@ final class AppStore {
         server(vault?.serverAccountId)
     }
 
+    /// A `halo://server` link (the invite page's "Open in Halo"): the Server… sheet,
+    /// prefilled. Other links are ignored, as is any link while a sign-in is past its form.
+    func open(_ url: URL) {
+        guard !serverSignInInProgress, let link = ServerLink.parse(url) else { return }
+        serverSignIn = ServerSignInRequest(link: link)
+    }
+
     /// Signs in to a server: the device is registered under this Mac's or iPhone's name,
     /// the refresh token goes into the Keychain, and the account starts syncing. Signing
     /// in again to the same server and user reuses its account (and resumes its vaults).
@@ -670,6 +681,9 @@ final class AppStore {
     /// the Recovery Key to confirm. Throws `.keyPairExists` when another device finished
     /// first: ask for the passphrase instead.
     func setUpKeyPair(_ server: ServerStore, passphrase: String) async throws -> String {
+        guard !busy else { throw Self.busyError }
+        busy = true
+        defer { busy = false }
         let account = server.account
         let setup = try await Task.detached { try account.setupKeyPair(passphrase: passphrase) }.value
         if !server.savePrivateKey(setup.privateKey) { message = Self.biometricsUnavailable }
@@ -736,6 +750,9 @@ final class AppStore {
     static let biometricsUnavailable =
         "Face ID / Touch ID unlock isn't available on this device; use your passphrase."
 
+    private static let busyError = HaloError.Failed(
+        kind: .unexpected, message: "Halo is busy. Try again in a moment.", retryable: true)
+
     private static let noRegistry = HaloError.Failed(
         kind: .unexpected, message: "Halo couldn't open its list of vaults.", retryable: false)
 
diff --git a/app/Halo/Resources/Halo-Info.plist b/app/Halo/Resources/Halo-Info.plist
index 8dbe0b9..7767a05 100644
--- a/app/Halo/Resources/Halo-Info.plist
+++ b/app/Halo/Resources/Halo-Info.plist
@@ -4,6 +4,17 @@
 <dict>
 	<key>HaloCloudContainer</key>
 	<string>$(HALO_ICLOUD_CONTAINER)</string>
+	<key>CFBundleURLTypes</key>
+	<array>
+		<dict>
+			<key>CFBundleURLName</key>
+			<string>com.spencermcguire.halord.server</string>
+			<key>CFBundleURLSchemes</key>
+			<array>
+				<string>halo</string>
+			</array>
+		</dict>
+	</array>
 	<key>UIBackgroundModes</key>
 	<array>
 		<string>remote-notification</string>
diff --git a/app/Halo/RootView.swift b/app/Halo/RootView.swift
index abc0a6e..d4ec701 100644
--- a/app/Halo/RootView.swift
+++ b/app/Halo/RootView.swift
@@ -7,6 +7,7 @@ struct RootView: View {
     @State private var recoveryError: String?
 
     var body: some View {
+        @Bindable var store = store
         ZStack {
             switch store.phase {
             case .loading:
@@ -45,6 +46,9 @@ struct RootView: View {
             #endif
         }
         .task { await store.start() }
+        // Signing in may turn Welcome into the library underneath: the sheet stays up.
+        .sheet(item: $store.serverSignIn) { ServerSignInSheet(request: $0) }
+        .onOpenURL { store.open($0) }
         .onChange(of: scenePhase) { _, newPhase in store.scenePhaseChanged(newPhase) }
     }
 }
diff --git a/app/Halo/Server/ServerAddress.swift b/app/Halo/Server/ServerAddress.swift
new file mode 100644
index 0000000..5cddfdd
--- /dev/null
+++ b/app/Halo/Server/ServerAddress.swift
@@ -0,0 +1,123 @@
+import Foundation
+
+/// A server address as typed in the Server… sheet (server spec §5.1 step 1): https is
+/// assumed; plain http is refused except for localhost and private addresses, where the
+/// sheet warns. Rust checks the same again when signing in.
+enum ServerAddress {
+    enum Check: Equatable {
+        /// `url` is normalized (scheme, host, port and path, no trailing slash).
+        case ok(url: String, warning: String?)
+        case refused(String)
+    }
+
+    static let plainHttpWarning =
+        "This connection isn't encrypted. Use it only on a network you trust."
+
+    static func check(_ text: String) -> Check {
+        var trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
+        guard !trimmed.isEmpty else { return .refused("Enter the server's address.") }
+        if !trimmed.contains("://") { trimmed = "https://" + trimmed }
+        guard let parts = URLComponents(string: trimmed), let scheme = parts.scheme?.lowercased(),
+              let rawHost = parts.host, !rawHost.isEmpty else {
+            return .refused("That isn't a server address.")
+        }
+        guard scheme == "https" || scheme == "http" else {
+            return .refused("Use an https:// address.")
+        }
+        let host = rawHost.trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased()
+        if scheme == "http", !isPrivate(host: host) {
+            return .refused("Use https://. Plain http:// works only for localhost and private addresses.")
+        }
+        var url = "\(scheme)://\(rawHost.lowercased())"
+        if let port = parts.port { url += ":\(port)" }
+        var path = parts.path
+        while path.hasSuffix("/") { path.removeLast() }
+        url += path
+        return .ok(url: url, warning: scheme == "http" ? plainHttpWarning : nil)
+    }
+
+    /// localhost, `.local` names, and loopback, private, link-local and carrier-grade NAT
+    /// (100.64.0.0/10, e.g. Tailscale) addresses.
+    static func isPrivate(host: String) -> Bool {
+        let host = host.lowercased()
+        if host == "localhost" || host.hasSuffix(".localhost") || host.hasSuffix(".local") { return true }
+        let octets = host.split(separator: ".", omittingEmptySubsequences: false).map { UInt8($0) }
+        if octets.count == 4, octets.allSatisfy({ $0 != nil }) {
+            let a = octets[0]!, b = octets[1]!
+            return a == 127 || a == 10 || (a == 172 && (16...31).contains(b)) || (a == 192 && b == 168)
+                || (a == 169 && b == 254) || (a == 100 && (64...127).contains(b))
+        }
+        guard host.contains(":") else { return false }
+        if host == "::1" { return true }
+        // fc00::/7 (unique local) and fe80::/10 (link-local).
+        return host.hasPrefix("fc") || host.hasPrefix("fd") || host.hasPrefix("fe8") || host.hasPrefix("fe9")
+            || host.hasPrefix("fea") || host.hasPrefix("feb")
+    }
+}
+
+/// What a link can prefill in the Server… sheet: `halo://server?url=…&user=…` (the
+/// invite page's "Open in Halo") or an invite link `https://<server>/invite/<token>`,
+/// whose username the server tells (`serverInviteInfo`).
+enum ServerLink: Equatable {
+    case signIn(url: String, username: String)
+    case invite(server: String, token: String)
+
+    static func parse(_ text: String) -> ServerLink? {
+        guard let url = URL(string: text.trimmingCharacters(in: .whitespacesAndNewlines)) else { return nil }
+        return parse(url)
+    }
+
+    static func parse(_ url: URL) -> ServerLink? {
+        guard let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
+              let scheme = parts.scheme?.lowercased() else { return nil }
+        if scheme == "halo" {
+            guard parts.host?.lowercased() == "server" else { return nil }
+            let items = parts.queryItems ?? []
+            let server = items.first { $0.name == "url" }?.value ?? ""
+            let user = items.first { $0.name == "user" }?.value ?? ""
+            guard !server.isEmpty else { return nil }
+            return .signIn(url: server, username: user)
+        }
+        guard scheme == "https" || scheme == "http", let host = parts.host, !host.isEmpty else { return nil }
+        let path = parts.path.split(separator: "/").map(String.init)
+        guard path.count >= 2, path[path.count - 2] == "invite", let token = path.last, !token.isEmpty else {
+            return nil
+        }
+        var server = "\(scheme)://\(host)"
+        if let port = parts.port { server += ":\(port)" }
+        let prefix = path.dropLast(2).joined(separator: "/")
+        if !prefix.isEmpty { server += "/\(prefix)" }
+        return .invite(server: server, token: token)
+    }
+}
+
+/// Why the Server… sheet is open, and what it starts with.
+struct ServerSignInRequest: Identifiable, Equatable {
+    enum Purpose: Equatable {
+        /// Add Vault → Server…, Welcome, or a link: then pick or create a vault.
+        case addVault
+        /// A signed-out account's Sign In Again: its vaults reopen.
+        case signInAgain(accountId: String)
+        /// Add Vault → a signed-in server: straight to its vaults (the key pair first if locked).
+        case addVaultFrom(accountId: String)
+    }
+
+    let id = UUID()
+    var url = ""
+    var username = ""
+    var purpose = Purpose.addVault
+
+    init(url: String = "", username: String = "", purpose: Purpose = .addVault) {
+        self.url = url
+        self.username = username
+        self.purpose = purpose
+    }
+
+    /// A halo://server link's prefill; an invite link leaves the URL field holding it.
+    init(link: ServerLink) {
+        switch link {
+        case .signIn(let url, let username): self.init(url: url, username: username)
+        case .invite(let server, let token): self.init(url: "\(server)/invite/\(token)")
+        }
+    }
+}
diff --git a/app/Halo/Server/ServerSignInSheet.swift b/app/Halo/Server/ServerSignInSheet.swift
new file mode 100644
index 0000000..e885675
--- /dev/null
+++ b/app/Halo/Server/ServerSignInSheet.swift
@@ -0,0 +1,489 @@
+import SwiftUI
+
+/// Add Vault → Server… (server spec §5.1): sign in, then set up the key pair (first
+/// device: a Halo passphrase and its Recovery Key) or unlock it (later devices), then pick
+/// a vault from the server or create one.
+struct ServerSignInSheet: View {
+    @Environment(AppStore.self) private var store
+    @Environment(\.dismiss) private var dismiss
+    let request: ServerSignInRequest
+
+    private enum Step: Equatable {
+        case signIn
+        case newPassphrase
+        case recoveryKey(String)
+        case passphrase
+        case vaults
+    }
+
+    @State private var step = Step.signIn
+    @State private var started = false
+    @State private var server: ServerStore?
+    /// Shown above the passphrase step (another device set the key pair up first).
+    @State private var notice: String?
+
+    var body: some View {
+        NavigationStack {
+            Group {
+                switch step {
+                case .signIn:
+                    ServerSignInForm(request: request, onCancel: { dismiss() }) { server, hasKeyPair in
+                        self.server = server
+                        if server.keyPairUnlocked {
+                            finishKeyPair()
+                        } else {
+                            step = hasKeyPair ? .passphrase : .newPassphrase
+                        }
+                    }
+                case .newPassphrase:
+                    if let server {
+                        KeyPairSetupStep(server: server, onCancel: { dismiss() }) { result in
+                            switch result {
+                            case .created(let code): step = .recoveryKey(code)
+                            case .existsElsewhere(let text):
+                                notice = text
+                                step = .passphrase
+                            }
+                        }
+                    }
+                case .recoveryKey(let code):
+                    ScrollView {
+                        RecoveryKeyConfirmation(
+                            code: code,
+                            intro: "If you forget your Halo passphrase, this code is the only way back into your server vaults. Halo can't show it again.",
+                            notice: store.message
+                        ) { finishKeyPair() }
+                        .frame(maxWidth: .infinity)
+                    }
+                case .passphrase:
+                    if let server {
+                        KeyPairUnlockStep(server: server, notice: notice, onCancel: { dismiss() },
+                                          onNoKeyPair: {
+                                              // The account has none after all: set it up here.
+                                              notice = nil
+                                              step = .newPassphrase
+                                          }) { finishKeyPair() }
+                    }
+                case .vaults:
+                    if let server {
+                        ServerVaultPicker(server: server) { dismiss() }
+                    }
+                }
+            }
+            .navigationTitle(title)
+        }
+        .interactiveDismissDisabled(step != .signIn)
+        // Past the form, a halo://server link must not replace this sheet mid-setup.
+        .onChange(of: step) { _, step in store.serverSignInInProgress = step != .signIn }
+        .onDisappear { store.serverSignInInProgress = false }
+        .onAppear {
+            guard !started else { return }
+            started = true
+            if case .addVaultFrom(let accountId) = request.purpose, let account = store.server(accountId) {
+                server = account
+                step = account.keyPairUnlocked ? .vaults : .passphrase
+            }
+        }
+        #if os(macOS)
+        .frame(minWidth: 460, minHeight: 480)
+        #endif
+    }
+
+    private var title: String {
+        switch step {
+        case .signIn: "Sign In to Server"
+        case .newPassphrase: "Halo Passphrase"
+        case .recoveryKey: "Recovery Key"
+        case .passphrase: "Unlock \(server?.host ?? "Server")"
+        case .vaults: "Server Vaults"
+        }
+    }
+
+    private func finishKeyPair() {
+        switch request.purpose {
+        case .addVault, .addVaultFrom: step = .vaults
+        case .signInAgain: dismiss()
+        }
+    }
+}
+
+/// URL, username, password and TOTP code. Links prefill the first two; an invite link
+/// in the URL field is looked up for its server and username.
+struct ServerSignInForm: View {
+    @Environment(AppStore.self) private var store
+    let request: ServerSignInRequest
+    let onCancel: () -> Void
+    let onSignedIn: (ServerStore, Bool) -> Void
+
+    @State private var url = ""
+    @State private var username = ""
+    @State private var password = ""
+    @State private var code = ""
+    @State private var working = false
+    @State private var error: String?
+    @State private var started = false
+
+    private var check: ServerAddress.Check { ServerAddress.check(url) }
+    private var invite: ServerLink? {
+        if case .invite = ServerLink.parse(url) { return ServerLink.parse(url) }
+        return nil
+    }
+
+    private var canSignIn: Bool {
+        guard case .ok = check, invite == nil else { return false }
+        return !username.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
+            && code.count >= 6 && !working
+    }
+
+    var body: some View {
+        Form {
+            Section {
+                TextField("https://halo.example.com", text: $url)
+                    .autocorrectionDisabled()
+                    #if os(iOS)
+                    .textInputAutocapitalization(.never)
+                    .keyboardType(.URL)
+                    #endif
+                    .accessibilityIdentifier("serverURL")
+                if case .invite(let server, let token) = invite {
+                    Button("Use Invite Link") { lookUp(server: server, token: token) }
+                        .disabled(working)
+                        .accessibilityIdentifier("serverUseInvite")
+                }
+            } header: {
+                Text("Server")
+            } footer: {
+                switch check {
+                case .ok(_, let warning?):
+                    Text(warning)
+                        .foregroundStyle(.orange)
+                        .accessibilityIdentifier("serverPlainHttpWarning")
+                case .refused(let text) where !url.isEmpty && invite == nil:
+                    Text(text).foregroundStyle(.red)
+                default:
+                    EmptyView()
+                }
+            }
+            Section {
+                TextField("Username", text: $username)
+                    .autocorrectionDisabled()
+                    #if os(iOS)
+                    .textInputAutocapitalization(.never)
+                    #endif
+                    .textContentType(.username)
+                    .accessibilityIdentifier("serverUsername")
+                SecureField("Password", text: $password)
+                    .textContentType(.password)
+                    .accessibilityIdentifier("serverPassword")
+                TextField("Code from your authenticator app", text: $code)
+                    .textContentType(.oneTimeCode)
+                    #if os(iOS)
+                    .keyboardType(.numberPad)
+                    #endif
+                    .onSubmit(signIn)
+                    .accessibilityIdentifier("serverCode")
+            } header: {
+                Text("Account")
+            } footer: {
+                Text("This device signs in as \u{201C}\(DeviceIdentity.name)\u{201D}.")
+            }
+            if let error {
+                Text(error)
+                    .foregroundStyle(.red)
+                    .accessibilityIdentifier("serverError")
+            }
+            Section {
+                Button(action: signIn) {
+                    if working { ProgressView() } else { Text("Sign In") }
+                }
+                .disabled(!canSignIn)
+                .accessibilityIdentifier("serverSignIn")
+                Button("Cancel", role: .cancel, action: onCancel)
+            }
+        }
+        .formStyle(.grouped)
+        .onAppear {
+            guard !started else { return }
+            started = true
+            url = request.url
+            username = request.username
+            if let account = store.server(accountId(of: request)) {
+                url = account.url
+                username = account.username
+            }
+        }
+    }
+
+    private func accountId(of request: ServerSignInRequest) -> String? {
+        switch request.purpose {
+        case .signInAgain(let id), .addVaultFrom(let id): id
+        case .addVault: nil
+        }
+    }
+
+    private func lookUp(server: String, token: String) {
+        working = true
+        error = nil
+        Task {
+            defer { working = false }
+            do {
+                let invite = try await Task.detached { try serverInviteInfo(url: server, token: token) }.value
+                url = invite.server
+                username = invite.username
+            } catch {
+                self.error = presentableMessage(error)
+            }
+        }
+    }
+
+    private func signIn() {
+        guard canSignIn, case .ok(let address, _) = check else { return }
+        working = true
+        error = nil
+        let (user, pass, totp) = (username.trimmingCharacters(in: .whitespaces), password, code)
+        Task {
+            defer { working = false }
+            do {
+                let (server, hasKeyPair) = try await store.signInToServer(
+                    url: address, username: user, password: pass, totp: totp)
+                password = ""
+                onSignedIn(server, hasKeyPair)
+            } catch {
+                code = ""
+                self.error = presentableMessage(error)
+            }
+        }
+    }
+}
+
+/// First device: a new Halo passphrase for the key pair (the new-vault screen's fields).
+struct KeyPairSetupStep: View {
+    @Environment(AppStore.self) private var store
+    let server: ServerStore
+    let onCancel: () -> Void
+    let onDone: (Result) -> Void
+    @State private var error: String?
+
+    enum Result {
+        case created(code: String)
+        /// Another device finished first (409): ask for its passphrase.
+        case existsElsewhere(String)
+    }
+
+    var body: some View {
+        CreateVaultFlow(
+            onCancel: onCancel,
+            onCreate: { _, passphrase in
+                error = nil
+                do {
+                    onDone(.created(code: try await store.setUpKeyPair(server, passphrase: passphrase)))
+                } catch let failure as HaloError where failure.kind == .keyPairExists {
+                    onDone(.existsElsewhere(failure.userMessage))
+                } catch {
+                    self.error = presentableMessage(error)
+                }
+            },
+            heading: "Choose a Halo passphrase",
+            explanation: "It unlocks your vaults on \(server.host) on every device you sign in on.",
+            createTitle: "Continue",
+            busyTitle: "Setting up your account…",
+            error: error
+        )
+    }
+}
+
+/// Later device: the Halo passphrase, or "Use Recovery Key instead".
+struct KeyPairUnlockStep: View {
+    @Environment(AppStore.self) private var store
+    let server: ServerStore
+    var notice: String?
+    let onCancel: () -> Void
+    /// `.noKeyPair`: nobody set one up yet, so this device is the first.
+    var onNoKeyPair: (() -> Void)?
+    let onDone: () -> Void
+    @State private var secret = ""
+    @State private var useRecovery = false
+    @State private var working = false
+    @State private var error: String?
+
+    var body: some View {
+        Form {
+            if let notice {
+                Text(notice).accessibilityIdentifier("keyPairNotice")
+            }
+            Section {
+                if useRecovery {
+                    TextField("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX", text: $secret)
+                        .font(.system(.body, design: .monospaced))
+                        .autocorrectionDisabled()
+                        #if os(iOS)
+                        .textInputAutocapitalization(.characters)
+                        #endif
+                        .accessibilityIdentifier("serverRecoveryInput")
+                } else {
+                    SecureField("Halo passphrase", text: $secret)
+                        .onSubmit(unlock)
+                        .accessibilityIdentifier("serverPassphrase")
+                }
+            } header: {
+                Text(useRecovery ? "Recovery Key" : "Halo passphrase")
+            } footer: {
+                Text("The passphrase you chose when you first signed in to \(server.host).")
+            }
+            Button(useRecovery ? "Use Passphrase Instead" : "Use Recovery Key Instead") {
+                useRecovery.toggle()
+                secret = ""
+                error = nil
+            }
+            .accessibilityIdentifier("useRecoveryKeyInstead")
+            if let error {
+                Text(error)
+                    .foregroundStyle(.red)
+                    .accessibilityIdentifier("serverError")
+            }
+            Section {
+                Button(action: unlock) {
+                    if working { ProgressView() } else { Text("Unlock") }
+                }
+                .disabled(secret.isEmpty || working)
+                .accessibilityIdentifier("serverUnlock")
+                Button("Cancel", role: .cancel, action: onCancel)
+            }
+        }
+        .formStyle(.grouped)
+    }
+
+    private func unlock() {
+        guard !secret.isEmpty, !working else { return }
+        working = true
+        error = nil
+        let (entered, recovery) = (secret, useRecovery)
+        Task {
+            defer { working = false }
+            do {
+                try await store.unlockKeyPair(server, secret: entered, isRecoveryKey: recovery)
+                secret = ""
+                onDone()
+            } catch let failure as HaloError where failure.kind == .noKeyPair && onNoKeyPair != nil {
+                onNoKeyPair?()
+            } catch {
+                self.error = presentableMessage(error)
+            }
+        }
+    }
+}
+
+/// Spec §5.1 step 5: add one of the account's vaults from the server, or create one.
+struct ServerVaultPicker: View {
+    @Environment(AppStore.self) private var store
+    let server: ServerStore
+    let onDone: () -> Void
+    @State private var vaults: [ServerVaultInfo]?
+    @State private var name = ""
+    @State private var working = false
+    @State private var error: String?
+
+    var body: some View {
+        Form {
+            Section {
+                TextField("Vault name", text: $name)
+                    .accessibilityIdentifier("newServerVaultName")
+                Button("Create Vault") { create() }
+                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || working)
+                    .accessibilityIdentifier("createServerVault")
+            } header: {
+                Text("New vault on \(server.host)")
+            }
+            Section("On the server") {
+                if let vaults {
+                    if vaults.isEmpty {
+                        Text("No vaults yet.").foregroundStyle(.secondary)
+                    }
+                    ForEach(vaults, id: \.vaultId) { info in
+                        ServerVaultRow(info: info, name: info.entryId.flatMap { store.vault($0)?.name }) {
+                            attach(info.vaultId)
+                        }
+                        .disabled(working)
+                    }
+                } else {
+                    ProgressView()
+                }
+            }
+            if let error {
+                Text(error)
+                    .foregroundStyle(.red)
+                    .accessibilityIdentifier("serverError")
+            }
+        }
+        .formStyle(.grouped)
+        .toolbar {
+            ToolbarItem(placement: .confirmationAction) {
+                Button("Done", action: onDone).accessibilityIdentifier("serverVaultsDone")
+            }
+        }
+        .task { await load() }
+    }
+
+    private func load() async {
+        // Newest first: the one just made on another device is at the top.
+        do { vaults = try await store.serverVaults(server).sorted { $0.createdAt > $1.createdAt } }
+        catch {
+            vaults = []
+            self.error = presentableMessage(error)
+        }
+    }
+
+    private func create() {
+        let trimmed = name.trimmingCharacters(in: .whitespaces)
+        run {
+            try await store.createServerVault(server, name: trimmed)
+            onDone()
+        }
+    }
+
+    private func attach(_ vaultId: String) {
+        run {
+            try await store.attachServerVault(server, vaultId: vaultId)
+            await load()
+        }
+    }
+
+    private func run(_ body: @escaping () async throws -> Void) {
+        working = true
+        error = nil
+        Task {
+            defer { working = false }
+            do { try await body() } catch { self.error = presentableMessage(error) }
+        }
+    }
+}
+
+/// A vault on the server. Its name is encrypted, so one not on this device shows its
+/// short id and creation date.
+struct ServerVaultRow: View {
+    let info: ServerVaultInfo
+    /// Its sidebar name, when it's on this device.
+    let name: String?
+    let onAdd: () -> Void
+
+    static func shortId(_ vaultId: String) -> String { String(vaultId.prefix(8)) }
+
+    var body: some View {
+        HStack {
+            VStack(alignment: .leading) {
+                Text(name ?? "Vault \(Self.shortId(info.vaultId))")
+                Text("Created \(Date(timeIntervalSince1970: TimeInterval(info.createdAt)).formatted(date: .abbreviated, time: .omitted))")
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+            }
+            Spacer()
+            if info.entryId != nil {
+                Text("On this device").font(.caption).foregroundStyle(.secondary)
+            } else {
+                Button("Add", action: onAdd)
+                    .buttonStyle(.borderless)
+                    .accessibilityIdentifier("addServerVault-\(Self.shortId(info.vaultId))")
+            }
+        }
+    }
+}
diff --git a/app/Halo/Sidebar/VaultSheets.swift b/app/Halo/Sidebar/VaultSheets.swift
index f4e08fc..b779efe 100644
--- a/app/Halo/Sidebar/VaultSheets.swift
+++ b/app/Halo/Sidebar/VaultSheets.swift
@@ -1,7 +1,7 @@
 import SwiftUI
 
 /// The sidebar's "+" for vaults: New Local Vault…, Join iCloud Vault… (only while there is
-/// no iCloud vault) and Restore Backup… (Replace or Keep Both when it clashes).
+/// no iCloud vault), Server… and Restore Backup… (Replace or Keep Both when it clashes).
 struct AddVaultMenu: View {
     @Environment(AppStore.self) private var store
     @State private var creating = false
@@ -20,6 +20,14 @@ struct AddVaultMenu: View {
                 }
                 .accessibilityIdentifier("joinICloudVault")
             }
+            ForEach(store.servers.filter { $0.resumed && !$0.needsSignIn }) { server in
+                Button("Vault from \(server.host)…", systemImage: "server.rack") {
+                    store.serverSignIn = ServerSignInRequest(purpose: .addVaultFrom(accountId: server.id))
+                }
+                .accessibilityIdentifier("addVaultFrom-\(server.host)")
+            }
+            Button("Server…", systemImage: "server.rack") { store.serverSignIn = ServerSignInRequest() }
+                .accessibilityIdentifier("addServerVault")
             Button("Restore Backup…", systemImage: "clock.arrow.circlepath") { picking = true }
                 .accessibilityIdentifier("restoreBackupAsVault")
         } label: {
diff --git a/app/Halo/Vault/CreateVaultFlow.swift b/app/Halo/Vault/CreateVaultFlow.swift
index fa8f68f..d6382f6 100644
--- a/app/Halo/Vault/CreateVaultFlow.swift
+++ b/app/Halo/Vault/CreateVaultFlow.swift
@@ -9,6 +9,13 @@ struct CreateVaultFlow: View {
     var onCancel: () -> Void
     /// Creates beside other vaults (name, passphrase); nil creates Welcome's first vault.
     var onCreate: ((String, String) async -> Void)?
+    /// A server account's key pair reuses this screen for its Halo passphrase.
+    var heading = "Choose a passphrase"
+    var explanation = "You'll need it on new devices and when Face ID or Touch ID isn't available."
+    var createTitle = "Create vault"
+    var busyTitle = "Creating your vault…"
+    /// The caller's own error, shown like `store.message`.
+    var error: String?
     @State private var name = ""
     @State private var passphrase = ""
     @State private var confirmation = ""
@@ -33,17 +40,17 @@ struct CreateVaultFlow: View {
                 SecureField("Confirm passphrase", text: $confirmation)
                     .accessibilityIdentifier("confirmPassphrase")
             } header: {
-                Text("Choose a passphrase")
+                Text(heading)
             } footer: {
                 if !passphrase.isEmpty && passphrase.count < 12 {
                     Text("Longer is stronger: use at least 12 characters or a few unrelated words.")
                 } else if !confirmation.isEmpty && passphrase != confirmation {
                     Text("The passphrases don't match.")
                 } else {
-                    Text("You'll need it on new devices and when Face ID or Touch ID isn't available.")
+                    Text(explanation)
                 }
             }
-            if let message = store.message {
+            if let message = error ?? store.message {
                 Text(message).foregroundStyle(.red)
             }
             Section {
@@ -56,7 +63,7 @@ struct CreateVaultFlow: View {
                         }
                     }
                 } label: {
-                    if store.busy { ProgressView() } else { Text("Create vault") }
+                    if store.busy { ProgressView() } else { Text(createTitle) }
                 }
                 .disabled(!canCreate)
                 .accessibilityIdentifier("create")
@@ -69,7 +76,7 @@ struct CreateVaultFlow: View {
             if store.busy {
                 ZStack {
                     Rectangle().fill(.regularMaterial).ignoresSafeArea()
-                    ProgressView("Creating your vault…")
+                    ProgressView(busyTitle)
                 }
             }
         }
diff --git a/app/Halo/Vault/WelcomeView.swift b/app/Halo/Vault/WelcomeView.swift
index d9b15e5..f4b07a6 100644
--- a/app/Halo/Vault/WelcomeView.swift
+++ b/app/Halo/Vault/WelcomeView.swift
@@ -38,6 +38,8 @@ struct WelcomeView: View {
                 Button("Create vault") { creating = .local }
                     .buttonStyle(.borderedProminent)
                     .accessibilityIdentifier("createVault")
+                Button("Sign in to a server") { store.serverSignIn = ServerSignInRequest() }
+                    .accessibilityIdentifier("signInToServer")
                 RestoreBackupButton(error: $restoreError)
                 if let restoreError { Text(restoreError).foregroundStyle(.red) }
                 if let message = store.message { Text(message).foregroundStyle(.red) }
diff --git a/app/HaloTests/ServerAddressTests.swift b/app/HaloTests/ServerAddressTests.swift
new file mode 100644
index 0000000..c88c9b7
--- /dev/null
+++ b/app/HaloTests/ServerAddressTests.swift
@@ -0,0 +1,87 @@
+import XCTest
+@testable import Halo
+
+final class ServerAddressTests: XCTestCase {
+    // MARK: Addresses (server spec §5.1 step 1)
+
+    func testHttpsIsAssumedAndTheAddressIsNormalized() {
+        XCTAssertEqual(ServerAddress.check("halo.example.com"), .ok(url: "https://halo.example.com", warning: nil))
+        XCTAssertEqual(ServerAddress.check(" HTTPS://Halo.Example.com:8443/halo/ "),
+                       .ok(url: "https://halo.example.com:8443/halo", warning: nil))
+    }
+
+    func testPlainHttpIsRefusedOnPublicAddresses() {
+        guard case .refused = ServerAddress.check("http://halo.example.com") else {
+            return XCTFail("a public http:// address must be refused")
+        }
+        guard case .refused = ServerAddress.check("http://8.8.8.8") else { return XCTFail("public IP") }
+        guard case .refused = ServerAddress.check("http://172.32.0.1") else { return XCTFail("outside 172.16/12") }
+        guard case .refused = ServerAddress.check("http://100.128.0.1") else { return XCTFail("outside 100.64/10") }
+        guard case .refused = ServerAddress.check("ftp://halo.example.com") else { return XCTFail("ftp") }
+        guard case .refused = ServerAddress.check("") else { return XCTFail("empty") }
+    }
+
+    func testPlainHttpOnLocalAndPrivateAddressesWarns() {
+        for address in ["http://localhost:8080", "http://127.0.0.1:8787", "http://10.0.0.5", "http://172.16.4.2",
+                        "http://172.31.255.1", "http://192.168.1.20:8080", "http://nas.local", "http://[::1]:8787",
+                        "http://[fd12::1]", "http://169.254.3.3", "http://100.64.0.1", "http://100.127.255.254:8080"] {
+            guard case .ok(_, let warning) = ServerAddress.check(address) else {
+                XCTFail("\(address) should be allowed")
+                continue
+            }
+            XCTAssertEqual(warning, ServerAddress.plainHttpWarning, address)
+        }
+        XCTAssertEqual(ServerAddress.check("http://127.0.0.1:8787/"),
+                       .ok(url: "http://127.0.0.1:8787", warning: ServerAddress.plainHttpWarning))
+    }
+
+    // MARK: Links
+
+    func testAHaloServerLinkPrefillsURLAndUsername() throws {
+        let link = try XCTUnwrap(URL(string: "halo://server?url=https%3A%2F%2Fhalo.example.com&user=ada%40home"))
+        XCTAssertEqual(ServerLink.parse(link), .signIn(url: "https://halo.example.com", username: "ada@home"))
+        let request = ServerSignInRequest(link: try XCTUnwrap(ServerLink.parse(link)))
+        XCTAssertEqual(request.url, "https://halo.example.com")
+        XCTAssertEqual(request.username, "ada@home")
+        XCTAssertEqual(request.purpose, .addVault)
+    }
+
+    func testAnInviteLinkNamesItsServerAndToken() {
+        XCTAssertEqual(ServerLink.parse("https://halo.example.com/invite/abc123"),
+                       .invite(server: "https://halo.example.com", token: "abc123"))
+        XCTAssertEqual(ServerLink.parse("http://127.0.0.1:8787/halo/invite/t0k"),
+                       .invite(server: "http://127.0.0.1:8787/halo", token: "t0k"))
+    }
+
+    func testOtherLinksAreIgnored() {
+        XCTAssertNil(ServerLink.parse("halo://vault?id=1"))
+        XCTAssertNil(ServerLink.parse("halo://server?user=ada"))
+        XCTAssertNil(ServerLink.parse("https://halo.example.com/admin"))
+        XCTAssertNil(ServerLink.parse("not a link"))
+    }
+
+    @MainActor
+    func testOpeningALinkShowsTheServerSheet() throws {
+        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
+        store.open(try XCTUnwrap(URL(string: "halo://server?url=http%3A%2F%2F127.0.0.1%3A8787&user=ada")))
+        XCTAssertEqual(store.serverSignIn?.url, "http://127.0.0.1:8787")
+        XCTAssertEqual(store.serverSignIn?.username, "ada")
+        store.serverSignIn = nil
+        store.open(try XCTUnwrap(URL(string: "https://example.com/elsewhere")))
+        XCTAssertNil(store.serverSignIn)
+    }
+
+    /// A link arriving while a sign-in is setting up the key pair doesn't replace the sheet.
+    @MainActor
+    func testALinkIsIgnoredWhileASignInIsPastItsForm() throws {
+        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
+        store.serverSignIn = ServerSignInRequest(url: "https://a.example.com", username: "ada")
+        let shown = store.serverSignIn?.id
+        store.serverSignInInProgress = true
+        store.open(try XCTUnwrap(URL(string: "halo://server?url=https%3A%2F%2Fb.example.com&user=bob")))
+        XCTAssertEqual(store.serverSignIn?.id, shown)
+        store.serverSignInInProgress = false
+        store.open(try XCTUnwrap(URL(string: "halo://server?url=https%3A%2F%2Fb.example.com&user=bob")))
+        XCTAssertEqual(store.serverSignIn?.username, "bob")
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/AppStore.swift app/Halo/Resources/Halo-Info.plist app/Halo/RootView.swift app/Halo/Server/ServerAddress.swift app/Halo/Server/ServerSignInSheet.swift app/Halo/Sidebar/VaultSheets.swift app/Halo/Vault/CreateVaultFlow.swift app/Halo/Vault/WelcomeView.swift app/HaloTests/ServerAddressTests.swift
git commit -m "$(cat <<'MSG'
feat(app): add the Server sign-in sheet, halo://server links and key pair screens

Add Vault > Server... (and Welcome's "Sign in to a server") opens
ServerSignInSheet: URL, username, password and TOTP code, with the device named
after the Mac or iPhone. ServerAddress assumes https, refuses plain http except
on localhost, .local and private addresses (where it warns), and normalizes the
URL. ServerLink parses halo://server?url=&user= (registered as the app's URL
scheme; RootView's onOpenURL prefills the sheet) and invite links, which
serverInviteInfo turns into server and username.

After signing in: the first device chooses a Halo passphrase on the new-vault
screen (CreateVaultFlow gains labels) and confirms the Recovery Key; a 409 from
another device falls through to the passphrase screen, which also offers "Use
Recovery Key Instead". Then the vault picker adds one of the account's vaults
or creates one. Add Vault lists "Vault from <host>..." for signed-in servers.

A key pair the server doesn't have after all (.noKeyPair) goes to the setup
screen; links are ignored while the sheet is past its form; 100.64.0.0/10
counts as private.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 3: feat(app): show server vaults' kind and status, sign-in again and vaults gone from the server

**Files:**
- Modify: `app/Halo/Core/AppStore.swift`
- Modify: `app/Halo/Core/ServerStore.swift`
- Modify: `app/Halo/Core/VaultStore.swift`
- Create: `app/Halo/Server/ServerBanners.swift`
- Modify: `app/Halo/Server/ServerSignInSheet.swift`
- Create: `app/Halo/Server/ServerStatusSummary.swift`
- Modify: `app/Halo/Settings/SettingsView.swift`
- Modify: `app/Halo/Sidebar/BannerSection.swift`
- Modify: `app/Halo/Sidebar/VaultSection.swift`
- Modify: `app/Halo/Sidebar/VaultSheets.swift`
- Modify: `app/Halo/Vault/LockView.swift`
- Create: `app/HaloTests/ServerStatusTests.swift`

**Interfaces:**
- Consumes: `ServerStatus` (`.synced`, `.syncing`, `.offline(host:)`, `.signedOut`, `.updateRequired`, `.error(message:)`), listener `vaultGone`. Produces: `struct ServerStatusSummary { title, symbol, tone: SyncSummary.Tone, needsSignIn; init?(_ status: ServerStatus?) }`; `enum VaultKindLabel { symbol(_:), name(_:) }`; `ServerStore.isSignedOut`; `RemovalCheck.server(host:gone:unsent:)`, `RemovalCheck.unsentWarning(_:reaching:)`, `VaultStore.unsentToServer`; `ServerBanners(vault:server:)` (Sign In Again…, vault gone with Export or Remove…); `AppStore.openLockedVaults(of:) async`; VaultHeader shows kind and status; LockView `lockSignInAgain-<host>`; VaultUnlockSheet explains the Halo passphrase; Settings hides Change Passphrase / Regenerate Recovery Key for server vaults. Ids: serverSignedOut-<name>, signInAgain-<name>, vaultGone-<name>, removeGoneVault-<name>.

**Tests:** App gate: HaloTests 281 passed (+4: ServerStatusTests — status copy and tone, kind label, server removal check, unsent changes ask first).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index 51720f2..7eeabe0 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -704,8 +704,15 @@ final class AppStore {
         if !server.savePrivateKey(handoff) { message = Self.biometricsUnavailable }
         passphrases.record(server.id)
         server.refresh()
+        await openLockedVaults(of: server)
+    }
+
+    /// Opens every locked vault of `server` from its grant (the key pair is unlocked): after
+    /// unlocking the key pair, or signing in again while it stayed unlocked.
+    func openLockedVaults(of server: ServerStore) async {
+        guard server.keyPairUnlocked else { return }
         for vault in vaults where vault.serverAccountId == server.id && vault.phase == .locked {
-            do { try await vault.unlock(fromGrantOf: account) }
+            do { try await vault.unlock(fromGrantOf: server.account) }
             catch { vault.message = presentableMessage(error) }
         }
         derivePhase()
diff --git a/app/Halo/Core/ServerStore.swift b/app/Halo/Core/ServerStore.swift
index 9be774e..bb4c5bd 100644
--- a/app/Halo/Core/ServerStore.swift
+++ b/app/Halo/Core/ServerStore.swift
@@ -60,7 +60,7 @@ final class ServerStore: Identifiable {
     private(set) var vaultStatuses: [String: ServerStatus] = [:]
     /// Resumed or signed in during this launch.
     private(set) var resumed = false
-    /// There was no refresh token, or the server refused it: "Sign in again".
+    /// There was no refresh token, or this device signed out: "Sign in again".
     private(set) var needsSignIn = false
 
     @ObservationIgnored let account: ServerAccount
@@ -94,6 +94,8 @@ final class ServerStore: Identifiable {
     }
 
     var host: String { info.host }
+    /// No token, a sign-out here, or a session the server refused (revoked, disabled, idle).
+    var isSignedOut: Bool { needsSignIn || (resumed && status == .signedOut) }
     var url: String { info.url }
     var username: String { info.username }
     var keyPairUnlocked: Bool { info.keyPairUnlocked }
@@ -118,7 +120,6 @@ final class ServerStore: Identifiable {
         status = account.status()
         // While a session is live, `info` carries the server's setting (nil = off).
         if resumed, status != .signedOut { passphrases.recordPeriod(id, everyDays: info.passphraseEveryDays) }
-        if resumed { needsSignIn = status == .signedOut }
         for entry in Array(vaultStatuses.keys) { vaultStatuses[entry] = account.vaultStatus(entryId: entry) }
         onStatusChange?()
     }
diff --git a/app/Halo/Core/VaultStore.swift b/app/Halo/Core/VaultStore.swift
index a208f81..1beca52 100644
--- a/app/Halo/Core/VaultStore.swift
+++ b/app/Halo/Core/VaultStore.swift
@@ -8,6 +8,9 @@ enum RemovalCheck: Equatable {
     /// The iCloud vault, with the changes made here that haven't reached iCloud yet
     /// (nil when Halo can't tell). Its other data stays in iCloud.
     case iCloud(unsent: Int?)
+    /// A server vault: the server keeps it, unless the server deleted it (`gone`), but not
+    /// the changes made here that haven't reached it yet (nil when Halo can't tell).
+    case server(host: String, gone: Bool, unsent: Int?)
 
     /// Removing deletes something only this device has: the sheet offers Export Backup…
     /// and asks for the vault's name to be typed.
@@ -15,17 +18,29 @@ enum RemovalCheck: Equatable {
         switch self {
         case .local: true
         case .iCloud(let unsent): unsent != 0
+        case .server(_, let gone, let unsent): gone || unsent != 0
         }
     }
 
-    /// For the iCloud vault, what removing would lose.
+    /// For the iCloud vault and server vaults, what removing would lose. A server vault the
+    /// server deleted says so itself.
     var warning: String? {
         switch self {
-        case .local, .iCloud(0): nil
-        case .iCloud(nil):
-            "Halo can't tell whether the changes made on this device reached iCloud. Removing deletes any that haven't."
-        case .iCloud(1): "1 change made on this device hasn't reached iCloud yet. Removing deletes it."
-        case .iCloud(let count?): "\(count) changes made on this device haven't reached iCloud yet. Removing deletes them."
+        case .local: nil
+        case .iCloud(let unsent): Self.unsentWarning(unsent, reaching: "iCloud")
+        case .server(_, true, _): nil
+        case .server(let host, false, let unsent): Self.unsentWarning(unsent, reaching: host)
+        }
+    }
+
+    /// "*n* changes made on this device haven't reached *place* yet…"; nil for none.
+    static func unsentWarning(_ unsent: Int?, reaching place: String) -> String? {
+        switch unsent {
+        case 0: nil
+        case nil:
+            "Halo can't tell whether the changes made on this device reached \(place). Removing deletes any that haven't."
+        case 1: "1 change made on this device hasn't reached \(place) yet. Removing deletes it."
+        case let count?: "\(count) changes made on this device haven't reached \(place) yet. Removing deletes them."
         }
     }
 }
@@ -262,7 +277,16 @@ final class VaultStore: Identifiable {
     /// What removing this vault from the device would lose. Reads the sync status as last
     /// refreshed (`sync?.refresh()` first for a fresh count). With sync off nothing is
     /// queued, so what this device has may not be in iCloud: that counts as unknown.
+    /// A server vault's changes not yet pushed (nil when Halo can't tell).
+    var unsentToServer: Int? {
+        guard isServer, let core, let status = try? core.sync().status() else { return nil }
+        return Int(status.pending)
+    }
+
     var removalCheck: RemovalCheck {
+        if case .server(let url, _) = entry.kind {
+            return .server(host: URL(string: url)?.host() ?? url, gone: gone, unsent: unsentToServer)
+        }
         guard isICloud else { return .local }
         guard let status = sync?.status, status.phase != .off else { return .iCloud(unsent: nil) }
         return .iCloud(unsent: Int(status.pending))
diff --git a/app/Halo/Server/ServerBanners.swift b/app/Halo/Server/ServerBanners.swift
new file mode 100644
index 0000000..1bcd023
--- /dev/null
+++ b/app/Halo/Server/ServerBanners.swift
@@ -0,0 +1,43 @@
+import SwiftUI
+
+/// A server vault's banners (server spec §5.3): signed out, with Sign In Again; and a vault
+/// the server deleted (or whose access was removed), with its export and removal.
+struct ServerBanners: View {
+    @Environment(AppStore.self) private var store
+    let vault: VaultStore
+    let server: ServerStore
+    @State private var removing = false
+
+    var body: some View {
+        if server.isSignedOut {
+            VStack(alignment: .leading, spacing: 6) {
+                Label("Signed out of \(server.host)", systemImage: "person.crop.circle.badge.xmark")
+                    .foregroundStyle(.orange)
+                Text("Changes made here are kept and sent after you sign in.")
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+                Button("Sign In Again…") {
+                    store.serverSignIn = ServerSignInRequest(purpose: .signInAgain(accountId: server.id))
+                }
+                .buttonStyle(.borderless)
+                .accessibilityIdentifier("signInAgain-\(vault.name)")
+            }
+            .accessibilityIdentifier("serverSignedOut-\(vault.name)")
+        }
+        if vault.gone {
+            VStack(alignment: .leading, spacing: 6) {
+                Label("\(vault.name) was deleted on \(server.host), or your access to it was removed.",
+                      systemImage: "exclamationmark.triangle")
+                    .foregroundStyle(.orange)
+                    .accessibilityIdentifier("vaultGone-\(vault.name)")
+                Text("It no longer syncs. Export a backup if you need what's in it, then remove it from this device.")
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+                Button("Export or Remove…") { removing = true }
+                    .buttonStyle(.borderless)
+                    .accessibilityIdentifier("removeGoneVault-\(vault.name)")
+            }
+            .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
+        }
+    }
+}
diff --git a/app/Halo/Server/ServerSignInSheet.swift b/app/Halo/Server/ServerSignInSheet.swift
index e885675..53ccc02 100644
--- a/app/Halo/Server/ServerSignInSheet.swift
+++ b/app/Halo/Server/ServerSignInSheet.swift
@@ -102,7 +102,10 @@ struct ServerSignInSheet: View {
     private func finishKeyPair() {
         switch request.purpose {
         case .addVault, .addVaultFrom: step = .vaults
-        case .signInAgain: dismiss()
+        case .signInAgain:
+            // A refused session locked the vaults while the key pair stayed unlocked.
+            if let server { Task { await store.openLockedVaults(of: server) } }
+            dismiss()
         }
     }
 }
diff --git a/app/Halo/Server/ServerStatusSummary.swift b/app/Halo/Server/ServerStatusSummary.swift
new file mode 100644
index 0000000..fa71074
--- /dev/null
+++ b/app/Halo/Server/ServerStatusSummary.swift
@@ -0,0 +1,56 @@
+import Foundation
+
+/// How a server vault's sync reads to a person (server spec §5.2, §5.3): one line, a
+/// symbol and a tone, like iCloud's `SyncSummary`.
+struct ServerStatusSummary: Equatable {
+    let title: String
+    let symbol: String
+    let tone: SyncSummary.Tone
+    /// Signed out: the section offers Sign In Again.
+    let needsSignIn: Bool
+
+    /// Nil before the account was resumed (its vaults are locked and nothing syncs yet).
+    init?(_ status: ServerStatus?) {
+        guard let status else { return nil }
+        switch status {
+        case .synced:
+            self.init("Synced", "checkmark.circle", .normal)
+        case .syncing:
+            self.init("Syncing", "arrow.triangle.2.circlepath", .working)
+        case .offline(let host):
+            self.init("Can't reach \(host)", "wifi.slash", .attention)
+        case .signedOut:
+            self.init("Signed out", "person.crop.circle.badge.xmark", .problem, needsSignIn: true)
+        case .updateRequired:
+            self.init("Update Halo to keep syncing", "arrow.up.circle", .attention)
+        case .error(let message):
+            self.init(message, "exclamationmark.triangle", .problem)
+        }
+    }
+
+    private init(_ title: String, _ symbol: String, _ tone: SyncSummary.Tone, needsSignIn: Bool = false) {
+        self.title = title
+        self.symbol = symbol
+        self.tone = tone
+        self.needsSignIn = needsSignIn
+    }
+}
+
+/// A vault's kind as the sidebar shows it: a symbol and a spoken / hover name.
+enum VaultKindLabel {
+    static func symbol(_ kind: VaultKind) -> String {
+        switch kind {
+        case .icloud: "icloud"
+        case .local: "internaldrive"
+        case .server: "server.rack"
+        }
+    }
+
+    static func name(_ kind: VaultKind) -> String {
+        switch kind {
+        case .icloud: "iCloud vault"
+        case .local: "Local vault"
+        case .server(let url, _): "Server vault on \(URL(string: url)?.host() ?? url)"
+        }
+    }
+}
diff --git a/app/Halo/Settings/SettingsView.swift b/app/Halo/Settings/SettingsView.swift
index d87c310..55970b6 100644
--- a/app/Halo/Settings/SettingsView.swift
+++ b/app/Halo/Settings/SettingsView.swift
@@ -30,12 +30,18 @@ struct SettingsView: View {
                         }
                         .accessibilityIdentifier("settingsVaultPicker")
                     }
-                    NavigationLink("Change Passphrase") { ChangePassphraseView(vaultId: vaultId) }
-                        .disabled(!vaultUnlocked)
-                        .accessibilityIdentifier("changePassphrase")
-                    NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView(vaultId: vaultId) }
-                        .disabled(!vaultUnlocked)
-                        .accessibilityIdentifier("regenerateRecovery")
+                    if let server = store.server(of: vault) {
+                        // No passphrase of its own: the account's key pair opens it.
+                        Text("\(vault?.name ?? "This vault") opens with your Halo passphrase for \(server.host).")
+                            .foregroundStyle(.secondary)
+                    } else {
+                        NavigationLink("Change Passphrase") { ChangePassphraseView(vaultId: vaultId) }
+                            .disabled(!vaultUnlocked)
+                            .accessibilityIdentifier("changePassphrase")
+                        NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView(vaultId: vaultId) }
+                            .disabled(!vaultUnlocked)
+                            .accessibilityIdentifier("regenerateRecovery")
+                    }
                 }
                 if let sync = store.sync {
                     SyncSettingsSection(sync: sync)
diff --git a/app/Halo/Sidebar/BannerSection.swift b/app/Halo/Sidebar/BannerSection.swift
index b441586..fad39f8 100644
--- a/app/Halo/Sidebar/BannerSection.swift
+++ b/app/Halo/Sidebar/BannerSection.swift
@@ -1,8 +1,10 @@
 import SwiftUI
 
-/// A vault's banners, as rows at the top of its section: sync paused (iCloud), items that
-/// couldn't be read or need a newer Halo, the last command error and the vault's notice.
+/// A vault's banners, as rows at the top of its section: sync paused (iCloud), a server
+/// vault's sign-out or removal on the server, items that couldn't be read or need a newer
+/// Halo, the last command error and the vault's notice.
 struct VaultBanners: View {
+    @Environment(AppStore.self) private var store
     let vault: VaultStore
     @State private var choosingVault = false
 
@@ -13,6 +15,9 @@ struct VaultBanners: View {
             if let sync = vault.sync, case .paused = sync.status?.phase {
                 SyncBanners(sync: sync) { choosingVault = true }
             }
+            if let server = store.server(of: vault) {
+                ServerBanners(vault: vault, server: server)
+            }
             if status.quarantined > 0 {
                 HStack {
                     Label("\(status.quarantined) items couldn't be read", systemImage: "exclamationmark.triangle")
diff --git a/app/Halo/Sidebar/VaultSection.swift b/app/Halo/Sidebar/VaultSection.swift
index 8cf0707..6bb70d0 100644
--- a/app/Halo/Sidebar/VaultSection.swift
+++ b/app/Halo/Sidebar/VaultSection.swift
@@ -81,8 +81,8 @@ struct VaultContents: View {
     }
 }
 
-/// The section header: name, kind and, for iCloud, sync's status. Drag it onto another
-/// header to reorder vaults.
+/// The section header: name, kind and, for iCloud and server vaults, sync's status. Drag
+/// it onto another header to reorder vaults.
 struct VaultHeader: View {
     @Environment(AppStore.self) private var store
     let vault: VaultStore
@@ -92,9 +92,15 @@ struct VaultHeader: View {
 
     var body: some View {
         HStack(spacing: 6) {
-            Image(systemName: vault.isICloud ? "icloud" : "internaldrive")
-                .accessibilityHidden(true)
+            Image(systemName: VaultKindLabel.symbol(vault.entry.kind))
+                .accessibilityLabel(VaultKindLabel.name(vault.entry.kind))
             Text(vault.name)
+            if let server = store.server(of: vault), let summary = ServerStatusSummary(server.status(ofVault: vault.id)) {
+                Text(summary.title)
+                    .font(.caption2)
+                    .foregroundStyle(summary.tone.color)
+                    .lineLimit(1)
+            }
             if let sync = vault.sync, sync.isOn {
                 let summary = SyncSummary(
                     status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
@@ -104,6 +110,7 @@ struct VaultHeader: View {
                     .lineLimit(1)
             }
         }
+        .help(VaultKindLabel.name(vault.entry.kind))
         .accessibilityElement(children: .combine)
         .accessibilityIdentifier("vaultHeader-\(vault.name)")
         .draggable("halo-vault:\(vault.id)")
@@ -141,7 +148,8 @@ struct VaultHeader: View {
     }
 }
 
-/// A locked vault's section: Unlock (Face ID / Touch ID for every vault) or its passphrase.
+/// A locked vault's section: Unlock (Face ID / Touch ID for every vault) or its passphrase
+/// (a server vault's: its account's Halo passphrase).
 struct LockedVaultRow: View {
     @Environment(AppStore.self) private var store
     let vault: VaultStore
@@ -213,6 +221,11 @@ struct VaultUnlockSheet: View {
                         .onSubmit(submit)
                         .accessibilityIdentifier("vaultPassphrase")
                 }
+                if let server = store.server(of: vault) {
+                    Text("Server vaults open with your Halo passphrase for \(server.host), and every vault from there unlocks with it.")
+                        .font(.footnote)
+                        .foregroundStyle(.secondary)
+                }
                 if let message = vault.message {
                     Text(message).foregroundStyle(.red)
                 }
diff --git a/app/Halo/Sidebar/VaultSheets.swift b/app/Halo/Sidebar/VaultSheets.swift
index b779efe..b7d811b 100644
--- a/app/Halo/Sidebar/VaultSheets.swift
+++ b/app/Halo/Sidebar/VaultSheets.swift
@@ -168,7 +168,19 @@ struct RemoveVaultSheet: View {
     var body: some View {
         NavigationStack {
             Form {
-                if vault.isICloud {
+                if vault.isServer {
+                    let host = store.server(of: vault)?.host ?? "the server"
+                    if vault.gone {
+                        Text("This deletes \(vault.name) and everything in it from this device. \(host) no longer has it: export a backup first if you might need it.")
+                    } else {
+                        Text("\(vault.name) is removed from this device only. Its data stays on \(host), and you can add it again.")
+                        if let warning = check.warning {
+                            Text(warning)
+                                .foregroundStyle(.orange)
+                                .accessibilityIdentifier("removeVaultUnsent")
+                        }
+                    }
+                } else if vault.isICloud {
                     Text("\(vault.name) is removed from this device only. Its data stays in iCloud, and you can join it again.")
                     if let warning = check.warning {
                         Text(warning)
diff --git a/app/Halo/Vault/LockView.swift b/app/Halo/Vault/LockView.swift
index 7879a8d..36915fe 100644
--- a/app/Halo/Vault/LockView.swift
+++ b/app/Halo/Vault/LockView.swift
@@ -69,6 +69,16 @@ struct LockView: View {
                     .foregroundStyle(.red)
                     .multilineTextAlignment(.center)
             }
+            // A signed-out server's vaults stay locked until it's signed in to again.
+            ForEach(store.servers.filter(\.isSignedOut)) { server in
+                VStack(spacing: 4) {
+                    Text("Signed out of \(server.host)").font(.callout).foregroundStyle(.secondary)
+                    Button("Sign In Again…") {
+                        store.serverSignIn = ServerSignInRequest(purpose: .signInAgain(accountId: server.id))
+                    }
+                    .accessibilityIdentifier("lockSignInAgain-\(server.host)")
+                }
+            }
         }
         .padding(32)
         .frame(maxWidth: 520)
diff --git a/app/HaloTests/ServerStatusTests.swift b/app/HaloTests/ServerStatusTests.swift
new file mode 100644
index 0000000..17f5cb5
--- /dev/null
+++ b/app/HaloTests/ServerStatusTests.swift
@@ -0,0 +1,50 @@
+import XCTest
+@testable import Halo
+
+final class ServerStatusTests: XCTestCase {
+    /// Server spec §5.2's five statuses, plus a local problem.
+    func testEachStatusReadsAsTheSpecSays() {
+        XCTAssertNil(ServerStatusSummary(nil), "nothing before the account resumed")
+        XCTAssertEqual(ServerStatusSummary(.synced)?.title, "Synced")
+        XCTAssertEqual(ServerStatusSummary(.syncing)?.title, "Syncing")
+        XCTAssertEqual(ServerStatusSummary(.syncing)?.tone, .working)
+        XCTAssertEqual(ServerStatusSummary(.offline(host: "halo.example.com"))?.title, "Can't reach halo.example.com")
+        XCTAssertEqual(ServerStatusSummary(.signedOut)?.title, "Signed out")
+        XCTAssertEqual(ServerStatusSummary(.signedOut)?.needsSignIn, true)
+        XCTAssertEqual(ServerStatusSummary(.synced)?.needsSignIn, false)
+        XCTAssertEqual(ServerStatusSummary(.updateRequired)?.title, "Update Halo to keep syncing")
+        XCTAssertEqual(ServerStatusSummary(.error(message: "The Keychain refused the sign-in."))?.title,
+                       "The Keychain refused the sign-in.")
+        XCTAssertEqual(ServerStatusSummary(.error(message: "x"))?.tone, .problem)
+    }
+
+    func testTheKindShowsInTheHeader() {
+        XCTAssertEqual(VaultKindLabel.symbol(.server(url: "https://halo.example.com", accountId: "u")), "server.rack")
+        XCTAssertEqual(VaultKindLabel.name(.server(url: "https://halo.example.com:8443", accountId: "u")),
+                       "Server vault on halo.example.com")
+        XCTAssertEqual(VaultKindLabel.name(.icloud), "iCloud vault")
+        XCTAssertEqual(VaultKindLabel.symbol(.local), "internaldrive")
+    }
+
+    /// A server vault leaves this device without questions, unless the server deleted it:
+    /// then this device has the only copy.
+    func testRemovingAServerVaultAsksOnlyWhenItIsGone() {
+        XCTAssertFalse(RemovalCheck.server(host: "h", gone: false, unsent: 0).needsConfirmation)
+        XCTAssertNil(RemovalCheck.server(host: "h", gone: false, unsent: 0).warning)
+        XCTAssertTrue(RemovalCheck.server(host: "h", gone: true, unsent: 0).needsConfirmation)
+        XCTAssertNil(RemovalCheck.server(host: "h", gone: true, unsent: 3).warning)
+    }
+
+    /// Changes made here that haven't been pushed are lost with the local copy: ask first.
+    func testUnsentChangesToTheServerAskFirst() {
+        let check = RemovalCheck.server(host: "halo.example.com", gone: false, unsent: 2)
+        XCTAssertTrue(check.needsConfirmation)
+        XCTAssertEqual(check.warning,
+                       "2 changes made on this device haven't reached halo.example.com yet. Removing deletes them.")
+        XCTAssertEqual(RemovalCheck.server(host: "h", gone: false, unsent: 1).warning,
+                       "1 change made on this device hasn't reached h yet. Removing deletes it.")
+        XCTAssertTrue(RemovalCheck.server(host: "h", gone: false, unsent: nil).needsConfirmation)
+        XCTAssertEqual(RemovalCheck.iCloud(unsent: 1).warning,
+                       "1 change made on this device hasn't reached iCloud yet. Removing deletes it.", "unchanged")
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/AppStore.swift app/Halo/Core/ServerStore.swift app/Halo/Core/VaultStore.swift app/Halo/Server/ServerBanners.swift app/Halo/Server/ServerSignInSheet.swift app/Halo/Server/ServerStatusSummary.swift app/Halo/Settings/SettingsView.swift app/Halo/Sidebar/BannerSection.swift app/Halo/Sidebar/VaultSection.swift app/Halo/Sidebar/VaultSheets.swift app/Halo/Vault/LockView.swift app/HaloTests/ServerStatusTests.swift
git commit -m "$(cat <<'MSG'
feat(app): show server vaults' kind and status, sign-in again and vaults gone from the server

Each server vault keeps its sidebar section like other vaults. The header shows
the kind (server.rack, "Server vault on <host>") and ServerStatusSummary's
line: Synced, Syncing, Can't reach <host>, Signed out, Update Halo to keep
syncing, or a local error's message. ServerStore.isSignedOut covers a missing
token, a sign-out here and a refused session; the section's banner and the
lock screen then offer Sign In Again..., which reopens the vaults with the Halo
passphrase (or from the grant when the key pair stayed unlocked:
openLockedVaults). A vault the server deleted (vaultGone) says so and offers
Export or Remove...; RemovalCheck.server asks for the typed name only then.
Unlock with Passphrase... on a server vault explains it takes the Halo
passphrase; Settings hides Change Passphrase / Regenerate Recovery Key for it.

Removing a server vault asks first when changes made here haven't reached
the server (RemovalCheck.server(host:gone:unsent:)).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 4: feat(app): add the Server Account sheet

**Files:**
- Modify: `app/Halo/Core/AppStore.swift`
- Create: `app/Halo/Server/ServerAccountSheet.swift`
- Modify: `app/Halo/Settings/SettingsView.swift`
- Modify: `app/Halo/Sidebar/VaultSection.swift`
- Create: `app/HaloTests/ServerAccountTests.swift`

**Interfaces:**
- Consumes: `ServerAccount.renameDevice(name:)`, `.changePassword(current:new:totp:)`, `.changePassphrase(old:new:)`, `.signOut() -> Bool`, `VaultRegistry.removeServerAccount(accountId:)`. Produces: `AppStore.renameDevice(_:to:)`, `.changeServerPassword(_:current:new:totp:)`, `.changeHaloPassphrase(_:old:new:)`, `.signOutOfServer(_:) async -> Bool` (@discardableResult), `.removeLocalCopies(of:) async`, `.removeServerAccount(_:) async throws`, `static signOutNotice(host:revoked:) -> String`; views `ServerAccountSheet(server:)`, `ServerAccountView(server:)`, `ChangeServerPasswordView`, `ChangeHaloPassphraseView`; header menu `Server Account…` (`serverAccount`), Settings ▸ Servers (`serverAccount-<host>`). Ids: deviceName, renameDevice, changeServerPassword, changeHaloPassphrase, serverSignOut, confirmServerSignOut, removeLocalCopies, confirmRemoveLocalCopies, removeServerAccount, serverAccountNotice, serverAccountError, serverAccountDone, accountSignInAgain. After review: sign-out and removal stop token saving first; Remove Local Copies… states the unsent count.

**Tests:** App gate: HaloTests 282 passed (+1, server: rename, a real Halo passphrase change — old fails .wrongPassphrase, new opens, changed back — sign out keeps the copy and deletes the items, .inUse until Remove Local Copies, then Welcome).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index 7eeabe0..cf4c2cc 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -741,6 +741,78 @@ final class AppStore {
         return try adopt(entry)
     }
 
+    // MARK: Server Account sheet (server spec §5.2)
+
+    /// The name the server's web admin shows for this device.
+    func renameDevice(_ server: ServerStore, to name: String) async throws {
+        let account = server.account
+        let trimmed = name.trimmingCharacters(in: .whitespaces)
+        try await Task.detached { try account.renameDevice(name: trimmed) }.value
+    }
+
+    /// Needs a fresh TOTP code.
+    func changeServerPassword(_ server: ServerStore, current: String, new: String, totp: String) async throws {
+        let account = server.account
+        try await Task.detached { try account.changePassword(current: current, new: new, totp: totp) }.value
+    }
+
+    /// Re-wraps the key pair under a new Halo passphrase on the server. The private key, and
+    /// so its Keychain item and every vault, stay the same.
+    func changeHaloPassphrase(_ server: ServerStore, old: String, new: String) async throws {
+        let account = server.account
+        try await Task.detached { try account.changePassphrase(old: old, new: new) }.value
+        passphrases.record(server.id)
+    }
+
+    /// Sign Out of This Device: sync stops, the key pair is forgotten and the server's vaults
+    /// lock (their local copies stay); the account's Keychain items go. Returns whether the
+    /// server also revoked the device (false: offline or refused).
+    @discardableResult
+    func signOutOfServer(_ server: ServerStore) async -> Bool {
+        let account = server.account
+        // First, so a rotation racing the sign-out can't put the token back.
+        server.stopSavingTokens()
+        let revoked = await Task.detached { account.signOut() }.value
+        server.deleteKeychainItems()
+        passphrases.forget(server.id)
+        server.markSignedOut()
+        for vault in vaults where vault.serverAccountId == server.id {
+            vault.refreshPhase()
+            if workspace.sheet?.vault == vault.id { workspace.sheet = nil }
+        }
+        derivePhase()
+        // Every vault locked: the lock screen says what happened.
+        if phase == .locked { message = Self.signOutNotice(host: server.host, revoked: revoked) }
+        return revoked
+    }
+
+    static func signOutNotice(host: String, revoked: Bool) -> String {
+        revoked
+            ? "Signed out of \(host). It no longer accepts this device."
+            : "Signed out on this device. \(host) couldn't be told: an admin can revoke this device in its web admin."
+    }
+
+    /// "Remove local copies" after a sign-out: each of the server's vaults leaves this
+    /// device (its sync stops first); the server keeps them.
+    func removeLocalCopies(of server: ServerStore) async {
+        for vault in vaults where vault.serverAccountId == server.id {
+            await removeVault(vault.id)
+        }
+    }
+
+    /// Forgets the account (revoking a still signed-in device first, best effort). Refused
+    /// (`.inUse`) while any of its vaults is on this device.
+    func removeServerAccount(_ server: ServerStore) async throws {
+        guard let registry else { throw Self.noRegistry }
+        let accountId = server.id
+        try await Task.detached { try registry.removeServerAccount(accountId: accountId) }.value
+        server.stopSavingTokens()
+        server.account.setListener(listener: nil)
+        server.deleteKeychainItems()
+        passphrases.forget(accountId)
+        servers.removeAll { $0.id == accountId }
+    }
+
     /// A registry entry Rust just made: its section, then the app's phase.
     private func adopt(_ entry: VaultEntry) throws -> VaultStore {
         guard let registry else { throw Self.noRegistry }
diff --git a/app/Halo/Server/ServerAccountSheet.swift b/app/Halo/Server/ServerAccountSheet.swift
new file mode 100644
index 0000000..dafb55b
--- /dev/null
+++ b/app/Halo/Server/ServerAccountSheet.swift
@@ -0,0 +1,233 @@
+import SwiftUI
+
+/// Server Account… from a server vault's header.
+struct ServerAccountSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let server: ServerStore
+
+    var body: some View {
+        NavigationStack {
+            ServerAccountView(server: server)
+                .toolbar {
+                    ToolbarItem(placement: .confirmationAction) {
+                        Button("Done") { dismiss() }.accessibilityIdentifier("serverAccountDone")
+                    }
+                }
+        }
+        #if os(macOS)
+        .frame(minWidth: 460, minHeight: 520)
+        #endif
+    }
+}
+
+/// Server Account (server spec §5.2), in its sheet or Settings: the account, this device's
+/// name, the password and Halo passphrase, signing this device out (its vaults lock; local
+/// copies stay, and can be removed) and removing the account once none of its vaults are here.
+struct ServerAccountView: View {
+    @Environment(AppStore.self) private var store
+    @Environment(\.dismiss) private var dismiss
+    let server: ServerStore
+    @State private var deviceName = DeviceIdentity.name
+    @State private var error: String?
+    @State private var notice: String?
+    @State private var confirmingSignOut = false
+    @State private var confirmingRemoveCopies = false
+
+    private var localVaults: [VaultStore] { store.vaults.filter { $0.serverAccountId == server.id } }
+
+    /// Changes made here that the local copies would take with them (nil: can't tell).
+    private var unsentToServer: Int? {
+        let counts = localVaults.map(\.unsentToServer)
+        return counts.contains(nil) ? nil : counts.compactMap { $0 }.reduce(0, +)
+    }
+
+    var body: some View {
+        Form {
+            Section("Account") {
+                LabeledContent("Server", value: server.url)
+                LabeledContent("Username", value: server.username)
+                if let summary = ServerStatusSummary(server.isSignedOut ? .signedOut : server.status) {
+                    LabeledContent("Status") {
+                        Label(summary.title, systemImage: summary.symbol).foregroundStyle(summary.tone.color)
+                    }
+                    .accessibilityIdentifier("serverAccountStatus")
+                }
+                if server.info.plainHttp {
+                    Text(ServerAddress.plainHttpWarning).font(.footnote).foregroundStyle(.orange)
+                }
+            }
+            if server.isSignedOut {
+                Section {
+                    Button("Sign In Again…") {
+                        dismiss()
+                        store.serverSignIn = ServerSignInRequest(purpose: .signInAgain(accountId: server.id))
+                    }
+                    .accessibilityIdentifier("accountSignInAgain")
+                }
+            } else {
+                Section {
+                    TextField("Device name", text: $deviceName)
+                        .accessibilityIdentifier("deviceName")
+                    AsyncActionButton(title: "Rename Device", identifier: "renameDevice",
+                                      disabled: deviceName.trimmingCharacters(in: .whitespaces).isEmpty,
+                                      error: $error) {
+                        try await store.renameDevice(server, to: deviceName)
+                        notice = "This device is now \u{201C}\(deviceName.trimmingCharacters(in: .whitespaces))\u{201D} on \(server.host)."
+                    }
+                } header: {
+                    Text("This Device")
+                } footer: {
+                    Text("How this device appears in the server's web admin.")
+                }
+                Section("Security") {
+                    NavigationLink("Change Password") { ChangeServerPasswordView(server: server) }
+                        .accessibilityIdentifier("changeServerPassword")
+                    NavigationLink("Change Halo Passphrase") { ChangeHaloPassphraseView(server: server) }
+                        .disabled(!server.keyPairUnlocked)
+                        .accessibilityIdentifier("changeHaloPassphrase")
+                }
+                Section {
+                    Button("Sign Out of This Device…", role: .destructive) { confirmingSignOut = true }
+                        .accessibilityIdentifier("serverSignOut")
+                } footer: {
+                    Text("\(server.host)'s vaults lock on this device. Their local copies stay until you remove them.")
+                }
+            }
+            if server.isSignedOut, !localVaults.isEmpty {
+                Section {
+                    Button("Remove Local Copies…", role: .destructive) { confirmingRemoveCopies = true }
+                        .accessibilityIdentifier("removeLocalCopies")
+                } footer: {
+                    Text("Deletes this device's copies of \(localVaults.map(\.name).formatted()). Changes not yet sent to \(server.host) are lost.")
+                }
+            }
+            if localVaults.isEmpty {
+                Section {
+                    AsyncActionButton(title: "Remove Account", identifier: "removeServerAccount", error: $error) {
+                        try await store.removeServerAccount(server)
+                        dismiss()
+                    }
+                } footer: {
+                    Text("Forgets \(server.host) on this device.")
+                }
+            }
+            if let notice {
+                Text(notice).accessibilityIdentifier("serverAccountNotice")
+            }
+            if let error {
+                Text(error).foregroundStyle(.red).accessibilityIdentifier("serverAccountError")
+            }
+        }
+        .formStyle(.grouped)
+        .navigationTitle(server.host)
+        .confirmationDialog("Sign out of \(server.host)?", isPresented: $confirmingSignOut,
+                            titleVisibility: .visible) {
+            Button("Sign Out", role: .destructive) {
+                Task {
+                    let revoked = await store.signOutOfServer(server)
+                    notice = AppStore.signOutNotice(host: server.host, revoked: revoked)
+                }
+            }
+            .accessibilityIdentifier("confirmServerSignOut")
+            Button("Cancel", role: .cancel) {}
+        } message: {
+            Text("Its vaults lock here and stop syncing. Their local copies stay, with any changes not yet sent.")
+        }
+        .confirmationDialog("Remove local copies?", isPresented: $confirmingRemoveCopies,
+                            titleVisibility: .visible) {
+            Button("Remove", role: .destructive) {
+                Task { await store.removeLocalCopies(of: server) }
+            }
+            .accessibilityIdentifier("confirmRemoveLocalCopies")
+            Button("Cancel", role: .cancel) {}
+        } message: {
+            Text(["The vaults stay on \(server.host); sign in again to add them back.",
+                  RemovalCheck.unsentWarning(unsentToServer, reaching: server.host)]
+                .compactMap { $0 }.joined(separator: " "))
+        }
+    }
+}
+
+/// Change Password: the current one, the new one twice, and a fresh code.
+struct ChangeServerPasswordView: View {
+    @Environment(AppStore.self) private var store
+    @Environment(\.dismiss) private var dismiss
+    let server: ServerStore
+    @State private var current = ""
+    @State private var new = ""
+    @State private var confirmation = ""
+    @State private var code = ""
+    @State private var error: String?
+
+    private var ready: Bool {
+        !current.isEmpty && !new.isEmpty && new == confirmation && code.count >= 6
+    }
+
+    var body: some View {
+        Form {
+            Section {
+                SecureField("Current password", text: $current).accessibilityIdentifier("currentServerPassword")
+                SecureField("New password", text: $new).accessibilityIdentifier("newServerPassword")
+                SecureField("Confirm new password", text: $confirmation).accessibilityIdentifier("confirmServerPassword")
+                TextField("Code from your authenticator app", text: $code)
+                    .textContentType(.oneTimeCode)
+                    #if os(iOS)
+                    .keyboardType(.numberPad)
+                    #endif
+                    .accessibilityIdentifier("serverPasswordCode")
+            } footer: {
+                if !confirmation.isEmpty && new != confirmation {
+                    Text("The passwords don't match.")
+                } else {
+                    Text("Your password signs you in to \(server.host); it doesn't unlock your vaults.")
+                }
+            }
+            AsyncActionButton(title: "Change Password", identifier: "submitServerPassword",
+                              disabled: !ready, error: $error) {
+                try await store.changeServerPassword(server, current: current, new: new, totp: code)
+                dismiss()
+            }
+            if let error { Text(error).foregroundStyle(.red) }
+        }
+        .formStyle(.grouped)
+        .navigationTitle("Change Password")
+    }
+}
+
+/// Change Halo Passphrase: re-wraps the key pair on the server; vaults are unchanged.
+struct ChangeHaloPassphraseView: View {
+    @Environment(AppStore.self) private var store
+    @Environment(\.dismiss) private var dismiss
+    let server: ServerStore
+    @State private var old = ""
+    @State private var new = ""
+    @State private var confirmation = ""
+    @State private var error: String?
+
+    var body: some View {
+        Form {
+            Section {
+                SecureField("Current Halo passphrase", text: $old).accessibilityIdentifier("oldHaloPassphrase")
+                SecureField("New Halo passphrase", text: $new).accessibilityIdentifier("newHaloPassphrase")
+                SecureField("Confirm new Halo passphrase", text: $confirmation)
+                    .accessibilityIdentifier("confirmHaloPassphrase")
+            } footer: {
+                if !new.isEmpty && new.count < 12 {
+                    Text("Longer is stronger: use at least 12 characters or a few unrelated words.")
+                } else if !confirmation.isEmpty && new != confirmation {
+                    Text("The passphrases don't match.")
+                } else {
+                    Text("Every device signed in to \(server.host) uses the new passphrase. Your Recovery Key still works.")
+                }
+            }
+            AsyncActionButton(title: "Change Passphrase", identifier: "submitHaloPassphrase",
+                              disabled: old.isEmpty || new.isEmpty || new != confirmation, error: $error) {
+                try await store.changeHaloPassphrase(server, old: old, new: new)
+                dismiss()
+            }
+            if let error { Text(error).foregroundStyle(.red) }
+        }
+        .formStyle(.grouped)
+        .navigationTitle("Change Halo Passphrase")
+    }
+}
diff --git a/app/Halo/Settings/SettingsView.swift b/app/Halo/Settings/SettingsView.swift
index 55970b6..bad29af 100644
--- a/app/Halo/Settings/SettingsView.swift
+++ b/app/Halo/Settings/SettingsView.swift
@@ -48,6 +48,18 @@ struct SettingsView: View {
                 } else {
                     NoICloudVaultSection()
                 }
+                if !store.servers.isEmpty {
+                    Section("Servers") {
+                        ForEach(store.servers) { server in
+                            NavigationLink {
+                                ServerAccountView(server: server)
+                            } label: {
+                                LabeledContent(server.host, value: server.username)
+                            }
+                            .accessibilityIdentifier("serverAccount-\(server.host)")
+                        }
+                    }
+                }
                 Section("Sessions") {
                     Toggle("Confirm before closing a connected tab", isOn: $confirmClose)
                         .accessibilityIdentifier("confirmCloseToggle")
diff --git a/app/Halo/Sidebar/VaultSection.swift b/app/Halo/Sidebar/VaultSection.swift
index 6bb70d0..0a1f998 100644
--- a/app/Halo/Sidebar/VaultSection.swift
+++ b/app/Halo/Sidebar/VaultSection.swift
@@ -89,6 +89,7 @@ struct VaultHeader: View {
     @State private var renaming = false
     @State private var newName = ""
     @State private var removing = false
+    @State private var account: ServerStore?
 
     var body: some View {
         HStack(spacing: 6) {
@@ -136,6 +137,10 @@ struct VaultHeader: View {
                 .accessibilityIdentifier("vaultSettings")
                 Divider()
             }
+            if let server = store.server(of: vault) {
+                Button("Server Account…", systemImage: "person.crop.circle") { account = server }
+                    .accessibilityIdentifier("serverAccount")
+            }
             Button("Remove from This Device…", systemImage: "trash", role: .destructive) { removing = true }
                 .accessibilityIdentifier("removeVault")
         }
@@ -145,6 +150,7 @@ struct VaultHeader: View {
             Button("Cancel", role: .cancel) {}
         }
         .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
+        .sheet(item: $account) { ServerAccountSheet(server: $0) }
     }
 }
 
diff --git a/app/HaloTests/ServerAccountTests.swift b/app/HaloTests/ServerAccountTests.swift
new file mode 100644
index 0000000..61b7db6
--- /dev/null
+++ b/app/HaloTests/ServerAccountTests.swift
@@ -0,0 +1,62 @@
+import XCTest
+@testable import Halo
+
+/// The Server Account sheet's actions against `test-halo-server` (skipped without it).
+@MainActor
+final class ServerAccountTests: XCTestCase {
+    /// Sign out locks the server's vaults and forgets its Keychain items but keeps the local
+    /// copy; the account can't go while a vault uses it; Remove Local Copies, then it can.
+    func testSignOutKeepsLocalCopiesUntilRemovedThenTheAccountGoes() async throws {
+        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
+        let keys = EphemeralKeyStore()
+        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: keys)
+        await store.start()
+        let server = try await TestHaloServer.signIn(store)
+        try await store.renameDevice(server, to: "  Test Mac  ")
+        // A real change: the new passphrase opens the key pair, the old one doesn't. The
+        // server's user is shared with other tests, so it's changed back at once.
+        let changed = TestHaloServer.passphrase + " changed"
+        try await store.changeHaloPassphrase(server, old: TestHaloServer.passphrase, new: changed)
+        do {
+            server.lockKeyPair()
+            XCTAssertFalse(server.keyPairUnlocked)
+            do {
+                try await store.unlockKeyPair(server, secret: TestHaloServer.passphrase, isRecoveryKey: false)
+                XCTFail("the old passphrase still opened it")
+            } catch let error as HaloError {
+                XCTAssertEqual(error.kind, .wrongPassphrase)
+            }
+            try await store.unlockKeyPair(server, secret: changed, isRecoveryKey: false)
+            XCTAssertTrue(server.keyPairUnlocked)
+        } catch {
+            XCTFail("\(error)")
+        }
+        try await store.changeHaloPassphrase(server, old: changed, new: TestHaloServer.passphrase)
+        let vault = try await store.createServerVault(server, name: "Account test")
+        XCTAssertEqual(store.phase, .unlocked)
+
+        let revoked = await store.signOutOfServer(server)
+        XCTAssertTrue(revoked, "the server was reachable")
+        XCTAssertEqual(store.message, AppStore.signOutNotice(host: server.host, revoked: true))
+        XCTAssertTrue(server.isSignedOut)
+        XCTAssertFalse(server.keyPairUnlocked)
+        XCTAssertEqual(vault.phase, .locked)
+        XCTAssertEqual(store.phase, .locked)
+        XCTAssertNil(keys.items[VaultKeyAccount.refreshToken(server.id)])
+        XCTAssertNil(keys.items[VaultKeyAccount.serverKey(server.id)])
+        XCTAssertNotNil(store.vault(vault.id), "the local copy stays")
+        XCTAssertEqual(server.status(ofVault: vault.id), .signedOut)
+
+        do {
+            try await store.removeServerAccount(server)
+            XCTFail("a vault still uses the account")
+        } catch let error as HaloError {
+            XCTAssertEqual(error.kind, .inUse)
+        }
+        await store.removeLocalCopies(of: server)
+        XCTAssertNil(store.vault(vault.id))
+        try await store.removeServerAccount(server)
+        XCTAssertTrue(store.servers.isEmpty)
+        XCTAssertEqual(store.phase, .welcome)
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/AppStore.swift app/Halo/Server/ServerAccountSheet.swift app/Halo/Settings/SettingsView.swift app/Halo/Sidebar/VaultSection.swift app/HaloTests/ServerAccountTests.swift
git commit -m "$(cat <<'MSG'
feat(app): add the Server Account sheet

Server Account... (a server vault's header menu, and Settings > Servers) shows
the server, username and status, and offers: Rename Device (renameDevice, the
name the web admin shows), Change Password (with a fresh TOTP code), Change
Halo Passphrase (re-wraps the key pair; the Keychain item and vaults stay),
Sign Out of This Device (signOut(): sync stops, the key pair is forgotten and
the server's vaults lock with their local copies kept; the account's Keychain
items go; the notice says whether the server revoked the device, else that an
admin can in the web admin), then Remove Local Copies, and Remove Account once
none of its vaults is on this device (.inUse otherwise).

Remove Local Copies says how many changes haven't reached the server; token
saving stops before signOut().

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 5: feat(app): add Move to Server, the moved prompt and Delete iCloud Copy

**Files:**
- Modify: `app/Halo/Core/AppStore.swift`
- Modify: `app/Halo/Core/VaultStore.swift`
- Create: `app/Halo/Server/MoveState.swift`
- Create: `app/Halo/Server/MoveToServer.swift`
- Modify: `app/Halo/Server/ServerAddress.swift`
- Modify: `app/Halo/Server/ServerSignInSheet.swift`
- Modify: `app/Halo/Sidebar/BannerSection.swift`
- Modify: `app/Halo/Sidebar/VaultSection.swift`
- Modify: `app/Halo/Sidebar/VaultSheets.swift`
- Modify: `app/Halo/Sync/SyncController.swift`
- Create: `app/HaloTests/MoveToServerTests.swift`

**Interfaces:**
- Consumes: `ServerAccount.moveVaultToServer(entryId:) -> ServerMoveProgress`, `.finishMoveToServer(entryId:) -> VaultEntry`, `.pendingMoves() -> [String]`, `.convertMovedVault(entryId:) -> VaultEntry`; `SyncEngine.movedTo() -> String?`; `HaloCore.hasIcloudCopy()`, `.forgetIcloudCopy()`; CloudKit `CKDatabase.deleteRecordZone(withID:)`. Produces: `enum MoveState { uploading, waitingForICloud(uploaded:), finishing, moved(host:), failed(String); showsInSection }`; `HaloError.isRetryable`; `MoveProgressRow`; `enum CloudZone { delete(containerID:) }`; `SyncController.movedTo`, `.onSent`, `.allSent`, `.sendForMove() async`; `VaultStore.hasICloudCopy`; `ServerSignInRequest.Purpose.convertMoved(entryId:)`; `AppStore.moves: [String: MoveState]`, `.moveToServer(_:server:) async`, `.finishMove(_:) async`, `.resumePendingMoves()` (start and sign-in), `.serverAccount(forMovedTo:) -> ServerStore?`, `.convertMovedVault(_:server:) async throws`, `.deleteICloudCopy(of:) async throws`; views `MoveToServerSheet(vault:)`, `MovedVaultBanner(vault:server:)`, `DeleteICloudCopySheet(vault:)`; header menu `Move to Server…` (`moveToServer`), `Delete iCloud Copy…` (`deleteICloudCopy`). Ids: moveSignInFirst, startMoveToServer, moveWaitingForICloud, moveDone, moveError, vaultMoved-<name>, convertMovedVault-<name>, signInMovedVault-<name>, deleteICloudCopyName, deleteICloudCopyConfirm. After review: `AppStore.finishMoveCall` and `iCloudHasSent` (injectable), an in-flight set in `finishMove`, `reconcileEntries()` / `reconcile(with:)` after resume and sign-in; move candidates must be resumed; `.convertMoved` starts at the passphrase when signed in; Join iCloud Vault… hidden while `hasICloudCopy`.

**Tests:** App gate: HaloTests 286 passed (+4: MoveToServerTests — states, Delete iCloud Copy needs iCloud, a Rust-switched entry becomes a server vault in place, and with test-halo-server: upload, pendingMoves, Swift waits for iCloud, Rust refuses when it doesn't, two concurrent finishes → one switch and .moved).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index cf4c2cc..c671519 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -45,6 +45,8 @@ final class AppStore {
     var serverSignIn: ServerSignInRequest?
     /// The sheet is past its form (signed in, setting up): links are ignored meanwhile.
     var serverSignInInProgress = false
+    /// Move to Server, per iCloud vault entry, while it runs or waits (server spec §5.4).
+    var moves: [String: MoveState] = [:]
     /// The open tabs; they keep running while vaults are locked.
     private(set) var sessions: SessionStore?
     private(set) var busy = false
@@ -80,6 +82,22 @@ final class AppStore {
     @ObservationIgnored private var wasInBackground = false
     /// When each server account's Halo passphrase was last entered.
     @ObservationIgnored let passphrases: PassphraseSchedule
+    /// Moves whose upload finished, waiting for iCloud before they finish: entry → account.
+    @ObservationIgnored private var pendingFinishes: [String: String] = [:]
+    /// Entries whose finish is running: a second call (a send and a launch retry at once)
+    /// returns at once.
+    @ObservationIgnored private var finishing: Set<String> = []
+    /// The Rust call that switches an entry to the server (tests replace it: no iCloud there).
+    @ObservationIgnored var finishMoveCall: @Sendable (ServerAccount, String) throws -> VaultEntry = { account, id in
+        try account.finishMoveToServer(entryId: id)
+    }
+    /// Whether the CloudKit driver has sent everything, the move's settings change too,
+    /// after asking it to send (tests replace it: no iCloud there).
+    @ObservationIgnored var iCloudHasSent: @MainActor (VaultStore) async -> Bool = { vault in
+        guard let sync = vault.sync else { return true }
+        if !sync.allSent { await sync.sendForMove() }
+        return sync.allSent
+    }
 
     /// `root` is Halo's folder (`vaults.json`, `vaults/`, `session-tabs.json`).
     /// `remembersTabs` false keeps tabs in memory (tests). `cloudContainer` nil or empty
@@ -172,6 +190,7 @@ final class AppStore {
         if let tabsURL, vaults.count == 1 { TabsFile.addVaultIds(at: tabsURL, vaultId: vaults[0].id) }
         derivePhase()
         if phase == .locked { await unlockWithBiometrics() }
+        resumePendingMoves()
     }
 
     /// Welcome: creates the first vault and shows its Recovery Key. An iCloud vault (Join
@@ -374,7 +393,8 @@ final class AppStore {
         var legacyFailed = false
         var notices: [(VaultStore, String)] = []
         let unlockedServers = await resumeServers(waiting, keys: keys)
-        for vault in locked {
+        // A resume may have finished a move Rust repaired: such a vault's store was replaced.
+        for vault in locked.compactMap({ self.vault($0.id) }) where vault.phase == .locked {
             if let accountId = vault.serverAccountId {
                 guard unlockedServers.contains(accountId), let server = server(accountId) else { continue }
                 do { try await vault.unlock(fromGrantOf: server.account) }
@@ -674,6 +694,8 @@ final class AppStore {
             servers.append(server)
         }
         server.signedIn()
+        await reconcileEntries()
+        resumePendingMoves()
         return (server, signedIn.hasKeyPair)
     }
 
@@ -813,6 +835,150 @@ final class AppStore {
         servers.removeAll { $0.id == accountId }
     }
 
+    // MARK: Move to Server (server spec §5.4)
+
+    /// Uploads the iCloud vault to `server` under the same id and key (resumable: run it
+    /// again after a failure), then finishes once iCloud has the settings change that
+    /// tells other devices.
+    func moveToServer(_ vault: VaultStore, server: ServerStore) async {
+        guard vault.isICloud, vault.phase == .unlocked else { return }
+        switch moves[vault.id] {
+        case .uploading?, .finishing?: return
+        default: break
+        }
+        moves[vault.id] = .uploading
+        let (account, id) = (server.account, vault.id)
+        do {
+            let progress = try await Task.detached { try account.moveVaultToServer(entryId: id) }.value
+            moves[id] = .waitingForICloud(uploaded: progress.uploaded)
+            pendingFinishes[id] = server.id
+            await finishMove(id)
+        } catch {
+            moves[id] = .failed(presentableMessage(error))
+        }
+    }
+
+    /// Finishes a move whose upload is done: once the CloudKit driver has sent the settings
+    /// change it stops, and the entry becomes a server vault in place. While iCloud hasn't
+    /// got it, Rust refuses and the move waits for the next send (or the next launch).
+    func finishMove(_ entryId: String) async {
+        // Checked and claimed before the first suspension, so only one finish runs.
+        guard !finishing.contains(entryId), let accountId = pendingFinishes[entryId],
+              let server = server(accountId), let vault = vault(entryId), vault.isICloud else { return }
+        if case .uploading? = moves[entryId] { return }
+        finishing.insert(entryId)
+        defer { finishing.remove(entryId) }
+        // After every suspension: still this iCloud store (not replaced by a reconcile).
+        let current = { [unowned self] in self.vault(entryId) === vault && vault.isICloud }
+        let sent = await iCloudHasSent(vault)
+        guard current() else { return }
+        guard sent else {
+            if moves[entryId] == nil { moves[entryId] = .waitingForICloud(uploaded: 0) }
+            return
+        }
+        let previous = moves[entryId]
+        moves[entryId] = .finishing
+        await vault.sync?.shutDown()
+        let (account, call) = (server.account, finishMoveCall)
+        do {
+            let entry = try await Task.detached { try call(account, entryId) }.value
+            pendingFinishes[entryId] = nil
+            if current() {
+                vault.key.delete()
+                replace(vault, with: entry)
+            }
+            moves[entryId] = .moved(host: server.host)
+        } catch {
+            // Most often "Waiting for iCloud": sync resumes and the next send retries.
+            if current() { await vault.sync?.finishRestore() }
+            let retryable = (error as? HaloError)?.isRetryable ?? false
+            let back: MoveState = switch previous {
+            case nil, .finishing?: .waitingForICloud(uploaded: 0)
+            case let state?: state
+            }
+            moves[entryId] = retryable ? back : .failed(presentableMessage(error))
+        }
+    }
+
+    /// Rust may switch an entry by itself (a move whose switch a crash interrupted is
+    /// repaired at resume or sign-in): a store still holding it as iCloud stops its
+    /// CloudKit driver, drops its vault key and becomes a server vault in place.
+    func reconcileEntries() async {
+        guard let registry else { return }
+        await reconcile(with: registry.vaults())
+    }
+
+    func reconcile(with entries: [VaultEntry]) async {
+        for entry in entries where entry.isServer {
+            guard let vault = vault(entry.id), vault.isICloud else { continue }
+            await vault.sync?.shutDown()
+            guard self.vault(entry.id) === vault else { continue }
+            vault.key.delete()
+            pendingFinishes[entry.id] = nil
+            replace(vault, with: entry)
+        }
+    }
+
+    /// At launch and after signing in: moves whose upload finished but whose finish didn't
+    /// run (`pendingMoves`) finish once iCloud has the settings change.
+    func resumePendingMoves() {
+        for server in servers {
+            for entryId in server.account.pendingMoves() where pendingFinishes[entryId] == nil {
+                pendingFinishes[entryId] = server.id
+                if moves[entryId] == nil { moves[entryId] = .waitingForICloud(uploaded: 0) }
+                Task { await finishMove(entryId) }
+            }
+        }
+    }
+
+    /// The signed-in account on the server an iCloud vault moved to, if any.
+    func serverAccount(forMovedTo url: String) -> ServerStore? {
+        let wanted = Self.comparable(url)
+        return servers.first { Self.comparable($0.url) == wanted && !$0.isSignedOut }
+    }
+
+    /// Another device moved this iCloud vault: with the key pair unlocked, its entry becomes
+    /// a server vault in place (unlocked); unsent local edits are pushed and merge.
+    func convertMovedVault(_ vault: VaultStore, server: ServerStore) async throws {
+        let (account, id) = (server.account, vault.id)
+        await vault.sync?.shutDown()
+        let entry: VaultEntry
+        do {
+            entry = try await Task.detached { try account.convertMovedVault(entryId: id) }.value
+        } catch {
+            await vault.sync?.finishRestore()
+            throw error
+        }
+        vault.key.delete()
+        replace(vault, with: entry)
+    }
+
+    /// Delete iCloud Copy…: the CloudKit zone the move left behind, then Rust forgets it.
+    func deleteICloudCopy(of vault: VaultStore) async throws {
+        guard let core = vault.core else { throw VaultStore.noCore }
+        guard let cloudContainer, !cloudContainer.isEmpty else { throw SyncUnavailable() }
+        try await CloudZone.delete(containerID: cloudContainer)
+        try core.forgetIcloudCopy()
+        vault.refreshStatus()
+    }
+
+    /// Swaps a vault's store for one made from its changed entry (same id, folder, tabs and
+    /// selection), e.g. iCloud → server.
+    private func replace(_ vault: VaultStore, with entry: VaultEntry) {
+        guard let registry, let index = vaults.firstIndex(where: { $0.id == vault.id }) else { return }
+        let fresh = makeVault(entry, registry: registry)
+        vaults[index] = fresh
+        fresh.openLibraryIfUnlocked()
+        server(entry.serverAccountId)?.refreshVault(entry.id)
+        derivePhase()
+    }
+
+    private static func comparable(_ url: String) -> String {
+        var url = url.lowercased()
+        while url.hasSuffix("/") { url.removeLast() }
+        return url
+    }
+
     /// A registry entry Rust just made: its section, then the app's phase.
     private func adopt(_ entry: VaultEntry) throws -> VaultStore {
         guard let registry else { throw Self.noRegistry }
@@ -887,6 +1053,7 @@ final class AppStore {
             }
             if key != nil, server.keyPairUnlocked { unlocked.insert(server.id) }
         }
+        await reconcileEntries()
         return unlocked
     }
 
@@ -937,6 +1104,10 @@ final class AppStore {
             dataDir: root.appending(path: "vaults/\(entry.id)", directoryHint: .isDirectory),
             cloudContainer: cloudContainer, workspace: workspace)
         vault.onPhaseChange = { [weak self] in self?.derivePhase() }
+        vault.sync?.onSent = { [weak self, weak vault] in
+            guard let self, let id = vault?.id, self.pendingFinishes[id] != nil else { return }
+            Task { await self.finishMove(id) }
+        }
         vault.onVaultChange = { [weak self, weak vault] in
             if let self, let vault { self.adoptName(of: vault) }
         }
diff --git a/app/Halo/Core/VaultStore.swift b/app/Halo/Core/VaultStore.swift
index 1beca52..44887c7 100644
--- a/app/Halo/Core/VaultStore.swift
+++ b/app/Halo/Core/VaultStore.swift
@@ -79,6 +79,9 @@ final class VaultStore: Identifiable {
     /// A server vault the server deleted, or whose access was removed: its sync stopped and
     /// the local copy waits to be exported and removed (server spec §5.3).
     var gone = false
+    /// A vault moved to a server from this device whose iCloud zone is still there
+    /// (Delete iCloud Copy… offers to remove it).
+    private(set) var hasICloudCopy = false
 
     /// Nil when the database couldn't be opened (`phase` is `.failed`).
     @ObservationIgnored private(set) var core: HaloCore?
@@ -328,6 +331,7 @@ final class VaultStore: Identifiable {
         guard let core else { return }
         do { status = try core.status() }
         catch { phase = .failed(presentableMessage(error)) }
+        hasICloudCopy = isServer && ((try? core.hasIcloudCopy()) ?? false)
     }
 
     // MARK: Private
diff --git a/app/Halo/Server/MoveState.swift b/app/Halo/Server/MoveState.swift
new file mode 100644
index 0000000..b785ae2
--- /dev/null
+++ b/app/Halo/Server/MoveState.swift
@@ -0,0 +1,59 @@
+import CloudKit
+import SwiftUI
+
+/// Where a Move to Server stands (server spec §5.4).
+enum MoveState: Equatable {
+    case uploading
+    /// Uploaded; the settings change carrying the move is on its way to iCloud.
+    case waitingForICloud(uploaded: UInt32)
+    /// Stopping iCloud sync and switching the entry to the server.
+    case finishing
+    case moved(host: String)
+    case failed(String)
+
+    /// The section shows a move until it's done (the sheet says so itself).
+    var showsInSection: Bool {
+        if case .moved = self { return false }
+        return true
+    }
+}
+
+extension HaloError {
+    /// Rust says trying again may work (e.g. "Waiting for iCloud").
+    var isRetryable: Bool {
+        switch self {
+        case .Failed(_, _, let retryable): retryable
+        }
+    }
+}
+
+/// A move in progress, in the vault's section.
+struct MoveProgressRow: View {
+    let vault: VaultStore
+    let state: MoveState
+
+    var body: some View {
+        switch state {
+        case .uploading: Label("Moving to the server…", systemImage: "arrow.up.circle")
+        case .waitingForICloud:
+            Label("Moved. Waiting for iCloud to hear about the move…", systemImage: "icloud.and.arrow.up")
+                .foregroundStyle(.secondary)
+        case .finishing: Label("Switching to the server…", systemImage: "arrow.right.circle")
+        case .moved(let host): Label("Now syncs with \(host).", systemImage: "checkmark.circle")
+        case .failed(let text):
+            Label("Move to Server stopped: \(text)", systemImage: "exclamationmark.triangle").foregroundStyle(.red)
+        }
+    }
+}
+
+/// The CloudKit zone iCloud sync used: deleted by Delete iCloud Copy….
+enum CloudZone {
+    static func delete(containerID: String) async throws {
+        let database = CKContainer(identifier: containerID).privateCloudDatabase
+        do {
+            _ = try await database.deleteRecordZone(withID: CloudRecords.zoneID)
+        } catch let error as CKError where error.code == .zoneNotFound {
+            // Already gone.
+        }
+    }
+}
diff --git a/app/Halo/Server/MoveToServer.swift b/app/Halo/Server/MoveToServer.swift
new file mode 100644
index 0000000..88cf7b0
--- /dev/null
+++ b/app/Halo/Server/MoveToServer.swift
@@ -0,0 +1,180 @@
+import SwiftUI
+
+/// Move to Server… on the iCloud vault (server spec §5.4): pick a signed-in server (or sign
+/// in first), unlock its key pair if needed, then upload and switch over.
+struct MoveToServerSheet: View {
+    @Environment(AppStore.self) private var store
+    @Environment(\.dismiss) private var dismiss
+    let vault: VaultStore
+    @State private var serverId: String?
+
+    /// Signed in and reconnected this launch (the upload needs the session).
+    private var candidates: [ServerStore] { store.servers.filter { $0.resumed && !$0.isSignedOut } }
+    private var server: ServerStore? { store.server(serverId) ?? candidates.first }
+    private var state: MoveState? { store.moves[vault.id] }
+
+    var body: some View {
+        NavigationStack {
+            Group {
+                if let server, !server.keyPairUnlocked, state == nil {
+                    KeyPairUnlockStep(
+                        server: server,
+                        notice: "Unlock your account on \(server.host) to move \(vault.name) there.",
+                        onCancel: { dismiss() }, onDone: {})
+                } else {
+                    form
+                }
+            }
+            .navigationTitle("Move to Server")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) {
+                    Button(state == nil ? "Cancel" : "Close") { dismiss() }
+                        .disabled(state == .uploading || state == .finishing)
+                }
+            }
+        }
+        .interactiveDismissDisabled(state == .uploading || state == .finishing)
+        #if os(macOS)
+        .frame(minWidth: 460, minHeight: 420)
+        #endif
+    }
+
+    private var form: some View {
+        Form {
+            if candidates.isEmpty {
+                Section {
+                    Text("Sign in to a server first. Then Move to Server… uploads \(vault.name) there.")
+                    Button("Sign In to a Server…") {
+                        dismiss()
+                        store.serverSignIn = ServerSignInRequest()
+                    }
+                    .accessibilityIdentifier("moveSignInFirst")
+                }
+            } else {
+                Section {
+                    if candidates.count > 1 {
+                        Picker("Server", selection: $serverId) {
+                            ForEach(candidates) { Text($0.host).tag(Optional($0.id)) }
+                        }
+                        .disabled(state != nil)
+                    }
+                    Text("Halo uploads \(vault.name) to \(server?.host ?? "the server") with the same key, then tells your other devices it moved. iCloud keeps its copy as a backup until you delete it.")
+                } footer: {
+                    Text("Your other devices ask you to sign in to the server to keep using it.")
+                }
+                Section {
+                    switch state {
+                    case nil:
+                        Button("Move \(vault.name)") { move() }
+                            .disabled(server == nil || vault.phase != .unlocked)
+                            .accessibilityIdentifier("startMoveToServer")
+                    case .uploading?:
+                        ProgressView("Uploading \(vault.name)…")
+                    case .waitingForICloud(let uploaded)?:
+                        Label(uploaded == 1 ? "Uploaded 1 item. Waiting for iCloud to hear about the move…"
+                                            : "Uploaded \(uploaded) items. Waiting for iCloud to hear about the move…",
+                              systemImage: "icloud.and.arrow.up")
+                            .accessibilityIdentifier("moveWaitingForICloud")
+                    case .finishing?:
+                        ProgressView("Switching \(vault.name) to \(server?.host ?? "the server")…")
+                    case .moved(let host)?:
+                        Label("\(vault.name) now syncs with \(host).", systemImage: "checkmark.circle")
+                            .accessibilityIdentifier("moveDone")
+                        Button("Done") {
+                            store.moves[vault.id] = nil
+                            dismiss()
+                        }
+                    case .failed(let text)?:
+                        Text(text).foregroundStyle(.red).accessibilityIdentifier("moveError")
+                        Button("Try Again") { move() }
+                    }
+                }
+            }
+        }
+        .formStyle(.grouped)
+    }
+
+    private func move() {
+        guard let server else { return }
+        Task { await store.moveToServer(vault, server: server) }
+    }
+}
+
+/// On another device (server spec §5.4 step 4): the iCloud vault moved, so it stopped
+/// syncing with iCloud. Signing in to that server converts it in place.
+struct MovedVaultBanner: View {
+    @Environment(AppStore.self) private var store
+    let vault: VaultStore
+    let server: String
+    @State private var error: String?
+    @State private var working = false
+
+    var body: some View {
+        VStack(alignment: .leading, spacing: 6) {
+            Label("This vault moved to \(MovedVaultBanner.host(of: server)). Sign in to keep using it.",
+                  systemImage: "arrow.right.circle")
+                .foregroundStyle(.orange)
+                .accessibilityIdentifier("vaultMoved-\(vault.name)")
+            if let account = store.serverAccount(forMovedTo: server), account.keyPairUnlocked {
+                Button("Keep Using It") {
+                    working = true
+                    Task {
+                        defer { working = false }
+                        do { try await store.convertMovedVault(vault, server: account) }
+                        catch { self.error = presentableMessage(error) }
+                    }
+                }
+                .disabled(working)
+                .accessibilityIdentifier("convertMovedVault-\(vault.name)")
+            } else {
+                // Signed in here already: the sheet starts at the Halo passphrase.
+                let signedIn = store.serverAccount(forMovedTo: server)?.resumed == true
+                Button(signedIn ? "Unlock…" : "Sign In…") {
+                    store.serverSignIn = ServerSignInRequest(
+                        url: server, purpose: .convertMoved(entryId: vault.id))
+                }
+                .accessibilityIdentifier("signInMovedVault-\(vault.name)")
+            }
+            if let error { Text(error).font(.caption).foregroundStyle(.red) }
+        }
+        .buttonStyle(.borderless)
+    }
+
+    static func host(of url: String) -> String { URL(string: url)?.host() ?? url }
+}
+
+/// Delete iCloud Copy… (server spec §5.4 step 5): after a move, the CloudKit zone that
+/// stayed behind as a backup goes, once the vault's name is typed.
+struct DeleteICloudCopySheet: View {
+    @Environment(AppStore.self) private var store
+    @Environment(\.dismiss) private var dismiss
+    let vault: VaultStore
+    @State private var typed = ""
+    @State private var error: String?
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                Text("iCloud still holds \(vault.name) as it was before the move. Deleting it can't be undone; the vault on \(store.server(of: vault)?.host ?? "the server") isn't affected.")
+                Text("Open Halo on your other devices first; each should show that the vault moved.")
+                    .foregroundStyle(.orange)
+                TextField("Type \(vault.name) to confirm", text: $typed)
+                    .autocorrectionDisabled()
+                    .accessibilityIdentifier("deleteICloudCopyName")
+                if let error { Text(error).foregroundStyle(.red) }
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Delete iCloud Copy?")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
+                ToolbarItem(placement: .destructiveAction) {
+                    AsyncActionButton(title: "Delete", identifier: "deleteICloudCopyConfirm",
+                                      disabled: typed != vault.name, error: $error) {
+                        try await store.deleteICloudCopy(of: vault)
+                        dismiss()
+                    }
+                }
+            }
+        }
+    }
+}
diff --git a/app/Halo/Server/ServerAddress.swift b/app/Halo/Server/ServerAddress.swift
index 5cddfdd..c0b243f 100644
--- a/app/Halo/Server/ServerAddress.swift
+++ b/app/Halo/Server/ServerAddress.swift
@@ -100,6 +100,9 @@ struct ServerSignInRequest: Identifiable, Equatable {
         case signInAgain(accountId: String)
         /// Add Vault → a signed-in server: straight to its vaults (the key pair first if locked).
         case addVaultFrom(accountId: String)
+        /// An iCloud vault that moved to this server (server spec §5.4 step 4): converted in
+        /// place once the key pair is unlocked.
+        case convertMoved(entryId: String)
     }
 
     let id = UUID()
diff --git a/app/Halo/Server/ServerSignInSheet.swift b/app/Halo/Server/ServerSignInSheet.swift
index 53ccc02..b981355 100644
--- a/app/Halo/Server/ServerSignInSheet.swift
+++ b/app/Halo/Server/ServerSignInSheet.swift
@@ -83,6 +83,12 @@ struct ServerSignInSheet: View {
                 server = account
                 step = account.keyPairUnlocked ? .vaults : .passphrase
             }
+            // A moved vault whose server is already signed in here: no new sign-in.
+            if case .convertMoved = request.purpose, let account = store.serverAccount(forMovedTo: request.url),
+               account.resumed {
+                server = account
+                if account.keyPairUnlocked { finishKeyPair() } else { step = .passphrase }
+            }
         }
         #if os(macOS)
         .frame(minWidth: 460, minHeight: 480)
@@ -106,6 +112,13 @@ struct ServerSignInSheet: View {
             // A refused session locked the vaults while the key pair stayed unlocked.
             if let server { Task { await store.openLockedVaults(of: server) } }
             dismiss()
+        case .convertMoved(let entryId):
+            guard let server, let vault = store.vault(entryId) else { return dismiss() }
+            Task {
+                do { try await store.convertMovedVault(vault, server: server) }
+                catch { vault.message = presentableMessage(error) }
+                dismiss()
+            }
         }
     }
 }
@@ -220,7 +233,7 @@ struct ServerSignInForm: View {
     private func accountId(of request: ServerSignInRequest) -> String? {
         switch request.purpose {
         case .signInAgain(let id), .addVaultFrom(let id): id
-        case .addVault: nil
+        case .addVault, .convertMoved: nil
         }
     }
 
diff --git a/app/Halo/Sidebar/BannerSection.swift b/app/Halo/Sidebar/BannerSection.swift
index fad39f8..ed2efaa 100644
--- a/app/Halo/Sidebar/BannerSection.swift
+++ b/app/Halo/Sidebar/BannerSection.swift
@@ -18,6 +18,12 @@ struct VaultBanners: View {
             if let server = store.server(of: vault) {
                 ServerBanners(vault: vault, server: server)
             }
+            if let movedTo = vault.sync?.movedTo, !vault.isServer {
+                MovedVaultBanner(vault: vault, server: movedTo)
+            }
+            if let move = store.moves[vault.id], move.showsInSection {
+                MoveProgressRow(vault: vault, state: move)
+            }
             if status.quarantined > 0 {
                 HStack {
                     Label("\(status.quarantined) items couldn't be read", systemImage: "exclamationmark.triangle")
diff --git a/app/Halo/Sidebar/VaultSection.swift b/app/Halo/Sidebar/VaultSection.swift
index 0a1f998..9b04885 100644
--- a/app/Halo/Sidebar/VaultSection.swift
+++ b/app/Halo/Sidebar/VaultSection.swift
@@ -90,6 +90,8 @@ struct VaultHeader: View {
     @State private var newName = ""
     @State private var removing = false
     @State private var account: ServerStore?
+    @State private var moving = false
+    @State private var deletingICloudCopy = false
 
     var body: some View {
         HStack(spacing: 6) {
@@ -137,10 +139,20 @@ struct VaultHeader: View {
                 .accessibilityIdentifier("vaultSettings")
                 Divider()
             }
+            if vault.isICloud, vault.phase == .unlocked, vault.sync?.movedTo == nil {
+                Button("Move to Server…", systemImage: "server.rack") { moving = true }
+                    .accessibilityIdentifier("moveToServer")
+            }
             if let server = store.server(of: vault) {
                 Button("Server Account…", systemImage: "person.crop.circle") { account = server }
                     .accessibilityIdentifier("serverAccount")
             }
+            if vault.hasICloudCopy {
+                Button("Delete iCloud Copy…", systemImage: "icloud.slash", role: .destructive) {
+                    deletingICloudCopy = true
+                }
+                .accessibilityIdentifier("deleteICloudCopy")
+            }
             Button("Remove from This Device…", systemImage: "trash", role: .destructive) { removing = true }
                 .accessibilityIdentifier("removeVault")
         }
@@ -151,6 +163,8 @@ struct VaultHeader: View {
         }
         .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
         .sheet(item: $account) { ServerAccountSheet(server: $0) }
+        .sheet(isPresented: $moving) { MoveToServerSheet(vault: vault) }
+        .sheet(isPresented: $deletingICloudCopy) { DeleteICloudCopySheet(vault: vault) }
     }
 }
 
diff --git a/app/Halo/Sidebar/VaultSheets.swift b/app/Halo/Sidebar/VaultSheets.swift
index b7d811b..dde8129 100644
--- a/app/Halo/Sidebar/VaultSheets.swift
+++ b/app/Halo/Sidebar/VaultSheets.swift
@@ -14,7 +14,8 @@ struct AddVaultMenu: View {
         Menu {
             Button("New Local Vault…", systemImage: "internaldrive") { creating = true }
                 .accessibilityIdentifier("newLocalVault")
-            if store.sync == nil, store.cloudAvailable {
+            // Not while a moved vault's iCloud copy remains: Delete iCloud Copy… comes first.
+            if store.sync == nil, store.cloudAvailable, !store.vaults.contains(where: \.hasICloudCopy) {
                 Button("Join iCloud Vault…", systemImage: "icloud.and.arrow.down") {
                     joining = store.beginICloudJoin()
                 }
diff --git a/app/Halo/Sync/SyncController.swift b/app/Halo/Sync/SyncController.swift
index fde0411..9735c6d 100644
--- a/app/Halo/Sync/SyncController.swift
+++ b/app/Halo/Sync/SyncController.swift
@@ -35,6 +35,10 @@ final class SyncController {
     private(set) var lastSynced: Date?
     /// The last CloudKit or account problem, shown with the status.
     private(set) var lastError: String?
+    /// The server this vault moved to (server spec §5.4): iCloud sync stopped for it here.
+    private(set) var movedTo: String?
+    /// Called after the driver sent changes without failures (a Move to Server waits for it).
+    @ObservationIgnored var onSent: (() -> Void)?
 
     /// False when this build has no iCloud container (ad-hoc and test builds).
     let available: Bool
@@ -317,6 +321,18 @@ final class SyncController {
 
     func refresh() {
         status = try? engine.status()
+        movedTo = (try? engine.movedTo()) ?? nil
+    }
+
+    /// Whether every change made here has reached iCloud (the move's settings change too).
+    var allSent: Bool { status?.pending == 0 }
+
+    /// A Move to Server: sends what's queued now (the settings change carrying the move).
+    func sendForMove() async {
+        guard available, !restoring, let driver else { return }
+        await driver.registerPending()
+        try? await driver.send()
+        refresh()
     }
 
     // MARK: Private
@@ -459,6 +475,7 @@ final class SyncController {
                 lastError = nil
             }
             refresh()
+            if !hadFailures { onSent?() }
         case .failed(let message):
             lastError = message
             refresh()
diff --git a/app/HaloTests/MoveToServerTests.swift b/app/HaloTests/MoveToServerTests.swift
new file mode 100644
index 0000000..30a0d15
--- /dev/null
+++ b/app/HaloTests/MoveToServerTests.swift
@@ -0,0 +1,107 @@
+import XCTest
+@testable import Halo
+
+/// Move to Server's state (server spec §5.4). Test builds have no iCloud container, so the
+/// settings change never reaches iCloud: the upload finishes and the move waits.
+@MainActor
+final class MoveToServerTests: XCTestCase {
+    func testMoveStatesShowUntilMoved() {
+        XCTAssertTrue(MoveState.uploading.showsInSection)
+        XCTAssertTrue(MoveState.waitingForICloud(uploaded: 3).showsInSection)
+        XCTAssertTrue(MoveState.failed("x").showsInSection)
+        XCTAssertFalse(MoveState.moved(host: "h").showsInSection)
+    }
+
+    func testDeletingTheICloudCopyNeedsICloud() async throws {
+        let store = try await TestVault.unlockedStore()
+        let vault = try XCTUnwrap(store.vaults.first)
+        do {
+            try await store.deleteICloudCopy(of: vault)
+            XCTFail("no iCloud in test builds")
+        } catch {
+            XCTAssertEqual(presentableMessage(error), "Something went wrong: iCloud sync isn't available in this build.")
+        }
+    }
+
+    /// A switch Rust repaired by itself (at resume or sign-in) replaces the iCloud store.
+    func testAnEntryRustSwitchedBecomesAServerVaultInPlace() async throws {
+        let keys = EphemeralKeyStore()
+        let store = try await TestVault.unlockedStore(keyStore: keys, kind: .icloud)
+        let vault = try XCTUnwrap(store.vaults.first)
+        XCTAssertNotNil(keys.items[VaultKeyAccount.of(vault.id)])
+        var entry = vault.entry
+        entry.kind = .server(url: "https://halo.example.com", accountId: "u1")
+        await store.reconcile(with: [entry])
+        let replaced = try XCTUnwrap(store.vault(vault.id))
+        XCTAssertFalse(replaced === vault)
+        XCTAssertTrue(replaced.isServer)
+        XCTAssertNil(replaced.sync)
+        XCTAssertEqual(replaced.phase, .unlocked)
+        XCTAssertNotNil(replaced.library, "same folder, still open")
+        XCTAssertNil(keys.items[VaultKeyAccount.of(vault.id)])
+        await store.reconcile(with: [entry])
+        XCTAssertTrue(store.vault(vault.id) === replaced, "only once")
+    }
+
+    func testTheUploadFinishesAndTheSwitchWaitsForICloud() async throws {
+        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
+        let store = try await TestVault.unlockedStore(kind: .icloud)
+        let vault = try XCTUnwrap(store.vaults.first)
+        XCTAssertTrue(vault.isICloud)
+        let server = try await TestHaloServer.signIn(store)
+        XCTAssertIdentical(store.serverAccount(forMovedTo: "HTTP://127.0.0.1:8787/"), server)
+
+        await store.moveToServer(vault, server: server)
+        guard case .waitingForICloud(let uploaded)? = store.moves[vault.id] else {
+            return XCTFail("\(String(describing: store.moves[vault.id]))")
+        }
+        XCTAssertGreaterThan(uploaded, 0)
+        XCTAssertEqual(server.account.pendingMoves(), [vault.id])
+        XCTAssertTrue(store.vault(vault.id)?.isICloud == true, "still iCloud until iCloud has the change")
+        XCTAssertEqual(store.vault(vault.id)?.phase, .unlocked)
+
+        // The next launch picks the move up again.
+        store.resumePendingMoves()
+        await store.finishMove(vault.id)
+        XCTAssertTrue(store.vault(vault.id)?.isICloud == true)
+        if case .waitingForICloud? = store.moves[vault.id] {} else {
+            XCTFail("\(String(describing: store.moves[vault.id]))")
+        }
+
+        // As if the driver had sent: Rust itself refuses, as iCloud has no version of the
+        // settings record yet ("Waiting for iCloud", retryable), and the move keeps waiting.
+        store.iCloudHasSent = { _ in true }
+        await store.finishMove(vault.id)
+        XCTAssertTrue(store.vault(vault.id)?.isICloud == true)
+        if case .waitingForICloud? = store.moves[vault.id] {} else {
+            XCTFail("\(String(describing: store.moves[vault.id]))")
+        }
+
+        // Two finishes at once (a send and a launch retry): one switch. Test builds can't
+        // reach iCloud, so the switch is stood in for.
+        let calls = Counter()
+        var switched = vault.entry
+        switched.kind = .server(url: server.url, accountId: server.id)
+        let result = switched
+        store.finishMoveCall = { _, _ in
+            calls.add()
+            Thread.sleep(forTimeInterval: 0.2)
+            return result
+        }
+        async let first: Void = store.finishMove(vault.id)
+        async let second: Void = store.finishMove(vault.id)
+        _ = await (first, second)
+        XCTAssertEqual(calls.value, 1)
+        XCTAssertEqual(store.moves[vault.id], .moved(host: server.host))
+        XCTAssertTrue(store.vault(vault.id)?.isServer == true)
+        await store.finishMove(vault.id)
+        XCTAssertEqual(calls.value, 1, "nothing left to finish")
+    }
+}
+
+private final class Counter: @unchecked Sendable {
+    private let lock = NSLock()
+    private var count = 0
+    var value: Int { lock.withLock { count } }
+    func add() { lock.withLock { count += 1 } }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/AppStore.swift app/Halo/Core/VaultStore.swift app/Halo/Server/MoveState.swift app/Halo/Server/MoveToServer.swift app/Halo/Server/ServerAddress.swift app/Halo/Server/ServerSignInSheet.swift app/Halo/Sidebar/BannerSection.swift app/Halo/Sidebar/VaultSection.swift app/Halo/Sidebar/VaultSheets.swift app/Halo/Sync/SyncController.swift app/HaloTests/MoveToServerTests.swift
git commit -m "$(cat <<'MSG'
feat(app): add Move to Server, the moved prompt and Delete iCloud Copy

Move to Server... on the unlocked iCloud vault (Mac and iPhone) offers to sign
in first when no server is signed in, unlocks the key pair if needed, then
calls moveVaultToServer (resumable: Try Again runs it again). Once the CloudKit
driver has sent the settings change carrying moved_to (SyncController.allSent,
sendForMove), the driver stops and finishMoveToServer switches the entry to
the server in place; while Rust answers "Waiting for iCloud" (retryable) sync
resumes and the next successful send (SyncController.onSent) retries, as does
the next launch or sign-in through pendingMoves(). MoveState shows the progress
in the sheet and the vault's section.

On another device, an iCloud vault whose SyncEngine.movedTo() is set says
"This vault moved to <server>. Sign in to keep using it.": Keep Using It
(signed in, key pair unlocked) or Sign In... converts it in place with
convertMovedVault. A server vault with HaloCore.hasIcloudCopy() offers Delete
iCloud Copy..., which deletes the CloudKit zone after the vault's name is typed
and then calls forgetIcloudCopy().

Only one finish runs per vault (checked before the first suspension; the
store is re-checked after each); reconcileEntries() turns a store still
holding an entry Rust switched (a move repaired at resume or sign-in) into a
server vault. Move candidates must be reconnected; a moved vault whose server
is signed in asks only for the Halo passphrase; Join iCloud Vault... is hidden
while an iCloud copy remains.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 6: feat(app): add UI tests against test-halo-server

**Files:**
- Create: `app/HaloUITests/ServerFlowTests.swift`
- Modify: `app/HaloUITests/UITestSupport.swift`

**Interfaces:**
- Consumes: test-halo-server (crates/server-testserver) on 127.0.0.1:8787, codes on 8788, user ada / halo-test-password. Produces: `TestServer.haloServerIsRunning`, `.haloServerURL`, `.haloServerUser`, `.haloServerPassword`, `.haloServerPassphrase`, `.haloServerCode()` (40 s read timeout) in UITestSupport.swift; `ServerFlowTests.testSignInCreateAVaultSignOutSignInAgainAndSyncToASecondDevice`; helpers `XCUIApplication.launchedForServer(dataName:reset:)`, `.signInToHaloServer()`, `.setUpOrUnlockKeyPair()`, `XCUIElement.waitForLabel(containing:timeout:)`.

**Tests:** App gate: 286. Full iPhone UI suite on the final tree with test-halo-server running: 25 run, 18 passed, 7 skipped (other test servers), 0 failed; ServerFlowTests passed (89 s).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/HaloUITests/ServerFlowTests.swift b/app/HaloUITests/ServerFlowTests.swift
new file mode 100644
index 0000000..9a6deea
--- /dev/null
+++ b/app/HaloUITests/ServerFlowTests.swift
@@ -0,0 +1,153 @@
+import XCTest
+
+/// Server spec §7, against `test-halo-server` (skipped without it): sign in, set up (or
+/// unlock) the key pair, create a server vault, add an item, sign out and sign in again.
+/// A second device is a second launch with a fresh data folder (one XCUITest run drives one
+/// simulator): it signs in to the same account, adds the vault and sees the item, adds its
+/// own, and the first device's folder, launched again, signs in and sees that one.
+final class ServerFlowTests: XCTestCase {
+    #if os(iOS)
+    @MainActor
+    func testSignInCreateAVaultSignOutSignInAgainAndSyncToASecondDevice() throws {
+        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
+        let tag = Int.random(in: 1000...9999)
+        let vaultName = "Team \(tag)"
+        let first = "uitest-\(UUID().uuidString)"
+
+        // Device A: sign in from Welcome, key pair, a new server vault with one computer.
+        let a = XCUIApplication.launchedForServer(dataName: first, reset: true)
+        a.buttons["signInToServer"].tap()
+        a.signInToHaloServer()
+        a.setUpOrUnlockKeyPair()
+        let name = a.textFields["newServerVaultName"]
+        XCTAssertTrue(name.waitForExistence(timeout: 20), a.debugDescription)
+        name.tap(); name.typeText(vaultName)
+        a.buttons["createServerVault"].tap()
+        let header = a.element("vaultHeader-\(vaultName)")
+        XCTAssertTrue(header.waitForExistence(timeout: 20), a.debugDescription)
+        a.addComputer("srv-a\(tag)", address: "192.0.2.10")
+        XCTAssertTrue(a.buttons["node-srv-a\(tag)"].waitForExistence(timeout: 5))
+        XCTAssertTrue(header.waitForLabel(containing: "Synced", timeout: 30), header.label)
+
+        // Sign out of this device: the vault locks (Halo's only vault, so the lock screen),
+        // which offers Sign In Again; the Halo passphrase then reopens it.
+        // Settings ▸ Servers (the header's Server Account… is a context menu, which a section
+        // header on iPhone doesn't open for XCUITest).
+        a.buttons["settingsButton"].tap()
+        let account = a.buttons["serverAccount-127.0.0.1"]
+        account.scrollIntoView(in: a)
+        XCTAssertTrue(account.waitForExistence(timeout: 5), a.debugDescription)
+        account.tap()
+        let signOut = a.buttons["serverSignOut"]
+        XCTAssertTrue(a.buttons["renameDevice"].waitForExistence(timeout: 5), a.debugDescription)
+        signOut.scrollIntoView(in: a)
+        signOut.tap()
+        let confirm = a.buttons["confirmServerSignOut"].firstMatch
+        XCTAssertTrue(confirm.waitForExistence(timeout: 5), a.debugDescription)
+        confirm.tap()
+        let again = a.buttons["lockSignInAgain-127.0.0.1"]
+        XCTAssertTrue(again.waitForExistence(timeout: 20), a.debugDescription)
+        again.tap()
+        a.signInToHaloServer()
+        a.setUpOrUnlockKeyPair()
+        XCTAssertTrue(a.buttons["node-srv-a\(tag)"].waitForExistence(timeout: 20), a.debugDescription)
+        a.terminate()
+
+        // Device B: a fresh folder signs in to the same account, adds the vault from the
+        // server (the newest one) and gets its name and computer; then adds its own.
+        let b = XCUIApplication.launchedForServer(dataName: "uitest-\(UUID().uuidString)", reset: true)
+        b.buttons["signInToServer"].tap()
+        b.signInToHaloServer()
+        b.setUpOrUnlockKeyPair()
+        let add = b.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'")).firstMatch
+        XCTAssertTrue(add.waitForExistence(timeout: 20), b.debugDescription)
+        add.tap()
+        b.buttons["serverVaultsDone"].tap()
+        XCTAssertTrue(b.element("vaultHeader-\(vaultName)").waitForExistence(timeout: 30), b.debugDescription)
+        XCTAssertTrue(b.buttons["node-srv-a\(tag)"].waitForExistence(timeout: 30), b.debugDescription)
+        b.addComputer("srv-b\(tag)", address: "192.0.2.11")
+        let bHeader = b.element("vaultHeader-\(vaultName)")
+        XCTAssertTrue(bHeader.waitForLabel(containing: "Synced", timeout: 30), bHeader.label)
+        b.terminate()
+
+        // Device A again: without a Keychain its sign-in didn't survive, so it asks to sign
+        // in again, and then has device B's computer.
+        let a2 = XCUIApplication.launchedForServer(dataName: first, reset: false)
+        let lockAgain = a2.buttons["lockSignInAgain-127.0.0.1"]
+        XCTAssertTrue(lockAgain.waitForExistence(timeout: 20), a2.debugDescription)
+        lockAgain.tap()
+        a2.signInToHaloServer()
+        a2.setUpOrUnlockKeyPair()
+        XCTAssertTrue(a2.buttons["node-srv-b\(tag)"].waitForExistence(timeout: 30), a2.debugDescription)
+        XCTAssertTrue(a2.buttons["node-srv-a\(tag)"].exists)
+    }
+    #endif
+}
+
+extension XCUIApplication {
+    /// Launches on a test data folder without a Keychain (`-HaloNoKeychain`: sign-ins don't
+    /// survive a relaunch).
+    static func launchedForServer(dataName: String, reset: Bool) -> XCUIApplication {
+        let app = XCUIApplication.forTesting()
+        app.launchArguments += ["-HaloTestDataName", dataName, "-HaloNoKeychain", "YES"]
+        if reset { app.launchArguments += ["-HaloResetData", "YES"] }
+        app.launch()
+        return app
+    }
+
+    /// The Server… sheet's sign-in form, filled for `test-halo-server` (links and Sign In
+    /// Again prefill the address and username).
+    func signInToHaloServer() {
+        let url = textFields["serverURL"]
+        XCTAssertTrue(url.waitForExistence(timeout: 10), debugDescription)
+        if (url.value as? String) != TestServer.haloServerURL {
+            url.tap(); url.typeText(TestServer.haloServerURL)
+        }
+        XCTAssertTrue(element("serverPlainHttpWarning").waitForExistence(timeout: 5), "http:// on 127.0.0.1 warns")
+        let user = textFields["serverUsername"]
+        if (user.value as? String) != TestServer.haloServerUser {
+            user.tap(); user.typeText(TestServer.haloServerUser)
+        }
+        let password = secureTextFields["serverPassword"]
+        password.tap(); password.typeText(TestServer.haloServerPassword)
+        let code = textFields["serverCode"]
+        code.tap(); code.typeText(TestServer.haloServerCode())
+        buttons["serverSignIn"].tap()
+    }
+
+    /// The first device sets the key pair up (passphrase, then its Recovery Key); a later
+    /// one, or a run after an earlier test set it up, unlocks it.
+    func setUpOrUnlockKeyPair() {
+        let setup = secureTextFields["passphrase"]
+        let unlock = secureTextFields["serverPassphrase"]
+        let deadline = Date().addingTimeInterval(30)
+        while !setup.exists && !unlock.exists && Date() < deadline { _ = setup.waitForExistence(timeout: 1) }
+        if setup.exists {
+            setup.tap(); setup.typeText(TestServer.haloServerPassphrase)
+            let confirm = secureTextFields["confirmPassphrase"]
+            confirm.tap(); confirm.typeText(TestServer.haloServerPassphrase)
+            buttons["create"].tap()
+            let code = staticTexts["recoveryCode"]
+            if code.waitForExistence(timeout: 30) {
+                let typed = textFields["lastGroup"]
+                typed.tap(); typed.typeText(String(code.text.split(separator: "-").last ?? ""))
+                buttons["continue"].tap()
+                return
+            }
+            // Another device finished first: the passphrase screen follows.
+        }
+        XCTAssertTrue(unlock.waitForExistence(timeout: 10), debugDescription)
+        unlock.tap(); unlock.typeText(TestServer.haloServerPassphrase)
+        buttons["serverUnlock"].tap()
+        XCTAssertTrue(unlock.waitForNonExistence(timeout: 30), debugDescription)
+    }
+}
+
+extension XCUIElement {
+    /// Waits until the element's label contains `text` (a status in a combined header).
+    func waitForLabel(containing text: String, timeout: TimeInterval) -> Bool {
+        let predicate = NSPredicate(format: "label CONTAINS %@", text)
+        return XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: predicate, object: self)],
+                              timeout: timeout) == .completed
+    }
+}
diff --git a/app/HaloUITests/UITestSupport.swift b/app/HaloUITests/UITestSupport.swift
index ddecdf2..e616488 100644
--- a/app/HaloUITests/UITestSupport.swift
+++ b/app/HaloUITests/UITestSupport.swift
@@ -172,9 +172,36 @@ extension XCUIElement {
 /// `test-rdpd` (from `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on
 /// 3391 and certificate rotation on 3392, and `test-pved` (from `crates/proxmox-testserver`)
 /// on 127.0.0.1:8007 with its log on 8008, and `test-kvmd` (from `crates/pikvm-testserver`) on
-/// 127.0.0.1:8443 with its log on 8444 and its signal switch on 8445. The simulator shares the Mac's network.
+/// 127.0.0.1:8443 with its log on 8444 and its signal switch on 8445, and `test-halo-server`
+/// (from `crates/server-testserver`) on 127.0.0.1:8787 with a TOTP code on 8788. The simulator
+/// shares the Mac's network.
 enum TestServer {
     static var isRunning: Bool { portOpen(2222) }
+    static var haloServerIsRunning: Bool { portOpen(8787) }
+
+    /// `test-halo-server`'s user and the one Halo passphrase every test uses (the server's
+    /// data lives until it stops, so its key pair may come from an earlier test).
+    static let haloServerURL = "http://127.0.0.1:8787"
+    static let haloServerUser = "ada"
+    static let haloServerPassword = "halo-test-password"
+    static let haloServerPassphrase = "halo server passphrase"
+
+    /// A TOTP code `test-halo-server` hasn't accepted yet. Each works once; the port waits up
+    /// to 30 s for the next one, so this reads with a longer timeout than the logs.
+    static func haloServerCode() -> String {
+        guard let fd = connected(to: 8788) else { return "" }
+        defer { close(fd) }
+        var timeout = timeval(tv_sec: 40, tv_usec: 0)
+        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
+        var data = Data()
+        var buffer = [UInt8](repeating: 0, count: 64)
+        while true {
+            let n = read(fd, &buffer, buffer.count)
+            if n <= 0 { break }
+            data.append(contentsOf: buffer[0..<n])
+        }
+        return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
+    }
     static var vncIsRunning: Bool { portOpen(5959) }
     static var rdpIsRunning: Bool { portOpen(3390) }
     static var pvedIsRunning: Bool { portOpen(8007) }
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/HaloUITests/ServerFlowTests.swift app/HaloUITests/UITestSupport.swift
git commit -m "$(cat <<'MSG'
feat(app): add UI tests against test-halo-server

UITestSupport lists test-halo-server (127.0.0.1:8787, a TOTP code on 8788 read
with a 40 s timeout, as the port may wait for an unused code) beside the other
test servers. ServerFlowTests (iPhone; skipped without the server): sign in
from Welcome (the http:// warning shows), set up or unlock the key pair (its
user may have one from an earlier run, so one Halo passphrase throughout),
create a server vault, add a computer and see "Synced" in the header; sign
out from Settings > Servers, Sign In Again from the lock screen with the Halo
passphrase. The second device is a second launch with a fresh data folder: it
signs in, adds the newest vault from the server, gets its name and computer
and adds one; the first folder, launched again, signs in again (no Keychain in
tests) and has it.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 7: docs(spec): add the server slice's manual checklist and change log

**Files:**
- Modify: `docs/superpowers/specs/2026-11-08-halo-server-core-design.md`

**Interfaces:**
- Produces: spec 2026-11-08-halo-server-core-design.md §9 Manual checklist (Nginx Proxy Manager, a real two-device iCloud move, Face ID unlocking a server vault) and §10 Changes made while planning and building S1–S4 (one line per deviation, per plan). After review: grant trust-on-first-use, devices one after the other, lockKeyPair, refresh-token accessibility, unsent-changes and move items in §10; the locked-phone rotation line and Delete iCloud Copy order in §9.

**Tests:** Docs only; app gate 286 passed.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/docs/superpowers/specs/2026-11-08-halo-server-core-design.md b/docs/superpowers/specs/2026-11-08-halo-server-core-design.md
index bfc7497..4423dfd 100644
--- a/docs/superpowers/specs/2026-11-08-halo-server-core-design.md
+++ b/docs/superpowers/specs/2026-11-08-halo-server-core-design.md
@@ -186,3 +186,79 @@ Shipped as `docs/server/nginx-proxy-manager.md`:
 | **S4: app** | Sign-in and invite UI, server vault sections and status, Server Account sheet, Move to Server, UI tests with `test-halo-server` | S3 |
 
 S2 and S3 can run in parallel.
+
+## 9. Manual checklist
+
+Run once before release, on a real server behind Nginx Proxy Manager, a Mac and an iPhone with Face ID:
+
+- **Nginx Proxy Manager:** set up the proxy host as `docs/server/nginx-proxy-manager.md` says (Websockets Support, Let's Encrypt with Force SSL, `client_max_body_size 16m;`, `proxy_read_timeout 120s;`, `trusted_proxies` set to the proxy's network). Open the first-run link, create the admin, add a user and open the invite link on the iPhone: "Open in Halo" opens the Server… sheet with the URL and username filled in. Sign in on the Mac and the iPhone; the web admin's Devices page shows both with their device names and the client IPs (not the proxy's). An edit on one shows on the other within seconds and the status reads "Synced"; leave both idle for 5 minutes and edit again (the socket survives the proxy's timeout). Stop the container: the status reads "Can't reach *host*", edits still work and are sent when it's back. An `http://` address of the public host name is refused.
+- **A real two-device iCloud move:** with the iCloud vault on the Mac and the iPhone, add an item on the iPhone while it's offline, then on the Mac choose Move to Server…. The Mac's section turns into a server vault in place (same name, tabs and selection). Bring the iPhone online: it shows "This vault moved to *server*. Sign in to keep using it."; sign in there; the vault converts in place and the offline item reaches the Mac. Until the copy is deleted, Add Vault doesn't offer Join iCloud Vault…. On the Mac, Delete iCloud Copy… (it asks to open Halo on the other devices first) removes the CloudKit zone (CloudKit Console shows it gone), and Join iCloud Vault… is offered again. Quit the Mac app between the upload and the switch once: the next launch finishes the move.
+- **Face ID unlocking a server vault:** on the iPhone with a Local or iCloud vault and a server vault, lock and relaunch: one Face ID prompt opens every vault. Leave the app running over an hour (a refresh-token rotation): no prompt appears. Lock the iPhone with Halo in the background for longer than the access-token lifetime (the server's re-check interval, 1 hour by default), unlock it and relaunch Halo: one prompt, the server vault opens and syncs (the rotated refresh token was saved while the phone was locked). Revoke the iPhone in the web admin: the server vault locks and offers Sign In Again…; signing in and the Halo passphrase reopen it with its queued edits sent. Set "Require passphrase every 1 day": the next day Face ID opens the other vaults, and the server vault asks for the Halo passphrase.
+
+## 10. Changes made while planning and building S1–S4
+
+Plan S1 (server core):
+
+- **The sign-in response adds `user_id`,** which the client needs to seal vault keys to `vault_id ‖ user_id`.
+- **`settings` is `{ access_ttl_secs, idle_limit_days, passphrase_every_days }`,** so the app can schedule renewals and show the limits.
+- **The stream sends `{"ready":true}`** once the token is accepted; sign-out reasons are `revoked`, `disabled`, `deleted` and `invalid_token`.
+- **Two extra tables:** `refresh_history` (reuse of any rotated refresh token) and `setup_tokens` (the first-run and `reset-admin` links, since the CLI can run beside the server).
+- **Ids are 16-byte UUID blobs;** usernames are unique, case-insensitive, 1–64 characters of `A–Z a–z 0–9 . _ - @`; passwords are at least 8 characters.
+- **Pushes:** a record the server doesn't have is accepted whatever its `base_seq`, and a second write to one id in a batch conflicts.
+- **`/changes` clamps `limit` to 1–500** instead of rejecting it, returns `head`, and answers a cursor beyond it with 409 `cursor_ahead` so a device resyncs after a restore.
+- **Errors:** a wrong TOTP code is `invalid_credentials` until the fifth (`totp_locked`, 429); a disabled account is reported only after both factors pass; throttling is 429 with `retry_after`.
+- **Failure counters reset** after 1 hour without failures (backoff) and 15 minutes (TOTP lock).
+- **Idle expiry revokes the device;** old access tokens live to their expiry after a refresh but stop at once on revoke or disable.
+- **The last enabled admin** can't be disabled, demoted or deleted; a `reset-admin` link lasts 24 hours; the first-run link is replaced at each start until an admin exists.
+- **Stream limits:** the first message within 10 s, three silent ping intervals close the socket, a socket more than 256 messages behind is dropped (the client reconnects and pulls).
+- **Nightly backups use the container's local time** (UTC unless `TZ` is set); they are one-pass online backups written with mode 0600, and stale partial files are removed.
+- **Refresh grace:** the immediately previous refresh token is accepted once within 60 s of its rotation; any other reuse revokes the device; of two racing refreshes only the later pair stays live.
+- **`POST /vaults` and existing ids:** the caller's own deleted vault id is re-created (sequence numbers keep increasing); the caller's live vault answers 409 `vault_exists` with its summary (resume a move); anyone else's id answers 409 `vault_id_unavailable`.
+- **TOTP codes are single-use:** the last accepted step is stored, and the enrolment code of an invite or setup is used up.
+- **Limits:** password hashing runs under a semaphore sized to the CPU count, the connection pool is bounded, and IPv6 clients are throttled per /64.
+
+Plan S2 (web admin and Docker):
+
+- **No htmx:** confirmations are in `admin.js`; a strict CSP, `no-store`, `DENY`, `nosniff` and `no-referrer` on every page, and asset URLs carry a content hash.
+- **Actions redirect after posting;** one-time messages (invite links) are held in memory per admin session, so a restart loses an unread one; public forms re-render with a 4xx.
+- **Cookies are `__Host-halo_admin` and `__Host-halo_form`;** the prefix and Secure are dropped only for `http://localhost`.
+- **Signing in ends the browser's previous admin session;** expired sessions are swept nightly.
+- **Setup and reset end on a "done" page** asking to sign in with the next code; setup doesn't sign the admin in; a reset signs out the admin's devices and re-enables the account.
+- **Self-protection:** from the web admin an admin can't re-issue their own invite or disable, demote or delete themselves; `reissue_invite` refuses the last enabled admin.
+- **Times show in UTC;** a vault's short id is its first 8 hex digits.
+- **Image tags are `latest`, `<version>` and `<version>-<sha7>`;** CI builds with `--pull` in a `docker-main` concurrency group, with tag-pinned base images.
+- **`halo-server healthcheck`** does the image's health check without curl.
+- **`/invite/done?user=` shows the name from the query,** escaped (content spoofing only, accepted).
+
+Plan S3 (client crypto and sync):
+
+- **hyper and the app's own rustls instead of reqwest,** with the system trust store (private CAs installed on the device work); an untrusted certificate is an error, with no "trust anyway".
+- **The server gains `PATCH /api/v1/me/device` `{ name }`** for the device name (at most 100 characters; empty becomes "Unnamed device").
+- **Refresh:** 15 s per request; an unknown outcome is retried with the same token only within 50 s of its first send; the refresh and its Keychain save run in their own task.
+- **Only a Halo JSON error with a `Halo-Api` header is an API answer;** a proxy's bare 404 or 403 never means "vault deleted".
+- **Key pair wraps describe themselves** (version, kind, argon2 parameters, salt) and are authenticated with both public keys.
+- **Server vaults keep a local key-check header** (never synced), and the sealed grant is cached in the vault's database, so a server vault unlocks offline.
+- **Sync reuses the existing engine in a "server mode"** (versions reset, everything queued, pull before push; `cursor_ahead` resets and pulls from 0); a socket silent for 75 s is dropped and connections use TCP keepalive.
+- **Statuses are the five plus `Error { message }`** (a rotated token the Keychain refused), and a vault can be reported gone.
+- **One account per server URL;** `account_id` is the server's user id; `signOut()` returns whether the server revoked the device and always signs out locally; removing an account revokes the device first.
+- **A new device trusts the server's grant on first use:** until slice 3 signs grants, attaching a vault believes the vault key the server hands over; the only check is that it opens at least one of the vault's first records (attaching is refused otherwise). A malicious server could hand a fresh device a key of its own choosing for a vault that's still empty.
+- **`vaults.json` is version 2 only while a server entry exists.**
+- **Move to Server is two calls:** `moveVaultToServer` (resumable; `vault_exists` resumes only when its grant opens to the local key) and `finishMoveToServer` once iCloud has the `moved_to` change; `pendingMoves()` finishes on launch.
+- **`moved_to` is sticky in merges;** other devices stop iCloud sync for the vault and expose `SyncEngine.movedTo()`. An older app whose whole copy wins can still clear it.
+- **`test-halo-server` is its own crate** with the real clock; its code port hands out only unused codes, so a sign-in can wait up to 30 s.
+
+Plan S4 (app):
+
+- **`ServerAccount.lockKeyPair()` is added to the FFI** (in S4's Task 1, since S3 was final): it forgets (zeroizes) the unlocked key pair and nothing else. Halo calls it for every account on Lock and auto-lock, so a server vault reopens only through the prompt or the Halo passphrase.
+- **Keychain:** a server account keeps `server-refresh.<account>` (the refresh token) and `server-key.<account>` (the key pair's 64 private bytes) behind `.userPresence`; server vaults keep no `vault-key.<id>` item and open from their grants. The "Unlock Halo" prompt reads these with the vault keys, and a server vault opens at Face ID / Touch ID only when its account's key was read in that prompt. Rotated tokens are written with delete + add from the listener, and refused once the account signed out or was removed. Refresh-token items use `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` (still behind `.userPresence` to read), because sync rotates them while the device may be locked; private-key and vault-key items stay `WhenUnlocked`.
+- **A server vault's Unlock with Passphrase… and the lock screen take the Halo passphrase,** which opens every vault of that server; it needs the server (the key pair is fetched), so offline only Face ID / Touch ID opens a server vault.
+- **Entry points:** Welcome has "Sign in to a server"; Add Vault has Server… and, per signed-in server, "Vault from *host*…". The vault picker lists vaults newest first by short id and creation date, because names are encrypted.
+- **Links:** `halo://server?url=&user=` opens the Server… sheet (the app registers the `halo` scheme). An invite link (`https://<server>/invite/<token>`) pasted into the URL field is looked up with "Use Invite Link"; https links don't open the app (no universal links).
+- **A vault gone from the server isn't removed by itself:** its section says so and "Export or Remove…" opens Remove from This Device…, which offers Export Backup… and asks for the name.
+- **Signed out:** the vault's section and, when every vault is locked, the lock screen offer Sign In Again…; afterwards the vaults reopen with the Halo passphrase (or from the grant when the key pair stayed unlocked). The lock screen also says whether the server revoked the device after a sign-out.
+- **Server Account is in the server vault's header menu and in Settings ▸ Servers.** The device name field starts with this device's name (the FFI doesn't report the name on the server). Settings hides Change Passphrase and Regenerate Recovery Key for server vaults.
+- **"Require passphrase every N days"** is tracked per account on the device, with the period last seen in a live session (used at launch, before the server answers); when it's due, the prompt doesn't read the account's key item.
+- **Move to Server** shows indeterminate progress (one blocking call), then "Uploaded *n* items"; the switch waits for the CloudKit driver's send, retries on the next successful send and at launch or sign-in (`pendingMoves()`).
+- **Removing a server vault, or Remove Local Copies,** asks first when changes made here haven't reached the server ("*n* changes … haven't reached *host* yet"), as for iCloud.
+- **Move to Server:** one switch at a time per vault; a switch Rust repaired by itself at resume or sign-in replaces the iCloud store in place. Delete iCloud Copy… asks to open Halo on the other devices first, and Join iCloud Vault… isn't offered while a moved vault's iCloud copy remains. A moved vault on a device already signed in to that server asks only for the Halo passphrase.
+- **UI tests:** one XCUITest run drives one simulator, so the two devices run one after the other, not side by side: the "second simulator" is a second launch with a fresh data folder signing in to the same account and adding the vault, and the first folder launched again (test builds have no Keychain, so it signs in again) sees the second device's item. The UI test reaches Server Account through Settings (an iPhone section header's context menu doesn't open under XCUITest). Move to Server, the moved prompt and Delete iCloud Copy have no UI test (test builds have no iCloud container); unit tests cover the upload and the refused switch.
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A docs/superpowers/specs/2026-11-08-halo-server-core-design.md
git commit -m "$(cat <<'MSG'
docs(spec): add the server slice's manual checklist and change log

Spec section 9: the manual checklist (Nginx Proxy Manager setup, a real
two-device iCloud move, Face ID unlocking a server vault). Section 10: every
deviation of plans S1-S4 from the spec, one line each, per plan.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

