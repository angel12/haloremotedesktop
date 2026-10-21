import SwiftUI
#if canImport(UIKit)
import UIKit
import UniformTypeIdentifiers
#else
import AppKit
#endif

struct RecoveryKeyView: View {
    @Environment(CoreStore.self) private var store
    let code: String
    @State private var typedLastGroup = ""

    private var lastGroup: String { String(code.split(separator: "-").last ?? "") }
    private var confirmed: Bool {
        typedLastGroup.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() == lastGroup
    }

    var body: some View {
        VStack(spacing: 20) {
            Text("Save your Recovery Key")
                .font(.title.bold())
            Text("If you forget your passphrase, this code is the only way back into your vault. Halo can't show it again.")
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            Text(code)
                .font(.system(.title3, design: .monospaced).bold())
                .textSelection(.enabled)
                .padding()
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 12))
                .accessibilityIdentifier("recoveryCode")
            HStack {
                Button("Copy", systemImage: "doc.on.doc", action: copy)
                ShareLink(item: code) { Label("Share or save…", systemImage: "square.and.arrow.up") }
            }
            TextField("Type the last group to confirm", text: $typedLastGroup)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .frame(maxWidth: 280)
                .accessibilityIdentifier("lastGroup")
            if let message = store.message {
                Text(message).font(.footnote).foregroundStyle(.secondary)
            }
            Button("I've saved it — continue") { store.confirmRecoveryKeySaved() }
                .buttonStyle(.borderedProminent)
                .disabled(!confirmed)
                .accessibilityIdentifier("continue")
        }
        .padding(32)
        .frame(maxWidth: 560)
    }

    private func copy() {
        #if canImport(UIKit)
        // Not synced to other devices via Universal Clipboard, and gone after two minutes.
        UIPasteboard.general.setItems(
            [[UTType.plainText.identifier: code]],
            options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(120)]
        )
        #else
        // The concealed marker asks clipboard managers not to record the code.
        let concealed = NSPasteboard.PasteboardType("org.nspasteboard.ConcealedType")
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.declareTypes([.string, concealed], owner: nil)
        pasteboard.setString(code, forType: .string)
        pasteboard.setString("", forType: concealed)
        #endif
    }
}
