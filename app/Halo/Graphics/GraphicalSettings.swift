import Foundation

/// A graphical connection's display settings, from its effective values in
/// the inspector model (keys `vnc.*`, `screen_sharing.*`, `rdp.*` or `proxmox.*`).
struct GraphicalSettings: Equatable {
    var scaling: DisplayMode = .smartSizing
    /// VNC: ask the server to match the view's size (ExtendedDesktopSize).
    var resizeToWindow = true
    /// VNC only: Rust drops input and clipboard, and the toolbar shows a lock.
    var viewOnly = false
    var clipboard = true
    /// RDP: the desktop's resolution and display scaling; `nil` for VNC and Screen Sharing.
    var rdp: RdpDisplay?
    /// RDP: this is an iPhone, so `rdp.phone_resolution` (unless "same as
    /// Resolution") replaces `rdp.resolution`, and Rust is told so.
    var phone = false
    /// RDP: the keyboard layout setting ("auto": the hardware keyboard's).
    var keyboardLayout = "auto"
    /// RDP: sound plays on this device (`rdp.audio` "local", the built-in
    /// default). With "remote" or "off" Windows sends none here.
    var playsSound = false
    /// Proxmox: the console opens at the view's size (a container's console
    /// takes it; a VM keeps its own).
    var sizesConsole = false

    static let standard = GraphicalSettings()

    init() {}

    /// RDP gets its display defaults even without a model (the inspector
    /// failed, or the connection is in the Trash).
    init(model: InspectorModel?, protocol tag: ProtocolTag, phone: Bool = false) {
        self.phone = phone
        if tag == .rdp {
            rdp = RdpDisplay()
            playsSound = true
        }
        sizesConsole = tag == .proxmox
        guard let model else { return }
        var phoneResolution: RdpResolution?
        for field in model.sections.flatMap(\.fields) {
            let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
            guard ["rdp.", "vnc.", "screen_sharing.", "proxmox.", "pikvm."].contains(where: field.key.hasPrefix) else { continue }
            switch (key, field.value) {
            case ("scaling", .choice(let id)):
                scaling = DisplayMode(rawValue: id) ?? .smartSizing
            case ("resize_to_window", .bool(let on)):
                resizeToWindow = on
            case ("view_only", .bool(let on)):
                viewOnly = on
            case ("clipboard", .bool(let on)):
                clipboard = on
            case ("resolution", .resolution(let mode, let width, let height)):
                rdp?.resolution = RdpResolution(mode: mode, width: width, height: height)
            case ("phone_resolution", .resolution(let mode, let width, let height)) where mode != "same_as_resolution":
                phoneResolution = RdpResolution(mode: mode, width: width, height: height)
            case ("dpi_scale", .choice(let id)):
                rdp?.scaling = DisplayScaling(id: id) ?? .auto
            case ("keyboard_layout", .text(let value)):
                keyboardLayout = value
            case ("audio", .choice(let id)) where rdp != nil:
                playsSound = id == "local"
            default:
                break
            }
        }
        if phone, let phoneResolution { rdp?.resolution = phoneResolution }
    }

    /// The inspector key for the scaling setting of a connection's protocol.
    static func scalingKey(for tag: ProtocolTag) -> String? {
        switch tag {
        case .vnc: "vnc.scaling"
        case .screenSharing: "screen_sharing.scaling"
        case .rdp: "rdp.scaling"
        case .proxmox: "proxmox.scaling"
        case .piKvm: "pikvm.scaling"
        case .ssh: nil
        }
    }
}
