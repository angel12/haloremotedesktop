// Renders Halo's app icons from the transparent artwork.
// Usage: swift scripts/make-icons.swift design/icon/halo-icon.png app/Halo/Resources/Assets.xcassets/AppIcon.appiconset
import AppKit

let args = CommandLine.arguments
guard args.count == 3, let source = NSImage(contentsOfFile: args[1]),
      let art = source.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
    print("usage: make-icons.swift <source.png> <AppIcon.appiconset>")
    exit(1)
}
let out = URL(fileURLWithPath: args[2], isDirectory: true)
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
let top = CGColor(srgbRed: 0.98, green: 0.98, blue: 0.97, alpha: 1)
let bottom = CGColor(srgbRed: 0.89, green: 0.88, blue: 0.86, alpha: 1)

func render(_ size: Int, opaque: Bool, _ draw: (CGContext, CGFloat) -> Void) -> Data {
    let info = opaque ? CGImageAlphaInfo.noneSkipLast.rawValue : CGImageAlphaInfo.premultipliedLast.rawValue
    let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0,
                        space: srgb, bitmapInfo: info)!
    ctx.interpolationQuality = .high
    draw(ctx, CGFloat(size))
    return NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!
}

func gradient(_ ctx: CGContext, _ rect: CGRect) {
    let g = CGGradient(colorsSpace: srgb, colors: [top, bottom] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(g, start: CGPoint(x: rect.midX, y: rect.maxY), end: CGPoint(x: rect.midX, y: rect.minY), options: [])
}

func drawArt(_ ctx: CGContext, in rect: CGRect) {
    let w = CGFloat(art.width), h = CGFloat(art.height)
    let s = min(rect.width / w, rect.height / h)
    ctx.draw(art, in: CGRect(x: rect.midX - w * s / 2, y: rect.midY - h * s / 2, width: w * s, height: h * s))
}

// iOS / iPadOS: one opaque full-bleed 1024 image; the system applies the mask.
let ios = render(1024, opaque: true) { ctx, s in
    let full = CGRect(x: 0, y: 0, width: s, height: s)
    gradient(ctx, full)
    drawArt(ctx, in: full.insetBy(dx: s * 0.15, dy: s * 0.15))
}
try ios.write(to: out.appendingPathComponent("ios-1024.png"))

// macOS: rounded tile on a transparent canvas (824/1024 grid, radius ~185).
func mac(_ size: Int) -> Data {
    render(size, opaque: false) { ctx, s in
        let k = s / 1024
        let tile = CGRect(x: 100 * k, y: 100 * k, width: 824 * k, height: 824 * k)
        let path = CGPath(roundedRect: tile, cornerWidth: 185.4 * k, cornerHeight: 185.4 * k, transform: nil)
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: 0, height: -10 * k), blur: 20 * k, color: CGColor(gray: 0, alpha: 0.3))
        ctx.addPath(path)
        ctx.setFillColor(bottom)
        ctx.fillPath()
        ctx.restoreGState()
        ctx.saveGState()
        ctx.addPath(path)
        ctx.clip()
        gradient(ctx, tile)
        ctx.restoreGState()
        drawArt(ctx, in: tile.insetBy(dx: tile.width * 0.1, dy: tile.width * 0.1))
    }
}

var images: [[String: String]] = [
    ["filename": "ios-1024.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"],
]
for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let name = "mac-\(points)@\(scale)x.png"
        try mac(points * scale).write(to: out.appendingPathComponent(name))
        images.append(["filename": name, "idiom": "mac", "scale": "\(scale)x", "size": "\(points)x\(points)"])
    }
}
let contents: [String: Any] = ["images": images, "info": ["author": "xcode", "version": 1]]
try JSONSerialization.data(withJSONObject: contents, options: [.prettyPrinted, .sortedKeys])
    .write(to: out.appendingPathComponent("Contents.json"))
print("wrote \(images.count) icons to \(out.path)")
