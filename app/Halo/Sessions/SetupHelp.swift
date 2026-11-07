import SwiftUI

/// Numbered setup steps in a sheet, with a footnote and Done (Proxmox's
/// and the KVM's help).
struct SetupHelpView: View {
    @Environment(\.dismiss) private var dismiss
    let title: String
    let steps: [String]
    let footnote: String
    let doneIdentifier: String

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                        Label {
                            Text(step)
                        } icon: {
                            Text("\(index + 1).").monospacedDigit()
                        }
                    }
                } footer: {
                    Text(footnote)
                }
            }
            .formStyle(.grouped)
            .navigationTitle(title)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier(doneIdentifier)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 360)
        #endif
    }
}

/// How to sign in to a GL.iNet or PiKVM KVM (spec §7's setup help).
enum PiKvmHelp {
    static let title = "Signing In to a KVM"

    static let steps = [
        "Use the user name and password you sign in to the KVM's web page with (often admin).",
        "If the KVM asks for a two-factor code, type the code right after the password, with nothing in between.",
        "The first time you connect, Halo shows the KVM's certificate. GL.iNet and PiKVM devices make their own, "
            + "so it says self-signed: check that it's your KVM's address and trust it.",
    ]

    static let footnote = "Halo shows the KVM's H.264 video. A PiKVM that only sends JPEG isn't supported."
}

/// "Signing In to a KVM…": opens the KVM's help in a sheet.
struct PiKvmHelpButton: View {
    @State private var showing = false

    var body: some View {
        Button("Signing In to a KVM…", systemImage: "questionmark.circle") { showing = true }
            .accessibilityIdentifier("pikvmHelp")
            .sheet(isPresented: $showing) {
                SetupHelpView(title: PiKvmHelp.title, steps: PiKvmHelp.steps, footnote: PiKvmHelp.footnote,
                              doneIdentifier: "pikvmHelpDone")
            }
    }
}
