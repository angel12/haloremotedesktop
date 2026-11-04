import SwiftUI

/// A Proxmox connection's guest: which one it opens, Choose… for the
/// server's list, and typed fields under Advanced (spec §8). The inspector
/// presents the picker: a sheet from inside a Form's section doesn't open on iPhone.
struct ProxmoxGuestSection: View {
    @Environment(LibraryStore.self) private var library
    let host: String
    let endpoint: String
    @Binding var choosing: Bool
    @State private var node = ""
    @State private var vmid = ""
    @State private var kind = GuestKindRecord.qemu

    private var guest: ProxmoxGuestRecord? { library.proxmoxGuest(host: host, endpoint: endpoint) }

    /// The typed guest, when the fields name one.
    private var typed: ProxmoxGuestRecord? {
        ProxmoxGuestRecord.typed(node: node, vmid: vmid, kind: kind, keeping: guest)
    }

    var body: some View {
        Section {
            LabeledContent("Guest") {
                Text(guest?.summary ?? "None chosen")
                    .accessibilityIdentifier("guestSummary")
            }
            Button("Choose…") { choosing = true }
                .accessibilityIdentifier("chooseGuest")
            DisclosureGroup("Advanced") {
                TextField("Node", text: $node, prompt: Text(verbatim: "pve1"))
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    .accessibilityIdentifier("guestNode")
                TextField("VM ID", text: $vmid, prompt: Text(verbatim: "100"))
                    #if os(iOS)
                    .keyboardType(.numberPad)
                    #endif
                    .accessibilityIdentifier("guestVmid")
                Picker("Type", selection: $kind) {
                    Text("Virtual machine").tag(GuestKindRecord.qemu)
                    Text("Container").tag(GuestKindRecord.lxc)
                }
                .accessibilityIdentifier("guestKind")
                HStack {
                    Button("Save Guest") {
                        if let typed { library.setProxmoxGuest(host: host, endpoint: endpoint, guest: typed) }
                    }
                    .disabled(typed == nil || typed == guest)
                    .accessibilityIdentifier("saveGuest")
                    Spacer()
                    if guest != nil {
                        Button("Clear", role: .destructive) {
                            library.setProxmoxGuest(host: host, endpoint: endpoint, guest: nil)
                        }
                        .accessibilityIdentifier("clearGuest")
                    }
                }
            }
        } header: {
            Text("Guest")
        } footer: {
            Text("The VM or container this connection opens. Its name comes from the server's list.")
        }
        .onAppear(perform: fill)
        .onChange(of: guest) { _, _ in fill() }
    }

    /// The typed fields show the saved guest.
    private func fill() {
        node = guest?.node ?? ""
        vmid = guest.map { String($0.vmid) } ?? ""
        kind = guest?.kind ?? .qemu
    }
}

extension ProxmoxGuestRecord {
    /// A guest from Advanced's fields, or nil while they don't name one. The
    /// saved guest's name is kept when its node, ID and type are unchanged.
    static func typed(node: String, vmid: String, kind: GuestKindRecord,
                      keeping saved: ProxmoxGuestRecord?) -> ProxmoxGuestRecord? {
        let node = node.trimmingCharacters(in: .whitespaces)
        guard !node.isEmpty, let id = UInt32(vmid.trimmingCharacters(in: .whitespaces)), id > 0 else { return nil }
        var guest = ProxmoxGuestRecord(node: node, vmid: id, kind: kind, name: nil)
        if let saved, saved.node == node, saved.vmid == id, saved.kind == kind { guest.name = saved.name }
        return guest
    }
}
