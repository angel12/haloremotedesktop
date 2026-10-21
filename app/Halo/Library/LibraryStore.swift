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

    init(core: HaloCore) {
        self.core = core
        refreshCredentials()
    }

    // MARK: Queries

    func children(of parent: String?) -> [NodeRow] {
        query { try core.children(parent: parent) } ?? []
    }

    func favorites() -> [NodeRow] { query { try core.favorites() } ?? [] }
    func orphans() -> [NodeRow] { query { try core.orphans() } ?? [] }
    func trash() -> [NodeRow] { query { try core.trash() } ?? [] }

    var isSearching: Bool { !searchText.trimmingCharacters(in: .whitespaces).isEmpty }

    func searchHits() -> [SearchHit] {
        query { try core.search(text: searchText) } ?? []
    }

    func inspector(_ target: Target) -> InspectorModel? {
        query { try core.inspector(target: target) }
    }

    /// A live node by id; a trashed or missing node is nil.
    func row(_ id: String) -> NodeRow? {
        guard let row = query({ try core.node(id: id) }), !row.deleted else { return nil }
        return row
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
        let selected: String?
        switch selection {
        case .node(let id), .folder(let id): selected = id
        case .endpoint(let host, _): selected = host
        case .trash, nil: selected = nil
        }
        if let selected, isHidden(selected) { selection = nil }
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

    func createCredential(_ input: CredentialInput) -> Bool {
        credentialCommand { try core.createCredential(input: input) }
    }

    func updateCredential(id: String, update: CredentialUpdate) -> Bool {
        credentialCommand { try core.updateCredential(id: id, update: update) }
    }

    func deleteCredential(id: String) -> Bool {
        credentialCommand { try core.deleteCredential(id: id) }
    }

    /// Nodes using a credential, including trashed ones (`deleted == true`).
    func credentialUsers(_ id: String) -> [NodeRow] {
        query { try core.credentialUsers(id: id) } ?? []
    }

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

    /// True when the node, or any ancestor, is in the Trash (or gone).
    private func isHidden(_ id: String) -> Bool {
        var next: String? = id
        while let current = next {
            guard let row = try? core.node(id: current) else { return true }
            if row.deleted { return true }
            next = row.parentId
        }
        return false
    }

    private func credentialCommand<T>(_ body: () throws -> T) -> Bool {
        let ok = perform(body) != nil
        refreshCredentials()
        return ok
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
