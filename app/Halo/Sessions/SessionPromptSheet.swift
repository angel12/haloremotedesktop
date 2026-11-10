import SwiftUI

/// The sheet for whatever a session is asking. Dismissing it without an answer cancels.
struct SessionPromptSheet: View {
    let tab: SessionTab
    let prompt: TabPrompt

    var body: some View {
        NavigationStack {
            Group {
                switch prompt {
                case .trust(_, let host, let port, let keyType, let fingerprint, let kind):
                    TrustPromptView(tab: tab, host: host, port: port, keyType: keyType,
                                    fingerprint: fingerprint, kind: kind)
                case .credential(_, let kind, let reason, let canSave, let savingReplaces, let message):
                    CredentialPromptView(tab: tab, kind: kind, reason: reason, canSave: canSave,
                                         savingReplaces: savingReplaces, message: message)
                case .kbd(_, let name, let instructions, let prompts):
                    KbdPromptView(tab: tab, name: name, instructions: instructions, prompts: prompts)
                case .insecure(_, let host, let port, let kind):
                    InsecurePromptView(tab: tab, host: host, port: port, kind: kind)
                case .certificate(_, let details):
                    CertificatePromptView(tab: tab, details: details)
                case .startGuest(_, let name):
                    StartGuestPromptView(tab: tab, name: name)
                }
            }
            .formStyle(.grouped)
        }
        .frame(minWidth: 420, minHeight: 300)
        // A swipe-down dismiss would leave the session waiting forever.
        .interactiveDismissDisabled()
    }
}

struct TrustPromptView: View {
    let tab: SessionTab
    let host: String
    let port: UInt16
    let keyType: String
    let fingerprint: String
    let kind: TrustKind
    @State private var confirmReplace = false

    private var changed: String? {
        if case .changed(let old) = kind { return old }
        return nil
    }

    var body: some View {
        Form {
            if let old = changed {
                Section {
                    Label("The host key for \(host) has changed.", systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                        .font(.headline)
                    Text("Someone may be intercepting this connection, or the server was reinstalled. "
                         + "Only continue if you know why the key changed.")
                    LabeledContent("Previous key") { Text(old).font(.caption.monospaced()).textSelection(.enabled) }
                }
            } else {
                Section {
                    Text("Halo hasn't connected to \(host) before. Check that this key is the server's "
                         + "before you trust it.")
                }
            }
            Section("Host key") {
                LabeledContent("Server", value: port == 22 ? host : "\(host):\(port)")
                LabeledContent("Type", value: keyType)
                LabeledContent("Fingerprint") {
                    Text(fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                        .accessibilityIdentifier("trustFingerprint")
                }
            }
        }
        .navigationTitle(changed == nil ? "Trust This Computer?" : "Host Key Changed")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerTrust(false) }
                    .accessibilityIdentifier("trustCancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                if changed == nil {
                    Button("Trust and Connect") { tab.answerTrust(true) }
                        .accessibilityIdentifier("trustConnect")
                } else {
                    Button("Replace Key and Connect", role: .destructive) { confirmReplace = true }
                        .accessibilityIdentifier("replaceKey")
                }
            }
        }
        .confirmationDialog("Replace the saved key for \(host)?", isPresented: $confirmReplace,
                            titleVisibility: .visible) {
            Button("Replace Key and Connect", role: .destructive) { tab.answerTrust(true) }
                .accessibilityIdentifier("replaceKeyConfirm")
        }
    }
}

/// RDP's certificate (spec §5). New asks once, and Connect pins the
/// certificate. Changed is a hard warning with Cancel as the default, and
/// Connect replaces the pin.
struct CertificatePromptView: View {
    let tab: SessionTab
    let details: CertificateDetails

    var body: some View {
        let wording = details.wording(now: .now)
        Form {
            CertificateSections(details: details, wording: wording)
        }
        .navigationTitle(wording.title)
        .background {
            // Changed: Return cancels (below), and Escape still does.
            if details.isChanged {
                Button("Cancel") { tab.answerTrust(false) }
                    .keyboardShortcut(.cancelAction)
                    .opacity(0)
                    .accessibilityHidden(true)
            }
        }
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerTrust(false) }
                    // Changed: Return cancels.
                    .keyboardShortcut(details.isChanged ? .defaultAction : .cancelAction)
                    .accessibilityIdentifier("certificateCancel")
            }
            ToolbarItem(placement: details.isChanged ? .destructiveAction : .confirmationAction) {
                Button("Connect", role: details.isChanged ? .destructive : nil) { tab.answerTrust(true) }
                    .accessibilityIdentifier("certificateConnect")
            }
        }
    }
}

/// A certificate's headline, warning, details and previous fingerprint: the
/// certificate prompt's sections, and the guest picker's when it asks.
struct CertificateSections: View {
    let details: CertificateDetails
    let wording: CertificateWording

    var body: some View {
        Section {
            if details.isChanged {
                Label(wording.headline, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.red)
                    .font(.headline)
            } else {
                Text(wording.headline)
            }
            if let warning = wording.warning {
                Text(warning).accessibilityIdentifier("certificateWarning")
            }
        }
        Section("Certificate") {
            LabeledContent("Server", value: wording.server)
            LabeledContent("Issued to", value: details.subject)
            LabeledContent("Issued by", value: details.issuer)
            LabeledContent("Valid", value: wording.validity)
            LabeledContent("Fingerprint") {
                Text(details.sha256).font(.caption.monospaced()).textSelection(.enabled)
                    .accessibilityIdentifier("certificateFingerprint")
            }
            Label(wording.authority, systemImage: details.trustedBySystem ? "checkmark.seal" : "seal")
                .accessibilityIdentifier("certificateAuthority")
            if let name = wording.name {
                Text(name).font(.footnote).foregroundStyle(.secondary)
            }
        }
        if let previous = wording.previous {
            Section("Previous certificate") {
                LabeledContent("Fingerprint") {
                    Text(previous).font(.caption.monospaced()).textSelection(.enabled)
                        .accessibilityIdentifier("certificatePrevious")
                }
                if let expiry = wording.previousExpiry {
                    LabeledContent("Valid until", value: expiry)
                }
            }
        }
    }
}

/// Proxmox: the guest is stopped. Start starts it and connects once it runs;
/// Cancel ends the attempt. A reconnect never asks.
struct StartGuestPromptView: View {
    let tab: SessionTab
    let name: String

    var body: some View {
        Form {
            Section {
                Label("\(name) is stopped.", systemImage: "power")
                    .accessibilityIdentifier("startGuestMessage")
                Text("Start it and connect to its console?")
            }
        }
        .navigationTitle("Start \(name)?")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerTrust(false) }
                    .accessibilityIdentifier("startGuestCancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Start") { tab.answerTrust(true) }
                    .accessibilityIdentifier("startGuestStart")
            }
        }
    }
}

/// "This connection isn't encrypted" (asked once per server) and "doesn't ask
/// for a password" (asked once per VNC server). Continue is remembered.
struct InsecurePromptView: View {
    let tab: SessionTab
    let host: String
    let port: UInt16
    let kind: InsecureKind

    var body: some View {
        Form {
            Section {
                Label(kind.explanation(screenSharing: tab.isScreenSharing),
                      systemImage: kind == .unencrypted ? "lock.open" : "key.slash")
                    .accessibilityIdentifier("insecureExplanation")
                LabeledContent("Server", value: "\(host):\(port)")
            }
        }
        .navigationTitle(kind == .unencrypted ? "Not Encrypted" : "No Password")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerTrust(false) }
                    .accessibilityIdentifier("insecureCancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button(kind.confirmTitle) { tab.answerTrust(true) }
                    .accessibilityIdentifier("insecureContinue")
            }
        }
    }
}

struct CredentialPromptView: View {
    let tab: SessionTab
    let kind: CredentialPromptKind
    let reason: PromptReason
    let canSave: Bool
    let savingReplaces: Bool
    /// What the server said when it refused the last attempt (VNC).
    let message: String?
    @State private var username = ""
    @State private var secret = ""
    @State private var save = false
    @State private var saveForMe = false

    private var access: VaultAccess? { tab.accessProvider() }
    private var offersSaveForMe: Bool { SaveForMe.isOffered(access: access, kind: kind) }

    private var isPassphrase: Bool {
        if case .keyPassphrase = kind { return true }
        return false
    }

    private var needsUsername: Bool {
        switch kind {
        case .usernamePassword, .apiToken: true
        case .keyPassphrase, .passwordOnly: false
        }
    }

    private var normalizedUsername: String { CredentialSubmission.normalizedUsername(username) }

    private var canConnect: Bool {
        CredentialSubmission.canSubmit(username: username, secret: secret, needsUsername: needsUsername)
    }

    private var isToken: Bool {
        if case .apiToken = kind { return true }
        return false
    }

    private var isPasswordOnly: Bool {
        if case .passwordOnly = kind { return true }
        return false
    }

    var body: some View {
        Form {
            if reason == .rejected {
                Label(isPassphrase ? "That passphrase didn't unlock the key."
                      : isToken ? "The API token was rejected." : "The saved sign-in was rejected.",
                      systemImage: "exclamationmark.circle")
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("promptRejected")
                if let message {
                    Text("The server said \u{201C}\(message)\u{201D}")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("promptServerMessage")
                }
            }
            Section {
                switch kind {
                case .usernamePassword:
                    TextField("User name", text: $username, prompt: userHint)
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                        .accessibilityIdentifier("promptUser")
                    SecureField("Password", text: $secret)
                        .accessibilityIdentifier("promptSecret")
                case .keyPassphrase(let keyName):
                    Text("The key \u{201C}\(keyName)\u{201D} is encrypted.")
                    SecureField("Passphrase", text: $secret)
                        .accessibilityIdentifier("promptSecret")
                case .passwordOnly(let maxLen):
                    SecureField("Password", text: $secret)
                        .accessibilityIdentifier("promptSecret")
                    if let maxLen {
                        Text("Only the first \(maxLen) bytes are used.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                case .apiToken:
                    TextField("Token ID", text: $username, prompt: Text(verbatim: "user@realm!name"))
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                        .accessibilityIdentifier("promptUser")
                    SecureField("Secret", text: $secret)
                        .accessibilityIdentifier("promptSecret")
                }
                if SaveForMe.offersSaveToComputer(canSave: canSave, access: access) {
                    Toggle(saveLabel, isOn: $save).accessibilityIdentifier("promptSave")
                }
                if offersSaveForMe {
                    Toggle("Save for me", isOn: $saveForMe).accessibilityIdentifier("promptSaveForMe")
                }
            }
            if isToken {
                Section {
                    ProxmoxHelpButton()
                }
            } else if tab.endpointProtocol == .piKvm {
                Section {
                    PiKvmHelpButton()
                }
            }
        }
        .navigationTitle(isPassphrase ? "Key Passphrase" : "Sign In to \(tab.hostName)")
        .onAppear {
            switch kind {
            case .usernamePassword(let hint), .apiToken(let hint): username = hint ?? ""
            case .keyPassphrase, .passwordOnly: break
            }
        }
        .onSubmit(connect)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerCredential(nil) }
                    .accessibilityIdentifier("promptCancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Connect", action: connect)
                    .disabled(!canConnect)
                    .accessibilityIdentifier("promptConnect")
            }
        }
    }

    /// RDP takes Windows' forms of a user name (spec §4).
    private var userHint: Text? {
        tab.endpointProtocol == .rdp ? Text(verbatim: "DOMAIN\\user or user@domain") : nil
    }

    private var saveLabel: String {
        if isPassphrase { return "Save passphrase" }
        if savingReplaces { return "Update saved password" }
        // A VNC password is saved on the connection, not the computer.
        return isPasswordOnly ? "Save password" : "Save to this computer"
    }

    private func connect() {
        guard canConnect else { return }
        let answer = CredentialAnswer(username: normalizedUsername,
                                      secret: secret, save: save)
        let mine = offersSaveForMe && saveForMe
            ? SaveForMe.input(hostName: tab.hostName, kind: kind, username: normalizedUsername, secret: secret)
            : nil
        secret = ""
        tab.answerCredential(answer, saveForMe: mine)
    }
}

struct KbdPromptView: View {
    let tab: SessionTab
    let name: String
    let instructions: String
    let prompts: [KbdQuestion]
    @State private var answers: [String] = []

    var body: some View {
        Form {
            if !instructions.isEmpty {
                Section { Text(instructions) }
            }
            Section {
                ForEach(prompts.indices, id: \.self) { i in
                    let label = prompts[i].text.trimmingCharacters(in: .whitespaces)
                    if prompts[i].echo {
                        TextField(label, text: binding(i)).autocorrectionDisabled()
                            .accessibilityIdentifier("kbdAnswer-\(i)")
                    } else {
                        SecureField(label, text: binding(i))
                            .accessibilityIdentifier("kbdAnswer-\(i)")
                    }
                }
            }
        }
        .navigationTitle(name.isEmpty ? "Sign In to \(tab.hostName)" : name)
        .onAppear { answers = Array(repeating: "", count: prompts.count) }
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerKbd(nil) }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Continue") {
                    let sent = answers
                    answers = Array(repeating: "", count: prompts.count)
                    tab.answerKbd(sent)
                }
                .accessibilityIdentifier("kbdContinue")
            }
        }
    }

    private func binding(_ i: Int) -> Binding<String> {
        Binding(
            get: { answers.indices.contains(i) ? answers[i] : "" },
            set: { value in if answers.indices.contains(i) { answers[i] = value } }
        )
    }
}
