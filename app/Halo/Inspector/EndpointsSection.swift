import SwiftUI

struct EndpointsSection: View {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow

    var body: some View {
        Section("Connections") {
            ForEach(row.endpoints, id: \.id) { endpoint in
                HStack {
                    EndpointLabel(endpoint: endpoint)
                    Spacer()
                    Menu {
                        if !endpoint.isDefault {
                            Button("Make Default") { library.makeDefault(host: row.id, endpoint: endpoint.id) }
                        }
                        Button("Remove", role: .destructive) { library.removeEndpoint(host: row.id, endpoint: endpoint.id) }
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .accessibilityLabel("Connection actions")
                }
            }
            Menu("Add Connection", systemImage: "plus") {
                ForEach(ProtocolTag.all, id: \.self) { tag in
                    Button(tag.title, systemImage: tag.symbol) { library.addEndpoint(host: row.id, protocol: tag) }
                }
            }
            .accessibilityIdentifier("addConnection")
        }
    }
}
