import Foundation

/// Shared validation for the Connect button and keyboard submission.
enum CredentialSubmission {
    static func normalizedUsername(_ username: String) -> String {
        username.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func canSubmit(username: String, secret: String, needsUsername: Bool) -> Bool {
        !secret.isEmpty && (!needsUsername || !normalizedUsername(username).isEmpty)
    }
}
