import Foundation

/// A server address as typed in the Server… sheet (server spec §5.1 step 1): https is
/// assumed; plain http is refused except for localhost and private addresses, where the
/// sheet warns. Rust checks the same again when signing in.
enum ServerAddress {
    enum Check: Equatable {
        /// `url` is normalized (scheme, host, port and path, no trailing slash).
        case ok(url: String, warning: String?)
        case refused(String)
    }

    static let plainHttpWarning =
        "This connection isn't encrypted. Use it only on a network you trust."

    static func check(_ text: String) -> Check {
        var trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return .refused("Enter the server's address.") }
        if !trimmed.contains("://") { trimmed = "https://" + trimmed }
        guard let parts = URLComponents(string: trimmed), let scheme = parts.scheme?.lowercased(),
              let rawHost = parts.host, !rawHost.isEmpty else {
            return .refused("That isn't a server address.")
        }
        guard scheme == "https" || scheme == "http" else {
            return .refused("Use an https:// address.")
        }
        let host = rawHost.trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased()
        if scheme == "http", !isPrivate(host: host) {
            return .refused("Use https://. Plain http:// works only for localhost and private addresses.")
        }
        var url = "\(scheme)://\(rawHost.lowercased())"
        if let port = parts.port { url += ":\(port)" }
        var path = parts.path
        while path.hasSuffix("/") { path.removeLast() }
        url += path
        return .ok(url: url, warning: scheme == "http" ? plainHttpWarning : nil)
    }

    /// localhost, `.local` names, and loopback, private, link-local and carrier-grade NAT
    /// (100.64.0.0/10, e.g. Tailscale) addresses.
    static func isPrivate(host: String) -> Bool {
        let host = host.lowercased()
        if host == "localhost" || host.hasSuffix(".localhost") || host.hasSuffix(".local") { return true }
        let octets = host.split(separator: ".", omittingEmptySubsequences: false).map { UInt8($0) }
        if octets.count == 4, octets.allSatisfy({ $0 != nil }) {
            let a = octets[0]!, b = octets[1]!
            return a == 127 || a == 10 || (a == 172 && (16...31).contains(b)) || (a == 192 && b == 168)
                || (a == 169 && b == 254) || (a == 100 && (64...127).contains(b))
        }
        guard host.contains(":") else { return false }
        if host == "::1" { return true }
        // fc00::/7 (unique local) and fe80::/10 (link-local).
        return host.hasPrefix("fc") || host.hasPrefix("fd") || host.hasPrefix("fe8") || host.hasPrefix("fe9")
            || host.hasPrefix("fea") || host.hasPrefix("feb")
    }
}

/// What a link can prefill in the Server… sheet: `halo://server?url=…&user=…` (the
/// invite page's "Open in Halo") or an invite link `https://<server>/invite/<token>`,
/// whose username the server tells (`serverInviteInfo`).
enum ServerLink: Equatable {
    case signIn(url: String, username: String)
    case invite(server: String, token: String)

    static func parse(_ text: String) -> ServerLink? {
        guard let url = URL(string: text.trimmingCharacters(in: .whitespacesAndNewlines)) else { return nil }
        return parse(url)
    }

    static func parse(_ url: URL) -> ServerLink? {
        guard let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let scheme = parts.scheme?.lowercased() else { return nil }
        if scheme == "halo" {
            guard parts.host?.lowercased() == "server" else { return nil }
            let items = parts.queryItems ?? []
            let server = items.first { $0.name == "url" }?.value ?? ""
            let user = items.first { $0.name == "user" }?.value ?? ""
            guard !server.isEmpty else { return nil }
            return .signIn(url: server, username: user)
        }
        guard scheme == "https" || scheme == "http", let host = parts.host, !host.isEmpty else { return nil }
        let path = parts.path.split(separator: "/").map(String.init)
        guard path.count >= 2, path[path.count - 2] == "invite", let token = path.last, !token.isEmpty else {
            return nil
        }
        var server = "\(scheme)://\(host)"
        if let port = parts.port { server += ":\(port)" }
        let prefix = path.dropLast(2).joined(separator: "/")
        if !prefix.isEmpty { server += "/\(prefix)" }
        return .invite(server: server, token: token)
    }
}

/// Why the Server… sheet is open, and what it starts with.
struct ServerSignInRequest: Identifiable, Equatable {
    enum Purpose: Equatable {
        /// Add Vault → Server…, Welcome, or a link: then pick or create a vault.
        case addVault
        /// A signed-out account's Sign In Again: its vaults reopen.
        case signInAgain(accountId: String)
        /// Add Vault → a signed-in server: straight to its vaults (the key pair first if locked).
        case addVaultFrom(accountId: String)
        /// An iCloud vault that moved to this server (server spec §5.4 step 4): converted in
        /// place once the key pair is unlocked.
        case convertMoved(entryId: String)
    }

    let id = UUID()
    var url = ""
    var username = ""
    var purpose = Purpose.addVault

    init(url: String = "", username: String = "", purpose: Purpose = .addVault) {
        self.url = url
        self.username = username
        self.purpose = purpose
    }

    /// A halo://server link's prefill; an invite link leaves the URL field holding it.
    init(link: ServerLink) {
        switch link {
        case .signIn(let url, let username): self.init(url: url, username: username)
        case .invite(let server, let token): self.init(url: "\(server)/invite/\(token)")
        }
    }
}
