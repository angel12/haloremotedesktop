import SwiftUI

/// Members… from a server vault's header menu (server spec §7), for every role: who has the
/// vault and how; Managers add, change and remove; everyone can leave and keep or delete the
/// sign-ins saved for them.
struct MembersSheet: View {
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    let server: ServerStore
    @State private var model: MembersModel?
    @State private var groups: DirectoryGroupsModel?
    @State private var recovery: VaultRecoveryModel?
    @State private var loadError: String?

    var body: some View {
        NavigationStack {
            Group {
                if let model, let groups, let recovery {
                    MembersContent(vault: vault, model: model, groups: groups, recovery: recovery,
                                   dismissSheet: { dismiss() })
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
                let createdGroups = DirectoryGroupsModel(members: members, host: server.host,
                                                         isManager: { [weak created] in created?.isManager ?? false })
                createdGroups.onError = { error in vault.noteOpenError(error) }
                let createdRecovery = Self.recoveryModel(members: members, vault: vault, membersModel: created)
                created.onError = { [weak createdRecovery] error in
                    vault.noteOpenError(error)
                    // "Re-add or remove <name> first": bring the Waiting for you prompt up to date.
                    if VaultRecoveryModel.isWaitingForReadd(error) {
                        Task { await createdRecovery?.reloadPending() }
                    }
                }
                model = created
                groups = createdGroups
                recovery = createdRecovery
                async let loadMembers: Void = created.reload()
                async let loadGroups: Void = createdGroups.reload()
                // pendingRecovers is for Managers: wait for the role.
                await loadMembers
                await createdRecovery.reload()
                await loadGroups
            } catch {
                vault.noteOpenError(error)
                loadError = presentableMessage(error)
            }
        }
    }

    /// Recovery and "Waiting for you", on the same `VaultMembers` as the list, reporting to the vault.
    private static func recoveryModel(members: any VaultMembersProtocol, vault: VaultStore,
                                      membersModel: MembersModel) -> VaultRecoveryModel {
        let recovery = VaultRecoveryModel(members: members,
                                          isManager: { [weak membersModel] in membersModel?.isManager ?? false },
                                          changedKey: { vault.changedRecoveryKey })
        recovery.onError = { error in vault.noteOpenError(error) }
        recovery.onRecoveryChanged = { on in if !on { vault.recoveryTurnedOff() } }
        recovery.onKeyTrusted = { vault.recoveryKeyTrusted() }
        recovery.onPendingCount = { count in vault.pendingRecovers(count: count) }
        recovery.onMembersChanged = { [weak membersModel] in await membersModel?.reload() }
        return recovery
    }
}

private struct MembersContent: View {
    let vault: VaultStore
    let model: MembersModel
    let groups: DirectoryGroupsModel
    let recovery: VaultRecoveryModel
    let dismissSheet: () -> Void
    @State private var removingInstead: PendingRecoverInfo?
    @State private var trustingKey: String?
    @State private var adding = false
    @State private var addingGroupRule = false
    @State private var removingRule: GroupRuleInfo?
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
            if recovery.showsWaiting {
                Section {
                    ForEach(recovery.waiting, id: \.userId) { info in
                        WaitingForReaddRow(info: info, working: recovery.working,
                                           readd: { Task { await recovery.readd(info) } },
                                           notNow: { recovery.notNow(info) },
                                           removeInstead: { removingInstead = info })
                    }
                } header: {
                    Text("Waiting for you").accessibilityIdentifier("members.waiting")
                } footer: {
                    Text("An administrator reset these members' keys. Compare the fingerprint with them before you re-add them.")
                }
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
            if model.isManager || !groups.rules.isEmpty || groups.error != nil {
                Section {
                    if let error = groups.error {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.red)
                            .accessibilityIdentifier("groupsError")
                    }
                    ForEach(groups.rules, id: \.ruleId) { rule in
                        GroupRuleRow(rule: rule, canRemove: groups.canManage, remove: { removingRule = rule })
                    }
                    if groups.rules.isEmpty && groups.loaded && groups.error == nil {
                        Text("No group rules.").font(.caption).foregroundStyle(.secondary)
                    }
                    if groups.canManage {
                        Button("Add Group Rule…", systemImage: "person.3") { addingGroupRule = true }
                            .accessibilityIdentifier("members.groups.add")
                    }
                    Text(GroupRulePresentation.trustLine).font(.caption).foregroundStyle(.secondary)
                } header: {
                    Text("Directory groups").accessibilityIdentifier("members.groups")
                }
            }
            RecoverySection(recovery: recovery, trust: { trustingKey = $0 })
            Section {
                NavigationLink {
                    HistoryView(members: model.members)
                } label: {
                    Label("History", systemImage: "clock.arrow.circlepath")
                }
                .accessibilityIdentifier("vaultHistory")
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
        .onChange(of: vault.pendingRecoversNotices) {
            Task { await recovery.reloadPending() }
        }
        .sheet(isPresented: $adding) { AddMemberSheet(model: model) }
        .sheet(isPresented: $addingGroupRule) { AddGroupRuleSheet(model: model, groups: groups) }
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
        .confirmationDialog(
            "Remove the rule for \(removingRule?.groupName ?? "")?", isPresented: Binding(
                get: { removingRule != nil }, set: { if !$0 { removingRule = nil } }),
            presenting: removingRule
        ) { rule in
            Button("Remove Rule", role: .destructive) {
                Task { await groups.remove(rule); await model.reload() }
            }
            .accessibilityIdentifier("groupRuleRemoveConfirm")
        } message: { rule in
            Text(GroupRulePresentation.removeMessage(rule))
        }
        .confirmationDialog("Turn off recovery for \(vault.name)?", isPresented: Binding(
            get: { recovery.confirmingTurnOff }, set: { recovery.confirmingTurnOff = $0 }),
                            titleVisibility: .visible) {
            Button("Turn Off", role: .destructive) {
                Task { await recovery.confirmTurnOff() }
            }
            .accessibilityIdentifier("confirmTurnOffRecovery")
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(VaultRecoveryModel.turnOffMessage)
        }
        .confirmationDialog("Trust the server's new recovery key?", isPresented: Binding(
            get: { trustingKey != nil }, set: { if !$0 { trustingKey = nil } }),
                            titleVisibility: .visible, presenting: trustingKey) { fingerprint in
            Button("Trust New Key") {
                // Exactly the fingerprint shown, never one fetched again.
                Task { await recovery.trustNewKey(fingerprint: fingerprint) }
            }
            .accessibilityIdentifier("confirmTrustRecoveryKey")
            Button("Cancel", role: .cancel) {}
        } message: { fingerprint in
            Text("Only if a Recovery admin confirmed this fingerprint with you: \(fingerprint)")
        }
        .confirmationDialog(
            "Remove \(removingInstead?.username ?? "") instead?", isPresented: Binding(
                get: { removingInstead != nil }, set: { if !$0 { removingInstead = nil } }),
            presenting: removingInstead
        ) { info in
            Button("Remove \(info.username)", role: .destructive) {
                Task { await recovery.removeInstead(info) }
            }
            .accessibilityIdentifier("removeInsteadConfirm")
        } message: { info in
            Text("\(info.username) loses access instead of being re-added. Halo then rotates the vault's keys.")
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

/// The Recovery section, for every member: whether admins can recover the vault and with
/// which key; Managers switch it and trust a changed server key.
private struct RecoverySection: View {
    let recovery: VaultRecoveryModel
    let trust: (String) -> Void

    var body: some View {
        Section {
            if let error = recovery.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("recoveryError")
            }
            if recovery.showsToggle {
                Toggle(isOn: Binding(get: { recovery.isOn },
                                     set: { on in Task { await recovery.toggle(to: on) } })) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Admin recovery")
                        Text(recovery.statusText).font(.caption).foregroundStyle(.secondary)
                            .accessibilityIdentifier("vaultRecoveryState")
                    }
                }
                .disabled(!recovery.loaded || recovery.working)
                .accessibilityIdentifier("vaultRecoveryToggle")
            } else {
                Text(recovery.loaded ? recovery.statusText : "Checking…")
                    .accessibilityIdentifier("vaultRecoveryState")
            }
            if let fingerprint = recovery.fingerprint {
                LabeledContent("Recovery key") {
                    Text(fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                }
                .accessibilityIdentifier("vaultRecoveryFingerprint")
            }
            if let changed = recovery.changedKey {
                VStack(alignment: .leading, spacing: 6) {
                    Label("The server's recovery key changed", systemImage: "key.slash")
                        .foregroundStyle(.orange)
                    Text("Compare this fingerprint with a Recovery admin before you trust it:")
                        .font(.caption).foregroundStyle(.secondary)
                    Text(changed).font(.caption.monospaced()).textSelection(.enabled)
                        .accessibilityIdentifier("changedRecoveryKey")
                    Button("Trust New Key") { trust(changed) }
                        .buttonStyle(.borderless)
                        .disabled(recovery.working)
                        .accessibilityIdentifier("trustRecoveryKey")
                }
            }
        } header: {
            Text("Recovery").accessibilityIdentifier("members.recovery")
        }
    }
}

/// "bob (keys reset)" in Waiting for you, with the new keys' fingerprint kept on screen until
/// the re-add returns.
private struct WaitingForReaddRow: View {
    let info: PendingRecoverInfo
    let working: Bool
    let readd: () -> Void
    let notNow: () -> Void
    let removeInstead: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(VaultRecoveryModel.rowTitle(info))
            Text("New key: \(info.fingerprint)").font(.caption.monospaced()).foregroundStyle(.secondary)
                .textSelection(.enabled)
            Text(VaultRecoveryModel.approvedLine(info)).font(.caption).foregroundStyle(.secondary)
            HStack {
                Button("Re-add", action: readd)
                    .accessibilityIdentifier("readd-\(info.username)")
                Button("Not now", action: notNow)
                    .accessibilityIdentifier("readdLater-\(info.username)")
                Spacer()
                Button("Remove Instead…", role: .destructive, action: removeInstead)
                    .accessibilityIdentifier("removeInstead-\(info.username)")
            }
            .buttonStyle(.borderless)
            .disabled(working)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("waiting-\(info.username)")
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
                if let via = MemberPresentation.viaLine(member) {
                    Text(via)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("members.viaGroups.\(member.username)")
                }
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
                CredentialChecklist(draft: $draft, credentials: credentials)
            }
        } else {
            Text("A Manager always has access to all credentials.").font(.caption).foregroundStyle(.secondary)
        }
    }
}

/// The credential checklist for scope Selected (Add Member, Change and Add Group Rule).
private struct CredentialChecklist: View {
    @Binding var draft: MemberDraft
    let credentials: [CredentialChoice]

    var body: some View {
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
}

private struct GroupRuleRow: View {
    let rule: GroupRuleInfo
    let canRemove: Bool
    let remove: () -> Void

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(rule.groupName)
                Text("\(GroupRulePresentation.summary(rule)) · \(GroupRulePresentation.people(rule))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                if rule.removedByAdmin {
                    Text(GroupRulePresentation.removedByAdmin)
                        .font(.caption2)
                        .foregroundStyle(.orange)
                }
            }
            Spacer()
            if canRemove {
                Button("Remove…", systemImage: "trash", role: .destructive, action: remove)
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("groupRuleRemove-\(rule.groupName)")
            }
        }
        .contextMenu {
            if canRemove { Button("Remove…", role: .destructive, action: remove) }
        }
        .swipeActions {
            if canRemove { Button("Remove…", role: .destructive, action: remove) }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("groupRule-\(rule.groupName)")
    }
}

/// A row of choices with one picked, each with its own identifier (a segmented picker's
/// segments can't carry one).
private struct ChoiceRow<Value: Hashable>: View {
    let title: String
    let choices: [(value: Value, title: String, id: String)]
    @Binding var selection: Value

    var body: some View {
        LabeledContent(title) {
            HStack {
                ForEach(choices, id: \.id) { choice in
                    Button {
                        selection = choice.value
                    } label: {
                        Label(choice.title, systemImage: selection == choice.value ? "checkmark.circle.fill" : "circle")
                    }
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier(choice.id)
                    .accessibilityAddTraits(selection == choice.value ? .isSelected : [])
                }
            }
        }
    }
}

/// Add Group Rule…: find a directory group, pick a role and which credentials its people get.
struct AddGroupRuleSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: MembersModel
    let groups: DirectoryGroupsModel
    @State private var query = ""
    @State private var search: SearchModel<DirectoryGroupInfo>?
    @State private var picked: DirectoryGroupInfo?
    @State private var draft = MemberDraft()
    @State private var credentials: [CredentialChoice] = []

    var body: some View {
        NavigationStack {
            Form {
                if let error = groups.error {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("addGroupRuleError")
                }
                if groups.working { ProgressView().accessibilityIdentifier("groups.working") }
                Section("Find a group") {
                    TextField("Search by group name", text: $query)
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                        .accessibilityIdentifier("groups.search")
                        .onChange(of: query) { search?.queryChanged(query) }
                    if let search {
                        if search.searching { ProgressView() }
                        if let error = search.error { Text(error).foregroundStyle(.red).accessibilityIdentifier("groupSearchError") }
                        ForEach(search.results, id: \.dn) { group in
                            Button { picked = group } label: {
                                HStack {
                                    Text(group.name)
                                    Spacer()
                                    if picked?.dn == group.dn { Image(systemName: "checkmark") }
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .accessibilityIdentifier("groups.result.\(group.name)")
                        }
                    }
                }
                if let picked {
                    Section(picked.name) {
                        ChoiceRow(title: "Role",
                                  choices: [(MemberRole.viewer, "Viewer", "groups.role.viewer"),
                                            (.editor, "Editor", "groups.role.editor")],
                                  selection: $draft.role)
                        ChoiceRow(title: "Credentials",
                                  choices: [(MemberDraft.ScopeKind.all, "All", "groups.scope.all"),
                                            (.none, "None", "groups.scope.none"),
                                            (.selected, "Selected", "groups.scope.selected")],
                                  selection: $draft.scopeKind)
                        if draft.scopeKind == .selected {
                            CredentialChecklist(draft: $draft, credentials: credentials)
                        }
                        Text("Everyone in the group gets this. A rule never makes a Manager; add Managers by hand.")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
                Text(GroupRulePresentation.trustLine).font(.caption).foregroundStyle(.secondary)
            }
            .formStyle(.grouped)
            .navigationTitle("Add Group Rule")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(groups.working)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        guard let picked else { return }
                        Task {
                            if await groups.add(group: picked, draft: draft) {
                                await model.reload()
                                dismiss()
                            }
                        }
                    }
                    .disabled(picked == nil || !draft.isComplete || groups.working)
                    .accessibilityIdentifier("groups.save")
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 520)
        #endif
        .task {
            groups.clearError()
            search = SearchModel<DirectoryGroupInfo>(describe: { [groups] in groups.describe($0) }) { [groups] in
                try await groups.search($0)
            }
            credentials = await model.credentials()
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
    @State private var warning = false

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
                        if MemberPresentation.handEditWarning(for: member) != nil {
                            warning = true
                        } else {
                            save()
                        }
                    }
                    .disabled(!draft.isComplete || model.working)
                    .accessibilityIdentifier("memberChangeConfirm")
                }
            }
            .confirmationDialog("Change \(member.username) by hand?", isPresented: $warning) {
                Button("Change by Hand") { save() }
                    .accessibilityIdentifier("memberChangeByHandConfirm")
            } message: {
                Text(MemberPresentation.handEditWarning(for: member) ?? "")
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

    private func save() {
        Task { if await model.change(userId: member.userId, draft: draft) { dismiss() } }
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
                            if await model.markVerified(userId: userId, shown: fingerprint) {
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
