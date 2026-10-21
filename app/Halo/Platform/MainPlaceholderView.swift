import SwiftUI

/// Stands in for the tree and inspector until Plan B.
struct MainPlaceholderView: View {
    @Environment(CoreStore.self) private var store
    var onLock: () -> Void = {}

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "lock.open.display")
                .font(.system(size: 48))
                .foregroundStyle(.tint)
            Text("Your vault is unlocked")
                .font(.title2.bold())
                .accessibilityIdentifier("unlockedTitle")
            Text("Your connections will appear here in the next update.")
                .foregroundStyle(.secondary)
            if let message = store.message {
                Text(message)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
            Button("Lock", systemImage: "lock", action: onLock)
                .accessibilityIdentifier("lock")
        }
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
