import SwiftUI

/// Shows a tab's long-lived Metal view. The view belongs to the tab's
/// `GraphicalController`, so it keeps its last frame when this wrapper is rebuilt.
#if os(macOS)
struct GraphicalHostView: NSViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeNSView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateNSView(_ view: MetalSessionView, context: Context) {
        guard focused else { return }
        DispatchQueue.main.async {
            if let window = view.window, window.firstResponder !== view { window.makeFirstResponder(view) }
        }
    }
}
#else
struct GraphicalHostView: UIViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeUIView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateUIView(_ view: MetalSessionView, context: Context) {}
}
#endif
