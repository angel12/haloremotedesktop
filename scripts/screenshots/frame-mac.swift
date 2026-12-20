// Puts a Mac window capture (screencapture -l, with its shadow) on a plain backdrop at an
// App Store size: swift frame-mac.swift window.png out.png [width height]  (default 2880×1800).
import AppKit
import Foundation

let args = CommandLine.arguments
guard args.count >= 3, let window = NSImage(contentsOfFile: args[1]),
      let cg = window.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
    FileHandle.standardError.write("usage: frame-mac.swift window.png out.png [w h]\n".data(using: .utf8)!)
    exit(1)
}
let w = args.count >= 5 ? Int(args[3])! : 2880
let h = args.count >= 5 ? Int(args[4])! : 1800
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
let colors = [CGColor(srgbRed: 0.80, green: 0.86, blue: 0.97, alpha: 1),
              CGColor(srgbRed: 0.88, green: 0.83, blue: 0.96, alpha: 1)] as CFArray
let gradient = CGGradient(colorsSpace: space, colors: colors, locations: [0, 1])!
ctx.drawLinearGradient(gradient, start: CGPoint(x: 0, y: h), end: CGPoint(x: w, y: 0), options: [])
// Fit the capture, shadow included, inside 94% of the canvas.
let scale = min(Double(w) * 0.94 / Double(cg.width), Double(h) * 0.94 / Double(cg.height))
let dw = Double(cg.width) * scale, dh = Double(cg.height) * scale
ctx.interpolationQuality = .high
ctx.draw(cg, in: CGRect(x: (Double(w) - dw) / 2, y: (Double(h) - dh) / 2, width: dw, height: dh))
let out = NSBitmapImageRep(cgImage: ctx.makeImage()!)
try out.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[2]))
print("\(w)x\(h)")
