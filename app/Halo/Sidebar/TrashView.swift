import SwiftUI

struct TrashView: View {
    @Environment(LibraryStore.self) private var library
    @State private var confirmEmpty = false

    var body: some View {
        let rows = library.trash()
        List {
            if rows.isEmpty {
                ContentUnavailableView("Trash is empty", systemImage: "trash")
            }
            ForEach(rows, id: \.id) { row in
                HStack {
                    NodeLabel(row: row)
                    Button("Restore") { library.restore([row.id]) }
                        .buttonStyle(.borderless)
                        .disabled(!library.canEdit)
                        .accessibilityIdentifier("restore-\(row.name)")
                }
            }
        }
        .navigationTitle("Trash")
        .toolbar {
            Button("Empty Trash", role: .destructive) { confirmEmpty = true }
                .disabled(rows.isEmpty || !library.canEdit)
                .accessibilityIdentifier("emptyTrash")
        }
        .confirmationDialog("Permanently delete everything in the Trash?", isPresented: $confirmEmpty) {
            Button("Empty Trash", role: .destructive) { library.emptyTrash() }
        }
    }
}
