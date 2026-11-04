import CoreGraphics

/// RDP's `rdp.resolution` setting: the size the remote desktop starts at.
enum RdpResolution: Equatable {
    /// The view's size, followed as the view changes.
    case fitWindow
    /// The screen's size, kept for the session.
    case matchDisplay
    case fixed(width: UInt32, height: UInt32)

    /// From the inspector's Resolution value (`fit_window`, `match_display` or `fixed`).
    init(mode: String, width: UInt32, height: UInt32) {
        switch mode {
        case "match_display": self = .matchDisplay
        case "fixed" where width > 0 && height > 0: self = .fixed(width: width, height: height)
        default: self = .fitWindow
        }
    }
}

/// RDP's display scaling (`rdp.dpi_scale`), which the toolbar's Display
/// Scaling menu also switches. Ids are the Rust inspector's choice ids.
enum DisplayScaling: Hashable, Identifiable {
    /// Pixels, with Windows at the screen's scale.
    case auto
    /// Pixels, with Windows scaling at this percentage.
    case percent(UInt32)
    /// Points at 100%, scaled up locally: the least data.
    case lowResolution

    /// The toolbar menu's choices (spec §8).
    static let menu: [DisplayScaling] = [
        .auto, .percent(100), .percent(125), .percent(150), .percent(200), .percent(300), .lowResolution,
    ]

    init?(id: String) {
        switch id {
        case "auto": self = .auto
        case "low_resolution": self = .lowResolution
        default:
            guard let n = UInt32(id), n > 0 else { return nil }
            self = .percent(n)
        }
    }

    var id: String {
        switch self {
        case .auto: "auto"
        case .percent(let n): String(n)
        case .lowResolution: "low_resolution"
        }
    }

    var title: String {
        switch self {
        case .auto: "Auto"
        case .percent(let n): "\(n)%"
        case .lowResolution: "Low resolution"
        }
    }
}

/// Where a graphical view is: its size and its screen's, in pixels, and
/// pixels per point.
struct DisplaySpace: Equatable {
    var view: CGSize
    var screen: CGSize
    var pointScale: CGFloat
}

/// A size for the remote desktop, in pixels, with the scale Windows should
/// use (VNC ignores the scale; Halo sends 100).
struct SizeRequest: Equatable {
    var width: UInt32
    var height: UInt32
    var scalePercent: UInt32
}

/// How an RDP desktop is sized and scaled (spec §8): its resolution setting
/// and the tab's display scaling.
struct RdpDisplay: Equatable {
    var resolution: RdpResolution = .fitWindow
    var scaling: DisplayScaling = .auto

    /// Only FitWindow follows the view; Fixed and MatchDisplay keep their size.
    var followsView: Bool { resolution == .fitWindow }

    /// The scale Windows uses. Auto is the screen's, clamped to 100–500%,
    /// except for a Fixed size, which is 100%. Low resolution is 100%.
    func scalePercent(pointScale: CGFloat) -> UInt32 {
        switch scaling {
        case .percent(let n): return n
        case .lowResolution: return 100
        case .auto:
            if case .fixed = resolution { return 100 }
            return UInt32(min(max((pointScale * 100).rounded(), 100), 500))
        }
    }

    /// The sides Display Control accepts, as Rust's `DisplayRequest::fit`
    /// makes them: each 200–8192, then the width rounded down to even. Asking
    /// for exactly that spares a redundant request when the session starts.
    static func fit(width: UInt32, height: UInt32) -> (UInt32, UInt32) {
        (min(max(width, 200), 8192) & ~1, min(max(height, 200), 8192))
    }

    /// The desktop for an area of `pixels`: the pixels themselves, or the
    /// points they cover at Low resolution.
    private func desktop(_ pixels: CGSize, pointScale: CGFloat) -> (UInt32, UInt32) {
        let k = scaling == .lowResolution && pointScale > 0 ? pointScale : 1
        return Self.fit(width: UInt32(clamping: Int((pixels.width / k).rounded())),
                        height: UInt32(clamping: Int((pixels.height / k).rounded())))
    }

    /// What a connecting tab asks for: the view, the screen or the fixed size.
    func first(in space: DisplaySpace) -> SizeRequest {
        let (width, height): (UInt32, UInt32)
        switch resolution {
        case .fitWindow: (width, height) = desktop(space.view, pointScale: space.pointScale)
        case .matchDisplay: (width, height) = desktop(space.screen, pointScale: space.pointScale)
        case .fixed(let w, let h): (width, height) = Self.fit(width: w, height: h)
        }
        return SizeRequest(width: width, height: height, scalePercent: scalePercent(pointScale: space.pointScale))
    }

    /// A live resize for a view of `pixels`; `nil` unless the desktop follows the view.
    func request(view pixels: CGSize, pointScale: CGFloat) -> SizeRequest? {
        guard followsView else { return nil }
        let (width, height) = desktop(pixels, pointScale: pointScale)
        return SizeRequest(width: width, height: height, scalePercent: scalePercent(pointScale: pointScale))
    }
}

extension GraphicalOpen {
    /// RDP's first desktop size, scale and keyboard layout, and whether
    /// Rust should use the iPhone resolution when it reconnects.
    init(rdp: RdpDisplay, space: DisplaySpace, keyboardLayout: String, phone: Bool = false) {
        let size = rdp.first(in: space)
        self.init(width: size.width, height: size.height, scalePercent: size.scalePercent,
                  keyboardLayout: keyboardLayout, phone: phone)
    }

    /// A Proxmox console at the view's size in pixels. Rust sends it only for
    /// a container, clamped to what Proxmox accepts.
    init(console space: DisplaySpace) {
        func pixels(_ v: CGFloat) -> UInt32 { v.isFinite && v > 0 ? UInt32(clamping: Int(v.rounded())) : 0 }
        self.init(width: pixels(space.view.width), height: pixels(space.view.height), scalePercent: 100,
                  keyboardLayout: "", phone: false)
    }

    /// VNC and Screen Sharing ignore the view.
    static let ignored = GraphicalOpen(width: 0, height: 0, scalePercent: 100, keyboardLayout: "", phone: false)
}
