import SwiftUI

struct NewFolderSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let parent: String?
    @State private var name = ""

    var body: some View {
        NavigationStack {
            Form {
                TextField("Name", text: $name).accessibilityIdentifier("newFolderName")
                SheetErrorRow()
            }
            .formStyle(.grouped)
            .navigationTitle("New Folder")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") {
                        if library.newFolder(name: name, parent: parent) != nil { dismiss() }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                    .accessibilityIdentifier("createFolder")
                }
            }
        }
    }
}

struct NewComputerSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let parent: String?
    @State private var name = ""
    @State private var address = ""
    @State private var protocols: Set<ProtocolTag> = [.ssh]

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $name).accessibilityIdentifier("newComputerName")
                    TextField("Address", text: $address, prompt: Text("host name or IP"))
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .keyboardType(.URL)
                        #endif
                        .accessibilityIdentifier("newComputerAddress")
                }
                Section("Connections") {
                    ForEach(ProtocolTag.all, id: \.self) { tag in
                        Toggle(isOn: Binding(
                            get: { protocols.contains(tag) },
                            set: { on in if on { protocols.insert(tag) } else { protocols.remove(tag) } }
                        )) {
                            Label(tag.title, systemImage: tag.symbol)
                        }
                        .accessibilityIdentifier("protocol-\(String(describing: tag))")
                    }
                }
                SheetErrorRow()
            }
            .formStyle(.grouped)
            .navigationTitle("New Computer")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") {
                        let ordered = ProtocolTag.all.filter { protocols.contains($0) }
                        if library.newComputer(name: name, address: address, protocols: ordered, parent: parent) != nil {
                            dismiss()
                        }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty
                              || address.trimmingCharacters(in: .whitespaces).isEmpty)
                    .accessibilityIdentifier("createComputer")
                }
            }
        }
    }
}

struct RenameSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let id: String
    @State var name: String

    var body: some View {
        NavigationStack {
            Form {
                TextField("Name", text: $name).accessibilityIdentifier("renameField")
                SheetErrorRow()
            }
            .formStyle(.grouped)
            .navigationTitle("Rename")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        if library.rename(id, to: name) { dismiss() }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                    .accessibilityIdentifier("renameSave")
                }
            }
        }
    }
}

struct MoveSheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let ids: [String]

    var body: some View {
        NavigationStack {
            List {
                SheetErrorRow()
                Button("Top level") { move(to: nil) }.accessibilityIdentifier("moveToRoot")
                ForEach(library.allFolders().filter { !ids.contains($0.row.id) }, id: \.row.id) { entry in
                    Button {
                        move(to: entry.row.id)
                    } label: {
                        Label(entry.row.name, systemImage: "folder").padding(.leading, CGFloat(entry.depth) * 16)
                    }
                    .accessibilityIdentifier("moveTo-\(entry.row.name)")
                }
            }
            .navigationTitle("Move to")
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
        }
    }

    private func move(to parent: String?) {
        if library.move(ids, into: parent) { dismiss() }
    }
}
