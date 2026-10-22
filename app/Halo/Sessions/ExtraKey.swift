import Foundation

/// A key on the iPhone/iPad extra keys row and the bytes it sends.
enum ExtraKey: Hashable, CaseIterable {
    case esc, tab, up, down, left, right, pipe, tilde, slash, dash
    case f1, f2, f3, f4, f5, f6, f7, f8, f9, f10, f11, f12
    case home, end, pageUp, pageDown

    static let firstPage: [ExtraKey] = [.esc, .tab, .left, .up, .down, .right, .pipe, .tilde, .slash, .dash]
    static let secondPage: [ExtraKey] = [.f1, .f2, .f3, .f4, .f5, .f6, .f7, .f8, .f9, .f10, .f11, .f12,
                                         .home, .end, .pageUp, .pageDown]

    var title: String {
        switch self {
        case .esc: "esc"
        case .tab: "tab"
        case .up: "↑"
        case .down: "↓"
        case .left: "←"
        case .right: "→"
        case .pipe: "|"
        case .tilde: "~"
        case .slash: "/"
        case .dash: "-"
        case .home: "home"
        case .end: "end"
        case .pageUp: "pg↑"
        case .pageDown: "pg↓"
        default: "F\(fNumber ?? 0)"
        }
    }

    var accessibilityLabel: String {
        switch self {
        case .up: "Up arrow"
        case .down: "Down arrow"
        case .left: "Left arrow"
        case .right: "Right arrow"
        case .pageUp: "Page up"
        case .pageDown: "Page down"
        case .pipe: "Vertical bar"
        default: title
        }
    }

    private var fNumber: Int? {
        let fs: [ExtraKey] = [.f1, .f2, .f3, .f4, .f5, .f6, .f7, .f8, .f9, .f10, .f11, .f12]
        return fs.firstIndex(of: self).map { $0 + 1 }
    }

    /// The bytes to send. Arrows, Home and End follow the terminal's cursor-key mode
    /// (`applicationCursor`: ESC O x instead of ESC [ x), as xterm does.
    func bytes(applicationCursor: Bool) -> [UInt8] {
        let esc: UInt8 = 0x1b
        func csi(_ s: String) -> [UInt8] { [esc, UInt8(ascii: "[")] + Array(s.utf8) }
        func ss3(_ s: String) -> [UInt8] { [esc, UInt8(ascii: "O")] + Array(s.utf8) }
        func cursor(_ c: String) -> [UInt8] { applicationCursor ? ss3(c) : csi(c) }
        switch self {
        case .esc: return [esc]
        case .tab: return [0x09]
        case .up: return cursor("A")
        case .down: return cursor("B")
        case .right: return cursor("C")
        case .left: return cursor("D")
        case .home: return cursor("H")
        case .end: return cursor("F")
        case .pipe: return Array("|".utf8)
        case .tilde: return Array("~".utf8)
        case .slash: return Array("/".utf8)
        case .dash: return Array("-".utf8)
        case .pageUp: return csi("5~")
        case .pageDown: return csi("6~")
        case .f1: return ss3("P")
        case .f2: return ss3("Q")
        case .f3: return ss3("R")
        case .f4: return ss3("S")
        case .f5: return csi("15~")
        case .f6: return csi("17~")
        case .f7: return csi("18~")
        case .f8: return csi("19~")
        case .f9: return csi("20~")
        case .f10: return csi("21~")
        case .f11: return csi("23~")
        case .f12: return csi("24~")
        }
    }
}

/// A sticky modifier on the extra keys row: one tap latches it for the next key,
/// a second tap locks it on, a third turns it off.
enum StickyState: Equatable {
    case off, latched, locked

    var next: StickyState {
        switch self {
        case .off: .latched
        case .latched: .locked
        case .locked: .off
        }
    }

    /// After a key is typed, a latch releases; a lock stays.
    var afterKey: StickyState { self == .latched ? .off : self }
}
