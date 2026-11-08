import SwiftUI

/// Settings → Sync: the switch, status, last sync, flagged items, Sync Now.
struct SyncSettingsSection: View {
    let sync: SyncController
    @State private var confirmingOn = false
    @State private var choosingVault = false

    var body: some View {
        let summary = SyncSummary(
            status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
        Section {
            if sync.available {
                Toggle("Sync with iCloud", isOn: Binding(
                    get: { sync.isOn },
                    set: { on in
                        if on { confirmingOn = true } else { Task { await sync.turnOff() } }
                    }
                ))
                .disabled(sync.working)
                .accessibilityIdentifier("syncToggle")
                .confirmationDialog("Turn on iCloud sync?", isPresented: $confirmingOn, titleVisibility: .visible) {
                    Button("Turn On") { Task { await sync.turnOn() } }
                        .accessibilityIdentifier("confirmSyncOn")
                } message: {
                    Text("Halo saves a snapshot of this vault, then uploads it, still encrypted, to your iCloud account. Your other devices can then join it.")
                }
            }
            LabeledContent("Status") {
                Label(summary.title, systemImage: summary.symbol)
                    .foregroundStyle(summary.tone.color)
                    .accessibilityIdentifier("syncStatus")
            }
            if case .paused(let reason) = sync.status?.phase {
                SyncPausedAction(sync: sync, reason: reason) { choosingVault = true }
                    .disabled(sync.working)
                    .sheet(isPresented: $choosingVault) { TwoVaultsSheet(sync: sync) }
            }
            // In every phase; while Active the status line already is the error.
            if let lastError = sync.lastError, lastError != summary.title {
                Text(lastError)
                    .font(.footnote)
                    .foregroundStyle(.red)
            }
            if sync.status?.account != nil {
                // The account's record name is opaque: never shown.
                LabeledContent("Account", value: "iCloud account linked")
            }
            if sync.isOn {
                if let lastSynced = sync.lastSynced {
                    LabeledContent("Last synced") {
                        Text(lastSynced, style: .relative)
                    }
                }
                if let pending = sync.status?.pending, pending > 0 {
                    LabeledContent("Waiting to upload", value: "\(pending)")
                }
                ForEach(sync.status?.flagged ?? [], id: \.self) { id in
                    HStack {
                        Label("An item kept conflicting and was held back", systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                        Spacer()
                        Button("Retry") { sync.retry(id: id) }
                    }
                }
                if let notice = sync.status?.notice {
                    HStack {
                        Text(notice).foregroundStyle(.secondary)
                        Spacer()
                        Button("Dismiss") { sync.dismissNotice() }
                    }
                }
                Button {
                    Task { await sync.syncNow() }
                } label: {
                    if sync.working { ProgressView() } else { Text("Sync Now") }
                }
                .disabled(sync.working)
                .accessibilityIdentifier("syncNow")
            }
        } header: {
            Text("iCloud Sync")
        } footer: {
            if sync.available {
                Text("Your vault syncs end-to-end encrypted through your private iCloud database. Apple can't read it.")
            }
        }
    }
}

extension SyncSummary.Tone {
    var color: Color {
        switch self {
        case .normal: .secondary
        case .working: .secondary
        case .attention: .orange
        case .problem: .red
        }
    }
}

/// Settings → iCloud when this device has no iCloud vault: only the status.
struct NoICloudVaultSection: View {
    @Environment(AppStore.self) private var store

    var body: some View {
        let summary = SyncSummary(status: nil, available: store.cloudAvailable, working: false, lastError: nil)
        Section("iCloud") {
            LabeledContent("Status") {
                Label(store.cloudAvailable ? "No iCloud vault on this device" : summary.title,
                      systemImage: summary.symbol)
            }
        }
    }
}
