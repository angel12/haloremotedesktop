import SwiftUI
#if canImport(UIKit)
import UIKit
import UniformTypeIdentifiers
#else
import AppKit
#endif

/// The setup flow's Recovery Key screen.
struct RecoveryKeyView: View {
    @Environment(AppStore.self) private var store
    let code: String

    var body: some View {
        RecoveryKeyConfirmation(code: code, notice: store.message) { store.confirmRecoveryKeySaved() }
    }
}

/// Shows a new Recovery Key and continues only after the user re-types its last group.
/// Shared by vault setup and Settings' Regenerate Recovery Key.
struct RecoveryKeyConfirmation: View {
    let code: String
    var intro = "If you forget your passphrase, this code is the only way back into your vault. Halo can't show it again."
    /// Accessibility id of the code text.
    var codeIdentifier = "recoveryCode"
    var notice: String?
    let onConfirm: () -> Void
    @State private var typedLastGroup = ""

    private var lastGroup: String { String(code.split(separator: "-").last ?? "") }
    private var confirmed: Bool {
        typedLastGroup.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() == lastGroup
    }

    var body: some View {
        VStack(spacing: 20) {
            Text("Save your Recovery Key")
                .font(.title.bold())
            Text(intro)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            // No text selection: Copy below keeps the code off other devices' clipboards.
            Text(code)
                .font(.system(.title3, design: .monospaced).bold())
                .padding()
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 12))
                .accessibilityIdentifier(codeIdentifier)
            HStack {
                Button("Copy", systemImage: "doc.on.doc", action: copy)
                ShareLink(item: code) { Label("Share or save…", systemImage: "square.and.arrow.up") }
            }
            TextField("Type the last group to confirm", text: $typedLastGroup)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .frame(maxWidth: 280)
                .accessibilityIdentifier("lastGroup")
            if let notice {
                Text(notice).font(.footnote).foregroundStyle(.secondary)
            }
            Button("I've saved it — continue", action: onConfirm)
                .buttonStyle(.borderedProminent)
                .disabled(!confirmed)
                .accessibilityIdentifier("continue")
        }
        .padding(32)
        .frame(maxWidth: 560)
    }

    private func copy() { SecretPasteboard.copy(code) }
}

/// Copies a secret (a Recovery Key, a break-glass code) so it doesn't spread: local to this
/// device and short-lived on iOS, marked concealed for clipboard managers on macOS.
enum SecretPasteboard {
    @MainActor
    static func copy(_ code: String) {
        #if canImport(UIKit)
        // Not synced to other devices via Universal Clipboard, and gone after two minutes.
        UIPasteboard.general.setItems(
            [[UTType.plainText.identifier: code]],
            options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(120)]
        )
        #else
        copy(code, to: .general)
        #endif
    }

    #if os(macOS)
    @MainActor
    static func copy(_ code: String, to pasteboard: NSPasteboard) {
        // The concealed marker asks clipboard managers not to record the code.
        let concealed = NSPasteboard.PasteboardType("org.nspasteboard.ConcealedType")
        pasteboard.clearContents()
        pasteboard.declareTypes([.string, concealed], owner: nil)
        pasteboard.setString(code, forType: .string)
        pasteboard.setString("", forType: concealed)
    }
    #endif
}
