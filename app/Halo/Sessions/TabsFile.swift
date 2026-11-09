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
