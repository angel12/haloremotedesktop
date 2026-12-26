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
/// the screen's layout (collapsed sections, open folders, the inspector), which
/// is kept in `layoutFile` from one launch to the next.
@MainActor
@Observable
final class Workspace {
    var selection: VaultItem? {
        didSet { pendingSelection = nil }
    }
    @ObservationIgnored private var pendingSelection: VaultItem?

    /// Wait for the Mac sidebar to insert the row before selecting it.
    func selectCreated(_ id: String, in library: LibraryStore) {
        guard selectsNewItems else { return }
        let item = library.item(.node(id))
        pendingSelection = item
        Task { [weak self, weak library] in
            guard let self, pendingSelection == item else { return }
            pendingSelection = nil
            guard selectsNewItems, let library, library.core.state() == .unlocked,
                  library.row(id) != nil else { return }
            selection = item
        }
    }

    func cancelPendingSelection(in vault: String) {
        if pendingSelection?.vault == vault { pendingSelection = nil }
    }

    var searchText = ""
    var sheet: VaultSheet?
    /// Collapsed sidebar sections: vault ids, `workspace:<id>` (RD Web), and
    /// `favorites:<vault>` / `unfiled:<vault>`.
    var collapsed: Set<String> = [] {
        didSet { if collapsed != oldValue { saveLayout() } }
    }
    /// Open folders, by vault id.
    var expandedFolders: [String: Set<String>] = [:] {
        didSet { if expandedFolders != oldValue { saveLayout() } }
    }
    /// The inspector on the right was hidden (full screen hides it without changing this).
    var inspectorHidden = false {
        didSet { if inspectorHidden != oldValue { saveLayout() } }
    }
    /// False on iPhone, where the selection means "the folder on screen" and new items
    /// must not replace it. One setting for every vault's library.
    var selectsNewItems = true

    /// Where the layout is kept; nil keeps it in memory (tests).
    @ObservationIgnored private let layoutFile: URL?

    init(layoutFile: URL? = nil) {
        self.layoutFile = layoutFile
        guard let layoutFile, let data = try? Data(contentsOf: layoutFile),
              let layout = try? JSONDecoder().decode(ScreenLayout.self, from: data) else { return }
        collapsed = layout.collapsed
        expandedFolders = layout.expandedFolders
        inspectorHidden = layout.inspectorHidden
    }

    private func saveLayout() {
        guard let layoutFile else { return }
        let layout = ScreenLayout(collapsed: collapsed, expandedFolders: expandedFolders,
                                  inspectorHidden: inspectorHidden)
        if let data = try? JSONEncoder().encode(layout) { try? data.write(to: layoutFile, options: .atomic) }
    }
}

/// `layout.json`: what the screen looked like when Halo last ran. Ids only, no names.
struct ScreenLayout: Codable, Equatable {
    static let fileName = "layout.json"

    var collapsed: Set<String> = []
    var expandedFolders: [String: Set<String>] = [:]
    var inspectorHidden = false
}

extension ScreenLayout {
    /// Fields a later version adds are missing from an older file: they take their defaults.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        collapsed = try c.decodeIfPresent(Set<String>.self, forKey: .collapsed) ?? []
        expandedFolders = try c.decodeIfPresent([String: Set<String>].self, forKey: .expandedFolders) ?? [:]
        inspectorHidden = try c.decodeIfPresent(Bool.self, forKey: .inspectorHidden) ?? false
    }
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
