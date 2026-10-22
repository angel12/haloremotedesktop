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
            if !library.credentials.isEmpty {
                Divider()
                ForEach(library.credentials, id: \.id) { c in
                    Text(c.username.isEmpty ? c.name : "\(c.name) (\(c.username))").tag("saved:\(c.id)")
                }
            }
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
