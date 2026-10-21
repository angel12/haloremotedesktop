# Halo App Shell — Plan B2: SwiftUI connection manager

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn the unlocked placeholder into a working local connection manager on Mac, iPad and iPhone. It covers:
- the sidebar tree, with drag and drop, reordering, search, Favorites, Unfiled and Trash;
- the data-driven inspector, with "↳ from …" origins and reset;
- the credentials manager;
- Settings: auto-lock, change passphrase, regenerate the Recovery Key, and exports;
- status banners;
- the app icons;
- UI tests for flows (2), (4) and (5).

**Architecture:**
- A new `@MainActor @Observable LibraryStore` wraps the `HaloCore` FFI object while the vault is unlocked. `CoreStore` creates it on unlock and drops it on lock.
- **Queries** call Rust synchronously; each takes a few milliseconds. Each query reads a `revision` counter, so SwiftUI re-renders whenever a `ChangeSet` arrives or a command succeeds. Nothing is cached in Swift except a write-only id→row map that menus use.
- **Commands** go through `perform`, which turns errors into a banner message.
- **Layout:**
  - Mac and iPad (regular width): a `NavigationSplitView` (sidebar · session placeholder) plus the system `.inspector`.
  - iPhone (compact): a `NavigationStack` drill-down whose node detail is the full-screen inspector form.

**Tech Stack:** SwiftUI (iOS/macOS 26, Swift 6 strict concurrency), the `halo-ffi` UniFFI bindings, XcodeGen, XCTest/XCUITest, and a Swift script (AppKit/CoreGraphics) for icons.

**Spec:** `docs/superpowers/specs/2026-10-21-halo-app-shell-design.md` (§5 change passphrase, §6.1–§6.3, §7 UI flows 2, 4 and 5).

**Depends on:** Plan B1 merged into `main`. B1's Rust API is the contract here.

**The source of truth for Swift names is `docs/superpowers/plans/2026-10-21-halo-ffi-swift-api.txt`**, written by B1's Task 8. Every Swift snippet below uses UniFFI's standard naming:
- methods and arguments, record fields and enum cases are lowerCamelCase;
- error cases keep their Rust names, for example `HaloError.Failed`.

If the API file disagrees, the API file wins. Adjust the call, record it in the task report, and keep the behaviour.

## Global Constraints

- **Builds:**
  - Bundle ID `com.spencermcguire.halord`, iOS/macOS 26.
  - Run `scripts/build-xcframework.sh` and then `xcodegen generate --spec app/project.yml` before building.
  - Automated macOS builds use `CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements`; simulator builds use `CODE_SIGNING_ALLOWED=NO`.
- **Per-task gate:** the app builds for macOS, and `xcodebuild test … -only-testing:HaloTests` passes on the iOS Simulator (iPhone 17 Pro). Tasks that touch UI tests also run `HaloUITests` on the simulator.
- **Concurrency:**
  - Swift 6 strict concurrency stays on.
  - Slow FFI calls run in `Task.detached`: `changePassphrase`, `regenerateRecoveryKey` and the existing unlock paths.
  - Every other FFI call is synchronous on the main actor.
- **Secrets:** never displayed or logged. Password and SSH-key fields are write-only, and editing a credential with a blank secret keeps the stored one.
- **Accessibility identifiers listed in a task are a contract with the UI tests.** Keep them exactly.
- Agents never use MCP or connector tools, and never push.

## Deviations from the spec

- **Diagnostics export** is a plain-text report (app version, OS and status counts). It has no log zip, because the app has no log capture yet. The report contains no addresses and no secrets.
- **Snapshots in Settings** show "Automatic snapshots arrive in a later update", as the spec already allows.
- **Icons:**
  - The asset catalog gets the iOS (full-bleed, opaque) and macOS (rounded tile, transparent) icons from a script.
  - An Icon Composer `.icon` with Liquid Glass layers is deferred, because the source is a single flattened artwork with no separate layers.
- **The credentials manager is a sheet on every platform.** There is no separate Mac window yet.
- **`VaultFlowTests`** now treats "unlocked" as the `lock` toolbar button existing, because the placeholder `unlockedTitle` text is gone.
- **Sidebar multi-select is deferred** (pending the user's agreement): no Mac/iPad multi-item drag, and no iPhone Edit-mode multi-select feeding Move to…. Every command acts on one node.
- **Banner Retry for retryable errors is deferred** (pending the user's agreement). The banner shows the message and the user repeats the action.
- **iPad multiple windows share one library selection and sheet state** (pending the user's agreement). On macOS, File ▸ New Window is replaced by New Computer (⌘N) and New Folder (⇧⌘N), so the Mac has one window.

---

### Task 1: `LibraryStore` and the main window shells

**Files:**
- Create: `app/Halo/Library/LibraryStore.swift`, `app/Halo/Library/Display.swift`, `app/Halo/Main/MainView.swift`, `app/Halo/Main/MainToolbar.swift`, `app/HaloTests/LibraryStoreTests.swift`
- Modify: `app/Halo/Core/CoreStore.swift`, `app/Halo/RootView.swift`
- Delete: `app/Halo/Platform/MainPlaceholderView.swift`

**Interfaces:**
- Produces:
  - `enum SidebarItem: Hashable { node(String), folder(String), endpoint(host: String, endpoint: String), trash }`, where `.folder` is used only for iPhone drill-down;
  - `enum MainSheet: Identifiable { newFolder(parent:), newComputer(parent:), rename(id:name:), move(ids:), credentials, settings }`;
  - `LibraryStore` with:
    - state: `revision`, `selection`, `searchText`, `sheet`, `message`, `credentials`;
    - queries: `children(of:)`, `favorites()`, `orphans()`, `trash()`, `isSearching`, `searchHits()`, `inspector(_:)`, `row(_:)`, `allFolders()`, `parentForNew()`;
    - tree commands: `newFolder(name:parent:)`, `newComputer(name:address:protocols:parent:)`, `rename(_:to:)`, `move(_:into:)`, `reorder(rows:from:to:parent:)`, `setFavorite(_:_:)`, `trash(_:)`, `restore(_:)`, `emptyTrash()`;
    - connection commands: `addEndpoint(host:protocol:)`, `removeEndpoint(host:endpoint:)`, `makeDefault(host:endpoint:)`;
    - inspector commands: `setField(_:key:input:)`, `setCredential(_:choice:)`;
    - credential commands: `refreshCredentials()`, `createCredential(_:) -> Bool`, `updateCredential(id:update:) -> Bool`, `deleteCredential(id:) -> Bool`;
    - `apply(_ change: ChangeSet)`.
  - `CoreStore.library: LibraryStore?`, non-nil exactly while `phase == .unlocked`.
  - `MainView(library:)` (regular or compact) and `MainToolbar`.
  - `ProtocolTag.title`, `ProtocolTag.symbol` and `ProtocolTag.all`; `FieldValue` accessors; `OriginModel.text`.

- [ ] **Step 1: Write the failing unit tests.** Create `app/HaloTests/LibraryStoreTests.swift`:
```swift
import XCTest
@testable import Halo

@MainActor
final class LibraryStoreTests: XCTestCase {
    private func unlockedLibrary() async throws -> (CoreStore, LibraryStore) {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
        let store = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        let library = try XCTUnwrap(store.library)
        return (store, library)
    }

    func testLibraryExistsOnlyWhileUnlocked() async throws {
        let (store, _) = try await unlockedLibrary()
        store.lock()
        XCTAssertNil(store.library)
    }

    func testCreateReorderAndParentForNew() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        _ = lib.newFolder(name: "B", parent: nil)
        _ = lib.newFolder(name: "C", parent: nil)
        var rows = lib.children(of: nil)
        XCTAssertEqual(rows.map(\.name), ["A", "B", "C"])
        lib.reorder(rows: rows, from: IndexSet(integer: 2), to: 0, parent: nil)
        rows = lib.children(of: nil)
        XCTAssertEqual(rows.map(\.name), ["C", "A", "B"])
        lib.selection = .node(a)
        XCTAssertEqual(lib.parentForNew(), a)
        let host = try XCTUnwrap(lib.newComputer(name: "db01", address: "10.99.4.21", protocols: [.ssh], parent: a))
        lib.selection = .node(host)
        _ = lib.children(of: a)
        XCTAssertEqual(lib.parentForNew(), a, "a computer's parent receives new items")
    }

    func testTrashClearsSelectionAndRestores() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        lib.selection = .node(a)
        lib.trash([a])
        XCTAssertNil(lib.selection)
        XCTAssertEqual(lib.trash().map(\.name), ["A"])
        lib.restore([a])
        XCTAssertEqual(lib.children(of: nil).map(\.name), ["A"])
    }

    func testErrorsBecomeMessages() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertNil(lib.newFolder(name: "   ", parent: nil))
        XCTAssertNotNil(lib.message)
    }

    func testCredentialsRefreshAfterCreate() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertTrue(lib.createCredential(CredentialInput(
            name: "root-key", username: "root", domain: nil,
            secret: .password(password: "pw"))))
        XCTAssertEqual(lib.credentials.map(\.name), ["root-key"])
    }
}
```

- [ ] **Step 2: Implement.**

`app/Halo/Library/Display.swift`:
```swift
import Foundation

extension ProtocolTag {
    static let all: [ProtocolTag] = [.rdp, .ssh, .vnc, .screenSharing]

    var title: String {
        switch self {
        case .rdp: "Remote Desktop"
        case .ssh: "SSH"
        case .vnc: "VNC"
        case .screenSharing: "Screen Sharing"
        }
    }

    var symbol: String {
        switch self {
        case .rdp: "pc"
        case .ssh: "terminal"
        case .vnc: "display"
        case .screenSharing: "macwindow"
        }
    }
}

extension FieldValue {
    var text: String { if case .text(let v) = self { v } else { "" } }
    var integer: Int64 { if case .integer(let v) = self { v } else { 0 } }
    var bool: Bool { if case .bool(let v) = self { v } else { false } }
    var choiceId: String { if case .choice(let id) = self { id } else { "" } }
    var tags: [String] { if case .tags(let v) = self { v } else { [] } }
}

extension OriginModel {
    /// "↳ from …" wording for an inherited value.
    var text: String {
        switch self {
        case .own: "Set here"
        case .host: "From this computer"
        case .folder(_, let name): "From \(name)"
        case .builtIn: "Halo default"
        }
    }
}

extension NodeRow {
    var isFolder: Bool { kind == .folder }
    var symbol: String { icon ?? (isFolder ? "folder" : "desktopcomputer") }
}
```
`app/Halo/Library/LibraryStore.swift`:
```swift
import Foundation
import Observation

enum SidebarItem: Hashable {
    case node(String)
    /// iPhone drill-down into a folder's children.
    case folder(String)
    case endpoint(host: String, endpoint: String)
    case trash
}

enum MainSheet: Identifiable {
    case newFolder(parent: String?)
    case newComputer(parent: String?)
    case rename(id: String, name: String)
    case move(ids: [String])
    case credentials
    case settings

    var id: String {
        switch self {
        case .newFolder(let p): "newFolder-\(p ?? "root")"
        case .newComputer(let p): "newComputer-\(p ?? "root")"
        case .rename(let id, _): "rename-\(id)"
        case .move(let ids): "move-\(ids.joined(separator: ","))"
        case .credentials: "credentials"
        case .settings: "settings"
        }
    }
}

/// The unlocked vault's contents for the UI. Queries call Rust synchronously and
/// read `revision`, so views refresh whenever the core reports a change.
@MainActor
@Observable
final class LibraryStore {
    @ObservationIgnored let core: HaloCore
    private(set) var revision = 0
    var selection: SidebarItem?
    var searchText = ""
    var sheet: MainSheet?
    /// The last command error, shown as a dismissible banner.
    var message: String?
    private(set) var credentials: [CredentialRow] = []
    /// Rows seen by queries, for menus that only have an id. Never drives rendering.
    @ObservationIgnored private var known: [String: NodeRow] = [:]

    init(core: HaloCore) {
        self.core = core
        refreshCredentials()
    }

    // MARK: Queries

    func children(of parent: String?) -> [NodeRow] {
        remember(query { try core.children(parent: parent) } ?? [])
    }

    func favorites() -> [NodeRow] { remember(query { try core.favorites() } ?? []) }
    func orphans() -> [NodeRow] { remember(query { try core.orphans() } ?? []) }
    func trash() -> [NodeRow] { remember(query { try core.trash() } ?? []) }

    var isSearching: Bool { !searchText.trimmingCharacters(in: .whitespaces).isEmpty }

    func searchHits() -> [SearchHit] {
        let hits = query { try core.search(text: searchText) } ?? []
        _ = remember(hits.map(\.row))
        return hits
    }

    func inspector(_ target: Target) -> InspectorModel? {
        query { try core.inspector(target: target) }
    }

    func row(_ id: String) -> NodeRow? {
        _ = revision
        return known[id]
    }

    /// Every live folder with its depth, for "Move to…".
    func allFolders() -> [(row: NodeRow, depth: Int)] {
        var out: [(NodeRow, Int)] = []
        func walk(_ parent: String?, _ depth: Int) {
            for row in children(of: parent) where row.isFolder {
                out.append((row, depth))
                walk(row.id, depth + 1)
            }
        }
        walk(nil, 0)
        return out
    }

    /// The folder new items go into, based on the selection.
    func parentForNew() -> String? {
        switch selection {
        case .node(let id), .folder(let id):
            guard let row = known[id] else { return nil }
            return row.isFolder ? row.id : row.parentId
        case .endpoint(let host, _):
            return known[host]?.parentId
        case .trash, nil:
            return nil
        }
    }

    // MARK: Tree commands

    @discardableResult
    func newFolder(name: String, parent: String?) -> String? {
        perform { try core.createFolder(parent: parent, name: name, position: .end) }
    }

    @discardableResult
    func newComputer(name: String, address: String, protocols: [ProtocolTag], parent: String?) -> String? {
        perform {
            try core.createHost(parent: parent, name: name, address: address, protocols: protocols, position: .end)
        }
    }

    func rename(_ id: String, to name: String) {
        perform { try core.rename(id: id, name: name) }
    }

    func move(_ ids: [String], into parent: String?) {
        perform { try core.moveNodes(ids: ids, parent: parent, position: .end) }
    }

    /// Applies a List `onMove` to Rust sort keys.
    func reorder(rows: [NodeRow], from: IndexSet, to: Int, parent: String?) {
        let ids = from.map { rows[$0].id }
        let position: Position = to < rows.count ? .before(id: rows[to].id) : .end
        if case .before(let anchor) = position, ids.contains(anchor) { return }
        perform { try core.moveNodes(ids: ids, parent: parent, position: position) }
    }

    func setFavorite(_ ids: [String], _ favorite: Bool) {
        perform { try core.setFavorite(ids: ids, favorite: favorite) }
    }

    func trash(_ ids: [String]) {
        guard perform({ try core.trashNodes(ids: ids) }) != nil else { return }
        switch selection {
        case .node(let id), .folder(let id):
            if ids.contains(id) { selection = nil }
        case .endpoint(let host, _):
            if ids.contains(host) { selection = nil }
        default:
            break
        }
    }

    func restore(_ ids: [String]) {
        perform { try core.restoreNodes(ids: ids) }
    }

    func emptyTrash() {
        perform { try core.emptyTrash() }
    }

    // MARK: Connections and inspector

    func addEndpoint(host: String, protocol tag: ProtocolTag) {
        perform { try core.addEndpoint(host: host, protocol: tag) }
    }

    func removeEndpoint(host: String, endpoint: String) {
        perform { try core.removeEndpoint(host: host, endpoint: endpoint) }
        if selection == .endpoint(host: host, endpoint: endpoint) { selection = .node(host) }
    }

    func makeDefault(host: String, endpoint: String) {
        perform { try core.setDefaultEndpoint(host: host, endpoint: endpoint) }
    }

    func setField(_ target: Target, key: String, input: FieldInput) {
        perform { try core.setField(target: target, key: key, value: input) }
    }

    func setCredential(_ target: Target, choice: CredChoice) {
        perform { try core.setCredential(target: target, choice: choice) }
    }

    // MARK: Credentials

    func refreshCredentials() {
        credentials = (try? core.credentials()) ?? []
    }

    func createCredential(_ input: CredentialInput) -> Bool {
        let ok = perform { try core.createCredential(input: input) } != nil
        refreshCredentials()
        return ok
    }

    func updateCredential(id: String, update: CredentialUpdate) -> Bool {
        let ok = perform { try core.updateCredential(id: id, update: update) } != nil
        refreshCredentials()
        return ok
    }

    func deleteCredential(id: String) -> Bool {
        let ok = perform { try core.deleteCredential(id: id) } != nil
        refreshCredentials()
        return ok
    }

    // MARK: Changes

    func apply(_ change: ChangeSet) {
        revision &+= 1
        if change.credentials || change.structure { refreshCredentials() }
    }

    // MARK: Private

    private func query<T>(_ body: () throws -> T) -> T? {
        _ = revision
        return try? body()
    }

    private func remember(_ rows: [NodeRow]) -> [NodeRow] {
        for row in rows { known[row.id] = row }
        return rows
    }

    @discardableResult
    private func perform<T>(_ body: () throws -> T) -> T? {
        do {
            let value = try body()
            message = nil
            revision &+= 1
            return value
        } catch {
            message = presentableMessage(error)
            return nil
        }
    }
}
```
`CoreStore.swift` changes:
- Add `private(set) var library: LibraryStore?` under `status`.
- Change the `phase` property's `didSet` to:
```swift
        didSet {
            if phase != oldValue { message = nil }
            syncLibrary()
        }
```
- In `apply(_:)`, make the first line `library?.apply(change)`, before the existing `guard change.vault, …`.
- Add to the private section:
```swift
    /// A library exists exactly while unlocked; locking drops every cached name.
    private func syncLibrary() {
        if phase == .unlocked {
            if library == nil, let core { library = LibraryStore(core: core) }
        } else {
            library = nil
        }
    }
```
`app/Halo/Main/MainToolbar.swift`:
```swift
import SwiftUI

/// Add, credentials, settings and lock, shared by both layouts.
struct MainToolbar: ToolbarContent {
    @Environment(CoreStore.self) private var store
    let library: LibraryStore

    var body: some ToolbarContent {
        ToolbarItemGroup(placement: .primaryAction) {
            Menu {
                Button("New Computer", systemImage: "desktopcomputer") {
                    library.sheet = .newComputer(parent: library.parentForNew())
                }
                .keyboardShortcut("n", modifiers: .command)
                .accessibilityIdentifier("newComputer")
                Button("New Folder", systemImage: "folder.badge.plus") {
                    library.sheet = .newFolder(parent: library.parentForNew())
                }
                .keyboardShortcut("n", modifiers: [.command, .shift])
                .accessibilityIdentifier("newFolder")
            } label: {
                Label("Add", systemImage: "plus")
            }
            .accessibilityIdentifier("addMenu")
            Button("Credentials", systemImage: "key") { library.sheet = .credentials }
                .accessibilityIdentifier("credentialsButton")
            Button("Settings", systemImage: "gearshape") { library.sheet = .settings }
                .accessibilityIdentifier("settingsButton")
            Button("Lock", systemImage: "lock") { store.lock() }
                .keyboardShortcut("l", modifiers: [.command, .control])
                .accessibilityIdentifier("lock")
        }
    }
}
```
`app/Halo/Main/MainView.swift` (the shells; Tasks 2–5 fill in `SidebarView`, `CompactListView`, `InspectorPane`, `SessionPlaceholderView`, `SheetHost` and so on, so stub each as `Text("…")` here and replace it later):
```swift
import SwiftUI

struct MainView: View {
    let library: LibraryStore
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    var body: some View {
        Group {
            #if os(iOS)
            if sizeClass == .compact { CompactMainView() } else { RegularMainView() }
            #else
            RegularMainView()
            #endif
        }
        .environment(library)
        .accessibilityIdentifier("mainView")
    }
}

struct RegularMainView: View {
    @Environment(LibraryStore.self) private var library
    @State private var showInspector = true

    var body: some View {
        @Bindable var library = library
        NavigationSplitView {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260)
        } detail: {
            SessionPlaceholderView(item: library.selection)
        }
        .inspector(isPresented: $showInspector) {
            InspectorPane(item: library.selection)
                .inspectorColumnWidth(min: 300, ideal: 340, max: 480)
        }
        .toolbar {
            MainToolbar(library: library)
            ToolbarItem {
                Button("Inspector", systemImage: "sidebar.right") { showInspector.toggle() }
                    .keyboardShortcut("i", modifiers: [.command, .option])
            }
        }
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
    }
}

struct CompactMainView: View {
    @Environment(LibraryStore.self) private var library

    var body: some View {
        @Bindable var library = library
        NavigationStack {
            CompactListView(parent: nil, title: "Halo")
                .navigationDestination(for: SidebarItem.self) { CompactDestination(item: $0) }
                .navigationDestination(for: Target.self) { InspectorView(target: $0) }
        }
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
    }
}
```
`RootView.swift`: replace `case .unlocked: MainPlaceholderView(onLock: { store.lock() })` with:
```swift
            case .unlocked:
                if let library = store.library { MainView(library: library) } else { ProgressView() }
```
Delete `MainPlaceholderView.swift`.

Update `VaultFlowTests`: replace both `app.staticTexts["unlockedTitle"].waitForExistence(...)` checks with `app.buttons["lock"].waitForExistence(...)`, keeping the same timeouts.

- [ ] **Step 3: Build and run the unit tests** (with stubs for the Task 2–5 views)

Run the gate commands from Global Constraints.
Expected: the macOS build succeeds and `HaloTests` passes, including `LibraryStoreTests`.

- [ ] **Step 4: Commit**
```bash
git add app/Halo app/HaloTests app/HaloUITests
git commit -m "feat(app): LibraryStore and the main window shells"
```

---

### Task 2: Sidebar, iPhone lists, sheets, Trash and banners

**Files:**
- Create: `app/Halo/Sidebar/SidebarView.swift`, `app/Halo/Sidebar/NodeRows.swift`, `app/Halo/Sidebar/CompactListView.swift`, `app/Halo/Sidebar/TrashView.swift`, `app/Halo/Sidebar/BannerSection.swift`, `app/Halo/Main/SheetHost.swift`, `app/Halo/Main/NodeSheets.swift`

**Interfaces:**
- Consumes `LibraryStore`, `SidebarItem`, `MainSheet` and `Display` (Task 1).
- Accessibility ids:

| Element | Id |
|---|---|
| Tree row | `node-<name>` |
| Search hit | `hit-<name>` |
| Trash row in the sidebar | `trashRow` |
| Restore button in Trash | `restore-<name>` |
| Empty Trash button | `emptyTrash` |
| New-folder sheet | `newFolderName`, `createFolder` |
| New-computer sheet | `newComputerName`, `newComputerAddress`, `protocol-<ssh\|rdp\|vnc\|screenSharing>`, `createComputer` |
| Rename sheet | `renameField`, `renameSave` |
| Move sheet | `moveTo-<folder name>`, `moveToRoot` |
| Folder info button (iPhone) | `folderInfo` |

- [ ] **Step 1: Implement.**

`app/Halo/Sidebar/NodeRows.swift`:
```swift
import SwiftUI

struct NodeLabel: View {
    let row: NodeRow

    var body: some View {
        Label {
            HStack {
                Text(row.name)
                if row.favorite { Image(systemName: "star.fill").font(.caption2).foregroundStyle(.yellow) }
                Spacer()
                if let address = row.address {
                    Text(address).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
            }
        } icon: {
            Image(systemName: row.symbol)
        }
        .accessibilityIdentifier("node-\(row.name)")
    }
}

struct EndpointLabel: View {
    let endpoint: EndpointRow

    var body: some View {
        Label(endpoint.label ?? endpoint.protocol.title, systemImage: endpoint.protocol.symbol)
            .badge(endpoint.isDefault ? Text("default") : nil)
    }
}

/// Context menu shared by the sidebar and iPhone lists.
struct NodeActions: ViewModifier {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow

    func body(content: Content) -> some View {
        content.contextMenu {
            if row.isFolder {
                Button("New Computer Here", systemImage: "desktopcomputer") { library.sheet = .newComputer(parent: row.id) }
                Button("New Folder Here", systemImage: "folder.badge.plus") { library.sheet = .newFolder(parent: row.id) }
                Divider()
            }
            Button("Rename…", systemImage: "pencil") { library.sheet = .rename(id: row.id, name: row.name) }
            Button("Move to…", systemImage: "folder") { library.sheet = .move(ids: [row.id]) }
            Button(row.favorite ? "Remove from Favorites" : "Add to Favorites",
                   systemImage: row.favorite ? "star.slash" : "star") {
                library.setFavorite([row.id], !row.favorite)
            }
            Divider()
            Button("Move to Trash", systemImage: "trash", role: .destructive) { library.trash([row.id]) }
        }
    }
}

extension View {
    func nodeActions(_ row: NodeRow) -> some View { modifier(NodeActions(row: row)) }
}
```
`app/Halo/Sidebar/SidebarView.swift`:
```swift
import SwiftUI

struct SidebarView: View {
    @Environment(LibraryStore.self) private var library

    var body: some View {
        @Bindable var library = library
        List(selection: $library.selection) {
            BannerSection()
            if library.isSearching {
                Section("Results") {
                    ForEach(library.searchHits(), id: \.row.id) { hit in
                        VStack(alignment: .leading) {
                            NodeLabel(row: hit.row)
                            if !hit.path.isEmpty {
                                Text(hit.path.joined(separator: " › ")).font(.caption2).foregroundStyle(.secondary)
                            }
                        }
                        .tag(SidebarItem.node(hit.row.id))
                        .accessibilityIdentifier("hit-\(hit.row.name)")
                    }
                }
            } else {
                let favorites = library.favorites()
                if !favorites.isEmpty {
                    Section("Favorites") {
                        ForEach(favorites, id: \.id) { row in
                            NodeLabel(row: row).tag(SidebarItem.node(row.id)).nodeActions(row)
                        }
                    }
                }
                Section("Connections") {
                    NodeOutline(parent: nil)
                }
                let orphans = library.orphans()
                if !orphans.isEmpty {
                    Section("Unfiled") {
                        ForEach(orphans, id: \.id) { row in
                            NodeLabel(row: row).tag(SidebarItem.node(row.id)).nodeActions(row)
                        }
                    }
                }
                Section {
                    Label("Trash", systemImage: "trash")
                        .badge(library.trash().count)
                        .tag(SidebarItem.trash)
                        .accessibilityIdentifier("trashRow")
                        .dropDestination(for: String.self) { ids, _ in
                            library.trash(ids)
                            return true
                        }
                }
            }
        }
        .searchable(text: $library.searchText, placement: .sidebar, prompt: "Search connections")
        .navigationTitle("Halo")
    }
}

/// One folder level; recursive through `NodeTreeRow`.
struct NodeOutline: View {
    @Environment(LibraryStore.self) private var library
    let parent: String?

    var body: some View {
        let rows = library.children(of: parent)
        ForEach(rows, id: \.id) { NodeTreeRow(row: $0) }
            .onMove { from, to in library.reorder(rows: rows, from: from, to: to, parent: parent) }
    }
}

struct NodeTreeRow: View {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow
    @State private var expanded = false

    var body: some View {
        if row.isFolder && row.hasChildren {
            DisclosureGroup(isExpanded: $expanded) { NodeOutline(parent: row.id) } label: { label }
        } else if !row.isFolder && row.endpoints.count > 1 {
            DisclosureGroup(isExpanded: $expanded) {
                ForEach(row.endpoints, id: \.id) { endpoint in
                    EndpointLabel(endpoint: endpoint)
                        .tag(SidebarItem.endpoint(host: row.id, endpoint: endpoint.id))
                }
            } label: { label }
        } else {
            label
        }
    }

    private var label: some View {
        NodeLabel(row: row)
            .tag(SidebarItem.node(row.id))
            .nodeActions(row)
            .draggable(row.id)
            .dropDestination(for: String.self) { ids, _ in
                guard row.isFolder else { return false }
                library.move(ids.filter { $0 != row.id }, into: row.id)
                return true
            }
    }
}
```
`app/Halo/Sidebar/BannerSection.swift`:
```swift
import SwiftUI

struct BannerSection: View {
    @Environment(CoreStore.self) private var store
    @Environment(LibraryStore.self) private var library

    var body: some View {
        let status = store.status
        let needsNewer = status.unreadable + status.newerSchema
        if status.quarantined > 0 || needsNewer > 0 || library.message != nil {
            Section {
                if status.quarantined > 0 {
                    HStack {
                        Label("\(status.quarantined) items couldn't be read", systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                        Spacer()
                        Button("Export…") { library.sheet = .settings }
                    }
                }
                if needsNewer > 0 {
                    Label("\(needsNewer) items need a newer version of Halo", systemImage: "arrow.up.circle")
                        .foregroundStyle(.secondary)
                }
                if let message = library.message {
                    HStack(alignment: .top) {
                        Label(message, systemImage: "exclamationmark.circle").foregroundStyle(.red)
                        Spacer()
                        Button("Dismiss", systemImage: "xmark") { library.message = nil }
                            .labelStyle(.iconOnly)
                            .buttonStyle(.borderless)
                    }
                    .accessibilityIdentifier("errorBanner")
                }
            }
        }
    }
}
```
`app/Halo/Sidebar/TrashView.swift`:
```swift
import SwiftUI

struct TrashView: View {
    @Environment(LibraryStore.self) private var library
    @State private var confirmEmpty = false

    var body: some View {
        let rows = library.trash()
        List {
            if rows.isEmpty {
                ContentUnavailableView("Trash is empty", systemImage: "trash")
            }
            ForEach(rows, id: \.id) { row in
                HStack {
                    NodeLabel(row: row)
                    Button("Restore") { library.restore([row.id]) }
                        .buttonStyle(.borderless)
                        .accessibilityIdentifier("restore-\(row.name)")
                }
            }
        }
        .navigationTitle("Trash")
        .toolbar {
            Button("Empty Trash", role: .destructive) { confirmEmpty = true }
                .disabled(rows.isEmpty)
                .accessibilityIdentifier("emptyTrash")
        }
        .confirmationDialog("Permanently delete everything in the Trash?", isPresented: $confirmEmpty) {
            Button("Empty Trash", role: .destructive) { library.emptyTrash() }
        }
    }
}
```
`app/Halo/Sidebar/CompactListView.swift`:
```swift
import SwiftUI

/// iPhone: one folder level as a drill-down list.
struct CompactListView: View {
    @Environment(LibraryStore.self) private var library
    let parent: String?
    let title: String

    var body: some View {
        @Bindable var library = library
        let rows = library.children(of: parent)
        List {
            if parent == nil {
                BannerSection()
                if library.isSearching {
                    Section("Results") {
                        ForEach(library.searchHits(), id: \.row.id) { hit in
                            NavigationLink(value: SidebarItem.node(hit.row.id)) { NodeLabel(row: hit.row) }
                                .accessibilityIdentifier("hit-\(hit.row.name)")
                        }
                    }
                } else {
                    let favorites = library.favorites()
                    if !favorites.isEmpty {
                        Section("Favorites") {
                            ForEach(favorites, id: \.id) { row in link(row) }
                        }
                    }
                }
            }
            if !library.isSearching || parent != nil {
                Section {
                    ForEach(rows, id: \.id) { row in link(row) }
                        .onMove { from, to in library.reorder(rows: rows, from: from, to: to, parent: parent) }
                }
                if parent == nil {
                    let orphans = library.orphans()
                    if !orphans.isEmpty {
                        Section("Unfiled") { ForEach(orphans, id: \.id) { row in link(row) } }
                    }
                    Section {
                        NavigationLink(value: SidebarItem.trash) {
                            Label("Trash", systemImage: "trash").badge(library.trash().count)
                        }
                        .accessibilityIdentifier("trashRow")
                    }
                }
            }
        }
        .navigationTitle(title)
        .searchable(text: $library.searchText, prompt: "Search connections")
        .toolbar {
            MainToolbar(library: library)
            if let parent {
                ToolbarItem(placement: .secondaryAction) {
                    NavigationLink(value: SidebarItem.node(parent)) { Label("Folder Info", systemImage: "info.circle") }
                        .accessibilityIdentifier("folderInfo")
                }
            }
            #if os(iOS)
            ToolbarItem(placement: .secondaryAction) { EditButton() }
            #endif
        }
        .onAppear {
            // New items made from this screen go into this folder.
            library.selection = parent.map { .folder($0) }
        }
    }

    private func link(_ row: NodeRow) -> some View {
        NavigationLink(value: row.isFolder ? SidebarItem.folder(row.id) : SidebarItem.node(row.id)) {
            NodeLabel(row: row)
        }
        .nodeActions(row)
    }
}

/// iPhone push destinations.
struct CompactDestination: View {
    @Environment(LibraryStore.self) private var library
    let item: SidebarItem

    var body: some View {
        switch item {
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
`app/Halo/Main/NodeSheets.swift`:
```swift
import SwiftUI

struct NewFolderSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let parent: String?
    @State private var name = ""

    var body: some View {
        NavigationStack {
            Form {
                TextField("Name", text: $name).accessibilityIdentifier("newFolderName")
            }
            .formStyle(.grouped)
            .navigationTitle("New Folder")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") {
                        if library.newFolder(name: name, parent: parent) != nil { dismiss() }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                    .accessibilityIdentifier("createFolder")
                }
            }
        }
    }
}

struct NewComputerSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let parent: String?
    @State private var name = ""
    @State private var address = ""
    @State private var protocols: Set<ProtocolTag> = [.ssh]

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $name).accessibilityIdentifier("newComputerName")
                    TextField("Address", text: $address, prompt: Text("host name or IP"))
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .keyboardType(.URL)
                        #endif
                        .accessibilityIdentifier("newComputerAddress")
                }
                Section("Connections") {
                    ForEach(ProtocolTag.all, id: \.self) { tag in
                        Toggle(isOn: Binding(
                            get: { protocols.contains(tag) },
                            set: { on in if on { protocols.insert(tag) } else { protocols.remove(tag) } }
                        )) {
                            Label(tag.title, systemImage: tag.symbol)
                        }
                        .accessibilityIdentifier("protocol-\(String(describing: tag))")
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle("New Computer")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") {
                        let ordered = ProtocolTag.all.filter { protocols.contains($0) }
                        if library.newComputer(name: name, address: address, protocols: ordered, parent: parent) != nil {
                            dismiss()
                        }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty
                              || address.trimmingCharacters(in: .whitespaces).isEmpty)
                    .accessibilityIdentifier("createComputer")
                }
            }
        }
    }
}

struct RenameSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let id: String
    @State var name: String

    var body: some View {
        NavigationStack {
            Form { TextField("Name", text: $name).accessibilityIdentifier("renameField") }
                .formStyle(.grouped)
                .navigationTitle("Rename")
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Save") {
                            library.rename(id, to: name)
                            if library.message == nil { dismiss() }
                        }
                        .accessibilityIdentifier("renameSave")
                    }
                }
        }
    }
}

struct MoveSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let ids: [String]

    var body: some View {
        NavigationStack {
            List {
                Button("Top level") { move(to: nil) }.accessibilityIdentifier("moveToRoot")
                ForEach(library.allFolders().filter { !ids.contains($0.row.id) }, id: \.row.id) { entry in
                    Button {
                        move(to: entry.row.id)
                    } label: {
                        Label(entry.row.name, systemImage: "folder").padding(.leading, CGFloat(entry.depth) * 16)
                    }
                    .accessibilityIdentifier("moveTo-\(entry.row.name)")
                }
            }
            .navigationTitle("Move to")
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
        }
    }

    private func move(to parent: String?) {
        library.move(ids, into: parent)
        if library.message == nil { dismiss() }
    }
}
```
`app/Halo/Main/SheetHost.swift` (in this task `.credentials` and `.settings` show `Text` stubs; Tasks 4–5 replace them):
```swift
import SwiftUI

struct SheetHost: View {
    let sheet: MainSheet

    var body: some View {
        switch sheet {
        case .newFolder(let parent): NewFolderSheet(parent: parent)
        case .newComputer(let parent): NewComputerSheet(parent: parent)
        case .rename(let id, let name): RenameSheet(id: id, name: name)
        case .move(let ids): MoveSheet(ids: ids)
        case .credentials: CredentialsView()
        case .settings: SettingsView()
        }
    }
}
```
Remove the Task 1 stubs for `SidebarView`, `CompactListView` and `CompactDestination`. Keep stubs for `InspectorView`, `InspectorPane`, `SessionPlaceholderView`, `CredentialsView` and `SettingsView` until their tasks.

`String(describing: tag)` must yield `ssh`, `rdp`, `vnc` or `screenSharing` for the generated enum. If it doesn't, use an explicit `switch` for the id.

- [ ] **Step 2: Build and run the unit tests** using the gate commands.
Expected: the build succeeds and `HaloTests` passes.

- [ ] **Step 3: Commit**
```bash
git add app/Halo
git commit -m "feat(app): sidebar tree, iPhone lists, node sheets, Trash and banners"
```

---

### Task 3: Inspector and session placeholder

**Files:**
- Create: `app/Halo/Inspector/InspectorView.swift`, `app/Halo/Inspector/FieldRows.swift`, `app/Halo/Inspector/CredentialPicker.swift`, `app/Halo/Inspector/EndpointsSection.swift`, `app/Halo/Main/SessionPlaceholderView.swift`

**Interfaces:**
- Consumes `LibraryStore.inspector/setField/setCredential/addEndpoint/removeEndpoint/makeDefault/row`, the `FieldValue` accessors and `OriginModel.text`.
- Accessibility ids:

| Element | Id |
|---|---|
| Each field row container | `field-<key>` |
| A field's text input | `input-<key>` |
| Origin line | `origin-<key>` |
| Reset button | `reset-<key>` |
| Inspector links | `link-<title>` |
| Add connection menu | `addConnection` |
| Connect buttons | `connect-<protocol title>` (disabled) |

- [ ] **Step 1: Implement.**

`app/Halo/Inspector/InspectorView.swift`:
```swift
import SwiftUI

/// The inspector column (Mac/iPad): a navigation stack so links can push deeper targets.
struct InspectorPane: View {
    let item: SidebarItem?

    var body: some View {
        NavigationStack {
            Group {
                switch item {
                case .node(let id), .folder(let id): InspectorView(target: .node(id: id))
                case .endpoint(let host, let endpoint): InspectorView(target: .endpoint(host: host, endpoint: endpoint))
                case .trash, nil: ContentUnavailableView("Nothing selected", systemImage: "sidebar.right")
                }
            }
            .navigationDestination(for: Target.self) { InspectorView(target: $0) }
        }
        .id(item)
    }
}

/// Renders whatever `InspectorModel` Rust returns; no protocol knowledge here.
struct InspectorView: View {
    @Environment(LibraryStore.self) private var library
    let target: Target

    var body: some View {
        if let model = library.inspector(target) {
            Form {
                ForEach(model.sections, id: \.id) { section in
                    Section(section.title) {
                        ForEach(section.fields, id: \.key) { FieldRow(target: target, field: $0) }
                    }
                }
                if case .node(let id) = target, let row = library.row(id), !row.isFolder {
                    EndpointsSection(row: row)
                }
                if !model.links.isEmpty {
                    Section(linksTitle) {
                        ForEach(model.links, id: \.title) { link in
                            NavigationLink(link.title, value: link.target)
                                .accessibilityIdentifier("link-\(link.title)")
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle(model.title)
        } else {
            ContentUnavailableView("This item no longer exists", systemImage: "questionmark.folder")
        }
    }

    private var linksTitle: String {
        if case .node = target { return "Settings" }
        return "More"
    }
}
```
`app/Halo/Inspector/FieldRows.swift`:
```swift
import SwiftUI

struct FieldRow: View {
    @Environment(LibraryStore.self) private var library
    let target: Target
    let field: FieldModel

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            control
            if field.inheritable { originLine }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("field-\(field.key)")
    }

    @ViewBuilder private var control: some View {
        switch field.kind {
        case .text(let multiline, let placeholder):
            TextCommitField(label: field.label, placeholder: placeholder, multiline: multiline,
                            value: field.value.text, id: "input-\(field.key)") { set(.text(value: $0)) }
        case .integer(let min, let max):
            IntegerCommitField(label: field.label, value: field.value.integer, range: min...max,
                               id: "input-\(field.key)") { set(.integer(value: $0)) }
        case .toggle:
            Toggle(field.label, isOn: Binding(get: { field.value.bool }, set: { set(.bool(value: $0)) }))
        case .choice(let options):
            Picker(field.label, selection: Binding(get: { field.value.choiceId }, set: { set(.choice(id: $0)) })) {
                ForEach(options, id: \.id) { Text($0.label).tag($0.id) }
            }
        case .resolution:
            ResolutionField(label: field.label, value: field.value) { set($0) }
        case .tags:
            TextCommitField(label: field.label, placeholder: "comma separated", multiline: false,
                            value: field.value.tags.joined(separator: ", "), id: "input-\(field.key)") { text in
                set(.tags(values: text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }))
            }
        case .credential:
            CredentialPicker(target: target, field: field)
        }
    }

    private var originLine: some View {
        HStack(spacing: 6) {
            Text(field.overridden ? "Set here" : "↳ \(field.origin.text)")
                .font(.caption)
                .foregroundStyle(.secondary)
                .accessibilityIdentifier("origin-\(field.key)")
            if field.overridden {
                Button("Reset to inherited") { library.setField(target, key: field.key, input: .inherit) }
                    .font(.caption)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("reset-\(field.key)")
            }
        }
    }

    private func set(_ value: FieldValue) {
        library.setField(target, key: field.key, input: .set(value: value))
    }
}

/// Commits on Return or when focus leaves; reverts to the model value if it changes underneath.
struct TextCommitField: View {
    let label: String
    let placeholder: String
    let multiline: Bool
    let value: String
    let id: String
    let commit: (String) -> Void
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField(label, text: $draft, prompt: Text(placeholder), axis: multiline ? .vertical : .horizontal)
            .lineLimit(multiline ? 3...8 : 1...1)
            .focused($focused)
            .onAppear { draft = value }
            .onChange(of: value) { _, new in if !focused { draft = new } }
            .onChange(of: focused) { _, isFocused in if !isFocused { save() } }
            .onSubmit(save)
            .accessibilityIdentifier(id)
    }

    private func save() {
        if draft != value { commit(draft) }
    }
}

struct IntegerCommitField: View {
    let label: String
    let value: Int64
    let range: ClosedRange<Int64>
    let id: String
    let commit: (Int64) -> Void
    @State private var draft: Int64 = 0
    @FocusState private var focused: Bool

    var body: some View {
        TextField(label, value: $draft, format: .number.grouping(.never))
            .focused($focused)
            #if os(iOS)
            .keyboardType(.numberPad)
            #endif
            .onAppear { draft = value }
            .onChange(of: value) { _, new in if !focused { draft = new } }
            .onChange(of: focused) { _, isFocused in if !isFocused { save() } }
            .onSubmit(save)
            .accessibilityIdentifier(id)
    }

    private func save() {
        guard draft != value else { return }
        if range.contains(draft) { commit(draft) } else { draft = value }
    }
}

struct ResolutionField: View {
    let label: String
    let value: FieldValue
    let commit: (FieldValue) -> Void
    private static let presets: [(String, UInt32, UInt32)] = [
        ("1280 × 720", 1280, 720), ("1920 × 1080", 1920, 1080),
        ("2560 × 1440", 2560, 1440), ("3840 × 2160", 3840, 2160),
    ]

    private var parts: (mode: String, width: UInt32, height: UInt32) {
        if case .resolution(let mode, let width, let height) = value { return (mode, width, height) }
        return ("fit_window", 0, 0)
    }

    var body: some View {
        let current = parts
        Picker(label, selection: Binding(get: { current.mode }, set: { mode in
            let (w, h) = current.width > 0 ? (current.width, current.height) : (1920, 1080)
            commit(.resolution(mode: mode, width: w, height: h))
        })) {
            Text("Fit window").tag("fit_window")
            Text("Match display").tag("match_display")
            Text("Fixed size").tag("fixed")
        }
        if current.mode == "fixed" {
            Menu("\(current.width) × \(current.height)") {
                ForEach(Self.presets, id: \.0) { preset in
                    Button(preset.0) { commit(.resolution(mode: "fixed", width: preset.1, height: preset.2)) }
                }
            }
        }
    }
}
```
`app/Halo/Inspector/CredentialPicker.swift`:
```swift
import SwiftUI

struct CredentialPicker: View {
    @Environment(LibraryStore.self) private var library
    let target: Target
    let field: FieldModel

    private var current: String {
        guard field.overridden, case .credential(let choice, _) = field.value else { return "inherit" }
        switch choice {
        case .inherit: return "inherit"
        case .prompt: return "prompt"
        case .noCredential: return "none"
        case .saved(let id): return "saved:\(id)"
        }
    }

    private var inheritedLabel: String {
        guard case .credential(let choice, let name) = field.value else { return "Inherit" }
        let what: String
        switch choice {
        case .saved: what = name ?? "saved credential"
        case .prompt: what = "ask when connecting"
        case .noCredential: what = "no credential"
        case .inherit: what = "inherit"
        }
        return "Inherit (\(what))"
    }

    var body: some View {
        Picker(field.label, selection: Binding(get: { current }, set: choose)) {
            Text(field.overridden ? "Inherit" : inheritedLabel).tag("inherit")
            Text("Ask when connecting").tag("prompt")
            Text("No credential").tag("none")
            if !library.credentials.isEmpty {
                Divider()
                ForEach(library.credentials, id: \.id) { c in
                    Text(c.username.isEmpty ? c.name : "\(c.name) (\(c.username))").tag("saved:\(c.id)")
                }
            }
        }
    }

    private func choose(_ tag: String) {
        let choice: CredChoice
        switch tag {
        case "prompt": choice = .prompt
        case "none": choice = .noCredential
        case "inherit": choice = .inherit
        default: choice = .saved(id: String(tag.dropFirst("saved:".count)))
        }
        library.setCredential(target, choice: choice)
    }
}
```
`app/Halo/Inspector/EndpointsSection.swift`:
```swift
import SwiftUI

struct EndpointsSection: View {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow

    var body: some View {
        Section("Connections") {
            ForEach(row.endpoints, id: \.id) { endpoint in
                HStack {
                    EndpointLabel(endpoint: endpoint)
                    Spacer()
                    Menu {
                        if !endpoint.isDefault {
                            Button("Make Default") { library.makeDefault(host: row.id, endpoint: endpoint.id) }
                        }
                        Button("Remove", role: .destructive) { library.removeEndpoint(host: row.id, endpoint: endpoint.id) }
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                }
            }
            Menu("Add Connection", systemImage: "plus") {
                ForEach(ProtocolTag.all, id: \.self) { tag in
                    Button(tag.title, systemImage: tag.symbol) { library.addEndpoint(host: row.id, protocol: tag) }
                }
            }
            .accessibilityIdentifier("addConnection")
        }
    }
}
```
`app/Halo/Main/SessionPlaceholderView.swift`:
```swift
import SwiftUI

/// Centre column until sessions arrive: the selection's summary with disabled Connect buttons.
struct SessionPlaceholderView: View {
    @Environment(LibraryStore.self) private var library
    let item: SidebarItem?

    var body: some View {
        switch item {
        case .trash:
            TrashView()
        case .node(let id), .folder(let id):
            summary(id: id, endpoint: nil)
        case .endpoint(let host, let endpoint):
            summary(id: host, endpoint: endpoint)
        case nil:
            ContentUnavailableView("Select a computer", systemImage: "desktopcomputer",
                                   description: Text("Choose a computer in the sidebar to see its connections."))
        }
    }

    @ViewBuilder private func summary(id: String, endpoint: String?) -> some View {
        if let row = library.row(id) {
            VStack(spacing: 16) {
                Image(systemName: row.symbol).font(.system(size: 48)).foregroundStyle(.tint)
                Text(row.name).font(.title.bold())
                if let address = row.address { Text(address).foregroundStyle(.secondary) }
                if row.isFolder {
                    Text("\(library.children(of: row.id).count) items").foregroundStyle(.secondary)
                } else {
                    ForEach(row.endpoints.filter { endpoint == nil || $0.id == endpoint }, id: \.id) { ep in
                        Button("Connect with \(ep.label ?? ep.protocol.title)", systemImage: ep.protocol.symbol) {}
                            .buttonStyle(.borderedProminent)
                            .disabled(true)
                            .accessibilityIdentifier("connect-\(ep.protocol.title)")
                    }
                    Text("Sessions arrive in the next milestone.").font(.footnote).foregroundStyle(.secondary)
                }
            }
            .padding()
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ContentUnavailableView("Select a computer", systemImage: "desktopcomputer")
        }
    }
}
```
Remove the remaining Task 1 stubs for these types.

- [ ] **Step 2: Build and run the unit tests** using the gate commands.
Expected: the build succeeds and `HaloTests` passes.

- [ ] **Step 3: Commit**
```bash
git add app/Halo
git commit -m "feat(app): data-driven inspector with origins, credentials picker and connections"
```

---

### Task 4: Credentials manager

**Files:**
- Create: `app/Halo/Credentials/CredentialsView.swift`, `app/Halo/Credentials/CredentialEditor.swift`

**Interfaces:**
- Consumes `LibraryStore.credentials/createCredential/updateCredential/deleteCredential/message`, and `CredentialInput`, `CredentialUpdate` and `SecretInput` (Generated).
- Accessibility ids:
  - list and actions: `credentialsList`, `addCredential`, `credential-<name>`;
  - editor fields: `credName`, `credUser`, `credDomain`, `credKind`, `credPassword`, `credKey`, `credKeyPassphrase`;
  - buttons: `credSave`, `credentialsDone`.

- [ ] **Step 1: Implement.**

`app/Halo/Credentials/CredentialsView.swift`:
```swift
import SwiftUI

struct CredentialsView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var editing: CredentialRow?
    @State private var adding = false
    @State private var pendingDelete: CredentialRow?

    var body: some View {
        NavigationStack {
            List {
                if let message = library.message {
                    Label(message, systemImage: "exclamationmark.circle").foregroundStyle(.red)
                }
                if library.credentials.isEmpty {
                    ContentUnavailableView("No saved credentials", systemImage: "key",
                                           description: Text("Add a password or SSH key to reuse it across computers."))
                }
                ForEach(library.credentials, id: \.id) { c in
                    Button { editing = c } label: {
                        HStack {
                            Image(systemName: c.kind == .sshKey ? "key.horizontal" : "person.badge.key")
                            VStack(alignment: .leading) {
                                Text(c.name)
                                Text([c.username, c.domain].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " @ "))
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text(c.usedBy == 1 ? "Used by 1" : "Used by \(c.usedBy)")
                                .font(.caption).foregroundStyle(.secondary)
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("credential-\(c.name)")
                    .contextMenu {
                        Button("Delete", systemImage: "trash", role: .destructive) { pendingDelete = c }
                    }
                    .swipeActions {
                        Button("Delete", role: .destructive) { pendingDelete = c }
                    }
                }
            }
            .accessibilityIdentifier("credentialsList")
            .navigationTitle("Credentials")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }.accessibilityIdentifier("credentialsDone")
                }
                ToolbarItem(placement: .primaryAction) {
                    Button("Add", systemImage: "plus") { adding = true }.accessibilityIdentifier("addCredential")
                }
            }
            .sheet(isPresented: $adding) { CredentialEditor(existing: nil) }
            .sheet(item: $editing) { CredentialEditor(existing: $0) }
            .confirmationDialog("Delete this credential?", isPresented: Binding(
                get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }
            ), presenting: pendingDelete) { c in
                Button("Delete \(c.name)", role: .destructive) { _ = library.deleteCredential(id: c.id) }
            }
            .onAppear { library.message = nil }
        }
    }
}

extension CredentialRow: Identifiable {}
```
`CredentialRow` already has an `id: String` field, so `Identifiable` conformance is satisfied. If the generated type already conforms, delete that extension.

`app/Halo/Credentials/CredentialEditor.swift`:
```swift
import SwiftUI
import UniformTypeIdentifiers

struct CredentialEditor: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let existing: CredentialRow?
    @State private var name = ""
    @State private var username = ""
    @State private var domain = ""
    @State private var kind = CredKindTag.password
    @State private var password = ""
    @State private var privateKey = ""
    @State private var keyPassphrase = ""
    @State private var importing = false
    @State private var error: String?

    private var isEditing: Bool { existing != nil }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $name).accessibilityIdentifier("credName")
                    TextField("User name", text: $username)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("credUser")
                    TextField("Domain (optional)", text: $domain)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("credDomain")
                }
                Section {
                    Picker("Type", selection: $kind) {
                        Text("Password").tag(CredKindTag.password)
                        Text("SSH key").tag(CredKindTag.sshKey)
                    }
                    .accessibilityIdentifier("credKind")
                    if kind == .password {
                        SecureField(isEditing ? "New password (leave blank to keep)" : "Password", text: $password)
                            .accessibilityIdentifier("credPassword")
                    } else {
                        TextField(isEditing ? "New private key (leave blank to keep)" : "Private key",
                                  text: $privateKey, axis: .vertical)
                            .font(.system(.footnote, design: .monospaced))
                            .lineLimit(4...10)
                            .autocorrectionDisabled()
                            .accessibilityIdentifier("credKey")
                        Button("Import Key File…", systemImage: "doc") { importing = true }
                        SecureField("Key passphrase (optional)", text: $keyPassphrase)
                            .accessibilityIdentifier("credKeyPassphrase")
                    }
                } footer: {
                    Text("Secrets are stored in your encrypted vault and can't be shown again.")
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle(isEditing ? "Edit Credential" : "New Credential")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: save)
                        .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                        .accessibilityIdentifier("credSave")
                }
            }
            .fileImporter(isPresented: $importing, allowedContentTypes: [.data, .text, .item]) { result in
                guard case .success(let url) = result else { return }
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                if let text = try? String(contentsOf: url, encoding: .utf8) {
                    privateKey = text
                } else {
                    error = "That file couldn't be read as a key."
                }
            }
            .onAppear(perform: load)
        }
    }

    private func load() {
        guard let existing else { return }
        name = existing.name
        username = existing.username
        domain = existing.domain ?? ""
        kind = existing.kind
    }

    private var secret: SecretInput? {
        switch kind {
        case .password:
            return password.isEmpty ? nil : .password(password: password)
        case .sshKey:
            return privateKey.isEmpty ? nil : .sshKey(privateKey: privateKey,
                                                     passphrase: keyPassphrase.isEmpty ? nil : keyPassphrase)
        }
    }

    private func save() {
        let ok: Bool
        if let existing {
            ok = library.updateCredential(id: existing.id, update: CredentialUpdate(
                name: name, username: username,
                domain: domain.isEmpty ? nil : domain, clearDomain: domain.isEmpty,
                secret: secret))
        } else {
            guard let secret else {
                error = kind == .password ? "Enter a password." : "Paste or import a private key."
                return
            }
            ok = library.createCredential(CredentialInput(
                name: name, username: username, domain: domain.isEmpty ? nil : domain, secret: secret))
        }
        if ok {
            password = ""
            privateKey = ""
            keyPassphrase = ""
            dismiss()
        } else {
            error = library.message
        }
    }
}
```
In `SheetHost`, `.credentials` already shows `CredentialsView()`. Remove its stub.

- [ ] **Step 2: Build and run the unit tests** using the gate commands.

- [ ] **Step 3: Commit**
```bash
git add app/Halo
git commit -m "feat(app): credentials manager with write-only secrets and key import"
```

---

### Task 5: Settings

**Files:**
- Create: `app/Halo/Settings/SettingsView.swift`
- Modify: `app/Halo/Core/CoreStore.swift`, `app/HaloTests/CoreStoreTests.swift`

**Interfaces:**
- Produces:
  - `CoreStore.changePassphrase(old:new:) async throws`;
  - `CoreStore.regenerateRecoveryKey(passphrase:) async throws -> String`;
  - `CoreStore.exportQuarantine() throws -> URL`;
  - `CoreStore.diagnosticsReport() throws -> URL`;
  - `SettingsView`.
- Accessibility ids:
  - auto-lock: `autoLockPicker`;
  - change passphrase: `changePassphrase`, `oldPassphrase`, `newPassphrase`, `confirmNewPassphrase`, `savePassphrase`;
  - regenerate Recovery Key: `regenerateRecovery`, `regeneratePassphrase`, `regenerateSubmit`, `newRecoveryCode`;
  - exports and close: `exportQuarantine`, `exportDiagnostics`, `settingsDone`.

- [ ] **Step 1: Write the failing unit tests** (add to `CoreStoreTests`):
```swift
    func testChangePassphraseAndRegenerateRecovery() async throws {
        let dir = freshDir()
        let store = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "old")
        store.confirmRecoveryKeySaved()
        try await store.changePassphrase(old: "old", new: "new")
        let code = try await store.regenerateRecoveryKey(passphrase: "new")
        XCTAssertEqual(code.count, 34)
        do {
            _ = try await store.regenerateRecoveryKey(passphrase: "wrong")
            XCTFail("expected an error")
        } catch let error as HaloError {
            XCTAssertEqual(error.kind, .wrongPassphrase)
        }
        store.lock()
        let unlocked = await store.unlockWithRecovery(code)
        XCTAssertTrue(unlocked)
    }

    func testExportsWriteFiles() async throws {
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        let q = try store.exportQuarantine()
        XCTAssertTrue(FileManager.default.fileExists(atPath: q.path(percentEncoded: false)))
        let d = try store.diagnosticsReport()
        let text = try String(contentsOf: d, encoding: .utf8)
        XCTAssertTrue(text.contains("Halo"))
    }
```

- [ ] **Step 2: Implement.** Add to `CoreStore`:
```swift
    // MARK: Settings

    private var unlockedCore: HaloCore {
        get throws {
            guard let core, phase == .unlocked else {
                throw HaloError.Failed(kind: .locked, message: "The vault is locked.", retryable: false)
            }
            return core
        }
    }

    func changePassphrase(old: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.changePassphrase(old: old, new: new) }.value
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

    /// A plain-text report with no addresses or secrets.
    func diagnosticsReport() throws -> URL {
        let info = Bundle.main.infoDictionary
        let version = "\(info?["CFBundleShortVersionString"] as? String ?? "?") (\(info?["CFBundleVersion"] as? String ?? "?"))"
        let report = """
        Halo diagnostics
        App version: \(version)
        OS: \(ProcessInfo.processInfo.operatingSystemVersionString)
        Vault: \(phase == .unlocked ? "unlocked" : "locked")
        Unreadable items: \(status.quarantined)
        Items needing a newer version: \(status.unreadable + status.newerSchema)
        """
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-diagnostics.txt")
        try report.write(to: url, atomically: true, encoding: .utf8)
        return url
    }
```
Constructing `HaloError.Failed(…)` must match the generated case. Check the API file and adjust if needed.

`app/Halo/Settings/SettingsView.swift`:
```swift
import SwiftUI

struct SettingsView: View {
    @Environment(CoreStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var autoLock = 300
    @State private var quarantineURL: URL?
    @State private var diagnosticsURL: URL?
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section("Security") {
                    Picker("Auto-lock", selection: $autoLock) {
                        ForEach(AutoLock.choices.filter(isAvailable), id: \.self) { Text(label(for: $0)).tag($0) }
                    }
                    .accessibilityIdentifier("autoLockPicker")
                    NavigationLink("Change Passphrase") { ChangePassphraseView() }
                        .accessibilityIdentifier("changePassphrase")
                    NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView() }
                        .accessibilityIdentifier("regenerateRecovery")
                }
                Section("Diagnostics") {
                    LabeledContent("Unreadable items", value: "\(store.status.quarantined)")
                    if let quarantineURL {
                        ShareLink("Share unreadable items", item: quarantineURL)
                    } else {
                        Button("Export Unreadable Items…") { run { quarantineURL = try store.exportQuarantine() } }
                            .disabled(store.status.quarantined == 0)
                            .accessibilityIdentifier("exportQuarantine")
                    }
                    if let diagnosticsURL {
                        ShareLink("Share diagnostics", item: diagnosticsURL)
                    } else {
                        Button("Export Diagnostics…") { run { diagnosticsURL = try store.diagnosticsReport() } }
                            .accessibilityIdentifier("exportDiagnostics")
                    }
                }
                Section("Snapshots") {
                    Text("Automatic local snapshots arrive in a later update.").foregroundStyle(.secondary)
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Settings")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }.accessibilityIdentifier("settingsDone")
                }
            }
            .onAppear { autoLock = store.autoLock.timeoutSeconds }
            .onChange(of: autoLock) { _, new in store.autoLock.timeoutSeconds = new }
        }
    }

    private func isAvailable(_ seconds: Int) -> Bool {
        #if os(iOS)
        return seconds != AutoLock.never
        #else
        return true
        #endif
    }

    private func label(for seconds: Int) -> String {
        switch seconds {
        case AutoLock.never: "Never"
        case 0: "Immediately"
        case 60: "After 1 minute"
        case 3600: "After 1 hour"
        default: "After \(seconds / 60) minutes"
        }
    }

    private func run(_ body: () throws -> Void) {
        do { try body(); error = nil } catch { self.error = presentableMessage(error) }
    }
}

struct ChangePassphraseView: View {
    @Environment(CoreStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var old = ""
    @State private var new = ""
    @State private var confirm = ""
    @State private var working = false
    @State private var error: String?

    var body: some View {
        Form {
            SecureField("Current passphrase", text: $old).accessibilityIdentifier("oldPassphrase")
            SecureField("New passphrase", text: $new).accessibilityIdentifier("newPassphrase")
            SecureField("Confirm new passphrase", text: $confirm).accessibilityIdentifier("confirmNewPassphrase")
            if !confirm.isEmpty && new != confirm { Text("The new passphrases don't match.").foregroundStyle(.red) }
            if let error { Text(error).foregroundStyle(.red) }
            Button {
                Task {
                    working = true
                    defer { working = false }
                    do {
                        try await store.changePassphrase(old: old, new: new)
                        dismiss()
                    } catch {
                        self.error = presentableMessage(error)
                    }
                }
            } label: {
                if working { ProgressView() } else { Text("Change Passphrase") }
            }
            .disabled(old.isEmpty || new.isEmpty || new != confirm || working)
            .accessibilityIdentifier("savePassphrase")
        }
        .formStyle(.grouped)
        .navigationTitle("Change Passphrase")
    }
}

struct RegenerateRecoveryView: View {
    @Environment(CoreStore.self) private var store
    @State private var passphrase = ""
    @State private var code: String?
    @State private var working = false
    @State private var error: String?

    var body: some View {
        Form {
            if let code {
                Section {
                    Text(code)
                        .font(.system(.title3, design: .monospaced).bold())
                        .textSelection(.enabled)
                        .accessibilityIdentifier("newRecoveryCode")
                    ShareLink("Share or save…", item: code)
                } footer: {
                    Text("Your old Recovery Key no longer works. Save this one now: Halo can't show it again.")
                }
            } else {
                Section {
                    SecureField("Passphrase", text: $passphrase).accessibilityIdentifier("regeneratePassphrase")
                    Button {
                        Task {
                            working = true
                            defer { working = false }
                            do {
                                code = try await store.regenerateRecoveryKey(passphrase: passphrase)
                                passphrase = ""
                            } catch {
                                self.error = presentableMessage(error)
                            }
                        }
                    } label: {
                        if working { ProgressView() } else { Text("Create New Recovery Key") }
                    }
                    .disabled(passphrase.isEmpty || working)
                    .accessibilityIdentifier("regenerateSubmit")
                } footer: {
                    Text("This replaces your current Recovery Key.")
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Recovery Key")
    }
}
```
Remove the `SettingsView` stub.

- [ ] **Step 3: Build and run the unit tests** using the gate commands.
Expected: `HaloTests` passes, including the two new tests.

- [ ] **Step 4: Commit**
```bash
git add app/Halo app/HaloTests
git commit -m "feat(app): Settings — auto-lock, change passphrase, regenerate Recovery Key, exports"
```

---

### Task 6: App icons

**Files:**
- Create: `scripts/make-icons.swift`, `app/Halo/Resources/Assets.xcassets/Contents.json`, `app/Halo/Resources/Assets.xcassets/AppIcon.appiconset/*` (generated and committed)
- Modify: `app/project.yml`

- [ ] **Step 1: Write the script** at `scripts/make-icons.swift`:
```swift
// Renders Halo's app icons from the transparent artwork.
// Usage: swift scripts/make-icons.swift design/icon/halo-icon.png app/Halo/Resources/Assets.xcassets/AppIcon.appiconset
import AppKit

let args = CommandLine.arguments
guard args.count == 3, let source = NSImage(contentsOfFile: args[1]),
      let art = source.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
    print("usage: make-icons.swift <source.png> <AppIcon.appiconset>")
    exit(1)
}
let out = URL(fileURLWithPath: args[2], isDirectory: true)
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
let top = CGColor(srgbRed: 0.98, green: 0.98, blue: 0.97, alpha: 1)
let bottom = CGColor(srgbRed: 0.89, green: 0.88, blue: 0.86, alpha: 1)

func render(_ size: Int, opaque: Bool, _ draw: (CGContext, CGFloat) -> Void) -> Data {
    let info = opaque ? CGImageAlphaInfo.noneSkipLast.rawValue : CGImageAlphaInfo.premultipliedLast.rawValue
    let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0,
                        space: srgb, bitmapInfo: info)!
    ctx.interpolationQuality = .high
    draw(ctx, CGFloat(size))
    return NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!
}

func gradient(_ ctx: CGContext, _ rect: CGRect) {
    let g = CGGradient(colorsSpace: srgb, colors: [top, bottom] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(g, start: CGPoint(x: rect.midX, y: rect.maxY), end: CGPoint(x: rect.midX, y: rect.minY), options: [])
}

func drawArt(_ ctx: CGContext, in rect: CGRect) {
    let w = CGFloat(art.width), h = CGFloat(art.height)
    let s = min(rect.width / w, rect.height / h)
    ctx.draw(art, in: CGRect(x: rect.midX - w * s / 2, y: rect.midY - h * s / 2, width: w * s, height: h * s))
}

// iOS / iPadOS: one opaque full-bleed 1024 image; the system applies the mask.
let ios = render(1024, opaque: true) { ctx, s in
    let full = CGRect(x: 0, y: 0, width: s, height: s)
    gradient(ctx, full)
    drawArt(ctx, in: full.insetBy(dx: s * 0.15, dy: s * 0.15))
}
try ios.write(to: out.appendingPathComponent("ios-1024.png"))

// macOS: rounded tile on a transparent canvas (824/1024 grid, radius ~185).
func mac(_ size: Int) -> Data {
    render(size, opaque: false) { ctx, s in
        let k = s / 1024
        let tile = CGRect(x: 100 * k, y: 100 * k, width: 824 * k, height: 824 * k)
        let path = CGPath(roundedRect: tile, cornerWidth: 185.4 * k, cornerHeight: 185.4 * k, transform: nil)
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: 0, height: -10 * k), blur: 20 * k, color: CGColor(gray: 0, alpha: 0.3))
        ctx.addPath(path)
        ctx.setFillColor(bottom)
        ctx.fillPath()
        ctx.restoreGState()
        ctx.saveGState()
        ctx.addPath(path)
        ctx.clip()
        gradient(ctx, tile)
        ctx.restoreGState()
        drawArt(ctx, in: tile.insetBy(dx: tile.width * 0.1, dy: tile.width * 0.1))
    }
}

var images: [[String: String]] = [
    ["filename": "ios-1024.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"],
]
for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let name = "mac-\(points)@\(scale)x.png"
        try mac(points * scale).write(to: out.appendingPathComponent(name))
        images.append(["filename": name, "idiom": "mac", "scale": "\(scale)x", "size": "\(points)x\(points)"])
    }
}
let contents: [String: Any] = ["images": images, "info": ["author": "xcode", "version": 1]]
try JSONSerialization.data(withJSONObject: contents, options: [.prettyPrinted, .sortedKeys])
    .write(to: out.appendingPathComponent("Contents.json"))
print("wrote \(images.count) icons to \(out.path)")
```

- [ ] **Step 2: Generate and wire up the catalog**

`app/Halo/Resources/Assets.xcassets/Contents.json`:
```json
{
  "info" : {
    "author" : "xcode",
    "version" : 1
  }
}
```
Run: `swift scripts/make-icons.swift design/icon/halo-icon.png app/Halo/Resources/Assets.xcassets/AppIcon.appiconset`
Expected: `wrote 11 icons to …`.

In `app/project.yml`, under `Halo` → `settings.base`, add `ASSETCATALOG_COMPILER_APPICON_NAME: AppIcon`.

- [ ] **Step 3: Check visually and build.** Open `ios-1024.png` and `mac-512@2x.png` (the 1024 px Mac icon) with the Read tool. Check that the artwork is centred, the iOS image has no transparent corners, and the Mac tile's corners are transparent. Then run the gate.
Expected: the build succeeds with no "AppIcon has an unassigned child" warnings.

- [ ] **Step 4: Commit**
```bash
git add scripts/make-icons.swift app/Halo/Resources/Assets.xcassets app/project.yml
git commit -m "feat(app): app icons for iOS and macOS from the transparent artwork"
```

---

### Task 7: UI tests for flows (2), (4) and (5)

**Files:**
- Create: `app/HaloUITests/LibraryFlowTests.swift`
- Modify: `app/HaloUITests/VaultFlowTests.swift` (extract the shared helper)

**Interfaces:**
- Consumes every accessibility id from Tasks 1–5. The tests run on the **iPhone 17 Pro simulator**, which uses the compact layout.

- [ ] **Step 1: Write the tests.** Move the create-vault steps into a helper, in a new file `app/HaloUITests/UITestSupport.swift`:
```swift
import XCTest

extension XCUIApplication {
    /// Launches with a fresh data folder and no Keychain, then creates a vault and lands unlocked.
    static func freshUnlocked(passphrase: String = "correct horse battery") -> XCUIApplication {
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
        pass.tap(); pass.typeText(passphrase)
        let confirm = app.secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText(passphrase)
        app.buttons["create"].tap()
        let code = app.staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let field = app.textFields["lastGroup"]
        field.tap(); field.typeText(String(code.label.split(separator: "-").last ?? ""))
        app.buttons["continue"].tap()
        XCTAssertTrue(app.buttons["lock"].waitForExistence(timeout: 5))
        return app
    }

    func addFolder(_ name: String) {
        buttons["addMenu"].tap()
        buttons["newFolder"].tap()
        let field = textFields["newFolderName"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(name)
        buttons["createFolder"].tap()
    }

    func addComputer(_ name: String, address: String) {
        buttons["addMenu"].tap()
        buttons["newComputer"].tap()
        let n = textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = textFields["newComputerAddress"]
        a.tap(); a.typeText(address)
        buttons["createComputer"].tap()
    }
}
```
Simplify `VaultFlowTests` to use `XCUIApplication.freshUnlocked()`, then keep its lock and passphrase-unlock steps as they are.

`app/HaloUITests/LibraryFlowTests.swift`:
```swift
import XCTest

final class LibraryFlowTests: XCTestCase {
    /// Flow 2: a folder's SSH port default is inherited by a computer's SSH connection.
    @MainActor
    func testFolderDefaultIsInherited() throws {
        let app = XCUIApplication.freshUnlocked()
        app.addFolder("Prod")
        app.buttons["node-Prod"].tap()
        app.addComputer("db01", address: "10.99.4.21")
        XCTAssertTrue(app.buttons["node-db01"].waitForExistence(timeout: 5))

        // Folder info → SSH defaults → port 2222.
        app.buttons["folderInfo"].tap()
        app.buttons["link-SSH defaults"].tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "2222\n")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // Computer → its SSH connection shows 2222 from Prod.
        app.buttons["node-db01"].tap()
        app.buttons["link-SSH (default)"].tap()
        XCTAssertTrue(app.textFields["input-port"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.textFields["input-port"].value as? String, "2222")
        XCTAssertEqual(app.staticTexts["origin-port"].label, "↳ From Prod")
    }

    /// Flow 4: trash and restore.
    @MainActor
    func testTrashAndRestore() throws {
        let app = XCUIApplication.freshUnlocked()
        app.addFolder("Old")
        let row = app.buttons["node-Old"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.press(forDuration: 1.0)
        app.buttons["Move to Trash"].tap()
        XCTAssertFalse(app.buttons["node-Old"].waitForExistence(timeout: 2))
        app.buttons["trashRow"].tap()
        app.buttons["restore-Old"].tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(app.buttons["node-Old"].waitForExistence(timeout: 5))
    }

    /// Flow 5: search finds a computer by address and shows its path.
    @MainActor
    func testSearch() throws {
        let app = XCUIApplication.freshUnlocked()
        app.addFolder("Prod")
        app.buttons["node-Prod"].tap()
        app.addComputer("db01", address: "10.99.4.21")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 5))
        search.tap()
        search.typeText("10.99.4")
        XCTAssertTrue(app.buttons["hit-db01"].waitForExistence(timeout: 5))
    }
}
```

- [ ] **Step 2: Run the UI tests on the simulator**

Run: `xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -only-testing:HaloUITests CODE_SIGNING_ALLOWED=NO | tail -5`
Expected: `** TEST SUCCEEDED **`.
- **If a query doesn't find an element,** adjust only the query (for example `cells` instead of `buttons`, or `otherElements` for the origin line). Never weaken what a flow asserts. Record each adjustment in the task report.
- **Typing in number fields:** the iOS number pad can't type `\n`. Use a toolbar Done button or tap another field to commit, and keep the assertion.

- [ ] **Step 3: Commit**
```bash
git add app/HaloUITests
git commit -m "test(app): UI flows for inherited defaults, Trash and search"
```

---

### Task 8: Full verification and manual checklist

**Files:** none (unless fixes are needed)

- [ ] **Step 1: Run everything**
```bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo test --workspace --locked
scripts/build-xcframework.sh && xcodegen generate --spec app/project.yml
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements | tail -3
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' CODE_SIGNING_ALLOWED=NO | tail -3
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPad Pro 13-inch (M5)' CODE_SIGNING_ALLOWED=NO | tail -3
```
Expected: everything passes or builds. If the iPad simulator name differs, use any iPad 26.x simulator listed by `xcrun simctl list devices available`.

- [ ] **Step 2: Hand the manual checklist to the user** (in the final report, not performed by agents):
1. **Mac:**
   - three-pane layout;
   - drag a computer into a folder;
   - reorder with drag;
   - ⌘N, ⇧⌘N and ⌥⌘I;
   - the inspector's "↳ from" labels and reset;
   - create a credential, assign it to a folder, and see "Used by 1";
   - delete is refused while it's in use;
   - the Dock icon.
2. **iPad:** the same, plus Split View.
3. **iPhone:**
   - drill-down;
   - Folder Info;
   - the full-screen inspector form;
   - Edit mode reorder;
   - Move to…;
   - the Home Screen icon.
4. **Settings:**
   - change the passphrase, lock and unlock with the new one;
   - regenerate the Recovery Key and unlock with it;
   - export diagnostics.

## Spec coverage (B2)

| Spec item | Task |
|---|---|
| §6.1 modules: Core/Library, Tree, Inspector, Credentials, Settings, Platform | 1–5 |
| §6.2 sidebar (Favorites, tree, Unfiled, Trash, search with paths, context menu, drag and drop, shortcuts) | 1, 2 |
| §6.2 centre placeholder with disabled Connect buttons | 3 |
| §6.2 banners (quarantined + Export, newer version, transient errors) | 2 |
| §6.2 iPhone drill-down, full-screen inspector form, Edit mode + Move to… | 1, 2 |
| §4.3 inspector rendering: generic fields, origins, reset, credential picker, connections | 3 |
| §4.4 credentials UI: Used by N, write-only secrets, key import, InUse refusal | 4 |
| §5 change passphrase; §6.1 Settings (Regenerate Recovery Key, exports) | 5 |
| §6.3 icons | 6 |
| §7 UI flows (2), (4), (5) | 7 |
