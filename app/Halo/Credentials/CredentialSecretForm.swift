import Foundation

/// The credential editor's secret fields, checked before saving.
struct CredentialSecretForm {
    var kind: CredKindTag
    /// A password, or an API token's secret.
    var password = ""
    /// A pasted key, or the contents of an imported key file.
    var privateKey = ""
    var keyPassphrase = ""
    /// The stored credential's type when editing; nil when creating.
    var existingKind: CredKindTag?

    enum Check: Equatable {
        /// Save with this secret; nil keeps the stored one.
        case ok(SecretInput?)
        case invalid(String)
    }

    /// A password and an API token are both one secret string, so switching
    /// between them keeps the stored secret.
    static func sharesSecret(_ a: CredKindTag, _ b: CredKindTag) -> Bool {
        a == b || (a != .sshKey && b != .sshKey)
    }

    /// True when a blank secret keeps the stored one (editing, same kind of secret).
    var keepsStoredSecret: Bool {
        guard let existingKind else { return false }
        return Self.sharesSecret(existingKind, kind)
    }

    func validate() -> Check {
        let secret: SecretInput?
        switch kind {
        case .password:
            secret = password.isEmpty ? nil : .password(password: password)
        case .apiToken:
            secret = password.isEmpty ? nil : .apiToken(secret: password)
        case .sshKey:
            secret = privateKey.isEmpty ? nil : .sshKey(privateKey: privateKey,
                                                       passphrase: keyPassphrase.isEmpty ? nil : keyPassphrase)
        }
        if let secret { return .ok(secret) }
        guard existingKind != nil else {
            switch kind {
            case .password: return .invalid("Enter a password.")
            case .apiToken: return .invalid("Enter the token secret.")
            case .sshKey: return .invalid("Paste or import a private key.")
            }
        }
        // A key and a password or token don't share a secret: a new one is needed.
        if !keepsStoredSecret { return .invalid("Enter a new password or key to change the type.") }
        if kind == .sshKey && !keyPassphrase.isEmpty { return .invalid("Enter the key to change its passphrase.") }
        return .ok(nil)
    }
}
