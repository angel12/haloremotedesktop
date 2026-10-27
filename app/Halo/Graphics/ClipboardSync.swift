import Foundation
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The system pasteboard as the clipboard sync sees it (tests use a fake).
@MainActor
protocol PasteboardAccess: AnyObject {
    var changeCount: Int { get }
    /// Reading it on iOS can show the system's paste prompt: only on request.
    var string: String? { get }
    func setString(_ text: String)
    /// The changeCount right after Halo wrote a remote's text. Shared by every
    /// controller using this pasteboard, so no tab sends another's text back.
    var remoteChangeCount: Int? { get set }
}

@MainActor
final class SystemPasteboard: PasteboardAccess {
    static let shared = SystemPasteboard()
    var remoteChangeCount: Int?

    #if os(macOS)
    var changeCount: Int { NSPasteboard.general.changeCount }
    var string: String? {
        // Password managers mark secrets as concealed or transient: never send those.
        let types = NSPasteboard.general.types?.map(\.rawValue) ?? []
        if types.contains("org.nspasteboard.ConcealedType") || types.contains("org.nspasteboard.TransientType") {
            return nil
        }
        return NSPasteboard.general.string(forType: .string)
    }

    func setString(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
    #else
    var changeCount: Int { UIPasteboard.general.changeCount }
    var string: String? { UIPasteboard.general.string }

    func setString(_ text: String) {
        UIPasteboard.general.string = text
    }
    #endif
}

/// When text moves between the pasteboard and the remote clipboard (spec §8).
/// Nothing moves when the connection's clipboard setting is off or it's
/// view-only. The Mac sends the pasteboard when the screen gains focus and
/// whenever it changes while focused, and takes remote text at any time. iOS
/// sends only on request (Paste to Remote, ⌘V), so its paste prompt shows
/// only then, and takes remote text only while the tab is in front.
struct ClipboardSync {
    var enabled = true
    /// The Mac's rules; iOS's otherwise.
    let automatic: Bool
    /// The pasteboard change last sent, or written from the remote: it isn't sent (again).
    private(set) var seen: Int?

    #if os(macOS)
    static let platform = ClipboardSync(automatic: true)
    #else
    static let platform = ClipboardSync(automatic: false)
    #endif

    init(automatic: Bool) {
        self.automatic = automatic
    }

    /// With focus (Mac): whether to send the pasteboard as it is now.
    mutating func shouldSend(changeCount: Int) -> Bool {
        guard enabled, automatic, changeCount != seen else { return false }
        seen = changeCount
        return true
    }

    /// Text from the remote: whether to put it on the pasteboard.
    func shouldWrite(isFront: Bool) -> Bool {
        enabled && (automatic || isFront)
    }

    /// The pasteboard now holds the remote's text; don't send it back.
    mutating func wrote(changeCount: Int) {
        seen = changeCount
    }

    /// A new session: its remote hasn't seen the pasteboard yet.
    mutating func reset() {
        seen = nil
    }
}
