# Halo Server LDAP / AD — Plan L4: the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** slice 4 in Halo's SwiftUI app, on the Rust from Plans L1–L3:
- the directory statuses and the group-grant notices;
- the two-step sign-in and in-app two-factor setup for directory accounts;
- the Server Account sheet for directory accounts;
- Directory groups in a vault's Members;
- an iPhone UI story against `test-halo-server`.

**Architecture:**
- **Listener methods:** `ServerBridge` gains `groupRulesRemovedByAdmin`, `groupGrantsProgress`, `groupGrantRefused` and `membersLeftGroups`.
  - Each is hopped to the main actor.
  - Progress calls are numbered on the callback thread, so an older one can't override a newer one.
  - `VaultStore` keeps the group notices (at most 10) and the "Adding *n* members from groups…" banner. The banner clears on lock, sign-out and sync.
- **Sign-in:** a testable `ServerSignInModel` (`@MainActor @Observable`) drives the sign-in sheet over a two-call backend protocol:
  - form → code;
  - form → Set Up Two-Factor (QR, secret, code) → signed in;
  - a wrong code keeps the step; expiry returns to the form;
  - directory down → Try Again.
- **Members:** `DirectoryGroupsModel` adds the rules list, Add Group Rule (live group search, role, scope with the shared `CredentialChecklist`) and Remove. Members show "via *groups*", and editing a rule-managed member by hand warns first.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, XCTest and XCUITest; XcodeGen; the XCFramework built from Plan L3's result (UniFFI). No Rust changes.

**Spec:** `docs/superpowers/specs/2026-11-10-halo-server-ldap-design.md`, §7.2, §8 and the App row of §9.2. The Swift contract is `docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt`, from Plan L3 Task 5; Task 1 corrects one line of it.

**Builds on:** Plans L1, L2 and L3, applied in that order. The app doesn't compile at L3's result, because `ServerAccountListener` gained required methods and `signInToServer` changed its return type; Task 1 fixes that.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/ldap-l4`, one task per commit, with the app gate passing after each.
- macOS `HaloTests` totals after each task: 338, 349, 359 and 359 (10 skipped each time, for other test servers).
- **iPhone UI suite (`HaloUITests`) with `test-halo-server` running:** 27 run, 14 passed, 13 skipped (other test servers, or the iPad sidebar), 0 failed.
- The new directory story passes against a freshly started server.
- An independent reviewer read each task. Its findings were fixed inside the task:
  - the adding banner could stick after a lock or with callbacks out of order;
  - the existing UI sign-in helper broke with the two-step sign-in; running the UI tests then caught a form that never rendered;
  - Add Group Rule could be submitted twice;
  - the story didn't force the enrolment path.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. No API newer than those SDKs and nothing deprecated: warnings fail the gate. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **XCFramework:** build it once before Task 1, from the repository root with `CARGO_TARGET_DIR` unset: `scripts/build-xcframework.sh`. `app/Generated` is not committed. No task changes `crates/`.
- **App gate** (every task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Neither build may print `warning:` or `error:` lines from `app/Halo/`. SwiftTerm's "missing creator for mutated node" and AppIntents' "Metadata extraction skipped" come from Xcode and don't count.
- **UI tests** (Tasks 2 and 4): start a FRESH `test-halo-server` first (`cargo run -p halo-server-testserver` in the background, with `HALO_LDAP_BIND_PASSWORD` unset), and stop it afterwards; stop only servers you started.

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

  Never run two `xcodebuild test` runs on one simulator at once. Every sign-in to `test-halo-server` needs a fresh code from its code port. The directory story needs a server on which `dana` hasn't enrolled yet.
- **Test data:** DEBUG builds keep `-HaloTestDataName`, `-HaloResetData` and `-HaloNoKeychain`. Unit tests use `EphemeralKeyStore` and fresh temp roots.
- **Blocking calls:** every `ServerAccount`, `VaultMembers` and `signInToServer` / `enrolTotpOnServer` call runs off the main actor; listener callbacks never call them inline.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

These are recorded in the spec's change log when the slice is finished.

- **The code field appears only after the server asks for a code**, for every account (§7.2). The UI tests' sign-in helper submits first, then types the code.
- **Group notices** (§7.2): "Adding *n* members from groups…" (a banner), "*user*: *reason*" for a refused grant, "*a*, *b* no longer have access through their groups." and "An administrator removed the group rules for *x*." A vault keeps at most 10 of them.
- **Editing a rule-managed member by hand** asks first: "Editing by hand stops their groups from managing them." (corrected in the Swift record).
- **The UI story** checks the Server Account sheet once dana has the vault, since Settings needs one. It adds the vault from the sign-in sheet's vault list.

## File Structure

| File | Responsibility |
|---|---|
| `app/Halo/Core/{ServerStore,AppStore,VaultStore}.swift` | Listener methods, notices, banner, sign-in plumbing |
| `app/Halo/Server/{ServerBanners,ServerStatusSummary}.swift` | Notices and the "Can't reach the directory" status |
| `app/Halo/Server/ServerSignInModel.swift` | The sign-in and enrolment state machine |
| `app/Halo/Server/{ServerSignInSheet,ServerAccountSheet}.swift` | Sign-in and Set Up Two-Factor; directory account note |
| `app/Halo/Server/DirectoryGroupsModel.swift` | Group rules model |
| `app/Halo/Server/{MembersModel,MembersSheet}.swift` | Directory groups section, Add Group Rule, "via", hand-edit warning |
| `app/HaloTests/*` | Unit tests |
| `app/HaloUITests/{UITestSupport,ServerFlowTests,DirectoryFlowTests}.swift` | Code port helper, sign-in helper, the story |

## Tasks

### Task 1: feat(app): follow directory statuses and group-grant notices

**Draft commit:** `fe5873a` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `app/Halo/Core/AppStore.swift`
- Modify `app/Halo/Core/HaloError+Presentation.swift`
- Modify `app/Halo/Core/ServerStore.swift`
- Modify `app/Halo/Core/VaultStore.swift`
- Modify `app/Halo/Server/CredentialSharingSection.swift`
- Modify `app/Halo/Server/ServerBanners.swift`
- Modify `app/Halo/Server/ServerSignInSheet.swift`
- Modify `app/Halo/Server/ServerStatusSummary.swift`
- Modify `app/HaloTests/MembersModelTests.swift`
- Modify `app/HaloTests/ServerStatusTests.swift`
- Modify `app/HaloTests/SharedCredentialsTests.swift`
- Modify `app/HaloTests/SharedVaultStateTests.swift`
- Modify `docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt`

**Interfaces:**
- `ServerBridge` implements the four new listener methods; `SharedVaultNotice` gains `.addingFromGroups`, `.grantRefused`, `.leftGroups`, `.rulesRemovedByAdmin`; `ServerStatus.directoryUnavailable` reads "Can't reach the directory"; `signInMessage(_:host:)` for `ErrorKind.directoryUnavailable`; `signInToServer` adapted (two-step cases surface a temporary error until Task 2). The Swift record's hand-edit line is corrected.

**Tests:** Bridge forwarding and progress ordering; banner lifecycle (0 clears it, lock and sign-out clear it, older updates ignored); notices (dedup, cap, dismissal, wording); status summary; a refused grant reloads members.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index cb6952d9acf9ab4ea35fcd7f1234f827d4aeadc3..d7a83b48bc6b07c28c6090aebe2d815ba9693ccd 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -704,7 +704,13 @@ final class AppStore {
         guard let registry else { throw Self.noRegistry }
         let request = ServerSignIn(url: url, username: username, password: password, totp: totp,
                                    deviceName: DeviceIdentity.name, platform: DeviceIdentity.platform)
-        let signedIn = try await Task.detached { try registry.signInToServer(request: request) }.value
+        let outcome = try await Task.detached { try registry.signInToServer(request: request) }.value
+        // Task 2 of plan L4 replaces this with the code and enrolment steps.
+        let signedIn: ServerSignedIn
+        switch outcome {
+        case .signedIn(let value): signedIn = value
+        case .totpRequired, .totpEnrolment: throw Self.signInStepUnsupported
+        }
         let accountId = signedIn.account.info().accountId
         do {
             try keyStore.save(key: Data(signedIn.refreshToken.utf8), account: VaultKeyAccount.refreshToken(accountId))
@@ -1025,6 +1031,11 @@ final class AppStore {
     private static let busyError = HaloError.Failed(
         kind: .unexpected, message: "Halo is busy. Try again in a moment.", retryable: true)
 
+    /// Temporary (plan L4 task 2 adds the steps): sign-in needs an authenticator code or setup.
+    private static let signInStepUnsupported = HaloError.Failed(
+        kind: .signInFailed, message: "This account needs a two-factor step that this version of Halo can't show yet.",
+        retryable: false)
+
     private static let noRegistry = HaloError.Failed(
         kind: .unexpected, message: "Halo couldn't open its list of vaults.", retryable: false)
 
@@ -1045,9 +1056,11 @@ final class AppStore {
         // again and calls back, so the notice returns until the copy is removed.
         server.onVaultGone = { [weak self] entry in self?.vault(entry)?.gone = true }
         // An attached vault's name arrives with its first pull.
-        server.onVaultStatusChange = { [weak self] entry in
-            guard let self, let vault = self.vault(entry) else { return }
+        server.onVaultStatusChange = { [weak self, weak server] entry in
+            guard let self, let server, let vault = self.vault(entry) else { return }
             self.adoptName(of: vault)
+            // A pass is over once the vault synced: never leave "Adding…" up.
+            if server.vaultStatuses[entry] == .synced { vault.clearGroupGrantsProgress() }
         }
         server.onMembersChanged = { [weak self, weak server] entry in
             guard let self, let server, let vault = self.vault(entry) else { return }
@@ -1062,9 +1075,33 @@ final class AppStore {
         server.onMembersRemovedByAdmin = { [weak self] entry, names in
             self?.vault(entry)?.membersRemovedByAdmin(names)
         }
+        server.onGroupRulesRemovedByAdmin = { [weak self] entry, names in
+            self?.vault(entry)?.groupRulesRemovedByAdmin(names)
+        }
+        server.onGroupGrantsProgress = { [weak self] entry, adding, sequence in
+            self?.vault(entry)?.groupGrantsProgress(adding: adding, sequence: sequence)
+        }
+        server.onGroupGrantRefused = { [weak self, weak server] entry, username, reason in
+            guard let self, let server, let vault = self.vault(entry) else { return }
+            Task {
+                await self.noteGroupGrantRefused(vault, username: username, reason: reason) {
+                    await server.membersInfo(entryId: vault.id)
+                }
+            }
+        }
+        server.onMembersLeftGroups = { [weak self] entry, names in
+            self?.vault(entry)?.membersLeftGroups(names)
+        }
         return server
     }
 
+    /// A refused group grant: the notice, then the member list is read again.
+    func noteGroupGrantRefused(_ vault: VaultStore, username: String, reason: String,
+                               fetch: @escaping () async -> MembersInfo?) async {
+        vault.groupGrantRefused(username: username, reason: reason)
+        await refreshMembers(of: vault, fetch: fetch)
+    }
+
     /// Reads a shared vault's member list and updates its role, rotation state and notices.
     /// Only the newest request of a vault is applied: a slow earlier answer can't undo a later one.
     /// `afterEvent` marks Rust's `membersChanged` (a verified refetch), which survives being
diff --git a/app/Halo/Core/HaloError+Presentation.swift b/app/Halo/Core/HaloError+Presentation.swift
index 628d892f74ec4f913d02d79f1cd54c06c3a72cfa..b7d4393a71e14c95113cfd8c9c89408ccf5f99d1 100644
--- a/app/Halo/Core/HaloError+Presentation.swift
+++ b/app/Halo/Core/HaloError+Presentation.swift
@@ -42,6 +42,15 @@ extension HaloError {
     }
 }
 
+/// A sign-in or enrolment failure for the sheet: a directory that can't be reached names the
+/// server and offers another try; the credentials weren't rejected.
+func signInMessage(_ error: Error, host: String) -> String {
+    if let halo = error as? HaloError, halo.kind == .directoryUnavailable {
+        return "\(host) can't reach its directory. Try again later."
+    }
+    return presentableMessage(error)
+}
+
 /// A user-presentable message for any error thrown while talking to the core or Keychain.
 func presentableMessage(_ error: Error) -> String {
     if let halo = error as? HaloError {
diff --git a/app/Halo/Core/ServerStore.swift b/app/Halo/Core/ServerStore.swift
index 351ce3f66cf27f939b7460fb27d1b9876b99ccc6..35a7327b497cd1fe63dbccbcbeefe30effed083f 100644
--- a/app/Halo/Core/ServerStore.swift
+++ b/app/Halo/Core/ServerStore.swift
@@ -13,6 +13,7 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
     /// Guards `saving`.
     private let lock = NSLock()
     private var saving = true
+    private var progressSequence: UInt64 = 0
     private let onStatus: @Sendable () -> Void
     private let onVaultStatus: @Sendable (String) -> Void
     private let onVaultGone: @Sendable (String) -> Void
@@ -21,6 +22,10 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
     private let onTrustProblem: @Sendable (String, TrustProblem) -> Void
     private let onForbidden: @Sendable (String, String) -> Void
     private let onAdminRemoved: @Sendable (String, [String]) -> Void
+    private let onGroupRulesRemoved: @Sendable (String, [String]) -> Void
+    private let onGroupGrantsProgress: @Sendable (String, UInt32, UInt64) -> Void
+    private let onGroupGrantRefused: @Sendable (String, String, String) -> Void
+    private let onLeftGroups: @Sendable (String, [String]) -> Void
 
     init(keyStore: VaultKeyStore, onStatus: @escaping @Sendable () -> Void,
          onVaultStatus: @escaping @Sendable (String) -> Void, onVaultGone: @escaping @Sendable (String) -> Void,
@@ -28,7 +33,11 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
          onRotation: @escaping @Sendable (String, UInt32, UInt32) -> Void = { _, _, _ in },
          onTrustProblem: @escaping @Sendable (String, TrustProblem) -> Void = { _, _ in },
          onForbidden: @escaping @Sendable (String, String) -> Void = { _, _ in },
-         onAdminRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in }) {
+         onAdminRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
+         onGroupRulesRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
+         onGroupGrantsProgress: @escaping @Sendable (String, UInt32, UInt64) -> Void = { _, _, _ in },
+         onGroupGrantRefused: @escaping @Sendable (String, String, String) -> Void = { _, _, _ in },
+         onLeftGroups: @escaping @Sendable (String, [String]) -> Void = { _, _ in }) {
         self.keyStore = keyStore
         self.onStatus = onStatus
         self.onVaultStatus = onVaultStatus
@@ -38,6 +47,10 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
         self.onTrustProblem = onTrustProblem
         self.onForbidden = onForbidden
         self.onAdminRemoved = onAdminRemoved
+        self.onGroupRulesRemoved = onGroupRulesRemoved
+        self.onGroupGrantsProgress = onGroupGrantsProgress
+        self.onGroupGrantRefused = onGroupGrantRefused
+        self.onLeftGroups = onLeftGroups
     }
 
     /// True only once stored: Rust keeps the new token unused until then and asks again.
@@ -64,6 +77,19 @@ final class ServerBridge: ServerAccountListener, @unchecked Sendable {
     func vaultTrustProblem(entryId: String, problem: TrustProblem) { onTrustProblem(entryId, problem) }
     func recordForbidden(entryId: String, recordId: String) { onForbidden(entryId, recordId) }
     func membersRemovedByAdmin(entryId: String, usernames: [String]) { onAdminRemoved(entryId, usernames) }
+    func groupRulesRemovedByAdmin(entryId: String, groupNames: [String]) { onGroupRulesRemoved(entryId, groupNames) }
+    func groupGrantsProgress(entryId: String, adding: UInt32) {
+        // Numbered here, on the callback thread, before the hop to the main actor.
+        let sequence = lock.withLock { () -> UInt64 in
+            progressSequence += 1
+            return progressSequence
+        }
+        onGroupGrantsProgress(entryId, adding, sequence)
+    }
+    func groupGrantRefused(entryId: String, username: String, reason: String) {
+        onGroupGrantRefused(entryId, username, reason)
+    }
+    func membersLeftGroups(entryId: String, usernames: [String]) { onLeftGroups(entryId, usernames) }
 }
 
 /// One server account (one per server): its sign-in state, its sync status and its
@@ -101,6 +127,12 @@ final class ServerStore: Identifiable {
     @ObservationIgnored var onRecordForbidden: ((String) -> Void)?
     /// This device signed the removal of members a server administrator cut off (usernames).
     @ObservationIgnored var onMembersRemovedByAdmin: ((String, [String]) -> Void)?
+    /// Directory groups (slice 4): rules an administrator deleted (group names), people still to
+    /// add, a refused grant (username, reason), members the directory cut off (usernames).
+    @ObservationIgnored var onGroupRulesRemovedByAdmin: ((String, [String]) -> Void)?
+    @ObservationIgnored var onGroupGrantsProgress: ((String, UInt32, UInt64) -> Void)?
+    @ObservationIgnored var onGroupGrantRefused: ((String, String, String) -> Void)?
+    @ObservationIgnored var onMembersLeftGroups: ((String, [String]) -> Void)?
 
     /// Sets the listener first, as `resume` and token rotation need it.
     init(account: ServerAccount, keyStore: VaultKeyStore, passphrases: PassphraseSchedule) {
@@ -126,6 +158,18 @@ final class ServerStore: Identifiable {
             onForbidden: { [weak self] entry, _ in Task { @MainActor in self?.onRecordForbidden?(entry) } },
             onAdminRemoved: { [weak self] entry, names in
                 Task { @MainActor in self?.onMembersRemovedByAdmin?(entry, names) }
+            },
+            onGroupRulesRemoved: { [weak self] entry, names in
+                Task { @MainActor in self?.onGroupRulesRemovedByAdmin?(entry, names) }
+            },
+            onGroupGrantsProgress: { [weak self] entry, adding, sequence in
+                Task { @MainActor in self?.onGroupGrantsProgress?(entry, adding, sequence) }
+            },
+            onGroupGrantRefused: { [weak self] entry, username, reason in
+                Task { @MainActor in self?.onGroupGrantRefused?(entry, username, reason) }
+            },
+            onLeftGroups: { [weak self] entry, names in
+                Task { @MainActor in self?.onMembersLeftGroups?(entry, names) }
             }
         )
         self.bridge = bridge
diff --git a/app/Halo/Core/VaultStore.swift b/app/Halo/Core/VaultStore.swift
index 7e0a0ccc57b44b1ea825c215be8eac64b5a5698a..c77669e50a68800c707a5ee80961b9d903c3a8a8 100644
--- a/app/Halo/Core/VaultStore.swift
+++ b/app/Halo/Core/VaultStore.swift
@@ -104,6 +104,14 @@ final class VaultStore: Identifiable {
     /// Members a server administrator cut off whose removal this device signed (§5.4), until
     /// dismissed: "<name> was removed by the server administrator".
     private(set) var adminRemovals: [String] = []
+    /// People still to add from directory groups (`groupGrantsProgress`); 0 once the pass is done.
+    private(set) var groupGrantsAdding: UInt32 = 0
+    @ObservationIgnored private var lastGrantSequence: UInt64 = 0
+    /// The most notices kept; the oldest are dropped.
+    static let groupNoticeLimit = 10
+    /// Dismissible directory-group notices (refused grants, departures, rules removed by an
+    /// administrator), oldest first; an identical notice is kept once.
+    private(set) var groupNotices: [SharedVaultNotice] = []
 
     /// Nil when the database couldn't be opened (`phase` is `.failed`).
     @ObservationIgnored private(set) var core: HaloCore?
@@ -175,6 +183,8 @@ final class VaultStore: Identifiable {
         // Before `phase` changes, so the library made for it already knows its role.
         access = next == .unlocked ? core.access() : nil
         if next != .unlocked {
+            // A locked or signed-out vault runs no pass: the banner must not outlive it.
+            groupGrantsAdding = 0
             rotation = nil
             rotationDue = false
         }
@@ -246,11 +256,53 @@ final class VaultStore: Identifiable {
         }
     }
 
-    /// Dismisses a banner the person may dismiss (a refused edit, a removal by the administrator).
+    /// `groupGrantsProgress`: people still to add from directory groups; 0 clears the banner.
+    /// `sequence` is assigned by the bridge in callback order: an update older than the last
+    /// applied one (callbacks hop to the main actor out of order) is ignored.
+    func groupGrantsProgress(adding: UInt32, sequence: UInt64? = nil) {
+        if let sequence {
+            guard sequence > lastGrantSequence else { return }
+            lastGrantSequence = sequence
+        }
+        groupGrantsAdding = adding
+    }
+
+    /// The vault synced after a pass (level-triggered): the banner can't stay up.
+    func clearGroupGrantsProgress() { groupGrantsAdding = 0 }
+
+    /// `groupGrantRefused`: a pending grant this device wouldn't sign (username "" for the
+    /// "...and n more" summary).
+    func groupGrantRefused(username: String, reason: String) {
+        addGroupNotice(.grantRefused(username: username, reason: reason))
+    }
+
+    /// `membersLeftGroups`: the rotation removed members the directory cut off. One notice per call.
+    func membersLeftGroups(_ usernames: [String]) {
+        guard !usernames.isEmpty else { return }
+        addGroupNotice(.leftGroups(usernames: usernames))
+    }
+
+    /// `groupRulesRemovedByAdmin`: this device signed the removal of rules an administrator deleted.
+    func groupRulesRemovedByAdmin(_ groupNames: [String]) {
+        guard !groupNames.isEmpty else { return }
+        addGroupNotice(.rulesRemovedByAdmin(groupNames: groupNames))
+    }
+
+    private func addGroupNotice(_ notice: SharedVaultNotice) {
+        guard !groupNotices.contains(notice) else { return }
+        groupNotices.append(notice)
+        if groupNotices.count > Self.groupNoticeLimit {
+            groupNotices.removeFirst(groupNotices.count - Self.groupNoticeLimit)
+        }
+    }
+
+    /// Dismisses a banner the person may dismiss (a refused edit, a removal by the administrator,
+    /// a directory-group notice).
     func dismiss(_ notice: SharedVaultNotice) {
         switch notice {
         case .noPermission: permissionNotice = false
         case .removedByAdmin(let username): adminRemovals.removeAll { $0 == username }
+        case .grantRefused, .leftGroups, .rulesRemovedByAdmin: groupNotices.removeAll { $0 == notice }
         default: break
         }
     }
@@ -263,6 +315,8 @@ final class VaultStore: Identifiable {
         if let trustProblem { notices.append(.trust(trustProblem, vault: name)) }
         if permissionNotice { notices.append(.noPermission) }
         notices += adminRemovals.map { .removedByAdmin(username: $0) }
+        if groupGrantsAdding > 0 { notices.append(.addingFromGroups(count: groupGrantsAdding)) }
+        notices += groupNotices
         return notices
     }
 
@@ -523,6 +577,14 @@ enum SharedVaultNotice: Equatable {
     case noPermission
     /// A Manager's device signed the removal of a member a server administrator cut off.
     case removedByAdmin(username: String)
+    /// A Manager's device is adding people the vault's group rules admit (quiet, not dismissible).
+    case addingFromGroups(count: UInt32)
+    /// A pending group grant this device refused; the username is empty for the "...and n more" line.
+    case grantRefused(username: String, reason: String)
+    /// Members the directory cut off, removed by this device's rotation.
+    case leftGroups(usernames: [String])
+    /// Rules the server's administrator deleted; this device signed their removal.
+    case rulesRemovedByAdmin(groupNames: [String])
 
     var title: String {
         switch self {
@@ -531,6 +593,12 @@ enum SharedVaultNotice: Equatable {
         case .trust(let problem, let vault): SharedVaultWording.message(for: problem, vault: vault).title
         case .noPermission: "You no longer have permission to edit this"
         case .removedByAdmin(let username): "\(username) was removed by the server administrator"
+        case .addingFromGroups(let count): "Adding \(count) \(count == 1 ? "member" : "members") from groups…"
+        case .grantRefused(let username, let reason): username.isEmpty ? reason : "\(username): \(reason)"
+        case .leftGroups(let usernames):
+            "\(usernames.joined(separator: ", ")) no longer \(usernames.count == 1 ? "has" : "have") access through their groups."
+        case .rulesRemovedByAdmin(let groupNames):
+            "An administrator removed the group rules for \(groupNames.joined(separator: ", "))."
         }
     }
 
@@ -543,6 +611,7 @@ enum SharedVaultNotice: Equatable {
         case .noPermission: "Your change was undone. Ask a Manager if you need to edit here."
         case .removedByAdmin:
             "Halo signed the removal for this vault and changed its keys. Ask your server's admin if this is unexpected."
+        case .addingFromGroups, .grantRefused, .leftGroups, .rulesRemovedByAdmin: nil
         }
     }
 
@@ -555,7 +624,7 @@ enum SharedVaultNotice: Equatable {
     /// The person can dismiss it.
     var isDismissible: Bool {
         switch self {
-        case .noPermission, .removedByAdmin: true
+        case .noPermission, .removedByAdmin, .grantRefused, .leftGroups, .rulesRemovedByAdmin: true
         default: false
         }
     }
@@ -569,6 +638,10 @@ enum SharedVaultNotice: Equatable {
         case .trust(.keysMismatch, _): "trustKeysMismatch"
         case .noPermission: "noPermission"
         case .removedByAdmin(let username): "removedByAdmin-\(username)"
+        case .addingFromGroups: "addingFromGroups"
+        case .grantRefused(let username, let reason): "grantRefused-\(username)-\(reason)"
+        case .leftGroups(let usernames): "leftGroups-\(usernames.joined(separator: ","))"
+        case .rulesRemovedByAdmin(let groupNames): "rulesRemovedByAdmin-\(groupNames.joined(separator: ","))"
         }
     }
 }
diff --git a/app/Halo/Server/CredentialSharingSection.swift b/app/Halo/Server/CredentialSharingSection.swift
index 8818d77a3a451658deb3d9a87e980aed6c157f11..bed28f3f30b4a11e0a35f44189106a26b08b0920 100644
--- a/app/Halo/Server/CredentialSharingSection.swift
+++ b/app/Halo/Server/CredentialSharingSection.swift
@@ -64,6 +64,12 @@ private final class NoMembers: VaultMembersProtocol, @unchecked Sendable {
     func searchUsers(query: String) throws -> [UserCandidate] { throw Self.refused }
     func setCredentialSharing(credentialId: String, userIds: [String]) throws { throw Self.refused }
     func verifyQr(payload: String) throws -> Bool { throw Self.refused }
+    func rules() throws -> [GroupRuleInfo] { throw Self.refused }
+    func searchGroups(query: String) throws -> [DirectoryGroupInfo] { throw Self.refused }
+    func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope) throws -> String {
+        throw Self.refused
+    }
+    func removeRule(ruleId: String) throws { throw Self.refused }
 }
 
 private struct CredentialSharingSheet: View {
diff --git a/app/Halo/Server/ServerBanners.swift b/app/Halo/Server/ServerBanners.swift
index 027942c364e87bd9a149ea29fe186ef111c5fc27..a4562872f728573e911a208ab16ed0fd78371868 100644
--- a/app/Halo/Server/ServerBanners.swift
+++ b/app/Halo/Server/ServerBanners.swift
@@ -87,7 +87,9 @@ struct SharedVaultNoticeRow: View {
         case .rotationPending: "clock.badge.exclamationmark"
         case .trust: "exclamationmark.shield"
         case .noPermission: "lock"
-        case .removedByAdmin: "person.crop.circle.badge.minus"
+        case .removedByAdmin, .leftGroups, .rulesRemovedByAdmin: "person.crop.circle.badge.minus"
+        case .addingFromGroups: "person.2"
+        case .grantRefused: "exclamationmark.circle"
         }
     }
 
@@ -96,7 +98,8 @@ struct SharedVaultNoticeRow: View {
         case .updatingKeys: .secondary
         case .rotationPending, .noPermission: .orange
         case .trust: .red
-        case .removedByAdmin: .secondary
+        case .removedByAdmin, .addingFromGroups, .leftGroups, .rulesRemovedByAdmin: .secondary
+        case .grantRefused: .orange
         }
     }
 }
diff --git a/app/Halo/Server/ServerSignInSheet.swift b/app/Halo/Server/ServerSignInSheet.swift
index 325c6609342cc54bbf19d9b9aa16819106523bec..8ab4cc7636e19862f84de234301c6096766a6c93 100644
--- a/app/Halo/Server/ServerSignInSheet.swift
+++ b/app/Halo/Server/ServerSignInSheet.swift
@@ -266,7 +266,7 @@ struct ServerSignInForm: View {
                 onSignedIn(server, hasKeyPair)
             } catch {
                 code = ""
-                self.error = presentableMessage(error)
+                self.error = signInMessage(error, host: URL(string: address)?.host() ?? address)
             }
         }
     }
diff --git a/app/Halo/Server/ServerStatusSummary.swift b/app/Halo/Server/ServerStatusSummary.swift
index fa71074038d9dd68ce65161b891faaacfc160ddf..15809dbb203e234e196ebb8e8dd60aa0542e5858 100644
--- a/app/Halo/Server/ServerStatusSummary.swift
+++ b/app/Halo/Server/ServerStatusSummary.swift
@@ -19,6 +19,8 @@ struct ServerStatusSummary: Equatable {
             self.init("Syncing", "arrow.triangle.2.circlepath", .working)
         case .offline(let host):
             self.init("Can't reach \(host)", "wifi.slash", .attention)
+        case .directoryUnavailable:
+            self.init("Can't reach the directory", "person.2.slash", .attention)
         case .signedOut:
             self.init("Signed out", "person.crop.circle.badge.xmark", .problem, needsSignIn: true)
         case .updateRequired:
diff --git a/app/HaloTests/MembersModelTests.swift b/app/HaloTests/MembersModelTests.swift
index 30eb699a0454864156aa32e30a71fc85e60a5ba5..b1f67bba9902053833baf78fdfe26ec3ee667bba 100644
--- a/app/HaloTests/MembersModelTests.swift
+++ b/app/HaloTests/MembersModelTests.swift
@@ -38,6 +38,18 @@ final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
     func setCredentialSharing(credentialId: String, userIds: [String]) throws {
         try record("share \(credentialId) \(userIds)")
     }
+    var groupRules: [GroupRuleInfo] = []
+    var groups: [DirectoryGroupInfo] = []
+    func rules() throws -> [GroupRuleInfo] { try record("rules"); return groupRules }
+    func searchGroups(query: String) throws -> [DirectoryGroupInfo] {
+        try record("searchGroups \(query)")
+        return groups.filter { $0.name.hasPrefix(query) }
+    }
+    func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope) throws -> String {
+        try record("addRule \(groupName) \(role) \(scope)")
+        return "rule-1"
+    }
+    func removeRule(ruleId: String) throws { try record("removeRule \(ruleId)") }
     var qrMatches = true
     func verifyQr(payload: String) throws -> Bool {
         try record("verifyQr \(payload)")
@@ -52,7 +64,7 @@ final class MembersModelTests: XCTestCase {
     private func member(_ name: String, role: MemberRole = .viewer, scope: CredentialScope = .none,
                         trust: KeyTrust = .new, me: Bool = false, departed: Bool = false) -> MemberInfo {
         MemberInfo(userId: "id-\(name)", username: name, role: role, scope: scope, trust: trust,
-                   fingerprint: fp, isMe: me, departed: departed)
+                   fingerprint: fp, isMe: me, departed: departed, viaGroups: [])
     }
 
     func testScopeSummaryText() {
diff --git a/app/HaloTests/ServerStatusTests.swift b/app/HaloTests/ServerStatusTests.swift
index 17f5cb5175cbe7ce85c0a204bdf28ed8803109dd..ace8dd89f38a2f88e57347f06d78d70f23e99bfb 100644
--- a/app/HaloTests/ServerStatusTests.swift
+++ b/app/HaloTests/ServerStatusTests.swift
@@ -12,12 +12,24 @@ final class ServerStatusTests: XCTestCase {
         XCTAssertEqual(ServerStatusSummary(.signedOut)?.title, "Signed out")
         XCTAssertEqual(ServerStatusSummary(.signedOut)?.needsSignIn, true)
         XCTAssertEqual(ServerStatusSummary(.synced)?.needsSignIn, false)
+        XCTAssertEqual(ServerStatusSummary(.directoryUnavailable(host: "halo.example.com"))?.title,
+                       "Can't reach the directory")
+        XCTAssertEqual(ServerStatusSummary(.directoryUnavailable(host: "halo.example.com"))?.needsSignIn, false,
+                       "never a sign-in prompt")
         XCTAssertEqual(ServerStatusSummary(.updateRequired)?.title, "Update Halo to keep syncing")
         XCTAssertEqual(ServerStatusSummary(.error(message: "The Keychain refused the sign-in."))?.title,
                        "The Keychain refused the sign-in.")
         XCTAssertEqual(ServerStatusSummary(.error(message: "x"))?.tone, .problem)
     }
 
+    func testADirectoryThatCantBeReachedAtSignInNamesTheServer() {
+        let down = HaloError.Failed(kind: .directoryUnavailable, message: "x", retryable: true)
+        XCTAssertEqual(signInMessage(down, host: "halo.example.com"),
+                       "halo.example.com can't reach its directory. Try again later.")
+        let wrong = HaloError.Failed(kind: .signInFailed, message: "Wrong password.", retryable: false)
+        XCTAssertEqual(signInMessage(wrong, host: "halo.example.com"), "Wrong password.")
+    }
+
     func testTheKindShowsInTheHeader() {
         XCTAssertEqual(VaultKindLabel.symbol(.server(url: "https://halo.example.com", accountId: "u")), "server.rack")
         XCTAssertEqual(VaultKindLabel.name(.server(url: "https://halo.example.com:8443", accountId: "u")),
diff --git a/app/HaloTests/SharedCredentialsTests.swift b/app/HaloTests/SharedCredentialsTests.swift
index 4fcc098729b5e7dd622dea5e0f82dbf76e8edb9e..ec59c1999fcff63a248b7fa1bfd2971022580618 100644
--- a/app/HaloTests/SharedCredentialsTests.swift
+++ b/app/HaloTests/SharedCredentialsTests.swift
@@ -112,7 +112,7 @@ final class SharedCredentialsTests: XCTestCase {
 
     private func member(_ name: String, scope: CredentialScope, departed: Bool = false) -> MemberInfo {
         MemberInfo(userId: "id-\(name)", username: name, role: .editor, scope: scope, trust: .new,
-                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: departed)
+                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: departed, viaGroups: [])
     }
 
     func testSharedWithListsAllAccessAndTheSelectedHolders() async throws {
diff --git a/app/HaloTests/SharedVaultStateTests.swift b/app/HaloTests/SharedVaultStateTests.swift
index 2e34c47f90ed6706dc37d98ffbada9cfeadf80e5..8f4c5bb6f14797cf2b0f755e81c2ed2e88f79bc3 100644
--- a/app/HaloTests/SharedVaultStateTests.swift
+++ b/app/HaloTests/SharedVaultStateTests.swift
@@ -52,6 +52,134 @@ final class SharedVaultStateTests: XCTestCase {
         wait(for: [members, rotation, trust, forbidden, adminRemoved], timeout: 5)
     }
 
+    func testTheBridgeForwardsTheFourGroupCallbacks() {
+        let rules = expectation(description: "rules")
+        let progress = expectation(description: "progress")
+        let refused = expectation(description: "refused")
+        let left = expectation(description: "left")
+        let bridge = ServerBridge(
+            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
+            onGroupRulesRemoved: { entry, names in
+                XCTAssertEqual([entry] + names, ["e1", "ops", "dev"])
+                rules.fulfill()
+            },
+            onGroupGrantsProgress: { entry, adding, sequence in
+                XCTAssertEqual([entry, "\(adding)", "\(sequence)"], ["e1", "3", "1"])
+                progress.fulfill()
+            },
+            onGroupGrantRefused: { entry, username, reason in
+                XCTAssertEqual([entry, username, reason], ["e1", "dana", "No."])
+                refused.fulfill()
+            },
+            onLeftGroups: { entry, names in
+                XCTAssertEqual([entry] + names, ["e1", "a", "b"])
+                left.fulfill()
+            })
+        bridge.groupRulesRemovedByAdmin(entryId: "e1", groupNames: ["ops", "dev"])
+        bridge.groupGrantsProgress(entryId: "e1", adding: 3)
+        bridge.groupGrantRefused(entryId: "e1", username: "dana", reason: "No.")
+        bridge.membersLeftGroups(entryId: "e1", usernames: ["a", "b"])
+        wait(for: [rules, progress, refused, left], timeout: 5)
+    }
+
+    // MARK: Directory group notices
+
+    func testGroupGrantProgressShowsAQuietBannerAndZeroClearsIt() async throws {
+        let vault = try await localVault()
+        vault.groupGrantsProgress(adding: 3)
+        XCTAssertEqual(vault.sharedNotices, [.addingFromGroups(count: 3)])
+        XCTAssertEqual(vault.sharedNotices.first?.title, "Adding 3 members from groups…")
+        XCTAssertEqual(vault.sharedNotices.first?.isDismissible, false)
+        XCTAssertEqual(vault.sharedNotices.first?.isBlocking, false)
+        vault.groupGrantsProgress(adding: 1)
+        XCTAssertEqual(vault.sharedNotices.first?.title, "Adding 1 member from groups…")
+        vault.groupGrantsProgress(adding: 0)
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    func testLockingOrSigningOutClearsTheAddingBanner() async throws {
+        let vault = try await localVault()
+        vault.groupGrantsProgress(adding: 2)
+        vault.lock()
+        XCTAssertTrue(vault.sharedNotices.isEmpty, "an interrupted pass leaves no banner")
+    }
+
+    func testAnOlderProgressUpdateIsIgnored() async throws {
+        let vault = try await localVault()
+        vault.groupGrantsProgress(adding: 0, sequence: 5)
+        vault.groupGrantsProgress(adding: 3, sequence: 4)
+        XCTAssertTrue(vault.sharedNotices.isEmpty, "the late 3 arrived after the 0 that followed it")
+        vault.groupGrantsProgress(adding: 2, sequence: 6)
+        XCTAssertEqual(vault.sharedNotices, [.addingFromGroups(count: 2)])
+        vault.clearGroupGrantsProgress()
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
+    func testTheBridgeNumbersProgressCallsInOrder() {
+        let seen = Mutex()
+        let bridge = ServerBridge(
+            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
+            onGroupGrantsProgress: { _, _, sequence in seen.add(sequence) })
+        for n in 0..<3 { bridge.groupGrantsProgress(entryId: "e1", adding: UInt32(n)) }
+        XCTAssertEqual(seen.values, [1, 2, 3])
+    }
+
+    func testOnlyTheNewestGroupNoticesAreKept() async throws {
+        let vault = try await localVault()
+        for n in 0..<(VaultStore.groupNoticeLimit + 3) { vault.groupGrantRefused(username: "u\(n)", reason: "No.") }
+        XCTAssertEqual(vault.groupNotices.count, VaultStore.groupNoticeLimit)
+        XCTAssertEqual(vault.groupNotices.first?.title, "u3: No.")
+    }
+
+    func testARefusedGrantReloadsTheMembers() async throws {
+        let store = try await TestVault.unlockedStore()
+        let vault = try XCTUnwrap(store.vaults.first)
+        let fetched = Mutex()
+        await store.noteGroupGrantRefused(vault, username: "dana", reason: "No.") {
+            fetched.add(1)
+            return self.info(rotationDue: true)
+        }
+        XCTAssertEqual(fetched.values, [1])
+        XCTAssertTrue(vault.sharedNotices.map(\.title).contains("dana: No."))
+        XCTAssertTrue(vault.sharedNotices.contains(.rotationPending), "the refreshed list was applied")
+    }
+
+    func testARefusedGroupGrantIsADismissibleNoticeWithTheNameAndReason() async throws {
+        let vault = try await localVault()
+        vault.groupGrantRefused(username: "dana", reason: "That person's key changed.")
+        vault.groupGrantRefused(username: "dana", reason: "That person's key changed.")
+        vault.groupGrantRefused(username: "", reason: "...and 2 more group grants were refused.")
+        let notices = vault.sharedNotices
+        XCTAssertEqual(notices.map(\.title), ["dana: That person's key changed.",
+                                              "...and 2 more group grants were refused."])
+        XCTAssertTrue(notices.allSatisfy(\.isDismissible))
+        XCTAssertEqual(Set(notices.map(\.identifier)).count, 2)
+        vault.dismiss(notices[0])
+        XCTAssertEqual(vault.sharedNotices.map(\.title), ["...and 2 more group grants were refused."])
+    }
+
+    func testMembersWhoLeftTheirGroupsAreOneNoticePerCall() async throws {
+        let vault = try await localVault()
+        vault.membersLeftGroups(["ann", "bob"])
+        vault.membersLeftGroups(["cy"])
+        vault.membersLeftGroups([])
+        XCTAssertEqual(vault.sharedNotices.map(\.title), [
+            "ann, bob no longer have access through their groups.",
+            "cy no longer has access through their groups."])
+        vault.dismiss(vault.sharedNotices[0])
+        XCTAssertEqual(vault.sharedNotices.count, 1)
+    }
+
+    func testRulesRemovedByAnAdministratorAreANotice() async throws {
+        let vault = try await localVault()
+        vault.groupRulesRemovedByAdmin(["halo-ops", "halo-dev"])
+        let notice = try XCTUnwrap(vault.sharedNotices.first)
+        XCTAssertEqual(notice.title, "An administrator removed the group rules for halo-ops, halo-dev.")
+        XCTAssertTrue(notice.isDismissible)
+        vault.dismiss(notice)
+        XCTAssertTrue(vault.sharedNotices.isEmpty)
+    }
+
     // MARK: Access
 
     func testAVaultWithoutARoleIsFullyEditable() async throws {
@@ -199,7 +327,7 @@ final class SharedVaultStateTests: XCTestCase {
 
     private func changedMember() -> MemberInfo {
         MemberInfo(userId: "u2", username: "bob", role: .viewer, scope: .none, trust: .keyChanged,
-                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: false)
+                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: false, viaGroups: [])
     }
 
     func testAKeyChangedBannerStaysWhileAMemberStillShowsIt() async throws {
@@ -330,3 +458,11 @@ final class SharedVaultStateTests: XCTestCase {
         XCTAssertNil(err(.invalid).title)
     }
 }
+
+/// Collects values from any thread.
+private final class Mutex: @unchecked Sendable {
+    private let lock = NSLock()
+    private var items: [UInt64] = []
+    func add(_ value: UInt64) { lock.withLock { items.append(value) } }
+    var values: [UInt64] { lock.withLock { items } }
+}
diff --git a/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt b/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
index a635b6b3f4934bb82bd3d30b4986158bb50fba1a..5b31eb60175eec47260eeccdb19c50b7cfcb6919 100644
--- a/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
+++ b/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
@@ -88,8 +88,10 @@
 #   the removal; members the rule admitted stay until the server finds they match no live rule, then the normal
 #   departure (below) applies.
 # - MemberInfo.viaGroups: the names of the groups whose rules keep this membership; EMPTY means added by hand.
-#   A member can have both; a member with viaGroups is rule-managed: editing them by hand is refused, and their
-#   access follows the groups. Show "via halo-ops, halo-users".
+#   A member can have both; a member with viaGroups is rule-managed: their access follows the groups until someone
+#   edits them by hand. Editing a rule-managed member by hand IS allowed (R17): it makes them a manual member, and
+#   the rules stop managing them. Warn first ("Editing by hand stops their groups from managing them"). Show
+#   "via halo-ops, halo-users".
 # Fulfilment of pending grants (R15): what Halo does by itself
 # - A directory user a rule admits has no keys sealed to them until a Manager's app signs the add (or a change when
 #   their result moved). The server only lists them. A Manager's DEVICE does it, automatically, with the vault unlocked:
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(app): follow directory statuses and group-grant notices

ServerBridge implements the four new ServerAccountListener methods
(groupRulesRemovedByAdmin, groupGrantsProgress, groupGrantRefused,
membersLeftGroups); ServerStore/AppStore route them to the vault, which shows
a quiet "Adding n members from groups..." banner and dismissible notices for
refused grants, members who left their groups and rules removed by an
administrator. ServerStatus.directoryUnavailable reads "Can't reach the
directory" (never a sign-in prompt); a directory that is down at sign-in
shows "<host> can't reach its directory. Try again later."

signInToServer takes the new ServerSignInOutcome: .signedIn works as before,
the two second-factor cases throw a temporary error until the sign-in sheet
learns them. The Swift record now says a rule-managed member can be edited by
hand (R17). Test fakes gained the four new VaultMembers methods.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 2: feat(app): two-step sign-in and two-factor setup for directory accounts

**Draft commit:** `96f303b` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `app/Halo/Core/AppStore.swift`
- Modify `app/Halo/Server/ServerAccountSheet.swift`
- Create `app/Halo/Server/ServerSignInModel.swift`
- Modify `app/Halo/Server/ServerSignInSheet.swift`
- Create `app/HaloTests/ServerSignInModelTests.swift`
- Modify `app/HaloTests/TestSupport.swift`
- Modify `app/HaloUITests/ServerFlowTests.swift`

**Interfaces:**
- `ServerSignInBackend`, `ServerSignInModel`, `ServerSignInStep`; `AppStore.enrolTotpOnServer`. Identifiers `server.signin.code`, `server.signin.tryAgain`, `server.enrol.{qr,secret,copy,code,error,continue}`, `server.account.directoryNote` (`serverCode` removed). The UI sign-in helper submits first, then types the code.

**Tests:** State machine (plain, code required, enrolment with wrong code, network failure, expiry, directory down at sign-in and enrolment, wrong code on the form, close clears secrets); ServerFlowTests and SharedVaultFlowTests pass on the simulator.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Core/AppStore.swift b/app/Halo/Core/AppStore.swift
index d7a83b48bc6b07c28c6090aebe2d815ba9693ccd..f0dd0278a47229e4aadf7b0c8a15a008c771fe65 100644
--- a/app/Halo/Core/AppStore.swift
+++ b/app/Halo/Core/AppStore.swift
@@ -700,17 +700,29 @@ final class AppStore {
     /// in again to the same server and user reuses its account (and resumes its vaults).
     /// Returns the account and whether it already has a key pair.
     func signInToServer(url: String, username: String, password: String, totp: String) async throws
-        -> (server: ServerStore, hasKeyPair: Bool) {
+        -> ServerSignInStep<ServerSignedInAccount> {
         guard let registry else { throw Self.noRegistry }
         let request = ServerSignIn(url: url, username: username, password: password, totp: totp,
                                    deviceName: DeviceIdentity.name, platform: DeviceIdentity.platform)
         let outcome = try await Task.detached { try registry.signInToServer(request: request) }.value
-        // Task 2 of plan L4 replaces this with the code and enrolment steps.
-        let signedIn: ServerSignedIn
         switch outcome {
-        case .signedIn(let value): signedIn = value
-        case .totpRequired, .totpEnrolment: throw Self.signInStepUnsupported
+        case .signedIn(let value): return .signedIn(await completeSignIn(value))
+        case .totpRequired: return .totpRequired
+        case .totpEnrolment(let info): return .totpEnrolment(info)
         }
+    }
+
+    /// Finishes a directory account's sign-in with the first authenticator code (the token
+    /// from `.totpEnrolment`). A wrong code throws `.signInFailed` and spends nothing.
+    func enrolTotpOnServer(url: String, token: String, totp: String) async throws -> ServerSignedInAccount {
+        guard let registry else { throw Self.noRegistry }
+        let request = ServerTotpEnrolment(url: url, token: token, totp: totp,
+                                          deviceName: DeviceIdentity.name, platform: DeviceIdentity.platform)
+        let signedIn = try await Task.detached { try registry.enrolTotpOnServer(request: request) }.value
+        return await completeSignIn(signedIn)
+    }
+
+    private func completeSignIn(_ signedIn: ServerSignedIn) async -> ServerSignedInAccount {
         let accountId = signedIn.account.info().accountId
         do {
             try keyStore.save(key: Data(signedIn.refreshToken.utf8), account: VaultKeyAccount.refreshToken(accountId))
@@ -727,7 +739,7 @@ final class AppStore {
         server.signedIn()
         await reconcileEntries()
         resumePendingMoves()
-        return (server, signedIn.hasKeyPair)
+        return ServerSignedInAccount(server: server, hasKeyPair: signedIn.hasKeyPair)
     }
 
     /// First device: makes the key pair under a new Halo passphrase and uploads it. Returns
@@ -1031,11 +1043,6 @@ final class AppStore {
     private static let busyError = HaloError.Failed(
         kind: .unexpected, message: "Halo is busy. Try again in a moment.", retryable: true)
 
-    /// Temporary (plan L4 task 2 adds the steps): sign-in needs an authenticator code or setup.
-    private static let signInStepUnsupported = HaloError.Failed(
-        kind: .signInFailed, message: "This account needs a two-factor step that this version of Halo can't show yet.",
-        retryable: false)
-
     private static let noRegistry = HaloError.Failed(
         kind: .unexpected, message: "Halo couldn't open its list of vaults.", retryable: false)
 
diff --git a/app/Halo/Server/ServerAccountSheet.swift b/app/Halo/Server/ServerAccountSheet.swift
index dafb55ba88f3682f4d79c1b3cb828dd321904ccf..260008d1233ea09361a018688a26cdcdce485a33 100644
--- a/app/Halo/Server/ServerAccountSheet.swift
+++ b/app/Halo/Server/ServerAccountSheet.swift
@@ -80,8 +80,13 @@ struct ServerAccountView: View {
                     Text("How this device appears in the server's web admin.")
                 }
                 Section("Security") {
-                    NavigationLink("Change Password") { ChangeServerPasswordView(server: server) }
-                        .accessibilityIdentifier("changeServerPassword")
+                    if server.info.source == .directory {
+                        Text("Signed in with your organisation\u{2019}s directory account.")
+                            .accessibilityIdentifier("server.account.directoryNote")
+                    } else {
+                        NavigationLink("Change Password") { ChangeServerPasswordView(server: server) }
+                            .accessibilityIdentifier("changeServerPassword")
+                    }
                     NavigationLink("Change Halo Passphrase") { ChangeHaloPassphraseView(server: server) }
                         .disabled(!server.keyPairUnlocked)
                         .accessibilityIdentifier("changeHaloPassphrase")
diff --git a/app/Halo/Server/ServerSignInModel.swift b/app/Halo/Server/ServerSignInModel.swift
new file mode 100644
index 0000000000000000000000000000000000000000..be4705ac7c3d1fb25d31b62245907bdc931f4da5
--- /dev/null
+++ b/app/Halo/Server/ServerSignInModel.swift
@@ -0,0 +1,180 @@
+import Foundation
+import Observation
+
+/// What one sign-in or enrolment call came back with, with the signed-in payload left to
+/// the backend (the app's `ServerStore` and whether the account has a key pair).
+enum ServerSignInStep<Account: Sendable>: Sendable {
+    case signedIn(Account)
+    case totpRequired
+    case totpEnrolment(TotpEnrolmentInfo)
+}
+
+/// The two FFI calls behind the sign-in sheet. Both block on the network (and on the
+/// organisation's directory), so a conforming type must not run them on the main actor.
+protocol ServerSignInBackend: Sendable {
+    associatedtype Account: Sendable
+    func signIn(url: String, username: String, password: String, totp: String) async throws
+        -> ServerSignInStep<Account>
+    func enrol(url: String, token: String, totp: String) async throws -> Account
+}
+
+/// The sign-in sheet's state machine (plan L4 R19): form (no code field) → `.totpRequired`
+/// reveals the code field → signed in; or form → `.totpEnrolment` → "Set Up Two-Factor"
+/// step → signed in. Secrets are cleared when the flow finishes or the sheet closes.
+@MainActor @Observable
+final class ServerSignInModel<Backend: ServerSignInBackend> {
+    enum Step: Equatable {
+        case form
+        case enrolment(TotpEnrolmentInfo)
+    }
+
+    /// The text `enrolTotpOnServer` throws when the enrolment token is spent or unknown.
+    static var expiryMessagePrefix: String { "The authenticator setup expired" }
+
+    var url = ""
+    var username = ""
+    var password = ""
+    /// The authenticator code of the form's second round, and of the enrolment step.
+    var code = ""
+    private(set) var step = Step.form
+    /// The code field is shown once the server said the account needs one.
+    private(set) var showsCode = false
+    private(set) var working = false
+    private(set) var error: String?
+    /// The last failure was the directory being down: offer Try Again, not "wrong password".
+    private(set) var directoryDown = false
+
+    @ObservationIgnored private let backend: Backend
+    @ObservationIgnored private let onSignedIn: (Backend.Account) -> Void
+
+    init(backend: Backend, onSignedIn: @escaping (Backend.Account) -> Void) {
+        self.backend = backend
+        self.onSignedIn = onSignedIn
+    }
+
+    /// The enrolment secret in groups of four ("ABCD EFGH …").
+    var groupedSecret: String {
+        guard case .enrolment(let info) = step else { return "" }
+        return Self.grouped(info.secretBase32)
+    }
+
+    static func grouped(_ secret: String) -> String {
+        let characters = Array(secret.filter { !$0.isWhitespace })
+        return stride(from: 0, to: characters.count, by: 4)
+            .map { String(characters[$0..<min($0 + 4, characters.count)]) }
+            .joined(separator: " ")
+    }
+
+    var canSubmitForm: Bool {
+        !username.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
+            && (!showsCode || code.count >= 6) && !working
+    }
+
+    var isEnrolling: Bool {
+        if case .enrolment = step { return true }
+        return false
+    }
+
+    var canContinueEnrolment: Bool { code.count >= 6 && !working }
+
+    /// Submits the form; `address` is the checked server address.
+    func submitForm(address: String) async {
+        guard canSubmitForm, case .form = step else { return }
+        working = true
+        error = nil
+        directoryDown = false
+        let (user, pass, totp) = (username.trimmingCharacters(in: .whitespaces), password, showsCode ? code : "")
+        defer { working = false }
+        do {
+            switch try await backend.signIn(url: address, username: user, password: pass, totp: totp) {
+            case .signedIn(let account):
+                finish(account)
+            case .totpRequired:
+                showsCode = true
+                code = ""
+            case .totpEnrolment(let info):
+                code = ""
+                step = .enrolment(info)
+            }
+        } catch {
+            fail(error, host: Self.host(of: address))
+            // Keep the code for Try Again when only the directory was down.
+            if showsCode && !directoryDown { code = "" }
+        }
+    }
+
+    /// Submits the first code of the enrolment step. A wrong code or a network failure
+    /// keeps the step (same token, same QR); only the expiry message goes back to the form.
+    func submitEnrolment(address: String) async {
+        guard canContinueEnrolment, case .enrolment(let info) = step else { return }
+        working = true
+        error = nil
+        directoryDown = false
+        let totp = code
+        defer { working = false }
+        do {
+            finish(try await backend.enrol(url: address, token: info.token, totp: totp))
+        } catch {
+            let text = signInMessage(error, host: Self.host(of: address))
+            if let halo = error as? HaloError, halo.kind == .signInFailed,
+               halo.userMessage.hasPrefix(Self.expiryMessagePrefix) {
+                step = .form
+                showsCode = false
+                clearSecrets()
+                self.error = text
+            } else {
+                fail(error, host: Self.host(of: address))
+                if !directoryDown { code = "" }
+            }
+        }
+    }
+
+    /// The sheet closed (or the person backed out): nothing secret stays in view state.
+    func close() {
+        clearSecrets()
+        step = .form
+        showsCode = false
+        error = nil
+        directoryDown = false
+    }
+
+    private func finish(_ account: Backend.Account) {
+        clearSecrets()
+        step = .form
+        showsCode = false
+        onSignedIn(account)
+    }
+
+    private func fail(_ error: Error, host: String) {
+        self.error = signInMessage(error, host: host)
+        directoryDown = (error as? HaloError)?.kind == .directoryUnavailable
+    }
+
+    private func clearSecrets() {
+        password = ""
+        code = ""
+    }
+
+    private static func host(of address: String) -> String { URL(string: address)?.host() ?? address }
+}
+
+/// The app's backend: `AppStore`'s sign-in, which stores the account on success.
+struct AppStoreSignInBackend: ServerSignInBackend {
+    typealias Account = ServerSignedInAccount
+    let store: AppStore
+
+    func signIn(url: String, username: String, password: String, totp: String) async throws
+        -> ServerSignInStep<ServerSignedInAccount> {
+        try await store.signInToServer(url: url, username: username, password: password, totp: totp)
+    }
+
+    func enrol(url: String, token: String, totp: String) async throws -> ServerSignedInAccount {
+        try await store.enrolTotpOnServer(url: url, token: token, totp: totp)
+    }
+}
+
+/// A signed-in account and whether it already has a key pair.
+struct ServerSignedInAccount: Sendable {
+    let server: ServerStore
+    let hasKeyPair: Bool
+}
diff --git a/app/Halo/Server/ServerSignInSheet.swift b/app/Halo/Server/ServerSignInSheet.swift
index 8ab4cc7636e19862f84de234301c6096766a6c93..1187701d7860e780e42c667841e2ea906ad2b2a3 100644
--- a/app/Halo/Server/ServerSignInSheet.swift
+++ b/app/Halo/Server/ServerSignInSheet.swift
@@ -1,4 +1,5 @@
 import SwiftUI
+import UniformTypeIdentifiers
 
 /// Add Vault → Server… (server spec §5.1): sign in, then set up the key pair (first
 /// device: a Halo passphrase and its Recovery Key) or unlock it (later devices), then pick
@@ -123,38 +124,84 @@ struct ServerSignInSheet: View {
     }
 }
 
-/// URL, username, password and TOTP code. Links prefill the first two; an invite link
-/// in the URL field is looked up for its server and username.
+/// URL, username and password; the code field appears when the server asks for one, and a
+/// directory account without an authenticator goes through "Set Up Two-Factor". Links prefill
+/// the URL and username; an invite link in the URL field is looked up for its server and username.
 struct ServerSignInForm: View {
     @Environment(AppStore.self) private var store
     let request: ServerSignInRequest
     let onCancel: () -> Void
     let onSignedIn: (ServerStore, Bool) -> Void
 
-    @State private var url = ""
-    @State private var username = ""
-    @State private var password = ""
-    @State private var code = ""
-    @State private var working = false
-    @State private var error: String?
-    @State private var started = false
+    @State private var model: ServerSignInModel<AppStoreSignInBackend>?
+
+    var body: some View {
+        Group {
+            if let model {
+                ServerSignInContent(model: model, request: request, onCancel: onCancel)
+            } else {
+                // A view of its own, so onAppear fires and creates the model.
+                Color.clear
+            }
+        }
+        .onAppear {
+            guard model == nil else { return }
+            let model = ServerSignInModel(backend: AppStoreSignInBackend(store: store)) { account in
+                onSignedIn(account.server, account.hasKeyPair)
+            }
+            model.url = request.url
+            model.username = request.username
+            if let account = store.server(Self.accountId(of: request)) {
+                model.url = account.url
+                model.username = account.username
+            }
+            self.model = model
+        }
+        // A halo://server link must not replace the sheet mid-enrolment.
+        .onChange(of: model?.isEnrolling ?? false) { _, enrolling in
+            if enrolling { store.serverSignInInProgress = true }
+        }
+        // Closing the sheet (or moving past the form) leaves no password or code behind.
+        .onDisappear { model?.close() }
+    }
+
+    private static func accountId(of request: ServerSignInRequest) -> String? {
+        switch request.purpose {
+        case .signInAgain(let id), .addVaultFrom(let id): id
+        case .addVault, .convertMoved: nil
+        }
+    }
+}
 
-    private var check: ServerAddress.Check { ServerAddress.check(url) }
+private struct ServerSignInContent: View {
+    @Bindable var model: ServerSignInModel<AppStoreSignInBackend>
+    let request: ServerSignInRequest
+    let onCancel: () -> Void
+    @State private var inviteError: String?
+    @State private var lookingUp = false
+
+    private var check: ServerAddress.Check { ServerAddress.check(model.url) }
     private var invite: ServerLink? {
-        if case .invite = ServerLink.parse(url) { return ServerLink.parse(url) }
+        if case .invite = ServerLink.parse(model.url) { return ServerLink.parse(model.url) }
         return nil
     }
 
-    private var canSignIn: Bool {
-        guard case .ok = check, invite == nil else { return false }
-        return !username.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
-            && code.count >= 6 && !working
+    private var address: String? {
+        guard case .ok(let address, _) = check, invite == nil else { return nil }
+        return address
     }
 
     var body: some View {
+        switch model.step {
+        case .form: form
+        case .enrolment(let info): enrolment(info)
+        }
+    }
+
+    private var form: some View {
         Form {
             Section {
-                TextField("https://halo.example.com", text: $url)
+                TextField("https://halo.example.com", text: $model.url)
                     .autocorrectionDisabled()
                     #if os(iOS)
                     .textInputAutocapitalization(.never)
@@ -163,7 +210,7 @@ struct ServerSignInForm: View {
                     .accessibilityIdentifier("serverURL")
                 if case .invite(let server, let token) = invite {
                     Button("Use Invite Link") { lookUp(server: server, token: token) }
-                        .disabled(working)
+                        .disabled(model.working || lookingUp)
                         .accessibilityIdentifier("serverUseInvite")
                 }
             } header: {
@@ -174,102 +221,141 @@ struct ServerSignInForm: View {
                     Text(warning)
                         .foregroundStyle(.orange)
                         .accessibilityIdentifier("serverPlainHttpWarning")
-                case .refused(let text) where !url.isEmpty && invite == nil:
+                case .refused(let text) where !model.url.isEmpty && invite == nil:
                     Text(text).foregroundStyle(.red)
                 default:
                     EmptyView()
                 }
             }
             Section {
-                TextField("Username", text: $username)
+                TextField("Username", text: $model.username)
                     .autocorrectionDisabled()
                     #if os(iOS)
                     .textInputAutocapitalization(.never)
                     #endif
                     .textContentType(.username)
                     .accessibilityIdentifier("serverUsername")
-                SecureField("Password", text: $password)
+                SecureField("Password", text: $model.password)
                     .textContentType(.password)
+                    .onSubmit { if !model.showsCode { submitForm() } }
                     .accessibilityIdentifier("serverPassword")
-                TextField("Code from your authenticator app", text: $code)
-                    .textContentType(.oneTimeCode)
-                    #if os(iOS)
-                    .keyboardType(.numberPad)
-                    #endif
-                    .onSubmit(signIn)
-                    .accessibilityIdentifier("serverCode")
+                if model.showsCode {
+                    TextField("Code from your authenticator app", text: $model.code)
+                        .textContentType(.oneTimeCode)
+                        #if os(iOS)
+                        .keyboardType(.numberPad)
+                        #endif
+                        .onSubmit(submitForm)
+                        .accessibilityIdentifier("server.signin.code")
+                }
             } header: {
                 Text("Account")
             } footer: {
                 Text("This device signs in as \u{201C}\(DeviceIdentity.name)\u{201D}.")
             }
-            if let error {
+            if let error = model.error ?? inviteError {
                 Text(error)
                     .foregroundStyle(.red)
                     .accessibilityIdentifier("serverError")
             }
             Section {
-                Button(action: signIn) {
-                    if working { ProgressView() } else { Text("Sign In") }
+                Button(action: submitForm) {
+                    if model.working { ProgressView() } else { Text(model.directoryDown ? "Try Again" : "Sign In") }
                 }
-                .disabled(!canSignIn)
-                .accessibilityIdentifier("serverSignIn")
+                .disabled(address == nil || !model.canSubmitForm)
+                .accessibilityIdentifier(model.directoryDown ? "server.signin.tryAgain" : "serverSignIn")
                 Button("Cancel", role: .cancel, action: onCancel)
             }
         }
         .formStyle(.grouped)
-        .onAppear {
-            guard !started else { return }
-            started = true
-            url = request.url
-            username = request.username
-            if let account = store.server(accountId(of: request)) {
-                url = account.url
-                username = account.username
+    }
+
+    private func enrolment(_ info: TotpEnrolmentInfo) -> some View {
+        Form {
+            Section {
+                if let image = FingerprintQR.image(for: info.otpauthUri) {
+                    Image(decorative: image, scale: 1)
+                        .interpolation(.none)
+                        .resizable()
+                        .scaledToFit()
+                        .frame(width: 180, height: 180)
+                        .frame(maxWidth: .infinity)
+                        .accessibilityLabel("QR code for your authenticator app")
+                        .accessibilityIdentifier("server.enrol.qr")
+                }
+                Text(model.groupedSecret)
+                    .font(.system(.body, design: .monospaced))
+                    .textSelection(.enabled)
+                    .accessibilityIdentifier("server.enrol.secret")
+                Button("Copy Secret") { copyToPasteboard(info.secretBase32) }
+                    .accessibilityIdentifier("server.enrol.copy")
+            } header: {
+                Text("Set Up Two-Factor")
+            } footer: {
+                Text("Your organisation needs a second factor. Scan the code with an authenticator app, or type the secret into it, then enter the code it shows.")
+            }
+            Section {
+                TextField("Code from your authenticator app", text: $model.code)
+                    .textContentType(.oneTimeCode)
+                    #if os(iOS)
+                    .keyboardType(.numberPad)
+                    #endif
+                    .onSubmit(submitEnrolment)
+                    .accessibilityIdentifier("server.enrol.code")
+            }
+            if let error = model.error {
+                Text(error)
+                    .foregroundStyle(.red)
+                    .accessibilityIdentifier("server.enrol.error")
+            }
+            Section {
+                Button(action: submitEnrolment) {
+                    if model.working { ProgressView() } else { Text(model.directoryDown ? "Try Again" : "Continue") }
+                }
+                .disabled(address == nil || !model.canContinueEnrolment)
+                .accessibilityIdentifier("server.enrol.continue")
+                Button("Cancel", role: .cancel, action: onCancel)
             }
         }
+        .formStyle(.grouped)
+        .navigationTitle("Set Up Two-Factor")
     }
 
-    private func accountId(of request: ServerSignInRequest) -> String? {
-        switch request.purpose {
-        case .signInAgain(let id), .addVaultFrom(let id): id
-        case .addVault, .convertMoved: nil
-        }
+    private func submitForm() {
+        guard let address else { return }
+        Task { await model.submitForm(address: address) }
+    }
+
+    private func submitEnrolment() {
+        guard let address else { return }
+        Task { await model.submitEnrolment(address: address) }
     }
 
     private func lookUp(server: String, token: String) {
-        working = true
-        error = nil
+        lookingUp = true
+        inviteError = nil
         Task {
-            defer { working = false }
+            defer { lookingUp = false }
             do {
                 let invite = try await Task.detached { try serverInviteInfo(url: server, token: token) }.value
-                url = invite.server
-                username = invite.username
+                model.url = invite.server
+                model.username = invite.username
             } catch {
-                self.error = presentableMessage(error)
+                inviteError = presentableMessage(error)
             }
         }
     }
+}
 
-    private func signIn() {
-        guard canSignIn, case .ok(let address, _) = check else { return }
-        working = true
-        error = nil
-        let (user, pass, totp) = (username.trimmingCharacters(in: .whitespaces), password, code)
-        Task {
-            defer { working = false }
-            do {
-                let (server, hasKeyPair) = try await store.signInToServer(
-                    url: address, username: user, password: pass, totp: totp)
-                password = ""
-                onSignedIn(server, hasKeyPair)
-            } catch {
-                code = ""
-                self.error = signInMessage(error, host: URL(string: address)?.host() ?? address)
-            }
-        }
-    }
+private func copyToPasteboard(_ text: String) {
+    #if os(macOS)
+    NSPasteboard.general.clearContents()
+    NSPasteboard.general.setString(text, forType: .string)
+    #else
+    UIPasteboard.general.setItems([[UTType.plainText.identifier: text]], options: [
+        .expirationDate: Date().addingTimeInterval(120), .localOnly: true,
+    ])
+    #endif
 }
 
 /// First device: a new Halo passphrase for the key pair (the new-vault screen's fields).
diff --git a/app/HaloTests/ServerSignInModelTests.swift b/app/HaloTests/ServerSignInModelTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..502aa9ab83e68b4d884b940caa7e55100186bfda
--- /dev/null
+++ b/app/HaloTests/ServerSignInModelTests.swift
@@ -0,0 +1,211 @@
+import XCTest
+@testable import Halo
+
+@MainActor
+final class ServerSignInModelTests: XCTestCase {
+    private actor Fake: ServerSignInBackend {
+        typealias Account = String
+        var signIns: [ServerSignInStep<String>] = []
+        var signInErrors: [Error?] = []
+        var enrolResults: [Result<String, Error>] = []
+        private(set) var signInCalls: [(user: String, totp: String)] = []
+        private(set) var enrolCalls: [(token: String, totp: String)] = []
+
+        func queue(signIn step: ServerSignInStep<String>) { signIns.append(step); signInErrors.append(nil) }
+        func queue(signInError error: Error) { signIns.append(.totpRequired); signInErrors.append(error) }
+        func queue(enrol result: Result<String, Error>) { enrolResults.append(result) }
+
+        func signIn(url: String, username: String, password: String, totp: String) async throws
+            -> ServerSignInStep<String> {
+            signInCalls.append((username, totp))
+            let step = signIns.removeFirst()
+            if let error = signInErrors.removeFirst() { throw error }
+            return step
+        }
+
+        func enrol(url: String, token: String, totp: String) async throws -> String {
+            enrolCalls.append((token, totp))
+            return try enrolResults.removeFirst().get()
+        }
+    }
+
+    private static let info = TotpEnrolmentInfo(
+        token: "tok-1", secretBase32: "JBSWY3DPEHPK3PXPJBSWY3DP", otpauthUri: "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP")
+    private static let address = "https://halo.example.com"
+
+    private func make(_ fake: Fake) -> (ServerSignInModel<Fake>, Box) {
+        let box = Box()
+        let model = ServerSignInModel(backend: fake) { box.accounts.append($0) }
+        model.username = " dana "
+        model.password = "pw"
+        return (model, box)
+    }
+
+    private final class Box { var accounts: [String] = [] }
+
+    private func failure(_ kind: ErrorKind, _ message: String) -> HaloError {
+        HaloError.Failed(kind: kind, message: message, retryable: kind == .directoryUnavailable)
+    }
+
+    func testPlainSignInNeedsNoCodeAndClearsThePassword() async {
+        let fake = Fake()
+        await fake.queue(signIn: .signedIn("acct"))
+        let (model, box) = make(fake)
+        XCTAssertFalse(model.showsCode)
+        XCTAssertTrue(model.canSubmitForm)
+        await model.submitForm(address: Self.address)
+        XCTAssertEqual(box.accounts, ["acct"])
+        XCTAssertEqual(model.password, "")
+        let calls = await fake.signInCalls
+        XCTAssertEqual(calls.first?.user, "dana")
+        XCTAssertEqual(calls.first?.totp, "")
+    }
+
+    func testTotpRequiredRevealsTheCodeFieldKeepingTypedValues() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpRequired)
+        await fake.queue(signIn: .signedIn("acct"))
+        let (model, box) = make(fake)
+        await model.submitForm(address: Self.address)
+        XCTAssertTrue(model.showsCode)
+        XCTAssertEqual(model.password, "pw")
+        XCTAssertEqual(model.username, " dana ")
+        XCTAssertNil(model.error)
+        XCTAssertFalse(model.canSubmitForm, "needs a code now")
+        model.code = "123456"
+        XCTAssertTrue(model.canSubmitForm)
+        await model.submitForm(address: Self.address)
+        XCTAssertEqual(box.accounts, ["acct"])
+        XCTAssertEqual(model.code, "")
+        XCTAssertEqual(model.password, "")
+        let calls = await fake.signInCalls
+        XCTAssertEqual(calls.last?.totp, "123456")
+    }
+
+    func testWrongCodeInTheFormShowsTheErrorAndKeepsTheField() async {
+        let fake = Fake()
+        await fake.queue(signInError: failure(.signInFailed, "Wrong username, password or code."))
+        let (model, box) = make(fake)
+        await model.submitForm(address: Self.address)
+        XCTAssertEqual(model.error, "Wrong username, password or code.")
+        XCTAssertTrue(box.accounts.isEmpty)
+        XCTAssertEqual(model.step, .form)
+    }
+
+    func testEnrolmentWrongCodeKeepsTheStepAndTheToken() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpEnrolment(Self.info))
+        await fake.queue(enrol: .failure(failure(.signInFailed, "That code didn't work. Check the time on your device and try again.")))
+        await fake.queue(enrol: .success("acct"))
+        let (model, box) = make(fake)
+        await model.submitForm(address: Self.address)
+        XCTAssertEqual(model.step, .enrolment(Self.info))
+        XCTAssertEqual(model.groupedSecret, "JBSW Y3DP EHPK 3PXP JBSW Y3DP")
+        XCTAssertEqual(model.password, "pw")
+        model.code = "000000"
+        await model.submitEnrolment(address: Self.address)
+        XCTAssertEqual(model.step, .enrolment(Self.info))
+        XCTAssertEqual(model.error, "That code didn't work. Check the time on your device and try again.")
+        XCTAssertEqual(model.code, "")
+        model.code = "123456"
+        await model.submitEnrolment(address: Self.address)
+        XCTAssertEqual(box.accounts, ["acct"])
+        XCTAssertEqual(model.step, .form)
+        XCTAssertEqual(model.password, "")
+        let calls = await fake.enrolCalls
+        XCTAssertEqual(calls.map(\.token), ["tok-1", "tok-1"])
+        XCTAssertEqual(calls.map(\.totp), ["000000", "123456"])
+    }
+
+    func testNetworkFailureDuringEnrolmentKeepsTheStep() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpEnrolment(Self.info))
+        await fake.queue(enrol: .failure(failure(.serverUnreachable, "No connection.")))
+        let (model, _) = make(fake)
+        await model.submitForm(address: Self.address)
+        model.code = "123456"
+        await model.submitEnrolment(address: Self.address)
+        XCTAssertEqual(model.step, .enrolment(Self.info))
+        XCTAssertEqual(model.error, "No connection.")
+    }
+
+    func testExpiryReturnsToTheFormWithTheMessageAndClearsSecrets() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpEnrolment(Self.info))
+        await fake.queue(enrol: .failure(failure(.signInFailed, "The authenticator setup expired. Sign in again to start over.")))
+        let (model, box) = make(fake)
+        await model.submitForm(address: Self.address)
+        model.code = "123456"
+        await model.submitEnrolment(address: Self.address)
+        XCTAssertEqual(model.step, .form)
+        XCTAssertEqual(model.error, "The authenticator setup expired. Sign in again to start over.")
+        XCTAssertEqual(model.password, "")
+        XCTAssertEqual(model.code, "")
+        XCTAssertFalse(model.showsCode)
+        XCTAssertTrue(box.accounts.isEmpty)
+    }
+
+    func testDirectoryDownOffersTryAgainNotWrongPassword() async {
+        let fake = Fake()
+        await fake.queue(signInError: failure(.directoryUnavailable, "raw"))
+        await fake.queue(signIn: .signedIn("acct"))
+        let (model, box) = make(fake)
+        await model.submitForm(address: Self.address)
+        XCTAssertTrue(model.directoryDown)
+        XCTAssertEqual(model.error, "halo.example.com can't reach its directory. Try again later.")
+        XCTAssertEqual(model.password, "pw", "kept for Try Again")
+        await model.submitForm(address: Self.address)
+        XCTAssertFalse(model.directoryDown)
+        XCTAssertNil(model.error)
+        XCTAssertEqual(box.accounts, ["acct"])
+    }
+
+    func testDirectoryDownDuringEnrolmentKeepsTheStep() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpEnrolment(Self.info))
+        await fake.queue(enrol: .failure(failure(.directoryUnavailable, "raw")))
+        let (model, _) = make(fake)
+        await model.submitForm(address: Self.address)
+        model.code = "123456"
+        await model.submitEnrolment(address: Self.address)
+        XCTAssertEqual(model.step, .enrolment(Self.info))
+        XCTAssertTrue(model.directoryDown)
+        XCTAssertEqual(model.code, "123456", "kept so Try Again is enabled")
+        XCTAssertTrue(model.canContinueEnrolment)
+        XCTAssertTrue(model.isEnrolling)
+    }
+
+    func testDirectoryDownOnTheFormKeepsTheCodeButOtherFailuresClearIt() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpRequired)
+        await fake.queue(signInError: failure(.directoryUnavailable, "raw"))
+        await fake.queue(signInError: failure(.signInFailed, "Wrong username, password or code."))
+        let (model, _) = make(fake)
+        await model.submitForm(address: Self.address)
+        model.code = "123456"
+        await model.submitForm(address: Self.address)
+        XCTAssertEqual(model.code, "123456")
+        XCTAssertTrue(model.canSubmitForm)
+        await model.submitForm(address: Self.address)
+        XCTAssertEqual(model.code, "")
+        XCTAssertEqual(model.error, "Wrong username, password or code.")
+    }
+
+    func testCloseClearsEverythingSecret() async {
+        let fake = Fake()
+        await fake.queue(signIn: .totpEnrolment(Self.info))
+        let (model, _) = make(fake)
+        await model.submitForm(address: Self.address)
+        model.code = "123456"
+        model.close()
+        XCTAssertEqual(model.password, "")
+        XCTAssertEqual(model.code, "")
+        XCTAssertEqual(model.step, .form)
+        XCTAssertEqual(model.groupedSecret, "")
+    }
+
+    func testSecretGrouping() {
+        XCTAssertEqual(ServerSignInModel<Fake>.grouped("ABCDEFGHIJ"), "ABCD EFGH IJ")
+        XCTAssertEqual(ServerSignInModel<Fake>.grouped(""), "")
+    }
+}
diff --git a/app/HaloTests/TestSupport.swift b/app/HaloTests/TestSupport.swift
index 6baa6c511639c430e91b5aca34291408973654ea..b61efed0008fd579550114d95bca5cd63975033c 100644
--- a/app/HaloTests/TestSupport.swift
+++ b/app/HaloTests/TestSupport.swift
@@ -130,8 +130,12 @@ enum TestHaloServer {
     @MainActor
     static func signIn(_ store: AppStore) async throws -> ServerStore {
         let totp = await Task.detached { code() }.value
-        let (server, hasKeyPair) = try await store.signInToServer(
-            url: url, username: username, password: password, totp: totp)
+        guard case .signedIn(let account) = try await store.signInToServer(
+            url: url, username: username, password: password, totp: totp) else {
+            throw HaloError.Failed(kind: .signInFailed, message: "The test server asked for a second step.",
+                                   retryable: false)
+        }
+        let (server, hasKeyPair) = (account.server, account.hasKeyPair)
         if !hasKeyPair {
             do {
                 _ = try await store.setUpKeyPair(server, passphrase: passphrase)
diff --git a/app/HaloUITests/ServerFlowTests.swift b/app/HaloUITests/ServerFlowTests.swift
index 3e57ec6e3cba6dfefbeb3f40cc16a4f04dc361bb..7fd81c48ef6ce009948565e67ab13d7b8d206d52 100644
--- a/app/HaloUITests/ServerFlowTests.swift
+++ b/app/HaloUITests/ServerFlowTests.swift
@@ -110,7 +110,10 @@ extension XCUIApplication {
         }
         let password = secureTextFields["serverPassword"]
         password.tap(); password.typeText(TestServer.haloServerPassword)
-        let code = textFields["serverCode"]
+        // The first round has no code field; the server asks for one.
+        buttons["serverSignIn"].tap()
+        let code = textFields["server.signin.code"]
+        XCTAssertTrue(code.waitForExistence(timeout: 10), debugDescription)
         code.tap(); code.typeText(TestServer.haloServerCode())
         buttons["serverSignIn"].tap()
     }
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(app): two-step sign-in and two-factor setup for directory accounts

Sign-in is username and password first; a code field appears after
.totpRequired, and a directory account without an authenticator goes
through a "Set Up Two-Factor" step (QR, grouped secret with Copy, code).
A wrong code keeps the step and token; only the expiry message returns to
the form; directory down offers Try Again. Secrets are cleared when the
flow finishes or the sheet closes. The state machine is a testable
@MainActor @Observable model over a two-call backend protocol.
Server Account hides Change Password for directory accounts.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 3: feat(app): manage directory group rules from a vault's members

**Draft commit:** `b1fb2ac` (the tree this task must reproduce outside `docs/`).

**Files:**
- Create `app/Halo/Server/DirectoryGroupsModel.swift`
- Modify `app/Halo/Server/MembersModel.swift`
- Modify `app/Halo/Server/MembersSheet.swift`
- Create `app/HaloTests/DirectoryGroupsModelTests.swift`
- Modify `app/HaloTests/MembersModelTests.swift`

**Interfaces:**
- `DirectoryGroupsModel`, `GroupRulePresentation`, `SearchModel<Item>` (with `UserSearchModel` kept as an alias), `CredentialChecklist`. Identifiers `members.groups`, `members.groups.add`, `groups.search`, `groups.result.<name>`, `groups.role.{viewer,editor}`, `groups.scope.{all,none,selected}`, `groups.save`, `groups.working`, `members.viaGroups.<username>`, plus row and confirmation ids.

**Tests:** Rules list and summaries; add for each scope; one call for two concurrent adds; a failed add; remove with confirmation; non-Manager read-only; search debounce; error wording; newest list answer wins; the via line and the hand-edit warning.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/Halo/Server/DirectoryGroupsModel.swift b/app/Halo/Server/DirectoryGroupsModel.swift
new file mode 100644
index 0000000000000000000000000000000000000000..97477473aa184fa23662d279d346da7baf7c57eb
--- /dev/null
+++ b/app/Halo/Server/DirectoryGroupsModel.swift
@@ -0,0 +1,139 @@
+import Foundation
+import Observation
+
+/// What the Directory groups section says (server spec §5.6 and §7), apart from the views.
+enum GroupRulePresentation {
+    /// "Viewer · No credentials".
+    static func summary(_ rule: GroupRuleInfo) -> String {
+        "\(MemberPresentation.roleTitle(rule.role)) · \(MemberPresentation.scopeSummary(rule.scope))"
+    }
+
+    /// "1 person", "3 people".
+    static func people(_ rule: GroupRuleInfo) -> String {
+        rule.matchingUsers == 1 ? "1 person" : "\(rule.matchingUsers) people"
+    }
+
+    static let removedByAdmin = "Removed by an administrator"
+    static let trustLine = "Halo trusts this server to say who is in each group."
+
+    static func removeMessage(_ rule: GroupRuleInfo) -> String {
+        "People who are only in this vault through \(rule.groupName) lose access."
+    }
+
+    /// A rule never makes a Manager.
+    static let roles: [MemberRole] = [.viewer, .editor]
+
+    /// Directory-aware wording for errors of the group calls.
+    static func message(_ error: Error, host: String) -> String {
+        if let halo = error as? HaloError {
+            switch halo.kind {
+            case .directoryUnavailable: return "\(host) can't reach its directory. Try again later."
+            case .notAllowed: return "Only Managers can change group rules."
+            default: break
+            }
+        }
+        return presentableMessage(error)
+    }
+}
+
+/// The Directory groups section's state. Like `MembersModel`, every call blocks on the network,
+/// so each runs detached; of overlapping list refreshes only the newest answer is kept.
+@MainActor
+@Observable
+final class DirectoryGroupsModel {
+    private(set) var rules: [GroupRuleInfo] = []
+    private(set) var loaded = false
+    private(set) var working = false
+    var error: String?
+    @ObservationIgnored var onError: (@MainActor (Error) -> Void)?
+    @ObservationIgnored let members: any VaultMembersProtocol
+    @ObservationIgnored let host: String
+    @ObservationIgnored private let managerProvider: @MainActor () -> Bool
+    @ObservationIgnored private var generation = 0
+    /// The error came from an add or remove (a later list refresh must not hide it).
+    @ObservationIgnored private var errorFromChange = false
+
+    /// `isManager` is asked each time: the member list may arrive after this model is made.
+    init(members: any VaultMembersProtocol, host: String, isManager: @escaping @MainActor () -> Bool) {
+        self.members = members
+        self.host = host
+        managerProvider = isManager
+    }
+
+    /// Managers change rules; everyone else reads them.
+    var canManage: Bool { managerProvider() }
+
+    func reload() async {
+        generation += 1
+        let mine = generation
+        let members = members
+        do {
+            let fresh = try await Task.detached { try members.rules() }.value
+            guard mine == generation else { return }
+            rules = fresh
+            if !errorFromChange { error = nil }
+        } catch {
+            guard mine == generation else { return }
+            if !errorFromChange { fail(error) }
+        }
+        loaded = true
+    }
+
+    /// Dismisses the error (the user moves on).
+    func clearError() {
+        error = nil
+        errorFromChange = false
+    }
+
+    /// Adds a rule for `group` and reloads the list; false (with `error` set) when it failed.
+    @discardableResult
+    func add(group: DirectoryGroupInfo, draft: MemberDraft) async -> Bool {
+        guard !working else { return false }
+        guard canManage else { failChange(Self.notAllowed); return false }
+        let (role, scope) = (draft.role, draft.scope)
+        return await mutate { _ = try $0.addRule(groupDn: group.dn, groupName: group.name, role: role, scope: scope) }
+    }
+
+    @discardableResult
+    func remove(_ rule: GroupRuleInfo) async -> Bool {
+        guard !working else { return false }
+        guard canManage else { failChange(Self.notAllowed); return false }
+        let id = rule.ruleId
+        return await mutate { try $0.removeRule(ruleId: id) }
+    }
+
+    /// Group search for Add Group Rule (throws the raw error; the search model words it).
+    func search(_ query: String) async throws -> [DirectoryGroupInfo] {
+        let members = members
+        return try await Task.detached { try members.searchGroups(query: query) }.value
+    }
+
+    func describe(_ error: Error) -> String { GroupRulePresentation.message(error, host: host) }
+
+    private static let notAllowed = HaloError.Failed(kind: .notAllowed, message: "", retryable: false)
+
+    private func mutate(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> Void) async -> Bool {
+        let members = members
+        working = true
+        defer { working = false }
+        do {
+            try await Task.detached { try body(members) }.value
+            clearError()
+        } catch {
+            failChange(error)
+            return false
+        }
+        await reload()
+        return true
+    }
+
+    private func failChange(_ error: Error) {
+        errorFromChange = true
+        fail(error)
+    }
+
+    private func fail(_ error: Error) {
+        self.error = GroupRulePresentation.message(error, host: host)
+        onError?(error)
+    }
+}
diff --git a/app/Halo/Server/MembersModel.swift b/app/Halo/Server/MembersModel.swift
index 88ed2521b4cc2541a4edcf972075954e6292caa7..c09398fb479915bca350b0e316257a41ac1f8fa7 100644
--- a/app/Halo/Server/MembersModel.swift
+++ b/app/Halo/Server/MembersModel.swift
@@ -58,6 +58,16 @@ enum MemberPresentation {
         }
     }
 
+    /// "via halo-ops, halo-users" under a member the directory groups keep; nil for one added by hand.
+    static func viaLine(_ member: MemberInfo) -> String? {
+        member.viaGroups.isEmpty ? nil : "via " + member.viaGroups.joined(separator: ", ")
+    }
+
+    /// What to say before changing a rule-managed member by hand (R17); nil for anyone else.
+    static func handEditWarning(for member: MemberInfo) -> String? {
+        member.viaGroups.isEmpty ? nil : "Editing by hand stops their groups from managing them."
+    }
+
     /// "ada (you)" for the current user.
     static func displayName(_ member: MemberInfo) -> String {
         member.isMe ? "\(member.username) (you)" : member.username
@@ -232,21 +242,27 @@ final class MembersModel {
     }
 }
 
-/// The Add Member search: live results, debounced, the latest query wins.
+/// A live search: results, debounced, the latest query wins. Add Member searches people with it,
+/// Add Group Rule searches directory groups.
 @MainActor
 @Observable
-final class UserSearchModel {
-    private(set) var results: [UserCandidate] = []
+final class SearchModel<Item: Sendable> {
+    private(set) var results: [Item] = []
     private(set) var searching = false
     var error: String?
     @ObservationIgnored let debounce: Duration
-    @ObservationIgnored private let search: (String) async throws -> [UserCandidate]
+    @ObservationIgnored private let search: (String) async throws -> [Item]
+    /// How a failure reads (the default is the app-wide wording).
+    @ObservationIgnored private let describe: (Error) -> String
     @ObservationIgnored private var task: Task<Void, Never>?
     /// Calls to the server so far (a test hook).
     @ObservationIgnored private(set) var searchCount = 0
 
-    init(debounce: Duration = .milliseconds(300), search: @escaping (String) async throws -> [UserCandidate]) {
+    init(debounce: Duration = .milliseconds(300),
+         describe: @escaping (Error) -> String = { presentableMessage($0) },
+         search: @escaping (String) async throws -> [Item]) {
         self.debounce = debounce
+        self.describe = describe
         self.search = search
     }
 
@@ -281,12 +297,15 @@ final class UserSearchModel {
         } catch {
             guard !Task.isCancelled else { return }
             results = []
-            self.error = presentableMessage(error)
+            self.error = describe(error)
         }
         searching = false
     }
 }
 
+/// The Add Member search.
+typealias UserSearchModel = SearchModel<UserCandidate>
+
 /// "Shared by *name*" in "Vault from *host*…". It rests on the server's unverified data, so the
 /// only badge it can carry is the warning "Key changed"; "Verified" and "New" wait until the
 /// vault is added and its log checked.
diff --git a/app/Halo/Server/MembersSheet.swift b/app/Halo/Server/MembersSheet.swift
index 895914b5cfc21d618c322e8afe10c989900a3510..862b74b883314a8a0ac520f60e17e9500d6729f2 100644
--- a/app/Halo/Server/MembersSheet.swift
+++ b/app/Halo/Server/MembersSheet.swift
@@ -8,13 +8,14 @@ struct MembersSheet: View {
     let vault: VaultStore
     let server: ServerStore
     @State private var model: MembersModel?
+    @State private var groups: DirectoryGroupsModel?
     @State private var loadError: String?
 
     var body: some View {
         NavigationStack {
             Group {
-                if let model {
-                    MembersContent(vault: vault, model: model, dismissSheet: { dismiss() })
+                if let model, let groups {
+                    MembersContent(vault: vault, model: model, groups: groups, dismissSheet: { dismiss() })
                 } else if let loadError {
                     ContentUnavailableView("Members unavailable", systemImage: "person.2.slash",
                                            description: Text(loadError))
@@ -38,8 +39,14 @@ struct MembersSheet: View {
                 let members = try await server.vaultMembers(entryId: vault.id)
                 let created = MembersModel(members: members)
                 created.onError = { error in vault.noteOpenError(error) }
+                let createdGroups = DirectoryGroupsModel(members: members, host: server.host,
+                                                         isManager: { [weak created] in created?.isManager ?? false })
+                createdGroups.onError = { error in vault.noteOpenError(error) }
                 model = created
-                await created.reload()
+                groups = createdGroups
+                async let loadMembers: Void = created.reload()
+                async let loadGroups: Void = createdGroups.reload()
+                _ = await (loadMembers, loadGroups)
             } catch {
                 vault.noteOpenError(error)
                 loadError = presentableMessage(error)
@@ -51,8 +58,11 @@ struct MembersSheet: View {
 private struct MembersContent: View {
     let vault: VaultStore
     let model: MembersModel
+    let groups: DirectoryGroupsModel
     let dismissSheet: () -> Void
     @State private var adding = false
+    @State private var addingGroupRule = false
+    @State private var removingRule: GroupRuleInfo?
     @State private var editing: MemberInfo?
     @State private var verifying: MemberInfo?
     @State private var removing: MemberInfo?
@@ -83,6 +93,28 @@ private struct MembersContent: View {
                 // Not on the Section: an identifier there replaces every row's own.
                 Text("Members").accessibilityIdentifier("membersList")
             }
+            if model.isManager || !groups.rules.isEmpty || groups.error != nil {
+                Section {
+                    if let error = groups.error {
+                        Label(error, systemImage: "exclamationmark.triangle")
+                            .foregroundStyle(.red)
+                            .accessibilityIdentifier("groupsError")
+                    }
+                    ForEach(groups.rules, id: \.ruleId) { rule in
+                        GroupRuleRow(rule: rule, canRemove: groups.canManage, remove: { removingRule = rule })
+                    }
+                    if groups.rules.isEmpty && groups.loaded && groups.error == nil {
+                        Text("No group rules.").font(.caption).foregroundStyle(.secondary)
+                    }
+                    if groups.canManage {
+                        Button("Add Group Rule…", systemImage: "person.3") { addingGroupRule = true }
+                            .accessibilityIdentifier("members.groups.add")
+                    }
+                    Text(GroupRulePresentation.trustLine).font(.caption).foregroundStyle(.secondary)
+                } header: {
+                    Text("Directory groups").accessibilityIdentifier("members.groups")
+                }
+            }
             Section {
                 if savedSignIns.isEmpty {
                     Text("None. A sign-in saved for one computer appears here.")
@@ -112,6 +144,7 @@ private struct MembersContent: View {
         .disabled(model.working && !model.loaded)
         .onAppear(perform: loadSavedSignIns)
         .sheet(isPresented: $adding) { AddMemberSheet(model: model) }
+        .sheet(isPresented: $addingGroupRule) { AddGroupRuleSheet(model: model, groups: groups) }
         .sheet(item: $editing) { EditMemberSheet(model: model, member: $0) }
         .sheet(item: $verifying) { VerifyFingerprintSheet(model: model, member: $0) }
         .confirmationDialog(
@@ -126,6 +159,18 @@ private struct MembersContent: View {
         } message: { member in
             Text("\(member.username) loses access at once. Halo then rotates the vault's keys, so what they saw stays closed to them from now on.")
         }
+        .confirmationDialog(
+            "Remove the rule for \(removingRule?.groupName ?? "")?", isPresented: Binding(
+                get: { removingRule != nil }, set: { if !$0 { removingRule = nil } }),
+            presenting: removingRule
+        ) { rule in
+            Button("Remove Rule", role: .destructive) {
+                Task { await groups.remove(rule); await model.reload() }
+            }
+            .accessibilityIdentifier("groupRuleRemoveConfirm")
+        } message: { rule in
+            Text(GroupRulePresentation.removeMessage(rule))
+        }
         .confirmationDialog("Leave \(vault.name)?", isPresented: $leaving) {
             Button("Leave Vault", role: .destructive) {
                 Task {
@@ -175,6 +220,12 @@ private struct MemberRow: View {
                 Text("\(MemberPresentation.roleTitle(member.role)) · \(MemberPresentation.scopeSummary(member.scope))")
                     .font(.caption)
                     .foregroundStyle(.secondary)
+                if let via = MemberPresentation.viaLine(member) {
+                    Text(via)
+                        .font(.caption)
+                        .foregroundStyle(.secondary)
+                        .accessibilityIdentifier("members.viaGroups.\(member.username)")
+                }
             }
             Spacer()
             Text(badge.title)
@@ -225,15 +276,7 @@ private struct RoleScopeFields: View {
             }
             .accessibilityIdentifier("memberScope")
             if draft.scopeKind == .selected {
-                if credentials.isEmpty {
-                    Text("This vault has no credentials yet.").font(.caption).foregroundStyle(.secondary)
-                }
-                ForEach(credentials, id: \.id) { choice in
-                    Toggle(choice.name, isOn: Binding(
-                        get: { draft.selected.contains(choice.id) },
-                        set: { if $0 { draft.selected.insert(choice.id) } else { draft.selected.remove(choice.id) } }))
-                    .accessibilityIdentifier("memberCredential-\(choice.name)")
-                }
+                CredentialChecklist(draft: $draft, credentials: credentials)
             }
         } else {
             Text("A Manager always has access to all credentials.").font(.caption).foregroundStyle(.secondary)
@@ -241,6 +284,183 @@ private struct RoleScopeFields: View {
     }
 }
 
+/// The credential checklist for scope Selected (Add Member, Change and Add Group Rule).
+private struct CredentialChecklist: View {
+    @Binding var draft: MemberDraft
+    let credentials: [CredentialChoice]
+
+    var body: some View {
+        if credentials.isEmpty {
+            Text("This vault has no credentials yet.").font(.caption).foregroundStyle(.secondary)
+        }
+        ForEach(credentials, id: \.id) { choice in
+            Toggle(choice.name, isOn: Binding(
+                get: { draft.selected.contains(choice.id) },
+                set: { if $0 { draft.selected.insert(choice.id) } else { draft.selected.remove(choice.id) } }))
+            .accessibilityIdentifier("memberCredential-\(choice.name)")
+        }
+    }
+}
+
+private struct GroupRuleRow: View {
+    let rule: GroupRuleInfo
+    let canRemove: Bool
+    let remove: () -> Void
+
+    var body: some View {
+        HStack {
+            VStack(alignment: .leading, spacing: 2) {
+                Text(rule.groupName)
+                Text("\(GroupRulePresentation.summary(rule)) · \(GroupRulePresentation.people(rule))")
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+                if rule.removedByAdmin {
+                    Text(GroupRulePresentation.removedByAdmin)
+                        .font(.caption2)
+                        .foregroundStyle(.orange)
+                }
+            }
+            Spacer()
+            if canRemove {
+                Button("Remove…", systemImage: "trash", role: .destructive, action: remove)
+                    .labelStyle(.iconOnly)
+                    .buttonStyle(.borderless)
+                    .accessibilityIdentifier("groupRuleRemove-\(rule.groupName)")
+            }
+        }
+        .contextMenu {
+            if canRemove { Button("Remove…", role: .destructive, action: remove) }
+        }
+        .swipeActions {
+            if canRemove { Button("Remove…", role: .destructive, action: remove) }
+        }
+        .accessibilityElement(children: .contain)
+        .accessibilityIdentifier("groupRule-\(rule.groupName)")
+    }
+}
+
+/// A row of choices with one picked, each with its own identifier (a segmented picker's
+/// segments can't carry one).
+private struct ChoiceRow<Value: Hashable>: View {
+    let title: String
+    let choices: [(value: Value, title: String, id: String)]
+    @Binding var selection: Value
+
+    var body: some View {
+        LabeledContent(title) {
+            HStack {
+                ForEach(choices, id: \.id) { choice in
+                    Button {
+                        selection = choice.value
+                    } label: {
+                        Label(choice.title, systemImage: selection == choice.value ? "checkmark.circle.fill" : "circle")
+                    }
+                    .buttonStyle(.borderless)
+                    .accessibilityIdentifier(choice.id)
+                    .accessibilityAddTraits(selection == choice.value ? .isSelected : [])
+                }
+            }
+        }
+    }
+}
+
+/// Add Group Rule…: find a directory group, pick a role and which credentials its people get.
+struct AddGroupRuleSheet: View {
+    @Environment(\.dismiss) private var dismiss
+    let model: MembersModel
+    let groups: DirectoryGroupsModel
+    @State private var query = ""
+    @State private var search: SearchModel<DirectoryGroupInfo>?
+    @State private var picked: DirectoryGroupInfo?
+    @State private var draft = MemberDraft()
+    @State private var credentials: [CredentialChoice] = []
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                if let error = groups.error {
+                    Text(error).foregroundStyle(.red).accessibilityIdentifier("addGroupRuleError")
+                }
+                if groups.working { ProgressView().accessibilityIdentifier("groups.working") }
+                Section("Find a group") {
+                    TextField("Search by group name", text: $query)
+                        .autocorrectionDisabled()
+                        #if os(iOS)
+                        .textInputAutocapitalization(.never)
+                        #endif
+                        .accessibilityIdentifier("groups.search")
+                        .onChange(of: query) { search?.queryChanged(query) }
+                    if let search {
+                        if search.searching { ProgressView() }
+                        if let error = search.error { Text(error).foregroundStyle(.red).accessibilityIdentifier("groupSearchError") }
+                        ForEach(search.results, id: \.dn) { group in
+                            Button { picked = group } label: {
+                                HStack {
+                                    Text(group.name)
+                                    Spacer()
+                                    if picked?.dn == group.dn { Image(systemName: "checkmark") }
+                                }
+                                .contentShape(Rectangle())
+                            }
+                            .buttonStyle(.plain)
+                            .accessibilityIdentifier("groups.result.\(group.name)")
+                        }
+                    }
+                }
+                if let picked {
+                    Section(picked.name) {
+                        ChoiceRow(title: "Role",
+                                  choices: [(MemberRole.viewer, "Viewer", "groups.role.viewer"),
+                                            (.editor, "Editor", "groups.role.editor")],
+                                  selection: $draft.role)
+                        ChoiceRow(title: "Credentials",
+                                  choices: [(MemberDraft.ScopeKind.all, "All", "groups.scope.all"),
+                                            (.none, "None", "groups.scope.none"),
+                                            (.selected, "Selected", "groups.scope.selected")],
+                                  selection: $draft.scopeKind)
+                        if draft.scopeKind == .selected {
+                            CredentialChecklist(draft: $draft, credentials: credentials)
+                        }
+                        Text("Everyone in the group gets this. A rule never makes a Manager; add Managers by hand.")
+                            .font(.caption).foregroundStyle(.secondary)
+                    }
+                }
+                Text(GroupRulePresentation.trustLine).font(.caption).foregroundStyle(.secondary)
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Add Group Rule")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) {
+                    Button("Cancel") { dismiss() }.disabled(groups.working)
+                }
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Add") {
+                        guard let picked else { return }
+                        Task {
+                            if await groups.add(group: picked, draft: draft) {
+                                await model.reload()
+                                dismiss()
+                            }
+                        }
+                    }
+                    .disabled(picked == nil || !draft.isComplete || groups.working)
+                    .accessibilityIdentifier("groups.save")
+                }
+            }
+        }
+        #if os(macOS)
+        .frame(minWidth: 480, minHeight: 520)
+        #endif
+        .task {
+            groups.clearError()
+            search = SearchModel<DirectoryGroupInfo>(describe: { [groups] in groups.describe($0) }) { [groups] in
+                try await groups.search($0)
+            }
+            credentials = await model.credentials()
+        }
+    }
+}
+
 /// Add Member…: search, check their fingerprint, pick a role and scope.
 struct AddMemberSheet: View {
     @Environment(\.dismiss) private var dismiss
@@ -352,6 +572,7 @@ struct EditMemberSheet: View {
     let member: MemberInfo
     @State private var draft: MemberDraft
     @State private var credentials: [CredentialChoice] = []
+    @State private var warning = false
 
     init(model: MembersModel, member: MemberInfo) {
         self.model = model
@@ -377,12 +598,22 @@ struct EditMemberSheet: View {
                 ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                 ToolbarItem(placement: .confirmationAction) {
                     Button("Save") {
-                        Task { if await model.change(userId: member.userId, draft: draft) { dismiss() } }
+                        if MemberPresentation.handEditWarning(for: member) != nil {
+                            warning = true
+                        } else {
+                            save()
+                        }
                     }
                     .disabled(!draft.isComplete || model.working)
                     .accessibilityIdentifier("memberChangeConfirm")
                 }
             }
+            .confirmationDialog("Change \(member.username) by hand?", isPresented: $warning) {
+                Button("Change by Hand") { save() }
+                    .accessibilityIdentifier("memberChangeByHandConfirm")
+            } message: {
+                Text(MemberPresentation.handEditWarning(for: member) ?? "")
+            }
         }
         #if os(macOS)
         .frame(minWidth: 460, minHeight: 420)
@@ -392,6 +623,10 @@ struct EditMemberSheet: View {
             credentials = await model.credentials()
         }
     }
+
+    private func save() {
+        Task { if await model.change(userId: member.userId, draft: draft) { dismiss() } }
+    }
 }
 
 /// Verify…: both fingerprints as digits and QR codes, Mark as Verified, and on iPhone Scan
diff --git a/app/HaloTests/DirectoryGroupsModelTests.swift b/app/HaloTests/DirectoryGroupsModelTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..9115cd21bebfa1490ecd4e198a12756d1d37eda8
--- /dev/null
+++ b/app/HaloTests/DirectoryGroupsModelTests.swift
@@ -0,0 +1,168 @@
+import XCTest
+@testable import Halo
+
+@MainActor
+final class DirectoryGroupsModelTests: XCTestCase {
+    private let fp = FingerprintInfo(digits: "12345", qrPayload: "halo-fp:u:00")
+
+    private func rule(_ name: String, role: MemberRole = .viewer, scope: CredentialScope = .none,
+                      people: UInt32 = 3, removed: Bool = false) -> GroupRuleInfo {
+        GroupRuleInfo(ruleId: "r-\(name)", groupDn: "cn=\(name),dc=x", groupName: name, role: role, scope: scope,
+                      matchingUsers: people, removedByAdmin: removed)
+    }
+
+    private func model(_ fake: FakeMembers, manager: Bool = true) -> DirectoryGroupsModel {
+        DirectoryGroupsModel(members: fake, host: "acme.example", isManager: { manager })
+    }
+
+    func testTheListShowsRulesWithTheirSummaries() async {
+        let fake = FakeMembers()
+        fake.groupRules = [rule("halo-ops", role: .editor, scope: .selected(credentialIds: ["c1"]), people: 1),
+                           rule("halo-users", removed: true)]
+        let groups = model(fake)
+        await groups.reload()
+        XCTAssertTrue(groups.loaded)
+        XCTAssertEqual(groups.rules.map(\.groupName), ["halo-ops", "halo-users"])
+        XCTAssertEqual(GroupRulePresentation.summary(groups.rules[0]), "Editor · 1 credential")
+        XCTAssertEqual(GroupRulePresentation.people(groups.rules[0]), "1 person")
+        XCTAssertEqual(GroupRulePresentation.people(groups.rules[1]), "3 people")
+        XCTAssertTrue(groups.rules[1].removedByAdmin)
+        XCTAssertEqual(GroupRulePresentation.removedByAdmin, "Removed by an administrator")
+        XCTAssertEqual(GroupRulePresentation.trustLine, "Halo trusts this server to say who is in each group.")
+    }
+
+    func testAddingARuleForEachScopeReloadsTheList() async {
+        let fake = FakeMembers()
+        let groups = model(fake)
+        let group = DirectoryGroupInfo(dn: "cn=halo-ops,dc=x", name: "halo-ops")
+        let drafts = [MemberDraft(role: .viewer, scope: .none), MemberDraft(role: .editor, scope: .all),
+                      MemberDraft(role: .viewer, scope: .selected(credentialIds: ["c1"]))]
+        for draft in drafts {
+            let added = await groups.add(group: group, draft: draft)
+            XCTAssertTrue(added)
+        }
+        XCTAssertEqual(fake.calls, ["addRule halo-ops viewer none", "rules",
+                                    "addRule halo-ops editor all", "rules",
+                                    "addRule halo-ops viewer selected(credentialIds: [\"c1\"])", "rules"])
+    }
+
+    func testRemovingARuleSignsItsRemovalAndReloads() async {
+        let fake = FakeMembers()
+        fake.groupRules = [rule("halo-ops")]
+        let groups = model(fake)
+        await groups.reload()
+        let removed = await groups.remove(groups.rules[0])
+        XCTAssertTrue(removed)
+        XCTAssertEqual(fake.calls, ["rules", "removeRule r-halo-ops", "rules"])
+        XCTAssertEqual(GroupRulePresentation.removeMessage(rule("halo-ops")),
+                       "People who are only in this vault through halo-ops lose access.")
+    }
+
+    func testANonManagerReadsButNeverCallsTheCore() async {
+        let fake = FakeMembers()
+        fake.groupRules = [rule("halo-ops")]
+        let groups = model(fake, manager: false)
+        await groups.reload()
+        XCTAssertFalse(groups.canManage)
+        XCTAssertEqual(groups.rules.count, 1)
+        let added = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
+        let removed = await groups.remove(groups.rules[0])
+        XCTAssertFalse(added)
+        XCTAssertFalse(removed)
+        XCTAssertEqual(groups.error, "Only Managers can change group rules.")
+        XCTAssertEqual(fake.calls, ["rules"])
+    }
+
+    func testSearchDebouncesAndAsksForTheLatestQuery() async {
+        let fake = FakeMembers()
+        fake.groups = [DirectoryGroupInfo(dn: "d1", name: "halo-ops"), DirectoryGroupInfo(dn: "d2", name: "halo-users"),
+                       DirectoryGroupInfo(dn: "d3", name: "sales")]
+        let groups = model(fake)
+        let search = SearchModel<DirectoryGroupInfo>(debounce: .milliseconds(80)) { try await groups.search($0) }
+        search.queryChanged("h")
+        search.queryChanged("halo")
+        search.queryChanged("halo-o")
+        await search.settled()
+        XCTAssertEqual(fake.calls, ["searchGroups halo-o"])
+        XCTAssertEqual(search.results.map(\.name), ["halo-ops"])
+    }
+
+    func testDirectoryDownAndNotAllowedReadInline() async {
+        let fake = FakeMembers()
+        let groups = model(fake)
+        fake.failing = HaloError.Failed(kind: .directoryUnavailable, message: "raw", retryable: true)
+        let search = SearchModel<DirectoryGroupInfo>(debounce: .milliseconds(1), describe: { groups.describe($0) }) {
+            try await groups.search($0)
+        }
+        search.queryChanged("x")
+        await search.settled()
+        XCTAssertEqual(search.error, "acme.example can't reach its directory. Try again later.")
+        await groups.reload()
+        XCTAssertEqual(groups.error, "acme.example can't reach its directory. Try again later.")
+        fake.failing = HaloError.Failed(kind: .notAllowed, message: "raw", retryable: false)
+        var reported: Error?
+        groups.onError = { reported = $0 }
+        let added = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
+        XCTAssertFalse(added)
+        XCTAssertEqual(groups.error, "Only Managers can change group rules.")
+        XCTAssertNotNil(reported)
+        fake.failing = nil
+        await groups.reload()
+        XCTAssertEqual(groups.error, "Only Managers can change group rules.",
+                       "a background refresh doesn't hide a failed change")
+        let ok = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
+        XCTAssertTrue(ok)
+        XCTAssertNil(groups.error, "the next change that works clears it")
+    }
+
+    func testTwoAddsAtOnceMakeOneCall() async {
+        let fake = FakeMembers()
+        let groups = model(fake)
+        let group = DirectoryGroupInfo(dn: "d", name: "halo-ops")
+        async let first = groups.add(group: group, draft: MemberDraft())
+        async let second = groups.add(group: group, draft: MemberDraft())
+        let results = await [first, second]
+        XCTAssertEqual(results.filter { $0 }.count, 1)
+        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("addRule") }.count, 1)
+        XCTAssertFalse(groups.working)
+    }
+
+    func testAFailedAddShowsTheErrorAndReloadsNothing() async {
+        let fake = FakeMembers()
+        fake.groupRules = [rule("keep")]
+        let groups = model(fake)
+        await groups.reload()
+        fake.failing = HaloError.Failed(kind: .directoryUnavailable, message: "raw", retryable: true)
+        let added = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
+        XCTAssertFalse(added)
+        XCTAssertEqual(groups.error, "acme.example can't reach its directory. Try again later.")
+        XCTAssertEqual(groups.rules.map(\.groupName), ["keep"])
+        XCTAssertEqual(fake.calls.suffix(1), ["addRule n viewer none"], "no reload after a failure")
+        XCTAssertFalse(groups.working, "the sheet can be used again")
+    }
+
+    func testOnlyTheNewestListAnswerIsKept() async throws {
+        let fake = FakeMembers()
+        fake.firstRulesAnswerIsSlow = true
+        fake.groupRules = [rule("old")]
+        let groups = model(fake)
+        let first = Task { await groups.reload() }
+        while !fake.calls.contains("rules") { try await Task.sleep(for: .milliseconds(5)) }
+        fake.groupRules = [rule("new")]
+        await groups.reload()
+        await first.value
+        XCTAssertEqual(groups.rules.map(\.groupName), ["new"], "the slower, older answer is dropped")
+    }
+
+    func testRuleManagedMembersShowViaAndWarnBeforeAHandEdit() {
+        let byHand = MemberInfo(userId: "u1", username: "bea", role: .viewer, scope: .none, trust: .new,
+                                fingerprint: fp, isMe: false, departed: false, viaGroups: [])
+        var managed = byHand
+        managed.viaGroups = ["halo-ops", "halo-users"]
+        XCTAssertNil(MemberPresentation.viaLine(byHand))
+        XCTAssertNil(MemberPresentation.handEditWarning(for: byHand))
+        XCTAssertEqual(MemberPresentation.viaLine(managed), "via halo-ops, halo-users")
+        XCTAssertEqual(MemberPresentation.handEditWarning(for: managed),
+                       "Editing by hand stops their groups from managing them.")
+    }
+}
diff --git a/app/HaloTests/MembersModelTests.swift b/app/HaloTests/MembersModelTests.swift
index b1f67bba9902053833baf78fdfe26ec3ee667bba..4288549085058052dcf7078033e4cabfacc89a49 100644
--- a/app/HaloTests/MembersModelTests.swift
+++ b/app/HaloTests/MembersModelTests.swift
@@ -40,7 +40,14 @@ final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
     }
     var groupRules: [GroupRuleInfo] = []
     var groups: [DirectoryGroupInfo] = []
-    func rules() throws -> [GroupRuleInfo] { try record("rules"); return groupRules }
+    /// The first `rules()` answers late, with what it saw when it was asked (a test hook).
+    var firstRulesAnswerIsSlow = false
+    func rules() throws -> [GroupRuleInfo] {
+        try record("rules")
+        let seen = lock.withLock { groupRules }
+        if firstRulesAnswerIsSlow, calls.filter({ $0 == "rules" }).count == 1 { Thread.sleep(forTimeInterval: 0.3) }
+        return seen
+    }
     func searchGroups(query: String) throws -> [DirectoryGroupInfo] {
         try record("searchGroups \(query)")
         return groups.filter { $0.name.hasPrefix(query) }
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(app): manage directory group rules from a vault's members

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 4: test(app): add the directory sign-in and group rule UI story

**Draft commit:** `c43d5e7` (the tree this task must reproduce outside `docs/`).

**Files:**
- Create `app/HaloUITests/DirectoryFlowTests.swift`
- Modify `app/HaloUITests/ServerFlowTests.swift`
- Modify `app/HaloUITests/UITestSupport.swift`

**Interfaces:**
- `TestServer.haloServerCode(for:)` (writes the username to the code port); `signInToHaloServer(password:codeFor:enrolling:)` with defaults that keep existing callers unchanged; `DirectoryFlowTests.testADirectoryUserJoinsAVaultThroughAGroupRule`.

**Tests:** The four-launch story against a fresh `test-halo-server`; the whole iPhone UI suite (27 run, 14 passed, 13 skipped, 0 failed).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/app/HaloUITests/DirectoryFlowTests.swift b/app/HaloUITests/DirectoryFlowTests.swift
new file mode 100644
index 0000000000000000000000000000000000000000..91e267ff8c2158838a7742aad5607808f7580a35
--- /dev/null
+++ b/app/HaloUITests/DirectoryFlowTests.swift
@@ -0,0 +1,179 @@
+import XCTest
+
+/// Directory accounts and group rules (slice 4 spec), against `test-halo-server` (skipped
+/// without it). ada (local) makes the vault "Ops" with a credential and adds a halo-ops
+/// Viewer/None rule. dana (a directory user, a fresh data folder) signs in: two-factor
+/// setup, key pair, no Change Password. ada signs in again and her app fulfils dana's grant
+/// ("via halo-ops"). dana signs in again and adds Ops from "Vault from host…": View only, the
+/// computer visible and the credential not. One launch after another, as one XCUITest run
+/// drives one simulator. It needs a freshly started `test-halo-server` (dana must not have
+/// enrolled yet): restart the server before running it again.
+final class DirectoryFlowTests: XCTestCase {
+    #if os(iOS)
+    private static let danaPassword = "directory-pass"
+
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
+    @MainActor
+    private func closeMembers(in app: XCUIApplication) {
+        app.buttons["membersDone"].tap()
+        let done = app.buttons["settingsDone"]
+        XCTAssertTrue(done.waitForExistence(timeout: 5))
+        done.tap()
+    }
+
+    /// Sign In Again from the lock screen as `user`, then unlock the key pair.
+    @MainActor
+    private func signInAgain(_ app: XCUIApplication, as user: String, password: String? = nil, directory: Bool = false) {
+        let again = app.buttons["lockSignInAgain-127.0.0.1"]
+        XCTAssertTrue(again.waitForExistence(timeout: 30), app.debugDescription)
+        again.tap()
+        if directory {
+            app.signInToHaloServer(user: user, password: password ?? TestServer.haloServerPassword, codeFor: user)
+        } else {
+            app.signInToHaloServer(user: user)
+        }
+        app.setUpOrUnlockKeyPair()
+    }
+
+    @MainActor
+    func testADirectoryUserJoinsAVaultThroughAGroupRule() throws {
+        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
+        let tag = Int.random(in: 1000...9999)
+        let vaultName = "Ops \(tag)"
+        let computer = "ops\(tag)"
+        let key = "Laptop\(tag)"
+        let adaData = "uitest-\(UUID().uuidString)"
+        let danaData = "uitest-\(UUID().uuidString)"
+
+        // 1. ada: a vault with a computer and a credential, and the halo-ops rule.
+        let ada = XCUIApplication.launchedForServer(dataName: adaData, reset: true)
+        ada.buttons["signInToServer"].tap()
+        ada.signInToHaloServer()
+        ada.setUpOrUnlockKeyPair()
+        let name = ada.textFields["newServerVaultName"]
+        XCTAssertTrue(name.waitForExistence(timeout: 30), ada.debugDescription)
+        name.tap(); name.typeText(vaultName)
+        ada.buttons["createServerVault"].tap()
+        let adaHeader = ada.element("vaultHeader-\(vaultName)")
+        XCTAssertTrue(adaHeader.waitForExistence(timeout: 30), ada.debugDescription)
+        ada.addComputer(computer, address: "192.0.2.20")
+        XCTAssertTrue(ada.buttons["node-\(computer)"].waitForExistence(timeout: 10), ada.debugDescription)
+        XCTAssertTrue(adaHeader.waitForLabel(containing: "Synced", timeout: 60), adaHeader.label)
+        ada.buttons["credentialsButton"].tap()
+        ada.buttons["addCredential"].tap()
+        ada.buttons["generateSshKey"].tap()
+        let keyName = ada.textFields["keyName"]
+        XCTAssertTrue(keyName.waitForExistence(timeout: 10), ada.debugDescription)
+        keyName.tap(); keyName.typeText(key)
+        ada.buttons["generateKey"].tap()
+        XCTAssertTrue(ada.staticTexts["publicKeyLine"].waitForExistence(timeout: 20), ada.debugDescription)
+        ada.buttons["generateDone"].tap()
+        XCTAssertTrue(ada.buttons["credential-\(key)"].waitForExistence(timeout: 10), ada.debugDescription)
+        let credentialsDone = ada.buttons["credentialsDone"]
+        if credentialsDone.waitForExistence(timeout: 3) { credentialsDone.tap() }
+        XCTAssertTrue(adaHeader.waitForLabel(containing: "Synced", timeout: 60), adaHeader.label)
+
+        openMembers(in: ada)
+        XCTAssertTrue(ada.element("member-ada").waitForExistence(timeout: 30), ada.debugDescription)
+        let groups = ada.element("members.groups")
+        groups.scrollIntoView(in: ada)
+        XCTAssertTrue(groups.waitForExistence(timeout: 10), ada.debugDescription)
+        let addRule = ada.buttons["members.groups.add"]
+        addRule.scrollIntoView(in: ada)
+        XCTAssertTrue(addRule.waitForExistence(timeout: 10), ada.debugDescription)
+        addRule.tap()
+        let search = ada.textFields["groups.search"]
+        XCTAssertTrue(search.waitForExistence(timeout: 10), ada.debugDescription)
+        search.tap(); search.typeText("halo-o")
+        let result = ada.element("groups.result.halo-ops")
+        XCTAssertTrue(result.waitForExistence(timeout: 30), ada.debugDescription)
+        result.tap()
+        let viewer = ada.buttons["groups.role.viewer"]
+        XCTAssertTrue(viewer.waitForExistence(timeout: 10), ada.debugDescription)
+        viewer.tap()
+        ada.buttons["groups.scope.none"].tap()
+        ada.buttons["groups.save"].tap()
+        let rule = ada.element("groupRule-halo-ops")
+        XCTAssertTrue(rule.waitForExistence(timeout: 60), ada.debugDescription)
+        closeMembers(in: ada)
+        ada.terminate()
+
+        // 2. dana (directory): two-factor setup and key pair.
+        let dana = XCUIApplication.launchedForServer(dataName: danaData, reset: true)
+        dana.buttons["signInToServer"].tap()
+        dana.signInToHaloServer(user: "dana", password: Self.danaPassword, codeFor: "dana", enrolling: true)
+        // A fresh server has never seen dana, so it asks her to set up two-factor.
+        let enrolCode = dana.textFields["server.enrol.code"]
+        let signInCode = dana.textFields["server.signin.code"]
+        let either = NSPredicate { _, _ in enrolCode.exists || signInCode.exists }
+        _ = XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: either, object: nil)], timeout: 60)
+        XCTAssertFalse(signInCode.exists, "restart test-halo-server: this story needs a fresh server (dana is already enrolled)")
+        XCTAssertTrue(enrolCode.exists, dana.debugDescription)
+        XCTAssertTrue(dana.element("server.enrol.secret").exists, dana.debugDescription)
+        let first = TestServer.haloServerCode(for: "dana")
+        XCTAssertEqual(first.count, 6, first)
+        enrolCode.tap(); enrolCode.typeText(first)
+        dana.buttons["server.enrol.continue"].tap()
+        dana.setUpOrUnlockKeyPair()
+        // Signed in with no vaults yet: the sign-in sheet's vault list, then Done.
+        let done = dana.buttons["serverVaultsDone"]
+        XCTAssertTrue(done.waitForExistence(timeout: 30), dana.debugDescription)
+        done.tap()
+        // With no vault yet, Welcome has no Settings: the account is checked in step 4.
+        XCTAssertTrue(dana.buttons["createVault"].waitForExistence(timeout: 10), dana.debugDescription)
+        dana.terminate()
+
+        // 3. ada again: signs in again; her app fulfils dana's pending grant.
+        let ada2 = XCUIApplication.launchedForServer(dataName: adaData, reset: false)
+        signInAgain(ada2, as: "ada")
+        XCTAssertTrue(ada2.buttons["node-\(computer)"].waitForExistence(timeout: 30), ada2.debugDescription)
+        openMembers(in: ada2)
+        XCTAssertTrue(ada2.element("member-dana").waitForExistence(timeout: 120), ada2.debugDescription)
+        XCTAssertTrue(ada2.element("members.viaGroups.dana").waitForExistence(timeout: 120), ada2.debugDescription)
+        XCTAssertTrue(ada2.element("members.viaGroups.dana").label.contains("halo-ops"), ada2.element("members.viaGroups.dana").label)
+        closeMembers(in: ada2)
+        ada2.terminate()
+
+        // 4. dana again: adds Ops from the host, View only, the computer but no credential.
+        let dana2 = XCUIApplication.launchedForServer(dataName: danaData, reset: false)
+        // No vault, so no lock screen: Welcome's Sign in to a server, as dana again.
+        dana2.buttons["signInToServer"].tap()
+        dana2.signInToHaloServer(user: "dana", password: Self.danaPassword, codeFor: "dana")
+        dana2.setUpOrUnlockKeyPair()
+        let rows = dana2.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'"))
+        XCTAssertTrue(rows.firstMatch.waitForExistence(timeout: 60), dana2.debugDescription)
+        XCTAssertEqual(rows.count, 1, "dana should see exactly one vault to add (a fresh server)")
+        rows.firstMatch.tap()
+        dana2.buttons["serverVaultsDone"].tap()
+        let header = dana2.element("vaultHeader-\(vaultName)")
+        XCTAssertTrue(header.waitForExistence(timeout: 60), dana2.debugDescription)
+        XCTAssertTrue(dana2.buttons["node-\(computer)"].waitForExistence(timeout: 60), dana2.debugDescription)
+        XCTAssertTrue(header.waitForLabel(containing: "View only", timeout: 60), header.label)
+        // Her account: a directory account has no Change Password.
+        dana2.buttons["settingsButton"].tap()
+        let account = dana2.buttons["serverAccount-127.0.0.1"]
+        account.scrollIntoView(in: dana2)
+        XCTAssertTrue(account.waitForExistence(timeout: 10), dana2.debugDescription)
+        account.tap()
+        XCTAssertTrue(dana2.element("server.account.directoryNote").waitForExistence(timeout: 10), dana2.debugDescription)
+        XCTAssertFalse(dana2.element("changeServerPassword").exists, "a directory account has no Change Password")
+        dana2.buttons["BackButton"].firstMatch.tap()
+        let settingsDone = dana2.buttons["settingsDone"]
+        XCTAssertTrue(settingsDone.waitForExistence(timeout: 5), dana2.debugDescription)
+        settingsDone.tap()
+        XCTAssertTrue(dana2.buttons["node-\(computer)"].exists, "the vault's list has settled")
+        dana2.buttons["credentialsButton"].tap()
+        XCTAssertTrue(dana2.element("credentialsList").waitForExistence(timeout: 10), dana2.debugDescription)
+        XCTAssertFalse(dana2.buttons["credential-\(key)"].waitForExistence(timeout: 3), "dana's scope is None")
+    }
+    #endif
+}
diff --git a/app/HaloUITests/ServerFlowTests.swift b/app/HaloUITests/ServerFlowTests.swift
index 7fd81c48ef6ce009948565e67ab13d7b8d206d52..c0c13f714cb09ddc667939b2145ff454790a569d 100644
--- a/app/HaloUITests/ServerFlowTests.swift
+++ b/app/HaloUITests/ServerFlowTests.swift
@@ -97,7 +97,12 @@ extension XCUIApplication {
 
     /// The Server… sheet's sign-in form, filled for `test-halo-server` (links and Sign In
     /// Again prefill the address and username).
-    func signInToHaloServer(user name: String = TestServer.haloServerUser) {
+    /// A directory user passes `password:` and `codeFor:` (the code port is then asked for that
+    /// user's code); `enrolling` stops after the password round, at Set Up Two-Factor.
+    func signInToHaloServer(user name: String = TestServer.haloServerUser,
+                            password plain: String = TestServer.haloServerPassword,
+                            codeFor codeUser: String? = nil,
+                            enrolling: Bool = false) {
         let url = textFields["serverURL"]
         XCTAssertTrue(url.waitForExistence(timeout: 10), debugDescription)
         if (url.value as? String) != TestServer.haloServerURL {
@@ -109,12 +114,14 @@ extension XCUIApplication {
             user.tap(); user.typeText(name)
         }
         let password = secureTextFields["serverPassword"]
-        password.tap(); password.typeText(TestServer.haloServerPassword)
+        password.tap(); password.typeText(plain)
         // The first round has no code field; the server asks for one.
         buttons["serverSignIn"].tap()
+        if enrolling { return }
         let code = textFields["server.signin.code"]
         XCTAssertTrue(code.waitForExistence(timeout: 10), debugDescription)
-        code.tap(); code.typeText(TestServer.haloServerCode())
+        code.tap()
+        code.typeText(codeUser.map { TestServer.haloServerCode(for: $0) } ?? TestServer.haloServerCode())
         buttons["serverSignIn"].tap()
     }
 
diff --git a/app/HaloUITests/UITestSupport.swift b/app/HaloUITests/UITestSupport.swift
index e6164883f21e37517a88a834681c181057463ecf..699e67c265a39d9cebeca4ccc2aa9602d6332ed6 100644
--- a/app/HaloUITests/UITestSupport.swift
+++ b/app/HaloUITests/UITestSupport.swift
@@ -188,9 +188,21 @@ enum TestServer {
 
     /// A TOTP code `test-halo-server` hasn't accepted yet. Each works once; the port waits up
     /// to 30 s for the next one, so this reads with a longer timeout than the logs.
-    static func haloServerCode() -> String {
+    static func haloServerCode() -> String { haloServerCode(asking: nil) }
+
+    /// The named user's next code (a directory user's pending enrolment's code until she has
+    /// enrolled), from the code port's second protocol.
+    /// Note: DirectoryFlowTests needs a freshly started `test-halo-server` (it expects dana's
+    /// first sign-in to ask for two-factor setup).
+    static func haloServerCode(for user: String) -> String { haloServerCode(asking: user) }
+
+    private static func haloServerCode(asking user: String?) -> String {
         guard let fd = connected(to: 8788) else { return "" }
         defer { close(fd) }
+        if let user {
+            let line = Array("\(user)\n".utf8)
+            _ = line.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
+        }
         var timeout = timeval(tv_sec: 40, tv_usec: 0)
         setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
         var data = Data()
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
test(app): add the directory sign-in and group rule UI story

ada creates a vault with a computer and a credential and adds a halo-ops
Viewer/None rule; dana (directory) signs in, sets up two-factor from the
code port's named-user protocol and her key pair; ada signs in again and
fulfils dana's grant; dana signs in again, adds the vault and sees it View
only with the computer and without the credential, and her account has no
Change Password. signInToHaloServer gains optional password/codeFor/enrolling
parameters; UITestSupport gains haloServerCode(for:).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````
