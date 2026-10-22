import Foundation

/// The open tabs, saved so they come back (disconnected) on the next launch.
/// Ids only: no names, addresses, titles or secrets.
struct TabsFile: Codable, Equatable {
    struct Entry: Codable, Equatable {
        var hostId: String
        var endpointId: String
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
}
