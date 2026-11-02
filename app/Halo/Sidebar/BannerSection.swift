import SwiftUI

struct BannerSection: View {
    @Environment(CoreStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @State private var choosingVault = false

    var body: some View {
        let status = store.status
        let needsNewer = status.unreadable + status.newerSchema
        let syncPaused: Bool = {
            if case .paused = store.sync?.status?.phase { return true }
            return false
        }()
        Group {
        if status.quarantined > 0 || needsNewer > 0 || library.message != nil || syncPaused {
            Section {
                if let sync = store.sync, syncPaused {
                    SyncBanners(sync: sync) { choosingVault = true }
                }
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
        .sheet(isPresented: $choosingVault) {
            if let sync = store.sync { TwoVaultsSheet(sync: sync) }
        }
    }
}
