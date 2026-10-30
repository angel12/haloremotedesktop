import Foundation

/// USB HID keyboard usages (page 7), which `InputEvent.key` carries. iOS
/// hardware keys report them directly; the Mac's key codes map to them
/// through `MacKeyCodes`.
enum HIDUsage {
    static let a: UInt32 = 0x04
    static let l: UInt32 = 0x0f
    static let q: UInt32 = 0x14
    static let r: UInt32 = 0x15
    static let v: UInt32 = 0x19
    static let returnKey: UInt32 = 0x28
    static let escape: UInt32 = 0x29
    static let deleteBackward: UInt32 = 0x2a
    static let tab: UInt32 = 0x2b
    static let space: UInt32 = 0x2c
    static let capsLock: UInt32 = 0x39
    static let f1: UInt32 = 0x3a
    static let home: UInt32 = 0x4a
    static let pageUp: UInt32 = 0x4b
    static let deleteForward: UInt32 = 0x4c
    static let end: UInt32 = 0x4d
    static let pageDown: UInt32 = 0x4e
    static let right: UInt32 = 0x4f
    static let left: UInt32 = 0x50
    static let down: UInt32 = 0x51
    static let up: UInt32 = 0x52
    static let leftControl: UInt32 = 0xe0
    static let leftShift: UInt32 = 0xe1
    static let leftAlt: UInt32 = 0xe2
    static let leftGUI: UInt32 = 0xe3
    static let rightControl: UInt32 = 0xe4
    static let rightShift: UInt32 = 0xe5
    static let rightAlt: UInt32 = 0xe6
    static let rightGUI: UInt32 = 0xe7

    /// F1–F24.
    static func function(_ n: Int) -> UInt32 {
        n <= 12 ? f1 + UInt32(n - 1) : 0x68 + UInt32(n - 13)
    }

    static func isModifier(_ usage: UInt32) -> Bool { (leftControl...rightGUI).contains(usage) }
}

/// A Mac key event's kind: a key went down or up, or the modifier flags changed.
enum MacKeyKind {
    case down, up, flagsChanged
}

/// The keys held down on the remote, so they can be let go when Halo stops
/// sending keys (focus moves, the app goes to the background), and the
/// ⌃⌥⌘ chord that gives the keyboard back to Halo: press all three together,
/// then let go of them, with no other key in between.
struct HeldKeys {
    private(set) var held: [UInt32] = []
    /// ⌃, ⌥ and ⌘ are all down, with no other key so far.
    private var chord = false
    /// Another key went down while one of them was held: a shortcut for the remote.
    private var spoiled = false

    /// A key went down or up. Returns the event to send (a repeat of a held
    /// key is sent again, as autorepeat) and whether the ⌃⌥⌘ chord just ended.
    mutating func key(_ usage: UInt32, down: Bool) -> (event: InputEvent?, releaseKeyboard: Bool) {
        if down {
            if !HIDUsage.isModifier(usage), held.contains(where: Self.isChordKey) {
                spoiled = true
                chord = false
            }
            if !held.contains(usage) { held.append(usage) }
            if holdsChord, !spoiled { chord = true }
            return (.key(usage: usage, down: true), false)
        }
        guard let i = held.firstIndex(of: usage) else { return (nil, false) }
        held.remove(at: i)
        let noneLeft = !held.contains(where: Self.isChordKey)
        let ended = chord && noneLeft
        if noneLeft {
            chord = false
            spoiled = false
        }
        return (.key(usage: usage, down: false), ended)
    }

    func isHeld(_ usage: UInt32) -> Bool { held.contains(usage) }

    /// Lets go of everything, most recent first.
    mutating func releaseAll() -> [InputEvent] {
        defer {
            held = []
            chord = false
            spoiled = false
        }
        return held.reversed().map { .key(usage: $0, down: false) }
    }

    private var holdsChord: Bool {
        held.contains { $0 == HIDUsage.leftControl || $0 == HIDUsage.rightControl }
            && held.contains { $0 == HIDUsage.leftAlt || $0 == HIDUsage.rightAlt }
            && held.contains { $0 == HIDUsage.leftGUI || $0 == HIDUsage.rightGUI }
    }

    private static func isChordKey(_ usage: UInt32) -> Bool {
        [HIDUsage.leftControl, HIDUsage.rightControl, HIDUsage.leftAlt, HIDUsage.rightAlt,
         HIDUsage.leftGUI, HIDUsage.rightGUI].contains(usage)
    }
}

/// A shortcut the Send Keys menu sends: its keys pressed in order, then
/// released in reverse.
struct KeyCombo: Identifiable, Equatable {
    let title: String
    let usages: [UInt32]

    var id: String { title }

    var events: [InputEvent] {
        usages.map { .key(usage: $0, down: true) } + usages.reversed().map { .key(usage: $0, down: false) }
    }

    /// The Send Keys menu: shortcuts the local system would keep for itself.
    static let sendKeys: [KeyCombo] = [
        KeyCombo(title: "⌘Q", usages: [HIDUsage.leftGUI, HIDUsage.q]),
        KeyCombo(title: "⌘Tab", usages: [HIDUsage.leftGUI, HIDUsage.tab]),
        KeyCombo(title: "⌃⌥Delete", usages: [HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.deleteForward]),
        KeyCombo(title: "⌘Space", usages: [HIDUsage.leftGUI, HIDUsage.space]),
    ]

    /// RDP's Send Keys menu: Windows shortcuts. Ctrl+Alt+Del is sent as
    /// those keys, which Windows takes as the secure attention sequence over
    /// RDP; its own client sends them when you press Ctrl+Alt+End.
    static let windowsKeys: [KeyCombo] = [
        KeyCombo(title: "Ctrl+Alt+Del", usages: [HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.deleteForward]),
        KeyCombo(title: "Win", usages: [HIDUsage.leftGUI]),
        KeyCombo(title: "Win+R", usages: [HIDUsage.leftGUI, HIDUsage.r]),
        KeyCombo(title: "Win+L", usages: [HIDUsage.leftGUI, HIDUsage.l]),
        KeyCombo(title: "Alt+Tab", usages: [HIDUsage.leftAlt, HIDUsage.tab]),
        KeyCombo(title: "Alt+F4", usages: [HIDUsage.leftAlt, HIDUsage.function(4)]),
    ]

    /// The Send Keys menu for a connection's protocol. Every one also has F1–F12.
    static func sendKeys(for tag: ProtocolTag) -> [KeyCombo] {
        tag == .rdp ? windowsKeys : sendKeys
    }

    static let functionKeys: [KeyCombo] = (1...12).map { KeyCombo(title: "F\($0)", usages: [HIDUsage.function($0)]) }
}

/// What the extra keys row calls its ⌘ key, which sends the Windows key on
/// RDP (Super on VNC): RDP tabs call it "Win".
struct CommandKeyLabel: Equatable {
    let title: String
    let accessibilityLabel: String

    init(for tag: ProtocolTag) {
        (title, accessibilityLabel) = tag == .rdp ? ("Win", "Windows key") : ("⌘", "Command")
    }
}

/// The extra keys row's modifiers for a remote screen (⌃, ⌥ and ⌘): a tap
/// latches one for the next key, a second locks it, a third turns it off.
/// A key typed while any is on is sent inside its presses.
struct StickyModifiers: Equatable {
    var control: StickyState = .off
    var option: StickyState = .off
    var command: StickyState = .off

    var isEmpty: Bool { control == .off && option == .off && command == .off }

    /// The events for one typed key (or piece of text), inside the modifiers
    /// that are on. Latched ones then turn off.
    mutating func wrap(_ events: [InputEvent]) -> [InputEvent] {
        let usages = [(control, HIDUsage.leftControl), (option, HIDUsage.leftAlt), (command, HIDUsage.leftGUI)]
            .filter { $0.0 != .off }.map(\.1)
        control = control.afterKey
        option = option.afterKey
        command = command.afterKey
        return usages.map { .key(usage: $0, down: true) } + events
            + usages.reversed().map { .key(usage: $0, down: false) }
    }
}

extension ExtraKey {
    /// The key a remote screen gets for this extra key; `nil` for the ones
    /// that are characters (`| ~ / -`), which are typed as text.
    var usage: UInt32? {
        switch self {
        case .esc: HIDUsage.escape
        case .tab: HIDUsage.tab
        case .up: HIDUsage.up
        case .down: HIDUsage.down
        case .left: HIDUsage.left
        case .right: HIDUsage.right
        case .home: HIDUsage.home
        case .end: HIDUsage.end
        case .pageUp: HIDUsage.pageUp
        case .pageDown: HIDUsage.pageDown
        case .pipe, .tilde, .slash, .dash: nil
        case .f1: HIDUsage.function(1)
        case .f2: HIDUsage.function(2)
        case .f3: HIDUsage.function(3)
        case .f4: HIDUsage.function(4)
        case .f5: HIDUsage.function(5)
        case .f6: HIDUsage.function(6)
        case .f7: HIDUsage.function(7)
        case .f8: HIDUsage.function(8)
        case .f9: HIDUsage.function(9)
        case .f10: HIDUsage.function(10)
        case .f11: HIDUsage.function(11)
        case .f12: HIDUsage.function(12)
        }
    }

    /// The events a remote screen gets for this key: a press, or the text.
    var remoteEvents: [InputEvent] {
        if let usage { return [.key(usage: usage, down: true), .key(usage: usage, down: false)] }
        return [.text(text: title)]
    }
}
