import Foundation

/// A VNC or Screen Sharing connection's display settings, from its effective
/// values in the inspector model (keys `vnc.*` or `screen_sharing.*`).
struct GraphicalSettings: Equatable {
    var scaling: DisplayMode = .smartSizing
    /// Ask the server to match the view's size (ExtendedDesktopSize).
    var resizeToWindow = true
    /// VNC only: Rust drops input and clipboard, and the toolbar shows a lock.
    var viewOnly = false
    var clipboard = true

    static let standard = GraphicalSettings()

    init() {}

    init(model: InspectorModel?) {
        guard let model else { return }
        for field in model.sections.flatMap(\.fields) {
            let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
            guard field.key.hasPrefix("vnc.") || field.key.hasPrefix("screen_sharing.") else { continue }
            switch (key, field.value) {
            case ("scaling", .choice(let id)):
                scaling = DisplayMode(rawValue: id) ?? .smartSizing
            case ("resize_to_window", .bool(let on)):
                resizeToWindow = on
            case ("view_only", .bool(let on)):
                viewOnly = on
            case ("clipboard", .bool(let on)):
                clipboard = on
            default:
                break
            }
        }
    }

    /// The inspector key for the scaling setting of a connection's protocol.
    static func scalingKey(for tag: ProtocolTag) -> String? {
        switch tag {
        case .vnc: "vnc.scaling"
        case .screenSharing: "screen_sharing.scaling"
        case .ssh, .rdp: nil
        }
    }
}
