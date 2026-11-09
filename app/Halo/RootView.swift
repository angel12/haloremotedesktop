import SwiftUI

struct RootView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.scenePhase) private var scenePhase

    @State private var recoveryError: String?

    var body: some View {
        @Bindable var store = store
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
                VStack {
                    ContentUnavailableView(
                        "Halo can't open its data",
                        systemImage: "exclamationmark.triangle",
                        description: Text(message)
                    )
                    if let recoveryError { Text(recoveryError).foregroundStyle(.red) }
                    if store.canRecoverFromBackup {
                        RestoreBackupButton(error: $recoveryError).disabled(store.busy)
                    } else {
                        Text("Check access to the data folder and that Halo is up to date, then reopen Halo.")
                    }
                }
            }
            #if os(iOS)
            if scenePhase != .active {
                PrivacyOverlay()
            }
            #endif
        }
        .task { await store.start() }
        // Signing in may turn Welcome into the library underneath: the sheet stays up.
        .sheet(item: $store.serverSignIn) { ServerSignInSheet(request: $0) }
        .onOpenURL { store.open($0) }
        .onChange(of: scenePhase) { _, newPhase in store.scenePhaseChanged(newPhase) }
    }
}
