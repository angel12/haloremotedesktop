# Halo Server Shared Vaults — Plan P4: the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** shared server vaults in Halo's SwiftUI app, on the Rust from Plans P1–P3:
- the four new listener callbacks, each vault's access (View only, no New Credential without scope All) and the shared-vault banners;
- the Members sheet: the member list, Add Member with live search, role and scope editing, Remove, Leave Vault, My saved sign-ins;
- Verify: both fingerprints as digits and QR codes, and Scan Their Code on iPhone;
- credential sharing in the credential editor, Save for me on the connect prompt, and "Shared by" when adding a vault;
- an iPhone UI story against `test-halo-server`.

**Architecture:**
- **`ServerBridge`** gains `membersChanged`, `rotationProgress`, `vaultTrustProblem` and `recordForbidden`, each hopped to the main actor. `AppStore.refreshMembers` reads `VaultMembers.list()` detached and applies only the newest answer per vault.
- **`VaultStore`** holds the member's `access` and the vault's notices (`SharedVaultNotice`). `LibraryStore` refuses every edit in a View-only vault itself, so no control can leave a gap.
- **`MembersModel`** (`@MainActor @Observable`) drives the sheets over a `VaultMembersProtocol`, so the view models are tested with a fake. Every `VaultMembers` call is a blocking network call and runs detached.
- **Save for me** is held by the session tab and saved only once the connection succeeds.
- **"Shared by"** is display data from the server, shown before anything is verified, so it never shows Verified.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, CoreImage (QR codes), AVFoundation (scanning, iOS only), XCTest and XCUITest; XcodeGen; the XCFramework built from P3's result (UniFFI 0.32). Task 4 makes a small change to `crates/ffi`.

**Spec:** `docs/superpowers/specs/2026-11-09-halo-server-shared-vaults-design.md`: §7, §8, and the App row of §9. The manual checklist (§11) and the change log (§12) are already in the spec. The Swift contract is `docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt`, from P3 Task 7; Task 4 appends to it.

**Builds on:** Plans P1, P2 and P3, applied in that order. The app doesn't compile at P3's result, because `ServerAccountListener` gained required methods; Task 1 fixes that.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/shared-p4`, one task per commit, with each commit built and tested on its own after the review fixes were folded in.
- macOS unit test totals (`HaloTests`) after each task: 306, 313, 316, 325 and 325. Tests that need other test servers skip.
- Task 4 also passed the Rust gate, with 1641 workspace tests (1636 before).
- **iPhone UI suite on the final tree, with `test-halo-server` and `test-sshd` running:** 26 run, 19 passed, 7 skipped (other test servers, or the iPad sidebar), 0 failed.
- An independent review found nothing critical. Its six important findings were fixed inside their tasks:
  - a Viewer could still trash, restore or empty Trash by drag and drop or from the Trash view; `LibraryStore` now refuses every edit in a View-only vault (Task 1);
  - "Shared by *name*, Verified" rested on unverified server data; before a vault is added only a Key changed warning shows (Task 4);
  - a sharer whose key changed showed as New (Task 4);
  - a successful member list cleared the "*name*'s key changed" banner while the key was still changed (Task 1);
  - the "Updating keys…" banner could stay up if the last member read failed (Task 1);
  - overlapping member refreshes could apply an older answer last (Task 1).
- Its minor findings were fixed too: a scan for someone whose key hasn't been seen no longer says "Doesn't match" (Task 3); "New Computer in" stays available beside a View-only vault (Task 1); a unit test that proved nothing was removed (Task 4).
- **Not run:** the Mac UI tests, scanning with a real camera, two real devices, and a real server. They are on the spec's manual checklist (§11).

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. No API newer than those SDKs and nothing deprecated: warnings fail the gate. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **XCFramework:** build it from the repository root, with `CARGO_TARGET_DIR` unset, by running `scripts/build-xcframework.sh`: once from P3's result, before Task 1, and again inside Task 4, after its `crates/ffi` change. `app/Generated` is not committed. No other task changes `crates/`.
- **Rust gate (Task 4 only):**
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check`
- **Known flaky Rust tests:** `halo-session`'s `tests/proxmox.rs`, and `halo-ffi`'s `server_rotation_tests::leaving_the_derived_cak_rotates_first_and_the_new_member_cannot_read_credentials` ("database is locked" on a loaded machine). If one of them alone fails, rerun it once.
- **App gate** (every task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Neither build may print `warning:` or `error:` lines from `app/Halo/`. SwiftTerm's "missing creator for mutated node" and AppIntents' "Metadata extraction skipped" come from Xcode and don't count.
- **UI tests** (Task 5, and after any task that changes the sidebar, sign-in or the Members sheet): start `test-halo-server` first with `cargo run -p halo-server-testserver` in the background (and `test-sshd` for the connect step), and stop it afterwards.

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

  Never run two `xcodebuild test` runs on one simulator at once. Every sign-in to `test-halo-server` needs a fresh code from its code port; three in a row take about a minute.
- **Test data:** DEBUG builds keep `-HaloTestDataName`, `-HaloResetData` and `-HaloNoKeychain`. Unit tests use `EphemeralKeyStore` and fresh temp roots; they never touch the real Keychain.
- **Blocking calls:** every `VaultMembers` and `ServerAccount` call runs off the main actor. Save for me is a local database write and runs where `LibraryStore`'s other writes do.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

The spec's §12 records these under "Plan P4", except the last two (a wording detail and a test detail):
- **"Shared by"** is the signer of the user's newest `add` or `change`, read from the unverified log with the name from `GET /members` (a pinned sharer's own username wins). It never shows Verified; the only badge before the vault is added is Key changed. Listing costs two extra requests per shared vault not yet added (Task 4).
- **Save for me** is offered to members whose scope isn't All, on username-and-password and API-token prompts, and is saved only after the connection succeeds. Viewers aren't offered Save to this computer (Task 4).
- **A scanned code is checked against the person being verified** before it reaches the core; a code for someone else, or for someone whose key hasn't been seen, never marks anyone (Task 3).
- **Members… is also in Settings,** because the vault header's menu can't be reached on iPhone (Task 5).
- **"Key rotation pending"** is read when a Manager opens the vault and on each member change, not polled. `KeyChanged` keeps the core's message, which names the person. Keys and log mismatch notices clear only after a verified open or a `membersChanged` event (Task 1).
- **Viewers can drag a computer out of a shared vault** (a copy) but not into it (Task 1).
- **A scope of one credential** reads "1 credential" (Task 2).
- **The UI story's connect step** runs only when `test-sshd` is running (Task 5).

---

### Task 1: feat(app): follow shared-vault events, show the member's access and banners

**Files:**
- Modify `app/Halo/Core/AppStore.swift`
- Modify `app/Halo/Core/HaloError+Presentation.swift`
- Modify `app/Halo/Core/ServerStore.swift`
- Modify `app/Halo/Core/VaultStore.swift`
- Modify `app/Halo/Credentials/CredentialEditor.swift`
- Modify `app/Halo/Credentials/CredentialsView.swift`
- Modify `app/Halo/Inspector/InspectorView.swift`
- Modify `app/Halo/Library/LibraryStore.swift`
- Modify `app/Halo/Main/MainToolbar.swift`
- Modify `app/Halo/Server/ServerBanners.swift`
- Modify `app/Halo/Sidebar/NodeRows.swift`
- Modify `app/Halo/Sidebar/TrashView.swift`
- Modify `app/Halo/Sidebar/VaultSection.swift`
- Create `app/HaloTests/SharedVaultStateTests.swift`

**Interfaces:**
- Consumes (P3 FFI): `ServerAccountListener` (required `membersChanged(entryId:)`, `rotationProgress(entryId:done:total:)`, `vaultTrustProblem(entryId:problem:)`, `recordForbidden(entryId:recordId:)`), `TrustProblem`, `HaloCore.access() -> VaultAccess?`, `ServerAccount.vaultMembers(entryId:)`, `VaultMembers.list() -> MembersInfo`, `ErrorKind.{keyChanged, memberLogMismatch, keysMismatch, lastManager, notAllowed}`.
- Produces:
  - `ServerBridge.init(..., onMembers:onRotation:onTrustProblem:onForbidden:)` (no-op defaults); `ServerStore.onMembersChanged`, `.onRotationProgress`, `.onTrustProblem`, `.onRecordForbidden`, `.membersInfo(entryId:) async -> MembersInfo?`;
  - `AppStore.refreshMembers(of:afterEvent:fetch:)` with a per-vault generation (only the newest answer applies);
  - `VaultStore.access`, `.canEdit`, `.rotation: RotationProgress?`, `.rotationDue`, `.trustProblem`, `.permissionNotice`, `.sharedNotices: [SharedVaultNotice]`, `.membersChanged(info:)`, `.rotationProgress(done:total:)`, `.report(_:)`, `.noteOpenError(_:)`, `.recordForbidden()`;
  - `SharedVaultNotice` (`.updatingKeys`, `.rotationPending`, `.trust`, `.noPermission`) and `SharedVaultNoticeRow` (identifier `sharedNotice-<id>`); the View only badge `viewOnly-<vault>`;
  - `LibraryStore.access`, `.canEdit`, `.canCreateCredentials`, and an `edit {}` guard that refuses every mutation in a View-only vault;
  - `HaloError.trustProblem`, `.title`, `SharedVaultWording`.

**Tests:** `SharedVaultStateTests`: access per role and scope; every Viewer mutation refused before it reaches the core; banners for each trust problem; a key-changed member keeps the banner; mismatch notices clear only after a verified open or event; the rotation banner clears when `rotating` is false or the read fails; an older, slower refresh never overwrites a newer one. HaloTests 306.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index 9244fd144285a7a47bb3a5763c7511b90093853e..9f215fdf27744c841735fc94856d908ab4e66964 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -41,6 +41,9 @@ final class AppStore {
     private(set) var vaults: [VaultStore] = []
     /// Server accounts, one per server (server spec §5.1).
     private(set) var servers: [ServerStore] = []
+    /// Per vault: the newest member-list request, and whether one of them came with Rust's event.
+    @ObservationIgnored private var membersGenerations: [String: Int] = [:]
+    @ObservationIgnored private var membersVerified: Set<String> = []
     /// The Server… sheet: Add Vault, Welcome, a `halo://server` link or Sign In Again.
     var serverSignIn: ServerSignInRequest?
     /// The sheet is past its form (signed in, setting up): links are ignored meanwhile.
@@ -352,12 +355,14 @@ final class AppStore {
     /// Sidebar nodes dropped onto `parent` in vault `target`: nodes of that vault move
     /// within it; others move between vaults, or copy with `copy` (⌥ on the Mac).
     func drop(_ drags: [NodeDrag], into target: String, parent: String?, copy: Bool) -> Bool {
-        guard !drags.isEmpty else { return false }
+        guard !drags.isEmpty, vault(target)?.canEdit != false else { return false }
         let here = drags.filter { $0.vault == target }.map(\.node)
         if !here.isEmpty, let library = vault(target)?.library { library.move(here, into: parent) }
         let away = Dictionary(grouping: drags.filter { $0.vault != target }, by: \.vault)
         for (source, nodes) in away {
             let ids = nodes.map(\.node)
+            // A Viewer's vault can't lose items: dragging out of it copies.
+            let copy = copy || vault(source)?.canEdit == false
             Task { await transfer(ids, from: source, to: target, parent: parent, copy: copy) }
         }
         return true
@@ -397,8 +402,10 @@ final class AppStore {
         for vault in locked.compactMap({ self.vault($0.id) }) where vault.phase == .locked {
             if let accountId = vault.serverAccountId {
                 guard unlockedServers.contains(accountId), let server = server(accountId) else { continue }
-                do { try await vault.unlock(fromGrantOf: server.account) }
-                catch { notices.append((vault, presentableMessage(error))) }
+                do {
+                    try await vault.unlock(fromGrantOf: server.account)
+                    noteOpened(vault, on: server)
+                } catch { notices.append((vault, presentableMessage(error))) }
             } else if let own = keys[vault.key.account] {
                 switch await vault.unlock(withKey: own) {
                 case .unlocked: break
@@ -641,7 +648,7 @@ final class AppStore {
     /// New Computer / New Folder are allowed only with a library, no sheet up (menu
     /// commands and iPad keyboard shortcuts stay live under one) and no Recovery Key gate.
     var canCreateItems: Bool {
-        library != nil && workspace.sheet == nil && !recoveryKeyGateShown
+        library != nil && workspace.sheet == nil && !recoveryKeyGateShown && library?.canEdit != false
     }
 
     /// The sheet to present: the workspace's, while its vault has a library. A sheet whose
@@ -752,8 +759,10 @@ final class AppStore {
     func openLockedVaults(of server: ServerStore) async {
         guard server.keyPairUnlocked else { return }
         for vault in vaults where vault.serverAccountId == server.id && vault.phase == .locked {
-            do { try await vault.unlock(fromGrantOf: server.account) }
-            catch { vault.message = presentableMessage(error) }
+            do {
+                try await vault.unlock(fromGrantOf: server.account)
+                noteOpened(vault, on: server)
+            } catch { vault.message = presentableMessage(error) }
         }
         derivePhase()
     }
@@ -1040,9 +1049,41 @@ final class AppStore {
             guard let self, let vault = self.vault(entry) else { return }
             self.adoptName(of: vault)
         }
+        server.onMembersChanged = { [weak self, weak server] entry in
+            guard let self, let server, let vault = self.vault(entry) else { return }
+            vault.refreshAccess()
+            Task { await self.refreshMembers(of: vault, afterEvent: true) { await server.membersInfo(entryId: vault.id) } }
+        }
+        server.onRotationProgress = { [weak self] entry, done, total in
+            self?.vault(entry)?.rotationProgress(done: done, total: total)
+        }
+        server.onTrustProblem = { [weak self] entry, problem in self?.vault(entry)?.report(problem) }
+        server.onRecordForbidden = { [weak self] entry in self?.vault(entry)?.recordForbidden() }
         return server
     }
 
+    /// Reads a shared vault's member list and updates its role, rotation state and notices.
+    /// Only the newest request of a vault is applied: a slow earlier answer can't undo a later one.
+    /// `afterEvent` marks Rust's `membersChanged` (a verified refetch), which survives being
+    /// overtaken by a later plain refresh.
+    func refreshMembers(of vault: VaultStore, afterEvent: Bool = false,
+                        fetch: @escaping () async -> MembersInfo?) async {
+        guard vault.phase == .unlocked else { return }
+        let generation = (membersGenerations[vault.id] ?? 0) + 1
+        membersGenerations[vault.id] = generation
+        if afterEvent { membersVerified.insert(vault.id) }
+        let info = await fetch()
+        guard membersGenerations[vault.id] == generation else { return }
+        let verified = membersVerified.remove(vault.id) != nil
+        vault.membersChanged(info: info, afterVerifiedRefetch: verified)
+    }
+
+    /// After a server vault opened: a Manager's "Key rotation pending" is read from the server.
+    private func noteOpened(_ vault: VaultStore, on server: ServerStore) {
+        guard vault.access?.role == .manager else { return }
+        Task { await refreshMembers(of: vault) { await server.membersInfo(entryId: vault.id) } }
+    }
+
     /// The Keychain items the unlock prompt reads for server accounts: the refresh token
     /// of each account not resumed yet, and every account's private key unless its
     /// passphrase is due. Server vaults open only when their key was read in this prompt.
diff --git a/app/Halo/Core/HaloError+Presentation.swift b/app/Halo/Core/HaloError+Presentation.swift
index 185527c5e6a28033094aceea0fa85c462ca148f3..628d892f74ec4f913d02d79f1cd54c06c3a72cfa 100644
--- a/app/Halo/Core/HaloError+Presentation.swift
+++ b/app/Halo/Core/HaloError+Presentation.swift
@@ -7,6 +7,34 @@ extension HaloError {
         }
     }
 
+    /// The blocking notice for an error that refused a shared vault (spec §4.4, §4.5, §8).
+    var trustProblem: TrustProblem? {
+        switch kind {
+        case .keyChanged: .keyChanged(username: Self.person(in: userMessage))
+        case .memberLogMismatch: .logMismatch
+        case .keysMismatch: .keysMismatch
+        default: nil
+        }
+    }
+
+    /// The person a `keyChanged` message names ("<name>'s key changed"); the message as is otherwise.
+    private static func person(in message: String) -> String {
+        guard let range = message.range(of: "'s key changed") else { return message }
+        return String(message[..<range.lowerBound])
+    }
+
+    /// A short heading for errors that have their own wording in the shared-vault spec (§8).
+    var title: String? {
+        switch kind {
+        case .keyChanged: "Key changed"
+        case .memberLogMismatch: "Member list doesn't match"
+        case .keysMismatch: "This vault's keys don't match its signed member list"
+        case .lastManager: "A vault needs a Manager"
+        case .notAllowed: "Not allowed"
+        default: nil
+        }
+    }
+
     var userMessage: String {
         switch self {
         case .Failed(_, let message, _): message
@@ -16,6 +44,41 @@ extension HaloError {
 
 /// A user-presentable message for any error thrown while talking to the core or Keychain.
 func presentableMessage(_ error: Error) -> String {
-    if let halo = error as? HaloError { return halo.userMessage }
+    if let halo = error as? HaloError {
+        if let wording = SharedVaultWording.message(for: halo.kind, detail: halo.userMessage) { return wording }
+        return halo.userMessage
+    }
     return "Something went wrong: \(error.localizedDescription)"
 }
+
+/// The shared-vault wording of server spec §8, for the errors Rust raises with its own text.
+enum SharedVaultWording {
+    static func message(for kind: ErrorKind, detail: String) -> String? {
+        switch kind {
+        case .keyChanged:
+            // Rust's text already names the person and says to remove and re-add them.
+            detail
+        case .memberLogMismatch:
+            "The server's member list doesn't match what this device saw before, or isn't validly signed. "
+                + "The vault stays closed until the server's list matches."
+        case .keysMismatch: "This vault's keys don't match its signed member list."
+        case .lastManager: "A vault needs at least one Manager. Make someone else a Manager first."
+        case .notAllowed: "Your role doesn't allow this."
+        default: nil
+        }
+    }
+
+    static func message(for problem: TrustProblem, vault: String) -> (title: String, detail: String) {
+        switch problem {
+        case .keyChanged(let username):
+            ("\(username)'s key changed",
+             "Halo won't share keys with \(username) or accept changes they sign. Remove them, then add them again after checking with them.")
+        case .logMismatch:
+            ("The member list for \(vault) doesn't match",
+             "This server's member list for \(vault) doesn't match what this device saw before.")
+        case .keysMismatch:
+            ("This vault's keys don't match its signed member list",
+             "\(vault) stays as it was until the server's keys can be trusted.")
+        }
+    }
+}
diff --git a/app/Halo/Core/ServerStore.swift b/app/Halo/Core/ServerStore.swift
index bb4c5bdba3a049b5e57f2dde2096721fb586ca4d..b3512130dcae5fcc1979a10c4f1f918c1be39e75 100644
--- a/app/Halo/Core/ServerStore.swift
+++ b/app/Halo/Core/ServerStore.swift
@@ -16,13 +16,25 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
     private let onStatus: @Sendable () -> Void
     private let onVaultStatus: @Sendable (String) -> Void
     private let onVaultGone: @Sendable (String) -> Void
+    private let onMembers: @Sendable (String) -> Void
+    private let onRotation: @Sendable (String, UInt32, UInt32) -> Void
+    private let onTrustProblem: @Sendable (String, TrustProblem) -> Void
+    private let onForbidden: @Sendable (String, String) -> Void
 
     init(keyStore: VaultKeyStore, onStatus: @escaping @Sendable () -> Void,
-         onVaultStatus: @escaping @Sendable (String) -> Void, onVaultGone: @escaping @Sendable (String) -> Void) {
+         onVaultStatus: @escaping @Sendable (String) -> Void, onVaultGone: @escaping @Sendable (String) -> Void,
+         onMembers: @escaping @Sendable (String) -> Void = { _ in },
+         onRotation: @escaping @Sendable (String, UInt32, UInt32) -> Void = { _, _, _ in },
+         onTrustProblem: @escaping @Sendable (String, TrustProblem) -> Void = { _, _ in },
+         onForbidden: @escaping @Sendable (String, String) -> Void = { _, _ in }) {
         self.keyStore = keyStore
         self.onStatus = onStatus
         self.onVaultStatus = onVaultStatus
         self.onVaultGone = onVaultGone
+        self.onMembers = onMembers
+        self.onRotation = onRotation
+        self.onTrustProblem = onTrustProblem
+        self.onForbidden = onForbidden
     }
 
     /// True only once stored: Rust keeps the new token unused until then and asks again.
@@ -44,6 +56,10 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
     func statusChanged(accountId: String) { onStatus() }
     func vaultStatusChanged(entryId: String) { onVaultStatus(entryId) }
     func vaultGone(entryId: String) { onVaultGone(entryId) }
+    func membersChanged(entryId: String) { onMembers(entryId) }
+    func rotationProgress(entryId: String, done: UInt32, total: UInt32) { onRotation(entryId, done, total) }
+    func vaultTrustProblem(entryId: String, problem: TrustProblem) { onTrustProblem(entryId, problem) }
+    func recordForbidden(entryId: String, recordId: String) { onForbidden(entryId, recordId) }
 }
 
 /// One server account (one per server): its sign-in state, its sync status and its
@@ -73,6 +89,12 @@ final class ServerStore: Identifiable {
     @ObservationIgnored var onVaultGone: ((String) -> Void)?
     /// Called after a vault's status changed (a pull may have brought its name).
     @ObservationIgnored var onVaultStatusChange: ((String) -> Void)?
+    /// Shared vaults (spec §7): the member list or the keys changed, a rotation advanced
+    /// (done, total), a trust check failed, the server refused a record change.
+    @ObservationIgnored var onMembersChanged: ((String) -> Void)?
+    @ObservationIgnored var onRotationProgress: ((String, UInt32, UInt32) -> Void)?
+    @ObservationIgnored var onTrustProblem: ((String, TrustProblem) -> Void)?
+    @ObservationIgnored var onRecordForbidden: ((String) -> Void)?
 
     /// Sets the listener first, as `resume` and token rotation need it.
     init(account: ServerAccount, keyStore: VaultKeyStore, passphrases: PassphraseSchedule) {
@@ -87,7 +109,15 @@ final class ServerStore: Identifiable {
             keyStore: keyStore,
             onStatus: { [weak self] in Task { @MainActor in self?.refresh() } },
             onVaultStatus: { [weak self] entry in Task { @MainActor in self?.refreshVault(entry) } },
-            onVaultGone: { [weak self] entry in Task { @MainActor in self?.onVaultGone?(entry) } }
+            onVaultGone: { [weak self] entry in Task { @MainActor in self?.onVaultGone?(entry) } },
+            onMembers: { [weak self] entry in Task { @MainActor in self?.onMembersChanged?(entry) } },
+            onRotation: { [weak self] entry, done, total in
+                Task { @MainActor in self?.onRotationProgress?(entry, done, total) }
+            },
+            onTrustProblem: { [weak self] entry, problem in
+                Task { @MainActor in self?.onTrustProblem?(entry, problem) }
+            },
+            onForbidden: { [weak self] entry, _ in Task { @MainActor in self?.onRecordForbidden?(entry) } }
         )
         self.bridge = bridge
         account.setListener(listener: bridge)
@@ -129,6 +159,13 @@ final class ServerStore: Identifiable {
         onVaultStatusChange?(entryId)
     }
 
+    /// The vault's member list (blocks on the network: runs detached). Nil when it can't be
+    /// read (offline, locked, not a manager's concern): callers keep what they had.
+    func membersInfo(entryId: String) async -> MembersInfo? {
+        let account = account
+        return await Task.detached { try? account.vaultMembers(entryId: entryId).list() }.value
+    }
+
     /// Starts syncing with the Keychain's refresh token (nil: none there, so "Sign in
     /// again") and, when it was read, the key pair's private bytes.
     func resume(refreshToken: String?, privateKey: Data?) async {
diff --git a/app/Halo/Core/VaultStore.swift b/app/Halo/Core/VaultStore.swift
index 5384fb5bc5c938afd0aec318cf131b7637339046..6773447d0f0f9d10d66a8d12065c363117f0d930 100644
--- a/app/Halo/Core/VaultStore.swift
+++ b/app/Halo/Core/VaultStore.swift
@@ -82,6 +82,22 @@ final class VaultStore: Identifiable {
     /// A vault moved to a server from this device whose iCloud zone is still there
     /// (Delete iCloud Copy… offers to remove it).
     private(set) var hasICloudCopy = false
+    /// False for a Viewer of a shared vault (a vault with no role is fully editable).
+    var canEdit: Bool { access?.canEdit ?? true }
+
+    /// A shared server vault's role and scope for this member; nil for every other vault
+    /// (full access) and while locked. Refreshed on unlock and on `membersChanged`.
+    private(set) var access: VaultAccess? {
+        didSet { library?.access = access }
+    }
+    /// While this device rotates the vault's keys: records done of the total counted.
+    private(set) var rotation: RotationProgress?
+    /// A Manager's vault whose server still wants a key rotation ("Key rotation pending").
+    private(set) var rotationDue = false
+    /// A failed trust check, from the live follower or from opening: a blocking notice.
+    private(set) var trustProblem: TrustProblem?
+    /// The server refused a change made here: "You no longer have permission to edit this".
+    var permissionNotice = false
 
     /// Nil when the database couldn't be opened (`phase` is `.failed`).
     @ObservationIgnored private(set) var core: HaloCore?
@@ -119,6 +135,7 @@ final class VaultStore: Identifiable {
         }
         guard case .success(let core) = opened else { return }
         self.core = core
+        if phase == .unlocked { access = core.access() }
         if entry.kind == .icloud {
             sync = SyncController(core: core, containerID: cloudContainer, key: key)
         }
@@ -148,10 +165,84 @@ final class VaultStore: Identifiable {
     /// Reads the core's state again (after a change, an unlock or a lock).
     func refreshPhase() {
         guard let core else { return }
-        phase = Self.phase(of: core)
+        let next = Self.phase(of: core)
+        // Before `phase` changes, so the library made for it already knows its role.
+        access = next == .unlocked ? core.access() : nil
+        if next != .unlocked {
+            rotation = nil
+            rotationDue = false
+        }
+        phase = next
         refreshStatus()
     }
 
+    /// A vault's role refreshed from the cached member log (works offline).
+    func refreshAccess() {
+        access = phase == .unlocked ? core?.access() : nil
+    }
+
+    // MARK: Shared vaults
+
+    struct RotationProgress: Equatable {
+        var done: UInt32
+        var total: UInt32
+
+        /// 0...1, or nil while the records are still being counted.
+        var fraction: Double? { total == 0 ? nil : min(1, Double(done) / Double(total)) }
+    }
+
+    /// `membersChanged`: the member list or the keys changed (a rotation, when this device
+    /// ran it, has ended). `info` is `VaultMembers.list()`, nil when it couldn't be read.
+    /// `afterVerifiedRefetch` is true only for Rust's own event, which fires after it verified
+    /// the log and grant again; a plain `list()` proves nothing about the keys.
+    func membersChanged(info: MembersInfo?, afterVerifiedRefetch: Bool = false) {
+        refreshAccess()
+        // The rotation ended, or there is none: never leave the progress banner up.
+        if info?.rotating != true { rotation = nil }
+        if afterVerifiedRefetch {
+            switch trustProblem {
+            case .logMismatch?, .keysMismatch?: trustProblem = nil
+            default: break
+            }
+        }
+        guard let info else { return }
+        // A changed key stays a blocking warning while anyone's pin still shows it.
+        if case .keyChanged? = trustProblem, !info.members.contains(where: { $0.trust == .keyChanged }) {
+            trustProblem = nil
+        }
+        rotationDue = info.rotationDue && info.myRole == .manager
+    }
+
+    /// `rotationProgress` (only on the rotating device).
+    func rotationProgress(done: UInt32, total: UInt32) {
+        rotation = RotationProgress(done: done, total: total)
+    }
+
+    /// `vaultTrustProblem`, or an open that failed with the matching error.
+    func report(_ problem: TrustProblem) { trustProblem = problem }
+
+    /// An error that opened nothing: a trust problem becomes the blocking notice.
+    func noteOpenError(_ error: Error) {
+        if let problem = (error as? HaloError)?.trustProblem { trustProblem = problem }
+    }
+
+    /// `recordForbidden`: the local copy was put back to the server's; lists are reloaded.
+    func recordForbidden() {
+        permissionNotice = true
+        library?.refreshCredentials()
+        library?.noteChanged()
+    }
+
+    /// The banners a shared vault shows, in order (spec §7, §8).
+    var sharedNotices: [SharedVaultNotice] {
+        var notices: [SharedVaultNotice] = []
+        if let rotation { notices.append(.updatingKeys(vault: name, progress: rotation)) }
+        else if rotationDue { notices.append(.rotationPending) }
+        if let trustProblem { notices.append(.trust(trustProblem, vault: name)) }
+        if permissionNotice { notices.append(.noPermission) }
+        return notices
+    }
+
     func updateEntry(_ entry: VaultEntry) { self.entry = entry }
 
     /// A vault Rust handed over already unlocked (a new or attached server vault): `phase`
@@ -218,7 +309,13 @@ final class VaultStore: Identifiable {
     func unlock(fromGrantOf account: ServerAccount) async throws {
         guard core != nil else { throw Self.noCore }
         let id = id
-        _ = try await Task.detached { try account.unlockVault(entryId: id) }.value
+        do {
+            _ = try await Task.detached { try account.unlockVault(entryId: id) }.value
+        } catch {
+            noteOpenError(error)
+            throw error
+        }
+        trustProblem = nil
         refreshPhase()
         snapshotIfDue()
     }
@@ -381,6 +478,7 @@ final class VaultStore: Identifiable {
         if phase == .unlocked {
             if library == nil, let core {
                 let library = LibraryStore(core: core, vaultId: id, workspace: workspace)
+                library.access = access
                 self.library = library
                 onLibrary?(library)
             }
@@ -393,3 +491,47 @@ final class VaultStore: Identifiable {
         }
     }
 }
+
+/// A banner of a shared vault (server spec §7).
+enum SharedVaultNotice: Equatable {
+    case updatingKeys(vault: String, progress: VaultStore.RotationProgress)
+    case rotationPending
+    case trust(TrustProblem, vault: String)
+    case noPermission
+
+    var title: String {
+        switch self {
+        case .updatingKeys(let vault, _): "Updating keys for \(vault)…"
+        case .rotationPending: "Key rotation pending"
+        case .trust(let problem, let vault): SharedVaultWording.message(for: problem, vault: vault).title
+        case .noPermission: "You no longer have permission to edit this"
+        }
+    }
+
+    var detail: String? {
+        switch self {
+        case .updatingKeys: nil
+        case .rotationPending:
+            "Halo will try again the next time this vault opens. Members who were removed are already cut off."
+        case .trust(let problem, let vault): SharedVaultWording.message(for: problem, vault: vault).detail
+        case .noPermission: "Your change was undone. Ask a Manager if you need to edit here."
+        }
+    }
+
+    /// Blocking: the person has to deal with it (it can't be dismissed).
+    var isBlocking: Bool {
+        if case .trust = self { return true }
+        return false
+    }
+
+    var identifier: String {
+        switch self {
+        case .updatingKeys: "rotationProgress"
+        case .rotationPending: "rotationPending"
+        case .trust(.keyChanged, _): "trustKeyChanged"
+        case .trust(.logMismatch, _): "trustLogMismatch"
+        case .trust(.keysMismatch, _): "trustKeysMismatch"
+        case .noPermission: "noPermission"
+        }
+    }
+}
diff --git a/app/Halo/Credentials/CredentialEditor.swift b/app/Halo/Credentials/CredentialEditor.swift
index 27eed71f5b0b7fd3ee9375962f8d32a8aade3660..329122b60f2c6a040621ea9b4beb09e79ee0b225 100644
--- a/app/Halo/Credentials/CredentialEditor.swift
+++ b/app/Halo/Credentials/CredentialEditor.swift
@@ -125,7 +125,7 @@ struct CredentialEditor: View {
                 ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                 ToolbarItem(placement: .confirmationAction) {
                     Button("Save", action: save)
-                        .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
+                        .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || (isEditing && !library.canEdit))
                         .accessibilityIdentifier("credSave")
                 }
             }
diff --git a/app/Halo/Credentials/CredentialsView.swift b/app/Halo/Credentials/CredentialsView.swift
index d40ff04168f62ad8430f878c6c2555a7a80c66db..ab4f4a3682c07f16cecb799736c48a93cb55113b 100644
--- a/app/Halo/Credentials/CredentialsView.swift
+++ b/app/Halo/Credentials/CredentialsView.swift
@@ -33,10 +33,14 @@ struct CredentialsView: View {
                     .buttonStyle(.plain)
                     .accessibilityIdentifier("credential-\(c.name)")
                     .contextMenu {
-                        Button("Delete", systemImage: "trash", role: .destructive) { pendingDelete = c }
+                        if library.canEdit {
+                            Button("Delete", systemImage: "trash", role: .destructive) { pendingDelete = c }
+                        }
                     }
                     .swipeActions {
-                        Button("Delete", role: .destructive) { pendingDelete = c }
+                        if library.canEdit {
+                            Button("Delete", role: .destructive) { pendingDelete = c }
+                        }
                     }
                 }
             }
@@ -46,16 +50,18 @@ struct CredentialsView: View {
                 ToolbarItem(placement: .confirmationAction) {
                     Button("Done") { dismiss() }.accessibilityIdentifier("credentialsDone")
                 }
-                ToolbarItem(placement: Self.addPlacement) {
-                    Menu {
-                        Button("Password, Key or Token…", systemImage: "key") { adding = true }
-                            .accessibilityIdentifier("addPasswordOrKey")
-                        Button("Generate SSH Key…", systemImage: "key.horizontal") { generating = true }
-                            .accessibilityIdentifier("generateSshKey")
-                    } label: {
-                        Label("Add", systemImage: "plus")
+                if library.canCreateCredentials {
+                    ToolbarItem(placement: Self.addPlacement) {
+                        Menu {
+                            Button("Password, Key or Token…", systemImage: "key") { adding = true }
+                                .accessibilityIdentifier("addPasswordOrKey")
+                            Button("Generate SSH Key…", systemImage: "key.horizontal") { generating = true }
+                                .accessibilityIdentifier("generateSshKey")
+                        } label: {
+                            Label("Add", systemImage: "plus")
+                        }
+                        .accessibilityIdentifier("addCredential")
                     }
-                    .accessibilityIdentifier("addCredential")
                 }
             }
             .sheet(isPresented: $adding) { CredentialEditor(existing: nil) }
diff --git a/app/Halo/Inspector/InspectorView.swift b/app/Halo/Inspector/InspectorView.swift
index 2ebe3b78083ee62a190f379e4134d5c9ef646de2..27db0eae330751d0ba27795c886250fc4dab33a9 100644
--- a/app/Halo/Inspector/InspectorView.swift
+++ b/app/Halo/Inspector/InspectorView.swift
@@ -33,13 +33,16 @@ struct InspectorView: View {
                     Section(section.title) {
                         ForEach(section.fields, id: \.key) { FieldRow(target: target, field: $0) }
                     }
+                    .disabled(!library.canEdit)
                     // After the address, port and credential: the guest (spec §8).
                     if index == 0, let ids = proxmoxEndpoint {
                         ProxmoxGuestSection(host: ids.host, endpoint: ids.endpoint, choosing: $choosingGuest)
+                            .disabled(!library.canEdit)
                     }
                 }
                 if case .node(let id) = target, let row = library.row(id), !row.isFolder {
                     EndpointsSection(row: row)
+                        .disabled(!library.canEdit)
                 }
                 if !model.links.isEmpty {
                     Section(linksTitle) {
diff --git a/app/Halo/Library/LibraryStore.swift b/app/Halo/Library/LibraryStore.swift
index 98aac7bac49d1bd8fd54df8afe7f51eaf5e47d5f..b9318639f43ff4941184606a8a64c4d2b58c1c02 100644
--- a/app/Halo/Library/LibraryStore.swift
+++ b/app/Halo/Library/LibraryStore.swift
@@ -50,6 +50,9 @@ final class LibraryStore {
     /// The last command error, shown as a dismissible banner (or inline in the open sheet).
     var message: String?
     private(set) var credentials: [CredentialRow] = []
+    /// A shared server vault's role and scope for this member (nil: full access). Set by
+    /// the `VaultStore` that owns this library.
+    var access: VaultAccess?
     /// Sidebar folders shown expanded.
     var expandedFolders: Set<String> = []
 
@@ -60,6 +63,15 @@ final class LibraryStore {
         refreshCredentials()
     }
 
+    /// False for a Viewer: add, rename, move, delete and the inspector's fields are disabled.
+    var canEdit: Bool { access?.canEdit ?? true }
+
+    /// False for a member whose credential scope isn't All (and for a Viewer).
+    var canCreateCredentials: Bool { access?.canCreateCredentials ?? true }
+
+    /// Makes views reload (after the server undid a change made here).
+    func noteChanged() { revision &+= 1 }
+
     // MARK: Shared UI state
 
     /// This vault's part of the app-wide selection: nil while another vault's item is
@@ -186,40 +198,41 @@ final class LibraryStore {
 
     @discardableResult
     func newFolder(name: String, parent: String?) -> String? {
-        created(perform { try core.createFolder(parent: parent, name: name, position: .end) }, in: parent)
+        created(edit { try core.createFolder(parent: parent, name: name, position: .end) }, in: parent)
     }
 
     @discardableResult
     func newComputer(name: String, address: String, protocols: [ProtocolTag], parent: String?) -> String? {
-        created(perform {
+        created(edit {
             try core.createHost(parent: parent, name: name, address: address, protocols: protocols, position: .end)
         }, in: parent)
     }
 
     @discardableResult
     func rename(_ id: String, to name: String) -> Bool {
-        perform { try core.rename(id: id, name: name) } != nil
+        edit { try core.rename(id: id, name: name) } != nil
     }
 
     @discardableResult
     func move(_ ids: [String], into parent: String?) -> Bool {
-        perform { try core.moveNodes(ids: ids, parent: parent, position: .end) } != nil
+        edit { try core.moveNodes(ids: ids, parent: parent, position: .end) } != nil
     }
 
     /// Applies a List `onMove` to Rust sort keys.
     func reorder(rows: [NodeRow], from: IndexSet, to: Int, parent: String?) {
+        guard canEdit else { return }
         let ids = from.map { rows[$0].id }
         let position: Position = to < rows.count ? .before(id: rows[to].id) : .end
         if case .before(let anchor) = position, ids.contains(anchor) { return }
-        perform { try core.moveNodes(ids: ids, parent: parent, position: position) }
+        edit { try core.moveNodes(ids: ids, parent: parent, position: position) }
     }
 
     func setFavorite(_ ids: [String], _ favorite: Bool) {
-        perform { try core.setFavorite(ids: ids, favorite: favorite) }
+        edit { try core.setFavorite(ids: ids, favorite: favorite) }
     }
 
     func trash(_ ids: [String]) {
-        guard perform({ try core.trashNodes(ids: ids) }) != nil else { return }
+        guard edit({ try core.trashNodes(ids: ids) }) != nil else { return }
         clearSelectionIfGone()
     }
 
@@ -236,6 +249,7 @@ final class LibraryStore {
 
     /// ⌫ on the Mac sidebar: trashes the selected folder or computer (not a connection).
     func trashSelection() {
+        guard canEdit else { return }
         switch selection {
         case .node(let id), .folder(let id): trash([id])
         case .endpoint, .trash, nil: break
@@ -243,32 +257,32 @@ final class LibraryStore {
     }
 
     func restore(_ ids: [String]) {
-        perform { try core.restoreNodes(ids: ids) }
+        edit { try core.restoreNodes(ids: ids) }
     }
 
     func emptyTrash() {
-        perform { try core.emptyTrash() }
+        edit { try core.emptyTrash() }
     }
 
     // MARK: Connections and inspector
 
     func addEndpoint(host: String, protocol tag: ProtocolTag) {
-        perform { try core.addEndpoint(host: host, protocol: tag) }
+        edit { try core.addEndpoint(host: host, protocol: tag) }
     }
 
     func removeEndpoint(host: String, endpoint: String) {
-        guard perform({ try core.removeEndpoint(host: host, endpoint: endpoint) }) != nil else { return }
+        guard edit({ try core.removeEndpoint(host: host, endpoint: endpoint) }) != nil else { return }
         if selection == .endpoint(host: host, endpoint: endpoint) { selection = .node(host) }
     }
 
     func makeDefault(host: String, endpoint: String) {
-        perform { try core.setDefaultEndpoint(host: host, endpoint: endpoint) }
+        edit { try core.setDefaultEndpoint(host: host, endpoint: endpoint) }
     }
 
     /// Chooses (or with nil clears) the guest a Proxmox connection opens.
     @discardableResult
     func setProxmoxGuest(host: String, endpoint: String, guest: ProxmoxGuestRecord?) -> Bool {
-        perform { try core.setProxmoxGuest(host: host, endpoint: endpoint, guest: guest) } != nil
+        edit { try core.setProxmoxGuest(host: host, endpoint: endpoint, guest: guest) } != nil
     }
 
     /// The guests of a Proxmox connection's server, for the picker. Throws
@@ -279,15 +293,15 @@ final class LibraryStore {
 
     /// Pins the certificate the picker was just shown, if it's still the one the server presented.
     func trustProxmoxCertificate(endpoint: String, sha256: String) -> Bool {
-        perform { try core.trustProxmoxCertificate(endpointId: endpoint, sha256: sha256) } != nil
+        edit { try core.trustProxmoxCertificate(endpointId: endpoint, sha256: sha256) } != nil
     }
 
     func setField(_ target: Target, key: String, input: FieldInput) {
-        perform { try core.setField(target: target, key: key, value: input) }
+        edit { try core.setField(target: target, key: key, value: input) }
     }
 
     func setCredential(_ target: Target, choice: CredChoice) {
-        perform { try core.setCredential(target: target, choice: choice) }
+        edit { try core.setCredential(target: target, choice: choice) }
     }
 
     /// Clears an override. Credentials have their own command; Rust rejects `setField` on them.
@@ -410,6 +424,16 @@ final class LibraryStore {
         return ok
     }
 
+    /// A change to the vault's computers and folders: refused for a Viewer, before it reaches Rust.
+    @discardableResult
+    private func edit<T>(_ body: () throws -> T) -> T? {
+        guard canEdit else {
+            message = SharedVaultWording.message(for: .notAllowed, detail: "")
+            return nil
+        }
+        return perform(body)
+    }
+
     @discardableResult
     private func perform<T>(_ body: () throws -> T) -> T? {
         do {
diff --git a/app/Halo/Main/MainToolbar.swift b/app/Halo/Main/MainToolbar.swift
index 38954e37124890b42386520bbb0d4225e99abc23..b6c2af6b20dba54d4c15ca465dc4ca1fb5d37f87 100644
--- a/app/Halo/Main/MainToolbar.swift
+++ b/app/Halo/Main/MainToolbar.swift
@@ -58,9 +58,12 @@ struct AddMenu: View {
             .disabled(!store.canCreateItems)
             .accessibilityIdentifier("newFolder")
             let unlocked = store.vaults.filter { $0.phase == .unlocked }
-            if unlocked.count > 1 {
+            // Offered whenever there is a choice of vaults, listing only those that can be edited:
+            // one editable vault beside a View-only one is still worth targeting.
+            let editable = unlocked.filter(\.canEdit)
+            if unlocked.count > 1, !editable.isEmpty {
                 Menu("New Computer in", systemImage: "desktopcomputer") {
-                    ForEach(unlocked) { vault in
+                    ForEach(editable) { vault in
                         Button(vault.name) { vault.library?.sheet = .newComputer(parent: nil) }
                             .accessibilityIdentifier("newComputerIn-\(vault.name)")
                     }
diff --git a/app/Halo/Server/ServerBanners.swift b/app/Halo/Server/ServerBanners.swift
index 1bcd02385f4714d00847164d521e329d59a084de..c9333cecf33c4c633a156eb7ba9dcc7026f4f263 100644
--- a/app/Halo/Server/ServerBanners.swift
+++ b/app/Halo/Server/ServerBanners.swift
@@ -24,6 +24,9 @@ struct ServerBanners: View {
             }
             .accessibilityIdentifier("serverSignedOut-\(vault.name)")
         }
+        ForEach(vault.sharedNotices, id: \.identifier) { notice in
+            SharedVaultNoticeRow(notice: notice) { vault.permissionNotice = false }
+        }
         if vault.gone {
             VStack(alignment: .leading, spacing: 6) {
                 Label("\(vault.name) was deleted on \(server.host), or your access to it was removed.",
@@ -41,3 +44,56 @@ struct ServerBanners: View {
         }
     }
 }
+
+/// One shared-vault banner (server spec §7): rotation progress, a pending rotation, a
+/// blocking trust problem, or a refused edit (the only one the person can dismiss).
+struct SharedVaultNoticeRow: View {
+    let notice: SharedVaultNotice
+    let dismiss: () -> Void
+
+    var body: some View {
+        VStack(alignment: .leading, spacing: 6) {
+            HStack(alignment: .top) {
+                Label(notice.title, systemImage: symbol)
+                    .foregroundStyle(color)
+                if case .noPermission = notice {
+                    Spacer()
+                    Button("Dismiss", systemImage: "xmark", action: dismiss)
+                        .labelStyle(.iconOnly)
+                        .buttonStyle(.borderless)
+                }
+            }
+            if case .updatingKeys(_, let progress) = notice {
+                if let fraction = progress.fraction {
+                    ProgressView(value: fraction)
+                } else {
+                    ProgressView()
+                }
+            }
+            if let detail = notice.detail {
+                Text(detail)
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+            }
+        }
+        .accessibilityElement(children: .contain)
+        .accessibilityIdentifier("sharedNotice-\(notice.identifier)")
+    }
+
+    private var symbol: String {
+        switch notice {
+        case .updatingKeys: "key.horizontal"
+        case .rotationPending: "clock.badge.exclamationmark"
+        case .trust: "exclamationmark.shield"
+        case .noPermission: "lock"
+        }
+    }
+
+    private var color: Color {
+        switch notice {
+        case .updatingKeys: .secondary
+        case .rotationPending, .noPermission: .orange
+        case .trust: .red
+        }
+    }
+}
diff --git a/app/Halo/Sidebar/NodeRows.swift b/app/Halo/Sidebar/NodeRows.swift
index ab796a62ac8b84d67ddc9fb41a4eafccf1db094f..477118f5189a175190aa10a5d19f7b3164df1d3d 100644
--- a/app/Halo/Sidebar/NodeRows.swift
+++ b/app/Halo/Sidebar/NodeRows.swift
@@ -71,7 +71,9 @@ struct NodeActions: ViewModifier {
         content.contextMenu {
             if row.isFolder {
                 Button("New Computer Here", systemImage: "desktopcomputer") { library.sheet = .newComputer(parent: row.id) }
+                    .disabled(!library.canEdit)
                 Button("New Folder Here", systemImage: "folder.badge.plus") { library.sheet = .newFolder(parent: row.id) }
+                    .disabled(!library.canEdit)
                 Divider()
             } else {
                 if let endpoint = SessionStore.defaultEndpoint(of: row), SessionStore.canConnect(endpoint) {
@@ -101,23 +103,27 @@ struct NodeActions: ViewModifier {
                         Button(tag.title, systemImage: tag.symbol) { library.addEndpoint(host: row.id, protocol: tag) }
                     }
                 }
+                .disabled(!library.canEdit)
                 Divider()
             }
             Button("Rename…", systemImage: "pencil") { library.sheet = .rename(id: row.id, name: row.name) }
+                .disabled(!library.canEdit)
             Button("Move to…", systemImage: "folder") { library.sheet = .move(ids: [row.id]) }
+                .disabled(!library.canEdit)
             let others = store.vaults.filter { $0.id != library.vaultId && $0.core != nil }
             if !others.isEmpty {
                 Menu("Move to Vault", systemImage: "arrow.right.square") {
                     ForEach(others) { vault in
                         Button(vault.name) { transfer(to: vault, copy: false) }
-                            .disabled(vault.phase != .unlocked)
+                            .disabled(vault.phase != .unlocked || !vault.canEdit)
                             .accessibilityIdentifier("moveToVault-\(vault.name)")
                     }
                 }
+                .disabled(!library.canEdit)
                 Menu("Copy to Vault", systemImage: "doc.on.doc") {
                     ForEach(others) { vault in
                         Button(vault.name) { transfer(to: vault, copy: true) }
-                            .disabled(vault.phase != .unlocked)
+                            .disabled(vault.phase != .unlocked || !vault.canEdit)
                             .accessibilityIdentifier("copyToVault-\(vault.name)")
                     }
                 }
@@ -126,8 +132,10 @@ struct NodeActions: ViewModifier {
                    systemImage: row.favorite ? "star.slash" : "star") {
                 library.setFavorite([row.id], !row.favorite)
             }
+            .disabled(!library.canEdit)
             Divider()
             Button("Move to Trash", systemImage: "trash", role: .destructive) { library.trash([row.id]) }
+                .disabled(!library.canEdit)
         }
     }
 }
@@ -230,7 +238,7 @@ struct TrashRow: View {
                 .accessibilityIdentifier("trashRow")
                 .dropDestination(for: String.self) { items, _ in
                     let ids = NodeDrag.parse(items).filter { $0.vault == library.vaultId }.map(\.node)
-                    guard !ids.isEmpty else { return false }
+                    guard !ids.isEmpty, library.canEdit else { return false }
                     library.trash(ids)
                     return true
                 }
diff --git a/app/Halo/Sidebar/TrashView.swift b/app/Halo/Sidebar/TrashView.swift
index 0984bcbc33abf88645504d0e5efd5cd92e52dd76..866036b6558baab7b3ed7ad566befb2995593c63 100644
--- a/app/Halo/Sidebar/TrashView.swift
+++ b/app/Halo/Sidebar/TrashView.swift
@@ -15,6 +15,7 @@ struct TrashView: View {
                     NodeLabel(row: row)
                     Button("Restore") { library.restore([row.id]) }
                         .buttonStyle(.borderless)
+                        .disabled(!library.canEdit)
                         .accessibilityIdentifier("restore-\(row.name)")
                 }
             }
@@ -22,7 +23,7 @@ struct TrashView: View {
         .navigationTitle("Trash")
         .toolbar {
             Button("Empty Trash", role: .destructive) { confirmEmpty = true }
-                .disabled(rows.isEmpty)
+                .disabled(rows.isEmpty || !library.canEdit)
                 .accessibilityIdentifier("emptyTrash")
         }
         .confirmationDialog("Permanently delete everything in the Trash?", isPresented: $confirmEmpty) {
diff --git a/app/Halo/Sidebar/VaultSection.swift b/app/Halo/Sidebar/VaultSection.swift
index 9b048852faea43fb920132ea65cdcd3f1a9cc50f..2b368f091cb14428cefee4950c1250d4c85bd30f 100644
--- a/app/Halo/Sidebar/VaultSection.swift
+++ b/app/Halo/Sidebar/VaultSection.swift
@@ -98,6 +98,14 @@ struct VaultHeader: View {
             Image(systemName: VaultKindLabel.symbol(vault.entry.kind))
                 .accessibilityLabel(VaultKindLabel.name(vault.entry.kind))
             Text(vault.name)
+            if vault.access?.canEdit == false {
+                Text("View only")
+                    .font(.caption2)
+                    .foregroundStyle(.secondary)
+                    .padding(.horizontal, 6)
+                    .background(.quaternary, in: Capsule())
+                    .accessibilityIdentifier("viewOnly-\(vault.name)")
+            }
             if let server = store.server(of: vault), let summary = ServerStatusSummary(server.status(ofVault: vault.id)) {
                 Text(summary.title)
                     .font(.caption2)
@@ -131,6 +139,7 @@ struct VaultHeader: View {
                     newName = vault.name
                     renaming = true
                 }
+                .disabled(!vault.canEdit)
                 .accessibilityIdentifier("renameVault")
                 Button("Vault Settings…", systemImage: "gearshape") {
                     store.settingsVaultId = vault.id
diff --git a/app/HaloTests/SharedVaultStateTests.swift b/app/HaloTests/SharedVaultStateTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..04491fb33fedc309f615d657ee1f55772da2e9f5
--- /dev/null
+++ b/app/HaloTests/SharedVaultStateTests.swift
@@ -0,0 +1,289 @@
+import XCTest
+@testable import Halo
+
+/// Slice 3 / P4 task 1: the bridge's new callbacks, a vault's role and its banners.
+@MainActor
+final class SharedVaultStateTests: XCTestCase {
+    private func info(rotationDue: Bool = false, rotating: Bool = false,
+                      role: MemberRole = .manager) -> MembersInfo {
+        MembersInfo(members: [], myRole: role, rotationDue: rotationDue, rotating: rotating)
+    }
+
+    private func localVault() async throws -> VaultStore {
+        let store = try await TestVault.unlockedStore()
+        return try XCTUnwrap(store.vaults.first)
+    }
+
+    // MARK: Bridge
+
+    func testTheBridgeForwardsTheFourSharedVaultCallbacks() {
+        let members = expectation(description: "members")
+        let rotation = expectation(description: "rotation")
+        let trust = expectation(description: "trust")
+        let forbidden = expectation(description: "forbidden")
+        let bridge = ServerBridge(
+            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
+            onMembers: { entry in
+                XCTAssertEqual(entry, "e1")
+                members.fulfill()
+            },
+            onRotation: { entry, done, total in
+                XCTAssertEqual([entry, "\(done)/\(total)"], ["e1", "2/5"])
+                rotation.fulfill()
+            },
+            onTrustProblem: { _, problem in
+                XCTAssertEqual(problem, .keyChanged(username: "bob"))
+                trust.fulfill()
+            },
+            onForbidden: { entry, record in
+                XCTAssertEqual([entry, record], ["e1", "r1"])
+                forbidden.fulfill()
+            })
+        bridge.membersChanged(entryId: "e1")
+        bridge.rotationProgress(entryId: "e1", done: 2, total: 5)
+        bridge.vaultTrustProblem(entryId: "e1", problem: .keyChanged(username: "bob"))
+        bridge.recordForbidden(entryId: "e1", recordId: "r1")
+        wait(for: [members, rotation, trust, forbidden], timeout: 5)
+    }
+
+    // MARK: Access
+
+    func testAVaultWithoutARoleIsFullyEditable() async throws {
+        let vault = try await localVault()
+        XCTAssertNil(vault.access)
+        XCTAssertTrue(vault.canEdit)
+        let library = try XCTUnwrap(vault.library)
+        XCTAssertTrue(library.canEdit)
+        XCTAssertTrue(library.canCreateCredentials)
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    func testAViewerCannotEditOrCreateItems() async throws {
+        let store = try await TestVault.unlockedStore()
+        let library = try XCTUnwrap(store.library)
+        XCTAssertTrue(store.canCreateItems)
+        library.access = VaultAccess(role: .viewer, scope: .none, canEdit: false, canCreateCredentials: false)
+        XCTAssertFalse(library.canEdit)
+        XCTAssertFalse(library.canCreateCredentials)
+        XCTAssertFalse(store.canCreateItems)
+    }
+
+    func testAnEditorWithSelectedScopeEditsButCreatesNoCredentials() async throws {
+        let vault = try await localVault()
+        let library = try XCTUnwrap(vault.library)
+        library.access = VaultAccess(role: .editor, scope: .selected(credentialIds: ["c1"]), canEdit: true,
+                                     canCreateCredentials: false)
+        XCTAssertTrue(library.canEdit)
+        XCTAssertFalse(library.canCreateCredentials)
+    }
+
+    func testViewerReorderAndTrashAreRefused() async throws {
+        let vault = try await localVault()
+        let library = try XCTUnwrap(vault.library)
+        let folder = try XCTUnwrap(library.newFolder(name: "F", parent: nil))
+        library.access = VaultAccess(role: .viewer, scope: .none, canEdit: false, canCreateCredentials: false)
+        library.selection = .folder(folder)
+        library.trashSelection()
+        XCTAssertEqual(library.children(of: nil).map(\.name), ["F"])
+    }
+
+    func testEveryViewerMutationIsRefusedBeforeItReachesTheCore() async throws {
+        let vault = try await localVault()
+        let library = try XCTUnwrap(vault.library)
+        let folder = try XCTUnwrap(library.newFolder(name: "F", parent: nil))
+        let host = try XCTUnwrap(library.newComputer(name: "H", address: "10.0.0.1", protocols: [.ssh], parent: nil))
+        let endpoint = try XCTUnwrap(library.row(host)?.endpoints.first).id
+        library.trash([host])
+        library.access = VaultAccess(role: .viewer, scope: .none, canEdit: false, canCreateCredentials: false)
+        let tree = library.children(of: nil).map(\.name)
+        let trashed = library.trash().map(\.name)
+        let refused = "Your role doesn't allow this."
+
+        func check(_ what: String, _ attempt: () -> Void, file: StaticString = #filePath, line: UInt = #line) {
+            library.message = nil
+            let before = library.revision
+            attempt()
+            XCTAssertEqual(library.message, refused, what, file: file, line: line)
+            XCTAssertEqual(library.revision, before, "\(what) changed nothing", file: file, line: line)
+        }
+        check("newFolder") { XCTAssertNil(library.newFolder(name: "X", parent: nil)) }
+        check("newComputer") {
+            XCTAssertNil(library.newComputer(name: "X", address: "a", protocols: [.ssh], parent: nil))
+        }
+        check("rename") { XCTAssertFalse(library.rename(folder, to: "Y")) }
+        check("move") { XCTAssertFalse(library.move([host], into: folder)) }
+        check("favorite") { library.setFavorite([folder], true) }
+        check("trash") { library.trash([folder]) }
+        check("restore") { library.restore([host]) }
+        check("emptyTrash") { library.emptyTrash() }
+        check("addEndpoint") { library.addEndpoint(host: host, protocol: .vnc) }
+        check("removeEndpoint") { library.removeEndpoint(host: host, endpoint: endpoint) }
+        check("makeDefault") { library.makeDefault(host: host, endpoint: endpoint) }
+        check("setField") { library.setField(.node(id: host), key: "address", input: .inherit) }
+        check("setCredential") { library.setCredential(.node(id: host), choice: .inherit) }
+        check("setProxmoxGuest") { XCTAssertFalse(library.setProxmoxGuest(host: host, endpoint: endpoint, guest: nil)) }
+        check("trustProxmoxCertificate") {
+            XCTAssertFalse(library.trustProxmoxCertificate(endpoint: endpoint, sha256: "00"))
+        }
+        XCTAssertEqual(library.children(of: nil).map(\.name), tree)
+        XCTAssertEqual(library.trash().map(\.name), trashed)
+    }
+
+    func testAMembersChangeReloadsRotationState() async throws {
+        let vault = try await localVault()
+        vault.membersChanged(info: info(rotationDue: true))
+        XCTAssertEqual(vault.sharedNotices, [.rotationPending])
+        vault.membersChanged(info: info(rotationDue: true, role: .editor))
+        XCTAssertTrue(vault.sharedNotices.isEmpty, "only Managers see Key rotation pending")
+        vault.membersChanged(info: info(rotationDue: false))
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    // MARK: Banners
+
+    func testARotationShowsProgressUntilTheMembersChange() async throws {
+        let vault = try await localVault()
+        vault.rotationProgress(done: 0, total: 0)
+        XCTAssertEqual(vault.sharedNotices.first?.title, "Updating keys for \(vault.name)…")
+        guard case .updatingKeys(_, let counting)? = vault.sharedNotices.first else { return XCTFail("no banner") }
+        XCTAssertNil(counting.fraction)
+        vault.rotationProgress(done: 3, total: 4)
+        guard case .updatingKeys(_, let progress)? = vault.sharedNotices.first else { return XCTFail("no banner") }
+        XCTAssertEqual(progress.fraction, 0.75)
+        vault.membersChanged(info: info(rotationDue: true))
+        XCTAssertEqual(vault.sharedNotices, [.rotationPending], "the rotation ended; it is still due")
+    }
+
+    private func changedMember() -> MemberInfo {
+        MemberInfo(userId: "u2", username: "bob", role: .viewer, scope: .none, trust: .keyChanged,
+                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: false)
+    }
+
+    func testAKeyChangedBannerStaysWhileAMemberStillShowsIt() async throws {
+        let vault = try await localVault()
+        vault.report(.keyChanged(username: "bob"))
+        let notice = try XCTUnwrap(vault.sharedNotices.first)
+        XCTAssertEqual(notice.title, "bob's key changed")
+        XCTAssertTrue(notice.isBlocking)
+        vault.membersChanged(info: nil)
+        XCTAssertFalse(vault.sharedNotices.isEmpty, "a failed list read doesn't clear it")
+        vault.membersChanged(info: MembersInfo(members: [changedMember()], myRole: .manager, rotationDue: false,
+                                               rotating: false))
+        XCTAssertFalse(vault.sharedNotices.isEmpty, "a successful list that still shows the change doesn't either")
+        vault.membersChanged(info: MembersInfo(members: [changedMember()], myRole: .manager, rotationDue: false,
+                                               rotating: false), afterVerifiedRefetch: true)
+        XCTAssertFalse(vault.sharedNotices.isEmpty, "not even after Rust's refetch, while the pin shows it")
+        vault.membersChanged(info: info())
+        XCTAssertTrue(vault.sharedNotices.isEmpty, "they were removed: nobody's key is changed")
+    }
+
+    func testAMismatchClearsOnlyAfterAVerifiedRefetch() async throws {
+        let vault = try await localVault()
+        vault.report(.keysMismatch)
+        vault.membersChanged(info: info())
+        XCTAssertEqual(vault.sharedNotices.count, 1, "list() proves nothing about the keys")
+        vault.membersChanged(info: nil, afterVerifiedRefetch: true)
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+        vault.report(.logMismatch)
+        vault.membersChanged(info: info())
+        XCTAssertEqual(vault.sharedNotices.count, 1)
+        vault.membersChanged(info: info(), afterVerifiedRefetch: true)
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    func testTheRotationBannerClearsWhenNothingIsRotatingOrTheListIsUnreadable() async throws {
+        let vault = try await localVault()
+        vault.rotationProgress(done: 1, total: 4)
+        vault.membersChanged(info: info(rotating: true))
+        XCTAssertEqual(vault.sharedNotices.count, 1, "still rotating")
+        vault.membersChanged(info: nil)
+        XCTAssertTrue(vault.sharedNotices.isEmpty, "an unreadable list must not leave it stuck")
+        vault.rotationProgress(done: 4, total: 4)
+        vault.membersChanged(info: info(rotating: false))
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    func testASlowEarlierMemberListCannotUndoALaterOne() async throws {
+        let store = try await TestVault.unlockedStore()
+        let vault = try XCTUnwrap(store.vaults.first)
+        let late = info(rotationDue: true)
+        let current = info(rotationDue: false)
+        let first = Task {
+            await store.refreshMembers(of: vault) {
+                try? await Task.sleep(for: .milliseconds(300))
+                return late
+            }
+        }
+        try await Task.sleep(for: .milliseconds(50))
+        await store.refreshMembers(of: vault) { current }
+        XCTAssertFalse(vault.rotationDue)
+        await first.value
+        XCTAssertFalse(vault.rotationDue, "the slow first answer was dropped")
+    }
+
+    func testAnEventsVerifiedRefetchSurvivesBeingOvertaken() async throws {
+        let store = try await TestVault.unlockedStore()
+        let vault = try XCTUnwrap(store.vaults.first)
+        vault.report(.keysMismatch)
+        let event = Task {
+            await store.refreshMembers(of: vault, afterEvent: true) {
+                try? await Task.sleep(for: .milliseconds(200))
+                return nil
+            }
+        }
+        try await Task.sleep(for: .milliseconds(30))
+        let fresh = info()
+        await store.refreshMembers(of: vault) { fresh }
+        await event.value
+        XCTAssertTrue(vault.sharedNotices.isEmpty, "the newest answer carries the event's verification")
+    }
+
+    func testTheThreeTrustProblemsHaveTheirOwnWords() {
+        let keys = SharedVaultNotice.trust(.keysMismatch, vault: "Work")
+        XCTAssertEqual(keys.title, "This vault's keys don't match its signed member list")
+        let log = SharedVaultNotice.trust(.logMismatch, vault: "Work")
+        XCTAssertTrue(try XCTUnwrap(log.detail).contains(
+            "This server's member list for Work doesn't match what this device saw before"))
+        XCTAssertEqual(Set([keys.identifier, log.identifier,
+                            SharedVaultNotice.trust(.keyChanged(username: "a"), vault: "Work").identifier]).count, 3)
+    }
+
+    func testARefusedEditShowsTheNoticeUntilDismissed() async throws {
+        let vault = try await localVault()
+        vault.recordForbidden()
+        XCTAssertEqual(vault.sharedNotices.map(\.title), ["You no longer have permission to edit this"])
+        XCTAssertFalse(vault.sharedNotices[0].isBlocking)
+        vault.permissionNotice = false
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    func testAnOpenErrorBecomesTheBlockingNotice() async throws {
+        let vault = try await localVault()
+        vault.noteOpenError(HaloError.Failed(kind: .keysMismatch, message: "x", retryable: false))
+        XCTAssertEqual(vault.sharedNotices, [.trust(.keysMismatch, vault: vault.name)])
+        vault.noteOpenError(HaloError.Failed(kind: .serverUnreachable, message: "x", retryable: true))
+        XCTAssertEqual(vault.sharedNotices.count, 1)
+    }
+
+    // MARK: Error wording
+
+    func testSharedVaultErrorsMapToTrustProblemsAndWording() {
+        func err(_ kind: ErrorKind, _ text: String = "m") -> HaloError {
+            .Failed(kind: kind, message: text, retryable: false)
+        }
+        XCTAssertEqual(err(.keyChanged, "bob's key changed. Remove them.").trustProblem, .keyChanged(username: "bob"))
+        XCTAssertEqual(err(.memberLogMismatch).trustProblem, .logMismatch)
+        XCTAssertEqual(err(.keysMismatch).trustProblem, .keysMismatch)
+        XCTAssertNil(err(.notAllowed).trustProblem)
+        XCTAssertEqual(presentableMessage(err(.keyChanged, "bob's key changed. Remove them.")),
+                       "bob's key changed. Remove them.")
+        XCTAssertEqual(presentableMessage(err(.keysMismatch)), "This vault's keys don't match its signed member list.")
+        XCTAssertTrue(presentableMessage(err(.lastManager)).contains("at least one Manager"))
+        XCTAssertEqual(presentableMessage(err(.notAllowed)), "Your role doesn't allow this.")
+        XCTAssertEqual(presentableMessage(err(.invalid, "plain")), "plain")
+        for kind in [ErrorKind.keyChanged, .memberLogMismatch, .keysMismatch, .lastManager, .notAllowed] {
+            XCTAssertNotNil(err(kind).title)
+        }
+        XCTAssertNil(err(.invalid).title)
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/AppStore.swift app/Halo/Core/HaloError+Presentation.swift app/Halo/Core/ServerStore.swift app/Halo/Core/VaultStore.swift app/Halo/Credentials/CredentialEditor.swift app/Halo/Credentials/CredentialsView.swift app/Halo/Inspector/InspectorView.swift app/Halo/Library/LibraryStore.swift app/Halo/Main/MainToolbar.swift app/Halo/Server/ServerBanners.swift app/Halo/Sidebar/NodeRows.swift app/Halo/Sidebar/TrashView.swift app/Halo/Sidebar/VaultSection.swift app/HaloTests/SharedVaultStateTests.swift
git commit -m "$(cat <<'MSG'
feat(app): follow shared-vault events, show the member's access and banners

ServerBridge implements the four new ServerAccountListener methods
(membersChanged, rotationProgress, vaultTrustProblem, recordForbidden) and
ServerStore/AppStore route them to the vault on the main actor. The new bridge
closures default to no-ops so existing call sites compile unchanged.

VaultStore exposes access (VaultAccess?, refreshed on unlock and on
membersChanged), canEdit, rotation progress, rotationDue (Managers only),
trustProblem, permissionNotice and sharedNotices. Open errors keyChanged,
memberLogMismatch and keysMismatch become the blocking trust notice.
Viewers get a "View only" badge and disabled editing (new, rename, move, trash,
favorites, drag and drop, inspector, connections, credential delete/save);
members without credential scope All get no Add menu in Credentials.
HaloError gains trustProblem/title and presentableMessage uses the spec's
section 8 wording for keysMismatch, memberLogMismatch, lastManager, notAllowed.
ServerBanners shows the five shared-vault banners.

Deviation: keyChanged keeps Rust's own message, which already names the person
and says to remove and re-add them.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 2: feat(app): add the Members sheet for shared server vaults

**Files:**
- Modify `app/Halo/Core/ServerStore.swift`
- Create `app/Halo/Server/MembersModel.swift`
- Create `app/Halo/Server/MembersSheet.swift`
- Modify `app/Halo/Sidebar/VaultSection.swift`
- Create `app/HaloTests/MembersModelTests.swift`

**Interfaces:**
- Consumes: Task 1; `VaultMembers` (`list`, `searchUsers`, `add`, `change`, `remove`, `leave`, `myFingerprint`, `markVerified`, `credentials`), `HaloCore.savedSignIns()`, `.deleteSavedSignIn(hostId:)`.
- Produces: `ServerStore.vaultMembers(entryId:) async throws -> VaultMembers`; `VaultMembersProtocol`; `MembersModel` (`reload`, `add`, `change`, `remove`, `leave`, `markVerified`, `credentials`, `search`, `myFingerprint`); `UserSearchModel(debounce:search:)` (300 ms); `MemberPresentation` (`scopeSummary`, `roleTitle`, `badge`, `Badge`), `MemberActions.of(_:myRole:)`, `MemberDraft`; views `MembersSheet(vault:server:)`, `AddMemberSheet`, `EditMemberSheet`, `VerifyFingerprintSheet` (digits and Mark as Verified); identifiers `vaultMembers`, `addMember`, `memberSearch`, `memberResult-<u>`, `memberRole`, `memberScope`, `memberCredential-<name>`, `memberAddConfirm`, `member-<u>`, `memberActions-<u>`, `memberRemove-<u>`, `memberRemoveConfirm`, `leaveVault`, `leaveVaultConfirm`, `savedSignIns`.

**Tests:** `MembersModelTests` with `FakeMembers`: the search debounce; scope summaries; which actions each role sees (no Remove on your own row); badge choice; a Manager is forced to scope All; errors shown through `presentableMessage`. HaloTests 313.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/ServerStore.swift b/app/Halo/Core/ServerStore.swift
index b3512130dcae5fcc1979a10c4f1f918c1be39e75..a6817ee4d76d89af691ae239aaf9db322b998d33 100644
--- a/app/Halo/Core/ServerStore.swift
+++ b/app/Halo/Core/ServerStore.swift
@@ -159,6 +159,12 @@ final class ServerStore: Identifiable {
         onVaultStatusChange?(entryId)
     }
 
+    /// The vault's members object for the Members sheet (needs the key pair unlocked).
+    func vaultMembers(entryId: String) async throws -> VaultMembers {
+        let account = account
+        return try await Task.detached { try account.vaultMembers(entryId: entryId) }.value
+    }
+
     /// The vault's member list (blocks on the network: runs detached). Nil when it can't be
     /// read (offline, locked, not a manager's concern): callers keep what they had.
     func membersInfo(entryId: String) async -> MembersInfo? {
diff --git a/app/Halo/Server/MembersModel.swift b/app/Halo/Server/MembersModel.swift
new file mode 100644
index 0000000000000000000000000000000000000000..d1b21e9620fcdaf822bfcb127b215968d2abd1c9
--- /dev/null
+++ b/app/Halo/Server/MembersModel.swift
@@ -0,0 +1,265 @@
+import Foundation
+import Observation
+
+/// What the Members sheet shows and allows (server spec §7), apart from the views.
+enum MemberPresentation {
+    /// "All credentials", "3 credentials" ("1 credential"), "No credentials".
+    static func scopeSummary(_ scope: CredentialScope) -> String {
+        switch scope {
+        case .all: "All credentials"
+        case .none: "No credentials"
+        case .selected(let ids):
+            switch ids.count {
+            case 0: "No credentials"
+            case 1: "1 credential"
+            default: "\(ids.count) credentials"
+            }
+        }
+    }
+
+    static func roleTitle(_ role: MemberRole) -> String {
+        switch role {
+        case .viewer: "Viewer"
+        case .editor: "Editor"
+        case .manager: "Manager"
+        }
+    }
+
+    enum Badge: Equatable {
+        case verified
+        case new
+        case keyChanged
+        case removalPending
+
+        var title: String {
+            switch self {
+            case .verified: "Verified"
+            case .new: "New"
+            case .keyChanged: "Key changed"
+            case .removalPending: "Removal pending"
+            }
+        }
+
+        /// Only a changed key is shown in red.
+        var isWarning: Bool { self == .keyChanged }
+    }
+
+    /// A departed member shows "Removal pending"; otherwise the key's trust.
+    static func badge(for member: MemberInfo) -> Badge {
+        if member.departed { return .removalPending }
+        return badge(for: member.trust)
+    }
+
+    static func badge(for trust: KeyTrust) -> Badge {
+        switch trust {
+        case .verified: .verified
+        case .new: .new
+        case .keyChanged: .keyChanged
+        }
+    }
+
+    /// "ada (you)" for the current user.
+    static func displayName(_ member: MemberInfo) -> String {
+        member.isMe ? "\(member.username) (you)" : member.username
+    }
+}
+
+/// What one row of the member list offers, for the current user's role.
+struct MemberActions: Equatable {
+    var canVerify: Bool
+    var canEdit: Bool
+    var canRemove: Bool
+
+    static func of(_ member: MemberInfo, myRole: MemberRole) -> MemberActions {
+        let manager = myRole == .manager
+        return MemberActions(
+            // Comparing fingerprints is for everyone else, whatever the role.
+            canVerify: !member.isMe,
+            canEdit: manager && !member.departed,
+            canRemove: manager && !member.isMe)
+    }
+}
+
+/// Role and scope as picked in the Add Member and edit sheets.
+struct MemberDraft: Equatable {
+    enum ScopeKind: String, CaseIterable, Identifiable {
+        case all, selected, none
+        var id: String { rawValue }
+        var title: String {
+            switch self {
+            case .all: "All credentials"
+            case .selected: "Selected credentials"
+            case .none: "No credentials"
+            }
+        }
+    }
+
+    var role: MemberRole = .viewer
+    var scopeKind: ScopeKind = .none
+    var selected: Set<String> = []
+
+    init(role: MemberRole = .viewer, scope: CredentialScope = .none) {
+        self.role = role
+        switch scope {
+        case .all: scopeKind = .all
+        case .none: scopeKind = .none
+        case .selected(let ids):
+            scopeKind = .selected
+            selected = Set(ids)
+        }
+        if role == .manager { scopeKind = .all }
+    }
+
+    /// A Manager always has scope All.
+    var scopePickerShown: Bool { role != .manager }
+
+    var scope: CredentialScope {
+        if role == .manager { return .all }
+        switch scopeKind {
+        case .all: return .all
+        case .none: return .none
+        case .selected: return .selected(credentialIds: selected.sorted())
+        }
+    }
+
+    /// Selected with nothing ticked would be "none": ask for a pick instead.
+    var isComplete: Bool { role == .manager || scopeKind != .selected || !selected.isEmpty }
+}
+
+/// The Members sheet's state. Every `VaultMembers` call blocks on the network (it verifies the
+/// member log first), so each runs in a detached task.
+@MainActor
+@Observable
+final class MembersModel {
+    private(set) var info: MembersInfo?
+    private(set) var loaded = false
+    /// A call is in flight.
+    private(set) var working = false
+    var error: String?
+    /// Called with the error of a failed call, so a trust problem reaches the vault's banner.
+    @ObservationIgnored var onError: (@MainActor (Error) -> Void)?
+    @ObservationIgnored let members: any VaultMembersProtocol
+
+    init(members: any VaultMembersProtocol) { self.members = members }
+
+    var myRole: MemberRole? { info?.myRole }
+    var isManager: Bool { myRole == .manager }
+    var list: [MemberInfo] { info?.members ?? [] }
+
+    func actions(for member: MemberInfo) -> MemberActions {
+        MemberActions.of(member, myRole: myRole ?? .viewer)
+    }
+
+    /// Your own fingerprint (local and cheap).
+    func myFingerprint() -> FingerprintInfo { members.myFingerprint() }
+
+    func reload() async {
+        if let fresh = await run({ try $0.list() }) { info = fresh }
+        loaded = true
+    }
+
+    @discardableResult
+    func add(userId: String, draft: MemberDraft) async -> Bool {
+        let (role, scope) = (draft.role, draft.scope)
+        return await mutate { try $0.add(userId: userId, role: role, scope: scope) }
+    }
+
+    @discardableResult
+    func change(userId: String, draft: MemberDraft) async -> Bool {
+        let (role, scope) = (draft.role, draft.scope)
+        return await mutate { try $0.change(userId: userId, role: role, scope: scope) }
+    }
+
+    @discardableResult
+    func remove(userId: String) async -> Bool { await mutate { try $0.remove(userId: userId) } }
+
+    /// Signs your own removal. The server then reports the vault gone for this device.
+    func leave() async -> Bool { await run({ try $0.leave() }) != nil }
+
+    @discardableResult
+    func markVerified(userId: String) async -> Bool { await mutate { try $0.markVerified(userId: userId) } }
+
+    func credentials() async -> [CredentialChoice] { await run({ try $0.credentials() }) ?? [] }
+
+    func search(_ query: String) async throws -> [UserCandidate] {
+        let members = members
+        return try await Task.detached { try members.searchUsers(query: query) }.value
+    }
+
+    /// Runs a change and reloads the list after it; false (with `error` set) when it failed.
+    private func mutate(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> Void) async -> Bool {
+        guard await run(body) != nil else { return false }
+        await reload()
+        return true
+    }
+
+    private func run<T: Sendable>(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> T) async -> T? {
+        let members = members
+        working = true
+        defer { working = false }
+        do {
+            let value = try await Task.detached { try body(members) }.value
+            error = nil
+            return value
+        } catch {
+            self.error = presentableMessage(error)
+            onError?(error)
+            return nil
+        }
+    }
+}
+
+/// The Add Member search: live results, debounced, the latest query wins.
+@MainActor
+@Observable
+final class UserSearchModel {
+    private(set) var results: [UserCandidate] = []
+    private(set) var searching = false
+    var error: String?
+    @ObservationIgnored let debounce: Duration
+    @ObservationIgnored private let search: (String) async throws -> [UserCandidate]
+    @ObservationIgnored private var task: Task<Void, Never>?
+    /// Calls to the server so far (a test hook).
+    @ObservationIgnored private(set) var searchCount = 0
+
+    init(debounce: Duration = .milliseconds(300), search: @escaping (String) async throws -> [UserCandidate]) {
+        self.debounce = debounce
+        self.search = search
+    }
+
+    /// The text changed: waits for the debounce, then searches. A newer change cancels this one.
+    func queryChanged(_ query: String) {
+        task?.cancel()
+        let trimmed = query.trimmingCharacters(in: .whitespaces)
+        guard !trimmed.isEmpty else {
+            results = []
+            searching = false
+            error = nil
+            return
+        }
+        searching = true
+        task = Task { [debounce] in
+            try? await Task.sleep(for: debounce)
+            guard !Task.isCancelled else { return }
+            await run(trimmed)
+        }
+    }
+
+    /// Resolves once the pending search (if any) finished.
+    func settled() async { await task?.value }
+
+    private func run(_ query: String) async {
+        searchCount += 1
+        do {
+            let found = try await search(query)
+            guard !Task.isCancelled else { return }
+            results = found
+            error = nil
+        } catch {
+            guard !Task.isCancelled else { return }
+            results = []
+            self.error = presentableMessage(error)
+        }
+        searching = false
+    }
+}
diff --git a/app/Halo/Server/MembersSheet.swift b/app/Halo/Server/MembersSheet.swift
new file mode 100644
index 0000000000000000000000000000000000000000..d4891e1b9314cae8ebf332a5cbe0a64cb9bf7efa
--- /dev/null
+++ b/app/Halo/Server/MembersSheet.swift
@@ -0,0 +1,443 @@
+import SwiftUI
+
+/// Members… from a server vault's header menu (server spec §7), for every role: who has the
+/// vault and how; Managers add, change and remove; everyone can leave and keep or delete the
+/// sign-ins saved for them.
+struct MembersSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let vault: VaultStore
+    let server: ServerStore
+    @State private var model: MembersModel?
+    @State private var loadError: String?
+
+    var body: some View {
+        NavigationStack {
+            Group {
+                if let model {
+                    MembersContent(vault: vault, model: model, dismissSheet: { dismiss() })
+                } else if let loadError {
+                    ContentUnavailableView("Members unavailable", systemImage: "person.2.slash",
+                                           description: Text(loadError))
+                } else {
+                    ProgressView("Checking the member list…")
+                }
+            }
+            .navigationTitle("Members")
+            .toolbar {
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Done") { dismiss() }.accessibilityIdentifier("membersDone")
+                }
+            }
+        }
+        #if os(macOS)
+        .frame(minWidth: 520, minHeight: 520)
+        #endif
+        .task {
+            guard model == nil else { return }
+            do {
+                let members = try await server.vaultMembers(entryId: vault.id)
+                let created = MembersModel(members: members)
+                created.onError = { error in vault.noteOpenError(error) }
+                model = created
+                await created.reload()
+            } catch {
+                vault.noteOpenError(error)
+                loadError = presentableMessage(error)
+            }
+        }
+    }
+}
+
+private struct MembersContent: View {
+    let vault: VaultStore
+    let model: MembersModel
+    let dismissSheet: () -> Void
+    @State private var adding = false
+    @State private var editing: MemberInfo?
+    @State private var verifying: MemberInfo?
+    @State private var removing: MemberInfo?
+    @State private var leaving = false
+    @State private var savedSignIns: [SavedSignIn] = []
+
+    var body: some View {
+        List {
+            if let error = model.error {
+                Label(error, systemImage: "exclamationmark.triangle")
+                    .foregroundStyle(.red)
+                    .accessibilityIdentifier("membersError")
+            }
+            Section("Members") {
+                if !model.loaded {
+                    ProgressView()
+                }
+                ForEach(model.list, id: \.userId) { member in
+                    MemberRow(member: member, actions: model.actions(for: member),
+                              edit: { editing = member }, verify: { verifying = member },
+                              remove: { removing = member })
+                }
+                if model.isManager {
+                    Button("Add Member…", systemImage: "person.badge.plus") { adding = true }
+                        .accessibilityIdentifier("addMember")
+                }
+            }
+            .accessibilityIdentifier("membersList")
+            Section("My saved sign-ins") {
+                if savedSignIns.isEmpty {
+                    Text("None. A sign-in saved for one computer appears here.")
+                        .font(.caption)
+                        .foregroundStyle(.secondary)
+                }
+                ForEach(savedSignIns, id: \.hostId) { saved in
+                    HStack {
+                        VStack(alignment: .leading) {
+                            Text(saved.hostName)
+                            Text(saved.username).font(.caption).foregroundStyle(.secondary)
+                        }
+                        Spacer()
+                        Button("Delete", role: .destructive) { deleteSaved(saved) }
+                            .buttonStyle(.borderless)
+                            .accessibilityIdentifier("deleteSavedSignIn-\(saved.hostName)")
+                    }
+                }
+            }
+            .accessibilityIdentifier("savedSignIns")
+            Section {
+                Button("Leave Vault…", role: .destructive) { leaving = true }
+                    .accessibilityIdentifier("leaveVault")
+            }
+        }
+        .disabled(model.working && !model.loaded)
+        .onAppear(perform: loadSavedSignIns)
+        .sheet(isPresented: $adding) { AddMemberSheet(model: model) }
+        .sheet(item: $editing) { EditMemberSheet(model: model, member: $0) }
+        .sheet(item: $verifying) { VerifyFingerprintSheet(model: model, member: $0) }
+        .confirmationDialog(
+            "Remove \(removing?.username ?? "")?", isPresented: Binding(
+                get: { removing != nil }, set: { if !$0 { removing = nil } }),
+            presenting: removing
+        ) { member in
+            Button("Remove \(member.username)", role: .destructive) {
+                Task { await model.remove(userId: member.userId) }
+            }
+            .accessibilityIdentifier("memberRemoveConfirm")
+        } message: { member in
+            Text("\(member.username) loses access at once. Halo then rotates the vault's keys, so what they saw stays closed to them from now on.")
+        }
+        .confirmationDialog("Leave \(vault.name)?", isPresented: $leaving) {
+            Button("Leave Vault", role: .destructive) {
+                Task {
+                    guard await model.leave() else { return }
+                    // The server reports it gone too; this shows "Access removed" at once.
+                    vault.gone = true
+                    dismissSheet()
+                }
+            }
+            .accessibilityIdentifier("leaveVaultConfirm")
+        } message: {
+            Text("You lose access to \(vault.name). A Manager can add you again. The copy on this device stays until you export or remove it.")
+        }
+    }
+
+    private func loadSavedSignIns() {
+        savedSignIns = (try? vault.core?.savedSignIns()) ?? []
+    }
+
+    private func deleteSaved(_ saved: SavedSignIn) {
+        do {
+            try vault.core?.deleteSavedSignIn(hostId: saved.hostId)
+            model.error = nil
+        } catch {
+            model.error = presentableMessage(error)
+        }
+        loadSavedSignIns()
+    }
+}
+
+extension MemberInfo: Identifiable {
+    public var id: String { userId }
+}
+
+private struct MemberRow: View {
+    let member: MemberInfo
+    let actions: MemberActions
+    let edit: () -> Void
+    let verify: () -> Void
+    let remove: () -> Void
+
+    var body: some View {
+        let badge = MemberPresentation.badge(for: member)
+        HStack {
+            VStack(alignment: .leading, spacing: 2) {
+                Text(MemberPresentation.displayName(member))
+                Text("\(MemberPresentation.roleTitle(member.role)) · \(MemberPresentation.scopeSummary(member.scope))")
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+            }
+            Spacer()
+            Text(badge.title)
+                .font(.caption2)
+                .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
+                .accessibilityIdentifier("memberBadge-\(member.username)")
+            if actions.canVerify || actions.canEdit || actions.canRemove {
+                Menu {
+                    if actions.canVerify {
+                        Button("Verify…", systemImage: "checkmark.shield", action: verify)
+                            .accessibilityIdentifier("verifyMember-\(member.username)")
+                    }
+                    if actions.canEdit {
+                        Button("Change Role or Access…", systemImage: "slider.horizontal.3", action: edit)
+                            .accessibilityIdentifier("editMember-\(member.username)")
+                    }
+                    if actions.canRemove {
+                        Button("Remove…", systemImage: "person.badge.minus", role: .destructive, action: remove)
+                            .accessibilityIdentifier("memberRemove-\(member.username)")
+                    }
+                } label: {
+                    Image(systemName: "ellipsis.circle")
+                }
+                .menuStyle(.borderlessButton)
+                .fixedSize()
+                .accessibilityLabel("Actions for \(member.username)")
+                .accessibilityIdentifier("memberActions-\(member.username)")
+            }
+        }
+        .accessibilityElement(children: .contain)
+        .accessibilityIdentifier("member-\(member.username)")
+    }
+}
+
+/// Role and scope pickers, with the credential checklist for Selected.
+private struct RoleScopeFields: View {
+    @Binding var draft: MemberDraft
+    let credentials: [CredentialChoice]
+
+    var body: some View {
+        Picker("Role", selection: $draft.role) {
+            ForEach([MemberRole.viewer, .editor, .manager], id: \.self) { Text(MemberPresentation.roleTitle($0)).tag($0) }
+        }
+        .accessibilityIdentifier("memberRole")
+        if draft.scopePickerShown {
+            Picker("Credentials", selection: $draft.scopeKind) {
+                ForEach(MemberDraft.ScopeKind.allCases) { Text($0.title).tag($0) }
+            }
+            .accessibilityIdentifier("memberScope")
+            if draft.scopeKind == .selected {
+                if credentials.isEmpty {
+                    Text("This vault has no credentials yet.").font(.caption).foregroundStyle(.secondary)
+                }
+                ForEach(credentials, id: \.id) { choice in
+                    Toggle(choice.name, isOn: Binding(
+                        get: { draft.selected.contains(choice.id) },
+                        set: { if $0 { draft.selected.insert(choice.id) } else { draft.selected.remove(choice.id) } }))
+                    .accessibilityIdentifier("memberCredential-\(choice.name)")
+                }
+            }
+        } else {
+            Text("A Manager always has access to all credentials.").font(.caption).foregroundStyle(.secondary)
+        }
+    }
+}
+
+/// Add Member…: search, check their fingerprint, pick a role and scope.
+struct AddMemberSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let model: MembersModel
+    @State private var query = ""
+    @State private var search: UserSearchModel?
+    @State private var picked: UserCandidate?
+    @State private var draft = MemberDraft()
+    @State private var credentials: [CredentialChoice] = []
+    @State private var verifying: UserCandidate?
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                if let error = model.error {
+                    Text(error).foregroundStyle(.red).accessibilityIdentifier("addMemberError")
+                }
+                Section("Find a person") {
+                    TextField("Search by username", text: $query)
+                        .autocorrectionDisabled()
+                        #if os(iOS)
+                        .textInputAutocapitalization(.never)
+                        #endif
+                        .accessibilityIdentifier("memberSearch")
+                        .onChange(of: query) { search?.queryChanged(query) }
+                    if let search {
+                        if search.searching { ProgressView() }
+                        if let error = search.error { Text(error).foregroundStyle(.red) }
+                        ForEach(search.results, id: \.userId) { candidate in
+                            Button { picked = candidate } label: {
+                                HStack {
+                                    Text(candidate.username)
+                                    Spacer()
+                                    let badge = MemberPresentation.badge(for: candidate.trust)
+                                    Text(badge.title).font(.caption2)
+                                        .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
+                                    if picked?.userId == candidate.userId { Image(systemName: "checkmark") }
+                                }
+                            }
+                            .buttonStyle(.plain)
+                            .accessibilityIdentifier("memberResult-\(candidate.username)")
+                        }
+                    }
+                }
+                if let picked {
+                    Section(picked.username) {
+                        let badge = MemberPresentation.badge(for: picked.trust)
+                        LabeledContent("Fingerprint", value: badge.title)
+                        if picked.trust == .keyChanged {
+                            Text("\(picked.username)'s key changed. Halo won't add them.")
+                                .font(.caption).foregroundStyle(.red)
+                        } else if picked.trust == .new {
+                            Text("Compare fingerprints with them before they read credentials.")
+                                .font(.caption).foregroundStyle(.secondary)
+                        }
+                        Button("Verify…", systemImage: "checkmark.shield") { verifying = picked }
+                            .accessibilityIdentifier("verifyCandidate")
+                    }
+                    Section("Access") {
+                        RoleScopeFields(draft: $draft, credentials: credentials)
+                    }
+                }
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Add Member")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Add") {
+                        guard let picked else { return }
+                        Task { if await model.add(userId: picked.userId, draft: draft) { dismiss() } }
+                    }
+                    .disabled(picked == nil || picked?.trust == .keyChanged || !draft.isComplete || model.working)
+                    .accessibilityIdentifier("memberAddConfirm")
+                }
+            }
+            .sheet(item: $verifying) { VerifyFingerprintSheet(model: model, candidate: $0) }
+        }
+        #if os(macOS)
+        .frame(minWidth: 480, minHeight: 520)
+        #endif
+        .task {
+            model.error = nil
+            search = UserSearchModel { [model] in try await model.search($0) }
+            credentials = await model.credentials()
+        }
+    }
+}
+
+extension UserCandidate: Identifiable {
+    public var id: String { userId }
+}
+
+/// Change a member's role or scope (narrowing rotates the vault's keys).
+struct EditMemberSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let model: MembersModel
+    let member: MemberInfo
+    @State private var draft: MemberDraft
+    @State private var credentials: [CredentialChoice] = []
+
+    init(model: MembersModel, member: MemberInfo) {
+        self.model = model
+        self.member = member
+        _draft = State(initialValue: MemberDraft(role: member.role, scope: member.scope))
+    }
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                if let error = model.error {
+                    Text(error).foregroundStyle(.red).accessibilityIdentifier("editMemberError")
+                }
+                Section(member.username) {
+                    RoleScopeFields(draft: $draft, credentials: credentials)
+                }
+                Text("Taking away a role or credentials rotates the vault's keys.")
+                    .font(.caption).foregroundStyle(.secondary)
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Change \(member.username)")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Save") {
+                        Task { if await model.change(userId: member.userId, draft: draft) { dismiss() } }
+                    }
+                    .disabled(!draft.isComplete || model.working)
+                    .accessibilityIdentifier("memberChangeConfirm")
+                }
+            }
+        }
+        #if os(macOS)
+        .frame(minWidth: 460, minHeight: 420)
+        #endif
+        .task {
+            model.error = nil
+            credentials = await model.credentials()
+        }
+    }
+}
+
+/// Verify…: both fingerprints, then Mark as Verified. Task 3 adds the QR codes and scanning.
+struct VerifyFingerprintSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let model: MembersModel
+    let userId: String
+    let username: String
+    let fingerprint: FingerprintInfo
+
+    init(model: MembersModel, member: MemberInfo) {
+        self.model = model
+        userId = member.userId
+        username = member.username
+        fingerprint = member.fingerprint
+    }
+
+    init(model: MembersModel, candidate: UserCandidate) {
+        self.model = model
+        userId = candidate.userId
+        username = candidate.username
+        fingerprint = candidate.fingerprint
+    }
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                if let error = model.error {
+                    Text(error).foregroundStyle(.red).accessibilityIdentifier("verifyError")
+                }
+                Section("Your fingerprint") {
+                    Text(model.myFingerprint().digits)
+                        .font(.system(.body, design: .monospaced))
+                        .textSelection(.enabled)
+                        .accessibilityIdentifier("myFingerprint")
+                }
+                Section("\(username)'s fingerprint") {
+                    Text(fingerprint.digits)
+                        .font(.system(.body, design: .monospaced))
+                        .textSelection(.enabled)
+                        .accessibilityIdentifier("theirFingerprint")
+                }
+                Text("Read these out to each other, in person or on a call you trust. Mark them verified only when both match.")
+                    .font(.caption).foregroundStyle(.secondary)
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Verify \(username)")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Mark as Verified") {
+                        Task { if await model.markVerified(userId: userId) { dismiss() } }
+                    }
+                    .disabled(model.working)
+                    .accessibilityIdentifier("markVerified")
+                }
+            }
+        }
+        #if os(macOS)
+        .frame(minWidth: 420, minHeight: 380)
+        #endif
+    }
+}
diff --git a/app/Halo/Sidebar/VaultSection.swift b/app/Halo/Sidebar/VaultSection.swift
index 2b368f091cb14428cefee4950c1250d4c85bd30f..b482c7eca29c5a7b77c1daaf7967d249cd88c7aa 100644
--- a/app/Halo/Sidebar/VaultSection.swift
+++ b/app/Halo/Sidebar/VaultSection.swift
@@ -91,6 +91,7 @@ struct VaultHeader: View {
     @State private var removing = false
     @State private var account: ServerStore?
     @State private var moving = false
+    @State private var showingMembers = false
     @State private var deletingICloudCopy = false
 
     var body: some View {
@@ -152,6 +153,10 @@ struct VaultHeader: View {
                 Button("Move to Server…", systemImage: "server.rack") { moving = true }
                     .accessibilityIdentifier("moveToServer")
             }
+            if store.server(of: vault) != nil, vault.phase == .unlocked {
+                Button("Members…", systemImage: "person.2") { showingMembers = true }
+                    .accessibilityIdentifier("vaultMembers")
+            }
             if let server = store.server(of: vault) {
                 Button("Server Account…", systemImage: "person.crop.circle") { account = server }
                     .accessibilityIdentifier("serverAccount")
@@ -172,6 +177,9 @@ struct VaultHeader: View {
         }
         .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
         .sheet(item: $account) { ServerAccountSheet(server: $0) }
+        .sheet(isPresented: $showingMembers) {
+            if let server = store.server(of: vault) { MembersSheet(vault: vault, server: server) }
+        }
         .sheet(isPresented: $moving) { MoveToServerSheet(vault: vault) }
         .sheet(isPresented: $deletingICloudCopy) { DeleteICloudCopySheet(vault: vault) }
     }
diff --git a/app/HaloTests/MembersModelTests.swift b/app/HaloTests/MembersModelTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..2502a1d103c64f4f1a0a864b38a0822e94b81341
--- /dev/null
+++ b/app/HaloTests/MembersModelTests.swift
@@ -0,0 +1,148 @@
+import XCTest
+@testable import Halo
+
+/// Fake `VaultMembers`: records calls and answers from fixtures.
+final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
+    private let lock = NSLock()
+    private var _calls: [String] = []
+    private var _queries: [String] = []
+    var info = MembersInfo(members: [], myRole: .manager, rotationDue: false, rotating: false)
+    var failing: HaloError?
+    var candidates: [UserCandidate] = []
+
+    var calls: [String] { lock.withLock { _calls } }
+    var queries: [String] { lock.withLock { _queries } }
+
+    private func record(_ call: String) throws {
+        lock.withLock { _calls.append(call) }
+        if let failing { throw failing }
+    }
+
+    func add(userId: String, role: MemberRole, scope: CredentialScope) throws { try record("add \(userId) \(role) \(scope)") }
+    func change(userId: String, role: MemberRole, scope: CredentialScope) throws { try record("change \(userId) \(role) \(scope)") }
+    func credentialSharing(credentialId: String) throws -> [String] { [] }
+    func credentials() throws -> [CredentialChoice] { [CredentialChoice(id: "c1", name: "Root")] }
+    func leave() throws { try record("leave") }
+    func list() throws -> MembersInfo { try record("list"); return info }
+    func markVerified(userId: String) throws { try record("verify \(userId)") }
+    func myFingerprint() -> FingerprintInfo { FingerprintInfo(digits: "11111", qrPayload: "halo-fp:me:00") }
+    func remove(userId: String) throws { try record("remove \(userId)") }
+    func searchUsers(query: String) throws -> [UserCandidate] {
+        lock.withLock { _queries.append(query) }
+        return candidates.filter { $0.username.hasPrefix(query) }
+    }
+    func setCredentialSharing(credentialId: String, userIds: [String]) throws {}
+    func verifyQr(payload: String) throws -> Bool { false }
+}
+
+@MainActor
+final class MembersModelTests: XCTestCase {
+    private let fp = FingerprintInfo(digits: "12345", qrPayload: "halo-fp:u:00")
+
+    private func member(_ name: String, role: MemberRole = .viewer, scope: CredentialScope = .none,
+                        trust: KeyTrust = .new, me: Bool = false, departed: Bool = false) -> MemberInfo {
+        MemberInfo(userId: "id-\(name)", username: name, role: role, scope: scope, trust: trust,
+                   fingerprint: fp, isMe: me, departed: departed)
+    }
+
+    func testScopeSummaryText() {
+        XCTAssertEqual(MemberPresentation.scopeSummary(.all), "All credentials")
+        XCTAssertEqual(MemberPresentation.scopeSummary(.none), "No credentials")
+        XCTAssertEqual(MemberPresentation.scopeSummary(.selected(credentialIds: ["a", "b", "c"])), "3 credentials")
+        XCTAssertEqual(MemberPresentation.scopeSummary(.selected(credentialIds: ["a"])), "1 credential")
+        XCTAssertEqual(MemberPresentation.scopeSummary(.selected(credentialIds: [])), "No credentials")
+    }
+
+    func testBadgeChoice() {
+        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .verified)), .verified)
+        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .new)), .new)
+        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .keyChanged)), .keyChanged)
+        XCTAssertTrue(MemberPresentation.Badge.keyChanged.isWarning)
+        XCTAssertFalse(MemberPresentation.Badge.verified.isWarning)
+        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .verified, departed: true)), .removalPending,
+                       "a departed member shows Removal pending whatever their key")
+        XCTAssertEqual(MemberPresentation.displayName(member("ada", me: true)), "ada (you)")
+        XCTAssertEqual(MemberPresentation.displayName(member("bea")), "bea")
+    }
+
+    func testWhichActionsEachRoleSees() {
+        let other = member("bea")
+        let me = member("ada", role: .manager, me: true)
+        XCTAssertEqual(MemberActions.of(other, myRole: .manager),
+                       MemberActions(canVerify: true, canEdit: true, canRemove: true))
+        XCTAssertEqual(MemberActions.of(me, myRole: .manager),
+                       MemberActions(canVerify: false, canEdit: true, canRemove: false))
+        XCTAssertEqual(MemberActions.of(other, myRole: .editor),
+                       MemberActions(canVerify: true, canEdit: false, canRemove: false))
+        XCTAssertEqual(MemberActions.of(other, myRole: .viewer),
+                       MemberActions(canVerify: true, canEdit: false, canRemove: false))
+        XCTAssertEqual(MemberActions.of(member("cy", departed: true), myRole: .manager),
+                       MemberActions(canVerify: true, canEdit: false, canRemove: true),
+                       "a Manager's device signs a departed member's removal")
+    }
+
+    func testDraftScope() {
+        var draft = MemberDraft()
+        XCTAssertEqual(draft.scope, .none)
+        draft.scopeKind = .selected
+        XCTAssertFalse(draft.isComplete)
+        draft.selected = ["b", "a"]
+        XCTAssertEqual(draft.scope, .selected(credentialIds: ["a", "b"]))
+        XCTAssertTrue(draft.isComplete)
+        draft.role = .manager
+        XCTAssertEqual(draft.scope, .all, "a Manager always has scope All")
+        XCTAssertFalse(draft.scopePickerShown)
+        XCTAssertEqual(MemberDraft(role: .editor, scope: .selected(credentialIds: ["x"])).selected, ["x"])
+        XCTAssertEqual(MemberDraft(role: .manager, scope: .none).scopeKind, .all)
+    }
+
+    func testSearchDebouncesAndTheLatestQueryWins() async {
+        let fake = FakeMembers()
+        fake.candidates = [UserCandidate(userId: "u1", username: "bea", trust: .new, fingerprint: fp),
+                           UserCandidate(userId: "u2", username: "bob", trust: .new, fingerprint: fp)]
+        let search = UserSearchModel(debounce: .milliseconds(80)) { try fake.searchUsers(query: $0) }
+        search.queryChanged("b")
+        search.queryChanged("be")
+        search.queryChanged("bea")
+        await search.settled()
+        XCTAssertEqual(fake.queries, ["bea"], "typing quickly asks the server once")
+        XCTAssertEqual(search.results.map(\.username), ["bea"])
+        search.queryChanged("  ")
+        XCTAssertTrue(search.results.isEmpty)
+        XCTAssertEqual(fake.queries.count, 1, "an empty query asks nothing")
+    }
+
+    func testASearchFailureShowsTheMessage() async {
+        let search = UserSearchModel(debounce: .milliseconds(1)) { _ in
+            throw HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
+        }
+        search.queryChanged("x")
+        await search.settled()
+        XCTAssertEqual(search.error, "No connection.")
+        XCTAssertTrue(search.results.isEmpty)
+    }
+
+    func testAChangeReloadsTheListAndAFailureShowsItsMessage() async {
+        let fake = FakeMembers()
+        let model = MembersModel(members: fake)
+        await model.reload()
+        XCTAssertTrue(model.loaded)
+        XCTAssertTrue(model.isManager)
+        var draft = MemberDraft(role: .editor, scope: .all)
+        let added = await model.add(userId: "u1", draft: draft)
+        XCTAssertTrue(added)
+        XCTAssertEqual(fake.calls.suffix(2), ["add u1 editor all", "list"])
+        draft.role = .manager
+        fake.failing = HaloError.Failed(kind: .lastManager, message: "raw", retryable: false)
+        var reported: Error?
+        model.onError = { reported = $0 }
+        let removed = await model.remove(userId: "u1")
+        XCTAssertFalse(removed)
+        XCTAssertEqual(model.error, "A vault needs at least one Manager. Make someone else a Manager first.")
+        XCTAssertNotNil(reported)
+        fake.failing = nil
+        let left = await model.leave()
+        XCTAssertTrue(left)
+        XCTAssertNil(model.error)
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Core/ServerStore.swift app/Halo/Server/MembersModel.swift app/Halo/Server/MembersSheet.swift app/Halo/Sidebar/VaultSection.swift app/HaloTests/MembersModelTests.swift
git commit -m "$(cat <<'MSG'
feat(app): add the Members sheet for shared server vaults

Members... joins Server Account in a server vault's header menu, for every
role. The sheet lists each member with role, scope summary, a badge (Verified,
New, Key changed in red, Removal pending) and "(you)". Managers get Add
Member... (debounced live search, fingerprint status, role and scope pickers
with a credential checklist for Selected), role and scope editing, and Remove
with a confirmation that says keys will rotate. Everyone gets Verify... (a
placeholder sheet with both fingerprints' digits and Mark as Verified, for
Task 3 to extend), Leave Vault... and a My saved sign-ins list with delete.

Leave Vault signs the removal and sets the vault's existing gone state, so the
usual "Access removed" banner with Export or Remove appears at once.
MembersModel runs every VaultMembers call in a detached task and reports
errors through presentableMessage; a trust error also reaches the vault's
banner. View-model tests use a fake VaultMembers.

Deviation: a scope of one credential reads "1 credential", not "1 credentials".

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 3: feat(app): verify fingerprints with QR codes and scan on iPhone

**Files:**
- Create `app/Halo/Server/FingerprintQR.swift`
- Modify `app/Halo/Server/MembersModel.swift`
- Modify `app/Halo/Server/MembersSheet.swift`
- Create `app/Halo/Server/QRScanner.swift`
- Modify `app/HaloTests/MembersModelTests.swift`
- Modify `app/project.yml`

**Interfaces:**
- Consumes: Task 2's `VerifyFingerprintSheet` and `MembersModel`; `VaultMembers.verifyQr(payload:)`.
- Produces: `FingerprintQR.image(for:scale:) -> CGImage?`, `FingerprintQR.userId(in:)`; `VerifyOutcome` (`.verified`, `.mismatch`, `.wrongPerson`, `.notHaloCode`, `.notSeenYet`, `.keyChanged`, `.failed`); `MembersModel.verifyScan(_:userId:trust:)`; iOS only: `ScanTheirCodeSheet`, `QRScanSession`, `CameraPermission`, `QRScannerView`; `NSCameraUsageDescription` through `app/project.yml`; identifiers `myFingerprintQR`, `theirFingerprintQR`, `scanTheirCode`, `verifyOutcome`, `scanResult`, `scanAgain`, `scanCameraDenied`, `scanNoCamera`.

**Tests:** QR images are square, whole pixels per module, and decode back to the payload where `CIDetector` works; `userId(in:)` parsing; every scan outcome, with the core called only for a code naming the person being verified whose key is pinned and unchanged. Scanning with a camera is manual (spec §11). HaloTests 316.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Server/FingerprintQR.swift b/app/Halo/Server/FingerprintQR.swift
new file mode 100644
index 0000000000000000000000000000000000000000..7bb015d6cc8905c30b61e8c674bf6c54e5646d71
--- /dev/null
+++ b/app/Halo/Server/FingerprintQR.swift
@@ -0,0 +1,67 @@
+import CoreGraphics
+import CoreImage
+import CoreImage.CIFilterBuiltins
+import Foundation
+
+/// The QR code of a fingerprint (`FingerprintInfo.qrPayload`, "halo-fp:<user id>:<hex>").
+enum FingerprintQR {
+    /// A QR code for `payload`, `scale` pixels per module (nearest-neighbour, so the edges stay
+    /// crisp however it is shown) with the four-module quiet zone scanners need. Nil if
+    /// CoreImage can't make one.
+    static func image(for payload: String, scale: Int = 8) -> CGImage? {
+        let filter = CIFilter.qrCodeGenerator()
+        filter.message = Data(payload.utf8)
+        filter.correctionLevel = "M"
+        guard let code = filter.outputImage else { return nil }
+        let factor = CGFloat(max(1, scale))
+        let scaled = code.samplingNearest().transformed(by: CGAffineTransform(scaleX: factor, y: factor))
+        let border = 4 * factor
+        let canvas = scaled.extent.insetBy(dx: -border, dy: -border)
+        let white = CIImage(color: .white).cropped(to: canvas)
+        let composed = scaled.composited(over: white)
+        return CIContext().createCGImage(composed, from: canvas)
+    }
+
+    /// The user id a payload names, or nil if it isn't a Halo fingerprint code.
+    static func userId(in payload: String) -> String? {
+        let prefix = "halo-fp:"
+        guard payload.hasPrefix(prefix) else { return nil }
+        let rest = payload.dropFirst(prefix.count)
+        guard let colon = rest.lastIndex(of: ":") else { return nil }
+        let id = rest[..<colon]
+        return id.isEmpty ? nil : String(id)
+    }
+}
+
+/// What scanning someone's code told us.
+enum VerifyOutcome: Equatable {
+    /// Their code matches the key pinned on this device; they are marked Verified.
+    case verified
+    /// A Halo code that doesn't match the key pinned for them.
+    case mismatch
+    /// A Halo code for someone else than the person being verified.
+    case wrongPerson
+    /// Halo has no key pinned for this person yet, so there is nothing to compare the code with.
+    case notSeenYet
+    /// This person's key changed since it was pinned; a code can't verify it.
+    case keyChanged
+    /// Not a Halo fingerprint code.
+    case notHaloCode
+    case failed(String)
+
+    var isMatch: Bool { self == .verified }
+
+    var message: String {
+        switch self {
+        case .verified: "Match. Their fingerprint is verified."
+        case .mismatch: "Doesn't match. Don't trust this person's key until you've checked with them another way."
+        case .wrongPerson: "That code belongs to someone else."
+        case .notSeenYet:
+            "Halo hasn't seen this person's key yet, so there is nothing to compare with. Search for them or open the member list first, then scan again."
+        case .keyChanged:
+            "This person's key changed. A code can't verify it: remove them and add them again after checking with them."
+        case .notHaloCode: "That isn't a Halo fingerprint code."
+        case .failed(let text): text
+        }
+    }
+}
diff --git a/app/Halo/Server/MembersModel.swift b/app/Halo/Server/MembersModel.swift
index d1b21e9620fcdaf822bfcb127b215968d2abd1c9..75d3476a0b5e1bfa1ac7c164d52df550f43a59dd 100644
--- a/app/Halo/Server/MembersModel.swift
+++ b/app/Halo/Server/MembersModel.swift
@@ -179,6 +179,29 @@ final class MembersModel {
     @discardableResult
     func markVerified(userId: String) async -> Bool { await mutate { try $0.markVerified(userId: userId) } }
 
+    /// A scanned code for the person `userId`, whose key trust here is `trust` (nil: no pin
+    /// yet): compares it with the key pinned for them and, on a match, reloads the list (they
+    /// are now Verified). Without a usable pin the core can only answer "no", so say why instead.
+    func verifyScan(_ payload: String, userId: String, trust: KeyTrust?) async -> VerifyOutcome {
+        guard let scanned = FingerprintQR.userId(in: payload) else { return .notHaloCode }
+        guard scanned == userId else { return .wrongPerson }
+        guard let trust else { return .notSeenYet }
+        if trust == .keyChanged { return .keyChanged }
+        let members = members
+        working = true
+        defer { working = false }
+        do {
+            let matched = try await Task.detached { try members.verifyQr(payload: payload) }.value
+            if matched { await reload() }
+            return matched ? .verified : .mismatch
+        } catch let error as HaloError where error.kind == .invalid {
+            return .notHaloCode
+        } catch {
+            onError?(error)
+            return .failed(presentableMessage(error))
+        }
+    }
+
     func credentials() async -> [CredentialChoice] { await run({ try $0.credentials() }) ?? [] }
 
     func search(_ query: String) async throws -> [UserCandidate] {
diff --git a/app/Halo/Server/MembersSheet.swift b/app/Halo/Server/MembersSheet.swift
index d4891e1b9314cae8ebf332a5cbe0a64cb9bf7efa..c03a4bdfcede0179253e11ca5c48c6fdcb2431ca 100644
--- a/app/Halo/Server/MembersSheet.swift
+++ b/app/Halo/Server/MembersSheet.swift
@@ -314,7 +314,16 @@ struct AddMemberSheet: View {
                     .accessibilityIdentifier("memberAddConfirm")
                 }
             }
-            .sheet(item: $verifying) { VerifyFingerprintSheet(model: model, candidate: $0) }
+            .sheet(item: $verifying) { candidate in
+                VerifyFingerprintSheet(model: model, candidate: candidate) {
+                    // Their key is now compared: show it, and in the results too.
+                    if let current = picked, current.userId == candidate.userId {
+                        picked = UserCandidate(userId: current.userId, username: current.username,
+                                               trust: .verified, fingerprint: current.fingerprint)
+                    }
+                    search?.queryChanged(query)
+                }
+            }
         }
         #if os(macOS)
         .frame(minWidth: 480, minHeight: 520)
@@ -380,26 +389,38 @@ struct EditMemberSheet: View {
     }
 }
 
-/// Verify…: both fingerprints, then Mark as Verified. Task 3 adds the QR codes and scanning.
+/// Verify…: both fingerprints as digits and QR codes, Mark as Verified, and on iPhone Scan
+/// Their Code (a scan that matches marks them verified).
 struct VerifyFingerprintSheet: View {
     @Environment(\.dismiss) private var dismiss
     let model: MembersModel
     let userId: String
     let username: String
     let fingerprint: FingerprintInfo
+    let trust: KeyTrust
+    /// Called after the person was marked verified (the caller refreshes what it shows).
+    let onVerified: () -> Void
+    @State private var outcome: VerifyOutcome?
+    #if os(iOS)
+    @State private var scanning = false
+    #endif
 
-    init(model: MembersModel, member: MemberInfo) {
+    init(model: MembersModel, member: MemberInfo, onVerified: @escaping () -> Void = {}) {
         self.model = model
         userId = member.userId
         username = member.username
         fingerprint = member.fingerprint
+        trust = member.trust
+        self.onVerified = onVerified
     }
 
-    init(model: MembersModel, candidate: UserCandidate) {
+    init(model: MembersModel, candidate: UserCandidate, onVerified: @escaping () -> Void = {}) {
         self.model = model
         userId = candidate.userId
         username = candidate.username
         fingerprint = candidate.fingerprint
+        trust = candidate.trust
+        self.onVerified = onVerified
     }
 
     var body: some View {
@@ -408,19 +429,20 @@ struct VerifyFingerprintSheet: View {
                 if let error = model.error {
                     Text(error).foregroundStyle(.red).accessibilityIdentifier("verifyError")
                 }
-                Section("Your fingerprint") {
-                    Text(model.myFingerprint().digits)
-                        .font(.system(.body, design: .monospaced))
-                        .textSelection(.enabled)
-                        .accessibilityIdentifier("myFingerprint")
+                if let outcome {
+                    Label(outcome.message, systemImage: outcome.isMatch ? "checkmark.seal.fill" : "xmark.octagon.fill")
+                        .foregroundStyle(outcome.isMatch ? Color.green : Color.red)
+                        .accessibilityIdentifier("verifyOutcome")
                 }
-                Section("\(username)'s fingerprint") {
-                    Text(fingerprint.digits)
-                        .font(.system(.body, design: .monospaced))
-                        .textSelection(.enabled)
-                        .accessibilityIdentifier("theirFingerprint")
-                }
-                Text("Read these out to each other, in person or on a call you trust. Mark them verified only when both match.")
+                FingerprintSection(title: "Your fingerprint", info: model.myFingerprint(),
+                                   digitsId: "myFingerprint", qrId: "myFingerprintQR")
+                FingerprintSection(title: "\(username)'s fingerprint", info: fingerprint,
+                                   digitsId: "theirFingerprint", qrId: "theirFingerprintQR")
+                #if os(iOS)
+                Button("Scan Their Code", systemImage: "qrcode.viewfinder") { scanning = true }
+                    .accessibilityIdentifier("scanTheirCode")
+                #endif
+                Text("Read the digits out to each other, or scan the code, in person or on a call you trust. Mark them verified only when both match.")
                     .font(.caption).foregroundStyle(.secondary)
             }
             .formStyle(.grouped)
@@ -429,15 +451,57 @@ struct VerifyFingerprintSheet: View {
                 ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
                 ToolbarItem(placement: .confirmationAction) {
                     Button("Mark as Verified") {
-                        Task { if await model.markVerified(userId: userId) { dismiss() } }
+                        Task {
+                            if await model.markVerified(userId: userId) {
+                                onVerified()
+                                dismiss()
+                            }
+                        }
                     }
                     .disabled(model.working)
                     .accessibilityIdentifier("markVerified")
                 }
             }
+            #if os(iOS)
+            .sheet(isPresented: $scanning) {
+                ScanTheirCodeSheet(username: username) { code in
+                    let result = await model.verifyScan(code, userId: userId, trust: trust)
+                    outcome = result
+                    if result.isMatch { onVerified() }
+                    return result
+                }
+            }
+            #endif
         }
         #if os(macOS)
-        .frame(minWidth: 420, minHeight: 380)
+        .frame(minWidth: 420, minHeight: 560)
         #endif
+        .onAppear { model.error = nil }
+    }
+}
+
+private struct FingerprintSection: View {
+    let title: String
+    let info: FingerprintInfo
+    let digitsId: String
+    let qrId: String
+
+    var body: some View {
+        Section(title) {
+            Text(info.digits)
+                .font(.system(.body, design: .monospaced))
+                .textSelection(.enabled)
+                .accessibilityIdentifier(digitsId)
+            if let image = FingerprintQR.image(for: info.qrPayload) {
+                Image(decorative: image, scale: 1)
+                    .interpolation(.none)
+                    .resizable()
+                    .scaledToFit()
+                    .frame(width: 180, height: 180)
+                    .frame(maxWidth: .infinity)
+                    .accessibilityLabel("QR code")
+                    .accessibilityIdentifier(qrId)
+            }
+        }
     }
 }
diff --git a/app/Halo/Server/QRScanner.swift b/app/Halo/Server/QRScanner.swift
new file mode 100644
index 0000000000000000000000000000000000000000..603656bf3f2368252a77dbaedbef06c03bce38e7
--- /dev/null
+++ b/app/Halo/Server/QRScanner.swift
@@ -0,0 +1,174 @@
+#if os(iOS)
+import AVFoundation
+import SwiftUI
+import UIKit
+
+/// The camera behind Scan Their Code. Everything that blocks (configuring and starting the
+/// session) runs on its own queue; the metadata delegate answers there too, and the code
+/// is handed on once.
+final class QRScanSession: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
+    let session = AVCaptureSession()
+    private let queue = DispatchQueue(label: "halo.qr-scan")
+    private let onCode: @Sendable (String) -> Void
+    private let onUnavailable: @Sendable () -> Void
+    /// Touched only on `queue`.
+    private var configured = false
+    private var delivered = false
+
+    init(onCode: @escaping @Sendable (String) -> Void, onUnavailable: @escaping @Sendable () -> Void) {
+        self.onCode = onCode
+        self.onUnavailable = onUnavailable
+    }
+
+    func start() {
+        queue.async { [self] in
+            if !configured {
+                guard let device = AVCaptureDevice.default(for: .video),
+                      let input = try? AVCaptureDeviceInput(device: device),
+                      session.canAddInput(input) else { return onUnavailable() }
+                session.addInput(input)
+                let output = AVCaptureMetadataOutput()
+                guard session.canAddOutput(output) else { return onUnavailable() }
+                session.addOutput(output)
+                output.setMetadataObjectsDelegate(self, queue: queue)
+                output.metadataObjectTypes = [.qr]
+                configured = true
+            }
+            if !session.isRunning { session.startRunning() }
+        }
+    }
+
+    func stop() {
+        queue.async { [self] in
+            if session.isRunning { session.stopRunning() }
+        }
+    }
+
+    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput metadataObjects: [AVMetadataObject],
+                        from connection: AVCaptureConnection) {
+        guard !delivered,
+              let code = metadataObjects.compactMap({ ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }).first
+        else { return }
+        delivered = true
+        onCode(code)
+    }
+
+    /// A scan again after a wrong or foreign code.
+    func rearm() { queue.async { [self] in delivered = false } }
+}
+
+/// Camera permission, as the scan sheet needs to tell it.
+enum CameraPermission {
+    case allowed, denied, unavailable
+
+    static func request() async -> CameraPermission {
+        guard AVCaptureDevice.default(for: .video) != nil else { return .unavailable }
+        switch AVCaptureDevice.authorizationStatus(for: .video) {
+        case .authorized: return .allowed
+        case .notDetermined: return await AVCaptureDevice.requestAccess(for: .video) ? .allowed : .denied
+        default: return .denied
+        }
+    }
+}
+
+private final class PreviewView: UIView {
+    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
+    var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
+}
+
+struct QRScannerView: UIViewRepresentable {
+    let scanner: QRScanSession
+
+    func makeUIView(context: Context) -> UIView {
+        let view = PreviewView()
+        view.previewLayer.session = scanner.session
+        view.previewLayer.videoGravity = .resizeAspectFill
+        scanner.start()
+        return view
+    }
+
+    func updateUIView(_ view: UIView, context: Context) {}
+
+    static func dismantleUIView(_ view: UIView, coordinator: ()) {
+        (view as? PreviewView)?.previewLayer.session = nil
+    }
+}
+
+/// Scan Their Code (iPhone): asks for the camera, shows what it sees, and answers the first
+/// QR code through `verifyScan`.
+struct ScanTheirCodeSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let username: String
+    /// Compares the scanned text with the person's pinned key.
+    let verify: (String) async -> VerifyOutcome
+    @State private var permission: CameraPermission?
+    @State private var scanner: QRScanSession?
+    @State private var outcome: VerifyOutcome?
+
+    var body: some View {
+        NavigationStack {
+            VStack(spacing: 12) {
+                switch permission {
+                case nil:
+                    ProgressView()
+                case .denied:
+                    ContentUnavailableView {
+                        Label("Camera access is off", systemImage: "camera.fill")
+                    } description: {
+                        Text("Allow the camera for Halo in Settings, or compare the digits instead.")
+                    } actions: {
+                        if let url = URL(string: UIApplication.openSettingsURLString) {
+                            Link("Open Settings", destination: url)
+                        }
+                    }
+                    .accessibilityIdentifier("scanCameraDenied")
+                case .unavailable:
+                    ContentUnavailableView("No camera", systemImage: "camera.fill",
+                                           description: Text("Compare the digits instead."))
+                        .accessibilityIdentifier("scanNoCamera")
+                case .allowed:
+                    if let scanner {
+                        QRScannerView(scanner: scanner)
+                            .clipShape(RoundedRectangle(cornerRadius: 12))
+                            .accessibilityLabel("Camera")
+                    }
+                }
+                if let outcome {
+                    Label(outcome.message, systemImage: outcome.isMatch ? "checkmark.seal.fill" : "xmark.octagon.fill")
+                        .foregroundStyle(outcome.isMatch ? Color.green : Color.red)
+                        .accessibilityIdentifier("scanResult")
+                    if !outcome.isMatch, permission == .allowed {
+                        Button("Scan Again") {
+                            self.outcome = nil
+                            scanner?.rearm()
+                        }
+                        .accessibilityIdentifier("scanAgain")
+                    }
+                } else if permission == .allowed {
+                    Text("Point the camera at \(username)'s code.").font(.caption).foregroundStyle(.secondary)
+                }
+            }
+            .padding()
+            .navigationTitle("Scan Their Code")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
+            }
+        }
+        .task {
+            let result = await CameraPermission.request()
+            permission = result
+            guard result == .allowed else { return }
+            scanner = QRScanSession(
+                onCode: { code in
+                    Task { @MainActor in
+                        let result = await verify(code)
+                        outcome = result
+                        if result.isMatch { scanner?.stop() }
+                    }
+                },
+                onUnavailable: { Task { @MainActor in permission = .unavailable } })
+        }
+        .onDisappear { scanner?.stop() }
+    }
+}
+#endif
diff --git a/app/HaloTests/MembersModelTests.swift b/app/HaloTests/MembersModelTests.swift
index 2502a1d103c64f4f1a0a864b38a0822e94b81341..ca196880075f720a3e58a598b3c9470eb4b130ad 100644
--- a/app/HaloTests/MembersModelTests.swift
+++ b/app/HaloTests/MembersModelTests.swift
@@ -32,7 +32,11 @@ final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
         return candidates.filter { $0.username.hasPrefix(query) }
     }
     func setCredentialSharing(credentialId: String, userIds: [String]) throws {}
-    func verifyQr(payload: String) throws -> Bool { false }
+    var qrMatches = true
+    func verifyQr(payload: String) throws -> Bool {
+        try record("verifyQr \(payload)")
+        return qrMatches
+    }
 }
 
 @MainActor
@@ -145,4 +149,61 @@ final class MembersModelTests: XCTestCase {
         XCTAssertTrue(left)
         XCTAssertNil(model.error)
     }
+
+    // MARK: Verify
+
+    func testTheQRImageIsCrispAndCarriesThePayload() throws {
+        let payload = "halo-fp:7d1f6c1e-2c0b-4a77-9d4e-0a1b2c3d4e5f:" + String(repeating: "ab", count: 32)
+        let image = try XCTUnwrap(FingerprintQR.image(for: payload, scale: 6))
+        XCTAssertEqual(image.width, image.height)
+        XCTAssertEqual(image.width % 6, 0, "whole pixels per module")
+        // 21 modules is the smallest QR code; the quiet zone adds 4 on each side.
+        XCTAssertGreaterThanOrEqual(image.width, (21 + 8) * 6)
+        let longer = try XCTUnwrap(FingerprintQR.image(for: payload + payload, scale: 6))
+        XCTAssertGreaterThan(longer.width, image.width, "more data, more modules")
+        if let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil, options: nil),
+           let decoded = detector.features(in: CIImage(cgImage: image)).first as? CIQRCodeFeature {
+            XCTAssertEqual(decoded.messageString, payload)
+        }
+    }
+
+    func testThePayloadNamesItsUser() {
+        XCTAssertEqual(FingerprintQR.userId(in: "halo-fp:abc-123:00ff"), "abc-123")
+        XCTAssertNil(FingerprintQR.userId(in: "https://example.com"))
+        XCTAssertNil(FingerprintQR.userId(in: "halo-fp:nocolon"))
+        XCTAssertNil(FingerprintQR.userId(in: "halo-fp::00"))
+    }
+
+    func testScanOutcomesMapFromTheCore() async {
+        let fake = FakeMembers()
+        let model = MembersModel(members: fake)
+        let code = "halo-fp:u1:00ff"
+        let verified = await model.verifyScan(code, userId: "u1", trust: .new)
+        XCTAssertEqual(verified, .verified)
+        XCTAssertEqual(fake.calls.suffix(2), ["verifyQr \(code)", "list"], "a match reloads the list")
+        fake.qrMatches = false
+        let mismatch = await model.verifyScan(code, userId: "u1", trust: .new)
+        XCTAssertEqual(mismatch, .mismatch)
+        XCTAssertFalse(mismatch.isMatch)
+        XCTAssertTrue(mismatch.message.contains("Doesn't match"))
+        let before = fake.calls.count
+        let wrong = await model.verifyScan("halo-fp:u2:00ff", userId: "u1", trust: .new)
+        XCTAssertEqual(wrong, .wrongPerson)
+        let foreign = await model.verifyScan("hello", userId: "u1", trust: .new)
+        XCTAssertEqual(foreign, .notHaloCode)
+        XCTAssertEqual(fake.calls.count, before, "neither reaches the core")
+        let before2 = fake.calls.count
+        let unseen = await model.verifyScan(code, userId: "u1", trust: nil)
+        XCTAssertEqual(unseen, .notSeenYet, "no pin: not a mismatch")
+        XCTAssertFalse(unseen.message.contains("Doesn't match"))
+        let changedKey = await model.verifyScan(code, userId: "u1", trust: .keyChanged)
+        XCTAssertEqual(changedKey, .keyChanged)
+        XCTAssertEqual(fake.calls.count, before2, "neither asks the core")
+        fake.failing = HaloError.Failed(kind: .invalid, message: "bad", retryable: false)
+        let invalid = await model.verifyScan(code, userId: "u1", trust: .new)
+        XCTAssertEqual(invalid, .notHaloCode)
+        fake.failing = HaloError.Failed(kind: .keyChanged, message: "bob's key changed.", retryable: false)
+        let changed = await model.verifyScan(code, userId: "u1", trust: .new)
+        XCTAssertEqual(changed, .failed("bob's key changed."))
+    }
 }
diff --git a/app/project.yml b/app/project.yml
index d9b40b340e550d50478e68a9fc55656e8eacb826..85495d267d7d3efb6b3a0cbccce27d261a8ed32a 100644
--- a/app/project.yml
+++ b/app/project.yml
@@ -44,6 +44,7 @@ targets:
         INFOPLIST_KEY_CFBundleDisplayName: Halo
         INFOPLIST_KEY_LSApplicationCategoryType: public.app-category.utilities
         INFOPLIST_KEY_NSFaceIDUsageDescription: Halo uses Face ID to unlock your vault.
+        INFOPLIST_KEY_NSCameraUsageDescription: Halo uses the camera to scan another member's fingerprint code, and nothing else.
         INFOPLIST_KEY_UILaunchScreen_Generation: YES
         INFOPLIST_KEY_UISupportedInterfaceOrientations_iPhone: UIInterfaceOrientationPortrait UIInterfaceOrientationLandscapeLeft UIInterfaceOrientationLandscapeRight
         INFOPLIST_KEY_UISupportedInterfaceOrientations_iPad: UIInterfaceOrientationPortrait UIInterfaceOrientationPortraitUpsideDown UIInterfaceOrientationLandscapeLeft UIInterfaceOrientationLandscapeRight
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Server/FingerprintQR.swift app/Halo/Server/MembersModel.swift app/Halo/Server/MembersSheet.swift app/Halo/Server/QRScanner.swift app/HaloTests/MembersModelTests.swift app/project.yml
git commit -m "$(cat <<'MSG'
feat(app): verify fingerprints with QR codes and scan on iPhone

The Verify sheet now shows each fingerprint as digits and as a QR code made
with CoreImage from its qrPayload (nearest-neighbour, whole pixels per module,
with a quiet zone). On iPhone, Scan Their Code uses AVFoundation (capture
session and metadata output for QR, delegate off the main actor, hopping back
with a Task) and handles denied permission, restricted access and a missing
camera. A scan goes through verifyQr: a match marks the person Verified and
reloads the list; a mismatch shows a clear "Doesn't match" warning. macOS shows
digits and codes only. NSCameraUsageDescription is set in project.yml.

A scanned code is checked against the person being verified before the core
sees it, so another member's valid code can't mark this one verified
(VerifyOutcome.wrongPerson). After Mark as Verified or a matching scan inside
Add Member, the candidate's badge refreshes (fixes the Task 2 deviation).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 4: feat(app): share credentials, Save for me, and "Shared by" when joining

**Files:**
- Modify `app/Halo/Credentials/CredentialEditor.swift`
- Modify `app/Halo/Library/LibraryStore.swift`
- Create `app/Halo/Server/CredentialSharingSection.swift`
- Modify `app/Halo/Server/MembersModel.swift`
- Modify `app/Halo/Server/ServerSignInSheet.swift`
- Create `app/Halo/Sessions/SaveForMe.swift`
- Modify `app/Halo/Sessions/SessionPromptSheet.swift`
- Modify `app/Halo/Sessions/SessionStore.swift`
- Modify `app/Halo/Sessions/SessionTab.swift`
- Modify `app/HaloTests/MembersModelTests.swift`
- Create `app/HaloTests/SharedCredentialsTests.swift`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_members.rs`
- Modify `crates/ffi/src/server_members_tests.rs`
- Modify `crates/ffi/src/server_trust.rs`
- Modify `docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt`

**Interfaces:**
- Consumes: Tasks 1–3; `VaultMembers.credentialSharing(credentialId:)`, `.setCredentialSharing(credentialId:userIds:)`; `HaloCore.saveForMe(hostId:credential:)`.
- Produces:
  - Rust (`crates/ffi`): `ServerVaultInfo.sharedBy: String?`, `.sharedById: String?`, `.sharedByTrust: KeyTrust?` (only `keyChanged`, never `verified`), filled by `listVaults()` for shared vaults not yet on this device from `GET /vaults/{v}/members` and the unverified log; `sharer_of` and the pure `pick_sharer` in `server_trust.rs`; the Swift API record appended;
  - Swift: `SaveForMe.isOffered(access:kind:)`, `.offersSaveToComputer(canSave:access:)`; `SessionTab.answerCredential(_:saveForMe:)` holding `pendingSaveForMe` until `.connected`; `LibraryStore.saveForMe(hostId:credential:) -> String?`; `CredentialSharingModel`, `CredentialSharedWithSection(credentialId:)` (Managers only); `SharerSummary` on the vault row; identifiers `promptSaveForMe`, `credSharedWith`, `credSharedWithEdit`, `shareWith-<u>`, `shareSave`, `sharingError`, `sharedBy-<short id>`, `sharerTrust-<short id>`.

**Tests:** Rust: who shared a vault and what is known of them; the sharer is whoever signed my add; a changed pin gives a Key changed warning; a verified pin shows no trust and its own username; `pick_sharer` on real log blobs, a user with no entry, a failed fetch and garbage (workspace 1641). Swift `SharedCredentialsTests`: when Save for me is offered; it waits for a successful connection; a rejected sign-in is never kept; a failed save becomes a notice; Shared with lists all-access members and the Selected holders, and shows errors; the sharer line carries only a Key changed warning. HaloTests 325.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Credentials/CredentialEditor.swift b/app/Halo/Credentials/CredentialEditor.swift
index 329122b60f2c6a040621ea9b4beb09e79ee0b225..5dde980feb843bc822f810d54c25a9bdc4c80402 100644
--- a/app/Halo/Credentials/CredentialEditor.swift
+++ b/app/Halo/Credentials/CredentialEditor.swift
@@ -105,6 +105,9 @@ struct CredentialEditor: View {
                 if let existing, existing.kind == .sshKey, kind == .sshKey {
                     PublicKeySection(credentialId: existing.id)
                 }
+                if let existing {
+                    CredentialSharedWithSection(credentialId: existing.id)
+                }
                 if let existing {
                     Section("Used by") {
                         let users = library.credentialUsage(existing.id)
diff --git a/app/Halo/Library/LibraryStore.swift b/app/Halo/Library/LibraryStore.swift
index b9318639f43ff4941184606a8a64c4d2b58c1c02..66af40075f820ddf1190a5343c213b0ece94a4e6 100644
--- a/app/Halo/Library/LibraryStore.swift
+++ b/app/Halo/Library/LibraryStore.swift
@@ -319,6 +319,16 @@ final class LibraryStore {
         credentials = (try? core.credentials()) ?? []
     }
 
+    /// Keeps `credential` for this member only, for one computer. Returns an error message, or nil.
+    func saveForMe(hostId: String, credential: CredentialInput) -> String? {
+        do {
+            try core.saveForMe(hostId: hostId, credential: credential)
+            return nil
+        } catch {
+            return presentableMessage(error)
+        }
+    }
+
     func createCredential(_ input: CredentialInput) -> Bool {
         credentialCommand { try core.createCredential(input: input) }
     }
diff --git a/app/Halo/Server/CredentialSharingSection.swift b/app/Halo/Server/CredentialSharingSection.swift
new file mode 100644
index 0000000000000000000000000000000000000000..8818d77a3a451658deb3d9a87e980aed6c157f11
--- /dev/null
+++ b/app/Halo/Server/CredentialSharingSection.swift
@@ -0,0 +1,118 @@
+import SwiftUI
+
+/// "Shared with" in a credential's editor, for Managers of a shared vault (server spec §7):
+/// who can read it, and an editor for the Selected members.
+struct CredentialSharedWithSection: View {
+    @Environment(AppStore.self) private var store
+    @Environment(LibraryStore.self) private var library
+    let credentialId: String
+    @State private var model: CredentialSharingModel?
+    @State private var editing = false
+
+    var body: some View {
+        if library.access?.role == .manager, let vault = store.vault(library.vaultId),
+           let server = store.server(of: vault) {
+            Section {
+                if let model {
+                    if let error = model.error {
+                        Text(error).foregroundStyle(.red).accessibilityIdentifier("sharedWithError")
+                    } else {
+                        LabeledContent("Shared with", value: model.summary)
+                            .accessibilityIdentifier("credSharedWith")
+                        Button("Change…") { editing = true }
+                            .disabled(!model.loaded)
+                            .accessibilityIdentifier("credSharedWithEdit")
+                    }
+                } else {
+                    ProgressView()
+                }
+            } header: {
+                Text("Sharing")
+            }
+            .task {
+                guard model == nil else { return }
+                do {
+                    let members = try await server.vaultMembers(entryId: vault.id)
+                    let created = CredentialSharingModel(members: members, credentialId: credentialId)
+                    model = created
+                    await created.load()
+                } catch {
+                    let failed = CredentialSharingModel(members: NoMembers(), credentialId: credentialId)
+                    failed.error = presentableMessage(error)
+                    model = failed
+                }
+            }
+            .sheet(isPresented: $editing) {
+                if let model { CredentialSharingSheet(model: model) }
+            }
+        }
+    }
+}
+
+/// Stands in when the members object couldn't be made, so the section can show the error.
+private final class NoMembers: VaultMembersProtocol, @unchecked Sendable {
+    private static let refused = HaloError.Failed(kind: .locked, message: "Members are unavailable.", retryable: true)
+    func add(userId: String, role: MemberRole, scope: CredentialScope) throws { throw Self.refused }
+    func change(userId: String, role: MemberRole, scope: CredentialScope) throws { throw Self.refused }
+    func credentialSharing(credentialId: String) throws -> [String] { throw Self.refused }
+    func credentials() throws -> [CredentialChoice] { throw Self.refused }
+    func leave() throws { throw Self.refused }
+    func list() throws -> MembersInfo { throw Self.refused }
+    func markVerified(userId: String) throws { throw Self.refused }
+    func myFingerprint() -> FingerprintInfo { FingerprintInfo(digits: "", qrPayload: "") }
+    func remove(userId: String) throws { throw Self.refused }
+    func searchUsers(query: String) throws -> [UserCandidate] { throw Self.refused }
+    func setCredentialSharing(credentialId: String, userIds: [String]) throws { throw Self.refused }
+    func verifyQr(payload: String) throws -> Bool { throw Self.refused }
+}
+
+private struct CredentialSharingSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let model: CredentialSharingModel
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                if let error = model.error {
+                    Text(error).foregroundStyle(.red).accessibilityIdentifier("sharingError")
+                }
+                if !model.allAccess.isEmpty {
+                    Section("All-access members") {
+                        ForEach(model.allAccess, id: \.userId) { Text($0.username) }
+                    }
+                }
+                Section("Selected members") {
+                    if model.selectable.isEmpty {
+                        Text("No member has Selected credentials. Choose Selected for someone in Members first.")
+                            .font(.caption).foregroundStyle(.secondary)
+                    }
+                    ForEach(model.selectable, id: \.userId) { member in
+                        Toggle(member.username, isOn: Binding(
+                            get: { model.shared.contains(member.userId) },
+                            set: { if $0 { model.shared.insert(member.userId) } else { model.shared.remove(member.userId) } }))
+                        .accessibilityIdentifier("shareWith-\(member.username)")
+                    }
+                }
+                if model.narrows {
+                    Text("Taking this credential away from someone rotates the vault's keys.")
+                        .font(.caption).foregroundStyle(.secondary)
+                }
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Share Credential")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Save") {
+                        Task { if await model.save() { dismiss() } }
+                    }
+                    .disabled(!model.changed || model.saving)
+                    .accessibilityIdentifier("shareSave")
+                }
+            }
+        }
+        #if os(macOS)
+        .frame(minWidth: 420, minHeight: 380)
+        #endif
+    }
+}
diff --git a/app/Halo/Server/MembersModel.swift b/app/Halo/Server/MembersModel.swift
index 75d3476a0b5e1bfa1ac7c164d52df550f43a59dd..88ed2521b4cc2541a4edcf972075954e6292caa7 100644
--- a/app/Halo/Server/MembersModel.swift
+++ b/app/Halo/Server/MembersModel.swift
@@ -286,3 +286,94 @@ final class UserSearchModel {
         searching = false
     }
 }
+
+/// "Shared by *name*" in "Vault from *host*…". It rests on the server's unverified data, so the
+/// only badge it can carry is the warning "Key changed"; "Verified" and "New" wait until the
+/// vault is added and its log checked.
+struct SharerSummary: Equatable {
+    let name: String
+    /// `.keyChanged` or nil.
+    let badge: MemberPresentation.Badge?
+
+    var line: String { "Shared by \(name)" }
+
+    /// Nil for a vault the person made, or already has on this device.
+    init?(_ info: ServerVaultInfo) {
+        guard let name = info.sharedBy, !name.isEmpty else { return nil }
+        self.name = name
+        badge = info.sharedByTrust == .keyChanged ? .keyChanged : nil
+    }
+}
+
+/// A credential's "Shared with" (Managers, server spec §7): the members who hold it by scope
+/// All, and the Selected members the Manager can tick.
+@MainActor
+@Observable
+final class CredentialSharingModel {
+    private(set) var loaded = false
+    private(set) var saving = false
+    var error: String?
+    /// Members with scope All (they hold every credential; never changed here).
+    private(set) var allAccess: [MemberInfo] = []
+    /// Members with scope Selected (the ones this screen can share with or take away from).
+    private(set) var selectable: [MemberInfo] = []
+    /// Their ids ticked now.
+    var shared: Set<String> = []
+    @ObservationIgnored private var original: Set<String> = []
+    @ObservationIgnored let members: any VaultMembersProtocol
+    @ObservationIgnored let credentialId: String
+
+    init(members: any VaultMembersProtocol, credentialId: String) {
+        self.members = members
+        self.credentialId = credentialId
+    }
+
+    /// Un-sharing is a narrowing: the vault's keys rotate afterwards.
+    var narrows: Bool { !original.subtracting(shared).isEmpty }
+    var changed: Bool { shared != original }
+
+    /// "All-access members", then the Selected members holding it, by name.
+    var summary: String { Self.summary(allAccess: allAccess, sharedWith: selectable.filter { shared.contains($0.userId) }) }
+
+    static func summary(allAccess: [MemberInfo], sharedWith: [MemberInfo]) -> String {
+        var parts: [String] = []
+        if !allAccess.isEmpty { parts.append("All-access members") }
+        parts += sharedWith.map(\.username)
+        return parts.isEmpty ? "No one" : parts.joined(separator: ", ")
+    }
+
+    func load() async {
+        let (members, id) = (members, credentialId)
+        do {
+            let (info, holders) = try await Task.detached {
+                (try members.list(), try members.credentialSharing(credentialId: id))
+            }.value
+            let live = info.members.filter { !$0.departed }
+            allAccess = live.filter { $0.scope == .all }
+            selectable = live.filter { if case .selected = $0.scope { true } else { false } }
+            let held = Set(holders)
+            shared = Set(selectable.map(\.userId)).intersection(held)
+            original = shared
+            error = nil
+        } catch {
+            self.error = presentableMessage(error)
+        }
+        loaded = true
+    }
+
+    /// Posts one change per member affected. True when it went through.
+    func save() async -> Bool {
+        let (members, id, ids) = (members, credentialId, shared.sorted())
+        saving = true
+        defer { saving = false }
+        do {
+            try await Task.detached { try members.setCredentialSharing(credentialId: id, userIds: ids) }.value
+            original = shared
+            error = nil
+            return true
+        } catch {
+            self.error = presentableMessage(error)
+            return false
+        }
+    }
+}
diff --git a/app/Halo/Server/ServerSignInSheet.swift b/app/Halo/Server/ServerSignInSheet.swift
index b9813557cdfc0695243f796edf205259133b0b6e..325c6609342cc54bbf19d9b9aa16819106523bec 100644
--- a/app/Halo/Server/ServerSignInSheet.swift
+++ b/app/Halo/Server/ServerSignInSheet.swift
@@ -491,6 +491,19 @@ struct ServerVaultRow: View {
                 Text("Created \(Date(timeIntervalSince1970: TimeInterval(info.createdAt)).formatted(date: .abbreviated, time: .omitted))")
                     .font(.caption)
                     .foregroundStyle(.secondary)
+                if let sharer = SharerSummary(info) {
+                    HStack(spacing: 6) {
+                        Text(sharer.line).font(.caption)
+                        if let badge = sharer.badge {
+                            Text(badge.title)
+                                .font(.caption2)
+                                .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
+                                .accessibilityIdentifier("sharerTrust-\(Self.shortId(info.vaultId))")
+                        }
+                    }
+                    .accessibilityElement(children: .combine)
+                    .accessibilityIdentifier("sharedBy-\(Self.shortId(info.vaultId))")
+                }
             }
             Spacer()
             if info.entryId != nil {
diff --git a/app/Halo/Sessions/SaveForMe.swift b/app/Halo/Sessions/SaveForMe.swift
new file mode 100644
index 0000000000000000000000000000000000000000..da4db9fe4b1047c274ef27b9c88979a287cf29d0
--- /dev/null
+++ b/app/Halo/Sessions/SaveForMe.swift
@@ -0,0 +1,34 @@
+import Foundation
+
+/// "Save for me" on the connect prompt (server spec §7): a sign-in only this member can read,
+/// kept for one computer of a shared vault. Offered where the member has no credential of the
+/// vault to use; saved after the connection succeeded, so a rejected password isn't kept.
+enum SaveForMe {
+    /// The switch shows for a shared vault whose member doesn't hold every credential
+    /// (a Manager always does), on prompts that ask for a user name and secret.
+    static func isOffered(access: VaultAccess?, kind: CredentialPromptKind) -> Bool {
+        guard let access, access.scope != .all else { return false }
+        switch kind {
+        case .usernamePassword, .apiToken: return true
+        case .keyPassphrase, .passwordOnly: return false
+        }
+    }
+
+    /// "Save to this computer" writes to the vault itself, which a Viewer can't.
+    static func offersSaveToComputer(canSave: Bool, access: VaultAccess?) -> Bool {
+        canSave && (access?.canEdit ?? true)
+    }
+
+    /// What `saveForMe(hostId:credential:)` keeps: named for the computer.
+    static func input(hostName: String, kind: CredentialPromptKind, username: String, secret: String)
+        -> CredentialInput? {
+        switch kind {
+        case .usernamePassword:
+            CredentialInput(name: hostName, username: username, domain: nil, secret: .password(password: secret))
+        case .apiToken:
+            CredentialInput(name: hostName, username: username, domain: nil, secret: .apiToken(secret: secret))
+        case .keyPassphrase, .passwordOnly:
+            nil
+        }
+    }
+}
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index e6da8161a399fa4c667739967fdfc1319ebbb2a3..6a0c2c5bc3e59d3538813cb61038f823e30b46b0 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -252,6 +252,10 @@ struct CredentialPromptView: View {
     @State private var username = ""
     @State private var secret = ""
     @State private var save = false
+    @State private var saveForMe = false
+
+    private var access: VaultAccess? { tab.accessProvider() }
+    private var offersSaveForMe: Bool { SaveForMe.isOffered(access: access, kind: kind) }
 
     private var isPassphrase: Bool {
         if case .keyPassphrase = kind { return true }
@@ -329,9 +333,12 @@ struct CredentialPromptView: View {
                     SecureField("Secret", text: $secret)
                         .accessibilityIdentifier("promptSecret")
                 }
-                if canSave {
+                if SaveForMe.offersSaveToComputer(canSave: canSave, access: access) {
                     Toggle(saveLabel, isOn: $save).accessibilityIdentifier("promptSave")
                 }
+                if offersSaveForMe {
+                    Toggle("Save for me", isOn: $saveForMe).accessibilityIdentifier("promptSaveForMe")
+                }
             }
             if isToken {
                 Section {
@@ -380,8 +387,11 @@ struct CredentialPromptView: View {
         guard canConnect else { return }
         let answer = CredentialAnswer(username: normalizedUsername,
                                       secret: secret, save: save)
+        let mine = offersSaveForMe && saveForMe
+            ? SaveForMe.input(hostName: tab.hostName, kind: kind, username: normalizedUsername, secret: secret)
+            : nil
         secret = ""
-        tab.answerCredential(answer)
+        tab.answerCredential(answer, saveForMe: mine)
     }
 }
 
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index 68b6f57d43eb7f1afaccc6aa3539f81da98eab5b..e3bf9e2e241f51c629aa40092534c18f2b4385bc 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -257,6 +257,8 @@ final class SessionStore {
         if endpoint.protocol == .proxmox {
             tab.guest = library?.proxmoxGuest(host: hostId, endpoint: endpoint.id)
         }
+        tab.accessProvider = { [weak library] in library?.access }
+        tab.saveForMeHandler = { [weak library] input in library?.saveForMe(hostId: hostId, credential: input) }
         tab.onBell = { [weak self, weak tab] in
             guard let self, let tab, tab.id != self.selectedId else { return }
             tab.bell = true
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 6091f0f63f2be85db3c0ed04f2d290c5fd9e3c0b..b1ed52bb62022d22e2ccfac9d1dbda31db4f40ea 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -20,6 +20,8 @@ final class SessionTab: Identifiable {
             graphics?.live = phase == .connected
             // Starting lasts until the guest's console connects, or the start fails.
             if phase.isLive == false || phase == .connected || phase == .guestOff { starting = false }
+            if phase == .connected { commitSaveForMe() }
+            if phase.isLive == false { pendingSaveForMe = nil }
         }
     }
     /// Proxmox: Start was pressed on the off screen; the overlay says "Starting…".
@@ -93,6 +95,12 @@ final class SessionTab: Identifiable {
     @ObservationIgnored var onBell: (() -> Void)?
     /// Whether the tab is the one on screen (iOS takes the remote's clipboard only then).
     @ObservationIgnored var isFront: () -> Bool = { true }
+    /// The vault's role for this member (nil: not a shared vault). Read when a prompt shows.
+    @ObservationIgnored var accessProvider: () -> VaultAccess? = { nil }
+    /// Keeps a sign-in for this computer for this member only (`saveForMe`); returns an error message.
+    @ObservationIgnored var saveForMeHandler: ((CredentialInput) -> String?)?
+    /// A sign-in the person asked to keep with Save for me, saved once the connection succeeds.
+    @ObservationIgnored private var pendingSaveForMe: CredentialInput?
 
     var title: String { "\(hostName) · \(protocolTitle)" }
 
@@ -265,6 +273,7 @@ final class SessionTab: Identifiable {
         case .trustPrompt(let id, let host, let port, let keyType, let fingerprint, let kind):
             prompt = .trust(promptId: id, host: host, port: port, keyType: keyType, fingerprint: fingerprint, kind: kind)
         case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces, let message):
+            pendingSaveForMe = nil
             prompt = .credential(promptId: id, kind: kind, reason: reason, canSave: canSave,
                                  savingReplaces: savingReplaces, message: message)
         case .kbdInteractivePrompt(let id, let name, let instructions, let prompts):
@@ -321,12 +330,21 @@ final class SessionTab: Identifiable {
     }
 
     /// `nil` cancels, which ends the connection attempt.
-    func answerCredential(_ answer: CredentialAnswer?) {
+    /// With `saveForMe`, the sign-in is also kept for this member after the connection works.
+    func answerCredential(_ answer: CredentialAnswer?, saveForMe: CredentialInput? = nil) {
         guard case .credential(let id, _, _, _, _, _)? = prompt else { return }
         prompt = nil
+        pendingSaveForMe = answer == nil ? nil : saveForMe
         session?.answerCredential(promptId: id, answer: answer)
     }
 
+    /// Save for me, once the sign-in worked: a failed or rejected attempt keeps nothing.
+    private func commitSaveForMe() {
+        guard let input = pendingSaveForMe else { return }
+        pendingSaveForMe = nil
+        if let message = saveForMeHandler?(input) { notice = message }
+    }
+
     func answerKbd(_ answers: [String]?) {
         guard case .kbd(let id, _, _, _)? = prompt else { return }
         prompt = nil
diff --git a/app/HaloTests/MembersModelTests.swift b/app/HaloTests/MembersModelTests.swift
index ca196880075f720a3e58a598b3c9470eb4b130ad..30eb699a0454864156aa32e30a71fc85e60a5ba5 100644
--- a/app/HaloTests/MembersModelTests.swift
+++ b/app/HaloTests/MembersModelTests.swift
@@ -20,7 +20,11 @@ final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
 
     func add(userId: String, role: MemberRole, scope: CredentialScope) throws { try record("add \(userId) \(role) \(scope)") }
     func change(userId: String, role: MemberRole, scope: CredentialScope) throws { try record("change \(userId) \(role) \(scope)") }
-    func credentialSharing(credentialId: String) throws -> [String] { [] }
+    var holders: [String] = []
+    func credentialSharing(credentialId: String) throws -> [String] {
+        try record("sharing \(credentialId)")
+        return holders
+    }
     func credentials() throws -> [CredentialChoice] { [CredentialChoice(id: "c1", name: "Root")] }
     func leave() throws { try record("leave") }
     func list() throws -> MembersInfo { try record("list"); return info }
@@ -31,7 +35,9 @@ final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
         lock.withLock { _queries.append(query) }
         return candidates.filter { $0.username.hasPrefix(query) }
     }
-    func setCredentialSharing(credentialId: String, userIds: [String]) throws {}
+    func setCredentialSharing(credentialId: String, userIds: [String]) throws {
+        try record("share \(credentialId) \(userIds)")
+    }
     var qrMatches = true
     func verifyQr(payload: String) throws -> Bool {
         try record("verifyQr \(payload)")
diff --git a/app/HaloTests/SharedCredentialsTests.swift b/app/HaloTests/SharedCredentialsTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..6d93a5d205fa447374c282fd14141e3e23dfe33d
--- /dev/null
+++ b/app/HaloTests/SharedCredentialsTests.swift
@@ -0,0 +1,155 @@
+import XCTest
+@testable import Halo
+
+@MainActor
+final class SharedCredentialsTests: XCTestCase {
+    private func access(_ role: MemberRole, _ scope: CredentialScope, edit: Bool = true) -> VaultAccess {
+        VaultAccess(role: role, scope: scope, canEdit: edit, canCreateCredentials: scope == .all && edit)
+    }
+
+    // MARK: Save for me
+
+    func testSaveForMeIsOfferedOnlyToMembersWithoutEveryCredential() {
+        let password = CredentialPromptKind.usernamePassword(usernameHint: nil)
+        XCTAssertFalse(SaveForMe.isOffered(access: nil, kind: password), "not a shared vault")
+        XCTAssertFalse(SaveForMe.isOffered(access: access(.manager, .all), kind: password))
+        XCTAssertFalse(SaveForMe.isOffered(access: access(.editor, .all), kind: password))
+        XCTAssertTrue(SaveForMe.isOffered(access: access(.viewer, .none, edit: false), kind: password))
+        XCTAssertTrue(SaveForMe.isOffered(access: access(.editor, .selected(credentialIds: ["c"])), kind: password))
+        XCTAssertTrue(SaveForMe.isOffered(access: access(.viewer, .none, edit: false),
+                                          kind: .apiToken(idHint: nil)))
+        XCTAssertFalse(SaveForMe.isOffered(access: access(.viewer, .none, edit: false),
+                                           kind: .keyPassphrase(keyName: "k")))
+        XCTAssertFalse(SaveForMe.isOffered(access: access(.viewer, .none, edit: false),
+                                           kind: .passwordOnly(maxLen: nil)))
+    }
+
+    func testSaveToComputerNeedsWriteAccess() {
+        XCTAssertTrue(SaveForMe.offersSaveToComputer(canSave: true, access: nil))
+        XCTAssertTrue(SaveForMe.offersSaveToComputer(canSave: true, access: access(.editor, .all)))
+        XCTAssertFalse(SaveForMe.offersSaveToComputer(canSave: true, access: access(.viewer, .all, edit: false)))
+        XCTAssertFalse(SaveForMe.offersSaveToComputer(canSave: false, access: nil))
+    }
+
+    func testTheSavedSignInIsNamedForTheComputer() {
+        let password = SaveForMe.input(hostName: "web1", kind: .usernamePassword(usernameHint: nil),
+                                       username: "root", secret: "pw")
+        XCTAssertEqual(password, CredentialInput(name: "web1", username: "root", domain: nil,
+                                                 secret: .password(password: "pw")))
+        let token = SaveForMe.input(hostName: "pve", kind: .apiToken(idHint: nil), username: "u@pve!t", secret: "s")
+        XCTAssertEqual(token?.secret, .apiToken(secret: "s"))
+        XCTAssertNil(SaveForMe.input(hostName: "h", kind: .passwordOnly(maxLen: nil), username: "", secret: "x"))
+    }
+
+    func testSaveForMeWaitsForASuccessfulConnection() async throws {
+        let tab = SessionTab(hostId: "h1", endpointId: "e1", hostName: "web1", protocolTitle: "SSH",
+                             appearance: TerminalAppearance(model: nil))
+        var saved: [CredentialInput] = []
+        tab.saveForMeHandler = { saved.append($0); return nil }
+        let input = CredentialInput(name: "web1", username: "root", domain: nil, secret: .password(password: "pw"))
+        tab.apply(.credentialPrompt(promptId: 1, kind: .usernamePassword(usernameHint: nil), reason: .missing,
+                                    canSave: false, savingReplaces: false, message: nil))
+        tab.answerCredential(CredentialAnswer(username: "root", secret: "pw", save: false), saveForMe: input)
+        XCTAssertTrue(saved.isEmpty, "nothing is kept on submit")
+        tab.phase = .authenticating
+        XCTAssertTrue(saved.isEmpty)
+        tab.phase = .connected
+        XCTAssertEqual(saved, [input])
+        tab.phase = .reconnecting(attempt: 1, nextRetrySecs: 1)
+        tab.phase = .connected
+        XCTAssertEqual(saved.count, 1, "kept once")
+    }
+
+    func testARejectedSignInIsNotKept() {
+        let tab = SessionTab(hostId: "h1", endpointId: "e1", hostName: "web1", protocolTitle: "SSH",
+                             appearance: TerminalAppearance(model: nil))
+        var saved: [CredentialInput] = []
+        tab.saveForMeHandler = { saved.append($0); return nil }
+        let input = CredentialInput(name: "web1", username: "root", domain: nil, secret: .password(password: "bad"))
+        tab.apply(.credentialPrompt(promptId: 1, kind: .usernamePassword(usernameHint: nil), reason: .missing,
+                                    canSave: false, savingReplaces: false, message: nil))
+        tab.answerCredential(CredentialAnswer(username: "root", secret: "bad", save: false), saveForMe: input)
+        tab.apply(.credentialPrompt(promptId: 2, kind: .usernamePassword(usernameHint: nil), reason: .rejected,
+                                    canSave: false, savingReplaces: false, message: nil))
+        tab.phase = .connected
+        XCTAssertTrue(saved.isEmpty)
+    }
+
+    func testAFailedSaveBecomesANotice() {
+        let tab = SessionTab(hostId: "h1", endpointId: "e1", hostName: "web1", protocolTitle: "SSH",
+                             appearance: TerminalAppearance(model: nil))
+        tab.saveForMeHandler = { _ in "Your role doesn't allow this." }
+        let input = CredentialInput(name: "web1", username: "root", domain: nil, secret: .password(password: "pw"))
+        tab.apply(.credentialPrompt(promptId: 1, kind: .usernamePassword(usernameHint: nil), reason: .missing,
+                                    canSave: false, savingReplaces: false, message: nil))
+        tab.answerCredential(CredentialAnswer(username: "root", secret: "pw", save: false), saveForMe: input)
+        tab.phase = .connected
+        XCTAssertEqual(tab.notice, "Your role doesn't allow this.")
+    }
+
+    // MARK: Joining
+
+    func testTheSharerLineCarriesOnlyAKeyChangedWarning() {
+        var info = ServerVaultInfo(vaultId: "v", createdAt: 0, entryId: nil, sharedBy: nil, sharedById: nil,
+                                   sharedByTrust: nil)
+        XCTAssertNil(SharerSummary(info), "a vault the person made names no sharer")
+        info.sharedBy = "ada"
+        info.sharedById = "u1"
+        XCTAssertEqual(SharerSummary(info)?.line, "Shared by ada")
+        XCTAssertNil(SharerSummary(info)?.badge, "neutral until the vault is added")
+        info.sharedByTrust = .verified
+        XCTAssertNil(SharerSummary(info)?.badge, "unverified server data never shows Verified")
+        info.sharedByTrust = .new
+        XCTAssertNil(SharerSummary(info)?.badge)
+        info.sharedByTrust = .keyChanged
+        XCTAssertEqual(SharerSummary(info)?.badge, .keyChanged, "a warning is safe to show")
+        info.sharedBy = ""
+        XCTAssertNil(SharerSummary(info))
+    }
+
+    // MARK: Shared with
+
+    private func member(_ name: String, scope: CredentialScope, departed: Bool = false) -> MemberInfo {
+        MemberInfo(userId: "id-\(name)", username: name, role: .editor, scope: scope, trust: .new,
+                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: departed)
+    }
+
+    func testSharedWithListsAllAccessAndTheSelectedHolders() async throws {
+        let fake = FakeMembers()
+        fake.info = MembersInfo(members: [
+            member("ada", scope: .all), member("bea", scope: .selected(credentialIds: ["c1"])),
+            member("cy", scope: .selected(credentialIds: [])), member("dan", scope: .none),
+            member("eve", scope: .selected(credentialIds: ["c1"]), departed: true),
+        ], myRole: .manager, rotationDue: false, rotating: false)
+        fake.holders = ["id-bea", "id-eve", "id-dan"]
+        let model = CredentialSharingModel(members: fake, credentialId: "c1")
+        XCTAssertEqual(model.summary, "No one")
+        await model.load()
+        XCTAssertEqual(model.allAccess.map(\.username), ["ada"])
+        XCTAssertEqual(model.selectable.map(\.username), ["bea", "cy"], "None and departed members aren't listed")
+        XCTAssertEqual(model.shared, ["id-bea"])
+        XCTAssertEqual(model.summary, "All-access members, bea")
+        XCTAssertFalse(model.changed)
+        model.shared.insert("id-cy")
+        XCTAssertTrue(model.changed)
+        XCTAssertFalse(model.narrows)
+        XCTAssertEqual(model.summary, "All-access members, bea, cy")
+        model.shared.remove("id-bea")
+        XCTAssertTrue(model.narrows, "taking it away rotates keys")
+        let ok = await model.save()
+        XCTAssertTrue(ok)
+        XCTAssertEqual(fake.calls.last, "share c1 [\"id-cy\"]")
+        XCTAssertFalse(model.changed)
+    }
+
+    func testASharingErrorShowsItsMessage() async {
+        let fake = FakeMembers()
+        fake.failing = HaloError.Failed(kind: .notAllowed, message: "raw", retryable: false)
+        let model = CredentialSharingModel(members: fake, credentialId: "c1")
+        await model.load()
+        XCTAssertEqual(model.error, "Your role doesn't allow this.")
+        XCTAssertTrue(model.loaded)
+        let saved = await model.save()
+        XCTAssertFalse(saved)
+    }
+}
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 6d30b9f2a4df993bafdd7a77386e28e906cc5316..2f8724a6df494a21afdbce22150ea58eaff61fd8 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -46,6 +46,7 @@ use crate::registry::{VaultEntry, VaultRegistry};
 use crate::server_rotation::{Follow, TrustProblem};
 use crate::server_trust::{new_server_vault, refuses_vault, Fetched, StoredTrust, TrustCache};
 use crate::server_vault::{EngineHooks, ServerEngine};
+use crate::KeyTrust;
 
 /// The server-side record of `keys`' public halves, wrapped by placeholders:
 /// enough for the server to accept their genesis and list them.
@@ -273,6 +274,21 @@ pub struct ServerVaultInfo {
     pub created_at: i64,
     /// The registry entry syncing it on this device, if any.
     pub entry_id: Option<String>,
+    /// For a vault not on this device that someone shared with this user: the
+    /// username of the member who added them (the signer of their newest `add`
+    /// or `change` entry), else the vault's creator; the name this device pinned
+    /// for them if it has one, else the server's. Display data read from the
+    /// server's member list and unverified log; nothing is trusted until the
+    /// vault is added, which verifies the log and pins keys. `None` for the
+    /// user's own vaults, vaults already here, and when the server won't say.
+    pub shared_by: Option<String>,
+    /// The sharer's user id, when `shared_by` is set.
+    pub shared_by_id: Option<String>,
+    /// `Some(KeyChanged)` when this device pinned that person's keys and the pin shows a
+    /// change: a warning is safe to show on unverified data. `None` otherwise, including
+    /// for a person pinned and verified: the vault's log has not been checked yet, so no
+    /// trust badge may show until it is added.
+    pub shared_by_trust: Option<KeyTrust>,
 }
 
 /// An invite link's details (`GET /invite/{token}`).
@@ -1204,12 +1220,21 @@ impl ServerAccount {
             .shared
             .call(|api, access| async move { api.vaults(&access).await })?;
         let registry = self.shared.registry()?;
+        let me = self.shared.user_id();
         let mut out = Vec::new();
         for v in list.vaults {
+            let entry_id = registry.entry_for_vault(v.id)?.map(|e| e.id);
+            let sharer = match entry_id {
+                None if v.owner_id != me => self.sharer_of(v.id, v.owner_id, me),
+                _ => None,
+            };
             out.push(ServerVaultInfo {
                 vault_id: v.id.to_string(),
                 created_at: v.created_at,
-                entry_id: registry.entry_for_vault(v.id)?.map(|e| e.id),
+                entry_id,
+                shared_by: sharer.as_ref().map(|s| s.0.clone()),
+                shared_by_id: sharer.as_ref().map(|s| s.1.to_string()),
+                shared_by_trust: sharer.and_then(|s| s.2),
             });
         }
         Ok(out)
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
index 644ea27bebd513a3a685fa2fcbcdc0273d456d88..e6d5059bb9101dcccd4c218de4b2974752e39b0d 100644
--- a/crates/ffi/src/server_members.rs
+++ b/crates/ffi/src/server_members.rs
@@ -196,7 +196,7 @@ pub(crate) fn public_of(keys: &PublicKeys) -> UserPublicKeys {
     }
 }
 
-fn trust_of(pin: Option<&Pin>) -> KeyTrust {
+pub(crate) fn trust_of(pin: Option<&Pin>) -> KeyTrust {
     match pin {
         Some(p) if p.changed.is_some() => KeyTrust::KeyChanged,
         Some(p) if p.verified => KeyTrust::Verified,
diff --git a/crates/ffi/src/server_members_tests.rs b/crates/ffi/src/server_members_tests.rs
index 129e1e3b8ad78d3e538981c7426ac126d50f8c83..df85754a1f9e6c8e60f2cc7414afa3b0792fbb52 100644
--- a/crates/ffi/src/server_members_tests.rs
+++ b/crates/ffi/src/server_members_tests.rs
@@ -675,3 +675,136 @@ fn a_widening_seen_first_by_list_pulls_the_hidden_credential() {
     });
     assert_eq!(cy_core.status().unwrap().unreadable, 0);
 }
+
+#[test]
+fn the_vault_list_says_who_shared_a_vault_and_what_is_known_of_them() {
+    let t = trio();
+    let ada_id = Trio::id(&t.ada);
+    // Nothing shared yet: bob sees no vaults, and ada's own vault names no sharer.
+    t.bob.unlock_key_pair("pw".into()).unwrap();
+    assert!(t.bob.list_vaults().unwrap().is_empty());
+    let own = t.ada.list_vaults().unwrap();
+    assert_eq!(own.len(), 1);
+    assert_eq!(
+        (
+            own[0].shared_by.clone(),
+            own[0].shared_by_id.clone(),
+            own[0].shared_by_trust
+        ),
+        (None, None, None)
+    );
+
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    let listed = t.bob.list_vaults().unwrap();
+    assert_eq!(listed.len(), 1);
+    assert_eq!(listed[0].entry_id, None);
+    assert_eq!(listed[0].shared_by.as_deref(), Some("ada"));
+    assert_eq!(listed[0].shared_by_id.as_deref(), Some(ada_id.as_str()));
+    assert_eq!(
+        listed[0].shared_by_trust, None,
+        "nothing looks verified before the vault is added"
+    );
+
+    // Once the vault is on this device it isn't "shared" any more in the list.
+    t.bob.attach_vault(t.entry.id.clone()).unwrap();
+    let after = t.bob.list_vaults().unwrap();
+    assert!(after[0].entry_id.is_some());
+    assert_eq!(after[0].shared_by, None);
+}
+
+#[test]
+fn the_sharer_is_whoever_signed_my_add_not_always_the_creator() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
+    let bob_entry = t.bob.attach_vault(t.entry.id.clone()).unwrap();
+    let bob_m = t.bob.vault_members(bob_entry.id).unwrap();
+    bob_m.search_users("cy".into()).unwrap();
+    bob_m
+        .add(Trio::id(&t.cy), MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    t.cy.unlock_key_pair("pw".into()).unwrap();
+    let listed = t.cy.list_vaults().unwrap();
+    assert_eq!(listed.len(), 1);
+    assert_eq!(listed[0].shared_by.as_deref(), Some("bob"));
+    assert_eq!(
+        listed[0].shared_by_id.as_deref(),
+        Some(Trio::id(&t.bob).as_str())
+    );
+}
+
+fn fake_keys(byte: u8) -> halo_vault_log::PublicKeys {
+    halo_vault_log::PublicKeys {
+        x25519: [byte; 32],
+        ed25519: [byte.wrapping_add(1); 32],
+    }
+}
+
+fn pin_ada_as(t: &Trio, name: &str, keys: halo_vault_log::PublicKeys) {
+    let mut seen = BTreeMap::new();
+    seen.insert(t.ada.user_id(), keys);
+    let mut names = HashMap::new();
+    names.insert(t.ada.user_id(), name.to_owned());
+    t.bob.pins().unwrap().observe_all(&seen, &names).unwrap();
+}
+
+#[test]
+fn a_verified_sharer_shows_no_trust_before_the_vault_is_added() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    t.bob.unlock_key_pair("pw".into()).unwrap();
+    pin_ada_as(&t, "ada-as-pinned", fake_keys(1));
+    t.bob
+        .pins()
+        .unwrap()
+        .set_verified(t.ada.user_id(), true)
+        .unwrap();
+    let listed = t.bob.list_vaults().unwrap();
+    assert_eq!(
+        listed[0].shared_by.as_deref(),
+        Some("ada-as-pinned"),
+        "the pinned name wins over the server's"
+    );
+    assert_eq!(
+        listed[0].shared_by_trust, None,
+        "verified is never shown here"
+    );
+}
+
+#[test]
+fn a_changed_pin_of_the_sharer_is_a_key_changed_warning() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    t.bob.unlock_key_pair("pw".into()).unwrap();
+    pin_ada_as(&t, "ada", fake_keys(1));
+    pin_ada_as(&t, "ada", fake_keys(7));
+    let listed = t.bob.list_vaults().unwrap();
+    assert_eq!(listed[0].shared_by.as_deref(), Some("ada"));
+    assert_eq!(listed[0].shared_by_trust, Some(KeyTrust::KeyChanged));
+}
+
+#[test]
+fn the_sharer_falls_back_to_the_creator_without_a_log_and_to_nobody_on_a_bad_one() {
+    use crate::server_trust::pick_sharer;
+    use halo_server_api::Blob;
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
+        .unwrap();
+    let (ada, bob) = (t.ada.user_id(), t.bob.user_id());
+    let vault: Uuid = t.entry.id.parse().unwrap();
+    let log = t
+        .bob
+        .call(|api, access| async move { api.log(&access, vault, None).await })
+        .unwrap()
+        .entries;
+    assert_eq!(pick_sharer(bob, ada, Some(log.clone())), Some(ada));
+    // The creator signed the genesis only, so a user without an entry falls back to them too.
+    let cy = t.cy.user_id();
+    assert_eq!(pick_sharer(cy, ada, Some(log)), Some(ada));
+    // The log couldn't be fetched: the creator, from the vault summary.
+    assert_eq!(pick_sharer(bob, ada, None), Some(ada));
+    // Bytes that aren't entries say nothing.
+    assert_eq!(pick_sharer(bob, ada, Some(vec![Blob(vec![1, 2, 3])])), None);
+}
diff --git a/crates/ffi/src/server_trust.rs b/crates/ffi/src/server_trust.rs
index 07b58b40d11ca70cef45dd2a115719ecebdf32c7..98ca773ecf50b0962b30cf7fc78dcfa3d4e39c36 100644
--- a/crates/ffi/src/server_trust.rs
+++ b/crates/ffi/src/server_trust.rs
@@ -76,6 +76,7 @@ use uuid::Uuid;
 use crate::error::{ErrorKind, HaloError};
 use crate::halo_core::HaloCore;
 use crate::server_account::{from_client, ServerAccount};
+use crate::KeyTrust;
 
 /// Meta key: the verified log, each entry as `len (u32 BE) ‖ bytes`.
 pub(crate) const META_SERVER_LOG: &str = "server_log";
@@ -756,14 +757,75 @@ pub(crate) struct Fetched {
     pub cache: TrustCache,
 }
 
-fn decode_entries(blobs: Vec<Blob>) -> Result<Vec<LogEntry>, HaloError> {
+pub(crate) fn decode_entries(blobs: Vec<Blob>) -> Result<Vec<LogEntry>, HaloError> {
     blobs
         .into_iter()
         .map(|b| LogEntry::from_bytes(b.as_bytes()).map_err(log_error))
         .collect()
 }
 
+/// Who signed the newest `add` or `change` of `me` in a vault's log, for "Shared by":
+/// `log` is the unverified entries, or `None` when they couldn't be fetched (then the
+/// vault's creator, the one name the server's summary gives). Entries that don't decode
+/// say nothing (`None`), and a log without an entry for `me` falls back to the creator.
+pub(crate) fn pick_sharer(me: Uuid, owner: Uuid, log: Option<Vec<Blob>>) -> Option<Uuid> {
+    use halo_vault_log::EntryBody;
+    let Some(blobs) = log else {
+        return Some(owner);
+    };
+    let entries = decode_entries(blobs).ok()?;
+    Some(
+        entries
+            .iter()
+            .rev()
+            .find(|e| {
+                matches!(e.body(),
+                    EntryBody::Add { user, .. } | EntryBody::Change { user, .. } if *user == me)
+            })
+            .map_or(owner, |e| e.signer()),
+    )
+}
+
 impl ServerAccount {
+    /// Who shared `vault` with `me`, for the "Vault from <host>" list, from the server's
+    /// member list and unverified log: `(name, user id, trust)`. Display data only, so the
+    /// trust is `Some(KeyChanged)` when this device's pin of that person shows a change and
+    /// `None` otherwise: nothing may look verified before the vault's log has been checked.
+    /// A name this device pinned wins over the server's. Best effort: any failure is `None`.
+    pub(crate) fn sharer_of(
+        &self,
+        vault: Uuid,
+        owner: Uuid,
+        me: Uuid,
+    ) -> Option<(String, Uuid, Option<KeyTrust>)> {
+        let members = self
+            .call(|api, access| async move { api.members(&access, vault).await })
+            .ok()?;
+        let log = self
+            .call(|api, access| async move { api.log(&access, vault, None).await })
+            .ok()
+            .map(|log| log.entries);
+        let signer = pick_sharer(me, owner, log)?;
+        let pin = self.pins().ok()?.get(signer).ok()?;
+        let name = pin
+            .as_ref()
+            .and_then(|p| p.username.clone())
+            .filter(|n| !n.is_empty())
+            .or_else(|| {
+                members
+                    .members
+                    .iter()
+                    .find(|m| m.user_id == signer)
+                    .map(|m| m.username.clone())
+                    .filter(|n| !n.is_empty())
+            })?;
+        let trust = match crate::server_members::trust_of(pin.as_ref()) {
+            KeyTrust::KeyChanged => Some(KeyTrust::KeyChanged),
+            KeyTrust::New | KeyTrust::Verified => None,
+        };
+        Some((name, signer, trust))
+    }
+
     pub(crate) fn pins(&self) -> Result<PinStore, HaloError> {
         Ok(PinStore::new(self.registry()?.root(), &self.account_id()))
     }
diff --git a/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt b/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
index bed872e3ec3b62f329a674034d638e270fd12424..3ad87c842bbc48e048b25fe3b8808f7194b7836a 100644
--- a/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
+++ b/docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
@@ -183,3 +183,24 @@
 10711: public enum MemberRole: Equatable, Hashable { case viewer; case editor; case manager }
 12517: public enum TrustProblem: Equatable, Hashable { case keyChanged(username: String); case logMismatch;
           case keysMismatch }
+#
+# --- Added by P4 task 4: "Shared by" in "Vault from <host>..." ---
+# ServerVaultInfo (record; three optional fields appended; Swift memberwise init gains them, in this order):
+#   public struct ServerVaultInfo: Equatable, Hashable {
+#       vaultId: String; createdAt: Int64; entryId: String?;
+#       sharedBy: String?; sharedById: String?; sharedByTrust: KeyTrust? }
+# - Set by ServerAccount.listVaults() only for a vault that is NOT on this device (entryId == nil) and that the user
+#   did not create. sharedBy is the username of the signer of the user's newest `add` or `change` entry in the
+#   (unverified) membership log, else the vault's creator; the name is the pinned one, else the one from
+#   GET /vaults/{v}/members. All three are nil for the user's own vaults, vaults already here, and when the
+#   server can't say (best effort; listVaults still succeeds). No server or wire change: it reads the two existing
+#   GET endpoints (members and log) that any member may call.
+# - Display data only; nothing is trusted until attachVault verifies the log and pins keys. sharedBy is the name this
+#   device pinned for that person if it has one, else the server's. sharedByTrust is .keyChanged ONLY when this
+#   device pinned that person's keys and the pin shows a change (a warning is safe to show on unverified data);
+#   it is nil otherwise, including for a person pinned and verified: the app must not show Verified or New before
+#   the vault is added. attachVault itself throws .keyChanged for a changed key.
+# - If the log can't be fetched the creator is named; if the entries don't decode, or the member list can't be
+#   fetched, all three fields are nil.
+# - Cost: two extra requests per not-yet-added shared vault, each time the list is loaded. Call it from a
+#   background task, as before.
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Credentials/CredentialEditor.swift app/Halo/Library/LibraryStore.swift app/Halo/Server/CredentialSharingSection.swift app/Halo/Server/MembersModel.swift app/Halo/Server/ServerSignInSheet.swift app/Halo/Sessions/SaveForMe.swift app/Halo/Sessions/SessionPromptSheet.swift app/Halo/Sessions/SessionStore.swift app/Halo/Sessions/SessionTab.swift app/HaloTests/MembersModelTests.swift app/HaloTests/SharedCredentialsTests.swift crates/ffi/src/server_account.rs crates/ffi/src/server_members.rs crates/ffi/src/server_members_tests.rs crates/ffi/src/server_trust.rs docs/superpowers/plans/2026-11-09-halo-ffi-shared-swift-api.txt
git commit -m "$(cat <<'MSG'
feat(app): share credentials, Save for me, and "Shared by" when joining

Credential editor: Managers of a shared vault get a "Shared with" line
(All-access members plus the Selected members holding the credential) and a
sheet that ticks Selected members and calls setCredentialSharing; un-sharing
says it rotates keys. Connect prompt: a Save for me switch appears in shared
vaults for members who don't hold every credential (and on username/password
and API token prompts), and "Save to this computer" is hidden for Viewers. The
sign-in is kept with saveForMe after the connection succeeds, not on submit, so
a rejected password is never stored; a rejected retry or a closed session drops
it. "Vault from host..." shows "Shared by name" with a trust badge.

FFI: ServerVaultInfo gains sharedBy, sharedById and sharedByTrust, filled by
listVaults for shared vaults not yet on this device. The sharer is the signer of
the user's newest add or change entry in the unverified log (else the creator),
named from the members endpoint; no server or wire change. Five Rust tests cover
it, including a changed pin and the fallbacks. The Swift API record is appended.

Deviation: "Shared by" is display data from the unverified log. It never
shows Verified (a pinned sharer's own username is used); the only badge
before the vault is attached is a Key changed warning.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 5: test(app): add the shared-vault UI story against test-halo-server

**Files:**
- Modify `app/Halo/Server/MembersSheet.swift`
- Modify `app/Halo/Settings/SettingsView.swift`
- Modify `app/HaloUITests/ServerFlowTests.swift`
- Create `app/HaloUITests/SharedVaultFlowTests.swift`

**Interfaces:**
- Consumes: every identifier above; `test-halo-server`'s `ada`, `bea` (passphrase `halo-test-passphrase`) and its code port; `test-sshd` when running.
- Produces: `app/HaloUITests/SharedVaultFlowTests.swift`; `signInToHaloServer(user:)` and `setUpOrUnlockKeyPair(passphrase:)` take parameters (defaults keep the old behaviour); Members… in Settings (`settingsMembers`); identifiers moved from a `Section` to its header so row identifiers stay reachable; the whole search-result row taps.

**Tests:** The iPhone story, one launch after another: ada sets up a key pair, creates a vault with a computer and adds bea as Viewer with scope None; bea joins from "Vault from host…" ("Shared by ada"), sees View only with New Computer and New Folder disabled, connects with Save for me (when `test-sshd` runs) and sees it under My saved sign-ins; ada removes bea; bea's vault shows Access removed. Whole iPhone suite: 26 run, 19 passed, 7 skipped, 0 failed.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Server/MembersSheet.swift b/app/Halo/Server/MembersSheet.swift
index c03a4bdfcede0179253e11ca5c48c6fdcb2431ca..895914b5cfc21d618c322e8afe10c989900a3510 100644
--- a/app/Halo/Server/MembersSheet.swift
+++ b/app/Halo/Server/MembersSheet.swift
@@ -66,7 +66,7 @@ private struct MembersContent: View {
                     .foregroundStyle(.red)
                     .accessibilityIdentifier("membersError")
             }
-            Section("Members") {
+            Section {
                 if !model.loaded {
                     ProgressView()
                 }
@@ -79,9 +79,11 @@ private struct MembersContent: View {
                     Button("Add Member…", systemImage: "person.badge.plus") { adding = true }
                         .accessibilityIdentifier("addMember")
                 }
+            } header: {
+                // Not on the Section: an identifier there replaces every row's own.
+                Text("Members").accessibilityIdentifier("membersList")
             }
-            .accessibilityIdentifier("membersList")
-            Section("My saved sign-ins") {
+            Section {
                 if savedSignIns.isEmpty {
                     Text("None. A sign-in saved for one computer appears here.")
                         .font(.caption)
@@ -99,8 +101,9 @@ private struct MembersContent: View {
                             .accessibilityIdentifier("deleteSavedSignIn-\(saved.hostName)")
                     }
                 }
+            } header: {
+                Text("My saved sign-ins").accessibilityIdentifier("savedSignIns")
             }
-            .accessibilityIdentifier("savedSignIns")
             Section {
                 Button("Leave Vault…", role: .destructive) { leaving = true }
                     .accessibilityIdentifier("leaveVault")
@@ -276,6 +279,8 @@ struct AddMemberSheet: View {
                                         .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
                                     if picked?.userId == candidate.userId { Image(systemName: "checkmark") }
                                 }
+                                // The whole row taps, not just its text.
+                                .contentShape(Rectangle())
                             }
                             .buttonStyle(.plain)
                             .accessibilityIdentifier("memberResult-\(candidate.username)")
diff --git a/app/Halo/Settings/SettingsView.swift b/app/Halo/Settings/SettingsView.swift
index bad29afbe0a23985dcd7aaa5ae7b3081d6ae3e2a..a1e77ba6a0b9ae2fb423a47471130e75710e660e 100644
--- a/app/Halo/Settings/SettingsView.swift
+++ b/app/Halo/Settings/SettingsView.swift
@@ -9,6 +9,7 @@ struct SettingsView: View {
     @State private var quarantineURL: URL?
     @State private var diagnosticsURL: URL?
     @State private var error: String?
+    @State private var membersOf: VaultStore?
     @AppStorage(SessionStore.confirmCloseKey) private var confirmClose = true
 
     private var vault: VaultStore? { store.vault(vaultId) }
@@ -34,6 +35,11 @@ struct SettingsView: View {
                         // No passphrase of its own: the account's key pair opens it.
                         Text("\(vault?.name ?? "This vault") opens with your Halo passphrase for \(server.host).")
                             .foregroundStyle(.secondary)
+                        // Also in the vault header's menu; a header's menu is hard to reach on iPhone.
+                        if let vault, vaultUnlocked {
+                            Button("Members…", systemImage: "person.2") { membersOf = vault }
+                                .accessibilityIdentifier("settingsMembers")
+                        }
                     } else {
                         NavigationLink("Change Passphrase") { ChangePassphraseView(vaultId: vaultId) }
                             .disabled(!vaultUnlocked)
@@ -100,6 +106,9 @@ struct SettingsView: View {
                 vaultId = store.settingsVaultId ?? store.focusedVault?.id ?? store.vaults.first?.id
                 store.settingsVaultId = nil
             }
+            .sheet(item: $membersOf) { vault in
+                if let server = store.server(of: vault) { MembersSheet(vault: vault, server: server) }
+            }
             .onChange(of: vaultId) { quarantineURL = nil }
             .onChange(of: autoLock) { _, new in store.autoLock.timeoutSeconds = new }
         }
diff --git a/app/HaloUITests/ServerFlowTests.swift b/app/HaloUITests/ServerFlowTests.swift
index 9a6deea4512b06247dc966d6150548ecefaa2cab..3e57ec6e3cba6dfefbeb3f40cc16a4f04dc361bb 100644
--- a/app/HaloUITests/ServerFlowTests.swift
+++ b/app/HaloUITests/ServerFlowTests.swift
@@ -97,7 +97,7 @@ extension XCUIApplication {
 
     /// The Server… sheet's sign-in form, filled for `test-halo-server` (links and Sign In
     /// Again prefill the address and username).
-    func signInToHaloServer() {
+    func signInToHaloServer(user name: String = TestServer.haloServerUser) {
         let url = textFields["serverURL"]
         XCTAssertTrue(url.waitForExistence(timeout: 10), debugDescription)
         if (url.value as? String) != TestServer.haloServerURL {
@@ -105,8 +105,8 @@ extension XCUIApplication {
         }
         XCTAssertTrue(element("serverPlainHttpWarning").waitForExistence(timeout: 5), "http:// on 127.0.0.1 warns")
         let user = textFields["serverUsername"]
-        if (user.value as? String) != TestServer.haloServerUser {
-            user.tap(); user.typeText(TestServer.haloServerUser)
+        if (user.value as? String) != name {
+            user.tap(); user.typeText(name)
         }
         let password = secureTextFields["serverPassword"]
         password.tap(); password.typeText(TestServer.haloServerPassword)
@@ -117,15 +117,15 @@ extension XCUIApplication {
 
     /// The first device sets the key pair up (passphrase, then its Recovery Key); a later
     /// one, or a run after an earlier test set it up, unlocks it.
-    func setUpOrUnlockKeyPair() {
+    func setUpOrUnlockKeyPair(passphrase: String = TestServer.haloServerPassphrase) {
         let setup = secureTextFields["passphrase"]
         let unlock = secureTextFields["serverPassphrase"]
         let deadline = Date().addingTimeInterval(30)
         while !setup.exists && !unlock.exists && Date() < deadline { _ = setup.waitForExistence(timeout: 1) }
         if setup.exists {
-            setup.tap(); setup.typeText(TestServer.haloServerPassphrase)
+            setup.tap(); setup.typeText(passphrase)
             let confirm = secureTextFields["confirmPassphrase"]
-            confirm.tap(); confirm.typeText(TestServer.haloServerPassphrase)
+            confirm.tap(); confirm.typeText(passphrase)
             buttons["create"].tap()
             let code = staticTexts["recoveryCode"]
             if code.waitForExistence(timeout: 30) {
@@ -137,7 +137,7 @@ extension XCUIApplication {
             // Another device finished first: the passphrase screen follows.
         }
         XCTAssertTrue(unlock.waitForExistence(timeout: 10), debugDescription)
-        unlock.tap(); unlock.typeText(TestServer.haloServerPassphrase)
+        unlock.tap(); unlock.typeText(passphrase)
         buttons["serverUnlock"].tap()
         XCTAssertTrue(unlock.waitForNonExistence(timeout: 30), debugDescription)
     }
diff --git a/app/HaloUITests/SharedVaultFlowTests.swift b/app/HaloUITests/SharedVaultFlowTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..f599782f2640a305fc4ce2cc32743a14d22a3683
--- /dev/null
+++ b/app/HaloUITests/SharedVaultFlowTests.swift
@@ -0,0 +1,188 @@
+import XCTest
+
+/// Shared server vaults (slice 3 spec §7), against `test-halo-server` (skipped without it):
+/// ada, who has no key pair yet, sets one up through the app, makes a vault with a computer and
+/// shares it with bea as a Viewer with no credentials. bea (a fresh data folder, her seeded key
+/// pair) adds it from "Vault from host…", sees it View only, and connecting asks for a sign-in
+/// with Save for me (when `test-sshd` is running too). ada removes bea; bea's next launch shows
+/// "Access removed". One launch after another, as one XCUITest run drives one simulator.
+final class SharedVaultFlowTests: XCTestCase {
+    #if os(iOS)
+    private static let beaPassphrase = "halo-test-passphrase"
+
+    /// Settings ▸ Members… (a section header's context menu isn't reachable on iPhone).
+    @MainActor
+    private func openMembers(in app: XCUIApplication) {
+        app.buttons["settingsButton"].tap()
+        let members = app.buttons["settingsMembers"]
+        members.scrollIntoView(in: app)
+        XCTAssertTrue(members.waitForExistence(timeout: 10), app.debugDescription)
+        members.tap()
+        XCTAssertTrue(app.element("membersList").waitForExistence(timeout: 30), app.debugDescription)
+    }
+
+    /// Closes the Members sheet and Settings.
+    @MainActor
+    private func closeMembers(in app: XCUIApplication) {
+        app.buttons["membersDone"].tap()
+        let done = app.buttons["settingsDone"]
+        XCTAssertTrue(done.waitForExistence(timeout: 5))
+        done.tap()
+    }
+
+    /// A computer at 127.0.0.1 whose SSH connection uses port 2222 (`test-sshd`).
+    @MainActor
+    private func addSshComputer(_ name: String, in app: XCUIApplication) {
+        app.addComputer(name, address: "127.0.0.1")
+        let row = app.buttons["node-\(name)"]
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+        guard TestServer.isRunning else { return }
+        row.swipeLeft()
+        app.buttons["edit-\(name)"].tap()
+        let sshLink = app.buttons["link-SSH (default)"]
+        sshLink.scrollIntoView(in: app)
+        sshLink.tap()
+        let port = app.textFields["input-port"]
+        XCTAssertTrue(port.waitForExistence(timeout: 5))
+        port.tap()
+        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "2222")
+        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
+        other?.tap()
+        other?.typeText("\n")
+        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+    }
+
+    @MainActor
+    func testAViewerJoinsASharedVaultIsRemovedAndSeesAccessRemoved() throws {
+        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
+        let tag = Int.random(in: 1000...9999)
+        let vaultName = "Shared \(tag)"
+        let computer = "web\(tag)"
+        let adaData = "uitest-\(UUID().uuidString)"
+        let beaData = "uitest-\(UUID().uuidString)"
+
+        // ada: key pair, a server vault with a computer, then bea added as Viewer with scope None.
+        let ada = XCUIApplication.launchedForServer(dataName: adaData, reset: true)
+        ada.buttons["signInToServer"].tap()
+        ada.signInToHaloServer()
+        ada.setUpOrUnlockKeyPair()
+        let name = ada.textFields["newServerVaultName"]
+        XCTAssertTrue(name.waitForExistence(timeout: 20), ada.debugDescription)
+        name.tap(); name.typeText(vaultName)
+        ada.buttons["createServerVault"].tap()
+        let adaHeader = ada.element("vaultHeader-\(vaultName)")
+        XCTAssertTrue(adaHeader.waitForExistence(timeout: 20), ada.debugDescription)
+        addSshComputer(computer, in: ada)
+        XCTAssertTrue(adaHeader.waitForLabel(containing: "Synced", timeout: 30), adaHeader.label)
+
+        openMembers(in: ada)
+        // The list loads from the server after the sheet opens; Managers then get Add Member….
+        XCTAssertTrue(ada.element("member-ada").waitForExistence(timeout: 30), ada.debugDescription)
+        let addMember = ada.buttons["addMember"]
+        XCTAssertTrue(addMember.waitForExistence(timeout: 10), ada.debugDescription)
+        addMember.tap()
+        let search = ada.textFields["memberSearch"]
+        XCTAssertTrue(search.waitForExistence(timeout: 10), ada.debugDescription)
+        search.tap(); search.typeText("bea")
+        let result = ada.element("memberResult-bea")
+        XCTAssertTrue(result.waitForExistence(timeout: 20), ada.debugDescription)
+        result.tap()
+        // Role Viewer and scope No credentials are the defaults.
+        XCTAssertTrue(ada.element("memberRole").waitForExistence(timeout: 5))
+        XCTAssertTrue(ada.element("memberScope").exists)
+        ada.buttons["memberAddConfirm"].tap()
+        XCTAssertTrue(ada.element("member-bea").waitForExistence(timeout: 60), ada.debugDescription)
+        closeMembers(in: ada)
+        ada.terminate()
+
+        // bea: signs in with her seeded key pair, adds the vault shared by ada.
+        let bea = XCUIApplication.launchedForServer(dataName: beaData, reset: true)
+        bea.buttons["signInToServer"].tap()
+        bea.signInToHaloServer(user: "bea")
+        bea.setUpOrUnlockKeyPair(passphrase: Self.beaPassphrase)
+        let add = bea.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'")).firstMatch
+        XCTAssertTrue(add.waitForExistence(timeout: 30), bea.debugDescription)
+        let sharedBy = bea.element(String(add.identifier.replacingOccurrences(of: "addServerVault-", with: "sharedBy-")))
+        XCTAssertTrue(sharedBy.waitForExistence(timeout: 10), bea.debugDescription)
+        XCTAssertTrue(sharedBy.label.contains("Shared by ada"), sharedBy.label)
+        add.tap()
+        bea.buttons["serverVaultsDone"].tap()
+        let beaHeader = bea.element("vaultHeader-\(vaultName)")
+        XCTAssertTrue(beaHeader.waitForExistence(timeout: 30), bea.debugDescription)
+        XCTAssertTrue(bea.buttons["node-\(computer)"].waitForExistence(timeout: 30), bea.debugDescription)
+
+        // View only: the badge shows and nothing can be added.
+        XCTAssertTrue(beaHeader.waitForLabel(containing: "View only", timeout: 30), beaHeader.label)
+        bea.element("addMenu").tap()
+        let newComputer = bea.element("newComputer")
+        XCTAssertTrue(newComputer.waitForExistence(timeout: 5))
+        XCTAssertFalse(newComputer.isEnabled, "a Viewer can't add computers")
+        XCTAssertFalse(bea.element("newFolder").isEnabled)
+        bea.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.9)).tap()
+
+        // Connecting: no credential bea can read, so the prompt offers Save for me (not Save to
+        // this computer, which a Viewer can't).
+        if TestServer.isRunning {
+            bea.buttons["node-\(computer)"].tap()
+            let trust = bea.buttons["trustConnect"]
+            XCTAssertTrue(trust.waitForExistence(timeout: 10), bea.debugDescription)
+            trust.tap()
+            let user = bea.textFields["promptUser"]
+            XCTAssertTrue(user.waitForExistence(timeout: 10))
+            XCTAssertTrue(bea.switches["promptSaveForMe"].exists, "Save for me is offered")
+            XCTAssertFalse(bea.switches["promptSave"].exists, "a Viewer can't save to the computer")
+            user.tap(); user.typeText("halo")
+            let secret = bea.secureTextFields["promptSecret"]
+            secret.tap(); secret.typeText("halo-test")
+            let toggle = bea.switches["promptSaveForMe"]
+            toggle.switches.firstMatch.tap()
+            XCTAssertEqual(toggle.value as? String, "1", "Save for me should be on")
+            bea.buttons["promptConnect"].tap()
+            waitUntilConnected(computer, in: bea)
+            bea.buttons["backToTree"].tap()
+            // It is kept once the connection worked: listed under My saved sign-ins.
+            XCTAssertTrue(bea.buttons["sessionsPill"].waitForExistence(timeout: 5))
+            openMembers(in: bea)
+            let saved = bea.buttons["deleteSavedSignIn-\(computer)"]
+            saved.scrollIntoView(in: bea)
+            XCTAssertTrue(saved.waitForExistence(timeout: 10), bea.debugDescription)
+            closeMembers(in: bea)
+        }
+        bea.terminate()
+
+        // ada again: signs in again and removes bea.
+        let ada2 = XCUIApplication.launchedForServer(dataName: adaData, reset: false)
+        let again = ada2.buttons["lockSignInAgain-127.0.0.1"]
+        XCTAssertTrue(again.waitForExistence(timeout: 20), ada2.debugDescription)
+        again.tap()
+        ada2.signInToHaloServer()
+        ada2.setUpOrUnlockKeyPair()
+        XCTAssertTrue(ada2.buttons["node-\(computer)"].waitForExistence(timeout: 30), ada2.debugDescription)
+        openMembers(in: ada2)
+        XCTAssertTrue(ada2.element("member-bea").waitForExistence(timeout: 30), ada2.debugDescription)
+        ada2.element("memberActions-bea").tap()
+        let remove = ada2.element("memberRemove-bea")
+        XCTAssertTrue(remove.waitForExistence(timeout: 5), ada2.debugDescription)
+        remove.tap()
+        let confirm = ada2.buttons["memberRemoveConfirm"].firstMatch
+        XCTAssertTrue(confirm.waitForExistence(timeout: 5), ada2.debugDescription)
+        confirm.tap()
+        XCTAssertTrue(ada2.element("member-bea").waitForNonExistence(timeout: 60), ada2.debugDescription)
+        closeMembers(in: ada2)
+        ada2.terminate()
+
+        // bea again: signs in again; the vault says her access was removed.
+        let bea2 = XCUIApplication.launchedForServer(dataName: beaData, reset: false)
+        let beaAgain = bea2.buttons["lockSignInAgain-127.0.0.1"]
+        XCTAssertTrue(beaAgain.waitForExistence(timeout: 20), bea2.debugDescription)
+        beaAgain.tap()
+        bea2.signInToHaloServer(user: "bea")
+        bea2.setUpOrUnlockKeyPair(passphrase: Self.beaPassphrase)
+        XCTAssertTrue(bea2.element("vaultGone-\(vaultName)").waitForExistence(timeout: 60), bea2.debugDescription)
+        XCTAssertTrue(bea2.buttons["removeGoneVault-\(vaultName)"].exists)
+    }
+    #endif
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A app/Halo/Server/MembersSheet.swift app/Halo/Settings/SettingsView.swift app/HaloUITests/ServerFlowTests.swift app/HaloUITests/SharedVaultFlowTests.swift
git commit -m "$(cat <<'MSG'
test(app): add the shared-vault UI story against test-halo-server

SharedVaultFlowTests runs one launch after another on one simulator: ada, who
has no key pair, sets one up through the app, creates a server vault with a
computer and adds bea as Viewer with no credentials; bea (fresh data folder,
her seeded key pair) adds the vault from "Vault from host...", which shows
"Shared by ada", sees View only with New Computer and New Folder disabled, and
connecting (with test-sshd running) offers Save for me and not Save to this
computer, then lists the sign-in under My saved sign-ins; ada signs in again
and removes bea; bea's next launch shows "Access removed". The server-flow
helpers take a user name and key pair passphrase.

Fixes found by the test: an accessibilityIdentifier on a Section replaced every
row's own in the Members sheet (moved to the section headers); the search
result row only tapped on its text (now the whole row); Members... is also in
Settings, because a section header's context menu can't be reached on iPhone.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```
