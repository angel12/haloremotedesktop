# Halo iCloud Sync — Plan F2: Swift CloudKit driver, Join and sync UI

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The app side of iCloud sync. F2 adds:
- the iCloud and push entitlements, and a container setting that only signed builds get;
- a `CKSyncEngine` driver that maps CloudKit records to Rust's passive `SyncEngine` (Plan F1);
- a `SyncController` for the driver's lifetime, the account checks and the user's actions;
- Settings → iCloud Sync, sidebar banners for a paused sync, the two-vault sheet, and a sidebar footer;
- Join from the Welcome screen;
- the manual two-device checklist.

**Architecture:**
- **`CloudRecords`:** maps `OutgoingRecord` to `CKRecord`, restoring the archived system fields so the change tag matches. It maps `CKRecord` back to `RemoteRecord`.
- **`CloudSyncDriver`:** an `actor` and `CKSyncEngineDelegate`.
  - It calls Rust synchronously and never awaits the engine inside a callback.
  - It registers Rust's `pending_changes` as saves or deletes.
  - It remembers each record's generation from the batch provider until the save is acknowledged.
- **`SyncController`:** `@MainActor @Observable`, owned by `CoreStore`. It holds the `SyncEngine`, a `CKContainer` (only when the build has a container), the driver and the Keychain store.
- **Rust decides everything:** phases, the header, two vaults and accounts. Swift asks CloudKit for the account and passes it in.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, CloudKit `CKSyncEngine` (iOS/macOS 26), XcodeGen, UniFFI 0.32 bindings from Plan F1.

**Spec:** `docs/superpowers/specs/2026-11-01-halo-icloud-sync-design.md` (§1, §5, §6, §8 Swift, §10), with the CloudKit spike `docs/superpowers/spikes/2026-10-20-cksyncengine-uniffi.md`.

**Builds on:** Plan F1, Tasks 1–6, on branch `claude/icloud-sync-cf6746`. The Swift API it uses is recorded in `docs/superpowers/plans/2026-11-01-halo-ffi-sync-swift-api.txt`.

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of F1's replayed result, then replayed task by task from this document onto a fresh one. These checks passed:
- the macOS and iOS Simulator builds after every task, with no warnings from `app/Halo/`;
- the macOS unit tests after every task (154 before Task 2, 159 after; 2 skipped without the test servers);
- on the iOS Simulator, `SyncTests` (5) and `SyncFlowTests` (2), plus the existing `VaultFlowTests`, `LibraryFlowTests` and `LaunchTests`.

Not run while planning: anything that talks to CloudKit. That needs the user's signed builds, which Task 4 sets up.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **Build the core and project before the first build of a session:**
  - `./scripts/build-xcframework.sh`
  - `xcodegen generate --spec app/project.yml`
- **Per-task gate (app):** after every task, these must pass with no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's and the linker's own warnings don't count):
  ```bash
  xcodegen generate --spec app/project.yml
  xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
  xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
  xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
  ```
  Tests that need `test-sshd`, `test-vncd` or `test-rdpd` skip when those aren't running.
- **Applying diffs:**
  - Each task's code is one unified diff against the previous task's result. Save it to a file and run `git apply <file>` from the repository root.
  - If it doesn't apply cleanly, stop and report.
- **No CloudKit in automated runs.** CI and agent builds are ad hoc (`CODE_SIGN_STYLE=Manual`) or unsigned (`CODE_SIGNING_ALLOWED=NO`), so `HALO_ICLOUD_CONTAINER` resolves empty. `SyncController.available` is then false, and nothing creates a `CKContainer`. Never hard-code the container anywhere else in Swift.
- **Secrets:** Swift never sees decrypted record data. The driver only moves envelopes. Passphrases for "Copy into the iCloud vault" go straight to Rust (`copyIntoRemoteVault`), as unlocking does.
- **Listeners hop:** `SyncBridge` callbacks only start a `Task`; they never block or call back synchronously.
- **Signed builds:**
  - The first signed run of each platform is done by the user in Xcode (Task 4).
  - Agents never sign with the user's account.
  - Agents never take full-screen screenshots, only the app window.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **Status glyph.** Spec §6's "sidebar footer glyph with a popover" is a one-line footer (symbol and text) that opens Settings. Paused states also appear as banners in the sidebar's banner section, each with its action.
- **Container setting.** `HALO_ICLOUD_CONTAINER` is derived from the signing style (`$(HALO_ICLOUD_CONTAINER_$(CODE_SIGN_STYLE)_$(CODE_SIGNING_ALLOWED))`), so CI needs no new flags. The Info.plist key is merged from `Halo/Resources/Halo-Info.plist`, which also carries iOS's `UIBackgroundModes = remote-notification`.
- **Foreground fetch.** The app fetches on every return to the foreground, not only after a real backgrounding, because macOS apps rarely reach `.background`.
- **Restore.** The "Settings → Backups" steps in the checklist need the Beta readiness branch. Plan F1 Task 7 (restore resets sync) runs once that branch lands.

## File structure

| File | Responsibility |
|---|---|
| `app/Halo/Resources/Halo-macOS.entitlements`, `Halo-iOS.entitlements` | The CloudKit container, CloudKit service and push environment |
| `app/Halo/Resources/Halo-Info.plist` | `HaloCloudContainer = $(HALO_ICLOUD_CONTAINER)`; iOS remote-notification background mode |
| `app/project.yml` | Per-SDK entitlements, the container setting, `INFOPLIST_FILE` |
| `app/Halo/Sync/CloudRecords.swift` | `CKRecord` ↔ `RemoteRecord`/`OutgoingRecord` |
| `app/Halo/Sync/CloudSyncDriver.swift` | The `CKSyncEngineDelegate` actor |
| `app/Halo/Sync/SyncController.swift` | Lifetime, accounts and actions; `SyncBridge`; `JoinResult` |
| `app/Halo/Sync/SyncSummary.swift` | One-line status, symbol and tone for any `SyncStatus` |
| `app/Halo/Sync/SyncSettingsSection.swift` | Settings → iCloud Sync |
| `app/Halo/Sync/SyncBanners.swift` | Paused banners, `TwoVaultsSheet`, `SyncFooter` |
| `app/Halo/Sync/JoinVaultView.swift` | Welcome → Join |
| `app/HaloTests/SyncTests.swift`, `app/HaloUITests/SyncFlowTests.swift` | Mapping, summaries, unavailability |
| `docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md` | The two-device checklist |

---

### Task 1: Entitlements and the container setting

**Files:**
- Modify: `app/project.yml`, `app/Halo/Resources/Halo-macOS.entitlements`
- Create: `app/Halo/Resources/Halo-iOS.entitlements`, `app/Halo/Resources/Halo-Info.plist`

**Interfaces:**
- Produces: the Info.plist key `HaloCloudContainer`. Its value is `iCloud.com.spencermcguire.halord` for automatically signed builds and empty otherwise. Task 2 reads it.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/app/Halo/Resources/Halo-Info.plist b/app/Halo/Resources/Halo-Info.plist
new file mode 100644
index 0000000..8dbe0b9
--- /dev/null
+++ b/app/Halo/Resources/Halo-Info.plist
@@ -0,0 +1,12 @@
+<?xml version="1.0" encoding="UTF-8"?>
+<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
+<plist version="1.0">
+<dict>
+	<key>HaloCloudContainer</key>
+	<string>$(HALO_ICLOUD_CONTAINER)</string>
+	<key>UIBackgroundModes</key>
+	<array>
+		<string>remote-notification</string>
+	</array>
+</dict>
+</plist>
diff --git a/app/Halo/Resources/Halo-iOS.entitlements b/app/Halo/Resources/Halo-iOS.entitlements
new file mode 100644
index 0000000..29b1ed7
--- /dev/null
+++ b/app/Halo/Resources/Halo-iOS.entitlements
@@ -0,0 +1,16 @@
+<?xml version="1.0" encoding="UTF-8"?>
+<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
+<plist version="1.0">
+<dict>
+	<key>aps-environment</key>
+	<string>development</string>
+	<key>com.apple.developer.icloud-container-identifiers</key>
+	<array>
+		<string>iCloud.com.spencermcguire.halord</string>
+	</array>
+	<key>com.apple.developer.icloud-services</key>
+	<array>
+		<string>CloudKit</string>
+	</array>
+</dict>
+</plist>
diff --git a/app/Halo/Resources/Halo-macOS.entitlements b/app/Halo/Resources/Halo-macOS.entitlements
index 0668160..aacddf2 100644
--- a/app/Halo/Resources/Halo-macOS.entitlements
+++ b/app/Halo/Resources/Halo-macOS.entitlements
@@ -2,6 +2,16 @@
 <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
 <plist version="1.0">
 <dict>
+	<key>com.apple.developer.aps-environment</key>
+	<string>development</string>
+	<key>com.apple.developer.icloud-container-identifiers</key>
+	<array>
+		<string>iCloud.com.spencermcguire.halord</string>
+	</array>
+	<key>com.apple.developer.icloud-services</key>
+	<array>
+		<string>CloudKit</string>
+	</array>
 	<key>com.apple.security.app-sandbox</key>
 	<true/>
 	<key>com.apple.security.network.client</key>
diff --git a/app/project.yml b/app/project.yml
index 40ac0d4..d077365 100644
--- a/app/project.yml
+++ b/app/project.yml
@@ -51,6 +51,15 @@ targets:
         # entitlement stops ad-hoc builds launching, so automated runs pass the -adhoc file.
         HALO_MAC_ENTITLEMENTS: Halo/Resources/Halo-macOS.entitlements
         "CODE_SIGN_ENTITLEMENTS[sdk=macosx*]": $(HALO_MAC_ENTITLEMENTS)
+        "CODE_SIGN_ENTITLEMENTS[sdk=iphoneos*]": Halo/Resources/Halo-iOS.entitlements
+        "CODE_SIGN_ENTITLEMENTS[sdk=iphonesimulator*]": Halo/Resources/Halo-iOS.entitlements
+        # iCloud sync's container, read at runtime from Info.plist's HaloCloudContainer.
+        # Only automatically signed builds carry the iCloud entitlement; ad-hoc
+        # (CODE_SIGN_STYLE=Manual) and unsigned (CODE_SIGNING_ALLOWED=NO) builds,
+        # like CI's, get an empty value, so sync stays off and never touches CloudKit.
+        HALO_ICLOUD_CONTAINER: $(HALO_ICLOUD_CONTAINER_$(CODE_SIGN_STYLE)_$(CODE_SIGNING_ALLOWED))
+        HALO_ICLOUD_CONTAINER_Automatic_YES: iCloud.com.spencermcguire.halord
+        INFOPLIST_FILE: Halo/Resources/Halo-Info.plist
         TARGETED_DEVICE_FAMILY: "1,2"
   HaloTests:
     type: bundle.unit-test
```

- [ ] **Step 2: Check the setting resolves as intended.**

Run:
```bash
xcodegen generate --spec app/project.yml
for a in "" "CODE_SIGN_STYLE=Manual" "CODE_SIGNING_ALLOWED=NO"; do
  echo "[$a]"; xcodebuild -showBuildSettings -project app/Halo.xcodeproj -target Halo -sdk iphoneos $a 2>/dev/null | grep " HALO_ICLOUD_CONTAINER = " || echo "  (empty)"
done
```
Expected: the first prints `HALO_ICLOUD_CONTAINER = iCloud.com.spencermcguire.halord`; the other two print `(empty)`.

- [ ] **Step 3: Run the gate, then commit.**

After the macOS build, `/usr/libexec/PlistBuddy -c "Print :HaloCloudContainer" <DerivedData>/Build/Products/Debug/Halo.app/Contents/Info.plist` prints an empty line, and `CFBundleDisplayName` is still `Halo` (the generated keys are merged).

```bash
git add app
git commit -m "build(app): iCloud and push entitlements, the CloudKit container setting"
```

### Task 2: The CloudKit driver and the sync controller

**Files:**
- Create: `app/Halo/Sync/{CloudRecords,CloudSyncDriver,SyncController,SyncSummary}.swift`, `app/HaloTests/SyncTests.swift`
- Modify: `app/Halo/Core/CoreStore.swift`

**Interfaces:**
- Consumes:
  - F1's `HaloCore.sync() -> SyncEngine` and every `SyncEngine` method;
  - `SyncListener`, `SyncStatus`, `SyncPhase`, `PauseReason`, `FetchOutcome`, `AccountCheck`, `PendingChange`, `RemoteRecord`, `OutgoingRecord`;
  - the Info.plist key from Task 1.
- Produces:
  - `CoreStore.sync: SyncController?` (nil only for the failure store), and `CoreStore.init(…, cloudContainer: String? = nil)`;
  - `SyncController`:
    - state: `status`, `working`, `lastSynced`, `lastError`, `available`, `isOn`;
    - lifecycle: `start()`, `turnOn()`, `turnOff()`, `join() -> JoinResult`, `syncNow()`, `foregrounded()`;
    - account and upload: `useThisAccount()`, `uploadAgain()`;
    - two vaults: `keepLocalOnly()`, `useICloudVault()`, `copyIntoICloudVault(secret:isRecoveryKey:)`;
    - small actions: `retry(id:)`, `dismissNotice()`, `refresh()`;
  - `SyncSummary(status:available:working:lastError:)` with `title`, `symbol` and `tone`, used by Task 3.

How the driver handles the engine's events:
- **`serverRecordChanged`:** calls `resolveConflict`, then registers a save again.
- **`zoneNotFound`:** queues a zone save, then a save again.
- **`unknownItem` on a save:** calls `recordGone`, then a save again. On a delete, it counts as success.
- **Network and rate-limit errors:** registers a save again.
- **Anything else:** reported as `lastError`.
- **A saved record:** calls `pushSucceeded` with the generation the batch provider handed out. A missing generation passes 0, which can never match, so the record stays dirty (safe).
- **Zone deletion** (in `fetchedDatabaseChanges`): calls `zoneDeleted`.
- **`accountChange`:** the controller re-checks the account with `accountChanged`.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/app/Halo/Core/CoreStore.swift b/app/Halo/Core/CoreStore.swift
index eaf3c7a..a94f838 100644
--- a/app/Halo/Core/CoreStore.swift
+++ b/app/Halo/Core/CoreStore.swift
@@ -28,6 +28,8 @@ final class CoreStore {
     private(set) var library: LibraryStore?
     /// The open session tabs; they keep running while the vault is locked.
     private(set) var sessions: SessionStore?
+    /// iCloud sync; nil only when Halo couldn't open its data.
+    private(set) var sync: SyncController?
     private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
     private(set) var busy = false
     /// True while a Face ID / Touch ID prompt may be on screen; its sheet makes the
@@ -49,11 +51,16 @@ final class CoreStore {
     @ObservationIgnored private var wasInBackground = false
 
     /// `dataDir` is where open tabs are remembered; nil keeps them in memory (tests).
-    init(core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), dataDir: URL? = nil) {
+    /// `cloudContainer` nil or empty leaves iCloud sync unavailable (tests, ad-hoc builds).
+    init(
+        core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), dataDir: URL? = nil,
+        cloudContainer: String? = nil
+    ) {
         self.core = core
         self.keyStore = keyStore
         self.autoLock = autoLock
         sessions = SessionStore(core: core, dataDir: dataDir)
+        sync = SyncController(core: core, containerID: cloudContainer, keyStore: keyStore)
         let bridge = CoreBridge { [weak self] change in
             Task { @MainActor in self?.apply(change) }
         }
@@ -73,7 +80,9 @@ final class CoreStore {
         let config = LaunchConfig.current()
         do {
             let core = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
-            let store = CoreStore(core: core, keyStore: config.keyStore, dataDir: config.dataDir)
+            let store = CoreStore(
+                core: core, keyStore: config.keyStore, dataDir: config.dataDir,
+                cloudContainer: SyncController.containerFromBundle())
             store.sessions?.startNetworkMonitor()
             store.sessions?.startMemoryWarnings()
             return store
@@ -86,6 +95,7 @@ final class CoreStore {
 
     func start() async {
         guard let core, phase == .loading else { return }
+        Task { await sync?.start() }
         switch core.state() {
         case .noVault: phase = .welcome
         case .unlocked: phase = .unlocked
@@ -173,6 +183,8 @@ final class CoreStore {
                 wasInBackground = false
                 sessions?.willEnterForeground()
             }
+            // macOS apps rarely reach `.background`, so fetch on every return.
+            sync?.foregrounded()
             let shouldLock = autoLock.shouldLockOnReturn()
             if shouldLock, !isShowingRecoveryKey {
                 lock()
@@ -311,9 +323,13 @@ final class CoreStore {
         library?.apply(change)
         guard change.vault, !creating, let core else { return }
         if case .recoveryKey = phase { return }
+        let joined = phase == .welcome
         switch core.state() {
         case .noVault: phase = .welcome
-        case .locked: phase = .locked
+        case .locked:
+            phase = .locked
+            // Joining from iCloud: the vault arrived and needs its passphrase.
+            if joined { message = "Enter your vault's passphrase or Recovery Key to finish joining." }
         case .unlocked: phase = .unlocked
         }
         refreshStatus()
diff --git a/app/Halo/Sync/CloudRecords.swift b/app/Halo/Sync/CloudRecords.swift
new file mode 100644
index 0000000..84c63b3
--- /dev/null
+++ b/app/Halo/Sync/CloudRecords.swift
@@ -0,0 +1,48 @@
+import CloudKit
+import Foundation
+
+/// Maps Rust's sync records to and from CloudKit records (spec 2026-11-01 §6).
+/// Every Halo record is an `Envelope` in the private `Vault` zone; CloudKit
+/// sees only the record id, type and schema, never decrypted data.
+enum CloudRecords {
+    static let zoneID = CKRecordZone.ID(zoneName: "Vault", ownerName: CKCurrentUserDefaultName)
+    static let recordType = "Envelope"
+
+    static func recordID(_ id: String) -> CKRecord.ID {
+        CKRecord.ID(recordName: id, zoneID: zoneID)
+    }
+
+    /// The record to save: the server's last system fields (so the change tag
+    /// matches) or a new record, with the envelope as `payload`.
+    static func record(for out: OutgoingRecord) -> CKRecord {
+        var restored: CKRecord?
+        if let version = out.version, let coder = try? NSKeyedUnarchiver(forReadingFrom: version) {
+            coder.requiresSecureCoding = true
+            restored = CKRecord(coder: coder)
+            coder.finishDecoding()
+        }
+        let record = restored ?? CKRecord(recordType: recordType, recordID: recordID(out.id))
+        record["payload"] = out.envelope as NSData
+        record["rtype"] = out.recordType as NSString
+        record["schema"] = NSNumber(value: Int64(out.schema))
+        return record
+    }
+
+    /// The record's system fields (change tag included): Rust's opaque version.
+    static func archive(_ record: CKRecord) -> Data {
+        let coder = NSKeyedArchiver(requiringSecureCoding: true)
+        record.encodeSystemFields(with: coder)
+        coder.finishEncoding()
+        return coder.encodedData
+    }
+
+    static func remote(from record: CKRecord) -> RemoteRecord {
+        RemoteRecord(
+            id: record.recordID.recordName,
+            recordType: record["rtype"] as? String ?? "",
+            schema: UInt32(clamping: (record["schema"] as? Int64) ?? 1),
+            version: archive(record),
+            envelope: record["payload"] as? Data ?? Data()
+        )
+    }
+}
diff --git a/app/Halo/Sync/CloudSyncDriver.swift b/app/Halo/Sync/CloudSyncDriver.swift
new file mode 100644
index 0000000..dff799c
--- /dev/null
+++ b/app/Halo/Sync/CloudSyncDriver.swift
@@ -0,0 +1,209 @@
+import CloudKit
+import Foundation
+import os
+
+let syncLog = Logger(subsystem: "com.spencermcguire.halord", category: "sync")
+
+/// What the driver reports to `SyncController`.
+enum DriverEvent: Sendable {
+    case accountChanged
+    case zoneDeleted
+    case fetched
+    case sent
+    case failed(String)
+}
+
+/// The generation of each record handed to CloudKit, until its save is
+/// acknowledged. Written from the batch's record provider, which may run off
+/// the driver actor.
+final class SentGenerations: @unchecked Sendable {
+    private let lock = NSLock()
+    private var byID: [String: UInt64] = [:]
+
+    func set(_ id: String, _ generation: UInt64) {
+        lock.withLock { byID[id] = generation }
+    }
+
+    func take(_ id: String) -> UInt64? {
+        lock.withLock { byID.removeValue(forKey: id) }
+    }
+}
+
+/// Drives Rust's passive sync engine with `CKSyncEngine` (spec §6). It only
+/// maps records and calls Rust synchronously; all decisions live in Rust.
+/// It never awaits the engine inside a delegate callback.
+actor CloudSyncDriver: CKSyncEngineDelegate {
+    private let container: CKContainer
+    private let sync: SyncEngine
+    private let events: @Sendable (DriverEvent) -> Void
+    private let generations = SentGenerations()
+    private var engine: CKSyncEngine?
+
+    init(container: CKContainer, sync: SyncEngine, events: @escaping @Sendable (DriverEvent) -> Void) {
+        self.container = container
+        self.sync = sync
+        self.events = events
+    }
+
+    /// Creates the engine from the state Rust saved, and registers Rust's outbox.
+    func start() {
+        guard engine == nil else { return }
+        var saved: CKSyncEngine.State.Serialization?
+        if let bytes = (try? sync.loadEngineState()) ?? nil {
+            saved = try? JSONDecoder().decode(CKSyncEngine.State.Serialization.self, from: bytes)
+        }
+        let config = CKSyncEngine.Configuration(
+            database: container.privateCloudDatabase,
+            stateSerialization: saved,
+            delegate: self
+        )
+        let engine = CKSyncEngine(config)
+        self.engine = engine
+        if saved == nil {
+            engine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: CloudRecords.zoneID))])
+        }
+        registerPending()
+    }
+
+    func stop() async {
+        await engine?.cancelOperations()
+        engine = nil
+    }
+
+    var isRunning: Bool { engine != nil }
+
+    /// Tells the engine about every change Rust has queued. Adding a change
+    /// the engine already has is harmless.
+    func registerPending() {
+        guard let engine, let changes = try? sync.pendingChanges(limit: 1000), !changes.isEmpty else { return }
+        engine.state.add(pendingRecordZoneChanges: changes.map { change in
+            let id = CloudRecords.recordID(change.id)
+            return change.delete ? .deleteRecord(id) : .saveRecord(id)
+        })
+    }
+
+    func fetch() async throws {
+        try await engine?.fetchChanges()
+    }
+
+    func send() async throws {
+        try await engine?.sendChanges()
+    }
+
+    // MARK: CKSyncEngineDelegate
+
+    func handleEvent(_ event: CKSyncEngine.Event, syncEngine: CKSyncEngine) async {
+        switch event {
+        case .stateUpdate(let update):
+            do {
+                try sync.saveEngineState(bytes: JSONEncoder().encode(update.stateSerialization))
+            } catch {
+                syncLog.error("saving engine state failed: \(String(describing: error), privacy: .public)")
+            }
+        case .accountChange:
+            events(.accountChanged)
+        case .fetchedDatabaseChanges(let changes):
+            if changes.deletions.contains(where: { $0.zoneID == CloudRecords.zoneID }) {
+                try? sync.zoneDeleted()
+                events(.zoneDeleted)
+            }
+        case .fetchedRecordZoneChanges(let changes):
+            applyFetched(changes)
+        case .sentRecordZoneChanges(let sent):
+            handleSent(sent, engine: syncEngine)
+        case .sentDatabaseChanges(let sent):
+            for failed in sent.failedZoneSaves {
+                events(.failed(failed.error.localizedDescription))
+            }
+        case .didFetchChanges:
+            events(.fetched)
+        case .didSendChanges:
+            events(.sent)
+        default:
+            break
+        }
+    }
+
+    func nextRecordZoneChangeBatch(
+        _ context: CKSyncEngine.SendChangesContext, syncEngine: CKSyncEngine
+    ) async -> CKSyncEngine.RecordZoneChangeBatch? {
+        let changes = syncEngine.state.pendingRecordZoneChanges.filter { context.options.scope.contains($0) }
+        let sync = self.sync
+        let generations = self.generations
+        return await CKSyncEngine.RecordZoneChangeBatch(pendingChanges: changes) { recordID in
+            // May run off the actor: Rust is synchronous and internally locked.
+            guard let out = (try? sync.outgoing(id: recordID.recordName)) ?? nil else {
+                syncEngine.state.remove(pendingRecordZoneChanges: [.saveRecord(recordID)])
+                return nil
+            }
+            if out.deleted {
+                syncEngine.state.remove(pendingRecordZoneChanges: [.saveRecord(recordID)])
+                syncEngine.state.add(pendingRecordZoneChanges: [.deleteRecord(recordID)])
+                return nil
+            }
+            generations.set(out.id, out.generation)
+            return CloudRecords.record(for: out)
+        }
+    }
+
+    // MARK: Private
+
+    private func applyFetched(_ changes: CKSyncEngine.Event.FetchedRecordZoneChanges) {
+        let records = changes.modifications
+            .map(\.record)
+            .filter { $0.recordType == CloudRecords.recordType }
+            .map(CloudRecords.remote(from:))
+        let deleted = changes.deletions.map(\.recordID.recordName)
+        do {
+            if !records.isEmpty { _ = try sync.applyRemote(records: records) }
+            if !deleted.isEmpty { _ = try sync.remoteDeleted(ids: deleted) }
+        } catch {
+            events(.failed(presentableMessage(error)))
+        }
+    }
+
+    private func handleSent(_ sent: CKSyncEngine.Event.SentRecordZoneChanges, engine: CKSyncEngine) {
+        var again: [CKSyncEngine.PendingRecordZoneChange] = []
+        for saved in sent.savedRecords {
+            let id = saved.recordID.recordName
+            // A missing generation can't match Rust's, so the record stays dirty: safe.
+            let generation = generations.take(id) ?? 0
+            let dirty = (try? sync.pushSucceeded(id: id, version: CloudRecords.archive(saved), generation: generation)) ?? true
+            if dirty { again.append(.saveRecord(saved.recordID)) }
+        }
+        for recordID in sent.deletedRecordIDs where (try? sync.deleteSucceeded(id: recordID.recordName)) == true {
+            again.append(.saveRecord(recordID))
+        }
+        for failed in sent.failedRecordSaves {
+            let recordID = failed.record.recordID
+            let id = recordID.recordName
+            _ = generations.take(id)
+            switch failed.error.code {
+            case .serverRecordChanged:
+                if let server = failed.error.serverRecord {
+                    try? sync.resolveConflict(id: id, server: CloudRecords.remote(from: server))
+                }
+                again.append(.saveRecord(recordID))
+            case .zoneNotFound:
+                engine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: CloudRecords.zoneID))])
+                again.append(.saveRecord(recordID))
+            case .unknownItem:
+                try? sync.recordGone(id: id)
+                again.append(.saveRecord(recordID))
+            case .networkFailure, .networkUnavailable, .serviceUnavailable, .requestRateLimited, .zoneBusy:
+                again.append(.saveRecord(recordID))
+            default:
+                syncLog.error("saving a record failed: \(failed.error.code.rawValue, privacy: .public)")
+                events(.failed(failed.error.localizedDescription))
+            }
+        }
+        for (recordID, error) in sent.failedRecordDeletes {
+            if error.code == .unknownItem {
+                _ = try? sync.deleteSucceeded(id: recordID.recordName)
+            } else {
+                events(.failed(error.localizedDescription))
+            }
+        }
+        if !again.isEmpty { engine.state.add(pendingRecordZoneChanges: again) }
+    }
+}
diff --git a/app/Halo/Sync/SyncController.swift b/app/Halo/Sync/SyncController.swift
new file mode 100644
index 0000000..cd47ada
--- /dev/null
+++ b/app/Halo/Sync/SyncController.swift
@@ -0,0 +1,298 @@
+import CloudKit
+import Foundation
+import Observation
+
+/// Receives Rust's sync notifications and hops. Never blocks.
+final class SyncBridge: SyncListener {
+    private let onOutbox: @Sendable () -> Void
+    private let onStatus: @Sendable () -> Void
+
+    init(onOutbox: @escaping @Sendable () -> Void, onStatus: @escaping @Sendable () -> Void) {
+        self.onOutbox = onOutbox
+        self.onStatus = onStatus
+    }
+
+    func outboxChanged() { onOutbox() }
+    func statusChanged() { onStatus() }
+}
+
+/// What joining found.
+enum JoinResult: Equatable {
+    /// iCloud's vault arrived; the vault is now locked until its passphrase is entered.
+    case joined
+    case noVaultInICloud
+    case failed(String)
+}
+
+/// Owns iCloud sync for the app: the driver's lifetime, the account checks,
+/// and the actions the sync UI offers (spec 2026-11-01 §5–§6).
+@MainActor
+@Observable
+final class SyncController {
+    /// Nil until read, and when this build can't sync.
+    private(set) var status: SyncStatus?
+    private(set) var working = false
+    private(set) var lastSynced: Date?
+    /// The last CloudKit or account problem, shown with the status.
+    private(set) var lastError: String?
+
+    /// False when this build has no iCloud container (ad-hoc and test builds).
+    let available: Bool
+
+    @ObservationIgnored private let engine: SyncEngine
+    @ObservationIgnored private let container: CKContainer?
+    @ObservationIgnored private let keyStore: VaultKeyStore
+    @ObservationIgnored private var driver: CloudSyncDriver?
+    @ObservationIgnored private var bridge: SyncBridge?
+
+    /// `containerID` comes from the `HaloCloudContainer` Info.plist key; empty means unavailable.
+    init(core: HaloCore, containerID: String?, keyStore: VaultKeyStore) {
+        engine = core.sync()
+        self.keyStore = keyStore
+        if let containerID, !containerID.isEmpty {
+            container = CKContainer(identifier: containerID)
+            available = true
+        } else {
+            container = nil
+            available = false
+        }
+        let bridge = SyncBridge(
+            onOutbox: { [weak self] in Task { await self?.driver?.registerPending() } },
+            onStatus: { [weak self] in Task { @MainActor in self?.refresh() } }
+        )
+        self.bridge = bridge
+        engine.setListener(listener: bridge)
+        refresh()
+    }
+
+    static func containerFromBundle() -> String? {
+        Bundle.main.object(forInfoDictionaryKey: "HaloCloudContainer") as? String
+    }
+
+    var isOn: Bool {
+        guard let status else { return false }
+        return status.phase != .off
+    }
+
+    // MARK: Lifecycle
+
+    /// At launch: resumes sync if it was on.
+    func start() async {
+        refresh()
+        guard available, isOn else { return }
+        await startDriver()
+        await checkAccount()
+    }
+
+    /// Turns sync on with the signed-in account; iCloud empty means this
+    /// device's vault uploads (spec §5 "Turn on sync").
+    func turnOn() async {
+        await run {
+            let account = try await self.currentAccount()
+            try self.engine.enable(account: account)
+            await self.startDriver()
+            try await self.firstFetch()
+        }
+    }
+
+    func turnOff() async {
+        await run {
+            await self.driver?.stop()
+            self.driver = nil
+            try self.engine.disable()
+        }
+    }
+
+    /// Joins the vault in iCloud from a device with no vault (spec §5 "Join").
+    func join() async -> JoinResult {
+        guard available else { return .failed("iCloud sync isn't available in this build.") }
+        working = true
+        defer { working = false }
+        do {
+            let account = try await currentAccount()
+            try engine.enable(account: account)
+            await startDriver()
+            try await driver?.fetch()
+            switch try engine.initialFetchDone() {
+            case .noVaultInICloud:
+                await driver?.stop()
+                driver = nil
+                refresh()
+                return .noVaultInICloud
+            default:
+                refresh()
+                return .joined
+            }
+        } catch {
+            refresh()
+            return .failed(presentableMessage(error))
+        }
+    }
+
+    /// Coming back to the foreground: fetch what other devices changed.
+    /// Quiet: failures show up through the engine's events.
+    func foregrounded() {
+        guard isOn, let driver else { return }
+        Task { try? await driver.fetch() }
+    }
+
+    func syncNow() async {
+        await run {
+            if self.driver == nil { await self.startDriver() }
+            await self.checkAccount()
+            try await self.driver?.fetch()
+            _ = try self.engine.initialFetchDone()
+            try await self.driver?.send()
+            self.lastSynced = .now
+        }
+    }
+
+    /// The user confirmed syncing with the newly signed-in account.
+    func useThisAccount() async {
+        await run {
+            let account = try await self.currentAccount()
+            try self.engine.useAccount(account: account)
+            await self.driver?.stop()
+            self.driver = nil
+            await self.startDriver()
+            try await self.firstFetch()
+        }
+    }
+
+    /// After the iCloud data was deleted: upload this vault again.
+    func uploadAgain() async {
+        await run {
+            try self.engine.uploadAgain()
+            await self.driver?.stop()
+            self.driver = nil
+            await self.startDriver()
+            try await self.firstFetch()
+        }
+    }
+
+    // MARK: Two vaults (spec §5)
+
+    func keepLocalOnly() async {
+        await turnOff()
+    }
+
+    /// Replaces this device's vault with iCloud's (snapshotted first). The
+    /// vault locks; the old vault's key leaves the Keychain.
+    func useICloudVault() async {
+        await run {
+            try self.engine.useRemoteVault()
+            self.keyStore.delete()
+        }
+    }
+
+    /// Copies this device's items into iCloud's vault. Slow (key derivation).
+    func copyIntoICloudVault(secret: String, isRecoveryKey: Bool) async throws {
+        working = true
+        defer { working = false }
+        let engine = self.engine
+        let handoff = try await Task.detached {
+            try engine.copyIntoRemoteVault(secret: secret, isRecoveryKey: isRecoveryKey)
+        }.value
+        try? keyStore.save(key: handoff.bytes)
+        refresh()
+        try? await driver?.send()
+    }
+
+    // MARK: Small actions
+
+    func retry(id: String) {
+        try? engine.retryFlagged(id: id)
+        refresh()
+    }
+
+    func dismissNotice() {
+        try? engine.clearNotice()
+        lastError = nil
+        refresh()
+    }
+
+    func refresh() {
+        status = try? engine.status()
+    }
+
+    // MARK: Private
+
+    private func run(_ body: @escaping @MainActor () async throws -> Void) async {
+        guard available else { return }
+        working = true
+        defer {
+            working = false
+            refresh()
+        }
+        do {
+            try await body()
+            lastError = nil
+        } catch {
+            lastError = presentableMessage(error)
+        }
+    }
+
+    private func startDriver() async {
+        guard let container, driver == nil else { return }
+        let driver = CloudSyncDriver(container: container, sync: engine) { [weak self] event in
+            Task { @MainActor in self?.handle(event) }
+        }
+        self.driver = driver
+        await driver.start()
+    }
+
+    /// The first fetch after turning on, joining or a new account; then what
+    /// Rust decided.
+    private func firstFetch() async throws {
+        try await driver?.fetch()
+        if try engine.initialFetchDone() == .uploading {
+            try await driver?.send()
+        }
+        lastSynced = .now
+    }
+
+    /// The signed-in iCloud account's record name, or an error a person can act on.
+    private func currentAccount() async throws -> String {
+        guard let container else { throw SyncUnavailable() }
+        guard try await container.accountStatus() == .available else { throw NoICloudAccount() }
+        return try await container.userRecordID().recordName
+    }
+
+    /// Compares the signed-in account with the one sync is bound to (Rust pauses on a change).
+    private func checkAccount() async {
+        guard let container else { return }
+        var account: String?
+        if (try? await container.accountStatus()) == .available {
+            account = try? await container.userRecordID().recordName
+        }
+        let check = try? engine.accountChanged(account: account)
+        refresh()
+        if check == .same, status?.phase == .awaitingFirstFetch {
+            try? await firstFetch()
+            refresh()
+        }
+    }
+
+    private func handle(_ event: DriverEvent) {
+        switch event {
+        case .accountChanged:
+            Task { await checkAccount() }
+        case .zoneDeleted:
+            refresh()
+        case .fetched, .sent:
+            lastSynced = .now
+            refresh()
+        case .failed(let message):
+            lastError = message
+            refresh()
+        }
+    }
+}
+
+struct SyncUnavailable: LocalizedError {
+    var errorDescription: String? { "iCloud sync isn't available in this build." }
+}
+
+struct NoICloudAccount: LocalizedError {
+    var errorDescription: String? { "Sign in to iCloud in Settings to sync." }
+}
diff --git a/app/Halo/Sync/SyncSummary.swift b/app/Halo/Sync/SyncSummary.swift
new file mode 100644
index 0000000..24e6bc9
--- /dev/null
+++ b/app/Halo/Sync/SyncSummary.swift
@@ -0,0 +1,59 @@
+import Foundation
+
+/// How sync's state reads to a person: one line, a symbol and a tone.
+struct SyncSummary: Equatable {
+    enum Tone: Equatable { case normal, working, attention, problem }
+
+    let title: String
+    let symbol: String
+    let tone: Tone
+
+    init(status: SyncStatus?, available: Bool, working: Bool, lastError: String?) {
+        guard available else {
+            self.init("iCloud sync isn't available in this build", "icloud.slash", .normal)
+            return
+        }
+        guard let status, status.phase != .off else {
+            self.init("Off", "icloud.slash", .normal)
+            return
+        }
+        switch status.phase {
+        case .off:
+            self.init("Off", "icloud.slash", .normal)
+        case .awaitingFirstFetch:
+            self.init("Waiting for iCloud", "icloud", .working)
+        case .uploadingHeader:
+            self.init("Uploading your vault", "icloud.and.arrow.up", .working)
+        case .paused(let reason):
+            switch reason {
+            case .noAccount:
+                self.init("Paused: sign in to iCloud to sync", "icloud.slash", .attention)
+            case .accountChanged:
+                self.init("Paused: a different iCloud account is signed in", "person.crop.circle.badge.questionmark", .attention)
+            case .differentVault:
+                self.init("Paused: iCloud holds a different vault", "exclamationmark.icloud", .attention)
+            case .headerUnverified:
+                self.init("Paused: the vault in iCloud couldn't be verified", "exclamationmark.icloud", .problem)
+            case .zoneDeleted:
+                self.init("Paused: Halo's iCloud data was deleted", "exclamationmark.icloud", .attention)
+            }
+        case .active:
+            if let lastError {
+                self.init(lastError, "exclamationmark.icloud", .problem)
+            } else if !status.flagged.isEmpty {
+                let n = status.flagged.count
+                self.init(n == 1 ? "1 item couldn't sync" : "\(n) items couldn't sync", "exclamationmark.icloud", .attention)
+            } else if working || status.pending > 0 {
+                self.init("Syncing", "arrow.triangle.2.circlepath.icloud", .working)
+            } else {
+                self.init("Up to date", "checkmark.icloud", .normal)
+            }
+        }
+    }
+
+    private init(_ title: String, _ symbol: String, _ tone: Tone) {
+        self.title = title
+        self.symbol = symbol
+        self.tone = tone
+    }
+}
diff --git a/app/HaloTests/SyncTests.swift b/app/HaloTests/SyncTests.swift
new file mode 100644
index 0000000..c009ae0
--- /dev/null
+++ b/app/HaloTests/SyncTests.swift
@@ -0,0 +1,81 @@
+import CloudKit
+import XCTest
+@testable import Halo
+
+@MainActor
+final class SyncTests: XCTestCase {
+    private func outgoing(version: Data? = nil) -> OutgoingRecord {
+        OutgoingRecord(
+            id: "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11", recordType: "node", schema: 2,
+            version: version, envelope: Data([1, 2, 3]), deleted: false, generation: 7)
+    }
+
+    func testANewRecordCarriesTheEnvelopeTypeAndSchema() {
+        let record = CloudRecords.record(for: outgoing())
+        XCTAssertEqual(record.recordType, "Envelope")
+        XCTAssertEqual(record.recordID.zoneID, CloudRecords.zoneID)
+        XCTAssertEqual(record.recordID.recordName, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
+        XCTAssertEqual(record["payload"] as? Data, Data([1, 2, 3]))
+        XCTAssertEqual(record["rtype"] as? String, "node")
+        XCTAssertEqual(record["schema"] as? Int64, 2)
+    }
+
+    func testRecordsRoundTripThroughTheirArchivedSystemFields() {
+        let first = CloudRecords.record(for: outgoing())
+        let remote = CloudRecords.remote(from: first)
+        XCTAssertEqual(remote.id, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
+        XCTAssertEqual(remote.recordType, "node")
+        XCTAssertEqual(remote.schema, 2)
+        XCTAssertEqual(remote.envelope, Data([1, 2, 3]))
+        XCTAssertFalse(remote.version.isEmpty)
+        // Saving again starts from the archived system fields: same record, same zone.
+        let again = CloudRecords.record(for: outgoing(version: remote.version))
+        XCTAssertEqual(again.recordID, first.recordID)
+        XCTAssertEqual(again.recordType, "Envelope")
+        XCTAssertEqual(again["payload"] as? Data, Data([1, 2, 3]))
+    }
+
+    func testAGarbledVersionStartsANewRecord() {
+        let record = CloudRecords.record(for: outgoing(version: Data([9, 9])))
+        XCTAssertEqual(record.recordID.recordName, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
+    }
+
+    private func status(_ phase: SyncPhase, pending: UInt32 = 0, flagged: [String] = []) -> SyncStatus {
+        SyncStatus(phase: phase, account: "a", pending: pending, flagged: flagged, notice: nil)
+    }
+
+    func testSummaries() {
+        XCTAssertEqual(
+            SyncSummary(status: nil, available: false, working: false, lastError: nil).title,
+            "iCloud sync isn't available in this build")
+        XCTAssertEqual(SyncSummary(status: status(.off), available: true, working: false, lastError: nil).title, "Off")
+        let upToDate = SyncSummary(status: status(.active), available: true, working: false, lastError: nil)
+        XCTAssertEqual(upToDate.title, "Up to date")
+        XCTAssertEqual(upToDate.tone, .normal)
+        XCTAssertEqual(
+            SyncSummary(status: status(.active, pending: 3), available: true, working: false, lastError: nil).tone,
+            .working)
+        XCTAssertEqual(
+            SyncSummary(status: status(.active, flagged: ["x", "y"]), available: true, working: false, lastError: nil).title,
+            "2 items couldn't sync")
+        XCTAssertEqual(
+            SyncSummary(status: status(.active), available: true, working: false, lastError: "Network down").tone,
+            .problem)
+        let different = SyncSummary(
+            status: status(.paused(reason: .differentVault)), available: true, working: false, lastError: nil)
+        XCTAssertEqual(different.title, "Paused: iCloud holds a different vault")
+        XCTAssertEqual(different.tone, .attention)
+    }
+
+    func testWithoutAContainerSyncIsUnavailableAndNeverTurnsOn() async throws {
+        let store = try await TestVault.unlockedStore()
+        let sync = try XCTUnwrap(store.sync)
+        XCTAssertFalse(sync.available)
+        XCTAssertEqual(sync.status?.phase, .off)
+        await sync.turnOn()
+        XCTAssertEqual(sync.status?.phase, .off)
+        XCTAssertFalse(sync.isOn)
+        let joined = await sync.join()
+        XCTAssertEqual(joined, .failed("iCloud sync isn't available in this build."))
+    }
+}
```

- [ ] **Step 2: Run the new tests.**

Run: `xcodebuild test … -only-testing:HaloTests/SyncTests` (macOS, ad-hoc flags as in the gate)
Expected: 5 tests pass.
- `testRecordsRoundTripThroughTheirArchivedSystemFields`
- `testWithoutAContainerSyncIsUnavailableAndNeverTurnsOn`
- …

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add app
git commit -m "feat(app): CloudKit sync driver and controller"
```

### Task 3: Sync UI and Join

**Files:**
- Create: `app/Halo/Sync/{SyncSettingsSection,SyncBanners,JoinVaultView}.swift`, `app/HaloUITests/SyncFlowTests.swift`
- Modify: `app/Halo/Settings/SettingsView.swift`, `app/Halo/Sidebar/BannerSection.swift`, `app/Halo/Sidebar/SidebarView.swift`, `app/Halo/Vault/WelcomeView.swift`

**Interfaces:**
- Consumes: Task 2's `SyncController` and `SyncSummary`.
- Produces these accessibility identifiers:
  - `syncToggle`, `confirmSyncOn`, `syncStatus`, `syncNow`;
  - `syncBanner`, `syncFooter`, `copyIntoICloud`;
  - `joinVault` (enabled only when sync is available), `joinStart`.

What the user sees:
- **Turning sync on** asks for confirmation and explains that a snapshot is taken and the vault uploads encrypted.
- **When paused,** the sidebar shows a banner with the action that resolves it:
  - "Sync with This Account" for a different account;
  - "Choose…" for a different vault, which opens the two-vault sheet;
  - "Upload Again" when the iCloud data was deleted.
- **The two-vault sheet** offers three choices: copy this device's items in (asks for the iCloud vault's passphrase or Recovery Key), use the iCloud vault instead, or keep this vault here only.
- **Join** shows progress, then either the lock screen ("Enter your vault's passphrase or Recovery Key to finish joining.") or "no vault in this iCloud account" with Create Vault.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/app/Halo/Settings/SettingsView.swift b/app/Halo/Settings/SettingsView.swift
index 721fbf0..77ab4dc 100644
--- a/app/Halo/Settings/SettingsView.swift
+++ b/app/Halo/Settings/SettingsView.swift
@@ -22,6 +22,9 @@ struct SettingsView: View {
                     NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView() }
                         .accessibilityIdentifier("regenerateRecovery")
                 }
+                if let sync = store.sync {
+                    SyncSettingsSection(sync: sync)
+                }
                 Section("Sessions") {
                     Toggle("Confirm before closing a connected tab", isOn: $confirmClose)
                         .accessibilityIdentifier("confirmCloseToggle")
diff --git a/app/Halo/Sidebar/BannerSection.swift b/app/Halo/Sidebar/BannerSection.swift
index 1c3ac9d..ef97e70 100644
--- a/app/Halo/Sidebar/BannerSection.swift
+++ b/app/Halo/Sidebar/BannerSection.swift
@@ -7,8 +7,15 @@ struct BannerSection: View {
     var body: some View {
         let status = store.status
         let needsNewer = status.unreadable + status.newerSchema
-        if status.quarantined > 0 || needsNewer > 0 || library.message != nil {
+        let syncPaused: Bool = {
+            if case .paused = store.sync?.status?.phase { return true }
+            return false
+        }()
+        if status.quarantined > 0 || needsNewer > 0 || library.message != nil || syncPaused {
             Section {
+                if let sync = store.sync, syncPaused {
+                    SyncBanners(sync: sync)
+                }
                 if status.quarantined > 0 {
                     HStack {
                         Label("\(status.quarantined) items couldn't be read", systemImage: "exclamationmark.triangle")
diff --git a/app/Halo/Sidebar/SidebarView.swift b/app/Halo/Sidebar/SidebarView.swift
index 31e82a4..267bd4c 100644
--- a/app/Halo/Sidebar/SidebarView.swift
+++ b/app/Halo/Sidebar/SidebarView.swift
@@ -2,6 +2,7 @@ import SwiftUI
 
 struct SidebarView: View {
     @Environment(LibraryStore.self) private var library
+    @Environment(CoreStore.self) private var store
 
     var body: some View {
         @Bindable var library = library
@@ -41,6 +42,11 @@ struct SidebarView: View {
         .onDeleteCommand { library.trashSelection() }
         #endif
         .navigationTitle("Halo")
+        .safeAreaInset(edge: .bottom, spacing: 0) {
+            if let sync = store.sync {
+                SyncFooter(sync: sync) { library.sheet = .settings }
+            }
+        }
     }
 }
 
diff --git a/app/Halo/Sync/JoinVaultView.swift b/app/Halo/Sync/JoinVaultView.swift
new file mode 100644
index 0000000..2ea9dd2
--- /dev/null
+++ b/app/Halo/Sync/JoinVaultView.swift
@@ -0,0 +1,51 @@
+import SwiftUI
+
+/// Welcome → Join vault from iCloud (spec §5 "Join"). When iCloud's vault
+/// arrives the app shows the lock screen for its passphrase.
+struct JoinVaultView: View {
+    let sync: SyncController
+    let onCancel: () -> Void
+    let onCreate: () -> Void
+    @State private var result: JoinResult?
+
+    var body: some View {
+        VStack(spacing: 20) {
+            Image(systemName: "icloud.and.arrow.down")
+                .font(.system(size: 48))
+                .foregroundStyle(.tint)
+            Text("Join Your Vault")
+                .font(.title.bold())
+            switch result {
+            case .noVaultInICloud:
+                Text("There's no Halo vault in this iCloud account yet. Create one here, or turn on sync on the device that has your vault first.")
+                    .multilineTextAlignment(.center)
+                    .foregroundStyle(.secondary)
+                Button("Create Vault", action: onCreate).buttonStyle(.borderedProminent)
+                Button("Cancel", action: onCancel)
+            case .failed(let message):
+                Text(message).foregroundStyle(.red).multilineTextAlignment(.center)
+                Button("Try Again") { Task { await join() } }.buttonStyle(.borderedProminent)
+                Button("Cancel", action: onCancel)
+            case .joined, nil:
+                if sync.working || result == .joined {
+                    ProgressView("Looking for your vault in iCloud…")
+                } else {
+                    Text("Halo downloads your vault, still encrypted, from your iCloud account. You'll unlock it with its passphrase or Recovery Key.")
+                        .multilineTextAlignment(.center)
+                        .foregroundStyle(.secondary)
+                    Button("Join") { Task { await join() } }
+                        .buttonStyle(.borderedProminent)
+                        .accessibilityIdentifier("joinStart")
+                    Button("Cancel", action: onCancel)
+                }
+            }
+        }
+        .padding(32)
+        .frame(maxWidth: 520)
+    }
+
+    private func join() async {
+        result = nil
+        result = await sync.join()
+    }
+}
diff --git a/app/Halo/Sync/SyncBanners.swift b/app/Halo/Sync/SyncBanners.swift
new file mode 100644
index 0000000..c31170a
--- /dev/null
+++ b/app/Halo/Sync/SyncBanners.swift
@@ -0,0 +1,122 @@
+import SwiftUI
+
+/// Sidebar banners for a paused sync, each with the action that resolves it.
+struct SyncBanners: View {
+    let sync: SyncController
+    @State private var choosingVault = false
+
+    var body: some View {
+        if case .paused(let reason) = sync.status?.phase {
+            HStack {
+                let summary = SyncSummary(status: sync.status, available: true, working: false, lastError: nil)
+                Label(summary.title, systemImage: summary.symbol)
+                    .foregroundStyle(summary.tone.color)
+                Spacer()
+                switch reason {
+                case .accountChanged:
+                    Button("Sync with This Account") { Task { await sync.useThisAccount() } }
+                case .differentVault:
+                    Button("Choose…") { choosingVault = true }
+                case .zoneDeleted:
+                    Button("Upload Again") { Task { await sync.uploadAgain() } }
+                case .noAccount, .headerUnverified:
+                    EmptyView()
+                }
+            }
+            .disabled(sync.working)
+            .accessibilityIdentifier("syncBanner")
+            .sheet(isPresented: $choosingVault) { TwoVaultsSheet(sync: sync) }
+        }
+    }
+}
+
+/// iCloud holds a different vault than this device (spec §5): keep this one
+/// here only, switch to iCloud's, or copy this device's items into iCloud's.
+struct TwoVaultsSheet: View {
+    let sync: SyncController
+    @Environment(\.dismiss) private var dismiss
+    @State private var copying = false
+    @State private var secret = ""
+    @State private var useRecoveryKey = false
+    @State private var error: String?
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                Section {
+                    Text("Your iCloud account already holds a Halo vault, and it isn't the one on this device. Nothing has been uploaded or changed.")
+                }
+                if copying {
+                    Section {
+                        if useRecoveryKey {
+                            TextField("iCloud vault's Recovery Key", text: $secret)
+                                .font(.system(.body, design: .monospaced))
+                                .autocorrectionDisabled()
+                        } else {
+                            SecureField("iCloud vault's passphrase", text: $secret)
+                        }
+                        Toggle("Use Recovery Key", isOn: $useRecoveryKey)
+                        AsyncActionButton(
+                            title: "Copy Items", identifier: "copyIntoICloud",
+                            disabled: secret.isEmpty, error: $error
+                        ) {
+                            try await sync.copyIntoICloudVault(secret: secret, isRecoveryKey: useRecoveryKey)
+                            secret = ""
+                            dismiss()
+                        }
+                    } footer: {
+                        Text("Every item on this device is re-encrypted into the iCloud vault. A snapshot is saved first. Afterwards this device unlocks with the iCloud vault's passphrase.")
+                    }
+                } else {
+                    Section {
+                        Button("Copy This Device's Items into the iCloud Vault…") { copying = true }
+                        Button("Use the iCloud Vault Instead") {
+                            Task {
+                                await sync.useICloudVault()
+                                dismiss()
+                            }
+                        }
+                        Button("Keep This Vault on This Device Only") {
+                            Task {
+                                await sync.keepLocalOnly()
+                                dismiss()
+                            }
+                        }
+                    } footer: {
+                        Text("Using the iCloud vault saves this device's vault as a snapshot first, then locks Halo until you enter the iCloud vault's passphrase.")
+                    }
+                }
+                if let error { Text(error).foregroundStyle(.red) }
+            }
+            .formStyle(.grouped)
+            .navigationTitle("Two Vaults")
+            .toolbar {
+                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
+            }
+        }
+    }
+}
+
+/// A one-line sync status at the foot of the sidebar; tap for Settings.
+struct SyncFooter: View {
+    let sync: SyncController
+    let openSettings: () -> Void
+
+    var body: some View {
+        if sync.isOn {
+            let summary = SyncSummary(
+                status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
+            Button(action: openSettings) {
+                Label(summary.title, systemImage: summary.symbol)
+                    .font(.footnote)
+                    .foregroundStyle(summary.tone.color)
+                    .lineLimit(1)
+                    .frame(maxWidth: .infinity, alignment: .leading)
+            }
+            .buttonStyle(.plain)
+            .padding(.horizontal, 16)
+            .padding(.vertical, 8)
+            .accessibilityIdentifier("syncFooter")
+        }
+    }
+}
diff --git a/app/Halo/Sync/SyncSettingsSection.swift b/app/Halo/Sync/SyncSettingsSection.swift
new file mode 100644
index 0000000..0ebdc32
--- /dev/null
+++ b/app/Halo/Sync/SyncSettingsSection.swift
@@ -0,0 +1,84 @@
+import SwiftUI
+
+/// Settings → Sync: the switch, status, last sync, flagged items, Sync Now.
+struct SyncSettingsSection: View {
+    let sync: SyncController
+    @State private var confirmingOn = false
+
+    var body: some View {
+        let summary = SyncSummary(
+            status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
+        Section {
+            if sync.available {
+                Toggle("Sync with iCloud", isOn: Binding(
+                    get: { sync.isOn },
+                    set: { on in
+                        if on { confirmingOn = true } else { Task { await sync.turnOff() } }
+                    }
+                ))
+                .disabled(sync.working)
+                .accessibilityIdentifier("syncToggle")
+            }
+            LabeledContent("Status") {
+                Label(summary.title, systemImage: summary.symbol)
+                    .foregroundStyle(summary.tone.color)
+                    .accessibilityIdentifier("syncStatus")
+            }
+            if sync.isOn {
+                if let lastSynced = sync.lastSynced {
+                    LabeledContent("Last synced") {
+                        Text(lastSynced, style: .relative)
+                    }
+                }
+                if let pending = sync.status?.pending, pending > 0 {
+                    LabeledContent("Waiting to upload", value: "\(pending)")
+                }
+                ForEach(sync.status?.flagged ?? [], id: \.self) { id in
+                    HStack {
+                        Label("An item kept conflicting and was held back", systemImage: "exclamationmark.triangle")
+                            .foregroundStyle(.orange)
+                        Spacer()
+                        Button("Retry") { sync.retry(id: id) }
+                    }
+                }
+                if let notice = sync.status?.notice {
+                    HStack {
+                        Text(notice).foregroundStyle(.secondary)
+                        Spacer()
+                        Button("Dismiss") { sync.dismissNotice() }
+                    }
+                }
+                Button {
+                    Task { await sync.syncNow() }
+                } label: {
+                    if sync.working { ProgressView() } else { Text("Sync Now") }
+                }
+                .disabled(sync.working)
+                .accessibilityIdentifier("syncNow")
+            }
+        } header: {
+            Text("iCloud Sync")
+        } footer: {
+            if sync.available {
+                Text("Your vault syncs end-to-end encrypted through your private iCloud database. Apple can't read it.")
+            }
+        }
+        .confirmationDialog("Turn on iCloud sync?", isPresented: $confirmingOn, titleVisibility: .visible) {
+            Button("Turn On") { Task { await sync.turnOn() } }
+                .accessibilityIdentifier("confirmSyncOn")
+        } message: {
+            Text("Halo saves a snapshot of this vault, then uploads it, still encrypted, to your iCloud account. Your other devices can then join it.")
+        }
+    }
+}
+
+extension SyncSummary.Tone {
+    var color: Color {
+        switch self {
+        case .normal: .secondary
+        case .working: .secondary
+        case .attention: .orange
+        case .problem: .red
+        }
+    }
+}
diff --git a/app/Halo/Vault/WelcomeView.swift b/app/Halo/Vault/WelcomeView.swift
index 40c2a6f..b5090af 100644
--- a/app/Halo/Vault/WelcomeView.swift
+++ b/app/Halo/Vault/WelcomeView.swift
@@ -1,11 +1,22 @@
 import SwiftUI
 
 struct WelcomeView: View {
+    @Environment(CoreStore.self) private var store
     @State private var creating = false
+    @State private var joining = false
 
     var body: some View {
         if creating {
             CreateVaultFlow(onCancel: { creating = false })
+        } else if joining, let sync = store.sync {
+            JoinVaultView(
+                sync: sync,
+                onCancel: { joining = false },
+                onCreate: {
+                    joining = false
+                    creating = true
+                }
+            )
         } else {
             VStack(spacing: 20) {
                 Image(systemName: "display")
@@ -20,12 +31,14 @@ struct WelcomeView: View {
                     .buttonStyle(.borderedProminent)
                     .accessibilityIdentifier("createVault")
                 VStack(spacing: 4) {
-                    Button("Join existing vault") {}
-                        .disabled(true)
+                    Button("Join vault from iCloud") { joining = true }
+                        .disabled(!(store.sync?.available ?? false))
                         .accessibilityIdentifier("joinVault")
-                    Text("Available when sync arrives")
-                        .font(.footnote)
-                        .foregroundStyle(.secondary)
+                    if !(store.sync?.available ?? false) {
+                        Text("iCloud sync isn't available in this build")
+                            .font(.footnote)
+                            .foregroundStyle(.secondary)
+                    }
                 }
             }
             .padding(32)
diff --git a/app/HaloUITests/SyncFlowTests.swift b/app/HaloUITests/SyncFlowTests.swift
new file mode 100644
index 0000000..6c39f6a
--- /dev/null
+++ b/app/HaloUITests/SyncFlowTests.swift
@@ -0,0 +1,32 @@
+import XCTest
+
+/// Test builds carry no iCloud container (CI's are unsigned or ad hoc), so sync
+/// shows as unavailable and never touches CloudKit.
+final class SyncFlowTests: XCTestCase {
+    @MainActor
+    func testWelcomeOffersJoinOnlyWhenSyncIsAvailable() throws {
+        let app = XCUIApplication()
+        app.launchArguments += [
+            "-HaloTestDataName", "uitest-\(UUID().uuidString)",
+            "-HaloResetData", "YES",
+            "-HaloNoKeychain", "YES",
+        ]
+        app.launch()
+        let join = app.buttons["joinVault"]
+        XCTAssertTrue(join.waitForExistence(timeout: 10))
+        XCTAssertFalse(join.isEnabled)
+        XCTAssertTrue(app.staticTexts["iCloud sync isn't available in this build"].exists)
+    }
+
+    @MainActor
+    func testSettingsShowsSyncAsUnavailable() throws {
+        let app = XCUIApplication.freshUnlocked()
+        app.buttons["settingsButton"].tap()
+        // The status row's text may land in the element's label or its value.
+        let unavailable = NSPredicate(
+            format: "label CONTAINS %@ OR value CONTAINS %@", "isn't available", "isn't available")
+        let status = app.descendants(matching: .any).matching(unavailable).firstMatch
+        XCTAssertTrue(status.waitForExistence(timeout: 5))
+        XCTAssertFalse(app.switches["syncToggle"].exists)
+    }
+}
```

- [ ] **Step 2: Run the new UI tests on the iOS Simulator.**

Run:
```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/SyncFlowTests -only-testing:HaloUITests/VaultFlowTests -only-testing:HaloUITests/LibraryFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```
Expected: all pass. `SyncFlowTests` has two tests: Join is disabled with "iCloud sync isn't available in this build", and Settings shows the same status with no switch.

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add app
git commit -m "feat(app): sync settings, banners, two-vault choices, Join from iCloud"
```

### Task 4: The checklist, and the user's Apple Developer steps

**Files:**
- Create: `docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md`

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md b/docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md
new file mode 100644
index 0000000..e983494
--- /dev/null
+++ b/docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md
@@ -0,0 +1,122 @@
+# iCloud sync — manual two-device checklist
+
+Spec: `docs/superpowers/specs/2026-11-01-halo-icloud-sync-design.md`. Devices: your Mac (with your real vault) and your iPhone, both signed in to the same Apple Account with iCloud Drive on. Debug builds talk to CloudKit's **Development** environment, so nothing here touches what a TestFlight build will see.
+
+Tick each box, and write down anything odd next to it (what you did, what you saw, the time).
+
+## 0. Before you start (one time)
+
+- [ ] **Capabilities registered.** Plan F2 Task 1 has the steps (iCloud container `iCloud.com.spencermcguire.halord`, Push Notifications, and on iOS Background Modes → Remote notifications).
+- [ ] **First signed run from Xcode:**
+  - [ ] the Mac (scheme Halo, My Mac, ⌘R);
+  - [ ] the iPhone (scheme Halo, your iPhone, ⌘R).
+- [ ] **A backup of the Mac vault exists.**
+  - [ ] In Settings → Backups, use **Export Backup…**, and keep the file somewhere safe.
+  - [ ] Note how many computers, folders and credentials the Mac shows: ____ / ____ / ____.
+
+## 1. Turn on sync on the Mac (first upload)
+
+- [ ] **Turn sync on.** Settings → iCloud Sync → **Sync with iCloud** → **Turn On**.
+  - [ ] The status goes "Waiting for iCloud", then "Uploading your vault", then "Syncing", then "Up to date".
+- [ ] **The presync snapshot exists.** A `halo-snapshot-…-presync.sqlite` file appears in Settings → Backups (snapshots list).
+- [ ] **The data reached CloudKit.** CloudKit Console → `iCloud.com.spencermcguire.halord` → Development → Private Database → zone **Vault**.
+  - [ ] It has one `Envelope` record per item, plus one with `rtype = vault_header`.
+  - [ ] The payloads are unreadable bytes. No names or addresses are visible.
+- [ ] **The sidebar footer says "Up to date".**
+
+## 2. Join on the iPhone
+
+- [ ] **Join.**
+  - [ ] Delete Halo from the iPhone first if it has a test vault.
+  - [ ] Launch, then **Join vault from iCloud** → **Join**.
+  - [ ] It shows "Looking for your vault in iCloud…", then the lock screen with "Enter your vault's passphrase or Recovery Key to finish joining."
+- [ ] **Unlock.** **Use passphrase** → your Mac vault's passphrase.
+  - [ ] The tree, credentials and counts match step 0.
+- [ ] **Connect.** Open one SSH or RDP connection from the iPhone using a saved credential.
+  - [ ] The password works.
+  - [ ] A trusted host key or certificate synced, so you aren't asked to trust it again.
+- [ ] **Face ID.** Lock, then unlock with Face ID.
+
+## 3. Everyday edits
+
+- [ ] **Mac to iPhone.** Rename a folder on the Mac.
+  - [ ] Within about 30 s it shows on the iPhone (foreground the app if needed).
+- [ ] **iPhone to Mac.** Add a computer on the iPhone.
+  - [ ] It appears on the Mac.
+- [ ] **A move.** Move a computer into another folder on the Mac.
+  - [ ] It moves on the iPhone.
+- [ ] **Trash and restore.** Trash a computer on the iPhone.
+  - [ ] It's in the Mac's Trash.
+  - [ ] Restore it on the Mac, and it comes back on the iPhone.
+- [ ] **Settings.** Change a folder's default SSH port on the Mac.
+  - [ ] The iPhone's inspector shows it as inherited.
+
+## 4. Offline edits on both devices
+
+- [ ] **Go offline.** Put the iPhone in Airplane Mode, and turn the Mac's Wi-Fi off (or unplug it).
+- [ ] **Edit both.**
+  - [ ] On the Mac: rename computer **A**, and change computer **B**'s notes.
+  - [ ] On the iPhone: change computer **A**'s notes, and rename computer **B**.
+  - [ ] On both: add one new computer each.
+- [ ] **Reconnect** the Mac first, then the iPhone.
+  - [ ] Both devices end with A's name from the Mac and A's notes from the iPhone.
+  - [ ] Both end with B's notes from the Mac and B's name from the iPhone.
+  - [ ] Both new computers are on both devices.
+  - [ ] Neither shows "items couldn't sync".
+
+## 5. Conflicting edits to the same field
+
+- [ ] **Edit while offline.** With both offline, rename computer **C** on the Mac to "C-mac", then a minute later on the iPhone to "C-phone".
+- [ ] **Reconnect both.**
+  - [ ] Both show **C-phone** (the later edit wins).
+
+## 6. A credential edit
+
+- [ ] **Change the password.** On the Mac, change a saved credential's password to a new value. (Use a test machine, or change it on the server too.)
+- [ ] **Connect from the iPhone** with that credential.
+  - [ ] The new password is used.
+- [ ] **Switch the secret type.** On the iPhone, change that credential from a password to an SSH key.
+  - [ ] The Mac shows it as a key, never a mix of password and key fields.
+
+## 7. A locked device catches up
+
+- [ ] **Edit while the iPhone is locked.** Lock Halo on the iPhone, and leave it in the background for a few minutes. On the Mac, add a folder.
+- [ ] **Unlock the iPhone.**
+  - [ ] The folder is there right after unlocking.
+
+## 8. Passphrase change
+
+- [ ] **Change it on the Mac.** Settings → **Change Passphrase**.
+- [ ] **Check the iPhone.** Sync the iPhone (foreground it).
+  - [ ] Settings → iCloud Sync shows "The vault's passphrase was changed on another device."
+  - [ ] Lock, then unlock with the **new** passphrase.
+
+## 9. iCloud sign-out and account change (use a spare Apple Account if you have one)
+
+- [ ] **Sign out.** On the iPhone, Settings → Apple Account → Sign Out (keep data on the device).
+  - [ ] Halo shows "Paused: sign in to iCloud to sync".
+  - [ ] Edits still work locally.
+- [ ] **Sign back in** with the same account.
+  - [ ] The banner goes away.
+  - [ ] The offline edits upload.
+- [ ] **Different account (optional).** Sign in with a **different** account.
+  - [ ] Halo shows "Paused: a different iCloud account is signed in".
+  - [ ] Nothing uploads (CloudKit Console for that account stays empty) until you tap **Sync with This Account**.
+
+## 10. Two vaults (optional; needs a spare device or a reset iPhone)
+
+- [ ] **Create a second vault.** On a device with sync off, create a new vault with one computer "Spare".
+- [ ] **Turn sync on** with the same Apple Account.
+  - [ ] It shows "Paused: iCloud holds a different vault".
+  - [ ] Nothing uploaded.
+- [ ] **Copy the items in.** **Choose…** → **Copy This Device's Items into the iCloud Vault…** → the Mac vault's passphrase.
+  - [ ] "Spare" appears on the Mac.
+  - [ ] The device now unlocks with the Mac vault's passphrase.
+
+## 11. Afterwards
+
+- [ ] **Counts.** The Mac's counts equal step 0 plus what you added.
+- [ ] **Quarantine.** Settings → Diagnostics: "Unreadable items" is 0 on both devices.
+- [ ] **Clean up.** Remove the test computers.
+
+Report back with the boxes you couldn't tick.
```

- [ ] **Step 2: Commit.**

```bash
git add docs
git commit -m "docs: iCloud sync manual two-device checklist"
```

- [ ] **Step 3: The user registers the capabilities.** These steps need the user's Apple Developer account. The controller tells the user exactly this, and waits.
  1. Open `app/Halo.xcodeproj` in Xcode. Run `xcodegen generate --spec app/project.yml` first if the project is missing.
  2. Select the **Halo** target, then **Signing & Capabilities**, and check that Team is *Z4JCFHY88D* with **Automatically manage signing** on.
  3. Make sure the capabilities are registered with Apple: **+ Capability** → **iCloud**, tick **CloudKit**, and tick the container `iCloud.com.spencermcguire.halord`. If it isn't listed, press **+** under Containers and type exactly that. Then **+ Capability** → **Push Notifications**. On the iOS destination, also add **+ Capability** → **Background Modes** → tick **Remote notifications**.
     - The entitlements files already hold these keys; adding the capabilities registers them on the App ID and in the profiles.
     - If Xcode rewrites `Halo-macOS.entitlements`, `Halo-iOS.entitlements` or `Halo-Info.plist`, keep the keys this plan added. If it adds the same keys in a different order, that's fine.
  4. Choose **My Mac** and press **⌘R**. Then choose the iPhone and press **⌘R**. Approve any keychain or provisioning prompts.
  5. Tell the controller once both have launched. After that the agent can build signed apps from the shell.

- [ ] **Step 4: The user runs the checklist.** Use `docs/superpowers/2026-11-01-icloud-sync-manual-checklist.md`, and report the boxes that couldn't be ticked.
