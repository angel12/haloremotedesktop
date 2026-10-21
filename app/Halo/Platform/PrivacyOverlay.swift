import SwiftUI

/// Covers the window while the app isn't active, so the app switcher shows no content.
struct PrivacyOverlay: View {
    var body: some View {
        Rectangle()
            .fill(.ultraThickMaterial)
            .overlay {
                Image(systemName: "lock.fill")
                    .font(.system(size: 40))
                    .foregroundStyle(.secondary)
            }
            .ignoresSafeArea()
    }
}
