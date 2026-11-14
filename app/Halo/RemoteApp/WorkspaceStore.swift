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
}

struct SavedApp: Codable, Identifiable, Equatable, Hashable {
    var id: String
    var title: String
    var desktop: Bool
    /// File names in the workspace's folder.
    var rdpFile: String?
    var iconFile: String?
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

    init(dir: URL = URL.applicationSupportDirectory.appending(path: "Halo/workspaces", directoryHint: .isDirectory)) {
        self.dir = dir
        if let data = try? Data(contentsOf: listURL),
           let list = try? JSONDecoder().decode([SavedWorkspace].self, from: data) {
            workspaces = list
        }
    }

    private func folder(_ id: UUID) -> URL { dir.appending(path: id.uuidString, directoryHint: .isDirectory) }

    private func save() {
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        if let data = try? encoder.encode(workspaces) {
            try? data.write(to: listURL, options: .atomic)
        }
    }

    // MARK: Adding, refreshing, removing

    /// Loads the feed once before keeping it, so a typo or a wrong password
    /// shows at once. `nil` on success, otherwise what went wrong.
    func add(address: String, username: String, password: String, core: HaloCore) async -> String? {
        var workspace = SavedWorkspace(address: address.trimmingCharacters(in: .whitespaces),
                                       username: username.trimmingCharacters(in: .whitespaces),
                                       name: address)
        switch await load(&workspace, password: password, core: core) {
        case .some(let message): return message
        case .none:
            WorkspacePasswords.save(password, for: workspace.id)
            workspaces.append(workspace)
            save()
            return nil
        }
    }

    func refresh(_ id: UUID, core: HaloCore) async {
        guard var workspace = workspaces.first(where: { $0.id == id }) else { return }
        guard let password = WorkspacePasswords.load(workspace.id) else {
            errors[id] = "Halo doesn't have the password for this workspace. Remove it and add it again."
            return
        }
        loading.insert(id)
        defer { loading.remove(id) }
        let message = await load(&workspace, password: password, core: core)
        errors[id] = message
        if message == nil, let i = workspaces.firstIndex(where: { $0.id == id }) {
            workspaces[i] = workspace
            save()
        }
    }

    func remove(_ id: UUID) {
        workspaces.removeAll { $0.id == id }
        errors[id] = nil
        WorkspacePasswords.delete(id)
        try? FileManager.default.removeItem(at: folder(id))
        save()
    }

    /// Fetches the feed into `workspace` (its apps and their files), asking
    /// about an untrusted certificate. `nil` on success.
    private func load(_ workspace: inout SavedWorkspace, password: String, core: HaloCore) async -> String? {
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
                    workspace.apps = try store(apps, in: workspace.id)
                    workspace.refreshed = .now
                    return nil
                }
            }
            return "The server's certificate changed while loading. Try again."
        } catch {
            return presentableMessage(error)
        }
    }

    /// Writes each app's files, replacing the folder's old ones.
    private func store(_ apps: [WorkspaceApp], in id: UUID) throws -> [SavedApp] {
        let folder = folder(id)
        try? FileManager.default.removeItem(at: folder)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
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
        return NSImage(contentsOf: folder(workspace.id).appending(path: file))
    }

    /// Opens the app as a RemoteApp, signed in as the workspace's user.
    func open(_ app: SavedApp, in workspace: SavedWorkspace, core: HaloCore) {
        guard let file = app.rdpFile,
              let data = try? Data(contentsOf: folder(workspace.id).appending(path: file)) else {
            RemoteAppSession.alert("Couldn't open \(app.title).", "Refresh the workspace and try again.")
            return
        }
        RemoteAppSession.open(core: core, rdpFile: data, username: workspace.username,
                              password: WorkspacePasswords.load(workspace.id))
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
enum WorkspacePasswords {
    private static let service = "com.spencermcguire.halord.workspace"

    private static func query(_ id: UUID, protected: Bool) -> [String: Any] {
        var q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: id.uuidString,
        ]
        if protected { q[kSecUseDataProtectionKeychain as String] = true }
        return q
    }

    static func save(_ password: String, for id: UUID) {
        delete(id)
        for protected in [true, false] {
            var q = query(id, protected: protected)
            q[kSecValueData as String] = Data(password.utf8)
            q[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            if SecItemAdd(q as CFDictionary, nil) == errSecSuccess { return }
        }
    }

    static func load(_ id: UUID) -> String? {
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

    static func delete(_ id: UUID) {
        for protected in [true, false] { SecItemDelete(query(id, protected: protected) as CFDictionary) }
    }
}
#endif
