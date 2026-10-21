import SwiftUI

@main
struct HaloApp: App {
    @State private var store = CoreStore.makeDefault()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(store)
        }
    }
}
