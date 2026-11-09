import Foundation

extension ProtocolTag {
    static let all: [ProtocolTag] = [.rdp, .ssh, .vnc, .screenSharing, .proxmox, .piKvm]

    var title: String {
        switch self {
        case .rdp: "Remote Desktop"
        case .ssh: "SSH"
        case .vnc: "VNC"
        case .screenSharing: "Screen Sharing"
        case .proxmox: "Proxmox Console"
        case .piKvm: "GL.iNet / PiKVM"
        }
    }

    /// The short form a session tab's title uses, where space is tight.
    var shortTitle: String {
        switch self {
        case .rdp: "RDP"
        case .proxmox: "PVC"
        case .piKvm: "KVM"
        case .ssh, .vnc, .screenSharing: title
        }
    }

    var symbol: String {
        switch self {
        case .rdp: "pc"
        case .ssh: "terminal"
        case .vnc: "display"
        case .screenSharing: "macwindow"
        case .proxmox: "server.rack"
        case .piKvm: "cpu"
        }
    }
}

extension FieldValue {
    var text: String { if case .text(let v) = self { v } else { "" } }
    var integer: Int64 { if case .integer(let v) = self { v } else { 0 } }
    var bool: Bool { if case .bool(let v) = self { v } else { false } }
    var choiceId: String { if case .choice(let id) = self { id } else { "" } }
    var tags: [String] { if case .tags(let v) = self { v } else { [] } }
}

extension OriginModel {
    /// "From ..." wording for an inherited value.
    var text: String {
        switch self {
        case .own: "Set here"
        case .host: "From this computer"
        case .folder(_, let name): "From \(name)"
        case .builtIn: "Halo default"
        }
    }
}

extension NodeRow {
    var isFolder: Bool { kind == .folder }
    var symbol: String { icon ?? (isFolder ? "folder" : "desktopcomputer") }
}
