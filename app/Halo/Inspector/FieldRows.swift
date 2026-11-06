import SwiftUI

struct FieldRow: View {
    @Environment(LibraryStore.self) private var library
    let target: Target
    let field: FieldModel

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            control
            if field.inheritable { originLine }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("field-\(field.key)")
    }

    @ViewBuilder private var control: some View {
        switch field.kind {
        case .text(let multiline, let placeholder):
            TextCommitField(label: field.label, placeholder: placeholder, multiline: multiline,
                            value: field.value.text, id: "input-\(field.key)") { set(.text(value: $0)) }
        case .integer(let min, let max):
            IntegerCommitField(label: field.label, value: field.value.integer, range: min...max,
                               id: "input-\(field.key)") { set(.integer(value: $0)) }
        case .toggle:
            Toggle(field.label, isOn: Binding(get: { field.value.bool }, set: { set(.bool(value: $0)) }))
        case .choice(let options):
            Picker(field.label, selection: Binding(get: { field.value.choiceId }, set: { set(.choice(id: $0)) })) {
                ForEach(options, id: \.id) { Text($0.label).tag($0.id) }
            }
        case .resolution(let sameAsResolution):
            ResolutionField(label: field.label, value: field.value, sameAsResolution: sameAsResolution) { set($0) }
        case .tags:
            TextCommitField(label: field.label, placeholder: "comma separated", multiline: false,
                            value: field.value.tags.joined(separator: ", "), id: "input-\(field.key)") { text in
                set(.tags(values: text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }))
            }
        case .credential:
            CredentialPicker(target: target, field: field)
        }
    }

    private var originLine: some View {
        HStack(spacing: 6) {
            Text(field.overridden ? "Set here" : originText)
                .font(.caption)
                .foregroundStyle(.secondary)
                .accessibilityIdentifier("origin-\(field.key)")
            if field.overridden {
                Button("Reset to inherited") { library.resetToInherited(target: target, field: field) }
                    .font(.caption)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("reset-\(field.key)")
            }
        }
    }

    private var originText: String {
        if case .folder(let id, _) = field.origin, id == inspectedFolderId { return "↳ From this folder" }
        return "↳ \(field.origin.text)"
    }

    private var inspectedFolderId: String? {
        switch target {
        case .node(let id), .folderProtocol(let id, _): id
        case .endpoint: nil
        }
    }

    private func set(_ value: FieldValue) {
        library.setField(target, key: field.key, input: .set(value: value))
    }
}

/// Shared draft/focus/commit behaviour: the draft commits on Return or when focus leaves,
/// and follows the model value while the field is not being edited.
struct DraftCommit<Value: Equatable>: ViewModifier {
    let value: Value
    @Binding var draft: Value
    let save: () -> Void
    @FocusState private var focused: Bool

    func body(content: Content) -> some View {
        content
            .focused($focused)
            .onAppear { draft = value }
            .onChange(of: value) { _, new in if !focused { draft = new } }
            .onChange(of: focused) { _, isFocused in if !isFocused { save() } }
            .onSubmit { focused = false }
    }
}

/// Commits on Return or when focus leaves; reverts to the model value if it changes underneath.
struct TextCommitField: View {
    let label: String
    let placeholder: String
    let multiline: Bool
    let value: String
    let id: String
    let commit: (String) -> Void
    @State private var draft = ""

    var body: some View {
        TextField(label, text: $draft, prompt: Text(placeholder), axis: multiline ? .vertical : .horizontal)
            .lineLimit(multiline ? 3...8 : 1...1)
            .modifier(DraftCommit(value: value, draft: $draft, save: save))
            .accessibilityIdentifier(id)
    }

    private func save() {
        if draft != value { commit(draft) }
    }
}

struct IntegerCommitField: View {
    let label: String
    let value: Int64
    let range: ClosedRange<Int64>
    let id: String
    let commit: (Int64) -> Void
    @State private var draft: Int64 = 0

    var body: some View {
        TextField(label, value: $draft, format: .number.grouping(.never))
            #if os(iOS)
            .keyboardType(.numberPad)
            #endif
            .modifier(DraftCommit(value: value, draft: $draft, save: save))
            .accessibilityIdentifier(id)
    }

    private func save() {
        guard draft != value else { return }
        if range.contains(draft) { commit(draft) } else { draft = value }
    }
}

struct ResolutionField: View {
    let label: String
    let value: FieldValue
    /// Offers "Same as Resolution" (`rdp.phone_resolution`).
    var sameAsResolution = false
    let commit: (FieldValue) -> Void
    private static let presets: [(String, UInt32, UInt32)] = [
        ("1280 × 720", 1280, 720), ("1920 × 1080", 1920, 1080),
        ("2560 × 1440", 2560, 1440), ("3840 × 2160", 3840, 2160),
    ]

    private var parts: (mode: String, width: UInt32, height: UInt32) {
        if case .resolution(let mode, let width, let height) = value { return (mode, width, height) }
        return ("fit_window", 0, 0)
    }

    var body: some View {
        let current = parts
        Picker(label, selection: Binding(get: { current.mode }, set: { mode in
            let (w, h) = current.width > 0 ? (current.width, current.height) : (1920, 1080)
            commit(.resolution(mode: mode, width: w, height: h))
        })) {
            if sameAsResolution { Text("Same as Resolution").tag("same_as_resolution") }
            Text("Fit window").tag("fit_window")
            Text("Match display").tag("match_display")
            Text("Fixed size").tag("fixed")
        }
        if current.mode == "fixed" {
            Menu("\(current.width) × \(current.height)") {
                ForEach(Self.presets, id: \.0) { preset in
                    Button(preset.0) { commit(.resolution(mode: "fixed", width: preset.1, height: preset.2)) }
                }
            }
        }
    }
}
