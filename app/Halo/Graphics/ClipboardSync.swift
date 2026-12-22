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
    /// nil defers a local file copy until the user explicitly pastes.
    func readRDP(includeFiles: Bool) throws -> [ClipboardPart]?
    func writeRDP(_ parts: [ClipboardPart]) -> Bool
    /// The changeCount right after Halo wrote remote content. Shared by every
    /// controller using this pasteboard, so no tab sends another's content back.
    var remoteChangeCount: Int? { get set }
}

@MainActor
final class SystemPasteboard: PasteboardAccess {
    static let shared = SystemPasteboard()
    var remoteChangeCount: Int?
    var stagedFiles: URL?

    #if os(macOS)
    let board: NSPasteboard
    init(board: NSPasteboard = .general) { self.board = board }

    var changeCount: Int { board.changeCount }
    var concealed: Bool {
        // Password managers mark secrets as concealed or transient: never send those.
        let types = board.types?.map(\.rawValue) ?? []
        return types.contains("org.nspasteboard.ConcealedType") || types.contains("org.nspasteboard.TransientType")
    }
    var string: String? {
        guard !concealed else { return nil }
        return board.string(forType: .string)
    }

    func setString(_ text: String) {
        board.clearContents()
        board.setString(text, forType: .string)
    }
    #else
    var changeCount: Int { UIPasteboard.general.changeCount }
    var string: String? { UIPasteboard.general.string }

    func setString(_ text: String) {
        UIPasteboard.general.string = text
    }
    #endif
}

/// When content moves between the pasteboard and the remote clipboard (spec §8).
/// Nothing moves when the connection's clipboard setting is off or it's
/// view-only. The Mac sends the pasteboard when the screen gains focus and
/// whenever it changes while focused, and takes remote content at any time. iOS
/// sends only on request (Paste to Remote, ⌘V), so its paste prompt shows
/// only then, and takes remote content only while the tab is in front.
struct ClipboardSync {
    var enabled = true
    // File streaming is opt-in on the wire. A new connection must negotiate it.
    var fileStreaming = false
    var lastSentText: String?

    mutating func sent(_ parts: [ClipboardPart], changeCount: Int) {
        sent(changeCount: changeCount)
        lastSentText = nil
        for case .text(let text) in parts { lastSentText = text }
    }

    func checkSupport(_ parts: [ClipboardPart]) throws {
        if case .file = parts.first, !fileStreaming { throw ClipboardError.fileStreamingUnavailable }
    }
    /// The Mac's rules; iOS's otherwise.
    let automatic: Bool
    /// The last pasteboard change processed locally or written from the remote.
    private(set) var seen: Int?
    /// Retry this change only on explicit paste, never on a polling tick.
    private var pasteOnly: Int?
    private var localOffer: Int?
    private var retryAfterEcho: Int?

    // Suppress polling while waiting for a possible echo. An explicit paste
    // can still send a fresh local copy, but not a previously deferred file.
    mutating func remoteOffer(changeCount: Int) {
        // Repeated format lists cannot change the eligibility of this copy.
        guard retryAfterEcho != changeCount else { return }
        let fresh = changeCount != seen
        let pending = lastSentText != nil && needsPaste(changeCount: changeCount)
        wrote(changeCount: changeCount)
        if pending {
            retryAfterEcho = changeCount
            if fresh { pasteOnly = changeCount }
        }
    }

    mutating func receivedEcho(changeCount: Int) {
        if retryAfterEcho == changeCount { seen = nil }
        retryAfterEcho = nil
    }

    mutating func sent(changeCount: Int) {
        wrote(changeCount: changeCount)
        localOffer = changeCount
    }

    /// The fresh RDP worker no longer owns the bytes. Retry on an explicit
    /// paste only, so reconnecting cannot overwrite the Windows clipboard.
    mutating func reconnected() {
        retryAfterEcho = nil
        fileStreaming = false
        lastSentText = nil
        if let localOffer, seen == localOffer { pasteOnly = localOffer }
    }

    func needsPaste(changeCount: Int) -> Bool {
        changeCount != seen || pasteOnly == changeCount
    }

    #if os(macOS)
    static let platform = ClipboardSync(automatic: true)
    #else
    static let platform = ClipboardSync(automatic: false)
    #endif

    init(automatic: Bool) {
        self.automatic = automatic
    }

    /// With focus (Mac): whether to send the pasteboard as it is now.
    mutating func shouldSend(changeCount: Int, forPaste: Bool = false) -> Bool {
        guard enabled, automatic || forPaste else { return false }
        guard changeCount != seen || (forPaste && pasteOnly == changeCount) else { return false }
        retryAfterEcho = nil
        localOffer = nil
        pasteOnly = nil
        seen = changeCount
        return true
    }

    mutating func sendRejected(changeCount: Int) {
        pasteOnly = changeCount
    }

    /// Content from the remote: whether to put it on the pasteboard.
    func shouldWrite(isFront: Bool) -> Bool {
        enabled && (automatic || isFront)
    }

    /// This copy has already reached the other side.
    mutating func wrote(changeCount: Int) {
        retryAfterEcho = nil
        localOffer = nil
        pasteOnly = nil
        seen = changeCount
    }

    /// A new session: its remote hasn't seen the pasteboard yet.
    mutating func reset() {
        retryAfterEcho = nil
        fileStreaming = false
        lastSentText = nil
        localOffer = nil
        seen = nil
        pasteOnly = nil
    }
}
