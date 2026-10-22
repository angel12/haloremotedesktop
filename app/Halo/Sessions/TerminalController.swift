import Foundation
import SwiftTerm
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// Owns one tab's SwiftTerm view for the tab's whole life, so its screen and
/// 10,000 lines of scrollback survive the view hierarchy being rebuilt (tab
/// switches, locking, rotating). SwiftTerm does the emulation; this class only
/// moves bytes and settings.
@MainActor
final class TerminalController: NSObject {
    let view: TerminalView
    /// Bytes the user typed, for the remote shell.
    var onInput: (([UInt8]) -> Void)?
    /// The terminal's size in cells, after layout settles (debounced).
    var onResize: ((Int, Int) -> Void)?
    var onTitle: ((String) -> Void)?
    var onBell: (() -> Void)?

    private(set) var appearance: TerminalAppearance
    /// ⌘+ / ⌘− steps for this tab only; not saved.
    private(set) var fontDelta: Double = 0
    private var resizeTask: Task<Void, Never>?
    private var darkMode = false

    static let scrollback = 10_000
    static let resizeDebounce: Duration = .milliseconds(150)

    init(appearance: TerminalAppearance) {
        self.appearance = appearance
        var options = TerminalOptions.default
        options.scrollback = Self.scrollback
        // Steady, like Terminal.app's default; programs can still ask for a blinking one.
        // (A blinking caret also keeps UI tests from ever seeing the app idle.)
        options.cursorStyle = .steadyBlock
        view = TerminalView(frame: CGRect(x: 0, y: 0, width: 640, height: 400), font: nil, options: options)
        super.init()
        view.terminalDelegate = self
        view.optionAsMetaKey = true
        applyAppearance()
    }

    var cols: Int { view.getTerminal().cols }
    var rows: Int { view.getTerminal().rows }

    /// Whether arrows should send application-mode sequences.
    var applicationCursor: Bool { view.getTerminal().applicationCursor }

    func feed(_ bytes: Data) {
        view.feed(byteArray: ArraySlice(bytes))
    }

    /// A dim one-line marker, e.g. after a reconnect.
    func feedMarker(_ text: String) {
        view.feed(text: "\r\n\u{1b}[2m── \(text) ──\u{1b}[0m\r\n")
    }

    /// Sends bytes as if typed (the extra keys row).
    func type(_ bytes: [UInt8]) {
        onInput?(bytes)
    }

    func update(appearance: TerminalAppearance) {
        guard appearance != self.appearance else { return }
        self.appearance = appearance
        applyAppearance()
    }

    func setDarkMode(_ dark: Bool) {
        guard dark != darkMode else { return }
        darkMode = dark
        applyAppearance()
    }

    func adjustFont(by step: Double) {
        fontDelta = max(-8, min(24, fontDelta + step))
        applyAppearance()
    }

    func resetFont() {
        fontDelta = 0
        applyAppearance()
    }

    var effectiveFontSize: Double { max(6, appearance.fontSize + fontDelta) }

    private func applyAppearance() {
        let size = CGFloat(effectiveFontSize)
        #if os(macOS)
        let font = (appearance.fontFamily == "SF Mono" ? nil : NSFont(name: appearance.fontFamily, size: size))
            ?? NSFont.monospacedSystemFont(ofSize: size, weight: .regular)
        #else
        let font = (appearance.fontFamily == "SF Mono" ? nil : UIFont(name: appearance.fontFamily, size: size))
            ?? UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
        #endif
        view.font = font
        let palette = appearance.theme.palette(dark: darkMode)
        view.installColors(palette.ansi.map(Self.color))
        view.nativeForegroundColor = Self.native(palette.foreground)
        view.nativeBackgroundColor = Self.native(palette.background)
        view.caretColor = Self.native(palette.cursor)
    }

    private static func color(_ rgb: UInt32) -> SwiftTerm.Color {
        SwiftTerm.Color(red8: UInt16((rgb >> 16) & 0xFF), green8: UInt16((rgb >> 8) & 0xFF), blue8: UInt16(rgb & 0xFF))
    }

    #if os(macOS)
    private static func native(_ rgb: UInt32) -> NSColor {
        NSColor(srgbRed: CGFloat((rgb >> 16) & 0xFF) / 255, green: CGFloat((rgb >> 8) & 0xFF) / 255,
                blue: CGFloat(rgb & 0xFF) / 255, alpha: 1)
    }
    #else
    private static func native(_ rgb: UInt32) -> UIColor {
        UIColor(red: CGFloat((rgb >> 16) & 0xFF) / 255, green: CGFloat((rgb >> 8) & 0xFF) / 255,
                blue: CGFloat(rgb & 0xFF) / 255, alpha: 1)
    }
    #endif

    private func scheduleResize(cols: Int, rows: Int) {
        resizeTask?.cancel()
        resizeTask = Task { [weak self] in
            try? await Task.sleep(for: Self.resizeDebounce)
            guard !Task.isCancelled else { return }
            self?.onResize?(cols, rows)
        }
    }
}

extension TerminalController: @preconcurrency TerminalViewDelegate {
    func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
        scheduleResize(cols: newCols, rows: newRows)
    }

    func setTerminalTitle(source: TerminalView, title: String) {
        onTitle?(title)
    }

    func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}

    func send(source: TerminalView, data: ArraySlice<UInt8>) {
        onInput?(Array(data))
    }

    func scrolled(source: TerminalView, position: Double) {}

    func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

    func bell(source: TerminalView) {
        onBell?()
    }

    func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
        guard let url = URL(string: link), ["http", "https"].contains(url.scheme?.lowercased()) else { return }
        #if os(macOS)
        NSWorkspace.shared.open(url)
        #else
        UIApplication.shared.open(url)
        #endif
    }
}
