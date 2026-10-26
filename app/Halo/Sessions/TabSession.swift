import Foundation

/// A tab's live Rust session: SSH for a terminal tab, VNC or Screen Sharing
/// for a graphical one. Both share the event stream and prompt answers.
enum TabSession {
    case ssh(SshSession)
    case graphical(GraphicalSession)

    func nextEvent() async -> SessionEvent {
        switch self {
        case .ssh(let s): await s.nextEvent()
        case .graphical(let s): await s.nextEvent()
        }
    }

    /// Answers a host-key prompt (SSH) or an insecure-connection prompt (graphical).
    func answerTrust(promptId: UInt64, trust: Bool) {
        switch self {
        case .ssh(let s): s.answerTrust(promptId: promptId, trust: trust)
        case .graphical(let s): s.answerTrust(promptId: promptId, trust: trust)
        }
    }

    func answerCredential(promptId: UInt64, answer: CredentialAnswer?) {
        switch self {
        case .ssh(let s): s.answerCredential(promptId: promptId, answer: answer)
        case .graphical(let s): s.answerCredential(promptId: promptId, answer: answer)
        }
    }

    func reconnect() {
        switch self {
        case .ssh(let s): s.reconnect()
        case .graphical(let s): s.reconnect()
        }
    }

    func close() {
        switch self {
        case .ssh(let s): s.close()
        case .graphical(let s): s.close()
        }
    }
}
