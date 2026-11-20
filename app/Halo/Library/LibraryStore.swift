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

/// A node using a credential, for the editor's "Used by" list.
struct CredentialUser {
    let row: NodeRow
    /// The node is in the Trash, or inside a trashed folder.
    let inTrash: Bool
}

/// The unlocked vault's contents for the UI. Queries call Rust synchronously and
/// read `revision`, so views refresh whenever the core reports a change.
@MainActor
@Observable
final class LibraryStore {
    @ObservationIgnored let core: HaloCore
    /// The vault this library shows (its `VaultEntry.id`).
    @ObservationIgnored let vaultId: String
    /// Shared with every other vault's library.
    @ObservationIgnored let workspace: Workspace
    private(set) var revision = 0
    /// The last command error, shown as a dismissible banner (or inline in the open sheet).
    var message: String?
    private(set) var credentials: [CredentialRow] = []
    /// A shared server vault's role and scope for this member (nil: full access). Set by
    /// the `VaultStore` that owns this library.
    var access: VaultAccess?
    /// Sidebar folders shown expanded.
    /// Open folders in the sidebar, kept with the screen's layout.
    var expandedFolders: Set<String> {
        get { workspace.expandedFolders[vaultId] ?? [] }
        set { workspace.expandedFolders[vaultId] = newValue.isEmpty ? nil : newValue }
    }

    init(core: HaloCore, vaultId: String = "", workspace: Workspace = Workspace()) {
        self.core = core
        self.vaultId = vaultId
        self.workspace = workspace
        refreshCredentials()
    }

    /// False for a Viewer: add, rename, move, delete and the inspector's fields are disabled.
    var canEdit: Bool { access?.canEdit ?? true }

    /// False for a member whose credential scope isn't All (and for a Viewer): they can neither
    /// create nor delete a shared credential.
    var canCreateCredentials: Bool { access?.canCreateCredentials ?? true }

    /// False unless a Manager of a shared vault: the vault's settings and members.
    var canManage: Bool { access?.canManage ?? true }

    /// Makes views reload (after the server undid a change made here).
    func noteChanged() { revision &+= 1 }

    // MARK: Shared UI state

    /// This vault's part of the app-wide selection: nil while another vault's item is
    /// selected. Clearing it leaves another vault's selection alone.
    var selection: SidebarItem? {
        get { workspace.selection?.vault == vaultId ? workspace.selection?.item : nil }
        set {
            if let newValue {
                workspace.selection = VaultItem(vault: vaultId, item: newValue)
            } else if workspace.selection?.vault == vaultId {
                workspace.selection = nil
            }
        }
    }

    /// Search spans every vault.
    var searchText: String {
        get { workspace.searchText }
        set { workspace.searchText = newValue }
    }

    /// The open sheet, when this vault opened it.
    var sheet: MainSheet? {
        get { workspace.sheet?.vault == vaultId ? workspace.sheet?.sheet : nil }
        set {
            if let newValue {
                workspace.sheet = VaultSheet(vault: vaultId, sheet: newValue)
            } else if workspace.sheet?.vault == vaultId {
                workspace.sheet = nil
            }
        }
    }

    /// `item` in this vault, for selection tags and navigation values.
    func item(_ item: SidebarItem) -> VaultItem { VaultItem(vault: vaultId, item: item) }

    // MARK: Queries

    func children(of parent: String?) -> [NodeRow] {
        query { try core.children(parent: parent) } ?? []
    }

    func favorites() -> [NodeRow] { query { try core.favorites() } ?? [] }
    func orphans() -> [NodeRow] { query { try core.orphans() } ?? [] }
    func trash() -> [NodeRow] { query { try core.trash() } ?? [] }

    private var trimmedSearch: String { searchText.trimmingCharacters(in: .whitespaces) }

    var isSearching: Bool { !trimmedSearch.isEmpty }

    func searchHits() -> [SearchHit] {
        let text = trimmedSearch
        return query { try core.search(text: text) } ?? []
    }

    func inspector(_ target: Target) -> InspectorModel? {
        query { try core.inspector(target: target) }
    }

    /// A live node by id; a node that is (or sits inside) the Trash, or is missing, is nil.
    func row(_ id: String) -> NodeRow? {
        guard let row = query({ try core.node(id: id) }), !row.deleted,
              liveChain(from: row.parentId, seen: [id]) else { return nil }
        return row
    }

    /// True when the node exists and neither it nor any ancestor is in the Trash.
    /// Rust marks only the trashed nodes themselves; their descendants are hidden.
    func isLive(_ id: String) -> Bool {
        _ = revision
        return liveChain(from: id, seen: [])
    }

    /// Nodes using a credential, each flagged when it is (or sits inside) the Trash.
    func credentialUsage(_ id: String) -> [CredentialUser] {
        credentialUsers(id).map { CredentialUser(row: $0, inTrash: !isLive($0.id)) }
    }

    /// The display name of the credential a connection would use, inherited or its own.
    func effectiveCredential(host: String, endpoint: String) -> String? {
        guard let model = inspector(.endpoint(host: host, endpoint: endpoint)) else { return nil }
        let field = model.sections.lazy.flatMap(\.fields).first { $0.key == "credential" }
        guard case .credential(let choice, let name)? = field?.value else { return nil }
        switch choice {
        case .saved: return name ?? "Missing credential"
        case .prompt: return "Ask when connecting"
        case .noCredential: return "No credential"
        case .inherit: return nil
        }
    }

    /// The guest a Proxmox connection opens, or nil until one is chosen.
    func proxmoxGuest(host: String, endpoint: String) -> ProxmoxGuestRecord? {
        query { try core.proxmoxGuest(host: host, endpoint: endpoint) } ?? nil
    }

    /// Every live folder with its depth, for "Move to...".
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
            guard let row = row(id) else { return nil }
            return row.isFolder ? row.id : row.parentId
        case .endpoint(let host, _):
            return row(host)?.parentId
        case .trash, nil:
            return nil
        }
    }

    // MARK: Tree commands

    @discardableResult
    func newFolder(name: String, parent: String?) -> String? {
        created(edit { try core.createFolder(parent: parent, name: name, position: .end) }, in: parent)
    }

    @discardableResult
    func newComputer(name: String, address: String, protocols: [ProtocolTag], parent: String?) -> String? {
        created(edit {
            try core.createHost(parent: parent, name: name, address: address, protocols: protocols, position: .end)
        }, in: parent)
    }

    @discardableResult
    func rename(_ id: String, to name: String) -> Bool {
        edit { try core.rename(id: id, name: name) } != nil
    }

    @discardableResult
    func move(_ ids: [String], into parent: String?) -> Bool {
        edit { try core.moveNodes(ids: ids, parent: parent, position: .end) } != nil
    }

    /// Applies a List `onMove` to Rust sort keys.
    func reorder(rows: [NodeRow], from: IndexSet, to: Int, parent: String?) {
        guard canEdit else { return }
        let ids = from.map { rows[$0].id }
        let position: Position = to < rows.count ? .before(id: rows[to].id) : .end
        if case .before(let anchor) = position, ids.contains(anchor) { return }
        edit { try core.moveNodes(ids: ids, parent: parent, position: position) }
    }

    func setFavorite(_ ids: [String], _ favorite: Bool) {
        edit { try core.setFavorite(ids: ids, favorite: favorite) }
    }

    func trash(_ ids: [String]) {
        guard edit({ try core.trashNodes(ids: ids) }) != nil else { return }
        clearSelectionIfGone()
    }

    /// Drops the selection when its node is no longer live (trashed or moved away).
    func clearSelectionIfGone() {
        let selected: String?
        switch selection {
        case .node(let id), .folder(let id): selected = id
        case .endpoint(let host, _): selected = host
        case .trash, nil: selected = nil
        }
        if let selected, !isLive(selected) { selection = nil }
    }

    /// ⌫ on the Mac sidebar: trashes the selected folder or computer (not a connection).
    func trashSelection() {
        guard canEdit else { return }
        switch selection {
        case .node(let id), .folder(let id): trash([id])
        case .endpoint, .trash, nil: break
        }
    }

    func restore(_ ids: [String]) {
        edit { try core.restoreNodes(ids: ids) }
    }

    func emptyTrash() {
        edit { try core.emptyTrash() }
    }

    // MARK: Connections and inspector

    func addEndpoint(host: String, protocol tag: ProtocolTag) {
        edit { try core.addEndpoint(host: host, protocol: tag) }
    }

    func removeEndpoint(host: String, endpoint: String) {
        guard edit({ try core.removeEndpoint(host: host, endpoint: endpoint) }) != nil else { return }
        if selection == .endpoint(host: host, endpoint: endpoint) { selection = .node(host) }
    }

    /// Mac and iPad: points the selection, and so the inspector, at a tab's connection
    /// when the tab is picked. A selection already on that computer's row stays, so
    /// connecting from the sidebar doesn't move its highlight. iPhone's selection is the
    /// folder on screen, so it is left alone there.
    func reveal(host: String, endpoint: String) {
        guard workspace.selectsNewItems, row(host) != nil else { return }
        if selection == .node(host) || selection == .endpoint(host: host, endpoint: endpoint) { return }
        selection = .endpoint(host: host, endpoint: endpoint)
    }

    func makeDefault(host: String, endpoint: String) {
        edit { try core.setDefaultEndpoint(host: host, endpoint: endpoint) }
    }

    /// Chooses (or with nil clears) the guest a Proxmox connection opens.
    @discardableResult
    func setProxmoxGuest(host: String, endpoint: String, guest: ProxmoxGuestRecord?) -> Bool {
        edit { try core.setProxmoxGuest(host: host, endpoint: endpoint, guest: guest) } != nil
    }

    /// The guests of a Proxmox connection's server, for the picker. Throws
    /// `ProxmoxListError` for what the picker answers itself.
    func proxmoxGuests(endpoint: String) async throws -> [GuestSummaryRecord] {
        try await core.listProxmoxGuests(endpointId: endpoint)
    }

    /// Pins the certificate the picker was just shown, if it's still the one the server presented.
    func trustProxmoxCertificate(endpoint: String, sha256: String) -> Bool {
        edit { try core.trustProxmoxCertificate(endpointId: endpoint, sha256: sha256) } != nil
    }

    func setField(_ target: Target, key: String, input: FieldInput) {
        edit { try core.setField(target: target, key: key, value: input) }
    }

    func setCredential(_ target: Target, choice: CredChoice) {
        edit { try core.setCredential(target: target, choice: choice) }
    }

    /// Clears an override. Credentials have their own command; Rust rejects `setField` on them.
    func resetToInherited(target: Target, field: FieldModel) {
        if case .credential = field.kind {
            setCredential(target, choice: .inherit)
        } else {
            setField(target, key: field.key, input: .inherit)
        }
    }

    // MARK: Credentials

    func refreshCredentials() {
        credentials = (try? core.credentials()) ?? []
    }

    /// Keeps `credential` for this member only, for one computer. Returns an error message, or nil.
    func saveForMe(hostId: String, credential: CredentialInput) -> String? {
        do {
            try core.saveForMe(hostId: hostId, credential: credential)
            return nil
        } catch {
            return presentableMessage(error)
        }
    }

    func createCredential(_ input: CredentialInput) -> Bool {
        credentialCommand { try core.createCredential(input: input) }
    }

    func updateCredential(id: String, update: CredentialUpdate) -> Bool {
        credentialCommand { try core.updateCredential(id: id, update: update) }
    }

    /// Refused, before it reaches Rust, for a member without every credential: the server only lets
    /// a member with scope All delete one.
    func deleteCredential(id: String) -> Bool {
        guard canCreateCredentials else {
            message = SharedVaultWording.message(for: .notAllowed, detail: "")
            return false
        }
        return credentialCommand { try core.deleteCredential(id: id) }
    }

    /// A new Ed25519 key credential; returns its id.
    func generateSshKey(name: String, username: String) -> String? {
        let id = perform { try core.generateSshKey(name: name, username: username) }
        refreshCredentials()
        return id
    }

    /// Imports a private key file, checking it (and its passphrase) first; returns the id.
    func importSshKey(name: String, username: String, key: String, passphrase: String?,
                      savePassphrase: Bool) -> String? {
        let id = perform {
            try core.importSshKey(name: name, username: username, key: Data(key.utf8),
                                  passphrase: passphrase, savePassphrase: savePassphrase)
        }
        refreshCredentials()
        return id
    }

    /// The public half of an SSH key credential, for `authorized_keys`.
    func sshPublicKey(_ id: String,
                      load: (@Sendable () throws -> SshPublicKeyInfo)? = nil) async throws -> SshPublicKeyInfo {
        let started = revision
        let core = core
        let worker = Task.detached(priority: .userInitiated) {
            try Task.checkCancellation()
            return try load?() ?? core.sshPublicKey(credentialId: id)
        }
        let result = try await withTaskCancellationHandler {
            try await worker.value
        } onCancel: {
            worker.cancel()
        }
        try Task.checkCancellation()
        guard revision == started, core.state() == .unlocked else { throw CancellationError() }
        return result
    }

    /// Nodes using a credential, including trashed ones (`deleted == true`).
    func credentialUsers(_ id: String) -> [NodeRow] {
        query { try core.credentialUsers(id: id) } ?? []
    }

    /// Invalidates in-flight work when this library leaves the unlocked UI.
    func invalidatePublicKeyLoads() { revision &+= 1 }

    // MARK: Changes

    func apply(_ change: ChangeSet) {
        revision &+= 1
        if change.credentials { refreshCredentials() }
    }

    // MARK: Private

    private func query<T>(_ body: () throws -> T) -> T? {
        _ = revision
        return try? body()
    }

    /// Walks from `id` up through its ancestors: false when one is missing or trashed.
    /// `seen` bounds the walk, so a corrupt parent cycle ends (as not live) instead of hanging.
    private func liveChain(from id: String?, seen: Set<String>) -> Bool {
        var seen = seen
        var next = id
        while let current = next {
            guard seen.insert(current).inserted,
                  let row = try? core.node(id: current), !row.deleted else { return false }
            next = row.parentId
        }
        return true
    }

    /// Selects a newly created node and opens its folders in the sidebar.
    private func created(_ id: String?, in parent: String?) -> String? {
        guard let id else { return nil }
        var seen = Set<String>()
        var next = parent
        while let folder = next, seen.insert(folder).inserted {
            expandedFolders.insert(folder)
            next = (try? core.node(id: folder))?.parentId
        }
        // Selected a turn later, once the sidebar has the row: selecting it in the same update
        // as an empty folder gains it left the Mac sidebar drawing it as selected for good.
        if workspace.selectsNewItems { Task { self.selection = .node(id) } }
        return id
    }

    private func credentialCommand<T>(_ body: () throws -> T) -> Bool {
        let ok = perform(body) != nil
        refreshCredentials()
        return ok
    }

    /// A change to the vault's computers and folders: refused for a Viewer, before it reaches Rust.
    @discardableResult
    private func edit<T>(_ body: () throws -> T) -> T? {
        guard canEdit else {
            message = SharedVaultWording.message(for: .notAllowed, detail: "")
            return nil
        }
        return perform(body)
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
