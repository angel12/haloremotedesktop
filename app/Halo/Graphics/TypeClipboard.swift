import Foundation

/// Type Clipboard's checks (spec §7). A KVM types the clipboard as key
/// presses, so long text and characters it can't type are asked about first.
enum TypeClipboard {
    /// Text longer than this many characters asks first.
    static let confirmAbove = 1024
    /// Text over this many UTF-8 bytes isn't typed at all, as for Paste to Remote.
    static let maxBytes = 1024 * 1024
    static let tooLargeNotice = "Clipboard text is too large. Copy at most 1 MiB and try again."

    struct Question: Equatable {
        var title: String
        var message: String
    }

    enum Check: Equatable {
        case nothing
        case tooLarge
        case ready
        case confirm(Question)
    }

    /// `untypable` lists the characters the KVM can't type: Rust's
    /// `pikvmUntypableCharacters` (tests pass their own).
    static func check(_ text: String,
                      untypable: (String) -> [String] = { pikvmUntypableCharacters(text: $0) }) -> Check {
        if text.isEmpty { return .nothing }
        if text.utf8.count > maxBytes { return .tooLarge }
        let long = text.count > confirmAbove
        let skipped = untypable(text)
        if !long && skipped.isEmpty { return .ready }
        var paragraphs: [String] = []
        if long {
            paragraphs.append("Halo types the clipboard as key presses, so this takes a while. "
                + "Keep the computer's window in front until it's done.")
        }
        if !skipped.isEmpty {
            let pronoun = skipped.count == 1 ? "it" : "them"
            paragraphs.append("The KVM can't type \(list(skipped)), so Halo will skip \(pronoun).")
        }
        let title = long ? "Type \(text.count) Characters?" : "Skip Some Characters?"
        return .confirm(Question(title: title, message: paragraphs.joined(separator: "\n\n")))
    }

    /// "“é”", "“é” and “ü”", "“a”, “b” and “c”"; past five, "and N more".
    static func list(_ characters: [String]) -> String {
        var items = characters.prefix(5).map { "\u{201C}\($0)\u{201D}" }
        if characters.count > 5 { items.append("\(characters.count - 5) more") }
        guard let last = items.popLast() else { return "" }
        return items.isEmpty ? last : items.joined(separator: ", ") + " and " + last
    }
}
