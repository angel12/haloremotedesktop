# Halo Multiple Vaults — Plan I2: the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** several vaults side by side in Halo's app, on the Rust core from Plan I1:
- an app-wide `AppStore` (registry, app phase, session tabs, auto-lock) and one `VaultStore` per vault (core, Keychain item, library, and sync for the iCloud vault);
- one Keychain item per vault (`vault-key.<id>`), one Face ID / Touch ID prompt for all of them, and the old `vault-key` item renamed on the first unlock;
- session tabs that know their vault, a `session-tabs.json` that records it, and tabs that come back into the right vault as each one unlocks;
- one collapsible sidebar section per vault (header with name, kind and sync status; drag to reorder; its own Favorites, Unfiled and Trash), search grouped by vault, and locked, failed and not-set-up section states;
- New Local Vault…, Join iCloud Vault… and Restore Backup… (Replace or Keep Both), Rename… and Remove from This Device…;
- Move to Vault ▸ and Copy to Vault ▸, drag to another vault to move and ⌥-drag to copy (Mac), and a vault picker in Settings;
- unit tests, a UI test across two vaults with a relaunch, the manual checklist, and the spec's record of changes.

**Architecture:**
- **Stores (Task 1):** `CoreStore` is replaced by `AppStore` (`app/Halo/Core/AppStore.swift`) and `VaultStore` (`app/Halo/Core/VaultStore.swift`). `AppStore` opens `VaultRegistry` at Halo's root folder (the same `LaunchConfig.dataDir` as today; I1's `VaultRegistry.open` moves an old install into `vaults/<id>/`) and makes a `VaultStore` per `VaultEntry`. Each `VaultStore` gets its core from `registry.core(id:)`; a core that won't open leaves that vault `.failed` and the others working. The app phase is derived from the vaults: `welcome` with no set-up vault, `unlocked` when any vault is, `failed` when all failed, else `locked`; `.recoveryKey(code:)` stays the first vault's setup screen. `AppStore` keeps the old `CoreStore` surface (`library`, `sync`, `status`, `createVault`, `unlockWith…`, `lock`, the Settings calls), acting on the *focused* vault, so views change type name only.
- **Keychain (Task 2):** `VaultKeyStore` reads and writes items by account. `KeychainVault.load(accounts:reason:)` checks which items exist without authentication, evaluates `.deviceOwnerAuthentication` once on an `LAContext` ("Unlock Halo"), then reads each item with `kSecUseAuthenticationContext`. `VaultKeyItem` binds a store to `vault-key.<id>`. `AppStore.unlockWithBiometrics()` also asks for the legacy `vault-key` item and moves it to the vault it opens.
- **Tabs (Task 3):** `SessionTab.vaultId`; `TabsFile.Entry.vaultId` (optional, so old files decode); `AppStore.start()` fills it in for an upgraded install. `SessionStore` no longer holds a core: sessions open through `library.core`; it restores each vault's saved tabs when that vault's library appears, in file order, and keeps the entries of still-locked vaults in the file. A `.tabLibrary(tab)` modifier gives tab views their own vault's library.
- **Sidebar (Task 4):** a shared `Workspace` (`selection: VaultItem?`, `searchText`, `sheet: VaultSheet?`, collapsed sections). `LibraryStore.selection`, `.searchText` and `.sheet` become views of it, so existing per-library code keeps working; the focused vault is the one holding the sheet or the selection. `SidebarView` and the iPhone root list draw a `VaultSection` per vault. Drags carry `halo-node:<vault>:<node>`.
- **Flows (Task 5) and transfers (Task 6):** `AppStore.createAnotherVault`, `beginICloudJoin` / `abandonICloudJoin`, `addBackup(from:keepBoth:)`, `renameVault`, `removeVault`, `transfer(_:from:to:parent:copy:)` and `drop(_:into:parent:copy:)`, with the sheets and menus that call them.
- **FFI:** the app uses I1's `VaultRegistry`, `VaultEntry`, `VaultKind`, `BackupAdd`, `MoveOutcome`, `HaloCore.vaultName()` and `recoverBackup(dataDir:path:)` (`docs/superpowers/plans/2026-11-07-halo-ffi-vaults-swift-api.txt`). No Rust changes.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, LocalAuthentication, Security, XCTest and XCUITest; XcodeGen; the I1 XCFramework (UniFFI).

**Spec:** `docs/superpowers/specs/2026-11-07-halo-multiple-vaults-design.md` (§4 Swift app, §5 errors, §6 steps 1 and 4, §7 Swift unit, UI tests and manual checklist, §8 I2). Parent: `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md`. Task 7 appends this plan's changes to the spec.

**Builds on:** `main` with Plan I1 merged (`docs/superpowers/plans/2026-11-07-halo-vaults-plan-i1.md`): `VaultRegistry`, per-credential keys, the shared runtime, copy and move.

These diffs were not run before the plan was written. If something doesn't compile or a test fails, fix it in the task's own spirit and note the difference in the ledger and in Task 7's spec section when it changes behaviour.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. CI's macOS runner has Xcode 26.5, so use no API newer than the iOS 26 / macOS 26 SDKs, and no deprecated Keychain keys (`kSecUseAuthenticationUI`): deprecation warnings fail the gate. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **XCFramework:** I1 changed `crates/ffi`, so build it once from I1's result before Task 1, from the repository root with `CARGO_TARGET_DIR` unset: `scripts/build-xcframework.sh`. Check that `app/Generated/halo_ffi.swift` declares `public protocol VaultRegistryProtocol` and `public struct MoveOutcome`. No I2 task changes `crates/`.
- **App gate** (every task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Both builds must have no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's). Tests that need a test server skip when it isn't running.
- **UI tests** (Tasks 1, 4, 5 and 7 touch what they drive): after the gate, run the iPhone UI tests once per task that changes the sidebar, Welcome or lock screen:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

  Tests that need `test-sshd`, `test-vncd`, `test-rdpd`, `test-pved` or `test-kvmd` skip without them; the vault, library and sync flows must pass.
- **Test data:** DEBUG builds keep `-HaloTestDataName` (a temp folder as Halo's root), `-HaloResetData` and `-HaloNoKeychain` (`NullKeyStore`). Unit tests use `EphemeralKeyStore` and fresh temp roots (`TestVault.freshDir()`); they never touch the real Keychain.
- **Copy:** "New Local Vault…", "Join iCloud Vault…", "Restore Backup…", "Rename…", "Vault Settings…", "Remove from This Device…", "Move to Vault", "Copy to Vault", "Unlock with Passphrase…", "Can't open *vault*", "Unlock *vault* first."; the biometric prompt says "Unlock Halo".
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

Task 7 records each of these in the spec:
- **A Local vault can't become the iCloud vault.** The Sync section belongs to the iCloud vault; with none, Settings shows only iCloud's status. An upgraded install whose sync was off becomes a Local vault and loses "Turn on sync"; to sync, use Join iCloud Vault… (creating one if iCloud has none) and copy folders across (Tasks 1, 5).
- **A new iCloud vault is made through Join:** when Join finds no vault in iCloud, Create Vault creates the iCloud vault on the entry the join registered and turns sync on (Tasks 1, 5).
- **"Recover from Snapshot…" is "Recover from Backup…"**, a file picker. A vault whose core can't open can't list its snapshots, and `recoverBackup` only repairs a damaged header, so other open failures offer Remove only (Task 4).
- **⌥-drag copies on the Mac only.** SwiftUI drops carry no modifier keys on iPad; iPad and iPhone use Copy to Vault ▸ (Task 6).
- **The lock screen has a vault picker** when no vault is unlocked and there are several: its passphrase and Recovery Key fields unlock the chosen one; the rest unlock from their sections (Task 4).
- **Search covers unlocked vaults** (a locked vault's names are encrypted).
- **A tab whose vault is locked** keeps running; Reconnect on it shows "Unlock *vault* first." instead of connecting (Task 3).
- **`session-tabs.json` keeps camelCase keys** (`vaultId`, `hostId`, `endpointId`), as today; entries of vaults still locked this launch stay in the file after the open tabs (Task 3).
- **Welcome's first vault is named "Halo"** without asking; New Local Vault… in the sidebar asks for a name (Task 5).
- **Credentials and Settings act on a chosen vault:** Credentials on the focused vault (the selection's), Settings through its picker (Task 6).
- **A move whose copy committed but whose Trash step failed** reports "Copied to *vault*, but the originals couldn't be moved to Trash." (I1's `MoveOutcome.sourceTrashed`; Task 6).
- **The UI test uses two Local vaults:** test builds have no iCloud container, so "beside the iCloud one" is covered by unit tests and the manual checklist (Task 7).

## File structure

| File | Task | Responsibility |
|---|---|---|
| `app/Halo/Core/AppStore.swift` (new) | 1–6 | app phase, registry, vaults, sessions, unlock, Settings calls, flows, transfers |
| `app/Halo/Core/VaultStore.swift` (new) | 1, 2, 4 | one vault: core, key item, library, sync, status, its own calls |
| `app/Halo/Core/CoreStore.swift` | 1 | deleted |
| `app/Halo/Core/VaultKeyStore.swift` | 2 | items by account, one-prompt load, `VaultKeyItem`, test stores |
| `app/Halo/Core/Workspace.swift` (new) | 4 | `VaultItem`, `VaultSheet`, `Workspace`, `NodeDrag` |
| `app/Halo/Library/LibraryStore.swift` | 1, 4 | `vaultId`; selection, search and sheet through the workspace |
| `app/Halo/Sessions/SessionStore.swift` | 1, 3 | no core; vault-aware open, restore and save |
| `app/Halo/Sessions/SessionTab.swift` | 3 | `vaultId`, `vaultName` in the tooltip |
| `app/Halo/Sessions/TabsFile.swift` | 3 | `vaultId`, `addVaultIds(at:vaultId:)` |
| `app/Halo/Sessions/SessionTabBar.swift`, `CompactSessionsView.swift`, `SessionContentView.swift` | 3 | `.tabLibrary(tab)`, vault in the chip menu, `EditRequest.vault` |
| `app/Halo/Sync/SyncController.swift` | 2, 5 | `VaultKeyItem`; `shutDown()` |
| `app/Halo/Sync/SyncSettingsSection.swift` | 1 | `NoICloudVaultSection` |
| `app/Halo/Sidebar/SidebarView.swift`, `NodeRows.swift`, `CompactListView.swift`, `BannerSection.swift` | 4, 6 | vault sections, rows, banners, drops, transfer menus |
| `app/Halo/Sidebar/VaultSection.swift` (new) | 4, 5 | header, locked / failed rows, unlock sheet, header menu |
| `app/Halo/Sidebar/VaultSheets.swift` (new) | 5 | add-vault menu, New Local Vault, Join, Restore, Remove |
| `app/Halo/Main/MainView.swift`, `MainToolbar.swift` | 4 | workspace sheet and selection; New Computer in ▸ |
| `app/Halo/Vault/WelcomeView.swift`, `CreateVaultFlow.swift`, `LockView.swift` | 1, 4, 5 | registry-backed Welcome, named creation, lock-screen picker |
| `app/Halo/Settings/SettingsView.swift`, `BackupViews.swift` | 1, 4, 6 | iCloud section; restore target; vault picker |
| `app/Halo/HaloApp.swift`, `RootView.swift` and the other `CoreStore` users | 1 | type rename |
| `app/HaloTests/TestSupport.swift`, `CoreStoreTests.swift`, `BackupTests.swift`, `SessionStoreTests.swift`, `SyncTests.swift`, `LibraryStoreTests.swift` | 1–4 | the new stores |
| `app/HaloTests/VaultStoreTests.swift` (new) | 1, 3–6 | upgrade, join, tabs migration, sections, flows, transfers |
| `app/HaloTests/MultiVaultUnlockTests.swift` (new) | 2 | one prompt, missing item, legacy item |
| `app/HaloUITests/UITestSupport.swift`, `MultipleVaultsFlowTests.swift` (new) | 7 | two vaults, copy, relaunch, tabs |
| `docs/superpowers/2026-11-07-multiple-vaults-manual-checklist.md` (new) | 7 | the manual checklist |
| `docs/superpowers/specs/2026-11-07-halo-multiple-vaults-design.md` | 7 | changes made while planning I2 |

---

### Task 1: `AppStore` and `VaultStore` over the registry

Single-vault behaviour is unchanged: one vault, one lock screen, the same views. Only the stores change, and every existing test passes after mechanical updates.

**Files:**
- Create: `app/Halo/Core/VaultStore.swift`, `app/Halo/Core/AppStore.swift`, `app/HaloTests/VaultStoreTests.swift`
- Delete: `app/Halo/Core/CoreStore.swift`
- Modify: `app/Halo/Library/LibraryStore.swift`, `app/Halo/Sessions/SessionStore.swift`, `app/Halo/Vault/WelcomeView.swift`, `app/Halo/Vault/CreateVaultFlow.swift`, `app/Halo/Settings/SettingsView.swift`, `app/Halo/Sync/SyncSettingsSection.swift`, every file naming `CoreStore` (type rename)
- Modify tests: `app/HaloTests/TestSupport.swift`, `CoreStoreTests.swift`, `BackupTests.swift`, `SessionStoreTests.swift`, `SyncTests.swift`, `LibraryStoreTests.swift`

**Interfaces:**
- Produces: `enum VaultPhase { noVault, locked, unlocked, failed(String) }`; `VaultStore` (`id`, `entry`, `phase`, `library`, `sync`, `status`, `message`, `core`, `dataDir`, `recoverable`, `create`, `unlock(withKey:)`, `unlock(_:)`, `lock`, Settings calls, `replace(withBackupAt:)`, `snapshots`); `AppStore` (`phase`, `vaults`, `sessions`, `busy`, `message`, `recoveryKeyGateShown`, `cloudAvailable`, `autoLock`, `vault(_:)`, `focusedVault`, `library`, `sync`, `status`, `start`, `createVault(passphrase:kind:name:)`, `addVault(kind:name:passphrase:)`, `beginICloudJoin() -> VaultStore?`, `abandonICloudJoin()`, `unlockWithBiometrics`, `unlockWithPassphrase(_:vault:)`, `unlockWithRecovery(_:vault:)`, `lock`, `scenePhaseChanged`, Settings calls taking `vault:`, `restoreBackup(from:into:)`, `addBackup(at:keepBoth:) -> BackupAddition`, `snapshots(vault:)`, `canCreateItems`, `canRecoverFromBackup`); `SessionStore(dataDir:defaults:)` with `cores`; `LibraryStore(core:vaultId:)`.
- Consumes: I1's `VaultRegistry.open(rootDir:)`, `vaults()`, `core(id:)`, `createLocal(name:)`, `addIcloud()`, `remove(id:deleteData:)`, `addFromBackup(path:)`, `addFromBackupKeepBoth(path:)`, `recoverBackup(dataDir:path:)`.

- [ ] **Step 1: Write the failing tests.** Create `app/HaloTests/VaultStoreTests.swift`:

```swift
import XCTest
@testable import Halo

@MainActor
final class VaultStoreTests: XCTestCase {
    /// Spec §6: an install from before multiple vaults opens as its one vault.
    func testAnOldInstallOpensAsItsOneVault() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let old = try HaloCore.open(dataDir: root.path(percentEncoded: false))
            _ = try old.createVault(passphrase: "pw")
            _ = try old.createFolder(parent: nil, name: "Servers", position: .end)
            old.lock()
        }
        let store = AppStore(root: root, keyStore: EphemeralKeyStore())
        await store.start()
        XCTAssertEqual(store.vaults.map { $0.entry.kind }, [.local])
        XCTAssertEqual(store.phase, .locked)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.library?.children(of: nil).map(\.name), ["Servers"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: root.appending(path: "vaults.json").path(percentEncoded: false)))
    }

    func testAFreshRootIsWelcomeAndCreatesALocalVault() async throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        XCTAssertEqual(store.phase, .welcome)
        await store.createVault(passphrase: "pw")
        guard case .recoveryKey = store.phase else { return XCTFail("expected the Recovery Key, got \(store.phase)") }
        XCTAssertEqual(store.vaults.map { $0.entry.kind }, [.local])
        XCTAssertEqual(store.vaults.first?.name, "Halo")
        XCTAssertNil(store.sync, "a Local vault has no sync")
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testCancellingAJoinRemovesTheICloudEntry() async throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        let joining = try XCTUnwrap(store.beginICloudJoin())
        XCTAssertNotNil(joining.sync)
        XCTAssertEqual(store.vaults.count, 1)
        XCTAssertEqual(store.phase, .welcome, "a vault still being joined isn't one yet")
        XCTAssertTrue(store.beginICloudJoin() === joining, "a second Join reuses the entry")
        await store.abandonICloudJoin()
        XCTAssertTrue(store.vaults.isEmpty)
    }

    func testCreatingAfterAnEmptyJoinMakesTheICloudVault() async throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        let joining = try XCTUnwrap(store.beginICloudJoin())
        await store.createVault(passphrase: "pw", kind: .icloud)
        XCTAssertEqual(store.vaults.count, 1, "the join's entry is the new vault")
        XCTAssertTrue(store.vaults.first === joining)
        XCTAssertEqual(store.vaults.first?.entry.kind, .icloud)
        store.confirmRecoveryKeySaved()
        XCTAssertNotNil(store.sync)
    }
}
```

- [ ] **Step 2: Run them to see them fail**

Run the gate's test command with `-only-testing:HaloTests/VaultStoreTests`.
Expected: compile errors (`cannot find 'AppStore' in scope`).

- [ ] **Step 3: `VaultStore`.** Create `app/Halo/Core/VaultStore.swift`:

```swift
import Foundation
import Observation

enum VaultPhase: Equatable {
    /// Registered but not created yet (an iCloud join still looking).
    case noVault
    case locked
    case unlocked
    case failed(String)
}

/// One vault: its core, its Keychain item, its library while unlocked and, for the
/// iCloud vault, its sync. Owned by `AppStore`; slow Rust calls run in detached tasks.
@MainActor
@Observable
final class VaultStore: Identifiable {
    let id: String
    private(set) var entry: VaultEntry
    private(set) var phase: VaultPhase = .locked {
        didSet {
            guard phase != oldValue else { return }
            syncLibrary()
            onPhaseChange?()
        }
    }
    /// Non-nil exactly while unlocked.
    private(set) var library: LibraryStore?
    /// The iCloud vault's sync; nil for Local vaults and when the core couldn't open.
    private(set) var sync: SyncController?
    private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    /// A notice for this vault's own section (a failed unlock, a restore).
    var message: String?

    /// Nil when the database couldn't be opened (`phase` is `.failed`).
    @ObservationIgnored private(set) var core: HaloCore?
    /// `vaults/<id>` under Halo's root: where a vault whose core can't open is recovered.
    @ObservationIgnored let dataDir: URL?
    /// The core failed to open because of its header, so a backup can replace it.
    @ObservationIgnored let recoverable: Bool
    @ObservationIgnored let keyStore: VaultKeyStore
    @ObservationIgnored private var bridge: CoreBridge?
    /// Called after `phase` changes, so the app can work out its own.
    @ObservationIgnored var onPhaseChange: (() -> Void)?
    /// Called with each new library (the app restores tabs into it).
    @ObservationIgnored var onLibrary: ((LibraryStore) -> Void)?

    init(entry: VaultEntry, registry: VaultRegistry, keyStore: VaultKeyStore, dataDir: URL?,
         cloudContainer: String?) {
        id = entry.id
        self.entry = entry
        self.keyStore = keyStore
        self.dataDir = dataDir
        let opened = Result(catching: { try registry.core(id: entry.id) })
        switch opened {
        case .success(let core):
            recoverable = false
            phase = Self.phase(of: core)
        case .failure(let error):
            recoverable = AppStore.recoveryIsAvailable(for: error)
            phase = .failed(presentableMessage(error))
        }
        guard case .success(let core) = opened else { return }
        self.core = core
        if entry.kind == .icloud {
            sync = SyncController(core: core, containerID: cloudContainer, keyStore: keyStore)
        }
        let bridge = CoreBridge { [weak self] change in
            Task { @MainActor in self?.apply(change) }
        }
        self.bridge = bridge
        core.setListener(listener: bridge)
        refreshStatus()
    }

    var name: String { entry.name }
    var isICloud: Bool { entry.kind == .icloud }

    static func phase(of core: HaloCore) -> VaultPhase {
        switch core.state() {
        case .noVault: .noVault
        case .locked: .locked
        case .unlocked: .unlocked
        case .failed: .failed("Halo core failed. Restart Halo to reopen the vault.")
        }
    }

    /// Reads the core's state again (after a change, an unlock or a lock).
    func refreshPhase() {
        guard let core else { return }
        phase = Self.phase(of: core)
        refreshStatus()
    }

    func updateEntry(_ entry: VaultEntry) { self.entry = entry }

    // MARK: Creating, unlocking, locking

    /// Creates the vault. Returns its Recovery Key and whether its key reached the Keychain.
    func create(passphrase: String) async throws -> (code: String, keySaved: Bool) {
        guard let core else { throw Self.noCore }
        let info = try await Task.detached { try core.createVault(passphrase: passphrase) }.value
        let saved = (try? keyStore.save(key: info.key.bytes)) != nil
        refreshPhase()
        return (info.recoveryCode, saved)
    }

    enum KeyUnlock: Equatable {
        case unlocked
        case wrongKey
        case failed(String)
    }

    /// Unlocks with a key read from the Keychain.
    func unlock(withKey key: Data) async -> KeyUnlock {
        guard let core else { return .failed(Self.noCore.userMessage) }
        do {
            try await Task.detached { try core.unlockWithKey(key: key) }.value
        } catch let error as HaloError where error.kind == .wrongVaultKey {
            return .wrongKey
        } catch {
            return .failed(presentableMessage(error))
        }
        refreshPhase()
        snapshotIfDue()
        return .unlocked
    }

    /// Unlocks with a passphrase or Recovery Key and keeps the key for Face ID / Touch ID.
    /// Returns whether the key was saved.
    func unlock(_ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async throws -> Bool {
        guard let core else { throw Self.noCore }
        let handoff = try await Task.detached { try call(core) }.value
        let saved = (try? keyStore.save(key: handoff.bytes)) != nil
        refreshPhase()
        snapshotIfDue()
        return saved
    }

    func lock() {
        core?.lock()
        refreshPhase()
    }

    // MARK: Settings

    func changePassphrase(old: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.changePassphrase(old: old, new: new) }.value
    }

    /// For a forgotten passphrase: the Recovery Key stands in for the old one.
    func resetPassphrase(recoveryCode: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.resetPassphraseWithRecovery(code: recoveryCode, new: new) }.value
    }

    func regenerateRecoveryKey(passphrase: String) async throws -> String {
        let core = try unlockedCore
        return try await Task.detached { try core.regenerateRecoveryKey(passphrase: passphrase) }.value
    }

    /// Writes unreadable records (still encrypted) to a temporary file for sharing.
    func exportQuarantine() throws -> URL {
        let core = try unlockedCore
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-unreadable-items.jsonl")
        _ = try core.exportQuarantine(path: url.path(percentEncoded: false))
        return url
    }

    // MARK: Backups

    /// Writes a copy of the whole vault (still encrypted) to a temporary file for saving.
    func exportBackup() async throws -> URL {
        guard let core else { throw Self.noCore }
        let day = Date.now.formatted(.iso8601.year().month().day())
        let url = FileManager.default.temporaryDirectory.appending(path: "\(entry.name) Backup \(day).halobackup")
        try await Task.detached { try core.exportBackup(path: url.path(percentEncoded: false)) }.value
        return url
    }

    /// Replaces the vault with the backup or snapshot at `path` (a local copy). The current
    /// vault is kept as a snapshot first; afterwards the vault is locked and opens with the
    /// backup's passphrase or Recovery Key.
    func replace(withBackupAt path: String) async throws {
        guard let core else { throw Self.noCore }
        try await sync?.beginRestore()
        do {
            try await Task.detached { try core.restoreBackup(path: path) }.value
        } catch {
            refreshPhase()
            let incomplete = (error as? HaloError)?.kind == .restoreIncomplete
            if incomplete { keyStore.delete() }
            await sync?.finishRestore(resume: !incomplete)
            throw error
        }
        keyStore.delete()
        refreshPhase()
        await sync?.finishRestore()
    }

    /// Daily snapshots, newest first; empty when there are none or they can't be read.
    func snapshots() -> [SnapshotInfo] {
        (try? core?.listSnapshots()) ?? []
    }

    /// Takes today's snapshot if it hasn't been taken yet. Failures are not shown: the
    /// next unlock tries again.
    func snapshotIfDue() {
        guard let core else { return }
        Task.detached(priority: .utility) { _ = try? core.snapshotIfDue() }
    }

    func refreshStatus() {
        guard let core else { return }
        do { status = try core.status() }
        catch { phase = .failed(presentableMessage(error)) }
    }

    // MARK: Private

    static let noCore = HaloError.Failed(kind: .unexpected, message: "Halo couldn't open this vault's data.", retryable: false)

    private var unlockedCore: HaloCore {
        get throws {
            guard let core, phase == .unlocked else {
                throw HaloError.Failed(kind: .locked, message: "\(entry.name) is locked.", retryable: false)
            }
            return core
        }
    }

    private func apply(_ change: ChangeSet) {
        library?.apply(change)
        // Unlocking, locking and vault changes can change sync's phase and ours.
        if change.vault {
            sync?.refresh()
            refreshPhase()
        }
    }

    /// A library exists exactly while unlocked; locking drops every cached name.
    private func syncLibrary() {
        if phase == .unlocked {
            if library == nil, let core {
                let library = LibraryStore(core: core, vaultId: id)
                self.library = library
                onLibrary?(library)
            }
        } else {
            library?.invalidatePublicKeyLoads()
            library = nil
        }
    }
}
```

- [ ] **Step 4: `AppStore`.** `git rm app/Halo/Core/CoreStore.swift` and create `app/Halo/Core/AppStore.swift`:

```swift
import Foundation
import Observation
import SwiftUI

enum AppPhase: Equatable {
    case loading
    /// No vault is set up.
    case welcome
    /// The first vault was just created; its Recovery Key is on screen.
    case recoveryKey(code: String)
    /// No vault is unlocked.
    case locked
    /// At least one vault is unlocked; locked ones show in their own sidebar sections.
    case unlocked
    /// Every vault failed to open, or Halo's list of vaults couldn't be read.
    case failed(String)
}

/// What adding a backup did.
enum BackupAddition {
    case added(VaultStore)
    /// A registered vault has the backup's vault id: Replace it or Keep Both.
    case clash(VaultStore)
}

/// The app-wide store: the vault registry, a `VaultStore` per vault, the session tabs
/// (which span vaults) and auto-lock. Slow Rust calls run in detached tasks; results
/// are applied on the main actor.
@MainActor
@Observable
final class AppStore {
    /// Changing phase clears `message`: a notice belongs to the screen that showed it.
    /// Set a notice for the new screen after assigning the phase.
    private(set) var phase: AppPhase = .loading {
        didSet {
            if phase != oldValue { message = nil }
            if phase != .unlocked { recoveryKeyGateShown = false }
        }
    }
    /// In sidebar order.
    private(set) var vaults: [VaultStore] = []
    /// The open tabs; they keep running while vaults are locked.
    private(set) var sessions: SessionStore?
    private(set) var busy = false
    /// True while a Face ID / Touch ID prompt may be on screen; its sheet makes the
    /// scene inactive, which must not count as leaving on macOS.
    private(set) var authenticating = false
    /// The last user-facing error or notice; views show it and may clear it.
    var message: String?
    /// True while a newly generated Recovery Key waits for confirmation (Settings, a new
    /// vault's sheet); like the setup screen, it suppresses auto-lock. Cleared whenever
    /// the app leaves `.unlocked`.
    var recoveryKeyGateShown = false
    /// False when this build has no iCloud container (ad-hoc and test builds).
    let cloudAvailable: Bool

    @ObservationIgnored let autoLock: AutoLock
    @ObservationIgnored private var registry: VaultRegistry?
    @ObservationIgnored private let root: URL
    @ObservationIgnored private let keyStore: VaultKeyStore
    @ObservationIgnored private let cloudContainer: String?
    @ObservationIgnored private let tabsURL: URL?
    @ObservationIgnored private var started = false
    /// True while Welcome creates the first vault, so a listener-driven `.unlocked`
    /// can't flash before the Recovery Key screen.
    @ObservationIgnored private var creating = false
    @ObservationIgnored private var wasInBackground = false

    /// `root` is Halo's folder (`vaults.json`, `vaults/`, `session-tabs.json`).
    /// `remembersTabs` false keeps tabs in memory (tests). `cloudContainer` nil or empty
    /// leaves iCloud sync unavailable (tests, ad-hoc builds).
    init(root: URL, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), cloudContainer: String? = nil,
         remembersTabs: Bool = false) {
        self.root = root
        self.keyStore = keyStore
        self.autoLock = autoLock
        self.cloudContainer = cloudContainer
        cloudAvailable = !(cloudContainer ?? "").isEmpty
        tabsURL = remembersTabs ? root.appending(path: TabsFile.fileName) : nil
        sessions = SessionStore(dataDir: remembersTabs ? root : nil)
        do {
            registry = try VaultRegistry.open(rootDir: root.path(percentEncoded: false))
        } catch {
            phase = .failed(presentableMessage(error))
        }
        sessions?.cores = { [weak self] in self?.vaults.compactMap { $0.core } ?? [] }
        if let registry {
            vaults = registry.vaults().map { makeVault($0, registry: registry) }
        }
    }

    static func makeDefault() -> AppStore {
        let config = LaunchConfig.current()
        let store = AppStore(root: config.dataDir, keyStore: config.keyStore,
                             cloudContainer: SyncController.containerFromBundle(), remembersTabs: true)
        store.sessions?.startNetworkMonitor()
        store.sessions?.startMemoryWarnings()
        return store
    }

    static func recoveryIsAvailable(for error: Error) -> Bool {
        (error as? HaloError)?.kind == .corruptHeader
    }

    // MARK: Vaults

    func vault(_ id: String?) -> VaultStore? {
        guard let id else { return nil }
        return vaults.first { $0.id == id }
    }

    /// The vault menus, Settings and new items act on: the first unlocked one.
    var focusedVault: VaultStore? {
        vaults.first { $0.phase == .unlocked }
    }

    /// The focused vault's library; non-nil exactly while the app is unlocked.
    var library: LibraryStore? {
        phase == .unlocked ? focusedVault?.library : nil
    }

    /// The iCloud vault's sync, if there is an iCloud vault.
    var sync: SyncController? {
        vaults.first { $0.isICloud }?.sync
    }

    var status: CoreStatus {
        focusedVault?.status ?? CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    }

    /// A vault failed to open because of its header, so a backup can recover it.
    var canRecoverFromBackup: Bool {
        vaults.contains { $0.recoverable }
    }

    // MARK: Lifecycle

    func start() async {
        guard !started, registry != nil else { return }
        started = true
        if let sync { Task { await sync.start() } }
        derivePhase()
        if phase == .locked { await unlockWithBiometrics() }
    }

    /// Welcome: creates the first vault and shows its Recovery Key. An iCloud vault (Join
    /// found none in iCloud) is made on the join's entry and then turns sync on.
    func createVault(passphrase: String, kind: VaultKind = .local, name: String = "Halo") async {
        guard !busy else { return }
        busy = true
        creating = true
        defer {
            busy = false
            creating = false
        }
        do {
            let (vault, code, saved) = try await addVault(kind: kind, name: name, passphrase: passphrase)
            phase = .recoveryKey(code: code)
            if !saved { message = Self.biometricsUnavailable }
            if let sync = vault.sync { Task { await sync.turnOn() } }
        } catch {
            message = presentableMessage(error)
        }
    }

    /// Registers a vault and creates it. Returns its Recovery Key; a vault that fails to
    /// create is unregistered again. An iCloud vault reuses an entry still being joined.
    func addVault(kind: VaultKind, name: String, passphrase: String) async throws
        -> (vault: VaultStore, code: String, keySaved: Bool) {
        guard let registry else { throw Self.noRegistry }
        let vault: VaultStore
        if kind == .icloud, let joining = vaults.first(where: { $0.isICloud && $0.phase == .noVault }) {
            vault = joining
        } else {
            let entry = try kind == .icloud ? registry.addIcloud() : registry.createLocal(name: name)
            vault = makeVault(entry, registry: registry)
            vaults.append(vault)
        }
        do {
            let (code, saved) = try await vault.create(passphrase: passphrase)
            return (vault, code, saved)
        } catch {
            if vault.phase == .noVault { forget(vault, deleteData: true) }
            throw error
        }
    }

    func confirmRecoveryKeySaved() {
        guard case .recoveryKey = phase else { return }
        derivePhase(leavingRecoveryKey: true)
    }

    /// Join iCloud Vault…: registers the iCloud vault (or reuses one still being joined)
    /// for `JoinVaultView`. Nil, with `message`, when it can't be registered.
    func beginICloudJoin() -> VaultStore? {
        if let joining = vaults.first(where: { $0.isICloud && $0.phase == .noVault }) { return joining }
        guard let registry else { return nil }
        do {
            let vault = makeVault(try registry.addIcloud(), registry: registry)
            vaults.append(vault)
            return vault
        } catch {
            message = presentableMessage(error)
            return nil
        }
    }

    /// Leaving Join: sync goes off and the entry goes, unless iCloud's vault arrived meanwhile.
    func abandonICloudJoin() async {
        guard let vault = vaults.first(where: { $0.isICloud && $0.phase == .noVault }) else { return }
        await vault.sync?.abandonJoin()
        guard vault.phase == .noVault else { return }
        forget(vault, deleteData: true)
    }

    // MARK: Unlocking and locking

    func unlockWithBiometrics() async {
        guard !busy, let vault = vaults.first(where: { $0.phase == .locked }) else { return }
        busy = true
        authenticating = true
        defer {
            busy = false
            authenticating = false
        }
        do {
            guard let key = try await keyStore.load(reason: "Unlock your Halo vault") else { return }
            // Until Task 2 there is one Keychain item; it belongs to the first locked vault.
            let result = await vault.unlock(withKey: key)
            derivePhase()
            switch result {
            case .unlocked: break
            case .wrongKey:
                keyStore.delete()
                message = "Use your passphrase to unlock this vault."
            case .failed(let text): message = text
            }
        } catch {
            message = presentableMessage(error)
        }
    }

    /// Unlocks vault `id`, else the first locked vault.
    func unlockWithPassphrase(_ passphrase: String, vault id: String? = nil) async -> Bool {
        await unlock(id) { core in try core.unlockWithPassphrase(passphrase: passphrase) }
    }

    func unlockWithRecovery(_ code: String, vault id: String? = nil) async -> Bool {
        await unlock(id) { core in try core.unlockWithRecovery(code: code) }
    }

    /// Lock and auto-lock lock every vault.
    func lock() {
        for vault in vaults { vault.lock() }
        derivePhase()
    }

    func scenePhaseChanged(_ scenePhase: ScenePhase) {
        switch scenePhase {
        case .active:
            // Prompt only right after an auto-lock: the Face ID sheet itself makes the
            // scene inactive, so prompting on every return would loop after a cancel.
            // Always consume the pending leave, but never auto-lock on the Recovery Key screen.
            if wasInBackground {
                wasInBackground = false
                sessions?.willEnterForeground()
            }
            // macOS apps rarely reach `.background`, so fetch on every return.
            sync?.foregrounded()
            let shouldLock = autoLock.shouldLockOnReturn()
            if shouldLock, !isShowingRecoveryKey {
                lock()
                Task { await unlockWithBiometrics() }
            }
        case .background:
            autoLock.didLeave()
            wasInBackground = true
            sessions?.didEnterBackground()
        case .inactive:
            // iOS: only a real backgrounding counts as leaving; the Face ID sheet and the
            // app switcher make the scene `.inactive`, which would loop with a 0-second
            // timeout. macOS apps rarely reach `.background`, so switching away (inactive)
            // counts, except while our own Touch ID prompt is up.
            #if os(macOS)
            if !authenticating { autoLock.didLeave() }
            #endif
            break
        @unknown default:
            break
        }
    }

    // MARK: Settings (the focused vault unless one is named)

    func changePassphrase(old: String, new: String, vault id: String? = nil) async throws {
        try await unlockedVault(id).changePassphrase(old: old, new: new)
    }

    /// For a forgotten passphrase: the Recovery Key stands in for the old one.
    func resetPassphrase(recoveryCode: String, new: String, vault id: String? = nil) async throws {
        try await unlockedVault(id).resetPassphrase(recoveryCode: recoveryCode, new: new)
    }

    /// Regenerates the Recovery Key with the gate up for the whole call, so auto-lock
    /// cannot fire in the window where the old key is dead and the new one isn't shown.
    /// Throws `.locked` when not unlocked. A failure lowers the gate. On success the gate
    /// stays up and the code is returned, unless the gate was dropped meanwhile (a lock,
    /// even one followed by a fast unlock): then nil, flag down.
    func regenerateRecoveryKeyBehindGate(passphrase: String, vault id: String? = nil) async throws -> String? {
        let vault = try unlockedVault(id)
        raiseRecoveryKeyGate()
        let code: String
        do {
            code = try await vault.regenerateRecoveryKey(passphrase: passphrase)
        } catch {
            recoveryKeyGateShown = false
            throw error
        }
        guard phase == .unlocked, vault.phase == .unlocked, recoveryKeyGateShown else {
            recoveryKeyGateShown = false
            return nil
        }
        return code
    }

    func exportQuarantine(vault id: String? = nil) throws -> URL {
        try unlockedVault(id).exportQuarantine()
    }

    /// A plain-text report with no addresses or secrets.
    func diagnosticsReport() throws -> URL {
        let info = Bundle.main.infoDictionary
        let version = "\(info?["CFBundleShortVersionString"] as? String ?? "?") (\(info?["CFBundleVersion"] as? String ?? "?"))"
        let report = """
        Halo diagnostics
        App version: \(version)
        OS: \(ProcessInfo.processInfo.operatingSystemVersionString)
        Vault: \(phase == .unlocked ? "unlocked" : "locked")
        Vaults: \(vaults.count)
        Unreadable items: \(status.quarantined)
        Items needing a newer version: \(status.unreadable + status.newerSchema)
        """
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-diagnostics.txt")
        try report.write(to: url, atomically: true, encoding: .utf8)
        return url
    }

    // MARK: Backups

    /// Writes a copy of a vault (still encrypted) to a temporary file for saving.
    func exportBackup(vault id: String? = nil) async throws -> URL {
        guard let vault = vault(id) ?? focusedVault ?? vaults.first(where: { $0.core != nil }) else {
            throw VaultStore.noCore
        }
        return try await vault.exportBackup()
    }

    /// Restores a backup or snapshot. Into a named vault, or by default the vault the
    /// failed screen can recover, else the focused vault: the vault is replaced (kept as a
    /// snapshot first) and locked. On Welcome the backup is added as a new vault.
    func restoreBackup(from url: URL, into id: String? = nil) async throws {
        guard !busy else { throw VaultStore.noCore }
        busy = true
        defer { busy = false }
        let restored: VaultStore = try await withLocalCopy(of: url) { path in
            if let target = self.vault(id) ?? self.defaultRestoreTarget {
                if target.core == nil { return try await self.recover(target, from: path) }
                try await target.replace(withBackupAt: path)
                return target
            }
            switch try await self.addBackup(at: path) {
            case .added(let vault): return vault
            case .clash: return try await self.addBackup(at: path, keepBoth: true).vault
            }
        }
        derivePhase()
        let notice = "Backup restored. Unlock it with the passphrase it was made with."
        if phase == .locked {
            message = notice
        } else if restored.phase == .locked {
            restored.message = notice
        }
    }

    /// Adds a backup as a new Local vault, left locked. With `keepBoth` it gets a fresh id
    /// even though a registered vault shares its vault id; without, that case is a clash.
    func addBackup(at path: String, keepBoth: Bool = false) async throws -> BackupAddition {
        guard let registry else { throw Self.noRegistry }
        let added: BackupAdd
        if keepBoth {
            added = .added(entry: try await Task.detached { try registry.addFromBackupKeepBoth(path: path) }.value)
        } else {
            added = try await Task.detached { try registry.addFromBackup(path: path) }.value
        }
        switch added {
        case .added(let entry):
            let vault = makeVault(entry, registry: registry)
            vaults.append(vault)
            derivePhase()
            return .added(vault)
        case .alreadyRegistered(let existingId):
            guard let existing = vault(existingId) else { throw VaultStore.noCore }
            return .clash(existing)
        }
    }

    /// Daily snapshots of a vault, newest first.
    func snapshots(vault id: String? = nil) -> [SnapshotInfo] {
        (vault(id) ?? focusedVault)?.snapshots() ?? []
    }

    /// Raises the Recovery Key gate flag, but only while unlocked: a lock that landed
    /// while a regenerate was running has already cleared it and must stay cleared.
    @discardableResult
    func raiseRecoveryKeyGate() -> Bool {
        guard phase == .unlocked else { return false }
        recoveryKeyGateShown = true
        return true
    }

    /// New Computer / New Folder are allowed only with a library, no sheet up (menu
    /// commands and iPad keyboard shortcuts stay live under one) and no Recovery Key gate.
    var canCreateItems: Bool {
        guard let library else { return false }
        return library.sheet == nil && !recoveryKeyGateShown
    }

    // MARK: Private

    static let biometricsUnavailable =
        "Face ID / Touch ID unlock isn't available on this device; use your passphrase."

    private static let noRegistry = HaloError.Failed(
        kind: .unexpected, message: "Halo couldn't open its list of vaults.", retryable: false)

    private var isShowingRecoveryKey: Bool {
        if case .recoveryKey = phase { return true }
        return recoveryKeyGateShown && phase == .unlocked
    }

    private func makeVault(_ entry: VaultEntry, registry: VaultRegistry) -> VaultStore {
        let vault = VaultStore(
            entry: entry, registry: registry, keyStore: keyStore,
            dataDir: root.appending(path: "vaults/\(entry.id)", directoryHint: .isDirectory),
            cloudContainer: cloudContainer)
        vault.onPhaseChange = { [weak self] in self?.derivePhase() }
        vault.onLibrary = { [weak self] library in self?.sessions?.restoreIfNeeded(library: library) }
        return vault
    }

    /// Unregisters a vault (with `deleteData`, its folder goes too).
    private func forget(_ vault: VaultStore, deleteData: Bool) {
        do {
            try registry?.remove(id: vault.id, deleteData: deleteData)
        } catch {
            message = presentableMessage(error)
            return
        }
        vaults.removeAll { $0.id == vault.id }
        derivePhase()
    }

    private func unlockedVault(_ id: String?) throws -> VaultStore {
        guard phase == .unlocked, let vault = vault(id) ?? focusedVault, vault.phase == .unlocked else {
            throw HaloError.Failed(kind: .locked, message: "The vault is locked.", retryable: false)
        }
        return vault
    }

    private func unlock(_ id: String?, _ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async -> Bool {
        guard !busy, let vault = vault(id) ?? vaults.first(where: { $0.phase == .locked }),
              vault.phase == .locked else { return false }
        busy = true
        defer { busy = false }
        do {
            let saved = try await vault.unlock(call)
            derivePhase()
            if !saved { message = Self.biometricsUnavailable }
            return true
        } catch {
            message = presentableMessage(error)
            return false
        }
    }

    /// The vault a restore replaces when none is named: on the failed screen the one that
    /// can be recovered; nil on Welcome (the backup is added); else the focused vault.
    private var defaultRestoreTarget: VaultStore? {
        switch phase {
        case .failed: vaults.first { $0.recoverable }
        case .welcome, .loading, .recoveryKey: nil
        case .locked, .unlocked: focusedVault ?? vaults.first { $0.core != nil && $0.phase != .noVault }
        }
    }

    /// A vault whose header is damaged: Rust rewrites its database from the backup, then
    /// the vault is opened again.
    private func recover(_ vault: VaultStore, from path: String) async throws -> VaultStore {
        guard let registry, let dir = vault.dataDir else { throw Self.noRegistry }
        let dataPath = dir.path(percentEncoded: false)
        try await Task.detached { try recoverBackup(dataDir: dataPath, path: path) }.value
        let reopened = makeVault(vault.entry, registry: registry)
        if let index = vaults.firstIndex(where: { $0.id == vault.id }) { vaults[index] = reopened }
        reopened.keyStore.delete()
        await reopened.sync?.finishRestore()
        return reopened
    }

    /// Runs `body` on a temporary copy of `url`: a file from the open panel is readable
    /// only inside its security scope, and Rust reads the copy.
    private func withLocalCopy<T>(of url: URL, _ body: (String) async throws -> T) async throws -> T {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let copy = FileManager.default.temporaryDirectory.appending(path: "halo-restore-\(UUID().uuidString).sqlite")
        try FileManager.default.copyItem(at: url, to: copy)
        defer { try? FileManager.default.removeItem(at: copy) }
        return try await body(copy.path(percentEncoded: false))
    }

    /// The app's phase from its vaults' (spec §4.1).
    private func derivePhase(leavingRecoveryKey: Bool = false) {
        guard started, registry != nil, !creating else { return }
        if case .recoveryKey = phase, !leavingRecoveryKey { return }
        let wasWelcome = phase == .welcome
        let setUp = vaults.filter { $0.phase != .noVault }
        let next: AppPhase
        if setUp.isEmpty {
            next = .welcome
        } else if setUp.contains(where: { $0.phase == .unlocked }) {
            next = .unlocked
        } else if let failure = Self.allFailed(setUp) {
            next = .failed(failure)
        } else {
            next = .locked
        }
        phase = next
        // Joining from iCloud: the vault arrived and needs its passphrase.
        if wasWelcome, next == .locked, setUp.contains(where: { $0.isICloud }) {
            message = "Enter your vault's passphrase or Recovery Key to finish joining."
        }
    }

    /// The first failure, when every vault failed.
    private static func allFailed(_ vaults: [VaultStore]) -> String? {
        var first: String?
        for vault in vaults {
            guard case .failed(let text) = vault.phase else { return nil }
            first = first ?? text
        }
        return first
    }
}

private extension BackupAddition {
    /// The added vault (a keep-both add never clashes).
    var vault: VaultStore {
        switch self {
        case .added(let vault), .clash(let vault): vault
        }
    }
}
```

  `restoreBackup`'s closure calls `self.` methods inside a non-escaping closure; if Swift 6 complains that the closure isn't `@MainActor`, mark `withLocalCopy`'s `body` parameter `@MainActor (String) async throws -> T`.

- [ ] **Step 5: `LibraryStore` knows its vault.** In `app/Halo/Library/LibraryStore.swift`:

```diff
 final class LibraryStore {
     @ObservationIgnored let core: HaloCore
+    /// The vault this library shows (its `VaultEntry.id`).
+    @ObservationIgnored let vaultId: String
     private(set) var revision = 0
@@
-    init(core: HaloCore) {
+    init(core: HaloCore, vaultId: String = "") {
         self.core = core
+        self.vaultId = vaultId
         refreshCredentials()
     }
```

- [ ] **Step 6: `SessionStore` opens sessions through the library.** In `app/Halo/Sessions/SessionStore.swift`:

```diff
-/// The open tabs. Lives as long as the core, so sessions keep running while the
-/// vault is locked; the lock screen covers them.
+/// The open tabs, across vaults. Lives as long as the app, so sessions keep running
+/// while vaults are locked; the lock screen covers them. Sessions open through the
+/// library (`library.core`) of the tab's vault.
@@
-    @ObservationIgnored private let core: HaloCore
     @ObservationIgnored private let tabsURL: URL?
@@
+    /// Every vault's open core, for network changes (AppStore sets it).
+    @ObservationIgnored var cores: () -> [HaloCore] = { [] }
+
     /// `dataDir` nil keeps tabs in memory only (tests).
-    init(core: HaloCore, dataDir: URL?, defaults: UserDefaults = .standard) {
-        self.core = core
+    init(dataDir: URL?, defaults: UserDefaults = .standard) {
         tabsURL = dataDir?.appending(path: TabsFile.fileName)
         self.defaults = defaults
     }
@@
                 let view = Self.graphicalOpen(settings: settings, space: graphics.openSpace) { KeyboardLayout.hardware }
                 lastGraphicalOpen = view
-                tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId, view: view)))
+                tab.attach(.graphical(try library.core.openGraphical(endpointId: tab.endpointId, view: view)))
             } else if let terminal = tab.terminal {
                 terminal.update(appearance: TerminalAppearance(model: model))
-                tab.attach(.ssh(try core.openSsh(endpointId: tab.endpointId,
-                                                 cols: UInt16(clamping: terminal.cols),
-                                                 rows: UInt16(clamping: terminal.rows))))
+                tab.attach(.ssh(try library.core.openSsh(endpointId: tab.endpointId,
+                                                         cols: UInt16(clamping: terminal.cols),
+                                                         rows: UInt16(clamping: terminal.rows))))
             }
@@
-            } else if let node = try? core.node(id: entry.hostId),
+            } else if let node = try? library.core.node(id: entry.hostId),
                       let endpoint = node.endpoints.first(where: { $0.id == entry.endpointId }) {
@@
     func networkChanged(_ available: Bool) {
         guard available != networkAvailable else { return }
         networkAvailable = available
-        core.networkChanged(available: available)
+        for core in cores() { core.networkChanged(available: available) }
     }
@@
         if tabs.contains(where: { $0.phase.isLive }) {
-            core.networkChanged(available: true)
+            for core in cores() { core.networkChanged(available: true) }
         }
```

- [ ] **Step 7: Rename `CoreStore` everywhere.** From the repository root:

```bash
grep -rl CoreStore app/Halo app/HaloTests | xargs sed -i '' 's/CoreStore/AppStore/g'
sed -i '' -E 's/AppStore\(core: try HaloCore\.open\(dataDir: ([A-Za-z()]+)\), keyStore: /AppStore(root: URL(filePath: \1), keyStore: /' app/HaloTests/CoreStoreTests.swift
grep -rn 'HaloCore.open(dataDir' app/HaloTests app/Halo
```

  `HaloApp.swift` now reads `AppStore.makeDefault()`, `LibraryCommands(store: AppStore)`, `SessionCommands(store: AppStore)` and `AppDelegate.store: AppStore?`. The last `grep` must list only `SmokeTests.swift`, `SyncTests.swift` (its join test, still a bare core), `BackupTests.swift` and `SessionStoreTests.swift`, which the next steps rewrite.

- [ ] **Step 8: Welcome and creation through the registry.** Replace `app/Halo/Vault/WelcomeView.swift`:

```swift
import SwiftUI

struct WelcomeView: View {
    @Environment(AppStore.self) private var store
    @State private var creating: VaultKind?
    @State private var joining: VaultStore?
    @State private var restoreError: String?

    var body: some View {
        if let kind = creating {
            CreateVaultFlow(kind: kind, onCancel: {
                creating = nil
                // Join found nothing and the person changed their mind: drop the entry.
                if kind == .icloud { Task { await store.abandonICloudJoin() } }
            })
        } else if let vault = joining, let sync = vault.sync {
            JoinVaultView(
                sync: sync,
                onCancel: {
                    joining = nil
                    Task { await store.abandonICloudJoin() }
                },
                onCreate: {
                    joining = nil
                    creating = .icloud
                }
            )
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
                Button("Create vault") { creating = .local }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("createVault")
                RestoreBackupButton(error: $restoreError)
                if let restoreError { Text(restoreError).foregroundStyle(.red) }
                if let message = store.message { Text(message).foregroundStyle(.red) }
                VStack(spacing: 4) {
                    Button("Join vault from iCloud") { joining = store.beginICloudJoin() }
                        .disabled(!store.cloudAvailable)
                        .accessibilityIdentifier("joinVault")
                    if !store.cloudAvailable {
                        Text("iCloud sync isn't available in this build")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .padding(32)
            .frame(maxWidth: 520)
        }
    }
}
```

  In `app/Halo/Vault/CreateVaultFlow.swift`:

```diff
 struct CreateVaultFlow: View {
     @Environment(AppStore.self) private var store
+    /// `.icloud` when Join found no vault in iCloud: the new vault is the iCloud one.
+    var kind: VaultKind = .local
     var onCancel: () -> Void
@@
                 Button {
-                    Task { await store.createVault(passphrase: passphrase) }
+                    Task { await store.createVault(passphrase: passphrase, kind: kind) }
                 } label: {
```

- [ ] **Step 9: Settings without an iCloud vault.** Append to `app/Halo/Sync/SyncSettingsSection.swift`:

```swift
/// Settings → iCloud when this device has no iCloud vault: only the status.
struct NoICloudVaultSection: View {
    @Environment(AppStore.self) private var store

    var body: some View {
        let summary = SyncSummary(status: nil, available: store.cloudAvailable, working: false, lastError: nil)
        Section("iCloud") {
            LabeledContent("Status") {
                Label(store.cloudAvailable ? "No iCloud vault on this device" : summary.title,
                      systemImage: summary.symbol)
            }
        }
    }
}
```

  In `app/Halo/Settings/SettingsView.swift`:

```diff
                 if let sync = store.sync {
                     SyncSettingsSection(sync: sync)
+                } else {
+                    NoICloudVaultSection()
                 }
```

- [ ] **Step 10: Test support and the rewritten tests.** Replace `TestVault` in `app/HaloTests/TestSupport.swift`:

```swift
/// Shared fixtures for tests that need real vaults in a fresh root folder.
@MainActor
enum TestVault {
    static func freshDir() -> String {
        FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
    }

    /// A started store with one created vault and its Recovery Key confirmed (unlocked).
    static func unlockedStore(passphrase: String = "pw", keyStore: VaultKeyStore = EphemeralKeyStore(),
                              kind: VaultKind = .local) async throws -> AppStore {
        let store = AppStore(root: URL(filePath: freshDir()), keyStore: keyStore)
        await store.start()
        await store.createVault(passphrase: passphrase, kind: kind)
        store.confirmRecoveryKeySaved()
        return store
    }
}
```

  In `app/HaloTests/SyncTests.swift`, both `let store = try await TestVault.unlockedStore()` lines (in `testWithoutAContainerSyncIsUnavailableAndNeverTurnsOn` and `testAbandoningAJoinLeavesAnArrivedVaultsSyncAlone`) become `let store = try await TestVault.unlockedStore(kind: .icloud)`: only the iCloud vault has sync.

  In `app/HaloTests/SessionStoreTests.swift`, replace `fixture(dataDir:)`:

```swift
    /// An unlocked vault and a session store remembering tabs in `dataDir`.
    private func fixture(dataDir: URL? = nil) async throws -> Fixture {
        let dir = dataDir ?? FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let store = AppStore(root: dir, keyStore: EphemeralKeyStore())
        await store.start()
        if store.phase == .welcome {
            await store.createVault(passphrase: "pw")
            store.confirmRecoveryKeySaved()
        } else {
            _ = await store.unlockWithPassphrase("pw")
        }
        let library = try XCTUnwrap(store.library)
        let core = library.core
        let sessions = SessionStore(dataDir: dir, defaults: defaults)
        sessions.cores = { [core] }
        return Fixture(core: core, store: store, library: library, sessions: sessions)
    }
```

  Replace `app/HaloTests/BackupTests.swift` from the top through `testRestoreWithoutAnInitializedCoreReopensTheStore` (keep the rest, with `CoreStore.recoveryIsAvailable` already renamed by Step 7):

```swift
import SQLite3
import XCTest
@testable import Halo

@MainActor
final class BackupTests: XCTestCase {
    private func unlocked(passphrase: String) async throws -> (HaloCore, AppStore) {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: passphrase)
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
        return (try XCTUnwrap(store.vaults.first?.core), store)
    }

    private func rootNames(_ core: HaloCore) throws -> [String] {
        try core.children(parent: nil).map(\.name)
    }

    func testExportThenRestoreBringsBackTheVaultLocked() async throws {
        let (core, store) = try await unlocked(passphrase: "pw")
        _ = try core.createFolder(parent: nil, name: "Kept", position: .end)
        let backup = try await store.exportBackup()
        _ = try core.createFolder(parent: nil, name: "After the backup", position: .end)

        try await store.restoreBackup(from: backup)
        XCTAssertEqual(store.phase, .locked)
        XCTAssertNotNil(store.message)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(try rootNames(core), ["Kept"])
        XCTAssertTrue(store.snapshots().contains { $0.preRestore }, "the replaced vault is kept as a snapshot")
    }

    func testRestoreOnTheWelcomeScreenAddsTheBackupsVault() async throws {
        let (core, store) = try await unlocked(passphrase: "first")
        _ = try core.createFolder(parent: nil, name: "Servers", position: .end)
        let backup = try await store.exportBackup()

        let fresh = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await fresh.start()
        XCTAssertEqual(fresh.phase, .welcome)
        try await fresh.restoreBackup(from: backup)
        XCTAssertEqual(fresh.phase, .locked)
        XCTAssertEqual(fresh.vaults.map { $0.entry.kind }, [.local])
        let ok = await fresh.unlockWithPassphrase("first")
        XCTAssertTrue(ok)
        XCTAssertEqual(try rootNames(try XCTUnwrap(fresh.vaults.first?.core)), ["Servers"])
    }

    func testAFileThatIsNotABackupChangesNothing() async throws {
        let (core, store) = try await unlocked(passphrase: "pw")
        _ = try core.createFolder(parent: nil, name: "Kept", position: .end)
        let junk = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).txt")
        try Data("not a vault".utf8).write(to: junk)

        do {
            try await store.restoreBackup(from: junk)
            XCTFail("expected an error")
        } catch {}
        XCTAssertEqual(store.phase, .unlocked)
        XCTAssertEqual(try rootNames(core), ["Kept"])
    }

    /// Spec §5: a vault whose database can't open fails alone and can be recovered.
    func testAVaultWithADamagedHeaderIsRecoveredFromABackup() async throws {
        let root = URL(filePath: TestVault.freshDir())
        let backup = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).sqlite")
        do {
            // An install from before multiple vaults, then its header damaged.
            let old = try HaloCore.open(dataDir: root.path(percentEncoded: false))
            _ = try old.createVault(passphrase: "pw")
            _ = try old.createFolder(parent: nil, name: "Recovered", position: .end)
            try old.exportBackup(path: backup.path(percentEncoded: false))
            old.lock()
        }
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open(root.appending(path: "halo.sqlite").path(percentEncoded: false), &db), SQLITE_OK)
        XCTAssertEqual(sqlite3_exec(db, "UPDATE meta SET value = X'636F7272757074' WHERE key = 'vault_header'",
                                    nil, nil, nil), SQLITE_OK)
        sqlite3_close(db)

        let store = AppStore(root: root, keyStore: EphemeralKeyStore())
        await store.start()
        guard case .failed = store.phase else { return XCTFail("expected failed, got \(store.phase)") }
        XCTAssertTrue(store.canRecoverFromBackup)
        try await store.restoreBackup(from: backup)
        XCTAssertEqual(store.phase, .locked)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.library?.children(of: nil).map(\.name), ["Recovered"])
    }
```

  If `import SQLite3` isn't available to the test target on one platform, link `libsqlite3.tbd` in `HaloTests`' `dependencies` in `app/project.yml` (`- sdk: libsqlite3.tbd`).

- [ ] **Step 11: Run the gate.** Expected: the four `VaultStoreTests` pass and every existing test passes. Then run the iPhone UI tests (Global Constraints): `VaultFlowTests`, `SyncFlowTests` and `LibraryFlowTests` must pass unchanged.

- [ ] **Step 12: Commit.**

```bash
git add -A app/Halo app/HaloTests app/project.yml
git commit -m "$(cat <<'EOF'
refactor(app): AppStore and VaultStore over the vault registry

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```

---
### Task 2: A Keychain item per vault, one prompt, and the old item renamed

**Files:**
- Modify: `app/Halo/Core/VaultKeyStore.swift` (rewrite), `app/Halo/Core/VaultStore.swift`, `app/Halo/Core/AppStore.swift`, `app/Halo/Sync/SyncController.swift`
- Create: `app/HaloTests/MultiVaultUnlockTests.swift`
- Modify tests: `app/HaloTests/CoreStoreTests.swift` (`FailingKeyStore`), `app/HaloTests/SyncTests.swift` (the bare `SyncController`)

**Interfaces:**
- Produces: `enum VaultKeyAccount { static let legacy; static func of(_:) }`; `protocol VaultKeyStore { save(key:account:); load(accounts:reason:) async throws -> [String: Data]; delete(account:) }`; `struct VaultKeyItem { store, account; save(key:); delete() }`; `VaultStore.key: VaultKeyItem` (replaces `keyStore`); `SyncController(core:containerID:key:)`; `EphemeralKeyStore.items`, `.loads`, `.stored`.
- Consumes: Task 1's `AppStore` / `VaultStore`.

- [ ] **Step 1: Write the failing tests.** Create `app/HaloTests/MultiVaultUnlockTests.swift`:

```swift
import XCTest
@testable import Halo

@MainActor
final class MultiVaultUnlockTests: XCTestCase {
    /// Two vaults, both locked, with their keys in `keys`.
    private func twoLockedVaults(_ keys: EphemeralKeyStore) async throws -> (AppStore, VaultStore, VaultStore) {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: keys)
        await store.start()
        await store.createVault(passphrase: "first")
        store.confirmRecoveryKeySaved()
        let (work, _, saved) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        XCTAssertTrue(saved)
        let halo = try XCTUnwrap(store.vaults.first)
        store.lock()
        XCTAssertEqual(store.phase, .locked)
        return (store, halo, work)
    }

    func testEachVaultHasItsOwnItem() async throws {
        let keys = EphemeralKeyStore()
        let (_, halo, work) = try await twoLockedVaults(keys)
        XCTAssertEqual(Set(keys.items.keys), [VaultKeyAccount.of(halo.id), VaultKeyAccount.of(work.id)])
        XCTAssertEqual(VaultKeyAccount.of("abc"), "vault-key.abc")
    }

    /// Spec §4.2: one biometric prompt unlocks every vault whose key is in the Keychain.
    func testOnePromptUnlocksEveryVault() async throws {
        let keys = EphemeralKeyStore()
        let (store, halo, work) = try await twoLockedVaults(keys)
        let before = keys.loads
        await store.unlockWithBiometrics()
        XCTAssertEqual(keys.loads - before, 1, "one prompt")
        XCTAssertEqual(halo.phase, .unlocked)
        XCTAssertEqual(work.phase, .unlocked)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testAMissingItemLeavesOnlyThatVaultLocked() async throws {
        let keys = EphemeralKeyStore()
        let (store, halo, work) = try await twoLockedVaults(keys)
        keys.delete(account: VaultKeyAccount.of(work.id))
        await store.unlockWithBiometrics()
        XCTAssertEqual(halo.phase, .unlocked)
        XCTAssertEqual(work.phase, .locked)
        XCTAssertEqual(store.phase, .unlocked)
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        XCTAssertNotNil(keys.items[VaultKeyAccount.of(work.id)], "the key is saved after a passphrase unlock")
    }

    /// Spec §6 step 4: `vault-key` becomes `vault-key.<id>` on the first unlock.
    func testTheOldItemMovesToTheVaultsOwnAccount() async throws {
        let keys = EphemeralKeyStore()
        let root = URL(filePath: TestVault.freshDir())
        let first = AppStore(root: root, keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        first.confirmRecoveryKeySaved()
        let id = try XCTUnwrap(first.vaults.first?.id)
        first.lock()
        let key = try XCTUnwrap(keys.items[VaultKeyAccount.of(id)])
        keys.items = [VaultKeyAccount.legacy: key]

        let second = AppStore(root: root, keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .unlocked)
        XCTAssertEqual(Set(keys.items.keys), [VaultKeyAccount.of(id)])
    }

    func testAStaleOldItemIsDeleted() async throws {
        let keys = EphemeralKeyStore()
        let root = URL(filePath: TestVault.freshDir())
        let first = AppStore(root: root, keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        first.confirmRecoveryKeySaved()
        first.lock()
        keys.items = [VaultKeyAccount.legacy: Data(repeating: 7, count: 32)]

        let second = AppStore(root: root, keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .locked)
        XCTAssertTrue(keys.items.isEmpty)
        XCTAssertNotNil(second.message)
    }
}
```

- [ ] **Step 2: Run them to see them fail.** Expected: compile errors (`VaultKeyAccount`, `items`, `loads`).

- [ ] **Step 3: Items by account.** Replace `app/Halo/Core/VaultKeyStore.swift`:

```swift
import Foundation
import LocalAuthentication
import Security

/// Keychain account names: one item per vault (spec §4.2), and the one item Halo kept
/// before multiple vaults, moved on the first unlock (§6 step 4).
enum VaultKeyAccount {
    static let legacy = "vault-key"
    static func of(_ vaultId: String) -> String { "vault-key.\(vaultId)" }
}

/// Where vault keys live between unlocks.
protocol VaultKeyStore: Sendable {
    func save(key: Data, account: String) throws
    /// Reads every listed item that exists, behind one authentication. Missing items are
    /// left out; a cancelled prompt gives an empty result.
    func load(accounts: [String], reason: String) async throws -> [String: Data]
    func delete(account: String)
}

/// One vault's Keychain item.
struct VaultKeyItem: Sendable {
    let store: VaultKeyStore
    let account: String

    init(store: VaultKeyStore, vaultId: String) {
        self.store = store
        account = VaultKeyAccount.of(vaultId)
    }

    func save(key: Data) throws { try store.save(key: key, account: account) }
    func delete() { store.delete(account: account) }
}

struct KeychainError: LocalizedError, CustomStringConvertible {
    let status: OSStatus
    var description: String { "Keychain error \(status)" }
    var errorDescription: String? { description }
}

/// The real store: device-only Keychain items behind Face ID / Touch ID / passcode.
struct KeychainVault: VaultKeyStore {
    static let service = "com.spencermcguire.halord.vault"

    private static func query(_ account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    func save(key: Data, account: String) throws {
        delete(account: account)
        var cfError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, .userPresence, &cfError
        ) else {
            throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
        }
        var query = Self.query(account)
        query[kSecValueData as String] = key
        query[kSecAttrAccessControl as String] = access
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw KeychainError(status: status) }
    }

    /// One prompt for every vault: the policy is evaluated once on a context that every
    /// item read then reuses (`kSecUseAuthenticationContext`). Only items that exist are
    /// read, so a device with none never prompts.
    func load(accounts: [String], reason: String) async throws -> [String: Data] {
        try await Task.detached {
            let present = accounts.filter(Self.exists)
            guard !present.isEmpty else { return [:] }
            let context = LAContext()
            context.localizedReason = reason
            do {
                try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)
            } catch let error as LAError {
                switch error.code {
                case .userCancel, .appCancel, .systemCancel, .userFallback, .authenticationFailed: return [:]
                default: throw error
                }
            }
            var keys: [String: Data] = [:]
            for account in present {
                var query = Self.query(account)
                query[kSecReturnData as String] = true
                query[kSecMatchLimit as String] = kSecMatchLimitOne
                query[kSecUseAuthenticationContext as String] = context
                var result: CFTypeRef?
                let status = SecItemCopyMatching(query as CFDictionary, &result)
                switch status {
                case errSecSuccess: keys[account] = result as? Data
                case errSecItemNotFound, errSecUserCanceled, errSecAuthFailed: continue
                default: throw KeychainError(status: status)
                }
            }
            return keys
        }.value
    }

    func delete(account: String) {
        SecItemDelete(Self.query(account) as CFDictionary)
    }

    /// Whether an item exists. Asks for attributes only, which needs no authentication.
    private static func exists(_ account: String) -> Bool {
        var query = query(account)
        query[kSecReturnAttributes as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        return SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess
    }
}

/// In-memory store for unit tests. `loads` counts prompts.
final class EphemeralKeyStore: VaultKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var _items: [String: Data] = [:]
    private var _loads = 0

    var items: [String: Data] {
        get { lock.withLock { _items } }
        set { lock.withLock { _items = newValue } }
    }

    /// How many times `load` ran: each would be one Face ID / Touch ID prompt.
    var loads: Int { lock.withLock { _loads } }

    /// Single-vault tests: the only item. Setting replaces every item's key; nil deletes all.
    var stored: Data? {
        get { lock.withLock { _items.count == 1 ? _items.first?.value : nil } }
        set {
            lock.withLock {
                guard let newValue else { return _items.removeAll() }
                for account in Array(_items.keys) { _items[account] = newValue }
            }
        }
    }

    func save(key: Data, account: String) throws { lock.withLock { _items[account] = key } }

    func load(accounts: [String], reason: String) async throws -> [String: Data] {
        lock.withLock {
            _loads += 1
            return _items.filter { accounts.contains($0.key) }
        }
    }

    func delete(account: String) { lock.withLock { _ = _items.removeValue(forKey: account) } }
}

/// Never stores anything: unlocking always goes through the passphrase (UI tests).
struct NullKeyStore: VaultKeyStore {
    func save(key: Data, account: String) throws {}
    func load(accounts: [String], reason: String) async throws -> [String: Data] { [:] }
    func delete(account: String) {}
}
```

  If `LAContext.evaluatePolicy`'s async form trips strict concurrency (the context isn't `Sendable`), use the completion-handler form inside `withCheckedThrowingContinuation`; the context stays inside the detached task either way.

- [ ] **Step 4: `VaultStore` and `SyncController` use the vault's item.** In `app/Halo/Core/VaultStore.swift`:

```diff
-    @ObservationIgnored let keyStore: VaultKeyStore
+    /// This vault's Keychain item, `vault-key.<id>`.
+    @ObservationIgnored let key: VaultKeyItem
@@
         id = entry.id
         self.entry = entry
-        self.keyStore = keyStore
+        key = VaultKeyItem(store: keyStore, vaultId: entry.id)
         self.dataDir = dataDir
@@
         if entry.kind == .icloud {
-            sync = SyncController(core: core, containerID: cloudContainer, keyStore: keyStore)
+            sync = SyncController(core: core, containerID: cloudContainer, key: key)
         }
@@
         let info = try await Task.detached { try core.createVault(passphrase: passphrase) }.value
-        let saved = (try? keyStore.save(key: info.key.bytes)) != nil
+        let saved = (try? key.save(key: info.key.bytes)) != nil
@@
         let handoff = try await Task.detached { try call(core) }.value
-        let saved = (try? keyStore.save(key: handoff.bytes)) != nil
+        let saved = (try? key.save(key: handoff.bytes)) != nil
@@
             let incomplete = (error as? HaloError)?.kind == .restoreIncomplete
-            if incomplete { keyStore.delete() }
+            if incomplete { key.delete() }
             await sync?.finishRestore(resume: !incomplete)
             throw error
         }
-        keyStore.delete()
+        key.delete()
         refreshPhase()
```

  In `app/Halo/Sync/SyncController.swift`:

```diff
-    @ObservationIgnored private let keyStore: VaultKeyStore
+    @ObservationIgnored private let key: VaultKeyItem
@@
-    init(core: HaloCore, containerID: String?, keyStore: VaultKeyStore) {
+    init(core: HaloCore, containerID: String?, key: VaultKeyItem) {
         self.core = core
         engine = core.sync()
-        self.keyStore = keyStore
+        self.key = key
@@
         await run {
             try self.engine.useRemoteVault()
-            self.keyStore.delete()
+            self.key.delete()
         }
@@
         do {
-            try keyStore.save(key: handoff.bytes)
+            try key.save(key: handoff.bytes)
         } catch {
-            keyStore.delete()
+            key.delete()
             lastError = "Face ID / Touch ID unlock isn't available for this vault yet; use its passphrase."
         }
```

- [ ] **Step 5: One prompt in `AppStore`.** Replace `unlockWithBiometrics()`:

```swift
    /// One Face ID / Touch ID prompt ("Unlock Halo") reads every locked vault's key; each
    /// vault whose key is there unlocks. The item from before multiple vaults is read too
    /// and moves to the vault it opens (spec §6 step 4).
    func unlockWithBiometrics() async {
        let locked = vaults.filter { $0.phase == .locked }
        guard !busy, !locked.isEmpty else { return }
        busy = true
        authenticating = true
        defer {
            busy = false
            authenticating = false
        }
        let keys: [String: Data]
        do {
            keys = try await keyStore.load(accounts: locked.map(\.key.account) + [VaultKeyAccount.legacy],
                                           reason: "Unlock Halo")
        } catch {
            message = presentableMessage(error)
            return
        }
        var legacy = keys[VaultKeyAccount.legacy]
        var notices: [(VaultStore, String)] = []
        for vault in locked {
            let own = keys[vault.key.account]
            guard let key = own ?? legacy else { continue }
            switch await vault.unlock(withKey: key) {
            case .unlocked:
                if own == nil {
                    try? vault.key.save(key: key)
                    keyStore.delete(account: VaultKeyAccount.legacy)
                    legacy = nil
                }
            case .wrongKey:
                if own == nil {
                    keyStore.delete(account: VaultKeyAccount.legacy)
                    legacy = nil
                } else {
                    vault.key.delete()
                }
                notices.append((vault, "Use your passphrase to unlock this vault."))
            case .failed(let text):
                notices.append((vault, text))
            }
        }
        derivePhase()
        if phase == .locked {
            message = notices.first?.1
        } else {
            for (vault, text) in notices { vault.message = text }
        }
    }
```

  `locked.map(\.key.account)`: if the key path to a main-actor property is refused, write `locked.map { $0.key.account }`.

  In the private `unlock(_:_:)`, after `let saved = try await vault.unlock(call)`, add:

```swift
            // An upgraded install's old item is no longer needed once its vault has its own.
            keyStore.delete(account: VaultKeyAccount.legacy)
```

  and make a failure land where it's seen:

```diff
         } catch {
-            message = presentableMessage(error)
+            if phase == .locked { message = presentableMessage(error) } else { vault.message = presentableMessage(error) }
             return false
         }
```

  In `forget(_:deleteData:)`, after `vaults.removeAll { $0.id == vault.id }`, add `if deleteData { vault.key.delete() }`. In `recover(_:from:)`, `reopened.keyStore.delete()` becomes `reopened.key.delete()`.

- [ ] **Step 6: Tests on the new protocol.** In `app/HaloTests/CoreStoreTests.swift`, replace `FailingKeyStore`:

```swift
/// Every save fails, as on a Mac build without a keychain access group.
private struct FailingKeyStore: VaultKeyStore {
    func save(key: Data, account: String) throws { throw KeychainError(status: -34018) }
    func load(accounts: [String], reason: String) async throws -> [String: Data] { [:] }
    func delete(account: String) {}
}
```

  In `app/HaloTests/SyncTests.swift`:

```diff
-        let sync = SyncController(core: core, containerID: nil, keyStore: EphemeralKeyStore())
+        let sync = SyncController(core: core, containerID: nil,
+                                  key: VaultKeyItem(store: EphemeralKeyStore(), vaultId: "test"))
```

  `CoreStoreTests`' `keys.stored` reads and writes keep working through `EphemeralKeyStore.stored`.

- [ ] **Step 7: Run the gate.** Expected: `MultiVaultUnlockTests` (5) pass, everything else still passes.

- [ ] **Step 8: Commit.**

```bash
git add -A app/Halo app/HaloTests
git commit -m "$(cat <<'EOF'
feat(app): a Keychain item per vault and one prompt to unlock them all

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```

---

### Task 3: Tabs carry their vault

**Files:**
- Modify: `app/Halo/Sessions/TabsFile.swift`, `SessionTab.swift`, `SessionStore.swift`, `SessionTabBar.swift`, `CompactSessionsView.swift`, `SessionContentView.swift`, `app/Halo/Sidebar/NodeRows.swift`, `app/Halo/Core/AppStore.swift`
- Modify tests: `app/HaloTests/SessionModelTests.swift`, `app/HaloTests/VaultStoreTests.swift`

**Interfaces:**
- Produces: `TabsFile.Entry.vaultId: String?`, `TabsFile.addVaultIds(at:vaultId:) -> Bool`; `SessionTab.vaultId`, `.vaultName`; `SessionStore.libraryFor`, `.vaultName`, `.showsVaultNames`, `removeVault(_:)`, `isConnected(host:endpoint:vault:)`, `liveTab(host:vault:defaultEndpoint:)`; `EditRequest.vault`; `View.tabLibrary(_:)`.
- Consumes: Task 1's `LibraryStore.vaultId`, `AppStore`.

- [ ] **Step 1: Write the failing tests.** Append to `SessionModelTests` in `app/HaloTests/SessionModelTests.swift`:

```swift
    /// Spec §6 step 1: a file from before multiple vaults gains the vault id.
    func testATabsFileFromBeforeVaultsGainsTheVaultId() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).json")
        try Data(#"{"tabs":[{"hostId":"h1","endpointId":"e1"}],"selected":0}"#.utf8).write(to: url)
        XCTAssertEqual(TabsFile.load(from: url)?.tabs.first?.vaultId, nil)
        XCTAssertTrue(TabsFile.addVaultIds(at: url, vaultId: "v1"))
        XCTAssertEqual(TabsFile.load(from: url),
                       TabsFile(tabs: [.init(vaultId: "v1", hostId: "h1", endpointId: "e1")], selected: 0))
        XCTAssertFalse(TabsFile.addVaultIds(at: url, vaultId: "v2"), "ids already there stay")
    }
```

  Append to `VaultStoreTests`:

```swift
    func testLaunchAddsTheVaultIdToAnOldTabsFile() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let old = try HaloCore.open(dataDir: root.path(percentEncoded: false))
            _ = try old.createVault(passphrase: "pw")
            old.lock()
        }
        let url = root.appending(path: TabsFile.fileName)
        try Data(#"{"tabs":[{"hostId":"h","endpointId":"e"}]}"#.utf8).write(to: url)
        let store = AppStore(root: root, keyStore: EphemeralKeyStore(), remembersTabs: true)
        await store.start()
        XCTAssertEqual(TabsFile.load(from: url)?.tabs.first?.vaultId, store.vaults.first?.id)
    }

    /// Spec §7: tabs restore into the right vaults, each as its vault unlocks, in their order.
    func testTabsComeBackIntoTheirOwnVaults() async throws {
        let root = URL(filePath: TestVault.freshDir())
        var ids: (halo: String, work: String) = ("", "")
        do {
            let store = AppStore(root: root, keyStore: EphemeralKeyStore(), remembersTabs: true)
            await store.start()
            await store.createVault(passphrase: "first")
            store.confirmRecoveryKeySaved()
            let halo = try XCTUnwrap(store.vaults.first)
            let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
            ids = (halo.id, work.id)
            let sessions = try XCTUnwrap(store.sessions)
            for (vault, name) in [(halo, "a"), (work, "b"), (halo, "c")] {
                let library = try XCTUnwrap(vault.library)
                let id = try XCTUnwrap(library.newComputer(name: name, address: "192.0.2.1", protocols: [.ssh], parent: nil))
                let row = try XCTUnwrap(library.row(id))
                sessions.open(host: row, endpoint: try XCTUnwrap(row.endpoints.first), library: library)
            }
            XCTAssertEqual(sessions.tabs.map(\.vaultName), ["Halo", "Work", "Halo"])
            for tab in sessions.tabs { tab.shutDown() }
        }
        let store = AppStore(root: root, keyStore: EphemeralKeyStore(), remembersTabs: true)
        await store.start()
        let sessions = try XCTUnwrap(store.sessions)
        _ = await store.unlockWithPassphrase("first", vault: ids.halo)
        XCTAssertEqual(sessions.tabs.map(\.title), ["a · SSH", "c · SSH"])
        _ = await store.unlockWithPassphrase("second", vault: ids.work)
        XCTAssertEqual(sessions.tabs.map(\.title), ["a · SSH", "b · SSH", "c · SSH"])
        XCTAssertEqual(sessions.tabs.map(\.vaultId), [ids.halo, ids.work, ids.halo])
        XCTAssertEqual(sessions.tabs.map(\.phase), [.notConnected, .notConnected, .notConnected])
    }

    func testReconnectingATabOfALockedVaultAsksToUnlockIt() async throws {
        let store = try await TestVault.unlockedStore()
        let halo = try XCTUnwrap(store.vaults.first)
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let sessions = try XCTUnwrap(store.sessions)
        let workLibrary = try XCTUnwrap(work.library)
        let id = try XCTUnwrap(workLibrary.newComputer(name: "w", address: "192.0.2.1", protocols: [.ssh], parent: nil))
        let row = try XCTUnwrap(workLibrary.row(id))
        sessions.open(host: row, endpoint: try XCTUnwrap(row.endpoints.first), library: workLibrary)
        let tab = try XCTUnwrap(sessions.tabs.first)
        tab.shutDown()
        tab.phase = .notConnected
        sessions.connect(tab, library: try XCTUnwrap(halo.library))
        XCTAssertEqual(tab.phase, .notConnected)
        XCTAssertEqual(tab.notice, "Unlock Work first.")
    }
```

  `SessionTab.shutDown()` ends a session without removing its tab, so the saved file keeps all three.

- [ ] **Step 2: Run them to see them fail.** Expected: compile errors (`vaultId`, `addVaultIds`, `vaultName`).

- [ ] **Step 3: The file.** Replace `app/Halo/Sessions/TabsFile.swift`:

```swift
import Foundation

/// The open tabs, saved so they come back (disconnected) on the next launch. Ids only:
/// no names, addresses, titles or secrets. Tab order spans vaults.
struct TabsFile: Codable, Equatable {
    struct Entry: Codable, Equatable {
        /// Nil only in files from before multiple vaults; `addVaultIds` fills it in.
        var vaultId: String?
        var hostId: String
        var endpointId: String

        init(vaultId: String? = nil, hostId: String, endpointId: String) {
            self.vaultId = vaultId
            self.hostId = hostId
            self.endpointId = endpointId
        }
    }

    var tabs: [Entry]
    var selected: Int?

    static let fileName = "session-tabs.json"

    static func load(from url: URL) -> TabsFile? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(TabsFile.self, from: data)
    }

    func save(to url: URL) {
        guard let data = try? JSONEncoder().encode(self) else { return }
        try? data.write(to: url, options: .atomic)
    }

    /// Spec §6 step 1: gives every entry without a vault id the upgraded install's one
    /// vault. Returns whether the file changed.
    @discardableResult
    static func addVaultIds(at url: URL, vaultId: String) -> Bool {
        guard var file = load(from: url), file.tabs.contains(where: { $0.vaultId == nil }) else { return false }
        for index in file.tabs.indices where file.tabs[index].vaultId == nil {
            file.tabs[index].vaultId = vaultId
        }
        file.save(to: url)
        return true
    }
}
```

- [ ] **Step 4: `SessionTab` knows its vault.** In `app/Halo/Sessions/SessionTab.swift`:

```diff
     let id = UUID()
+    /// The vault the connection belongs to ("" in tests that build tabs by hand).
+    let vaultId: String
     let hostId: String
@@
+    /// The vault's name when more than one vault is registered (tooltips, the iPhone chip menu).
+    var vaultName: String?
     /// Mac and iPad tab tooltip: the remote title, and Screen Sharing's badge.
     var tooltip: String {
-        let base = remoteTitle ?? title
+        var base = remoteTitle ?? title
+        if let vaultName { base += " — \(vaultName)" }
         return isScreenSharing ? "\(base) — Not encrypted" : base
     }
@@
     /// A terminal tab (SSH).
     init(hostId: String, endpointId: String, hostName: String, protocolTitle: String,
-         appearance: TerminalAppearance) {
+         appearance: TerminalAppearance, vaultId: String = "") {
+        self.vaultId = vaultId
         self.hostId = hostId
@@
     /// A remote screen tab (Remote Desktop, VNC or Screen Sharing).
     init(hostId: String, endpointId: String, hostName: String, graphical tag: ProtocolTag,
-         settings: GraphicalSettings) {
+         settings: GraphicalSettings, vaultId: String = "") {
+        self.vaultId = vaultId
         self.hostId = hostId
```

- [ ] **Step 5: `SessionStore` per vault.** In `app/Halo/Sessions/SessionStore.swift`:

```diff
 /// A request to show a connection's settings (from a tab's Edit Connection).
 struct EditRequest: Identifiable, Equatable {
     let id = UUID()
+    let vault: String
     let host: String
     let endpoint: String
 }
@@
-    @ObservationIgnored private var restored = false
+    /// Saved tabs of vaults that haven't unlocked yet this launch, in file order; nil
+    /// until the file is read.
+    @ObservationIgnored private var pending: [TabsFile.Entry]?
+    /// The saved file's selected entry, selected when its vault restores.
+    @ObservationIgnored private var pendingSelection: TabsFile.Entry?
+    /// The saved file's entries as read at launch, and each restored tab's place in it,
+    /// to keep the order across vaults.
+    @ObservationIgnored private var fileOrder: [TabsFile.Entry] = []
+    @ObservationIgnored private var savedIndex: [SessionTab.ID: Int] = [:]
+    @ObservationIgnored private var restoredVaults: Set<String> = []
@@
     /// Every vault's open core, for network changes (AppStore sets it).
     @ObservationIgnored var cores: () -> [HaloCore] = { [] }
+    /// An unlocked vault's library, by vault id.
+    @ObservationIgnored var libraryFor: (String) -> LibraryStore? = { _ in nil }
+    /// A vault's name, by id.
+    @ObservationIgnored var vaultName: (String) -> String? = { _ in nil }
+    /// True with more than one vault: tabs then name theirs.
+    @ObservationIgnored var showsVaultNames: () -> Bool = { false }
@@
     func open(host: NodeRow, endpoint: EndpointRow, library: LibraryStore, newTab: Bool = false) {
         guard Self.canConnect(endpoint) else { return }
-        if !newTab, let existing = tabs.first(where: { $0.endpointId == endpoint.id }) {
+        if !newTab, let existing = tabs.first(where: { $0.endpointId == endpoint.id && $0.vaultId == library.vaultId }) {
             select(existing)
             if !existing.phase.isLive, existing.prompt == nil { connect(existing, library: library) }
             return
         }
-        let tab = makeTab(hostId: host.id, endpoint: endpoint, hostName: host.name, library: library)
+        let tab = makeTab(vaultId: library.vaultId, hostId: host.id, endpoint: endpoint, hostName: host.name,
+                          library: library)
@@
-    func liveTab(host: String, defaultEndpoint: String? = nil) -> SessionTab? {
-        let live = tabs.filter { $0.hostId == host && $0.phase.isLive }
+    func liveTab(host: String, vault: String? = nil, defaultEndpoint: String? = nil) -> SessionTab? {
+        let live = tabs.filter { $0.hostId == host && (vault == nil || $0.vaultId == vault) && $0.phase.isLive }
@@
     func open(host: NodeRow, library: LibraryStore) {
         let endpoint = Self.defaultEndpoint(of: host)
-        if let tab = liveTab(host: host.id, defaultEndpoint: endpoint?.id) {
+        if let tab = liveTab(host: host.id, vault: library.vaultId, defaultEndpoint: endpoint?.id) {
@@
     /// The sidebar's green dot: a computer, or one of its connections, has a connected tab.
-    func isConnected(host: String, endpoint: String? = nil) -> Bool {
-        tabs.contains { $0.hostId == host && (endpoint == nil || $0.endpointId == endpoint) && $0.phase == .connected }
+    func isConnected(host: String, endpoint: String? = nil, vault: String? = nil) -> Bool {
+        tabs.contains {
+            $0.hostId == host && (endpoint == nil || $0.endpointId == endpoint)
+                && (vault == nil || $0.vaultId == vault) && $0.phase == .connected
+        }
     }
@@
     func connect(_ tab: SessionTab, library: LibraryStore) {
+        // A tab of a locked vault keeps its last screen until that vault unlocks.
+        guard tab.vaultId.isEmpty || tab.vaultId == library.vaultId else {
+            tab.notice = "Unlock \(vaultName(tab.vaultId) ?? "its vault") first."
+            return
+        }
         if let row = library.row(tab.hostId) { tab.hostName = row.name }
@@
-    private func makeTab(hostId: String, endpoint: EndpointRow, hostName: String, library: LibraryStore?) -> SessionTab {
+    private func makeTab(vaultId: String, hostId: String, endpoint: EndpointRow, hostName: String,
+                         library: LibraryStore?) -> SessionTab {
         let model = library?.inspector(.endpoint(host: hostId, endpoint: endpoint.id))
         let tab = Self.isGraphical(endpoint.protocol)
             ? SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName, graphical: endpoint.protocol,
-                         settings: GraphicalSettings(model: model, protocol: endpoint.protocol, phone: isPhone))
+                         settings: GraphicalSettings(model: model, protocol: endpoint.protocol, phone: isPhone),
+                         vaultId: vaultId)
             : SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName,
-                         protocolTitle: endpoint.protocol.title, appearance: TerminalAppearance(model: model))
+                         protocolTitle: endpoint.protocol.title, appearance: TerminalAppearance(model: model),
+                         vaultId: vaultId)
+        if showsVaultNames() { tab.vaultName = vaultName(vaultId) }
```

  Replace `save()` and `restoreIfNeeded(library:)`:

```swift
    // MARK: Persistence

    private func save() {
        guard let tabsURL else { return }
        loadPending()
        let open = tabs.map { TabsFile.Entry(vaultId: $0.vaultId, hostId: $0.hostId, endpointId: $0.endpointId) }
        // Saved tabs of vaults still locked stay in the file, after the open ones.
        let file = TabsFile(tabs: open + (pending ?? []), selected: tabs.firstIndex { $0.id == selectedId })
        file.save(to: tabsURL)
    }

    /// Reads the saved file once per launch.
    private func loadPending() {
        guard pending == nil else { return }
        let file = tabsURL.flatMap(TabsFile.load(from:))
        pending = file?.tabs ?? []
        fileOrder = pending ?? []
        if let file, let index = file.selected, file.tabs.indices.contains(index) {
            pendingSelection = file.tabs[index]
        }
    }

    /// Brings back last launch's tabs of this library's vault, disconnected, the first
    /// time it unlocks, each at its old place among the other vaults' tabs. Tabs for
    /// deleted connections are dropped; ones in the Trash can only be closed.
    func restoreIfNeeded(library: LibraryStore) {
        guard restoredVaults.insert(library.vaultId).inserted, tabsURL != nil else { return }
        loadPending()
        guard let saved = pending else { return }
        var waiting: [TabsFile.Entry] = []
        var selectNow: SessionTab?
        for entry in saved {
            guard entry.vaultId == nil || entry.vaultId == library.vaultId else {
                waiting.append(entry)
                continue
            }
            guard let tab = restoredTab(entry, library: library) else { continue }
            // Its place in the file as read at launch (two identical entries can't both
            // be open: `open` focuses an existing tab).
            let place = fileOrder.firstIndex(of: entry) ?? Int.max - 1
            let at = tabs.firstIndex { (savedIndex[$0.id] ?? Int.max) > place } ?? tabs.count
            tabs.insert(tab, at: at)
            savedIndex[tab.id] = place
            if entry == pendingSelection { selectNow = tab }
        }
        pending = waiting
        if selectedId == nil { selectedId = selectNow?.id ?? tabs.first?.id }
    }

    private func restoredTab(_ entry: TabsFile.Entry, library: LibraryStore) -> SessionTab? {
        if let row = library.row(entry.hostId),
           let endpoint = row.endpoints.first(where: { $0.id == entry.endpointId }) {
            return makeTab(vaultId: library.vaultId, hostId: row.id, endpoint: endpoint, hostName: row.name,
                           library: library)
        }
        if let node = try? library.core.node(id: entry.hostId),
           let endpoint = node.endpoints.first(where: { $0.id == entry.endpointId }) {
            let tab = makeTab(vaultId: library.vaultId, hostId: node.id, endpoint: endpoint, hostName: node.name,
                              library: nil)
            tab.phase = .unavailable("This connection is in the Trash.")
            return tab
        }
        return nil
    }

    /// A vault left this device: its tabs close and its saved tabs are forgotten.
    func removeVault(_ id: String) {
        for tab in tabs where tab.vaultId == id { close(tab) }
        loadPending()
        pending?.removeAll { $0.vaultId == id }
        restoredVaults.remove(id)
        save()
    }
```

  In `NodeRows.swift`'s `NodeLabel` and `EndpointLabel`, pass the vault so a keep-both copy's dot is its own:

```diff
 struct NodeLabel: View {
     /// Optional: rows drawn outside the main view (sheets) have no sessions.
     @Environment(SessionStore.self) private var sessions: SessionStore?
+    @Environment(LibraryStore.self) private var library: LibraryStore?
@@
-                if !row.isFolder, sessions?.isConnected(host: row.id) == true { ConnectedDot() }
+                if !row.isFolder, sessions?.isConnected(host: row.id, vault: library?.vaultId) == true { ConnectedDot() }
@@
 struct EndpointLabel: View {
     @Environment(SessionStore.self) private var sessions: SessionStore?
+    @Environment(LibraryStore.self) private var library: LibraryStore?
@@
-                if let host, sessions?.isConnected(host: host, endpoint: endpoint.id) == true { ConnectedDot() }
+                if let host, sessions?.isConnected(host: host, endpoint: endpoint.id, vault: library?.vaultId) == true {
+                    ConnectedDot()
+                }
```

- [ ] **Step 6: Tab views use their vault's library.** Append to `app/Halo/Sessions/SessionTabBar.swift`:

```swift
/// Gives a tab's views its own vault's library, so Reconnect, Duplicate and Save as
/// Connection Default act there. A locked vault's tab gets the main library, and
/// `SessionStore.connect` answers "Unlock … first."
struct TabLibrary: ViewModifier {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    let tab: SessionTab

    func body(content: Content) -> some View {
        content.environment(sessions.libraryFor(tab.vaultId) ?? library)
    }
}

extension View {
    func tabLibrary(_ tab: SessionTab) -> some View { modifier(TabLibrary(tab: tab)) }
}
```

  and in the same file:

```diff
-            sessions.editRequest = EditRequest(host: tab.hostId, endpoint: tab.endpointId)
+            sessions.editRequest = EditRequest(vault: tab.vaultId, host: tab.hostId, endpoint: tab.endpointId)
@@
-        .contextMenu { TabActions(tab: tab) }
+        .contextMenu { TabActions(tab: tab).tabLibrary(tab) }
@@
             if let tab = sessions.selected {
-                SessionContentView(tab: tab).id(tab.id)
+                SessionContentView(tab: tab).id(tab.id).tabLibrary(tab)
             } else {
@@
                 ToolbarItemGroup {
-                    SessionToolbarItems(tab: tab)
+                    SessionToolbarItems(tab: tab).tabLibrary(tab)
                 }
```

  In `app/Halo/Sessions/SessionContentView.swift` (Edit Connection on the overlay):

```diff
-            sessions.editRequest = EditRequest(host: tab.hostId, endpoint: tab.endpointId)
+            sessions.editRequest = EditRequest(vault: tab.vaultId, host: tab.hostId, endpoint: tab.endpointId)
```

  In `app/Halo/Sessions/CompactSessionsView.swift`:

```diff
                 if let tab = sessions.selected {
-                    SessionContentView(tab: tab).id(tab.id)
+                    SessionContentView(tab: tab).id(tab.id).tabLibrary(tab)
                 } else {
@@
             if let tab = sessions.selected, tab.graphics != nil {
-                FloatingSessionToolbar(tab: tab)
+                FloatingSessionToolbar(tab: tab).tabLibrary(tab)
             }
@@
         .contextMenu {
-            if tab.isScreenSharing {
-                Section("Not encrypted") { TabActions(tab: tab) }
-            } else {
-                TabActions(tab: tab)
-            }
+            // With several vaults the menu's header names the tab's vault.
+            let header = [tab.vaultName, tab.isScreenSharing ? "Not encrypted" : nil]
+                .compactMap { $0 }.joined(separator: " · ")
+            if header.isEmpty {
+                TabActions(tab: tab).tabLibrary(tab)
+            } else {
+                Section(header) { TabActions(tab: tab).tabLibrary(tab) }
+            }
         }
```

  The editRequest handlers in `MainView.swift` keep using `request.host` and `request.endpoint` until Task 4 routes them by `request.vault`.

- [ ] **Step 7: `AppStore` wiring and the file migration.** In `app/Halo/Core/AppStore.swift`'s `init`, after `sessions?.cores = …`:

```swift
        sessions?.libraryFor = { [weak self] id in self?.vault(id)?.library }
        sessions?.vaultName = { [weak self] id in self?.vault(id)?.name }
        sessions?.showsVaultNames = { [weak self] in (self?.vaults.count ?? 0) > 1 }
```

  In `start()`, before `derivePhase()`:

```swift
        // Spec §6 step 1: an upgraded install's saved tabs belong to its one vault.
        if let tabsURL, vaults.count == 1 { TabsFile.addVaultIds(at: tabsURL, vaultId: vaults[0].id) }
```

  In `forget(_:deleteData:)`, before `vaults.removeAll …`, add `sessions?.removeVault(vault.id)`.

- [ ] **Step 8: Run the gate.** Expected: the new tests pass; `SessionStoreTests`' restore tests still pass (their entries carry the fixture vault's id; old-style entries without one restore into any vault).

- [ ] **Step 9: Commit.**

```bash
git add -A app/Halo app/HaloTests
git commit -m "$(cat <<'EOF'
feat(app): session tabs know their vault and restore as each vault unlocks

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```

---
### Task 4: A sidebar section per vault

**Files:**
- Create: `app/Halo/Core/Workspace.swift`, `app/Halo/Sidebar/VaultSection.swift`
- Modify: `app/Halo/Library/LibraryStore.swift`, `app/Halo/Core/VaultStore.swift`, `app/Halo/Core/AppStore.swift`, `app/Halo/Sidebar/SidebarView.swift` (rewrite), `NodeRows.swift`, `CompactListView.swift` (rewrite), `BannerSection.swift` (rewrite), `app/Halo/Sessions/ConnectActions.swift`, `app/Halo/Main/MainView.swift`, `MainToolbar.swift`, `app/Halo/Vault/LockView.swift`, `app/Halo/Settings/BackupViews.swift`
- Modify tests: `app/HaloTests/LibraryStoreTests.swift`, `app/HaloTests/VaultStoreTests.swift`

**Interfaces:**
- Produces: `VaultItem { vault, item }`, `VaultSheet { vault, sheet }`, `Workspace { selection, searchText, sheet, collapsed }`, `NodeDrag { vault, node, payload; parse(_:) }`; `LibraryStore(core:vaultId:workspace:)`, `.workspace`, `.item(_:)`; `AppStore.workspace`, `.unlockTargetId`, `moveVault(_:before:)`, `focusedVault` following the sheet and the selection; `VaultSection`, `VaultHeader`, `VaultContents`, `LockedVaultRow`, `FailedVaultRow`, `VaultUnlockSheet`, `VaultBanners`, `TrashRow`, `FavoriteRows`, `CompactNodeRows`, `CompactNodeLink`; `RestoreBackupButton(error:vault:title:)`.
- Consumes: Tasks 1–3.

- [ ] **Step 1: Write the failing tests.** Append to `LibraryStoreTests` in `app/HaloTests/LibraryStoreTests.swift`:

```swift
    /// One selection, search and sheet for every vault's library.
    func testLibrariesShareOneSelectionSearchAndSheet() async throws {
        let store = try await TestVault.unlockedStore()
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let halo = try XCTUnwrap(store.vaults.first?.library)
        let other = try XCTUnwrap(work.library)
        let a = try XCTUnwrap(halo.newFolder(name: "A", parent: nil))
        let b = try XCTUnwrap(other.newFolder(name: "B", parent: nil))
        halo.selection = .node(a)
        XCTAssertNil(other.selection)
        XCTAssertEqual(store.workspace.selection, VaultItem(vault: halo.vaultId, item: .node(a)))
        XCTAssertTrue(store.library === halo)
        other.selection = .node(b)
        XCTAssertNil(halo.selection)
        XCTAssertTrue(store.library === other, "the focused vault follows the selection")
        halo.selection = nil
        XCTAssertEqual(other.selection, .node(b), "clearing another vault's selection leaves this one")
        halo.searchText = "x"
        XCTAssertEqual(other.searchText, "x")
        other.sheet = .credentials
        XCTAssertNil(halo.sheet)
        XCTAssertFalse(store.canCreateItems, "a sheet is up")
        other.sheet = nil
        XCTAssertTrue(store.canCreateItems)
    }

    func testDraggedNodesCarryTheirVault() {
        let node = UUID().uuidString
        let drag = NodeDrag(vault: "v1", node: node)
        XCTAssertEqual(NodeDrag.parse([drag.payload, "plain text", "halo-node:v1:not-a-uuid"]), [drag])
    }
```

  Append to `VaultStoreTests`:

```swift
    func testVaultOrderIsSavedForTheNextLaunch() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let store = AppStore(root: root, keyStore: EphemeralKeyStore())
            await store.start()
            await store.createVault(passphrase: "first")
            store.confirmRecoveryKeySaved()
            let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
            store.moveVault(work.id, before: try XCTUnwrap(store.vaults.first).id)
            XCTAssertEqual(store.vaults.map(\.name), ["Work", "Halo"])
        }
        let again = AppStore(root: root, keyStore: EphemeralKeyStore())
        XCTAssertEqual(again.vaults.map(\.name), ["Work", "Halo"])
    }

    func testTheLockScreenUnlocksTheChosenVault() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        store.lock()
        store.unlockTargetId = work.id
        let ok = await store.unlockWithPassphrase("second")
        XCTAssertTrue(ok)
        XCTAssertEqual(work.phase, .unlocked)
        XCTAssertEqual(store.vaults.first?.phase, .locked)
        XCTAssertEqual(store.phase, .unlocked)
    }
```

- [ ] **Step 2: Run them to see them fail.** Expected: compile errors (`workspace`, `VaultItem`, `NodeDrag`, `moveVault`, `unlockTargetId`).

- [ ] **Step 3: The workspace.** Create `app/Halo/Core/Workspace.swift`:

```swift
import Foundation
import Observation

/// A sidebar item in one vault: the app-wide selection, and the iPhone's navigation value.
struct VaultItem: Hashable {
    let vault: String
    let item: SidebarItem
}

/// A sheet opened from one vault's library.
struct VaultSheet: Identifiable {
    let vault: String
    let sheet: MainSheet
    var id: String { "\(vault)-\(sheet.id)" }
}

/// UI state every vault's library shares: one selection, one search, one sheet, and
/// which vault sections are collapsed.
@MainActor
@Observable
final class Workspace {
    var selection: VaultItem?
    var searchText = ""
    var sheet: VaultSheet?
    var collapsed: Set<String> = []
}

/// A sidebar node being dragged, with its vault: `halo-node:<vault>:<node>`.
struct NodeDrag: Equatable {
    let vault: String
    let node: String

    var payload: String { "halo-node:\(vault):\(node)" }

    /// The dragged nodes among dropped strings (anything else is ignored).
    static func parse(_ items: [String]) -> [NodeDrag] {
        items.compactMap { item in
            let parts = item.split(separator: ":", omittingEmptySubsequences: false)
            guard parts.count == 3, parts[0] == "halo-node", UUID(uuidString: String(parts[2])) != nil else {
                return nil
            }
            return NodeDrag(vault: String(parts[1]), node: String(parts[2]))
        }
    }
}
```

- [ ] **Step 4: `LibraryStore` reads and writes the workspace.** In `app/Halo/Library/LibraryStore.swift`:

```diff
     @ObservationIgnored let vaultId: String
+    /// Shared with every other vault's library.
+    @ObservationIgnored let workspace: Workspace
     private(set) var revision = 0
-    var selection: SidebarItem?
-    var searchText = ""
-    var sheet: MainSheet?
     /// The last command error, shown as a dismissible banner (or inline in the open sheet).
     var message: String?
@@
-    init(core: HaloCore, vaultId: String = "") {
+    init(core: HaloCore, vaultId: String = "", workspace: Workspace = Workspace()) {
         self.core = core
         self.vaultId = vaultId
+        self.workspace = workspace
         refreshCredentials()
     }
+
+    // MARK: Shared UI state
+
+    /// This vault's part of the app-wide selection: nil while another vault's item is
+    /// selected. Clearing it leaves another vault's selection alone.
+    var selection: SidebarItem? {
+        get { workspace.selection?.vault == vaultId ? workspace.selection?.item : nil }
+        set {
+            if let newValue {
+                workspace.selection = VaultItem(vault: vaultId, item: newValue)
+            } else if workspace.selection?.vault == vaultId {
+                workspace.selection = nil
+            }
+        }
+    }
+
+    /// Search spans every vault.
+    var searchText: String {
+        get { workspace.searchText }
+        set { workspace.searchText = newValue }
+    }
+
+    /// The open sheet, when this vault opened it.
+    var sheet: MainSheet? {
+        get { workspace.sheet?.vault == vaultId ? workspace.sheet?.sheet : nil }
+        set {
+            if let newValue {
+                workspace.sheet = VaultSheet(vault: vaultId, sheet: newValue)
+            } else if workspace.sheet?.vault == vaultId {
+                workspace.sheet = nil
+            }
+        }
+    }
+
+    /// `item` in this vault, for selection tags and navigation values.
+    func item(_ item: SidebarItem) -> VaultItem { VaultItem(vault: vaultId, item: item) }
```

  In `app/Halo/Core/VaultStore.swift`, take the workspace and give it to the library:

```diff
+    @ObservationIgnored private let workspace: Workspace
@@
-    init(entry: VaultEntry, registry: VaultRegistry, keyStore: VaultKeyStore, dataDir: URL?,
-         cloudContainer: String?) {
+    init(entry: VaultEntry, registry: VaultRegistry, keyStore: VaultKeyStore, dataDir: URL?,
+         cloudContainer: String?, workspace: Workspace) {
         id = entry.id
         self.entry = entry
         key = VaultKeyItem(store: keyStore, vaultId: entry.id)
         self.dataDir = dataDir
+        self.workspace = workspace
@@
-                let library = LibraryStore(core: core, vaultId: id)
+                let library = LibraryStore(core: core, vaultId: id, workspace: workspace)
```

- [ ] **Step 5: `AppStore`: focus, order and the lock screen's vault.** In `app/Halo/Core/AppStore.swift`:

```diff
     let cloudAvailable: Bool
+    /// Selection, search, sheet and collapsed sections, shared by every vault's library.
+    let workspace = Workspace()
+    /// The vault the lock screen's passphrase and Recovery Key fields unlock; nil means
+    /// the first locked one.
+    var unlockTargetId: String?
@@
-    /// The vault menus, Settings and new items act on: the first unlocked one.
-    var focusedVault: VaultStore? {
-        vaults.first { $0.phase == .unlocked }
-    }
+    /// The vault menus, Settings and new items act on: the one whose sheet is open, else
+    /// the selection's, else the first unlocked one.
+    var focusedVault: VaultStore? {
+        let unlocked = vaults.filter { $0.phase == .unlocked }
+        return unlocked.first { $0.id == workspace.sheet?.vault }
+            ?? unlocked.first { $0.id == workspace.selection?.vault }
+            ?? unlocked.first
+    }
@@
     var canCreateItems: Bool {
-        guard let library else { return false }
-        return library.sheet == nil && !recoveryKeyGateShown
+        library != nil && workspace.sheet == nil && !recoveryKeyGateShown
     }
+
+    /// Sidebar header drag: puts vault `id` where `target` is, and saves the order.
+    func moveVault(_ id: String, before target: String) {
+        guard id != target, let registry,
+              let from = vaults.firstIndex(where: { $0.id == id }),
+              let to = vaults.firstIndex(where: { $0.id == target }) else { return }
+        var next = vaults
+        next.insert(next.remove(at: from), at: to)
+        do {
+            try registry.reorder(ids: next.map { $0.id })
+            vaults = next
+        } catch {
+            message = presentableMessage(error)
+        }
+    }
@@
     private func makeVault(_ entry: VaultEntry, registry: VaultRegistry) -> VaultStore {
         let vault = VaultStore(
             entry: entry, registry: registry, keyStore: keyStore,
             dataDir: root.appending(path: "vaults/\(entry.id)", directoryHint: .isDirectory),
-            cloudContainer: cloudContainer)
+            cloudContainer: cloudContainer, workspace: workspace)
@@
     private func unlock(_ id: String?, _ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async -> Bool {
-        guard !busy, let vault = vault(id) ?? vaults.first(where: { $0.phase == .locked }),
+        let target = vault(unlockTargetId).flatMap { $0.phase == .locked ? $0 : nil }
+        guard !busy, let vault = vault(id) ?? target ?? vaults.first(where: { $0.phase == .locked }),
               vault.phase == .locked else { return false }
```

  `workspace` is a `let` of a main-actor class inside a main-actor class: initialised inline, it needs no change to `init`. In `forget(_:deleteData:)`, before `vaults.removeAll …`, drop the vault's UI state:

```swift
        if workspace.selection?.vault == vault.id { workspace.selection = nil }
        if workspace.sheet?.vault == vault.id { workspace.sheet = nil }
```

- [ ] **Step 6: Rows tag and link with their vault.** In `app/Halo/Sidebar/NodeRows.swift`, replace `SearchResultsSection`, `FavoritesSection` and `droppedIds` (from `/// Search results, shared by…` to the end of the file):

```swift
/// One vault's search results, shared by the sidebar (selection tags) and the iPhone list (links).
struct SearchResultsSection: View {
    @Environment(LibraryStore.self) private var library
    var title = "Results"
    let navigates: Bool

    var body: some View {
        Section(title) {
            ForEach(library.searchHits(), id: \.row.id) { hit in
                Group {
                    if navigates {
                        NavigationLink(value: library.item(.node(hit.row.id))) { content(hit) }
                    } else {
                        content(hit).tag(library.item(.node(hit.row.id)))
                    }
                }
                .accessibilityIdentifier("hit-\(hit.row.name)")
            }
        }
    }

    private func content(_ hit: SearchHit) -> some View {
        VStack(alignment: .leading) {
            NodeLabel(row: hit.row)
            if !hit.path.isEmpty {
                Text(hit.path.joined(separator: " › ")).font(.caption2).foregroundStyle(.secondary)
            }
        }
    }
}

/// A vault's favorites, shared by the sidebar (selection tags) and the iPhone list (links).
struct FavoriteRows: View {
    @Environment(LibraryStore.self) private var library
    let rows: [NodeRow]
    let navigates: Bool

    var body: some View {
        ForEach(rows, id: \.id) { row in
            if navigates && !row.isFolder {
                CompactHostRow(row: row)
            } else if navigates {
                NavigationLink(value: library.item(.folder(row.id))) {
                    NodeLabel(row: row, identified: false)
                }
                .accessibilityIdentifier("node-\(row.name)")
                .nodeActions(row)
            } else {
                NodeLabel(row: row).tag(library.item(.node(row.id))).nodeActions(row)
                    .connectOnDoubleClick(.node(row.id))
            }
        }
    }
}

/// A vault's Trash row: a selection in the sidebar (drop nodes on it to trash them), a
/// link on iPhone.
struct TrashRow: View {
    @Environment(LibraryStore.self) private var library
    let navigates: Bool

    var body: some View {
        if navigates {
            NavigationLink(value: library.item(.trash)) {
                Label("Trash", systemImage: "trash").badge(library.trash().count)
            }
            .accessibilityIdentifier("trashRow")
        } else {
            Label("Trash", systemImage: "trash")
                .badge(library.trash().count)
                .tag(library.item(.trash))
                .accessibilityIdentifier("trashRow")
                .dropDestination(for: String.self) { items, _ in
                    let ids = NodeDrag.parse(items).filter { $0.vault == library.vaultId }.map(\.node)
                    guard !ids.isEmpty else { return false }
                    library.trash(ids)
                    return true
                }
        }
    }
}
```

- [ ] **Step 7: The vault section.** Create `app/Halo/Sidebar/VaultSection.swift`:

```swift
import SwiftUI

/// One vault in the sidebar and on the iPhone's root list: its header, then its tree, or
/// what to do while it's locked, failed or not set up.
struct VaultSection: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    let navigates: Bool

    var body: some View {
        Section(isExpanded: expanded) {
            VaultBanners(vault: vault)
            switch vault.phase {
            case .unlocked:
                if let library = vault.library {
                    VaultContents(navigates: navigates).environment(library)
                }
            case .locked:
                LockedVaultRow(vault: vault)
            case .failed(let message):
                FailedVaultRow(vault: vault, message: message)
            case .noVault:
                Label("Not set up", systemImage: "questionmark.folder")
                    .foregroundStyle(.secondary)
            }
        } header: {
            VaultHeader(vault: vault)
        }
    }

    private var expanded: Binding<Bool> {
        Binding(
            get: { !store.workspace.collapsed.contains(vault.id) },
            set: { open in
                if open { store.workspace.collapsed.remove(vault.id) } else { store.workspace.collapsed.insert(vault.id) }
            }
        )
    }
}

/// An unlocked vault's rows: Favorites, the tree, Unfiled and Trash.
struct VaultContents: View {
    @Environment(LibraryStore.self) private var library
    let navigates: Bool
    @State private var favoritesOpen = true
    @State private var unfiledOpen = true

    var body: some View {
        let favorites = library.favorites()
        if !favorites.isEmpty {
            DisclosureGroup(isExpanded: $favoritesOpen) {
                FavoriteRows(rows: favorites, navigates: navigates)
            } label: {
                Label("Favorites", systemImage: "star")
            }
        }
        if navigates {
            CompactNodeRows(parent: nil)
        } else {
            NodeOutline(parent: nil)
        }
        let orphans = library.orphans()
        if !orphans.isEmpty {
            DisclosureGroup(isExpanded: $unfiledOpen) {
                ForEach(orphans, id: \.id) { row in
                    if navigates {
                        CompactNodeLink(row: row)
                    } else {
                        NodeLabel(row: row).tag(library.item(.node(row.id))).nodeActions(row)
                    }
                }
            } label: {
                Label("Unfiled", systemImage: "tray")
            }
        }
        TrashRow(navigates: navigates)
    }
}

/// The section header: name, kind and, for iCloud, sync's status. Drag it onto another
/// header to reorder vaults.
struct VaultHeader: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: vault.isICloud ? "icloud" : "internaldrive")
                .accessibilityHidden(true)
            Text(vault.name)
            if let sync = vault.sync, sync.isOn {
                let summary = SyncSummary(
                    status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
                Text(summary.title)
                    .font(.caption2)
                    .foregroundStyle(summary.tone.color)
                    .lineLimit(1)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("vaultHeader-\(vault.name)")
        .draggable("halo-vault:\(vault.id)")
        .dropDestination(for: String.self) { items, _ in
            guard let moved = items.first(where: { $0.hasPrefix("halo-vault:") }) else { return false }
            store.moveVault(String(moved.dropFirst("halo-vault:".count)), before: vault.id)
            return true
        }
    }
}

/// A locked vault's section: Unlock (Face ID / Touch ID for every vault) or its passphrase.
struct LockedVaultRow: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    @State private var unlocking = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Locked", systemImage: "lock.fill").foregroundStyle(.secondary)
            HStack {
                Button("Unlock") { Task { await store.unlockWithBiometrics() } }
                    .disabled(store.busy)
                Button("Unlock with Passphrase…") { unlocking = true }
                    .accessibilityIdentifier("unlockVault-\(vault.name)")
            }
            .buttonStyle(.borderless)
        }
        .sheet(isPresented: $unlocking) { VaultUnlockSheet(vault: vault) }
    }
}

/// A vault whose database can't be opened (spec §5). Its section says so; a damaged
/// header can be recovered from a backup.
struct FailedVaultRow: View {
    let vault: VaultStore
    let message: String
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Can't open \(vault.name)", systemImage: "exclamationmark.triangle")
                .foregroundStyle(.orange)
                .accessibilityIdentifier("vaultFailed-\(vault.name)")
            Text(message).font(.caption).foregroundStyle(.secondary)
            if vault.recoverable {
                RestoreBackupButton(error: $error, vault: vault.id, title: "Recover from Backup…")
                    .buttonStyle(.borderless)
            }
            if let error { Text(error).font(.caption).foregroundStyle(.red) }
        }
    }
}

/// Unlocks one vault with its passphrase or Recovery Key; its key is then saved for
/// Face ID / Touch ID.
struct VaultUnlockSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var useRecovery = false
    @State private var secret = ""

    var body: some View {
        NavigationStack {
            Form {
                Toggle("Use Recovery Key", isOn: $useRecovery)
                    .onChange(of: useRecovery) { secret = "" }
                if useRecovery {
                    TextField("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX", text: $secret)
                        .font(.system(.body, design: .monospaced))
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("vaultRecoveryInput")
                } else {
                    SecureField("Passphrase", text: $secret)
                        .onSubmit(submit)
                        .accessibilityIdentifier("vaultPassphrase")
                }
                if let message = vault.message {
                    Text(message).foregroundStyle(.red)
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Unlock \(vault.name)")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Unlock", action: submit)
                        .disabled(secret.isEmpty || store.busy)
                        .accessibilityIdentifier("vaultUnlockSubmit")
                }
            }
        }
        .onAppear { vault.message = nil }
    }

    private func submit() {
        guard !secret.isEmpty, !store.busy else { return }
        let entered = secret
        Task {
            let ok = useRecovery
                ? await store.unlockWithRecovery(entered, vault: vault.id)
                : await store.unlockWithPassphrase(entered, vault: vault.id)
            if ok { dismiss() }
        }
    }
}
```

- [ ] **Step 8: Banners per vault.** Replace `app/Halo/Sidebar/BannerSection.swift`:

```swift
import SwiftUI

/// A vault's banners, as rows at the top of its section: sync paused (iCloud), items that
/// couldn't be read or need a newer Halo, the last command error and the vault's notice.
struct VaultBanners: View {
    let vault: VaultStore
    @State private var choosingVault = false

    var body: some View {
        let status = vault.status
        let needsNewer = status.unreadable + status.newerSchema
        Group {
            if let sync = vault.sync, case .paused = sync.status?.phase {
                SyncBanners(sync: sync) { choosingVault = true }
            }
            if status.quarantined > 0 {
                HStack {
                    Label("\(status.quarantined) items couldn't be read", systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange)
                    Spacer()
                    Button("Export…") { vault.library?.sheet = .settings }
                }
            }
            if needsNewer > 0 {
                Label("\(needsNewer) items need a newer version of Halo", systemImage: "arrow.up.circle")
                    .foregroundStyle(.secondary)
            }
            if let library = vault.library, let message = library.message {
                notice(message, color: .red) { library.message = nil }
                    .accessibilityIdentifier("errorBanner")
            }
            if let message = vault.message {
                notice(message, color: .secondary) { vault.message = nil }
                    .accessibilityIdentifier("vaultNotice")
            }
        }
        .sheet(isPresented: $choosingVault) {
            if let sync = vault.sync { TwoVaultsSheet(sync: sync) }
        }
    }

    private func notice(_ text: String, color: Color, dismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .top) {
            Label(text, systemImage: "exclamationmark.circle").foregroundStyle(color)
            Spacer()
            Button("Dismiss", systemImage: "xmark", action: dismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
        }
    }
}
```

- [ ] **Step 9: The sidebar.** Replace the `SidebarView` struct at the top of `app/Halo/Sidebar/SidebarView.swift` (keep `SidebarSearchRow`, `NodeOutline` and `NodeTreeRow`, edited below):

```swift
struct SidebarView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(AppStore.self) private var store
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        @Bindable var workspace = store.workspace
        List(selection: $workspace.selection) {
            if library.isSearching {
                // Search spans the unlocked vaults, grouped by vault.
                ForEach(store.vaults) { vault in
                    if let vaultLibrary = vault.library {
                        SearchResultsSection(title: store.vaults.count > 1 ? vault.name : "Results", navigates: false)
                            .environment(vaultLibrary)
                    }
                }
            } else {
                ForEach(store.vaults) { vault in
                    VaultSection(vault: vault, navigates: false)
                }
            }
        }
        .safeAreaBar(edge: .top) { SidebarSearchRow() }
        #if os(macOS)
        .onDeleteCommand { library.trashSelection() }
        // Double-click connects, or switches to the computer's running tab.
        // Rows keep their own context menus, so this one is empty.
        .contextMenu(forSelectionType: VaultItem.self) { _ in } primaryAction: { items in
            guard items.count == 1, let picked = items.first,
                  let vaultLibrary = store.vault(picked.vault)?.library else { return }
            sessions.connect(picked.item, library: vaultLibrary)
        }
        #endif
        .navigationTitle("Halo")
        .safeAreaInset(edge: .bottom, spacing: 0) { SidebarFooter() }
    }
}

/// The foot of the sidebar: sync's one-line status.
struct SidebarFooter: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library

    var body: some View {
        if let sync = store.sync {
            SyncFooter(sync: sync) { library.sheet = .settings }
        }
    }
}
```

  `library` is the focused vault's (`RootView` passes `store.library`), so ⌫ trashes the selected node in its own vault. In `NodeTreeRow` (same file):

```diff
                 ForEach(row.endpoints, id: \.id) { endpoint in
                     EndpointLabel(endpoint: endpoint, host: row.id)
-                        .tag(SidebarItem.endpoint(host: row.id, endpoint: endpoint.id))
+                        .tag(library.item(.endpoint(host: row.id, endpoint: endpoint.id)))
                         .connectOnDoubleClick(.endpoint(host: row.id, endpoint: endpoint.id))
                 }
@@
         NodeLabel(row: row)
-            .tag(SidebarItem.node(row.id))
+            .tag(library.item(.node(row.id)))
             .nodeActions(row)
             .connectOnDoubleClick(.node(row.id))
-            .draggable(row.id)
+            .draggable(NodeDrag(vault: library.vaultId, node: row.id).payload)
             .dropDestination(for: String.self) { items, _ in
                 guard row.isFolder else { return false }
-                let ids = droppedIds(items).filter { $0 != row.id }
+                // Other vaults' nodes are refused until Task 6 moves them across.
+                let ids = NodeDrag.parse(items).filter { $0.vault == library.vaultId && $0.node != row.id }.map(\.node)
                 guard !ids.isEmpty else { return false }
                 library.move(ids, into: row.id)
                 return true
             }
```

- [ ] **Step 10: The iPhone list.** Replace `app/Halo/Sidebar/CompactListView.swift`:

```swift
import SwiftUI

/// iPhone: the vaults (at the root) or one folder level, as a drill-down list.
struct CompactListView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(AppStore.self) private var store
    let parent: String?
    let title: String

    var body: some View {
        @Bindable var library = library
        List {
            if let parent {
                Section { CompactNodeRows(parent: parent) }
            } else if library.isSearching {
                ForEach(store.vaults) { vault in
                    if let vaultLibrary = vault.library {
                        SearchResultsSection(title: store.vaults.count > 1 ? vault.name : "Results", navigates: true)
                            .environment(vaultLibrary)
                    }
                }
            } else {
                ForEach(store.vaults) { vault in
                    VaultSection(vault: vault, navigates: true)
                }
            }
        }
        .navigationTitle(title)
        // Results show only at the root, so only the root offers search.
        .modify(if: parent == nil) { $0.searchable(text: $library.searchText, prompt: "Search connections") }
        .toolbar {
            MainToolbar(library: library)
            if let parent {
                ToolbarItem(placement: .secondaryAction) {
                    NavigationLink(value: library.item(.node(parent))) { Label("Folder Info", systemImage: "info.circle") }
                        .accessibilityIdentifier("folderInfo")
                }
            }
            #if os(iOS)
            ToolbarItem(placement: .secondaryAction) { EditButton() }
            #endif
        }
        .onAppear {
            // New items made from this screen go into this folder (at the root: the first vault's top level).
            if let parent {
                library.selection = .folder(parent)
            } else {
                store.workspace.selection = nil
            }
        }
    }
}

/// iPhone: one folder level's rows. Reordering waits for Edit: outside it, a row's long
/// press is its context menu. (With both, the lifted drag never settles, which also
/// stalls UI tests 60 s per long press.)
struct CompactNodeRows: View {
    @Environment(LibraryStore.self) private var library
    #if os(iOS)
    @Environment(\.editMode) private var editMode
    #endif
    let parent: String?

    private var reorderable: Bool {
        #if os(iOS)
        editMode?.wrappedValue.isEditing == true
        #else
        true
        #endif
    }

    var body: some View {
        let rows = library.children(of: parent)
        ForEach(rows, id: \.id) { row in CompactNodeLink(row: row) }
            .onMove(perform: reorderable
                    ? { from, to in library.reorder(rows: rows, from: from, to: to, parent: parent) }
                    : nil)
    }
}

/// iPhone: a folder pushes its level; a computer connects (`CompactHostRow`).
struct CompactNodeLink: View {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow

    var body: some View {
        if row.isFolder {
            NavigationLink(value: library.item(.folder(row.id))) {
                NodeLabel(row: row, identified: false)
            }
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
        } else {
            CompactHostRow(row: row)
        }
    }
}

/// iPhone push destinations, in their own vault's library. Showing one focuses its vault,
/// so the toolbar and inspector links act there.
struct CompactDestination: View {
    @Environment(AppStore.self) private var store
    let item: VaultItem

    var body: some View {
        if let library = store.vault(item.vault)?.library {
            content(library)
                .environment(library)
                .onAppear {
                    if case .folder = item.item { return }
                    store.workspace.selection = item
                }
        } else {
            ContentUnavailableView("\(store.vault(item.vault)?.name ?? "This vault") is locked", systemImage: "lock")
        }
    }

    @ViewBuilder private func content(_ library: LibraryStore) -> some View {
        switch item.item {
        case .folder(let id):
            CompactListView(parent: id, title: library.row(id)?.name ?? "Folder")
        case .node(let id):
            InspectorView(target: .node(id: id))
        case .endpoint(let host, let endpoint):
            InspectorView(target: .endpoint(host: host, endpoint: endpoint))
        case .trash:
            TrashView()
        }
    }
}
```

  In `app/Halo/Sessions/ConnectActions.swift`'s `CompactHostRow`:

```diff
             .swipeActions(edge: .trailing) {
-                Button("Edit") { navigation.path.append(SidebarItem.node(row.id)) }
+                Button("Edit") { navigation.path.append(library.item(.node(row.id))) }
                     .tint(.blue)
                     .accessibilityIdentifier("edit-\(row.name)")
             }
         } else {
-            NavigationLink(value: SidebarItem.node(row.id)) {
+            NavigationLink(value: library.item(.node(row.id))) {
                 NodeLabel(row: row, identified: false)
             }
```

- [ ] **Step 11: Main views use the workspace.** In `app/Halo/Main/MainView.swift`:

```diff
 struct RegularMainView: View {
+    @Environment(AppStore.self) private var store
     @Environment(LibraryStore.self) private var library
@@
     var body: some View {
-        @Bindable var library = library
+        @Bindable var workspace = store.workspace
         NavigationSplitView(columnVisibility: $columns) {
@@
-        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
+        .sheet(item: $workspace.sheet) { sheet in
+            SheetHost(sheet: sheet.sheet).environment(store.vault(sheet.vault)?.library ?? library)
+        }
         .closeTabConfirmation()
         .onChange(of: sessions.editRequest) { _, request in
             guard let request else { return }
-            library.selection = .endpoint(host: request.host, endpoint: request.endpoint)
+            store.workspace.selection = VaultItem(
+                vault: request.vault, item: .endpoint(host: request.host, endpoint: request.endpoint))
             showInspector = true
             sessions.editRequest = nil
         }
@@
 struct CompactMainView: View {
+    @Environment(AppStore.self) private var store
     @Environment(LibraryStore.self) private var library
@@
     var body: some View {
-        @Bindable var library = library
+        @Bindable var workspace = store.workspace
         @Bindable var sessions = sessions
         @Bindable var navigation = navigation
         NavigationStack(path: $navigation.path) {
             CompactListView(parent: nil, title: "Halo")
                 .sessionsPill()
-                .navigationDestination(for: SidebarItem.self) { CompactDestination(item: $0).sessionsPill() }
+                .navigationDestination(for: VaultItem.self) { CompactDestination(item: $0).sessionsPill() }
                 .navigationDestination(for: Target.self) { InspectorView(target: $0).sessionsPill() }
         }
         .environment(navigation)
-        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
+        .sheet(item: $workspace.sheet) { sheet in
+            SheetHost(sheet: sheet.sheet).environment(store.vault(sheet.vault)?.library ?? library)
+        }
@@
         .onChange(of: sessions.editRequest) { _, request in
             guard let request else { return }
             sessions.showingSessions = false
-            navigation.path.append(Target.endpoint(host: request.host, endpoint: request.endpoint))
+            navigation.path.append(VaultItem(
+                vault: request.vault, item: .endpoint(host: request.host, endpoint: request.endpoint)))
             sessions.editRequest = nil
         }
```

  `InspectorPane(item: library.selection)` and `SessionPlaceholderView(item: library.selection)` stay: `library` is the focused vault's, which is the selection's.

  In `app/Halo/Main/MainToolbar.swift`'s `AddMenu`, after New Folder:

```diff
             .disabled(!store.canCreateItems)
             .accessibilityIdentifier("newFolder")
+            let unlocked = store.vaults.filter { $0.phase == .unlocked }
+            if unlocked.count > 1 {
+                Menu("New Computer in", systemImage: "desktopcomputer") {
+                    ForEach(unlocked) { vault in
+                        Button(vault.name) { vault.library?.sheet = .newComputer(parent: nil) }
+                            .accessibilityIdentifier("newComputerIn-\(vault.name)")
+                    }
+                }
+                .disabled(!store.canCreateItems)
+                .accessibilityIdentifier("newComputerIn")
+            }
         } label: {
```

- [ ] **Step 12: The lock screen picks a vault.** In `app/Halo/Vault/LockView.swift`, after the title:

```diff
             Text("Halo is locked")
                 .font(.title.bold())
                 .accessibilityIdentifier("lockTitle")
+            let locked = store.vaults.filter { $0.phase == .locked }
+            if locked.count > 1, mode != .biometric {
+                Picker("Vault", selection: unlockTarget) {
+                    ForEach(locked) { Text($0.name).tag(Optional($0.id)) }
+                }
+                .frame(maxWidth: 320)
+                .accessibilityIdentifier("lockVaultPicker")
+            }
             switch mode {
```

  and add to `LockView`:

```swift
    /// The vault the passphrase and Recovery Key fields unlock; the first locked one by default.
    private var unlockTarget: Binding<String?> {
        Binding(
            get: { store.unlockTargetId ?? store.vaults.first { $0.phase == .locked }?.id },
            set: { store.unlockTargetId = $0 }
        )
    }
```

- [ ] **Step 13: Restoring into a named vault.** In `app/Halo/Settings/BackupViews.swift`'s `RestoreBackupButton`:

```diff
 struct RestoreBackupButton: View {
     @Environment(AppStore.self) private var store
     @Binding var error: String?
+    /// The vault to replace; nil means the default (see `AppStore.restoreBackup`).
+    var vault: String?
+    var title = "Restore from Backup…"
     @State private var picking = false
@@
-        Button("Restore from Backup…") { picking = true }
+        Button(title) { picking = true }
@@
                     Task {
-                        do { try await store.restoreBackup(from: url) }
+                        do { try await store.restoreBackup(from: url, into: vault) }
                         catch { self.error = presentableMessage(error) }
                     }
```

- [ ] **Step 14: Run the gate.** Expected: the new tests pass. Fix call sites the compiler names: anything still tagging `SidebarItem` inside the sidebar `List` must tag `library.item(…)`, and `NavigationLink(value: SidebarItem…)` must push `library.item(…)`. Then run the iPhone UI tests: `LibraryFlowTests` (folder inheritance, trash and restore, search) must pass with one vault in its section.

- [ ] **Step 15: Commit.**

```bash
git add -A app/Halo app/HaloTests
git commit -m "$(cat <<'EOF'
feat(app): a sidebar section per vault with shared selection and search

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```

---
### Task 5: Adding, renaming, removing and restoring vaults

**Files:**
- Create: `app/Halo/Sidebar/VaultSheets.swift`
- Modify: `app/Halo/Core/AppStore.swift`, `app/Halo/Sync/SyncController.swift`, `app/Halo/Vault/CreateVaultFlow.swift`, `app/Halo/Sidebar/VaultSection.swift`, `app/Halo/Sidebar/SidebarView.swift`, `app/Halo/Sidebar/CompactListView.swift`
- Modify tests: `app/HaloTests/VaultStoreTests.swift`

**Interfaces:**
- Produces: `AppStore.createAnotherVault(kind:name:passphrase:) async -> String?`, `addBackup(from:keepBoth:) async throws -> BackupAddition`, `renameVault(_:to:)`, `removeVault(_:) async`; `SyncController.shutDown()`; `CreateVaultFlow(kind:asksName:onCancel:onCreate:)`; `AddVaultMenu`, `NewVaultSheet`, `JoinICloudVaultSheet`, `RemoveVaultSheet`; the header's Rename… and Remove from This Device….
- Consumes: Tasks 1–4; I1's `rename`, `setCachedName`, `remove`, `HaloCore.vaultName()`.

- [ ] **Step 1: Write the failing tests.** Append to `VaultStoreTests`:

```swift
    private func twoVaults() async throws -> (AppStore, VaultStore, VaultStore) {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        return (store, try XCTUnwrap(store.vaults.first), work)
    }

    func testANewLocalVaultGetsItsNameAndRecoveryKey() async throws {
        let store = try await TestVault.unlockedStore()
        let code = await store.createAnotherVault(kind: .local, name: "Lab", passphrase: "lab")
        XCTAssertEqual(code?.count, 34)
        XCTAssertEqual(store.vaults.map(\.name), ["Halo", "Lab"])
        XCTAssertEqual(store.vaults.last?.phase, .unlocked)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testARenameIsKeptAndReachesTheVault() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let store = AppStore(root: root, keyStore: EphemeralKeyStore())
            await store.start()
            await store.createVault(passphrase: "pw")
            store.confirmRecoveryKeySaved()
            let halo = try XCTUnwrap(store.vaults.first)
            store.renameVault(halo.id, to: "Home")
            XCTAssertEqual(halo.name, "Home")
            XCTAssertEqual(try halo.core?.vaultName(), "Home")
        }
        XCTAssertEqual(AppStore(root: root, keyStore: EphemeralKeyStore()).vaults.map(\.name), ["Home"])
    }

    func testUnlockPicksUpANameChangedElsewhere() async throws {
        let (store, _, work) = try await twoVaults()
        try work.core?.setVaultName(name: "Renamed elsewhere")
        store.lock()
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        XCTAssertEqual(work.name, "Renamed elsewhere")
    }

    func testRemovingALocalVaultDeletesItsDataKeyAndTabs() async throws {
        let keys = EphemeralKeyStore()
        let store = try await TestVault.unlockedStore(passphrase: "first", keyStore: keys)
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let library = try XCTUnwrap(work.library)
        let id = try XCTUnwrap(library.newComputer(name: "w", address: "192.0.2.1", protocols: [.ssh], parent: nil))
        let row = try XCTUnwrap(library.row(id))
        let sessions = try XCTUnwrap(store.sessions)
        sessions.open(host: row, endpoint: try XCTUnwrap(row.endpoints.first), library: library)
        let folder = try XCTUnwrap(work.dataDir)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path(percentEncoded: false)))

        await store.removeVault(work.id)
        XCTAssertEqual(store.vaults.map(\.name), ["Halo"])
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path(percentEncoded: false)))
        XCTAssertNil(keys.items[VaultKeyAccount.of(work.id)])
        XCTAssertTrue(sessions.tabs.isEmpty)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testRemovingTheICloudVaultLeavesTheOthers() async throws {
        let store = try await TestVault.unlockedStore()
        let (cloud, _, _) = try await store.addVault(kind: .icloud, name: "iCloud", passphrase: "cloud")
        XCTAssertNotNil(store.sync)
        await store.removeVault(cloud.id)
        XCTAssertNil(store.sync)
        XCTAssertEqual(store.vaults.map { $0.entry.kind }, [.local])
        XCTAssertNotNil(store.beginICloudJoin(), "it can be joined again")
    }

    /// Spec §5: a backup of a registered vault asks Replace or Keep Both.
    func testABackupOfARegisteredVaultClashesAndCanBeKeptBeside() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let halo = try XCTUnwrap(store.vaults.first)
        let backup = try await store.exportBackup(vault: halo.id)
        guard case .clash(let existing) = try await store.addBackup(from: backup) else {
            return XCTFail("expected a clash")
        }
        XCTAssertTrue(existing === halo)
        guard case .added(let copy) = try await store.addBackup(from: backup, keepBoth: true) else {
            return XCTFail("expected an added vault")
        }
        XCTAssertNotEqual(copy.id, halo.id)
        XCTAssertEqual(copy.entry.kind, .local)
        XCTAssertEqual(copy.phase, .locked)
        let ok = await store.unlockWithPassphrase("first", vault: copy.id)
        XCTAssertTrue(ok)
    }
```

- [ ] **Step 2: Run them to see them fail.** Expected: compile errors (`createAnotherVault`, `renameVault`, `removeVault`, `addBackup(from:)`).

- [ ] **Step 3: `AppStore` flows.** In `app/Halo/Core/AppStore.swift`, after `abandonICloudJoin()`:

```swift
    /// New Local Vault… or a new iCloud vault (Join found none) beside the others. Returns
    /// its Recovery Key, or nil with `message` set. An iCloud vault then turns sync on.
    func createAnotherVault(kind: VaultKind, name: String, passphrase: String) async -> String? {
        guard !busy else { return nil }
        busy = true
        defer { busy = false }
        do {
            let (vault, code, saved) = try await addVault(kind: kind, name: name, passphrase: passphrase)
            message = saved ? nil : Self.biometricsUnavailable
            if let sync = vault.sync { Task { await sync.turnOn() } }
            return code
        } catch {
            message = presentableMessage(error)
            return nil
        }
    }

    /// Restore Backup… beside other vaults: adds it as a new Local vault, or reports the
    /// vault it shares an id with, so the person picks Replace or Keep Both.
    func addBackup(from url: URL, keepBoth: Bool = false) async throws -> BackupAddition {
        try await withLocalCopy(of: url) { path in try await self.addBackup(at: path, keepBoth: keepBoth) }
    }

    /// Renames a vault: the encrypted name when it's unlocked, and the sidebar's copy.
    func renameVault(_ id: String, to name: String) {
        guard let registry, let vault = vault(id) else { return }
        do {
            try registry.rename(id: id, name: name)
            refreshEntries()
        } catch {
            vault.message = presentableMessage(error)
        }
    }

    /// Removes a vault from this device: its tabs close, its sync stops, and its folder and
    /// Keychain item go. An iCloud vault's data stays in iCloud and can be joined again.
    func removeVault(_ id: String) async {
        guard let vault = vault(id) else { return }
        await vault.sync?.shutDown()
        forget(vault, deleteData: true)
    }
```

  and in the private section:

```swift
    /// Reads names and order back from the registry.
    private func refreshEntries() {
        guard let registry else { return }
        for entry in registry.vaults() { vault(entry.id)?.updateEntry(entry) }
    }

    /// An unlocked vault's encrypted name wins over the sidebar's copy (a rename on another
    /// device, or the iCloud vault just joined).
    private func adoptName(of vault: VaultStore) {
        guard let registry, let core = vault.core,
              let name = (try? core.vaultName()) ?? nil, name != vault.name else { return }
        try? registry.setCachedName(id: vault.id, name: name)
        refreshEntries()
    }
```

  In `makeVault`, the library callback also adopts the name:

```diff
-        vault.onLibrary = { [weak self] library in self?.sessions?.restoreIfNeeded(library: library) }
+        vault.onLibrary = { [weak self, weak vault] library in
+            guard let self else { return }
+            if let vault { self.adoptName(of: vault) }
+            self.sessions?.restoreIfNeeded(library: library)
+        }
```

  In `app/Halo/Sync/SyncController.swift`, after `abandonJoin()`:

```swift
    /// The vault is leaving this device: the driver stops and nothing more is fetched or
    /// sent. Nothing in iCloud changes.
    func shutDown() async {
        restoring = true
        driverGeneration = UUID()
        let old = driver
        driver = nil
        await old?.stop()
        refresh()
    }
```

- [ ] **Step 4: Creation that asks for a name.** In `app/Halo/Vault/CreateVaultFlow.swift`:

```diff
 struct CreateVaultFlow: View {
     @Environment(AppStore.self) private var store
     /// `.icloud` when Join found no vault in iCloud: the new vault is the iCloud one.
     var kind: VaultKind = .local
+    /// New Local Vault… asks for a name; Welcome's first vault is "Halo".
+    var asksName = false
     var onCancel: () -> Void
+    /// Creates beside other vaults (name, passphrase); nil creates Welcome's first vault.
+    var onCreate: ((String, String) async -> Void)?
+    @State private var name = ""
     @State private var passphrase = ""
     @State private var confirmation = ""
 
+    private var trimmedName: String { name.trimmingCharacters(in: .whitespaces) }
+
     private var canCreate: Bool {
-        !passphrase.isEmpty && passphrase == confirmation && !store.busy
+        !passphrase.isEmpty && passphrase == confirmation && !store.busy && (!asksName || !trimmedName.isEmpty)
     }
 
     var body: some View {
         Form {
+            if asksName {
+                Section("Name") {
+                    TextField("Vault name", text: $name)
+                        .accessibilityIdentifier("vaultName")
+                }
+            }
             Section {
@@
                 Button {
-                    Task { await store.createVault(passphrase: passphrase, kind: kind) }
+                    Task {
+                        if let onCreate {
+                            await onCreate(trimmedName, passphrase)
+                        } else {
+                            await store.createVault(passphrase: passphrase, kind: kind)
+                        }
+                    }
                 } label: {
```

- [ ] **Step 5: The sheets.** Create `app/Halo/Sidebar/VaultSheets.swift`:

```swift
import SwiftUI

/// The sidebar's "+" for vaults: New Local Vault…, Join iCloud Vault… (only while there is
/// no iCloud vault) and Restore Backup… (Replace or Keep Both when it clashes).
struct AddVaultMenu: View {
    @Environment(AppStore.self) private var store
    @State private var creating = false
    @State private var joining: VaultStore?
    @State private var picking = false
    @State private var clash: (url: URL, existing: VaultStore)?
    @State private var error: String?

    var body: some View {
        Menu {
            Button("New Local Vault…", systemImage: "internaldrive") { creating = true }
                .accessibilityIdentifier("newLocalVault")
            if store.sync == nil, store.cloudAvailable {
                Button("Join iCloud Vault…", systemImage: "icloud.and.arrow.down") {
                    joining = store.beginICloudJoin()
                }
                .accessibilityIdentifier("joinICloudVault")
            }
            Button("Restore Backup…", systemImage: "clock.arrow.circlepath") { picking = true }
                .accessibilityIdentifier("restoreBackupAsVault")
        } label: {
            Label("Add Vault", systemImage: "plus.rectangle.on.folder")
        }
        .accessibilityIdentifier("addVaultMenu")
        .sheet(isPresented: $creating) { NewVaultSheet() }
        .sheet(item: $joining) { JoinICloudVaultSheet(vault: $0) }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.data]) { result in
            switch result {
            case .success(let url): add(url)
            case .failure(let failure): error = presentableMessage(failure)
            }
        }
        .confirmationDialog(
            "This backup is of \(clash?.existing.name ?? "a vault on this device").",
            isPresented: .init(get: { clash != nil }, set: { if !$0 { clash = nil } }),
            titleVisibility: .visible, presenting: clash
        ) { clash in
            Button("Replace \(clash.existing.name)", role: .destructive) {
                Task {
                    do { try await store.restoreBackup(from: clash.url, into: clash.existing.id) }
                    catch { self.error = presentableMessage(error) }
                }
            }
            Button("Keep Both") {
                Task {
                    do { _ = try await store.addBackup(from: clash.url, keepBoth: true) }
                    catch { self.error = presentableMessage(error) }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Keep Both adds it as a new Local vault. Replace: " + BackupRestoreConfirmation.warning)
        }
        .alert("Couldn't add the vault", isPresented: .init(get: { error != nil }, set: { if !$0 { error = nil } })) {
            Button("OK") { error = nil }
        } message: {
            Text(error ?? "")
        }
    }

    private func add(_ url: URL) {
        Task {
            do {
                if case .clash(let existing) = try await store.addBackup(from: url) { clash = (url, existing) }
            } catch {
                self.error = presentableMessage(error)
            }
        }
    }
}

/// New Local Vault…: name, passphrase, then its Recovery Key (auto-lock waits for it).
struct NewVaultSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var code: String?

    var body: some View {
        NavigationStack {
            Group {
                if let code {
                    ScrollView {
                        RecoveryKeyConfirmation(code: code, notice: store.message) { dismiss() }
                            .frame(maxWidth: .infinity)
                    }
                } else {
                    CreateVaultFlow(asksName: true, onCancel: { dismiss() }) { name, passphrase in
                        code = await store.createAnotherVault(kind: .local, name: name, passphrase: passphrase)
                    }
                }
            }
            .navigationTitle("New Local Vault")
        }
        .interactiveDismissDisabled(code != nil)
        .onChange(of: code) { _, code in if code != nil { store.raiseRecoveryKeyGate() } }
        .onDisappear { store.recoveryKeyGateShown = false }
    }
}

/// Join iCloud Vault… from the sidebar. It closes when iCloud's vault arrives (its section
/// then asks for the passphrase); when iCloud has none, it can create the iCloud vault.
struct JoinICloudVaultSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var creating = false
    @State private var code: String?

    var body: some View {
        NavigationStack {
            Group {
                if let code {
                    ScrollView {
                        RecoveryKeyConfirmation(code: code, notice: store.message) { dismiss() }
                            .frame(maxWidth: .infinity)
                    }
                } else if creating {
                    CreateVaultFlow(kind: .icloud, onCancel: leave) { _, passphrase in
                        code = await store.createAnotherVault(kind: .icloud, name: "iCloud", passphrase: passphrase)
                    }
                } else if let sync = vault.sync {
                    JoinVaultView(sync: sync, onCancel: leave, onCreate: { creating = true })
                }
            }
            .navigationTitle("iCloud Vault")
        }
        .interactiveDismissDisabled(true)
        .onChange(of: vault.phase) { _, phase in
            if phase == .locked, !creating, code == nil { dismiss() }
        }
        .onChange(of: code) { _, code in if code != nil { store.raiseRecoveryKeyGate() } }
        .onDisappear { store.recoveryKeyGateShown = false }
    }

    private func leave() {
        dismiss()
        Task { await store.abandonICloudJoin() }
    }
}

/// Remove from This Device…: a Local vault offers a backup and needs its name typed;
/// the iCloud vault only leaves this device.
struct RemoveVaultSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var typed = ""
    @State private var exported: BackupDocument?
    @State private var exporting = false
    @State private var error: String?

    private var confirmed: Bool { vault.isICloud || typed == vault.name }

    var body: some View {
        NavigationStack {
            Form {
                if vault.isICloud {
                    Text("\(vault.name) is removed from this device only. Its data stays in iCloud, and you can join it again.")
                } else {
                    Text("This deletes \(vault.name) and everything in it from this device. Export a backup first if you might need it.")
                    AsyncActionButton(title: "Export Backup…", identifier: "removeExportBackup",
                                      disabled: vault.core == nil, error: $error) {
                        exported = BackupDocument(url: try await store.exportBackup(vault: vault.id))
                        exporting = true
                    }
                    TextField("Type \(vault.name) to confirm", text: $typed)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("removeVaultName")
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Remove \(vault.name)?")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .destructiveAction) {
                    Button("Remove", role: .destructive) {
                        Task {
                            await store.removeVault(vault.id)
                            dismiss()
                        }
                    }
                    .disabled(!confirmed)
                    .accessibilityIdentifier("removeVaultConfirm")
                }
            }
            .fileExporter(
                isPresented: $exporting, document: exported, contentType: .data,
                defaultFilename: exported?.url.lastPathComponent
            ) { result in
                if case .failure(let failure) = result { error = presentableMessage(failure) }
            }
        }
    }
}
```

  `ToolbarItemPlacement.destructiveAction` is iOS/macOS 26-era API on both; if it isn't available, use `.confirmationAction`.

- [ ] **Step 6: The header's menu, and Remove on failed and unset vaults.** In `app/Halo/Sidebar/VaultSection.swift`'s `VaultHeader`:

```diff
 struct VaultHeader: View {
     @Environment(AppStore.self) private var store
     let vault: VaultStore
+    @State private var renaming = false
+    @State private var newName = ""
+    @State private var removing = false
@@
         .dropDestination(for: String.self) { items, _ in
             guard let moved = items.first(where: { $0.hasPrefix("halo-vault:") }) else { return false }
             store.moveVault(String(moved.dropFirst("halo-vault:".count)), before: vault.id)
             return true
         }
+        .contextMenu {
+            Button("Rename…", systemImage: "pencil") {
+                newName = vault.name
+                renaming = true
+            }
+            .accessibilityIdentifier("renameVault")
+            Divider()
+            Button("Remove from This Device…", systemImage: "trash", role: .destructive) { removing = true }
+                .accessibilityIdentifier("removeVault")
+        }
+        .alert("Rename Vault", isPresented: $renaming) {
+            TextField("Name", text: $newName).accessibilityIdentifier("renameVaultField")
+            Button("Rename") { store.renameVault(vault.id, to: newName) }
+            Button("Cancel", role: .cancel) {}
+        }
+        .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
     }
 }
```

  In `FailedVaultRow`:

```diff
     let message: String
     @State private var error: String?
+    @State private var removing = false
@@
             if vault.recoverable {
                 RestoreBackupButton(error: $error, vault: vault.id, title: "Recover from Backup…")
                     .buttonStyle(.borderless)
             }
+            Button("Remove…") { removing = true }
+                .buttonStyle(.borderless)
+                .accessibilityIdentifier("removeFailedVault-\(vault.name)")
             if let error { Text(error).font(.caption).foregroundStyle(.red) }
         }
+        .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
     }
```

  In `VaultSection`'s `.noVault` case:

```diff
             case .noVault:
-                Label("Not set up", systemImage: "questionmark.folder")
-                    .foregroundStyle(.secondary)
+                HStack {
+                    Label("Not set up", systemImage: "questionmark.folder").foregroundStyle(.secondary)
+                    Spacer()
+                    Button("Remove") { Task { await store.removeVault(vault.id) } }
+                        .buttonStyle(.borderless)
+                }
```

- [ ] **Step 7: Where "+" lives.** In `app/Halo/Sidebar/SidebarView.swift`'s `SidebarFooter`:

```diff
     var body: some View {
-        if let sync = store.sync {
-            SyncFooter(sync: sync) { library.sheet = .settings }
-        }
+        VStack(spacing: 0) {
+            HStack {
+                AddVaultMenu()
+                    .labelStyle(.iconOnly)
+                    .menuIndicator(.hidden)
+                    .buttonStyle(.borderless)
+                    .fixedSize()
+                Spacer()
+            }
+            .padding(.horizontal, 12)
+            .padding(.vertical, 6)
+            if let sync = store.sync {
+                SyncFooter(sync: sync) { library.sheet = .settings }
+            }
+        }
     }
```

  On iPhone the root list ends with it. In `app/Halo/Sidebar/CompactListView.swift`:

```diff
             } else {
                 ForEach(store.vaults) { vault in
                     VaultSection(vault: vault, navigates: true)
                 }
+                Section { AddVaultMenu() }
             }
```

- [ ] **Step 8: Run the gate.** Expected: the new tests pass. Then the iPhone UI tests: `VaultFlowTests` and `SyncFlowTests` still pass.

- [ ] **Step 9: Commit.**

```bash
git add -A app/Halo app/HaloTests
git commit -m "$(cat <<'EOF'
feat(app): add, rename, remove and restore vaults beside each other

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```

---

### Task 6: Copy and move between vaults; Settings per vault

**Files:**
- Modify: `app/Halo/Core/AppStore.swift`, `app/Halo/Sidebar/NodeRows.swift` (`NodeActions`), `app/Halo/Sidebar/SidebarView.swift` (`NodeTreeRow`), `app/Halo/Sidebar/VaultSection.swift` (`VaultHeader`), `app/Halo/Settings/SettingsView.swift`, `app/Halo/Settings/BackupViews.swift`
- Modify tests: `app/HaloTests/VaultStoreTests.swift`

**Interfaces:**
- Produces: `AppStore.transfer(_:from:to:parent:copy:) async`, `drop(_:into:parent:copy:) -> Bool`, `settingsVaultId`; `DropModifiers.optionHeld`; Move to Vault ▸ / Copy to Vault ▸; Vault Settings…; `SettingsView`'s vault picker; `ChangePassphraseView(vaultId:)`, `RegenerateRecoveryView(vaultId:)`, `BackupSection(vaultId:)`.
- Consumes: I1's `copyNodes(from:nodeIds:to:toParent:) -> [String]` and `moveNodes(…) -> MoveOutcome { newIds, sourceTrashed }`.

- [ ] **Step 1: Write the failing tests.** Append to `VaultStoreTests`:

```swift
    func testCopyingAFolderLeavesTheSourceAndAddsItToTheTarget() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        _ = try XCTUnwrap(source.newComputer(name: "beta", address: "192.0.2.2", protocols: [.ssh], parent: kit))
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: true)
        XCTAssertEqual(source.children(of: nil).map(\.name), ["Kit"])
        let target = try XCTUnwrap(work.library)
        let copied = try XCTUnwrap(target.children(of: nil).first { $0.name == "Kit" })
        XCTAssertNotEqual(copied.id, kit, "fresh ids")
        XCTAssertEqual(target.children(of: copied.id).map(\.name), ["beta"])
    }

    func testMovingTrashesTheSource() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: false)
        XCTAssertTrue(source.children(of: nil).isEmpty)
        XCTAssertEqual(source.trash().map(\.name), ["Kit"], "restorable from the source's Trash")
        XCTAssertEqual(work.library?.children(of: nil).map(\.name), ["Kit"])
        XCTAssertNil(source.message)
    }

    func testALockedTargetIsRefused() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        work.lock()
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: false)
        XCTAssertEqual(source.message, "Unlock Work first.")
        XCTAssertEqual(source.children(of: nil).map(\.name), ["Kit"])
    }

    func testDroppingNodesFromAnotherVaultMovesThem() async throws {
        let (store, halo, work) = try await twoVaults()
        let kit = try XCTUnwrap(halo.library?.newFolder(name: "Kit", parent: nil))
        XCTAssertTrue(store.drop([NodeDrag(vault: halo.id, node: kit)], into: work.id, parent: nil, copy: false))
        for _ in 0..<50 where work.library?.children(of: nil).isEmpty ?? true {
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertEqual(work.library?.children(of: nil).map(\.name), ["Kit"])
    }

    func testSettingsActOnTheChosenVault() async throws {
        let (store, halo, work) = try await twoVaults()
        try await store.changePassphrase(old: "second", new: "changed", vault: work.id)
        store.lock()
        let old = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertFalse(old)
        let new = await store.unlockWithPassphrase("changed", vault: work.id)
        XCTAssertTrue(new)
        let untouched = await store.unlockWithPassphrase("first", vault: halo.id)
        XCTAssertTrue(untouched)
    }
```

- [ ] **Step 2: Run them to see them fail.** Expected: compile errors (`transfer`, `drop`).

- [ ] **Step 3: Transfers in `AppStore`.** In `app/Halo/Core/AppStore.swift`:

```diff
     var unlockTargetId: String?
+    /// The vault Settings opens on (Vault Settings… sets it).
+    var settingsVaultId: String?
```

  and after `removeVault(_:)`:

```swift
    // MARK: Copy and move between vaults (spec §3.5, §4.3)

    /// Copies or moves nodes (with their descendants) into vault `target` under `parent`
    /// (nil: top level). Both vaults must be unlocked. A move trashes the originals only
    /// after the copy committed (restorable from the source's Trash).
    func transfer(_ nodes: [String], from source: String, to target: String, parent: String?, copy: Bool) async {
        guard let registry, source != target, !nodes.isEmpty,
              let from = vault(source), let to = vault(target) else { return }
        guard to.phase == .unlocked else {
            from.library?.message = "Unlock \(to.name) first."
            return
        }
        guard from.phase == .unlocked else {
            to.library?.message = "Unlock \(from.name) first."
            return
        }
        do {
            if copy {
                _ = try await Task.detached {
                    try registry.copyNodes(from: source, nodeIds: nodes, to: target, toParent: parent)
                }.value
            } else {
                let outcome = try await Task.detached {
                    try registry.moveNodes(from: source, nodeIds: nodes, to: target, toParent: parent)
                }.value
                if !outcome.sourceTrashed {
                    from.library?.message = "Copied to \(to.name), but the originals couldn't be moved to Trash."
                }
            }
        } catch {
            from.library?.message = presentableMessage(error)
        }
        // Both trees changed; refresh even if a core's listener stayed quiet.
        let changed = ChangeSet(nodes: [], structure: true, credentials: true, vault: false)
        from.library?.apply(changed)
        to.library?.apply(changed)
        if let parent { to.library?.expandedFolders.insert(parent) }
        workspace.collapsed.remove(target)
    }

    /// Sidebar nodes dropped onto `parent` in vault `target`: nodes of that vault move
    /// within it; others move between vaults, or copy with `copy` (⌥ on the Mac).
    func drop(_ drags: [NodeDrag], into target: String, parent: String?, copy: Bool) -> Bool {
        guard !drags.isEmpty else { return false }
        let here = drags.filter { $0.vault == target }.map(\.node)
        if !here.isEmpty, let library = vault(target)?.library { library.move(here, into: parent) }
        let away = Dictionary(grouping: drags.filter { $0.vault != target }, by: \.vault)
        for (source, nodes) in away {
            let ids = nodes.map(\.node)
            Task { await transfer(ids, from: source, to: target, parent: parent, copy: copy) }
        }
        return true
    }
```

- [ ] **Step 4: Menus and drops.** In `app/Halo/Sidebar/NodeRows.swift`'s `NodeActions`:

```diff
 struct NodeActions: ViewModifier {
+    @Environment(AppStore.self) private var store
     @Environment(LibraryStore.self) private var library
@@
             Button("Move to…", systemImage: "folder") { library.sheet = .move(ids: [row.id]) }
+            let others = store.vaults.filter { $0.id != library.vaultId && $0.core != nil }
+            if !others.isEmpty {
+                Menu("Move to Vault", systemImage: "arrow.right.square") {
+                    ForEach(others) { vault in
+                        Button(vault.name) { transfer(to: vault, copy: false) }
+                            .disabled(vault.phase != .unlocked)
+                            .accessibilityIdentifier("moveToVault-\(vault.name)")
+                    }
+                }
+                Menu("Copy to Vault", systemImage: "doc.on.doc") {
+                    ForEach(others) { vault in
+                        Button(vault.name) { transfer(to: vault, copy: true) }
+                            .disabled(vault.phase != .unlocked)
+                            .accessibilityIdentifier("copyToVault-\(vault.name)")
+                    }
+                }
+            }
             Button(row.favorite ? "Remove from Favorites" : "Add to Favorites",
@@
         }
     }
+
+    private func transfer(to vault: VaultStore, copy: Bool) {
+        let ids = [row.id]
+        let source = library.vaultId
+        Task { await store.transfer(ids, from: source, to: vault.id, parent: nil, copy: copy) }
+    }
 }
+
+/// Whether a drop copies instead of moving: ⌥ held as it lands, on the Mac. iPad and
+/// iPhone use Copy to Vault ▸.
+enum DropModifiers {
+    @MainActor static var optionHeld: Bool {
+        #if os(macOS)
+        NSEvent.modifierFlags.contains(.option)
+        #else
+        false
+        #endif
+    }
+}
```

  In `app/Halo/Sidebar/SidebarView.swift`'s `NodeTreeRow`, a folder takes nodes from any vault:

```diff
 struct NodeTreeRow: View {
     @Environment(LibraryStore.self) private var library
+    @Environment(AppStore.self) private var store
@@
             .dropDestination(for: String.self) { items, _ in
                 guard row.isFolder else { return false }
-                // Other vaults' nodes are refused until Task 6 moves them across.
-                let ids = NodeDrag.parse(items).filter { $0.vault == library.vaultId && $0.node != row.id }.map(\.node)
-                guard !ids.isEmpty else { return false }
-                library.move(ids, into: row.id)
-                return true
+                let drags = NodeDrag.parse(items).filter { $0.node != row.id }
+                return store.drop(drags, into: library.vaultId, parent: row.id, copy: DropModifiers.optionHeld)
             }
```

  In `app/Halo/Sidebar/VaultSection.swift`'s `VaultHeader`, a header takes nodes to its vault's top level, and the menu gains Vault Settings…:

```diff
         .dropDestination(for: String.self) { items, _ in
-            guard let moved = items.first(where: { $0.hasPrefix("halo-vault:") }) else { return false }
-            store.moveVault(String(moved.dropFirst("halo-vault:".count)), before: vault.id)
-            return true
+            if let moved = items.first(where: { $0.hasPrefix("halo-vault:") }) {
+                store.moveVault(String(moved.dropFirst("halo-vault:".count)), before: vault.id)
+                return true
+            }
+            return store.drop(NodeDrag.parse(items), into: vault.id, parent: nil, copy: DropModifiers.optionHeld)
         }
         .contextMenu {
             Button("Rename…", systemImage: "pencil") {
                 newName = vault.name
                 renaming = true
             }
             .accessibilityIdentifier("renameVault")
+            Button("Vault Settings…", systemImage: "gearshape") {
+                store.settingsVaultId = vault.id
+                (vault.library ?? store.library)?.sheet = .settings
+            }
+            .accessibilityIdentifier("vaultSettings")
             Divider()
```

- [ ] **Step 5: Settings per vault.** In `app/Halo/Settings/SettingsView.swift`:

```diff
 struct SettingsView: View {
     @Environment(AppStore.self) private var store
     @Environment(\.dismiss) private var dismiss
     @State private var autoLock = 300
+    /// The vault the passphrase, diagnostics and backup sections act on.
+    @State private var vaultId: String?
     @State private var quarantineURL: URL?
@@
+    private var vault: VaultStore? { store.vault(vaultId) }
+    private var vaultUnlocked: Bool { vault?.phase == .unlocked }
+
     var body: some View {
         NavigationStack {
             Form {
                 Section("Security") {
                     Picker("Auto-lock", selection: $autoLock) {
                         ForEach(AutoLock.choices.filter(isAvailable), id: \.self) { Text(label(for: $0)).tag($0) }
                     }
                     .accessibilityIdentifier("autoLockPicker")
-                    NavigationLink("Change Passphrase") { ChangePassphraseView() }
+                }
+                Section(store.vaults.count > 1 ? "Vault" : "Passphrase") {
+                    if store.vaults.count > 1 {
+                        Picker("Vault", selection: $vaultId) {
+                            ForEach(store.vaults.filter { $0.core != nil }) { Text($0.name).tag(Optional($0.id)) }
+                        }
+                        .accessibilityIdentifier("settingsVaultPicker")
+                    }
+                    NavigationLink("Change Passphrase") { ChangePassphraseView(vaultId: vaultId) }
+                        .disabled(!vaultUnlocked)
                         .accessibilityIdentifier("changePassphrase")
-                    NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView() }
+                    NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView(vaultId: vaultId) }
+                        .disabled(!vaultUnlocked)
                         .accessibilityIdentifier("regenerateRecovery")
                 }
@@
                 Section("Diagnostics") {
-                    LabeledContent("Unreadable items", value: "\(store.status.quarantined)")
+                    LabeledContent("Unreadable items", value: "\(vault?.status.quarantined ?? 0)")
                     if let quarantineURL {
                         ShareLink("Share unreadable items", item: quarantineURL)
                     } else {
-                        Button("Export Unreadable Items…") { run { quarantineURL = try store.exportQuarantine() } }
-                            .disabled(store.status.quarantined == 0)
+                        Button("Export Unreadable Items…") {
+                            run { quarantineURL = try store.exportQuarantine(vault: vaultId) }
+                        }
+                            .disabled((vault?.status.quarantined ?? 0) == 0)
                             .accessibilityIdentifier("exportQuarantine")
                     }
@@
-                BackupSection()
+                BackupSection(vaultId: vaultId)
                 if let error { Text(error).foregroundStyle(.red) }
@@
-            .onAppear { autoLock = store.autoLock.timeoutSeconds }
+            .onAppear {
+                autoLock = store.autoLock.timeoutSeconds
+                vaultId = store.settingsVaultId ?? store.focusedVault?.id ?? store.vaults.first?.id
+                store.settingsVaultId = nil
+            }
+            .onChange(of: vaultId) { quarantineURL = nil }
             .onChange(of: autoLock) { _, new in store.autoLock.timeoutSeconds = new }
```

  and in the same file:

```diff
 struct ChangePassphraseView: View {
     @Environment(AppStore.self) private var store
     @Environment(\.dismiss) private var dismiss
+    var vaultId: String?
@@
                 if useRecoveryKey {
-                    try await store.resetPassphrase(recoveryCode: old, new: new)
+                    try await store.resetPassphrase(recoveryCode: old, new: new, vault: vaultId)
                 } else {
-                    try await store.changePassphrase(old: old, new: new)
+                    try await store.changePassphrase(old: old, new: new, vault: vaultId)
                 }
@@
 struct RegenerateRecoveryView: View {
     @Environment(AppStore.self) private var store
     @Environment(\.dismiss) private var dismiss
+    var vaultId: String?
@@
-                    guard let newCode = try await store.regenerateRecoveryKeyBehindGate(passphrase: passphrase)
+                    guard let newCode = try await store.regenerateRecoveryKeyBehindGate(passphrase: passphrase,
+                                                                                         vault: vaultId)
                     else { return }
```

  In `app/Halo/Settings/BackupViews.swift`'s `BackupSection`:

```diff
 struct BackupSection: View {
     @Environment(AppStore.self) private var store
+    var vaultId: String?
     @State private var exported: BackupDocument?
@@
             AsyncActionButton(title: "Export Backup…", identifier: "exportBackup", error: $error) {
-                exported = BackupDocument(url: try await store.exportBackup())
+                exported = BackupDocument(url: try await store.exportBackup(vault: vaultId))
                 exporting = true
             }
-            RestoreBackupButton(error: $error)
+            RestoreBackupButton(error: $error, vault: vaultId)
@@
-        .onAppear { snapshots = store.snapshots() }
+        .onAppear { snapshots = store.snapshots(vault: vaultId) }
+        .onChange(of: vaultId) { snapshots = store.snapshots(vault: vaultId) }
@@
                 Task {
-                    do { try await store.restoreBackup(from: URL(filePath: snapshot.path)) }
+                    do { try await store.restoreBackup(from: URL(filePath: snapshot.path), into: vaultId) }
                     catch { self.error = presentableMessage(error) }
                 }
```

  The Sync section stays the iCloud vault's (`store.sync`), and Security stays app-wide.

- [ ] **Step 6: Run the gate.** Expected: the transfer and Settings tests pass. If `testDroppingNodesFromAnotherVaultMovesThem` sees nothing within 5 s, the target core isn't notifying: `transfer` already refreshes both libraries, so check the `Task` in `drop` runs (it's on the main actor).

- [ ] **Step 7: Commit.**

```bash
git add -A app/Halo app/HaloTests
git commit -m "$(cat <<'EOF'
feat(app): copy and move between vaults, and Settings per vault

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```

---

### Task 7: UI test, manual checklist and the spec's record

**Files:**
- Modify: `app/HaloUITests/UITestSupport.swift`
- Create: `app/HaloUITests/MultipleVaultsFlowTests.swift`, `docs/superpowers/2026-11-07-multiple-vaults-manual-checklist.md`
- Modify: `docs/superpowers/specs/2026-11-07-halo-multiple-vaults-design.md`

- [ ] **Step 1: UI test helpers.** Add to the `XCUIApplication` extension in `app/HaloUITests/UITestSupport.swift`:

```swift
    /// The root list's New Local Vault…: name, passphrase, then its Recovery Key.
    func addVault(_ name: String, passphrase: String) {
        let menu = element("addVaultMenu")
        menu.scrollIntoView(in: self)
        menu.tap()
        element("newLocalVault").tap()
        let field = textFields["vaultName"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(name)
        let pass = secureTextFields["passphrase"]
        pass.tap(); pass.typeText(passphrase)
        let confirm = secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText(passphrase)
        buttons["create"].tap()
        let code = staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let lastGroup = String(code.text.split(separator: "-").last ?? "")
        let typed = textFields["lastGroup"]
        typed.tap(); typed.typeText(lastGroup)
        buttons["continue"].tap()
        XCTAssertTrue(code.waitForNonExistence(timeout: 5))
    }

    /// Add ▸ New Computer in ▸ `vault`.
    func addComputer(_ name: String, address: String, in vault: String) {
        element("addMenu").tap()
        element("newComputerIn").tap()
        let item = element("newComputerIn-\(vault)")
        if item.waitForExistence(timeout: 2) { item.tap() } else { buttons[vault].firstMatch.tap() }
        let n = textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = textFields["newComputerAddress"]
        a.tap(); a.typeText(address)
        buttons["createComputer"].tap()
    }

    /// A locked vault's section: Unlock with Passphrase….
    func unlockVault(_ name: String, passphrase: String) {
        let button = buttons["unlockVault-\(name)"]
        button.scrollIntoView(in: self)
        XCTAssertTrue(button.waitForExistence(timeout: 10))
        button.tap()
        let field = secureTextFields["vaultPassphrase"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(passphrase)
        buttons["vaultUnlockSubmit"].tap()
        XCTAssertTrue(field.waitForNonExistence(timeout: 20))
    }
```

- [ ] **Step 2: The flow.** Create `app/HaloUITests/MultipleVaultsFlowTests.swift`:

```swift
import XCTest

/// Spec §7: a second vault beside the first, sessions from both, a folder copied across,
/// then a relaunch where each vault unlocks and its tabs come back. Test builds have no
/// iCloud container, so both vaults are Local.
final class MultipleVaultsFlowTests: XCTestCase {
    #if os(iOS)
    @MainActor
    func testTwoVaultsCopyAFolderAndTabsComeBackAfterARelaunch() throws {
        let dataName = "uitest-\(UUID().uuidString)"
        let app = XCUIApplication.freshUnlocked(dataName: dataName)

        // Halo: Kit ▸ beta, and alpha at the top. 192.0.2.x never answers, so no prompt appears.
        app.addFolder("Kit")
        app.buttons["node-Kit"].tap()
        app.addComputer("beta", address: "192.0.2.2")
        XCTAssertTrue(app.buttons["node-beta"].waitForExistence(timeout: 5))
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.addComputer("alpha", address: "192.0.2.1")
        XCTAssertTrue(app.buttons["node-alpha"].waitForExistence(timeout: 5))

        // Work, a second Local vault, with gamma.
        app.addVault("Work", passphrase: "work passphrase")
        XCTAssertTrue(app.element("vaultHeader-Work").waitForExistence(timeout: 10))
        app.addComputer("gamma", address: "192.0.2.3", in: "Work")
        XCTAssertTrue(app.buttons["node-gamma"].waitForExistence(timeout: 5))

        // Copy Kit into Work: a Kit in each vault.
        app.buttons["node-Kit"].firstMatch.press(forDuration: 1.0)
        app.buttons["Copy to Vault"].tap()
        let work = app.buttons["copyToVault-Work"]
        if work.waitForExistence(timeout: 2) { work.tap() } else { app.buttons["Work"].firstMatch.tap() }
        let kits = app.buttons.matching(identifier: "node-Kit")
        let copied = NSPredicate(format: "count == 2")
        XCTAssertEqual(XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: copied, object: kits)], timeout: 10),
                       .completed, app.debugDescription)

        // A session from each vault.
        app.buttons["node-alpha"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["tab-alpha"].waitForExistence(timeout: 10))
        app.buttons["backToTree"].tap()
        let gamma = app.buttons["node-gamma"]
        gamma.scrollIntoView(in: app)
        gamma.tap()
        XCTAssertTrue(app.descendants(matching: .any)["tab-gamma"].waitForExistence(timeout: 10))
        app.terminate()

        // Relaunch: the lock screen unlocks Halo (the first vault); Work unlocks from its section.
        let again = XCUIApplication.relaunchUnlocked(dataName: dataName)
        again.unlockVault("Work", passphrase: "work passphrase")
        XCTAssertEqual(again.buttons.matching(identifier: "node-Kit").count, 2)
        let pill = again.buttons["sessionsPill"]
        XCTAssertTrue(pill.waitForExistence(timeout: 10))
        pill.tap()
        let alphaTab = again.descendants(matching: .any)["tab-alpha"]
        let gammaTab = again.descendants(matching: .any)["tab-gamma"]
        XCTAssertTrue(alphaTab.waitForExistence(timeout: 10), again.debugDescription)
        XCTAssertTrue(gammaTab.exists)
        XCTAssertLessThan(alphaTab.frame.minX, gammaTab.frame.minX, "the tab order survives")
    }
    #endif
}
```

- [ ] **Step 3: Run it** after the app gate:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/MultipleVaultsFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

  Expected: 1 test passes. Then the whole `HaloUITests` run (Global Constraints). If the context menu's submenu drops the `copyToVault-Work` id, the label fallback finds it; if a Menu inside a context menu doesn't open on iOS at all, report it rather than replacing the menus.

- [ ] **Step 4: The checklist.** Create `docs/superpowers/2026-11-07-multiple-vaults-manual-checklist.md`, in the form of `docs/superpowers/2026-11-03-proxmox-manual-checklist.md` (title, spec line, what you need, "Tick each box…", numbered sections of `- [ ]` items). What you need: a Mac and an iPhone on one iCloud account, both running the build from `main` before I2 with iCloud sync on and several credentials, plus the I2 build. Sections:
  1. **Upgrade with sync on, both devices at once:** install the I2 build on the Mac and the iPhone together and open both; each shows one iCloud section named "Halo" with the same connections; one Face ID / Touch ID prompt unlocks it; open tabs from before come back; every credential still connects on both (the credential migration, spec §3.4); Settings ▸ Sync shows the same status as before; Keychain Access (Mac) shows `vault-key.<id>` and no `vault-key`.
  2. **A Local vault beside it:** New Local Vault… "Work" with its own passphrase and Recovery Key; Lock, then one prompt unlocks both; turning off the Work item (delete `vault-key.<work id>` in Keychain Access) leaves only Work locked with Unlock with Passphrase…, which then saves the key again.
  3. **Sidebar:** headers show cloud and device icons and iCloud's sync status; collapse and expand; drag Work above Halo, quit and reopen: the order stays; Favorites, Unfiled and Trash are per vault; search finds names in both, grouped by vault; New Computer in ▸ Work.
  4. **Copy and move:** drag a folder from Halo onto Work's header: it moves, and Halo's Trash has it (restore it); ⌥-drag copies; Copy to Vault ▸ / Move to Vault ▸ on iPhone; a copied computer connects with its inherited credential and port, and its host key isn't asked again; with Work locked, a move says "Unlock Work first."; the iPhone sees Halo's changes, never Work's.
  5. **Tabs:** tabs from both vaults; the tooltip (Mac) and the chip's menu (iPhone) name the vault; Lock with tabs open, unlock only Halo: Work's tabs keep their screens and Reconnect says "Unlock Work first."
  6. **Rename and Settings:** Rename… Halo on the Mac; the iPhone shows the new name after its next unlock; Vault Settings… opens on that vault; Change Passphrase, Export Backup and snapshots act on the picked vault only.
  7. **Restore:** Restore Backup… with a backup of Halo: Replace or Keep Both; Keep Both adds a Local vault that opens with the backup's passphrase.
  8. **Remove and re-join iCloud:** Remove from This Device… on the iCloud vault: it leaves the Mac, the iPhone still has it, iCloud keeps it; Join iCloud Vault… brings it back after its passphrase; remove Work (typed name, backup offered): its folder and Keychain item are gone.

- [ ] **Step 5: The spec's record.** Append to `docs/superpowers/specs/2026-11-07-halo-multiple-vaults-design.md`, after any section Plan I1 added (number it next; `## 9.` if I1 added none):

```markdown
## 9. Changes made while planning I2

- **`CoreStore` became `AppStore` and `VaultStore`,** with `AppStore` keeping the old surface for the focused vault (the one whose sheet is open, else the selection's, else the first unlocked one), so views changed type name only. The app phase is derived from the vaults; `.recoveryKey` stays the first vault's setup screen (Task 1).
- **A Local vault can't become the iCloud vault.** The Sync section belongs to the iCloud vault; with none, Settings shows iCloud's status only. An upgraded install with sync off is Local and loses "Turn on sync"; Join iCloud Vault… (creating it when iCloud has none, which turns sync on) and copying across replaces it (Tasks 1, 5).
- **The Keychain read checks which items exist first** (attributes only, no prompt), then evaluates `.deviceOwnerAuthentication` once ("Unlock Halo") and reads each item with that context. The old `vault-key` item is read in the same prompt and moved to the vault it opens; a passphrase unlock deletes it (Task 2).
- **`session-tabs.json` keeps camelCase keys** (`vaultId`); entries of vaults still locked stay in the file after the open tabs, and restored tabs take their old places among other vaults' tabs. A locked vault's tab keeps running; Reconnect says "Unlock *vault* first." (Task 3).
- **One selection, search and sheet for all vaults** (`Workspace`); drags carry `halo-node:<vault>:<node>`. Inside a vault's section, Favorites and Unfiled are disclosure rows (a list section can't hold sections) (Task 4).
- **The lock screen has a vault picker** when several vaults are locked (Task 4).
- **"Recover from Snapshot…" is "Recover from Backup…"**, a file picker, offered for a damaged header only; other open failures offer Remove… (Task 4).
- **Welcome names its first vault "Halo"**; New Local Vault… asks for a name (Task 5).
- **⌥-drag copies on the Mac only;** iPad and iPhone use Copy to Vault ▸. A move whose Trash step failed says "Copied to *vault*, but the originals couldn't be moved to Trash." (Task 6).
- **Settings has a vault picker** for passphrase, Recovery Key, diagnostics and backups; Security and Sessions stay app-wide. Credentials show the focused vault's (Task 6).
- **The UI test uses two Local vaults** (test builds have no iCloud container); the iCloud vault's part is in the unit tests and the manual checklist (Task 7).
```

  Add a bullet for each difference the tasks' ledgers recorded.

- [ ] **Step 6: Commit.**

```bash
git add app/HaloUITests docs/superpowers
git commit -m "$(cat <<'EOF'
test(app): two vaults, a copy and a relaunch; manual checklist and spec record for Plan I2

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
EOF
)"
```
