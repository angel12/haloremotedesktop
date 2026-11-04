import SwiftUI

/// How to make an API token Halo can use (spec §8's setup help).
enum ProxmoxHelp {
    static let title = "Proxmox API Tokens"

    static let steps = [
        "In Proxmox VE's web interface, open Datacenter → Permissions → API Tokens and click Add.",
        "Choose a user and a token ID (for example \u{201C}halo\u{201D}). Copy the secret Proxmox shows: "
            + "it's shown only once.",
        "Give the token VM.Console, VM.Audit and VM.PowerMgmt on /vms (or on each guest): in "
            + "Datacenter → Permissions, Add → API Token Permission. With Privilege Separation off, the token "
            + "has its user's permissions instead.",
        "In Halo, make a credential whose user name is the full token ID (user@realm!name, such as "
            + "root@pam!halo) and whose password is the secret, and choose it for the connection or its folder.",
    ]

    static let footnote = "Without VM.PowerMgmt the console works, but the power menu's actions are refused."
}

struct ProxmoxHelpView: View {
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(Array(ProxmoxHelp.steps.enumerated()), id: \.offset) { index, step in
                        Label {
                            Text(step)
                        } icon: {
                            Text("\(index + 1).").monospacedDigit()
                        }
                    }
                } footer: {
                    Text(ProxmoxHelp.footnote)
                }
            }
            .formStyle(.grouped)
            .navigationTitle(ProxmoxHelp.title)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("proxmoxHelpDone")
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 360)
        #endif
    }
}

/// "How to Make a Token…": opens the setup help in a sheet.
struct ProxmoxHelpButton: View {
    @State private var showing = false

    var body: some View {
        Button("How to Make a Token…", systemImage: "questionmark.circle") { showing = true }
            .accessibilityIdentifier("proxmoxHelp")
            .sheet(isPresented: $showing) { ProxmoxHelpView() }
    }
}
