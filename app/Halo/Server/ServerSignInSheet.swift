import SwiftUI
import UniformTypeIdentifiers

/// Add Vault → Server… (server spec §5.1): sign in, then set up the key pair (first
/// device: a Halo passphrase and its Recovery Key) or unlock it (later devices), then pick
/// a vault from the server or create one.
struct ServerSignInSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let request: ServerSignInRequest

    private enum Step: Equatable {
        case signIn
        case newPassphrase
        case recoveryKey(String)
        case passphrase
        case vaults
        /// Lost both the passphrase and the Recovery Key (recovery spec §5.2).
        case lostKeys
        case lostKeysPassphrase
        case lostKeysRecoveryKey(String)
        case waiting
    }

    @State private var step = Step.signIn
    @State private var started = false
    @State private var server: ServerStore?
    /// Shown above the passphrase step (another device set the key pair up first).
    @State private var notice: String?
    /// The lost-keys flow, from the username check to the waiting screen.
    @State private var lostKeys: LostKeysModel?

    var body: some View {
        NavigationStack {
            Group {
                switch step {
                case .signIn:
                    ServerSignInForm(request: request, onCancel: { dismiss() }) { server, hasKeyPair in
                        self.server = server
                        start(server, hasKeyPair: hasKeyPair)
                    }
                case .newPassphrase:
                    if let server {
                        KeyPairSetupStep(server: server, onCancel: { dismiss() }) { result in
                            switch result {
                            case .created(let code): step = .recoveryKey(code)
                            case .existsElsewhere(let text):
                                notice = text
                                step = .passphrase
                            }
                        }
                    }
                case .recoveryKey(let code):
                    ScrollView {
                        RecoveryKeyConfirmation(
                            code: code,
                            intro: "If you forget your Halo passphrase, this code is the only way back into your server vaults. Halo can't show it again.",
                            notice: store.message
                        ) { finishKeyPair() }
                        .frame(maxWidth: .infinity)
                    }
                case .passphrase:
                    if let server {
                        KeyPairUnlockStep(server: server, notice: notice, onCancel: { dismiss() },
                                          onNoKeyPair: {
                                              // The account has none after all: set it up here.
                                              notice = nil
                                              step = .newPassphrase
                                          },
                                          onLostKeys: { showLostKeys(.lostKeys) }) { finishKeyPair() }
                    }
                case .vaults:
                    if let server {
                        ServerVaultPicker(server: server) { dismiss() }
                    }
                case .lostKeys:
                    if let server, let model = lostKeys {
                        LostKeysExplanationStep(model: model, host: server.host,
                                                onCancel: { leaveLostKeys(server) }) { step = .lostKeysPassphrase }
                    }
                case .lostKeysPassphrase:
                    if let server, let model = lostKeys {
                        LostKeysPassphraseStep(model: model, host: server.host,
                                               onCancel: { step = .lostKeys }) { outcome in
                            switch outcome {
                            case .code(let code): step = .lostKeysRecoveryKey(code)
                            case .pending, .failed: step = .waiting
                            }
                        }
                    }
                case .lostKeysRecoveryKey(let code):
                    ScrollView {
                        RecoveryKeyConfirmation(
                            code: code,
                            intro: "Once your request is approved, this code is the only way back in if you forget your new Halo passphrase. Halo can't show it again.",
                            notice: store.message
                        ) { step = .waiting }
                        .frame(maxWidth: .infinity)
                    }
                case .waiting:
                    if let server, let model = lostKeys {
                        RecoveryWaitingView(
                            model: model, server: server,
                            onContinue: { finishKeyPair() },
                            onUnlock: {
                                notice = "Unlock with the new passphrase you chose for your recovery request."
                                step = .passphrase
                            },
                            onAskAgain: {
                                lostKeys = nil
                                showLostKeys(.lostKeys)
                            },
                            onCancelled: { leaveLostKeys(server) },
                            onClose: { dismiss() },
                            onKeyNotSaved: {
                                notice = LostKeysModel.keyNotSavedMessage
                                step = .passphrase
                            })
                    }
                }
            }
            .navigationTitle(title)
        }
        .interactiveDismissDisabled(step != .signIn)
        // Past the form, a halo://server link must not replace this sheet mid-setup.
        .onChange(of: step) { _, step in store.serverSignInInProgress = step != .signIn }
        .onDisappear { store.serverSignInInProgress = false }
        .onAppear {
            guard !started else { return }
            started = true
            if case .addVaultFrom(let accountId) = request.purpose, let account = store.server(accountId) {
                server = account
                switch KeyPairStart.of(account) {
                case .unlocked: step = .vaults
                case .lostKeys: showLostKeys(.lostKeys, of: account)
                case .waiting: showLostKeys(.waiting, of: account)
                case .passphrase, .newPassphrase: step = .passphrase
                }
            }
            // A moved vault whose server is already signed in here: no new sign-in.
            if case .convertMoved = request.purpose, let account = store.serverAccount(forMovedTo: request.url),
               account.resumed {
                server = account
                start(account, hasKeyPair: true)
            }
        }
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 480)
        #endif
    }

    private var title: String {
        switch step {
        case .signIn: "Sign In to Server"
        case .newPassphrase: "Halo Passphrase"
        case .recoveryKey: "Recovery Key"
        case .passphrase: "Unlock \(server?.host ?? "Server")"
        case .vaults: "Server Vaults"
        case .lostKeys: "Lost Passphrase"
        case .lostKeysPassphrase: "New Halo Passphrase"
        case .lostKeysRecoveryKey: "New Recovery Key"
        case .waiting: "Recovery Request"
        }
    }

    /// After a sign-in: an open recovery request shows the waiting screen, an account whose keys
    /// an administrator reset goes straight to the lost-keys step.
    private func start(_ server: ServerStore, hasKeyPair: Bool) {
        switch KeyPairStart.of(server, hasKeyPair: hasKeyPair) {
        case .unlocked: finishKeyPair()
        case .newPassphrase: step = .newPassphrase
        case .passphrase: step = .passphrase
        case .lostKeys: showLostKeys(.lostKeys, of: server)
        case .waiting: showLostKeys(.waiting, of: server)
        }
    }

    /// One model for the whole flow; its status reads go through the app first, which saves the
    /// private key an approval hands over and opens the recovered vaults.
    private func showLostKeys(_ next: Step, of account: ServerStore? = nil) {
        if lostKeys == nil, let server = account ?? server {
            lostKeys = LostKeysModel(account: server.account, username: server.username) { [store] info in
                await store.recoveryRequestReceived(info, on: server)
            }
        }
        step = next
    }

    /// Backing out of the flow, or a cancelled request: the passphrase again, unless an
    /// administrator reset the keys (then only a new request helps).
    private func leaveLostKeys(_ server: ServerStore) {
        lostKeys = nil
        server.refresh()
        if server.info.keysReset { dismiss() } else { step = .passphrase }
    }

    private func finishKeyPair() {
        switch request.purpose {
        case .addVault, .addVaultFrom: step = .vaults
        case .signInAgain:
            // A refused session locked the vaults while the key pair stayed unlocked.
            if let server { Task { await store.openLockedVaults(of: server) } }
            dismiss()
        case .convertMoved(let entryId):
            guard let server, let vault = store.vault(entryId) else { return dismiss() }
            Task {
                do { try await store.convertMovedVault(vault, server: server) }
                catch { vault.message = presentableMessage(error) }
                dismiss()
            }
        }
    }
}

/// URL, username and password; the code field appears when the server asks for one, and a
/// directory account without an authenticator goes through "Set Up Two-Factor". Links prefill
/// the URL and username; an invite link in the URL field is looked up for its server and username.
struct ServerSignInForm: View {
    @Environment(AppStore.self) private var store
    let request: ServerSignInRequest
    let onCancel: () -> Void
    let onSignedIn: (ServerStore, Bool) -> Void

    @State private var model: ServerSignInModel<AppStoreSignInBackend>?

    var body: some View {
        Group {
            if let model {
                ServerSignInContent(model: model, request: request, onCancel: onCancel)
            } else {
                // A view of its own, so onAppear fires and creates the model.
                Color.clear
            }
        }
        .onAppear {
            guard model == nil else { return }
            let model = ServerSignInModel(backend: AppStoreSignInBackend(store: store)) { account in
                onSignedIn(account.server, account.hasKeyPair)
            }
            model.url = request.url
            model.username = request.username
            if let account = store.server(Self.accountId(of: request)) {
                model.url = account.url
                model.username = account.username
            }
            self.model = model
        }
        // A halo://server link must not replace the sheet mid-enrolment.
        .onChange(of: model?.isEnrolling ?? false) { _, enrolling in
            if enrolling { store.serverSignInInProgress = true }
        }
        // Closing the sheet (or moving past the form) leaves no password or code behind.
        .onDisappear { model?.close() }
    }

    private static func accountId(of request: ServerSignInRequest) -> String? {
        switch request.purpose {
        case .signInAgain(let id), .addVaultFrom(let id): id
        case .addVault, .convertMoved: nil
        }
    }
}

private struct ServerSignInContent: View {
    @Bindable var model: ServerSignInModel<AppStoreSignInBackend>
    let request: ServerSignInRequest
    let onCancel: () -> Void
    @State private var inviteError: String?
    @State private var lookingUp = false

    private var check: ServerAddress.Check { ServerAddress.check(model.url) }
    private var invite: ServerLink? {
        if case .invite = ServerLink.parse(model.url) { return ServerLink.parse(model.url) }
        return nil
    }

    private var address: String? {
        guard case .ok(let address, _) = check, invite == nil else { return nil }
        return address
    }

    var body: some View {
        switch model.step {
        case .form: form
        case .enrolment(let info): enrolment(info)
        }
    }

    private var form: some View {
        Form {
            Section {
                TextField("https://halo.example.com", text: $model.url)
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    .keyboardType(.URL)
                    #endif
                    .accessibilityIdentifier("serverURL")
                if case .invite(let server, let token) = invite {
                    Button("Use Invite Link") { lookUp(server: server, token: token) }
                        .disabled(model.working || lookingUp)
                        .accessibilityIdentifier("serverUseInvite")
                }
            } header: {
                Text("Server")
            } footer: {
                switch check {
                case .ok(_, let warning?):
                    Text(warning)
                        .foregroundStyle(.orange)
                        .accessibilityIdentifier("serverPlainHttpWarning")
                case .refused(let text) where !model.url.isEmpty && invite == nil:
                    Text(text).foregroundStyle(.red)
                default:
                    EmptyView()
                }
            }
            Section {
                TextField("Username", text: $model.username)
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    .textContentType(.username)
                    .accessibilityIdentifier("serverUsername")
                SecureField("Password", text: $model.password)
                    .textContentType(.password)
                    .onSubmit { if !model.showsCode { submitForm() } }
                    .accessibilityIdentifier("serverPassword")
                if model.showsCode {
                    TextField("Code from your authenticator app", text: $model.code)
                        .textContentType(.oneTimeCode)
                        #if os(iOS)
                        .keyboardType(.numberPad)
                        #endif
                        .onSubmit(submitForm)
                        .accessibilityIdentifier("server.signin.code")
                }
            } header: {
                Text("Account")
            } footer: {
                Text("This device signs in as \u{201C}\(DeviceIdentity.name)\u{201D}.")
            }
            if let error = model.error ?? inviteError {
                Text(error)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("serverError")
            }
            Section {
                Button(action: submitForm) {
                    if model.working { ProgressView() } else { Text(model.directoryDown ? "Try Again" : "Sign In") }
                }
                .disabled(address == nil || !model.canSubmitForm)
                .accessibilityIdentifier(model.directoryDown ? "server.signin.tryAgain" : "serverSignIn")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
    }

    private func enrolment(_ info: TotpEnrolmentInfo) -> some View {
        Form {
            Section {
                if let image = FingerprintQR.image(for: info.otpauthUri) {
                    Image(decorative: image, scale: 1)
                        .interpolation(.none)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 180, height: 180)
                        .frame(maxWidth: .infinity)
                        .accessibilityLabel("QR code for your authenticator app")
                        .accessibilityIdentifier("server.enrol.qr")
                }
                Text(model.groupedSecret)
                    .font(.system(.body, design: .monospaced))
                    .textSelection(.enabled)
                    .accessibilityIdentifier("server.enrol.secret")
                Button("Copy Secret") { copyToPasteboard(info.secretBase32) }
                    .accessibilityIdentifier("server.enrol.copy")
            } header: {
                Text("Set Up Two-Factor")
            } footer: {
                Text("Your organisation needs a second factor. Scan the code with an authenticator app, or type the secret into it, then enter the code it shows.")
            }
            Section {
                TextField("Code from your authenticator app", text: $model.code)
                    .textContentType(.oneTimeCode)
                    #if os(iOS)
                    .keyboardType(.numberPad)
                    #endif
                    .onSubmit(submitEnrolment)
                    .accessibilityIdentifier("server.enrol.code")
            }
            if let error = model.error {
                Text(error)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("server.enrol.error")
            }
            Section {
                Button(action: submitEnrolment) {
                    if model.working { ProgressView() } else { Text(model.directoryDown ? "Try Again" : "Continue") }
                }
                .disabled(address == nil || !model.canContinueEnrolment)
                .accessibilityIdentifier("server.enrol.continue")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Set Up Two-Factor")
    }

    private func submitForm() {
        guard let address else { return }
        Task { await model.submitForm(address: address) }
    }

    private func submitEnrolment() {
        guard let address else { return }
        Task { await model.submitEnrolment(address: address) }
    }

    private func lookUp(server: String, token: String) {
        lookingUp = true
        inviteError = nil
        Task {
            defer { lookingUp = false }
            do {
                let invite = try await Task.detached { try serverInviteInfo(url: server, token: token) }.value
                model.url = invite.server
                model.username = invite.username
            } catch {
                inviteError = presentableMessage(error)
            }
        }
    }
}

private func copyToPasteboard(_ text: String) {
    #if os(macOS)
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
    #else
    UIPasteboard.general.setItems([[UTType.plainText.identifier: text]], options: [
        .expirationDate: Date().addingTimeInterval(120), .localOnly: true,
    ])
    #endif
}

/// First device: a new Halo passphrase for the key pair (the new-vault screen's fields).
struct KeyPairSetupStep: View {
    @Environment(AppStore.self) private var store
    let server: ServerStore
    let onCancel: () -> Void
    let onDone: (Result) -> Void
    @State private var error: String?

    enum Result {
        case created(code: String)
        /// Another device finished first (409): ask for its passphrase.
        case existsElsewhere(String)
    }

    var body: some View {
        CreateVaultFlow(
            onCancel: onCancel,
            onCreate: { _, passphrase in
                error = nil
                do {
                    onDone(.created(code: try await store.setUpKeyPair(server, passphrase: passphrase)))
                } catch let failure as HaloError where failure.kind == .keyPairExists {
                    onDone(.existsElsewhere(failure.userMessage))
                } catch {
                    self.error = presentableMessage(error)
                }
            },
            heading: "Choose a Halo passphrase",
            explanation: "It unlocks your vaults on \(server.host) on every device you sign in on.",
            createTitle: "Continue",
            busyTitle: "Setting up your account…",
            error: error
        )
    }
}

/// Later device: the Halo passphrase, or "Use Recovery Key instead".
struct KeyPairUnlockStep: View {
    @Environment(AppStore.self) private var store
    let server: ServerStore
    var notice: String?
    let onCancel: () -> Void
    /// `.noKeyPair`: nobody set one up yet, so this device is the first.
    var onNoKeyPair: (() -> Void)?
    /// "I lost my passphrase and Recovery Key…" (recovery spec §5.2); hidden when nil.
    var onLostKeys: (() -> Void)?
    let onDone: () -> Void
    @State private var secret = ""
    @State private var useRecovery = false
    @State private var working = false
    @State private var error: String?

    var body: some View {
        Form {
            if let notice {
                Text(notice).accessibilityIdentifier("keyPairNotice")
            }
            Section {
                if useRecovery {
                    TextField("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX", text: $secret)
                        .font(.system(.body, design: .monospaced))
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.characters)
                        #endif
                        .accessibilityIdentifier("serverRecoveryInput")
                } else {
                    SecureField("Halo passphrase", text: $secret)
                        .onSubmit(unlock)
                        .accessibilityIdentifier("serverPassphrase")
                }
            } header: {
                Text(useRecovery ? "Recovery Key" : "Halo passphrase")
            } footer: {
                Text("The passphrase you chose when you first signed in to \(server.host).")
            }
            Button(useRecovery ? "Use Passphrase Instead" : "Use Recovery Key Instead") {
                useRecovery.toggle()
                secret = ""
                error = nil
            }
            .accessibilityIdentifier("useRecoveryKeyInstead")
            if let onLostKeys {
                Button("I lost my passphrase and Recovery Key\u{2026}", action: onLostKeys)
                    .disabled(working)
                    .accessibilityIdentifier("lostKeys")
            }
            if let error {
                Text(error)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("serverError")
            }
            Section {
                Button(action: unlock) {
                    if working { ProgressView() } else { Text("Unlock") }
                }
                .disabled(secret.isEmpty || working)
                .accessibilityIdentifier("serverUnlock")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
    }

    private func unlock() {
        guard !secret.isEmpty, !working else { return }
        working = true
        error = nil
        let (entered, recovery) = (secret, useRecovery)
        Task {
            defer { working = false }
            do {
                try await store.unlockKeyPair(server, secret: entered, isRecoveryKey: recovery)
                secret = ""
                onDone()
            } catch let failure as HaloError where failure.kind == .noKeyPair && onNoKeyPair != nil {
                onNoKeyPair?()
            } catch {
                self.error = presentableMessage(error)
            }
        }
    }
}

/// Spec §5.1 step 5: add one of the account's vaults from the server, or create one.
struct ServerVaultPicker: View {
    @Environment(AppStore.self) private var store
    let server: ServerStore
    let onDone: () -> Void
    @State private var vaults: [ServerVaultInfo]?
    @State private var name = ""
    @State private var working = false
    @State private var error: String?

    var body: some View {
        Form {
            Section {
                TextField("Vault name", text: $name)
                    .accessibilityIdentifier("newServerVaultName")
                Button("Create Vault") { create() }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || working)
                    .accessibilityIdentifier("createServerVault")
            } header: {
                Text("New vault on \(server.host)")
            }
            Section("On the server") {
                if let vaults {
                    if vaults.isEmpty {
                        Text("No vaults yet.").foregroundStyle(.secondary)
                    }
                    ForEach(vaults, id: \.vaultId) { info in
                        ServerVaultRow(info: info, name: info.entryId.flatMap { store.vault($0)?.name }) {
                            attach(info.vaultId)
                        }
                        .disabled(working)
                    }
                } else {
                    ProgressView()
                }
            }
            if let error {
                Text(error)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("serverError")
            }
        }
        .formStyle(.grouped)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Done", action: onDone).accessibilityIdentifier("serverVaultsDone")
            }
        }
        .task { await load() }
    }

    private func load() async {
        // Newest first: the one just made on another device is at the top.
        do { vaults = try await store.serverVaults(server).sorted { $0.createdAt > $1.createdAt } }
        catch {
            vaults = []
            self.error = presentableMessage(error)
        }
    }

    private func create() {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        run {
            try await store.createServerVault(server, name: trimmed)
            onDone()
        }
    }

    private func attach(_ vaultId: String) {
        run {
            try await store.attachServerVault(server, vaultId: vaultId)
            await load()
        }
    }

    private func run(_ body: @escaping () async throws -> Void) {
        working = true
        error = nil
        Task {
            defer { working = false }
            do { try await body() } catch { self.error = presentableMessage(error) }
        }
    }
}

/// A vault on the server. Its name is encrypted, so one not on this device shows its
/// short id and creation date.
struct ServerVaultRow: View {
    let info: ServerVaultInfo
    /// Its sidebar name, when it's on this device.
    let name: String?
    let onAdd: () -> Void

    static func shortId(_ vaultId: String) -> String { String(vaultId.prefix(8)) }

    var body: some View {
        HStack {
            VStack(alignment: .leading) {
                Text(name ?? "Vault \(Self.shortId(info.vaultId))")
                Text("Created \(Date(timeIntervalSince1970: TimeInterval(info.createdAt)).formatted(date: .abbreviated, time: .omitted))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                if let sharer = SharerSummary(info) {
                    HStack(spacing: 6) {
                        Text(sharer.line).font(.caption)
                        if let badge = sharer.badge {
                            Text(badge.title)
                                .font(.caption2)
                                .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
                                .accessibilityIdentifier("sharerTrust-\(Self.shortId(info.vaultId))")
                        }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("sharedBy-\(Self.shortId(info.vaultId))")
                }
            }
            Spacer()
            if info.entryId != nil {
                Text("On this device").font(.caption).foregroundStyle(.secondary)
            } else {
                Button("Add", action: onAdd)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("addServerVault-\(Self.shortId(info.vaultId))")
            }
        }
    }
}
