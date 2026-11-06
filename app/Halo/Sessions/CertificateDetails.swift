import Foundation

/// Whose certificate a prompt shows: a Windows computer's (RDP), a Proxmox
/// VE server's or a KVM's (GL.iNet / PiKVM). The wording differs a little.
enum CertificateServer: Equatable {
    case windows
    case proxmox
    case kvm

    init(for tag: ProtocolTag) {
        switch tag {
        case .proxmox: self = .proxmox
        case .piKvm: self = .kvm
        default: self = .windows
        }
    }

    var defaultPort: UInt16 {
        switch self {
        case .windows: 3389
        case .proxmox: 8006
        case .kvm: 443
        }
    }

    /// "computer", "server" or "KVM".
    var noun: String {
        switch self {
        case .windows: "computer"
        case .proxmox: "server"
        case .kvm: "KVM"
        }
    }

    /// The title's word: "Computer", "Server" or "KVM".
    var titleNoun: String { self == .kvm ? noun : noun.capitalized }

    var renewer: String {
        switch self {
        case .windows: "Windows renews its own certificate"
        case .proxmox: "Proxmox VE renews its certificates"
        case .kvm: "A KVM can make a new certificate when it's reset or updated"
        }
    }
}

/// An RDP, Proxmox or KVM server's TLS certificate, as its prompt shows it (RDP spec §5).
struct CertificateDetails: Equatable {
    var host: String
    var port: UInt16
    /// SHA-256 of the certificate, as uppercase hex pairs separated by colons.
    var sha256: String
    var subject: String
    var issuer: String
    var notBefore: Date
    var notAfter: Date
    /// The system's certificate authorities trust it (information only).
    var trustedBySystem: Bool
    /// It names the address typed into Halo.
    var nameMatches: Bool
    var kind: CertificateKind
    var server: CertificateServer = .windows

    init(host: String, port: UInt16, sha256: String, subject: String, issuer: String, notBeforeMs: Int64,
         notAfterMs: Int64, trustedBySystem: Bool, nameMatches: Bool, kind: CertificateKind) {
        self.host = host
        self.port = port
        self.sha256 = sha256
        self.subject = subject
        self.issuer = issuer
        notBefore = Date(timeIntervalSince1970: TimeInterval(notBeforeMs) / 1000)
        notAfter = Date(timeIntervalSince1970: TimeInterval(notAfterMs) / 1000)
        self.trustedBySystem = trustedBySystem
        self.nameMatches = nameMatches
        self.kind = kind
    }

    var isChanged: Bool {
        if case .changed = kind { return true }
        return false
    }

    /// A changed certificate this close to its predecessor's expiry is most
    /// likely the server renewing its own.
    static let renewalWindow: TimeInterval = 30 * 24 * 60 * 60

    /// The subject's common name ("PC01" in "CN=PC01"), else the whole subject.
    var commonName: String {
        subject.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { $0.hasPrefix("CN=") }
            .map { String($0.dropFirst(3)) } ?? subject
    }

    /// What the prompt says. `now` decides the expiry hint; dates are shown
    /// in `locale` and `timeZone`.
    func wording(now: Date, locale: Locale = .current, timeZone: TimeZone = .current) -> CertificateWording {
        let style = Date.FormatStyle(date: .long, time: .omitted, locale: locale, timeZone: timeZone)
        var warning: String?
        var previous: String?
        var previousExpiry: String?
        switch kind {
        case .new:
            break
        case .changed(let oldSha256, let oldNotAfterMs):
            previous = oldSha256
            // A pin without an expiry (0) gets no hint.
            let oldExpiry = oldNotAfterMs > 0 ? Date(timeIntervalSince1970: TimeInterval(oldNotAfterMs) / 1000) : nil
            previousExpiry = oldExpiry?.formatted(style)
            if let oldExpiry, oldExpiry.timeIntervalSince(now) <= Self.renewalWindow {
                let verb = oldExpiry <= now ? "expired" : "expires"
                warning = "The previous certificate \(verb) on \(oldExpiry.formatted(style)). \(server.renewer), "
                    + "so this is expected if nothing else changed."
            } else {
                warning = "This could mean someone is intercepting the connection."
            }
        }
        return CertificateWording(
            title: isChanged ? "Certificate Changed" : "Trust This \(server.titleNoun)?",
            headline: isChanged
                ? "The certificate for \(host) has changed."
                : "Halo hasn't seen this \(server.noun)'s certificate before.",
            warning: warning,
            previous: previous,
            previousExpiry: previousExpiry,
            server: port == server.defaultPort ? host : "\(host):\(port)",
            validity: "\(notBefore.formatted(style)) to \(notAfter.formatted(style))",
            authority: trustedBySystem
                ? "Issued by an authority this device trusts"
                : "Self-signed, or not trusted by this device",
            name: nameMatches ? nil : nameNote)
    }

    private var nameNote: String {
        switch server {
        case .windows:
            "It's issued to \(commonName), not \(host). Windows names its certificate after the computer, "
                + "so this is usual."
        case .proxmox:
            "It's issued to \(commonName), not \(host). Proxmox VE names its own certificate after the node, "
                + "so this is usual for an address it doesn't list."
        case .kvm:
            "It's issued to \(commonName), not \(host). A KVM names its own certificate after itself, "
                + "so this is usual."
        }
    }
}

/// The certificate prompt's text.
struct CertificateWording: Equatable {
    var title: String
    var headline: String
    /// Changed only: the expiry hint, or the warning about interception.
    var warning: String?
    /// Changed only: the pinned certificate's fingerprint, and its expiry when known.
    var previous: String?
    var previousExpiry: String?
    var server: String
    var validity: String
    var authority: String
    /// Set when the certificate names something other than the host typed into Halo.
    var name: String?
}
