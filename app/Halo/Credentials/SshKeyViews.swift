import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// An SSH key credential's public key: the `authorized_keys` line, its fingerprint,
/// Copy and Share.
struct PublicKeySection: View {
    @Environment(LibraryStore.self) private var library
    let credentialId: String
    @State private var copied = false
    @State private var result: Result<SshPublicKeyInfo, Error>?
    @State private var loadedRequest: Request?
    private struct Request: Equatable {
        let id: String
        let revision: Int
    }
    private var request: Request { Request(id: credentialId, revision: library.revision) }

    var body: some View {
        Section("Public key") {
            switch loadedRequest == request ? result : nil {
            case .some(.success(let info)):
                Text(info.line)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
                    .lineLimit(4)
                    .accessibilityIdentifier("publicKeyLine")
                LabeledContent("Type", value: info.keyType)
                LabeledContent("Fingerprint") {
                    Text(info.fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                }
                HStack {
                    Button(copied ? "Copied" : "Copy", systemImage: "doc.on.doc") {
                        copy(info.line)
                        copied = true
                    }
                    .accessibilityIdentifier("copyPublicKey")
                    Spacer()
                    ShareLink(item: info.line) { Label("Share", systemImage: "square.and.arrow.up") }
                }
            case .some(.failure(let error)):
                Text(presentableMessage(error)).foregroundStyle(.secondary)
            case nil:
                ProgressView("Loading public key…")
            }
        }
        .task(id: request) {
            let started = request
            result = nil
            copied = false
            do {
                let info = try await library.sshPublicKey(started.id)
                guard !Task.isCancelled, request == started else { return }
                result = .success(info)
                loadedRequest = started
            } catch is CancellationError {
                // Disappearing views and superseded requests publish nothing.
            } catch {
                guard !Task.isCancelled, request == started else { return }
                result = .failure(error)
                loadedRequest = started
            }
        }
    }

    private func copy(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }
}

/// Creates a new Ed25519 key credential, then shows its public key to copy.
struct GenerateKeySheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var username = ""
    @State private var created: String?

    var body: some View {
        NavigationStack {
            Form {
                if let created {
                    Section {
                        Text("Add this public key to `~/.ssh/authorized_keys` on the computers you'll sign in to.")
                    }
                    PublicKeySection(credentialId: created)
                } else {
                    Section {
                        TextField("Name", text: $name).accessibilityIdentifier("keyName")
                        TextField("User name", text: $username)
                            .autocorrectionDisabled()
                            #if os(iOS)
                            .textInputAutocapitalization(.never)
                            #endif
                            .accessibilityIdentifier("keyUser")
                    } footer: {
                        Text("Halo creates an Ed25519 key and keeps it in your encrypted vault.")
                    }
                    SheetErrorRow()
                }
            }
            .formStyle(.grouped)
            .navigationTitle(created == nil ? "New SSH Key" : "SSH Key Created")
            .toolbar {
                if created == nil {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Generate") { created = library.generateSshKey(name: name, username: username) }
                            .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                            .accessibilityIdentifier("generateKey")
                    }
                } else {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }.accessibilityIdentifier("generateDone")
                    }
                }
            }
        }
        .sheetScopedMessage()
    }
}
