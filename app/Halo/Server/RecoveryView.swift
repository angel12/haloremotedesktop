import SwiftUI

/// Server Account ▸ Recovery (server recovery spec §3, §5.3, §8.2): the server's recovery key
/// and this account's part in it; for Recovery admins, Set Up Recovery; for holders and
/// break-glass sessions, Holders to Confirm, Requests (approve or deny) and Replace Recovery
/// Key; for everyone else, Use Break-Glass Code.
struct RecoveryView: View {
    let server: ServerStore
    @State private var model: RecoveryModel
    @State private var confirmingReplace = false
    @State private var usingBreakGlass = false

    init(server: ServerStore) {
        self.server = server
        _model = State(initialValue: RecoveryModel(account: server.account, progress: { server.recoveryProgress }))
    }

    /// Everything here but reading the status needs the key pair.
    private var locked: Bool { !server.keyPairUnlocked }

    var body: some View {
        Form {
            statusSection
            if locked, !model.sections.isEmpty {
                Section {
                    Label("Unlock your Halo key pair to use recovery.", systemImage: "lock")
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("recoveryLocked")
                }
            }
            ForEach(model.sections, id: \.self) { section in
                content(of: section)
            }
            if let warning = model.warning {
                Label(warning, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.orange)
                    .accessibilityIdentifier("recoveryWarning")
            }
            if let notice = model.notice {
                Text(notice).accessibilityIdentifier("recoveryNotice")
            }
            if let error = model.error, model.selectedId == nil {
                Text(error).foregroundStyle(.red).accessibilityIdentifier("recoveryError")
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Recovery")
        .task {
            model.isRecoveryAdmin = server.info.recoveryAdmin
            model.onCounts = { [server] requests, holders in
                server.recoveryRequestsChanged(requests)
                server.recoveryHoldersChanged(holders)
            }
            await model.reload()
        }
        .refreshable { await model.reload() }
        .onChange(of: server.info.recoveryAdmin) { _, flagged in model.isRecoveryAdmin = flagged }
        // Halo locked (a break-glass session ends) or unlocked.
        .onChange(of: server.keyPairUnlocked) { Task { await model.reload() } }
        // The listener's counts moved past what the lists show: read them again.
        .onChange(of: server.recoveryRequestCount) { _, count in
            if count != model.requests.count { Task { await model.reload() } }
        }
        .onChange(of: server.waitingHolderCount) { _, count in
            if count != model.holders.count { Task { await model.reload() } }
        }
        .confirmationDialog("Replace the recovery key?", isPresented: $confirmingReplace, titleVisibility: .visible) {
            Button("Replace Recovery Key") { Task { await model.startReplace() } }
                .accessibilityIdentifier("confirmReplaceRecoveryKey")
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("You'll get a new break-glass code, and the old code stops working. Every holder gets the new key; vaults move to it when a Manager opens them.")
        }
        .sheet(isPresented: Binding(get: { model.pendingCode != nil }, set: { if !$0 { model.cancelCode() } })) {
            if let pending = model.pendingCode {
                BreakGlassCodeSheet(model: model, pending: pending)
            }
        }
        .sheet(isPresented: Binding(get: { model.selectedId != nil },
                                    set: { if !$0 { Task { await model.closeRequest() } } })) {
            RecoveryRequestSheet(model: model, locked: locked)
        }
        .sheet(isPresented: $usingBreakGlass) {
            UseBreakGlassSheet(model: model)
        }
    }

    @ViewBuilder
    private var statusSection: some View {
        Section {
            if let status = model.status {
                if status.setUp, let fingerprint = status.fingerprint {
                    Text(fingerprint)
                        .font(.system(.body, design: .monospaced))
                        .textSelection(.enabled)
                        .accessibilityIdentifier("recoveryFingerprint")
                    if let qr = status.qr, let image = FingerprintQR.image(for: qr) {
                        Image(decorative: image, scale: 1)
                            .interpolation(.none)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 180, height: 180)
                            .frame(maxWidth: .infinity)
                            .accessibilityLabel("QR code")
                            .accessibilityIdentifier("recoveryQR")
                    }
                } else {
                    Text("Not set up").accessibilityIdentifier("recoveryNotSetUp")
                }
                if let role = RecoveryPresentation.roleTitle(status.role) {
                    LabeledContent("You", value: role).accessibilityIdentifier("recoveryRole")
                }
                if status.keyChanged {
                    Label("The server's recovery key changed, and this device can't confirm the new one. Nothing uses it until it is checked: compare this fingerprint with another Recovery admin.",
                          systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange)
                        .accessibilityIdentifier("recoveryKeyChanged")
                }
            } else if !model.loaded {
                ProgressView()
            }
        } header: {
            Text("Recovery Key")
        } footer: {
            if let status = model.status, !status.setUp, !model.isRecoveryAdmin {
                Text("A Recovery admin sets up recovery for \(server.host).")
            }
        }
    }

    @ViewBuilder
    private func content(of section: RecoveryModel.Section) -> some View {
        switch section {
        case .setUp:
            Section {
                Button("Set Up Recovery\u{2026}") { Task { await model.startSetUp() } }
                    .disabled(locked || model.working)
                    .accessibilityIdentifier("setUpRecovery")
            } footer: {
                Text("Lets Recovery admins give people who lost their passphrase and Recovery Key new keys. You'll get a break-glass code to print or write down.")
            }
        case .holders:
            Section("Holders to Confirm") {
                ForEach(model.holders, id: \.userId) { holder in
                    HolderRow(holder: holder, canShare: model.canShare(with: holder) && !locked && !model.working) {
                        Task { await model.share(with: holder) }
                    }
                }
            }
        case .requests:
            Section("Requests") {
                if model.requests.isEmpty {
                    Text("No open requests").foregroundStyle(.secondary)
                        .accessibilityIdentifier("recoveryRequestsEmpty")
                }
                ForEach(model.requests) { request in
                    Button { model.selectedId = request.id } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(request.username)
                            Text(RecoveryRequestSheet.detail(request)).font(.caption).foregroundStyle(.secondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("recoveryRequest-\(request.username)")
                }
            }
        case .replace:
            Section {
                Button("Replace Recovery Key\u{2026}") { confirmingReplace = true }
                    .disabled(locked || model.working)
                    .accessibilityIdentifier("replaceRecoveryKey")
            } footer: {
                Text("If the break-glass code or a holder's device may be lost or exposed.")
            }
        case .useBreakGlass:
            Section {
                Button("Use Break-Glass Code\u{2026}") {
                    model.breakGlassError = nil
                    usingBreakGlass = true
                }
                .disabled(locked || model.working)
                .accessibilityIdentifier("useBreakGlass")
            } footer: {
                Text("With the printed break-glass code you can act as a holder until Halo locks. Nothing is stored.")
            }
        case .makeMeAHolder:
            Section {
                Button("Make Me a Holder") { Task { await model.makeMeAHolder() } }
                    .disabled(locked || model.working)
                    .accessibilityIdentifier("makeMeAHolder")
            } footer: {
                Text("You're a Recovery admin waiting for the key: keep it on your own key pair, so you won't need the code again.")
            }
        }
    }
}

/// A Recovery admin waiting for the key: their fingerprint, its trust here, and Share.
private struct HolderRow: View {
    let holder: HolderInfo
    let canShare: Bool
    let share: () -> Void

    var body: some View {
        let badge = MemberPresentation.badge(for: holder.trust)
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(holder.username)
                Spacer()
                Text(badge.title)
                    .font(.caption2)
                    .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
                    .accessibilityIdentifier("holderBadge-\(holder.username)")
            }
            Text("\(holder.username) was made a Recovery admin. Compare this fingerprint with theirs, then share the recovery key with them.")
                .font(.caption).foregroundStyle(.secondary)
            Text(holder.fingerprint)
                .font(.system(.caption, design: .monospaced))
                .textSelection(.enabled)
            if holder.trust == .keyChanged {
                Text("\(holder.username)'s key changed. Halo won't share the recovery key with it.")
                    .font(.caption).foregroundStyle(.red)
            }
            Button("Share", action: share)
                .disabled(!canShare)
                .accessibilityIdentifier("shareRecovery-\(holder.username)")
        }
        .accessibilityElement(children: .contain)
    }
}

/// One open request: the person, their new fingerprint to compare, the vaults it brings back,
/// Approve (with the pass's progress) and Deny.
private struct RecoveryRequestSheet: View {
    let model: RecoveryModel
    let locked: Bool
    @State private var confirmingDeny = false

    /// "2 hours ago · iPhone · 10.0.0.2".
    static func detail(_ request: RecoveryRequestView) -> String {
        let when = Date(timeIntervalSince1970: TimeInterval(request.createdAt))
        let relative = when.formatted(.relative(presentation: .named, unitsStyle: .wide))
        return [relative, request.deviceName, request.ip].compactMap { $0 }.joined(separator: " \u{00B7} ")
    }

    var body: some View {
        NavigationStack {
            Form {
                if let request = model.selected {
                    form(request)
                } else {
                    Text("This request is no longer open.").foregroundStyle(.secondary)
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Recovery Request")
            .confirmationDialog("Deny \(model.selected?.username ?? "this")'s request?",
                                isPresented: $confirmingDeny, titleVisibility: .visible,
                                presenting: model.selected) { request in
                Button("Deny", role: .destructive) { Task { _ = await model.deny(id: request.id) } }
                    .accessibilityIdentifier("confirmDenyRecovery")
                Button("Cancel", role: .cancel) {}
            } message: { request in
                Text("\(request.username) is told to contact their administrator.")
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { Task { await model.closeRequest() } }
                        .disabled(model.approvingId != nil)
                        .accessibilityIdentifier("closeRecoveryRequest")
                }
            }
        }
        .interactiveDismissDisabled(model.approvingId != nil)
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 480)
        #endif
    }

    @ViewBuilder
    private func form(_ request: RecoveryRequestView) -> some View {
        let approving = model.approvingId == request.id
        Section(request.username) {
            LabeledContent("Asked", value: Date(timeIntervalSince1970: TimeInterval(request.createdAt))
                .formatted(date: .abbreviated, time: .shortened))
            if let device = request.deviceName { LabeledContent("Device", value: device) }
            if let ip = request.ip { LabeledContent("IP address", value: ip) }
        }
        Section("New Fingerprint") {
            Text(request.fingerprint.isEmpty ? "No fingerprint" : request.fingerprint)
                .font(.system(.body, design: .monospaced))
                .textSelection(.enabled)
                .accessibilityIdentifier("recoveryRequestFingerprint")
            Text(RecoveryPresentation.checkLine(username: request.username))
                .font(.callout)
        }
        Section {
            Text(RecoveryPresentation.vaultCounts(recoverable: request.recoverableVaults,
                                                  manager: request.managerVaults))
                .accessibilityIdentifier("recoveryRequestVaults")
        } header: {
            Text("Vaults")
        } footer: {
            Text("Recoverable vaults come back from their recovery copies. The others come back when a Manager re-adds \(request.username).")
        }
        Section {
            Button("Approve") { Task { _ = await model.approve(id: request.id) } }
                .disabled(locked || model.working || request.fingerprint.isEmpty)
                .accessibilityIdentifier("approveRecovery")
            if approving {
                if let progress = model.progress, let fraction = progress.fraction {
                    ProgressView(value: fraction) {
                        Text("Recovering vaults: \(progress.done) of \(progress.total)")
                    }
                    .accessibilityIdentifier("recoveryProgress")
                } else {
                    ProgressView("Approving\u{2026}").accessibilityIdentifier("recoveryProgress")
                }
            }
            Button("Deny\u{2026}", role: .destructive) { confirmingDeny = true }
                .disabled(locked || model.working)
                .accessibilityIdentifier("denyRecovery")
        }
        if let error = model.error {
            Text(error).foregroundStyle(.red).accessibilityIdentifier("recoveryRequestError")
        }
    }
}

/// A new break-glass code, shown once, then typed back in full before anything is uploaded.
private struct BreakGlassCodeSheet: View {
    let model: RecoveryModel
    let pending: RecoveryModel.PendingCode
    @State private var typed = ""
    @State private var confirming = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 20) {
                    Text("Save the Break-Glass Code").font(.title2.bold())
                    Text(RecoveryPresentation.codeIntro)
                        .multilineTextAlignment(.center)
                        .foregroundStyle(.secondary)
                    // No text selection: Copy below keeps the code off other devices' clipboards.
                    Text(pending.code)
                        .font(.system(.body, design: .monospaced).bold())
                        .multilineTextAlignment(.center)
                        .padding()
                        .background(.quaternary, in: RoundedRectangle(cornerRadius: 12))
                        .accessibilityIdentifier("breakGlassCode")
                    HStack {
                        Button("Copy", systemImage: "doc.on.doc") { SecretPasteboard.copy(pending.code) }
                        ShareLink(item: pending.code) { Label("Share or save\u{2026}", systemImage: "square.and.arrow.up") }
                    }
                    Text("Type the whole code to confirm you have it.").font(.callout)
                    TextField("Break-glass code", text: $typed, axis: .vertical)
                        .font(.system(.body, design: .monospaced))
                        .textFieldStyle(.roundedBorder)
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.characters)
                        #endif
                        .accessibilityIdentifier("breakGlassConfirm")
                    if let error = model.codeError {
                        Text(error).foregroundStyle(.red).accessibilityIdentifier("breakGlassConfirmError")
                    }
                    Button {
                        Task {
                            confirming = true
                            _ = await model.confirmCode(typed)
                            confirming = false
                        }
                    } label: {
                        if confirming { ProgressView() } else { Text(pending.replacing ? "Replace Key" : "Set Up Recovery") }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(confirming || typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .accessibilityIdentifier("confirmBreakGlass")
                }
                .padding(32)
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
            }
            .navigationTitle(pending.replacing ? "Replace Recovery Key" : "Set Up Recovery")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.cancelCode() }
                        .disabled(confirming)
                        .accessibilityIdentifier("cancelBreakGlass")
                }
            }
        }
        .interactiveDismissDisabled(true)
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 520)
        #endif
    }
}

/// Use Break-Glass Code: the printed code, to act as a holder until Halo locks.
private struct UseBreakGlassSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: RecoveryModel
    @State private var code = ""
    @State private var working = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Break-glass code", text: $code, axis: .vertical)
                        .font(.system(.body, design: .monospaced))
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.characters)
                        #endif
                        .accessibilityIdentifier("breakGlassCodeInput")
                } footer: {
                    Text("Halo checks the code against the server's recovery key and keeps it only until Halo locks.")
                }
                if let error = model.breakGlassError {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("breakGlassError")
                }
                Button {
                    Task {
                        working = true
                        let used = await model.useBreakGlass(code: code)
                        working = false
                        if used { dismiss() }
                    }
                } label: {
                    if working { ProgressView() } else { Text("Use Code") }
                }
                .disabled(working || code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .accessibilityIdentifier("useBreakGlassSubmit")
            }
            .formStyle(.grouped)
            .navigationTitle("Use Break-Glass Code")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(working)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 300)
        #endif
    }
}
