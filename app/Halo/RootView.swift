import SwiftUI

struct RootView: View {
    @Environment(CoreStore.self) private var store
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ZStack {
            switch store.phase {
            case .loading:
                ProgressView()
            case .welcome:
                WelcomeView()
            case .recoveryKey(let code):
                RecoveryKeyView(code: code)
            case .locked:
                LockView()
            case .unlocked:
                if let library = store.library, let sessions = store.sessions {
                    MainView(library: library, sessions: sessions)
                } else {
                    ProgressView()
                }
            case .failed(let message):
                ContentUnavailableView(
                    "Halo can't open its data",
                    systemImage: "exclamationmark.triangle",
                    description: Text(message)
                )
            }
            #if os(iOS)
            if scenePhase != .active {
                PrivacyOverlay()
            }
            #endif
        }
        .task { await store.start() }
        .onChange(of: scenePhase) { _, newPhase in store.scenePhaseChanged(newPhase) }
    }
}
