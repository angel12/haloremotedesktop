#if os(macOS)
import AppKit
import Observation
import Security

/// An RD Web workspace on this Mac: where its feed is, who signs in, and the
/// programs it offered when last refreshed.
struct SavedWorkspace: Codable, Identifiable, Equatable {
    var id = UUID()
    var address: String
    var username: String
    /// The feed's name ("Work Resources"), or the address until the first load.
    var name: String
    /// The server certificate the user trusted, when this Mac doesn't.
    var pinnedSha256: String?
    var apps: [SavedApp] = []
    var refreshed: Date?
    /// Older lists stored files directly under the workspace ID.
    var filesID: UUID?
}

struct SavedApp: Codable, Identifiable, Equatable, Hashable {
    var id: String
    var title: String
    var desktop: Bool
    /// File names in the workspace's folder.
    var rdpFile: String?
    var iconFile: String?
}

protocol WorkspaceFeed: Sendable {
    func loadWorkspace(address: String, username: String, password: String, pinnedSha256: String?) async throws -> WorkspaceLoad
}

extension HaloCore: WorkspaceFeed {}

@MainActor
protocol WorkspacePasswordStore {
    func save(_ password: String, for id: UUID) throws
    func load(_ id: UUID) -> String?
    func delete(_ id: UUID)
}

/// The workspaces on this Mac, kept outside the vault (Application Support
/// › Halo › workspaces): a JSON list, each workspace's `.rdp` files and
/// icons, and its password in the Keychain.
@MainActor
@Observable
final class WorkspaceStore {
    static let shared = WorkspaceStore()

    private(set) var workspaces: [SavedWorkspace] = []
    /// Workspaces being loaded.
    private(set) var loading: Set<UUID> = []
    /// The last refresh's error, per workspace.
    private(set) var errors: [UUID: String] = [:]

    @ObservationIgnored private let dir: URL
    @ObservationIgnored private var listURL: URL { dir.appending(path: "workspaces.json") }

    @ObservationIgnored private let passwords: any WorkspacePasswordStore

    init(dir: URL = LaunchConfig.dataDirectory.appending(path: "workspaces", directoryHint: .isDirectory),
         passwords: any WorkspacePasswordStore = WorkspacePasswords()) {
        self.passwords = passwords
        self.dir = dir
        if let data = try? Data(contentsOf: listURL),
           let list = try? JSONDecoder().decode([SavedWorkspace].self, from: data) {
            workspaces = list
        }
    }

    private func folder(_ workspace: SavedWorkspace) -> URL {
        dir.appending(path: (workspace.filesID ?? workspace.id).uuidString, directoryHint: .isDirectory)
    }

    private func save(_ list: [SavedWorkspace]) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        try encoder.encode(list).write(to: listURL, options: .atomic)
        workspaces = list
    }

    // MARK: Adding, refreshing, removing

    /// Loads the feed once before keeping it, so a typo or a wrong password
    /// shows at once. `nil` on success, otherwise what went wrong.
    func add(address: String, username: String, password: String, core: any WorkspaceFeed) async -> String? {
        let workspace = SavedWorkspace(address: address.trimmingCharacters(in: .whitespaces),
                                       username: username.trimmingCharacters(in: .whitespaces),
                                       name: address)
        return await load(workspace, password: password, adding: true, core: core)
    }

    func refresh(_ id: UUID, core: any WorkspaceFeed) async {
        guard let workspace = workspaces.first(where: { $0.id == id }), !loading.contains(id) else { return }
        guard let password = passwords.load(id) else {
            errors[id] = "Halo doesn't have the password for this workspace. Remove it and add it again."
            return
        }
        loading.insert(id)
        defer { loading.remove(id) }
        let message = await load(workspace, password: password, adding: false, core: core)
        if workspaces.contains(where: { $0.id == id }) { errors[id] = message }
    }

    func remove(_ id: UUID) {
        guard let workspace = workspaces.first(where: { $0.id == id }) else { return }
        do {
            try save(workspaces.filter { $0.id != id })
            errors[id] = nil
            passwords.delete(id)
            try? FileManager.default.removeItem(at: folder(workspace))
        } catch {
            errors[id] = presentableMessage(error)
        }
    }

    /// Fetches the feed into `workspace` (its apps and their files), asking
    /// about an untrusted certificate. `nil` on success.
    private func load(_ original: SavedWorkspace, password: String, adding: Bool, core: any WorkspaceFeed) async -> String? {
        var workspace = original
        do {
            var pinned = workspace.pinnedSha256
            for _ in 0..<2 {
                let result = try await core.loadWorkspace(address: workspace.address, username: workspace.username,
                                                          password: password, pinnedSha256: pinned)
                switch result {
                case .untrusted(let cert):
                    guard Self.askTrust(cert) else { return "The server's certificate wasn't trusted." }
                    pinned = cert.sha256
                case .loaded(let publisher, let certificateSha256, let apps):
                    if pinned != nil { workspace.pinnedSha256 = certificateSha256 }
                    workspace.name = publisher.isEmpty ? workspace.address : publisher
                    try commit(workspace, apps: apps, newPassword: adding ? password : nil)
                    return nil
                }
            }
            return "The server's certificate changed while loading. Try again."
        } catch {
            return presentableMessage(error)
        }
    }

    /// Publish the new folder by atomically switching the list to it. Until
    /// then the previous list and all files it references remain usable.
    private func commit(_ updated: SavedWorkspace, apps: [WorkspaceApp], newPassword: String?) throws {
        var list = workspaces
        let index = list.firstIndex { $0.id == updated.id }
        // The workspace may have been removed while the feed was loading.
        guard index != nil || newPassword != nil else { return }
        var workspace = updated
        workspace.filesID = UUID()
        let staging = folder(workspace)
        let files = FileManager.default
        try files.createDirectory(at: dir, withIntermediateDirectories: true)
        try files.createDirectory(at: staging, withIntermediateDirectories: false)
        var savedPassword = false
        do {
            workspace.apps = try store(apps, in: staging)
            workspace.refreshed = .now
            if let index {
                list[index] = workspace
            } else if let newPassword {
                try passwords.save(newPassword, for: workspace.id)
                savedPassword = true
                list.append(workspace)
            }
            try save(list)
        } catch {
            if savedPassword { passwords.delete(workspace.id) }
            try? files.removeItem(at: staging)
            throw error
        }
        if index != nil { try? files.removeItem(at: folder(updated)) }
    }

    private func store(_ apps: [WorkspaceApp], in folder: URL) throws -> [SavedApp] {
        return try apps.map { app in
            // Feed IDs are hashes; keep only safe characters in file names anyway.
            let base = String(app.id.unicodeScalars.filter { CharacterSet.alphanumerics.contains($0) || $0 == "-" })
            var saved = SavedApp(id: app.id, title: app.title, desktop: app.desktop)
            if let rdp = app.rdpFile, !base.isEmpty {
                try rdp.write(to: folder.appending(path: "\(base).rdp"))
                saved.rdpFile = "\(base).rdp"
            }
            if let icon = app.icon, !base.isEmpty {
                let name = "\(base).\(app.iconType == "ico" ? "ico" : "png")"
                try icon.write(to: folder.appending(path: name))
                saved.iconFile = name
            }
            return saved
        }
    }

    // MARK: Using apps

    func icon(_ app: SavedApp, in workspace: SavedWorkspace) -> NSImage? {
        guard let file = app.iconFile else { return nil }
        return NSImage(contentsOf: folder(workspace).appending(path: file))
    }

    /// Opens the app as a RemoteApp, signed in as the workspace's user.
    func open(_ app: SavedApp, in workspace: SavedWorkspace, core: HaloCore) {
        guard let file = app.rdpFile,
              let data = try? Data(contentsOf: folder(workspace).appending(path: file)) else {
            RemoteAppSession.alert("Couldn't open \(app.title).", "Refresh the workspace and try again.")
            return
        }
        RemoteAppSession.open(core: core, rdpFile: data, username: workspace.username,
                              password: passwords.load(workspace.id))
    }

    private static func askTrust(_ cert: WorkspaceCertificate) -> Bool {
        let alert = NSAlert()
        alert.messageText = "Trust the certificate for \(cert.host)?"
        var lines = ["Subject: \(cert.subject)", "Issuer: \(cert.issuer)", "SHA-256: \(cert.sha256)",
                     "This Mac doesn't trust the issuer."]
        if !cert.nameMatches { lines.append("The name doesn't match \(cert.host).") }
        alert.informativeText = lines.joined(separator: "\n")
        alert.addButton(withTitle: "Trust")
        alert.addButton(withTitle: "Cancel")
        return alert.runModal() == .alertFirstButtonReturn
    }
}

/// Workspace passwords in the Keychain, on this Mac only. Tries the data
/// protection Keychain first, then the login keychain (builds without the
/// Keychain entitlement).
struct WorkspacePasswords: WorkspacePasswordStore {
    var addItem: ([String: Any]) -> OSStatus = { SecItemAdd($0 as CFDictionary, nil) }
    private let service = "com.spencermcguire.halord.workspace"

    private func query(_ id: UUID, protected: Bool) -> [String: Any] {
        var q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: id.uuidString,
        ]
        if protected { q[kSecUseDataProtectionKeychain as String] = true }
        return q
    }

    func save(_ password: String, for id: UUID) throws {
        var status = errSecNotAvailable
        for protected in [true, false] {
            var q = query(id, protected: protected)
            q[kSecValueData as String] = Data(password.utf8)
            q[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            status = addItem(q)
            if status == errSecSuccess { return }
        }
        throw NSError(domain: NSOSStatusErrorDomain, code: Int(status),
                      userInfo: [NSLocalizedDescriptionKey: "Couldn't save the workspace password in the Keychain."])
    }

    func load(_ id: UUID) -> String? {
        for protected in [true, false] {
            var q = query(id, protected: protected)
            q[kSecReturnData as String] = true
            q[kSecMatchLimit as String] = kSecMatchLimitOne
            var out: CFTypeRef?
            if SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let data = out as? Data {
                return String(data: data, encoding: .utf8)
            }
        }
        return nil
    }

    func delete(_ id: UUID) {
        for protected in [true, false] { SecItemDelete(query(id, protected: protected) as CFDictionary) }
    }
}
#endif
