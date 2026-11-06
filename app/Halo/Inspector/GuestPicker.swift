import SwiftUI
import Observation

extension GuestSummaryRecord {
    /// The guest a Proxmox connection saves when this one is picked.
    var record: ProxmoxGuestRecord { ProxmoxGuestRecord(node: node, vmid: vmid, kind: kind, name: name) }

    /// "VM 104" or "CT 200".
    var idText: String { record.idText }

    /// The search field matches the name, the ID or the node.
    func matches(_ text: String) -> Bool {
        let text = text.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return true }
        return [name ?? "", String(vmid), node, idText].contains { $0.localizedCaseInsensitiveContains(text) }
    }

    /// The picker lists guests by ID, as Proxmox's tree does.
    static func listed(_ guests: [GuestSummaryRecord], matching text: String) -> [GuestSummaryRecord] {
        guests.filter { $0.matches(text) }.sorted { ($0.vmid, $0.node) < ($1.vmid, $1.node) }
    }
}

extension ProxmoxListError {
    /// What the picker says when it can't list the guests. The certificate
    /// cases are shown as a certificate instead.
    func explanation(host: String) -> String {
        switch self {
        case .Locked:
            "Unlock the vault to choose a guest."
        case .NotFound:
            "That connection no longer exists."
        case .NoGuestToken:
            "Choose a credential with an API token for this connection, its computer or its folder first."
        case .Untrusted, .CertificateChanged:
            "Halo doesn't trust this server's certificate yet."
        case .TokenRejected:
            "The API token was rejected. Check the token ID and secret in its credential."
        case .Forbidden(let message):
            "The token can't list guests (it needs VM.Audit). Proxmox said \u{201C}\(message)\u{201D}"
        case .Network(let kind):
            CloseReason.network(kind: kind).message(host: host)
        case .Other(let message):
            message
        }
    }

    /// The setup help is worth offering for token trouble.
    var offersHelp: Bool {
        switch self {
        case .NoGuestToken, .TokenRejected, .Forbidden: true
        case .Locked, .NotFound, .Untrusted, .CertificateChanged, .Network, .Other: false
        }
    }

    /// The certificate to ask about, for Untrusted and CertificateChanged.
    var certificate: CertificateDetails? {
        let cert: ServerCertificate
        let kind: CertificateKind
        switch self {
        case .Untrusted(let c):
            (cert, kind) = (c, .new)
        case .CertificateChanged(let c, let oldSha256, let oldNotAfterMs):
            (cert, kind) = (c, .changed(oldSha256: oldSha256, oldNotAfterMs: oldNotAfterMs))
        default:
            return nil
        }
        var details = CertificateDetails(host: cert.host, port: cert.port, sha256: cert.sha256, subject: cert.subject,
                                         issuer: cert.issuer, notBeforeMs: cert.notBeforeMs,
                                         notAfterMs: cert.notAfterMs, trustedBySystem: cert.trustedBySystem,
                                         nameMatches: cert.nameMatches, kind: kind)
        details.server = .proxmox
        return details
    }
}

/// The guest picker's state: listing, the guests, or why there are none.
@MainActor
@Observable
final class GuestPickerModel {
    enum Phase: Equatable {
        case loading
        case loaded([GuestSummaryRecord])
        case failed(ProxmoxListError)
    }

    let endpointId: String
    private(set) var phase: Phase = .loading
    var search = ""

    init(endpointId: String) {
        self.endpointId = endpointId
    }

    /// The guests the search shows, by ID.
    var shown: [GuestSummaryRecord] {
        if case .loaded(let guests) = phase { GuestSummaryRecord.listed(guests, matching: search) } else { [] }
    }

    /// Asks the server for its guests. Never prompts: a missing token or an
    /// unknown certificate comes back as `failed`.
    func load(_ library: LibraryStore) async {
        phase = .loading
        do {
            phase = .loaded(try await library.proxmoxGuests(endpoint: endpointId))
        } catch let error as ProxmoxListError {
            phase = .failed(error)
        } catch {
            phase = .failed(.Other(message: presentableMessage(error)))
        }
    }

    /// Pins the certificate the server just showed, then lists again.
    func trust(_ details: CertificateDetails, library: LibraryStore) async {
        _ = library.trustProxmoxCertificate(endpoint: endpointId, sha256: details.sha256)
        await load(library)
    }
}

/// The searchable list of a server's guests; picking one saves it.
struct GuestPickerSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(CoreStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let host: String
    let endpoint: String
    let hostName: String
    @State private var model: GuestPickerModel

    init(host: String, endpoint: String, hostName: String) {
        self.host = host
        self.endpoint = endpoint
        self.hostName = hostName
        _model = State(initialValue: GuestPickerModel(endpointId: endpoint))
    }

    var body: some View {
        NavigationStack {
            content
                .navigationTitle("Choose a Guest")
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                            .accessibilityIdentifier("guestPickerCancel")
                    }
                }
        }
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 420)
        #endif
        .task { await model.load(library) }
    }

    @ViewBuilder private var content: some View {
        switch model.phase {
        case .loading:
            ProgressView("Asking \(hostName) for its guests…")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .loaded:
            List(model.shown, id: \.vmid) { guest in
                Button { choose(guest) } label: { GuestRow(guest: guest) }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("guest-\(guest.vmid)")
            }
            .searchable(text: $model.search, prompt: "Name, ID or node")
            .overlay {
                if model.shown.isEmpty {
                    ContentUnavailableView(model.search.isEmpty ? "No guests" : "No matches",
                                           systemImage: "server.rack")
                }
            }
        case .failed(let error):
            if let details = error.certificate {
                Form {
                    CertificateSections(details: details, wording: details.wording(now: .now))
                    Section {
                        Button(details.isChanged ? "Trust the New Certificate" : "Trust and Continue",
                               role: details.isChanged ? .destructive : nil) {
                            Task { await model.trust(details, library: library) }
                        }
                        .accessibilityIdentifier("guestPickerTrust")
                    }
                }
                .formStyle(.grouped)
            } else {
                Form {
                    Section {
                        Label(error.explanation(host: hostName), systemImage: "exclamationmark.triangle")
                            .accessibilityIdentifier("guestPickerError")
                        if case .Locked = error {
                            Button("Unlock Vault") { dismiss(); store.lock() }
                                .accessibilityIdentifier("guestPickerUnlock")
                        } else if case .NotFound = error {
                            Button("Close") { dismiss() }
                        } else {
                            Button("Try Again") { Task { await model.load(library) } }
                                .accessibilityIdentifier("guestPickerRetry")
                        }
                        if error.offersHelp { ProxmoxHelpButton() }
                    }
                }
                .formStyle(.grouped)
            }
        }
    }

    private func choose(_ guest: GuestSummaryRecord) {
        if library.setProxmoxGuest(host: host, endpoint: endpoint, guest: guest.record) { dismiss() }
    }
}

/// One guest: a running dot, its name, and "VM 104 · pve1".
struct GuestRow: View {
    let guest: GuestSummaryRecord

    var body: some View {
        HStack(spacing: 10) {
            Circle()
                .fill(guest.state == .running ? Color.green : Color.secondary.opacity(0.4))
                .frame(width: 8, height: 8)
                .accessibilityLabel(guest.state == .running ? "Running" : "Not running")
            VStack(alignment: .leading, spacing: 2) {
                Text(guest.name ?? guest.idText)
                Text("\(guest.idText) · \(guest.node)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
        }
        .contentShape(Rectangle())
    }
}
