import SwiftUI
#if os(iOS)
import GameController
#endif

/// Shows a tab's long-lived Metal view. The view belongs to the tab's
/// `GraphicalController`, so it keeps its last frame when this wrapper is rebuilt.
/// When the tab becomes `focused` (connected, no prompt) the view takes the
/// keyboard: always on the Mac, and on iOS when a hardware keyboard is
/// attached (the software keyboard waits for the toolbar's button). After
/// that the user decides: ⌃⌥⌘ gives it back, a click takes it again.
#if os(macOS)
struct GraphicalHostView: NSViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateNSView(_ view: MetalSessionView, context: Context) {
        let became = focused && !context.coordinator.focused
        context.coordinator.focused = focused
        guard became else { return }
        DispatchQueue.main.async {
            if let window = view.window, window.firstResponder !== view { window.makeFirstResponder(view) }
        }
    }

    final class Coordinator {
        var focused = false
    }
}
#else
struct GraphicalHostView: UIViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateUIView(_ view: MetalSessionView, context: Context) {
        let became = focused && !context.coordinator.focused
        context.coordinator.focused = focused
        if !focused {
            // A prompt or a lost connection takes the keyboard away.
            if view.isFirstResponder { DispatchQueue.main.async { view.releaseKeyboard() } }
        } else if became, GCKeyboard.coalesced != nil {
            DispatchQueue.main.async { _ = view.becomeFirstResponder() }
        }
    }

    final class Coordinator {
        var focused = false
    }
}
#endif
