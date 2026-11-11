import SwiftUI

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
    }

    @State private var step = Step.signIn
    @State private var started = false
    @State private var server: ServerStore?
    /// Shown above the passphrase step (another device set the key pair up first).
    @State private var notice: String?

    var body: some View {
        NavigationStack {
            Group {
                switch step {
                case .signIn:
                    ServerSignInForm(request: request, onCancel: { dismiss() }) { server, hasKeyPair in
                        self.server = server
                        if server.keyPairUnlocked {
                            finishKeyPair()
                        } else {
                            step = hasKeyPair ? .passphrase : .newPassphrase
                        }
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
                                          }) { finishKeyPair() }
                    }
                case .vaults:
                    if let server {
                        ServerVaultPicker(server: server) { dismiss() }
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
                step = account.keyPairUnlocked ? .vaults : .passphrase
            }
            // A moved vault whose server is already signed in here: no new sign-in.
            if case .convertMoved = request.purpose, let account = store.serverAccount(forMovedTo: request.url),
               account.resumed {
                server = account
                if account.keyPairUnlocked { finishKeyPair() } else { step = .passphrase }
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
        }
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

/// URL, username, password and TOTP code. Links prefill the first two; an invite link
/// in the URL field is looked up for its server and username.
struct ServerSignInForm: View {
    @Environment(AppStore.self) private var store
    let request: ServerSignInRequest
    let onCancel: () -> Void
    let onSignedIn: (ServerStore, Bool) -> Void

    @State private var url = ""
    @State private var username = ""
    @State private var password = ""
    @State private var code = ""
    @State private var working = false
    @State private var error: String?
    @State private var started = false

    private var check: ServerAddress.Check { ServerAddress.check(url) }
    private var invite: ServerLink? {
        if case .invite = ServerLink.parse(url) { return ServerLink.parse(url) }
        return nil
    }

    private var canSignIn: Bool {
        guard case .ok = check, invite == nil else { return false }
        return !username.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
            && code.count >= 6 && !working
    }

    var body: some View {
        Form {
            Section {
                TextField("https://halo.example.com", text: $url)
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    .keyboardType(.URL)
                    #endif
                    .accessibilityIdentifier("serverURL")
                if case .invite(let server, let token) = invite {
                    Button("Use Invite Link") { lookUp(server: server, token: token) }
                        .disabled(working)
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
                case .refused(let text) where !url.isEmpty && invite == nil:
                    Text(text).foregroundStyle(.red)
                default:
                    EmptyView()
                }
            }
            Section {
                TextField("Username", text: $username)
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    .textContentType(.username)
                    .accessibilityIdentifier("serverUsername")
                SecureField("Password", text: $password)
                    .textContentType(.password)
                    .accessibilityIdentifier("serverPassword")
                TextField("Code from your authenticator app", text: $code)
                    .textContentType(.oneTimeCode)
                    #if os(iOS)
                    .keyboardType(.numberPad)
                    #endif
                    .onSubmit(signIn)
                    .accessibilityIdentifier("serverCode")
            } header: {
                Text("Account")
            } footer: {
                Text("This device signs in as \u{201C}\(DeviceIdentity.name)\u{201D}.")
            }
            if let error {
                Text(error)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("serverError")
            }
            Section {
                Button(action: signIn) {
                    if working { ProgressView() } else { Text("Sign In") }
                }
                .disabled(!canSignIn)
                .accessibilityIdentifier("serverSignIn")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
        .onAppear {
            guard !started else { return }
            started = true
            url = request.url
            username = request.username
            if let account = store.server(accountId(of: request)) {
                url = account.url
                username = account.username
            }
        }
    }

    private func accountId(of request: ServerSignInRequest) -> String? {
        switch request.purpose {
        case .signInAgain(let id), .addVaultFrom(let id): id
        case .addVault, .convertMoved: nil
        }
    }

    private func lookUp(server: String, token: String) {
        working = true
        error = nil
        Task {
            defer { working = false }
            do {
                let invite = try await Task.detached { try serverInviteInfo(url: server, token: token) }.value
                url = invite.server
                username = invite.username
            } catch {
                self.error = presentableMessage(error)
            }
        }
    }

    private func signIn() {
        guard canSignIn, case .ok(let address, _) = check else { return }
        working = true
        error = nil
        let (user, pass, totp) = (username.trimmingCharacters(in: .whitespaces), password, code)
        Task {
            defer { working = false }
            do {
                let (server, hasKeyPair) = try await store.signInToServer(
                    url: address, username: user, password: pass, totp: totp)
                password = ""
                onSignedIn(server, hasKeyPair)
            } catch {
                code = ""
                self.error = signInMessage(error, host: URL(string: address)?.host() ?? address)
            }
        }
    }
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
