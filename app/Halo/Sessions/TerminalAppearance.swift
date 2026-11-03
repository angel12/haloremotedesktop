import Foundation

/// A built-in terminal color theme. Ids match the Rust inspector's `ssh.theme` choices.
enum TerminalTheme: String, CaseIterable {
    /// White on black; the built-in default.
    case dark
    /// Follows light and dark mode.
    case system = "default"
    case solarizedDark = "solarized-dark"
    case solarizedLight = "solarized-light"
    case dracula

    /// Unknown names (from a newer version) fall back to the default theme.
    init(id: String) {
        self = TerminalTheme(rawValue: id) ?? .dark
    }

    struct Palette: Equatable {
        /// The 16 ANSI colors, as 0xRRGGBB.
        var ansi: [UInt32]
        var foreground: UInt32
        var background: UInt32
        var cursor: UInt32
    }

    /// The colors to use; `default` follows light and dark mode.
    func palette(dark: Bool) -> Palette {
        switch self {
        case .dark:
            return Palette(ansi: Self.xterm, foreground: 0xFFFFFF, background: 0x000000, cursor: 0xFFFFFF)
        case .system:
            return dark
                ? Palette(ansi: Self.xterm, foreground: 0xE5E5E5, background: 0x1E1E1E, cursor: 0xE5E5E5)
                : Palette(ansi: Self.xterm, foreground: 0x1D1D1F, background: 0xFFFFFF, cursor: 0x1D1D1F)
        case .solarizedDark:
            return Palette(ansi: Self.solarized, foreground: 0x839496, background: 0x002B36, cursor: 0x93A1A1)
        case .solarizedLight:
            return Palette(ansi: Self.solarized, foreground: 0x657B83, background: 0xFDF6E3, cursor: 0x586E75)
        case .dracula:
            return Palette(ansi: Self.draculaAnsi, foreground: 0xF8F8F2, background: 0x282A36, cursor: 0xF8F8F2)
        }
    }

    private static let xterm: [UInt32] = [
        0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x0000EE, 0xCD00CD, 0x00CDCD, 0xE5E5E5,
        0x7F7F7F, 0xFF0000, 0x00FF00, 0xFFFF00, 0x5C5CFF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
    ]
    private static let solarized: [UInt32] = [
        0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
        0x002B36, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
    ]
    private static let draculaAnsi: [UInt32] = [
        0x21222C, 0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD, 0xF8F8F2,
        0x6272A4, 0xFF6E6E, 0x69FF94, 0xFFFFA5, 0xD6ACFF, 0xFF92DF, 0xA4FFFF, 0xFFFFFF,
    ]
}

/// Font and colors for one connection, from its effective SSH settings.
struct TerminalAppearance: Equatable {
    var fontFamily: String
    var fontSize: Double
    var theme: TerminalTheme

    #if os(iOS)
    /// SF Mono 12 on iPhone and iPad, unless the setting says otherwise.
    static let builtInSize: Double = 12
    #else
    static let builtInSize: Double = 13
    #endif

    static let standard = TerminalAppearance(fontFamily: "SF Mono", fontSize: builtInSize, theme: .dark)

    /// Reads `ssh.font_family`, `ssh.font_size` and `ssh.theme` from an endpoint's inspector
    /// model. A size left at Halo's default uses the platform size above.
    init(model: InspectorModel?) {
        self = .standard
        guard let model else { return }
        for field in model.sections.flatMap(\.fields) {
            switch (field.key, field.value) {
            case ("ssh.font_family", .text(let name)) where !name.isEmpty:
                fontFamily = name
            case ("ssh.font_size", .integer(let size)) where field.origin != .builtIn:
                fontSize = Double(size)
            case ("ssh.theme", .choice(let id)), ("ssh.theme", .text(let id)):
                theme = TerminalTheme(id: id)
            default:
                break
            }
        }
    }

    init(fontFamily: String, fontSize: Double, theme: TerminalTheme) {
        self.fontFamily = fontFamily
        self.fontSize = fontSize
        self.theme = theme
    }
}
