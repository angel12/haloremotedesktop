import SwiftUI

struct CredentialPicker: View {
    @Environment(LibraryStore.self) private var library
    let target: Target
    let field: FieldModel

    private var current: String {
        guard field.overridden, case .credential(let choice, _) = field.value else { return "inherit" }
        switch choice {
        case .inherit: return "inherit"
        case .prompt: return "prompt"
        case .noCredential: return "none"
        case .saved(let id): return "saved:\(id)"
        }
    }

    private var inheritedLabel: String {
        guard case .credential(let choice, let name) = field.value else { return "Inherit" }
        let what: String
        switch choice {
        case .saved: what = name ?? "saved credential"
        case .prompt: what = "ask when connecting"
        case .noCredential: what = "no credential"
        case .inherit: what = "inherit"
        }
        return "Inherit (\(what))"
    }

    var body: some View {
        Picker(field.label, selection: Binding(get: { current }, set: { choose($0) })) {
            Text(field.overridden ? "Inherit" : inheritedLabel).tag("inherit")
            Text("Ask when connecting").tag("prompt")
            Text("No credential").tag("none")
            let offered = library.credentials.filter {
                Self.fits($0.kind, protocol: endpointProtocol) || current == "saved:\($0.id)"
            }
            if !offered.isEmpty {
                Divider()
                ForEach(offered, id: \.id) { c in
                    Text(c.username.isEmpty ? c.name : "\(c.name) (\(c.username))").tag("saved:\(c.id)")
                }
            }
        }
    }

    /// The protocol this picker sets the credential for; nil for a computer's
    /// own credential, which any of its connections may use.
    private var endpointProtocol: ProtocolTag? {
        switch target {
        case .endpoint(let host, let endpoint):
            library.row(host)?.endpoints.first { $0.id == endpoint }?.protocol
        case .folderProtocol(_, let tag): tag
        case .node: nil
        }
    }

    /// API tokens only sign in to Proxmox, which takes nothing else. The
    /// credential already chosen is always listed, so it still shows.
    static func fits(_ kind: CredKindTag, protocol tag: ProtocolTag?) -> Bool {
        switch tag {
        case nil: true
        case .proxmox?: kind == .apiToken
        case _?: kind != .apiToken
        }
    }

    private func choose(_ tag: String) {
        let choice: CredChoice
        switch tag {
        case "prompt": choice = .prompt
        case "none": choice = .noCredential
        case "inherit": choice = .inherit
        default: choice = .saved(id: String(tag.dropFirst("saved:".count)))
        }
        library.setCredential(target, choice: choice)
    }
}
