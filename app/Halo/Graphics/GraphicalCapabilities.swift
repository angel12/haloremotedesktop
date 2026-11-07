import Foundation

/// What each kind of graphical tab can do before its session says so.
/// `GraphicalSession.capabilities()` replaces it once a session opens.
extension GraphicalCapabilities {
    /// RDP, VNC, Screen Sharing and Proxmox Console.
    static let desktop = GraphicalCapabilities(cursorOverlay: true, remoteResize: true, clipboardSync: true,
                                               typeText: false)
    /// GL.iNet / PiKVM: the pointer is in the video, the size is the computer's
    /// HDMI output, and the clipboard can only be typed.
    static let kvm = GraphicalCapabilities(cursorOverlay: false, remoteResize: false, clipboardSync: false,
                                           typeText: true)

    static func expected(for tag: ProtocolTag) -> GraphicalCapabilities {
        tag == .piKvm ? .kvm : .desktop
    }
}
