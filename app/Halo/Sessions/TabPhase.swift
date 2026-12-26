import Foundation

/// Where a tab's session stands, as the tab bar and overlays show it.
enum TabPhase: Equatable {
    /// Restored from the last launch, or closed from a prompt: offers Connect.
    case notConnected
    case connecting
    case authenticating
    case connected
    case reconnecting(attempt: UInt32, nextRetrySecs: UInt32)
    case closed(CloseReason)
    /// The connection can't be opened (in the Trash, no address, locked...): offers only Close.
    case unavailable(String)
    /// Proxmox: the guest is off. The session waits for Start or Close and doesn't retry.
    case guestOff

    init(_ state: SessionState) {
        switch state {
        case .connecting: self = .connecting
        case .authenticating: self = .authenticating
        case .connected: self = .connected
        case .reconnecting(let attempt, let secs): self = .reconnecting(attempt: attempt, nextRetrySecs: secs)
        case .guestOff: self = .guestOff
        }
    }

    enum Dot: Equatable {
        case green, amber, red, grey
    }

    var dot: Dot {
        switch self {
        case .connected: .green
        case .connecting, .authenticating, .reconnecting: .amber
        case .closed, .unavailable: .red
        case .notConnected, .guestOff: .grey
        }
    }

    /// A session object exists and may still produce events.
    var isLive: Bool {
        switch self {
        case .connecting, .authenticating, .connected, .reconnecting, .guestOff: true
        case .notConnected, .closed, .unavailable: false
        }
    }

    /// For VoiceOver and UI tests.
    var accessibilityValue: String {
        switch self {
        case .notConnected: "not connected"
        case .connecting: "connecting"
        case .authenticating: "signing in"
        case .connected: "connected"
        case .reconnecting: "reconnecting"
        case .closed: "closed"
        case .unavailable: "unavailable"
        case .guestOff: "off"
        }
    }
}

/// A question a session is waiting on.
enum TabPrompt: Equatable, Identifiable {
    case trust(promptId: UInt64, host: String, port: UInt16, keyType: String, fingerprint: String, kind: TrustKind)
    case credential(promptId: UInt64, kind: CredentialPromptKind, reason: PromptReason, canSave: Bool,
                    savingReplaces: Bool, message: String?)
    case kbd(promptId: UInt64, name: String, instructions: String, prompts: [KbdQuestion])
    /// VNC and Screen Sharing: go ahead unencrypted, or without a password?
    case insecure(promptId: UInt64, host: String, port: UInt16, kind: InsecureKind)
    /// RDP and Proxmox: trust this certificate (new, or changed since it was pinned)?
    case certificate(promptId: UInt64, details: CertificateDetails)
    /// Proxmox: the guest is stopped; start it and connect?
    case startGuest(promptId: UInt64, name: String)

    var id: UInt64 {
        switch self {
        case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _, _), .kbd(let id, _, _, _),
             .insecure(let id, _, _, _), .certificate(let id, _), .startGuest(let id, _): id
        }
    }
}

extension InsecureKind {
    /// What the insecure-connection prompt says (spec §6). Screen Sharing
    /// protects the password; plain VNC doesn't.
    func explanation(screenSharing: Bool) -> String {
        switch self {
        case .unencrypted:
            screenSharing
                ? "This connection isn't encrypted. Your password is protected, but the screen and keyboard "
                    + "aren't. Use it on trusted networks or through a VPN."
                : "This connection isn't encrypted. The screen, keyboard and password aren't protected. "
                    + "Use it on trusted networks or through a VPN."
        case .noPassword:
            "This VNC server doesn't ask for a password."
        }
    }

    var confirmTitle: String {
        switch self {
        case .unencrypted: "Continue"
        case .noPassword: "Connect"
        }
    }
}

extension CloseReason {
    /// Server messages and error details can include private session data.
    var diagnosticName: String {
        switch self {
        case .network(let kind): "network(\(kind))"
        case .authFailed: "authFailed"
        case .trustRejected: "trustRejected"
        case .hostKeyChanged: "hostKeyChanged"
        case .unsupported: "unsupported"
        case .remoteClosed: "remoteClosed"
        case .userClosed: "userClosed"
        case .internal: "internal"
        }
    }

    /// A plain-language sentence for the closed overlay (spec §8).
    /// `certificates`: the server proves itself with a certificate (RDP,
    /// Proxmox), not a host key. `explained`: an internal error carries a
    /// sentence for the user (Proxmox: "No guest 104 on pve2.").
    /// `explainsUnsupported`: an "unsupported" reason is a whole sentence
    /// (GL.iNet / PiKVM: "This KVM doesn't offer H.264 video.").
    func message(host: String, certificates: Bool = false, explained: Bool = false,
                 explainsUnsupported: Bool = false) -> String {
        switch self {
        case .network(let kind):
            switch kind {
            case .dns: "Couldn't find \(host)."
            case .refused: "\(host) refused the connection."
            case .timeout, .unreachable: "\(host) didn't respond."
            case .lost: "The connection to \(host) was lost."
            }
        case .authFailed(let message):
            if let message { "Sign-in to \(host) failed: \(message)" } else { "Sign-in to \(host) failed." }
        case .trustRejected:
            if certificates { "Not connected: the certificate wasn't trusted." } else {
                "Not connected: the host key wasn't trusted."
            }
        case .hostKeyChanged:
            // Only an automatic reconnect ends this way; Reconnect asks about the new certificate.
            if certificates { "The certificate changed. Reconnect to check the new one." } else {
                "Not connected: the host key wasn't trusted."
            }
        case .unsupported(let what):
            explainsUnsupported && !what.isEmpty ? what : "\(host) needs something Halo doesn't support yet: \(what)"
        case .remoteClosed(let status, let message):
            if let message {
                message
            } else if let status, status != 0 {
                "Session ended (exit status \(status))."
            } else {
                "Session ended."
            }
        case .userClosed: "Not connected."
        case .internal(let message): explained && !message.isEmpty ? message : "Something went wrong in Halo."
        }
    }

    /// Whether "Edit Connection" is worth offering next to Reconnect. An
    /// explained internal error (Proxmox) is usually the guest's setting.
    func offersEdit(explained: Bool = false) -> Bool {
        switch self {
        case .network(let kind): kind != .lost
        case .authFailed, .unsupported: true
        case .internal: explained
        case .trustRejected, .hostKeyChanged, .remoteClosed, .userClosed: false
        }
    }
}
