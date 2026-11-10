import Foundation

/// "Save for me" on the connect prompt (server spec §7): a sign-in only this member can read,
/// kept for one computer of a shared vault. Offered where the member has no credential of the
/// vault to use; saved after the connection succeeded, so a rejected password isn't kept.
enum SaveForMe {
    /// The switch shows for a shared vault whose member doesn't hold every credential
    /// (a Manager always does), on prompts that ask for a user name and secret.
    static func isOffered(access: VaultAccess?, kind: CredentialPromptKind) -> Bool {
        guard let access, access.scope != .all else { return false }
        switch kind {
        case .usernamePassword, .apiToken: return true
        case .keyPassphrase, .passwordOnly: return false
        }
    }

    /// "Save to this computer" writes to the vault itself, which a Viewer can't.
    static func offersSaveToComputer(canSave: Bool, access: VaultAccess?) -> Bool {
        canSave && (access?.canEdit ?? true)
    }

    /// What `saveForMe(hostId:credential:)` keeps: named for the computer.
    static func input(hostName: String, kind: CredentialPromptKind, username: String, secret: String)
        -> CredentialInput? {
        switch kind {
        case .usernamePassword:
            CredentialInput(name: hostName, username: username, domain: nil, secret: .password(password: secret))
        case .apiToken:
            CredentialInput(name: hostName, username: username, domain: nil, secret: .apiToken(secret: secret))
        case .keyPassphrase, .passwordOnly:
            nil
        }
    }
}
