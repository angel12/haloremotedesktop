import Foundation

/// The credential editor's secret fields, checked before saving.
struct CredentialSecretForm {
    var kind: CredKindTag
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

    /// True when a blank secret keeps the stored one (editing, same type).
    var keepsStoredSecret: Bool { existingKind == kind }

    func validate() -> Check {
        let secret: SecretInput?
        switch kind {
        case .password:
            secret = password.isEmpty ? nil : .password(password: password)
        case .sshKey:
            secret = privateKey.isEmpty ? nil : .sshKey(privateKey: privateKey,
                                                       passphrase: keyPassphrase.isEmpty ? nil : keyPassphrase)
        }
        if let secret { return .ok(secret) }
        guard existingKind != nil else {
            return .invalid(kind == .password ? "Enter a password." : "Paste or import a private key.")
        }
        // CredentialUpdate has no type: a new type only arrives with a new secret.
        if !keepsStoredSecret { return .invalid("Enter a new password or key to change the type.") }
        if kind == .sshKey && !keyPassphrase.isEmpty { return .invalid("Enter the key to change its passphrase.") }
        return .ok(nil)
    }
}
