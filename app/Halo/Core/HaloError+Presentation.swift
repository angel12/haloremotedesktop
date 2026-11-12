import Foundation

extension HaloError {
    var kind: ErrorKind {
        switch self {
        case .Failed(let kind, _, _): kind
        }
    }

    /// The blocking notice for an error that refused a shared vault (spec §4.4, §4.5, §8).
    var trustProblem: TrustProblem? {
        switch kind {
        case .keyChanged: .keyChanged(username: Self.person(in: userMessage))
        case .memberLogMismatch: .logMismatch
        case .keysMismatch: .keysMismatch
        default: nil
        }
    }

    /// The person a `keyChanged` message names ("<name>'s key changed"); the message as is otherwise.
    private static func person(in message: String) -> String {
        guard let range = message.range(of: "'s key changed") else { return message }
        return String(message[..<range.lowerBound])
    }

    /// A short heading for errors that have their own wording in the shared-vault spec (§8).
    var title: String? {
        switch kind {
        case .keyChanged: "Key changed"
        case .memberLogMismatch: "Member list doesn't match"
        case .keysMismatch: "This vault's keys don't match its signed member list"
        case .lastManager: "A vault needs a Manager"
        case .notAllowed: "Not allowed"
        default: nil
        }
    }

    var userMessage: String {
        switch self {
        case .Failed(_, let message, _): message
        }
    }
}

/// A sign-in or enrolment failure for the sheet: a directory that can't be reached names the
/// server and offers another try; the credentials weren't rejected.
func signInMessage(_ error: Error, host: String) -> String {
    if let halo = error as? HaloError, halo.kind == .directoryUnavailable {
        return "\(host) can't reach its directory. Try again later."
    }
    return presentableMessage(error)
}

/// A user-presentable message for any error thrown while talking to the core or Keychain.
func presentableMessage(_ error: Error) -> String {
    if let halo = error as? HaloError {
        // An approval that stood but left a vault needing attention: Rust's words say so.
        if halo.userMessage.hasPrefix(RecoveryWording.approvedButPrefix) { return halo.userMessage }
        if let wording = SharedVaultWording.message(for: halo.kind, detail: halo.userMessage)
            ?? RecoveryWording.message(for: halo.kind) { return wording }
        return halo.userMessage
    }
    return "Something went wrong: \(error.localizedDescription)"
}

/// The shared-vault wording of server spec §8, for the errors Rust raises with its own text.
enum SharedVaultWording {
    static func message(for kind: ErrorKind, detail: String) -> String? {
        switch kind {
        case .keyChanged:
            // Rust's text already names the person and says to remove and re-add them.
            detail
        case .memberLogMismatch:
            "The server's member list doesn't match what this device saw before, or isn't validly signed. "
                + "The vault stays closed until the server's list matches."
        case .keysMismatch: "This vault's keys don't match its signed member list."
        case .lastManager: "A vault needs at least one Manager. Make someone else a Manager first."
        case .notAllowed: "Your role doesn't allow this."
        default: nil
        }
    }

    static func message(for problem: TrustProblem, vault: String) -> (title: String, detail: String) {
        switch problem {
        case .keyChanged(let username):
            ("\(username)'s key changed",
             "Halo won't share keys with \(username) or accept changes they sign. Remove them, then add them again after checking with them.")
        case .logMismatch:
            ("The member list for \(vault) doesn't match",
             "This server's member list for \(vault) doesn't match what this device saw before.")
        case .keysMismatch:
            ("This vault's keys don't match its signed member list",
             "\(vault) stays as it was until the server's keys can be trusted.")
        }
    }
}

/// Admin recovery's wording (slice 5), for the errors Rust raises with its own text.
enum RecoveryWording {
    /// `approveRecoveryRequest` failed after the approval stood: not a failed approval.
    static let approvedButPrefix = "The request was approved, but"

    static func message(for kind: ErrorKind) -> String? {
        switch kind {
        case .recoveryNotSetUp: "No recovery key is set up on this server yet."
        case .notRecoveryAdmin: "Only Recovery admins can do that."
        case .recoveryRequestPending: "You already asked for recovery. Wait for a Recovery admin, or cancel the request."
        case .keysReset: "An administrator reset your keys. Ask for recovery to set up new ones."
        case .recoveryKeyChanged: "The server's recovery key changed."
        case .escrowMismatch: "This vault's recovery copy doesn't match its signed member list."
        case .breakGlassMismatch: "That code doesn't match this server's recovery key."
        default: nil
        }
    }
}
