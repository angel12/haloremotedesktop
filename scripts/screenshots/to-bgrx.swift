// Converts a PNG to the raw BGRX rows `test-vncd --picture` shows: swift to-bgrx.swift in.png out.bgrx
import CoreGraphics
import Foundation
import ImageIO

let args = CommandLine.arguments
guard args.count == 3,
      let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: args[1]) as CFURL, nil),
      let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
    FileHandle.standardError.write("usage: to-bgrx.swift in.png out.bgrx\n".data(using: .utf8)!)
    exit(1)
}
let (w, h) = (image.width, image.height)
var pixels = Data(count: w * h * 4)
pixels.withUnsafeMutableBytes { raw in
    let info = CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
    let context = CGContext(data: raw.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: info)!
    context.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
}
try pixels.write(to: URL(fileURLWithPath: args[2]))
print("\(w)x\(h)")
