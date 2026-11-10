import SwiftUI

/// Members… from a server vault's header menu (server spec §7), for every role: who has the
/// vault and how; Managers add, change and remove; everyone can leave and keep or delete the
/// sign-ins saved for them.
struct MembersSheet: View {
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    let server: ServerStore
    @State private var model: MembersModel?
    @State private var loadError: String?

    var body: some View {
        NavigationStack {
            Group {
                if let model {
                    MembersContent(vault: vault, model: model, dismissSheet: { dismiss() })
                } else if let loadError {
                    ContentUnavailableView("Members unavailable", systemImage: "person.2.slash",
                                           description: Text(loadError))
                } else {
                    ProgressView("Checking the member list…")
                }
            }
            .navigationTitle("Members")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }.accessibilityIdentifier("membersDone")
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 520, minHeight: 520)
        #endif
        .task {
            guard model == nil else { return }
            do {
                let members = try await server.vaultMembers(entryId: vault.id)
                let created = MembersModel(members: members)
                created.onError = { error in vault.noteOpenError(error) }
                model = created
                await created.reload()
            } catch {
                vault.noteOpenError(error)
                loadError = presentableMessage(error)
            }
        }
    }
}

private struct MembersContent: View {
    let vault: VaultStore
    let model: MembersModel
    let dismissSheet: () -> Void
    @State private var adding = false
    @State private var editing: MemberInfo?
    @State private var verifying: MemberInfo?
    @State private var removing: MemberInfo?
    @State private var leaving = false
    @State private var savedSignIns: [SavedSignIn] = []

    var body: some View {
        List {
            if let error = model.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("membersError")
            }
            Section {
                if !model.loaded {
                    ProgressView()
                }
                ForEach(model.list, id: \.userId) { member in
                    MemberRow(member: member, actions: model.actions(for: member),
                              edit: { editing = member }, verify: { verifying = member },
                              remove: { removing = member })
                }
                if model.isManager {
                    Button("Add Member…", systemImage: "person.badge.plus") { adding = true }
                        .accessibilityIdentifier("addMember")
                }
            } header: {
                // Not on the Section: an identifier there replaces every row's own.
                Text("Members").accessibilityIdentifier("membersList")
            }
            Section {
                if savedSignIns.isEmpty {
                    Text("None. A sign-in saved for one computer appears here.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                ForEach(savedSignIns, id: \.hostId) { saved in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(saved.hostName)
                            Text(saved.username).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Delete", role: .destructive) { deleteSaved(saved) }
                            .buttonStyle(.borderless)
                            .accessibilityIdentifier("deleteSavedSignIn-\(saved.hostName)")
                    }
                }
            } header: {
                Text("My saved sign-ins").accessibilityIdentifier("savedSignIns")
            }
            Section {
                Button("Leave Vault…", role: .destructive) { leaving = true }
                    .accessibilityIdentifier("leaveVault")
            }
        }
        .disabled(model.working && !model.loaded)
        .onAppear(perform: loadSavedSignIns)
        .sheet(isPresented: $adding) { AddMemberSheet(model: model) }
        .sheet(item: $editing) { EditMemberSheet(model: model, member: $0) }
        .sheet(item: $verifying) { VerifyFingerprintSheet(model: model, member: $0) }
        .confirmationDialog(
            "Remove \(removing?.username ?? "")?", isPresented: Binding(
                get: { removing != nil }, set: { if !$0 { removing = nil } }),
            presenting: removing
        ) { member in
            Button("Remove \(member.username)", role: .destructive) {
                Task { await model.remove(userId: member.userId) }
            }
            .accessibilityIdentifier("memberRemoveConfirm")
        } message: { member in
            Text("\(member.username) loses access at once. Halo then rotates the vault's keys, so what they saw stays closed to them from now on.")
        }
        .confirmationDialog("Leave \(vault.name)?", isPresented: $leaving) {
            Button("Leave Vault", role: .destructive) {
                Task {
                    guard await model.leave() else { return }
                    // The server reports it gone too; this shows "Access removed" at once.
                    vault.gone = true
                    dismissSheet()
                }
            }
            .accessibilityIdentifier("leaveVaultConfirm")
        } message: {
            Text("You lose access to \(vault.name). A Manager can add you again. The copy on this device stays until you export or remove it.")
        }
    }

    private func loadSavedSignIns() {
        savedSignIns = (try? vault.core?.savedSignIns()) ?? []
    }

    private func deleteSaved(_ saved: SavedSignIn) {
        do {
            try vault.core?.deleteSavedSignIn(hostId: saved.hostId)
            model.error = nil
        } catch {
            model.error = presentableMessage(error)
        }
        loadSavedSignIns()
    }
}

extension MemberInfo: Identifiable {
    public var id: String { userId }
}

private struct MemberRow: View {
    let member: MemberInfo
    let actions: MemberActions
    let edit: () -> Void
    let verify: () -> Void
    let remove: () -> Void

    var body: some View {
        let badge = MemberPresentation.badge(for: member)
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(MemberPresentation.displayName(member))
                Text("\(MemberPresentation.roleTitle(member.role)) · \(MemberPresentation.scopeSummary(member.scope))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Text(badge.title)
                .font(.caption2)
                .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
                .accessibilityIdentifier("memberBadge-\(member.username)")
            if actions.canVerify || actions.canEdit || actions.canRemove {
                Menu {
                    if actions.canVerify {
                        Button("Verify…", systemImage: "checkmark.shield", action: verify)
                            .accessibilityIdentifier("verifyMember-\(member.username)")
                    }
                    if actions.canEdit {
                        Button("Change Role or Access…", systemImage: "slider.horizontal.3", action: edit)
                            .accessibilityIdentifier("editMember-\(member.username)")
                    }
                    if actions.canRemove {
                        Button("Remove…", systemImage: "person.badge.minus", role: .destructive, action: remove)
                            .accessibilityIdentifier("memberRemove-\(member.username)")
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
                .accessibilityLabel("Actions for \(member.username)")
                .accessibilityIdentifier("memberActions-\(member.username)")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("member-\(member.username)")
    }
}

/// Role and scope pickers, with the credential checklist for Selected.
private struct RoleScopeFields: View {
    @Binding var draft: MemberDraft
    let credentials: [CredentialChoice]

    var body: some View {
        Picker("Role", selection: $draft.role) {
            ForEach([MemberRole.viewer, .editor, .manager], id: \.self) { Text(MemberPresentation.roleTitle($0)).tag($0) }
        }
        .accessibilityIdentifier("memberRole")
        if draft.scopePickerShown {
            Picker("Credentials", selection: $draft.scopeKind) {
                ForEach(MemberDraft.ScopeKind.allCases) { Text($0.title).tag($0) }
            }
            .accessibilityIdentifier("memberScope")
            if draft.scopeKind == .selected {
                if credentials.isEmpty {
                    Text("This vault has no credentials yet.").font(.caption).foregroundStyle(.secondary)
                }
                ForEach(credentials, id: \.id) { choice in
                    Toggle(choice.name, isOn: Binding(
                        get: { draft.selected.contains(choice.id) },
                        set: { if $0 { draft.selected.insert(choice.id) } else { draft.selected.remove(choice.id) } }))
                    .accessibilityIdentifier("memberCredential-\(choice.name)")
                }
            }
        } else {
            Text("A Manager always has access to all credentials.").font(.caption).foregroundStyle(.secondary)
        }
    }
}

/// Add Member…: search, check their fingerprint, pick a role and scope.
struct AddMemberSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: MembersModel
    @State private var query = ""
    @State private var search: UserSearchModel?
    @State private var picked: UserCandidate?
    @State private var draft = MemberDraft()
    @State private var credentials: [CredentialChoice] = []
    @State private var verifying: UserCandidate?

    var body: some View {
        NavigationStack {
            Form {
                if let error = model.error {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("addMemberError")
                }
                Section("Find a person") {
                    TextField("Search by username", text: $query)
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                        .accessibilityIdentifier("memberSearch")
                        .onChange(of: query) { search?.queryChanged(query) }
                    if let search {
                        if search.searching { ProgressView() }
                        if let error = search.error { Text(error).foregroundStyle(.red) }
                        ForEach(search.results, id: \.userId) { candidate in
                            Button { picked = candidate } label: {
                                HStack {
                                    Text(candidate.username)
                                    Spacer()
                                    let badge = MemberPresentation.badge(for: candidate.trust)
                                    Text(badge.title).font(.caption2)
                                        .foregroundStyle(badge.isWarning ? Color.red : Color.secondary)
                                    if picked?.userId == candidate.userId { Image(systemName: "checkmark") }
                                }
                                // The whole row taps, not just its text.
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .accessibilityIdentifier("memberResult-\(candidate.username)")
                        }
                    }
                }
                if let picked {
                    Section(picked.username) {
                        let badge = MemberPresentation.badge(for: picked.trust)
                        LabeledContent("Fingerprint", value: badge.title)
                        if picked.trust == .keyChanged {
                            Text("\(picked.username)'s key changed. Halo won't add them.")
                                .font(.caption).foregroundStyle(.red)
                        } else if picked.trust == .new {
                            Text("Compare fingerprints with them before they read credentials.")
                                .font(.caption).foregroundStyle(.secondary)
                        }
                        Button("Verify…", systemImage: "checkmark.shield") { verifying = picked }
                            .accessibilityIdentifier("verifyCandidate")
                    }
                    Section("Access") {
                        RoleScopeFields(draft: $draft, credentials: credentials)
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Add Member")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        guard let picked else { return }
                        Task { if await model.add(userId: picked.userId, draft: draft) { dismiss() } }
                    }
                    .disabled(picked == nil || picked?.trust == .keyChanged || !draft.isComplete || model.working)
                    .accessibilityIdentifier("memberAddConfirm")
                }
            }
            .sheet(item: $verifying) { candidate in
                VerifyFingerprintSheet(model: model, candidate: candidate) {
                    // Their key is now compared: show it, and in the results too.
                    if let current = picked, current.userId == candidate.userId {
                        picked = UserCandidate(userId: current.userId, username: current.username,
                                               trust: .verified, fingerprint: current.fingerprint)
                    }
                    search?.queryChanged(query)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 520)
        #endif
        .task {
            model.error = nil
            search = UserSearchModel { [model] in try await model.search($0) }
            credentials = await model.credentials()
        }
    }
}

extension UserCandidate: Identifiable {
    public var id: String { userId }
}

/// Change a member's role or scope (narrowing rotates the vault's keys).
struct EditMemberSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: MembersModel
    let member: MemberInfo
    @State private var draft: MemberDraft
    @State private var credentials: [CredentialChoice] = []

    init(model: MembersModel, member: MemberInfo) {
        self.model = model
        self.member = member
        _draft = State(initialValue: MemberDraft(role: member.role, scope: member.scope))
    }

    var body: some View {
        NavigationStack {
            Form {
                if let error = model.error {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("editMemberError")
                }
                Section(member.username) {
                    RoleScopeFields(draft: $draft, credentials: credentials)
                }
                Text("Taking away a role or credentials rotates the vault's keys.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            .formStyle(.grouped)
            .navigationTitle("Change \(member.username)")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        Task { if await model.change(userId: member.userId, draft: draft) { dismiss() } }
                    }
                    .disabled(!draft.isComplete || model.working)
                    .accessibilityIdentifier("memberChangeConfirm")
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 420)
        #endif
        .task {
            model.error = nil
            credentials = await model.credentials()
        }
    }
}

/// Verify…: both fingerprints as digits and QR codes, Mark as Verified, and on iPhone Scan
/// Their Code (a scan that matches marks them verified).
struct VerifyFingerprintSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: MembersModel
    let userId: String
    let username: String
    let fingerprint: FingerprintInfo
    let trust: KeyTrust
    /// Called after the person was marked verified (the caller refreshes what it shows).
    let onVerified: () -> Void
    @State private var outcome: VerifyOutcome?
    #if os(iOS)
    @State private var scanning = false
    #endif

    init(model: MembersModel, member: MemberInfo, onVerified: @escaping () -> Void = {}) {
        self.model = model
        userId = member.userId
        username = member.username
        fingerprint = member.fingerprint
        trust = member.trust
        self.onVerified = onVerified
    }

    init(model: MembersModel, candidate: UserCandidate, onVerified: @escaping () -> Void = {}) {
        self.model = model
        userId = candidate.userId
        username = candidate.username
        fingerprint = candidate.fingerprint
        trust = candidate.trust
        self.onVerified = onVerified
    }

    var body: some View {
        NavigationStack {
            Form {
                if let error = model.error {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("verifyError")
                }
                if let outcome {
                    Label(outcome.message, systemImage: outcome.isMatch ? "checkmark.seal.fill" : "xmark.octagon.fill")
                        .foregroundStyle(outcome.isMatch ? Color.green : Color.red)
                        .accessibilityIdentifier("verifyOutcome")
                }
                FingerprintSection(title: "Your fingerprint", info: model.myFingerprint(),
                                   digitsId: "myFingerprint", qrId: "myFingerprintQR")
                FingerprintSection(title: "\(username)'s fingerprint", info: fingerprint,
                                   digitsId: "theirFingerprint", qrId: "theirFingerprintQR")
                #if os(iOS)
                Button("Scan Their Code", systemImage: "qrcode.viewfinder") { scanning = true }
                    .accessibilityIdentifier("scanTheirCode")
                #endif
                Text("Read the digits out to each other, or scan the code, in person or on a call you trust. Mark them verified only when both match.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            .formStyle(.grouped)
            .navigationTitle("Verify \(username)")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Mark as Verified") {
                        Task {
                            if await model.markVerified(userId: userId) {
                                onVerified()
                                dismiss()
                            }
                        }
                    }
                    .disabled(model.working)
                    .accessibilityIdentifier("markVerified")
                }
            }
            #if os(iOS)
            .sheet(isPresented: $scanning) {
                ScanTheirCodeSheet(username: username) { code in
                    let result = await model.verifyScan(code, userId: userId, trust: trust)
                    outcome = result
                    if result.isMatch { onVerified() }
                    return result
                }
            }
            #endif
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 560)
        #endif
        .onAppear { model.error = nil }
    }
}

private struct FingerprintSection: View {
    let title: String
    let info: FingerprintInfo
    let digitsId: String
    let qrId: String

    var body: some View {
        Section(title) {
            Text(info.digits)
                .font(.system(.body, design: .monospaced))
                .textSelection(.enabled)
                .accessibilityIdentifier(digitsId)
            if let image = FingerprintQR.image(for: info.qrPayload) {
                Image(decorative: image, scale: 1)
                    .interpolation(.none)
                    .resizable()
                    .scaledToFit()
                    .frame(width: 180, height: 180)
                    .frame(maxWidth: .infinity)
                    .accessibilityLabel("QR code")
                    .accessibilityIdentifier(qrId)
            }
        }
    }
}
