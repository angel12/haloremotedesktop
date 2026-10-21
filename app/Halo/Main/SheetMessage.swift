import SwiftUI

/// Sheet-scoped errors. While a sheet is presented it owns `library.message`: an earlier
/// (unrelated) message is set aside when it appears and put back when it is dismissed, and
/// errors raised inside the sheet go with it instead of re-appearing in the sidebar banner.
struct SheetScopedMessage: ViewModifier {
    @Environment(LibraryStore.self) private var library
    @State private var presented = false
    @State private var setAside: String?

    func body(content: Content) -> some View {
        content
            .onAppear {
                guard !presented else { return }
                presented = true
                setAside = library.message
                library.message = nil
            }
            .onDisappear {
                guard presented else { return }
                presented = false
                library.message = setAside
            }
    }
}

/// The sheet's inline error row.
struct SheetErrorRow: View {
    @Environment(LibraryStore.self) private var library

    var body: some View {
        if let message = library.message {
            Label(message, systemImage: "exclamationmark.circle")
                .foregroundStyle(.red)
                .accessibilityIdentifier("sheetError")
        }
    }
}

extension View {
    func sheetScopedMessage() -> some View { modifier(SheetScopedMessage()) }

    /// Applies `transform` only when `condition` holds; use for conditions fixed for the view's life.
    @ViewBuilder
    func modify<T: View>(if condition: Bool, _ transform: (Self) -> T) -> some View {
        if condition { transform(self) } else { self }
    }
}
