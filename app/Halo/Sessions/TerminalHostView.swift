import SwiftTerm
import SwiftUI

/// Shows a tab's long-lived terminal view. The view belongs to the tab's
/// `TerminalController`, not to SwiftUI, so it keeps its contents when this
/// wrapper is rebuilt.
#if os(macOS)
struct TerminalHostView: NSViewRepresentable {
    let terminal: TerminalController
    let focused: Bool

    func makeNSView(context: Context) -> TerminalView {
        terminal.view.setAccessibilityIdentifier("terminal")
        return terminal.view
    }

    func updateNSView(_ view: TerminalView, context: Context) {
        guard focused else { return }
        DispatchQueue.main.async {
            if let window = view.window, window.firstResponder !== view { window.makeFirstResponder(view) }
        }
    }
}
#else
struct TerminalHostView: UIViewRepresentable {
    let terminal: TerminalController
    let focused: Bool

    func makeUIView(context: Context) -> TerminalView {
        terminal.view.accessibilityIdentifier = "terminal"
        ExtraKeysBar.install(on: terminal)
        return terminal.view
    }

    func updateUIView(_ view: TerminalView, context: Context) {
        guard focused else { return }
        DispatchQueue.main.async {
            if view.window != nil, !view.isFirstResponder { _ = view.becomeFirstResponder() }
        }
    }
}
#endif
