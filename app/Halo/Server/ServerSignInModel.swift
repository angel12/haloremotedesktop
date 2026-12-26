import Foundation
import Observation

/// What one sign-in or enrolment call came back with, with the signed-in payload left to
/// the backend (the app's `ServerStore` and whether the account has a key pair).
enum ServerSignInStep<Account: Sendable>: Sendable {
    case signedIn(Account)
    case totpRequired
    case totpEnrolment(TotpEnrolmentInfo)
}

/// The two FFI calls behind the sign-in sheet. Both block on the network (and on the
/// organisation's directory), so a conforming type must not run them on the main actor.
protocol ServerSignInBackend: Sendable {
    associatedtype Account: Sendable
    func signIn(url: String, username: String, password: String, totp: String) async throws
        -> ServerSignInStep<Account>
    func enrol(url: String, token: String, totp: String) async throws -> Account
}

/// The sign-in sheet's state machine (plan L4 R19): form (no code field) → `.totpRequired`
/// reveals the code field → signed in; or form → `.totpEnrolment` → "Set Up Two-Factor"
/// step → signed in. Secrets are cleared when the flow finishes or the sheet closes.
@MainActor @Observable
final class ServerSignInModel<Backend: ServerSignInBackend> {
    enum Step: Equatable {
        case form
        case enrolment(TotpEnrolmentInfo, address: String)
    }

    /// The text `enrolTotpOnServer` throws when the enrolment token is spent or unknown.
    static var expiryMessagePrefix: String { "The authenticator setup expired" }

    // Even editing away and back invalidates an outstanding lookup.
    @ObservationIgnored private var inviteRevision = 0
    var url = "" { didSet { if oldValue != url { inviteRevision += 1 } } }
    var username = "" { didSet { if oldValue != username { inviteRevision += 1 } } }
    var password = ""
    /// The authenticator code of the form's second round, and of the enrolment step.
    var code = ""
    private(set) var step = Step.form
    /// The code field is shown once the server said the account needs one.
    private(set) var showsCode = false
    private(set) var working = false
    private(set) var error: String?
    /// The last failure was the directory being down: offer Try Again, not "wrong password".
    private(set) var directoryDown = false

    @ObservationIgnored private let backend: Backend
    @ObservationIgnored private let onSignedIn: (Backend.Account) -> Void

    init(backend: Backend, onSignedIn: @escaping (Backend.Account) -> Void) {
        self.backend = backend
        self.onSignedIn = onSignedIn
    }

    /// The enrolment secret in groups of four ("ABCD EFGH …").
    var groupedSecret: String {
        guard case .enrolment(let info, _) = step else { return "" }
        return Self.grouped(info.secretBase32)
    }

    static func grouped(_ secret: String) -> String {
        let characters = Array(secret.filter { !$0.isWhitespace })
        return stride(from: 0, to: characters.count, by: 4)
            .map { String(characters[$0..<min($0 + 4, characters.count)]) }
            .joined(separator: " ")
    }

    var canSubmitForm: Bool {
        !username.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
            && (!showsCode || code.count >= 6) && !working
    }

    var isEnrolling: Bool {
        if case .enrolment = step { return true }
        return false
    }

    var canContinueEnrolment: Bool { code.count >= 6 && !working }

    func lookUpInvite(using lookup: (String, String) async throws -> ServerInvite) async {
        guard !working, case .form = step, case .invite(let server, let token) = ServerLink.parse(url) else { return }
        let revision = inviteRevision
        working = true
        defer { working = false }
        error = nil
        directoryDown = false
        do {
            let invite = try await lookup(server, token)
            guard revision == inviteRevision else { return }
            clearSecrets()
            showsCode = false
            url = invite.server
            username = invite.username
        } catch {
            guard revision == inviteRevision else { return }
            self.error = presentableMessage(error)
        }
    }

    /// Submits the form; `address` is the checked server address.
    func submitForm(address: String) async {
        guard canSubmitForm, case .form = step else { return }
        working = true
        error = nil
        directoryDown = false
        let (user, pass, totp) = (username.trimmingCharacters(in: .whitespaces), password, showsCode ? code : "")
        defer { working = false }
        do {
            switch try await backend.signIn(url: address, username: user, password: pass, totp: totp) {
            case .signedIn(let account):
                finish(account)
            case .totpRequired:
                showsCode = true
                code = ""
            case .totpEnrolment(let info):
                code = ""
                step = .enrolment(info, address: address)
            }
        } catch {
            fail(error, host: Self.host(of: address))
            // Keep the code for Try Again when only the directory was down.
            if showsCode && !directoryDown { code = "" }
        }
    }

    /// Submits the first code of the enrolment step. A wrong code or a network failure
    /// keeps the step (same token, same QR); only the expiry message goes back to the form.
    func submitEnrolment() async {
        guard canContinueEnrolment, case .enrolment(let info, let address) = step else { return }
        working = true
        error = nil
        directoryDown = false
        let totp = code
        defer { working = false }
        do {
            finish(try await backend.enrol(url: address, token: info.token, totp: totp))
        } catch {
            let text = signInMessage(error, host: Self.host(of: address))
            if let halo = error as? HaloError, halo.kind == .signInFailed,
               halo.userMessage.hasPrefix(Self.expiryMessagePrefix) {
                step = .form
                showsCode = false
                clearSecrets()
                self.error = text
            } else {
                fail(error, host: Self.host(of: address))
                if !directoryDown { code = "" }
            }
        }
    }

    /// The sheet closed (or the person backed out): nothing secret stays in view state.
    func close() {
        inviteRevision += 1
        clearSecrets()
        step = .form
        showsCode = false
        error = nil
        directoryDown = false
    }

    private func finish(_ account: Backend.Account) {
        clearSecrets()
        step = .form
        showsCode = false
        onSignedIn(account)
    }

    private func fail(_ error: Error, host: String) {
        self.error = signInMessage(error, host: host)
        directoryDown = (error as? HaloError)?.kind == .directoryUnavailable
    }

    private func clearSecrets() {
        password = ""
        code = ""
    }

    private static func host(of address: String) -> String { URL(string: address)?.host() ?? address }
}

/// The app's backend: `AppStore`'s sign-in, which stores the account on success.
struct AppStoreSignInBackend: ServerSignInBackend {
    typealias Account = ServerSignedInAccount
    let store: AppStore

    func signIn(url: String, username: String, password: String, totp: String) async throws
        -> ServerSignInStep<ServerSignedInAccount> {
        try await store.signInToServer(url: url, username: username, password: password, totp: totp)
    }

    func enrol(url: String, token: String, totp: String) async throws -> ServerSignedInAccount {
        try await store.enrolTotpOnServer(url: url, token: token, totp: totp)
    }
}

/// A signed-in account and whether it already has a key pair.
struct ServerSignedInAccount: Sendable {
    let server: ServerStore
    let hasKeyPair: Bool
}
