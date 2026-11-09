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
    /// False on iPhone, where the selection means "the folder on screen" and new items
    /// must not replace it. One setting for every vault's library.
    var selectsNewItems = true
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
