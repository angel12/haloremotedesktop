import Foundation

/// A cursor shape for the overlay: straight (not premultiplied) RGBA rows.
struct RemoteCursor: Equatable {
    let width: Int
    let height: Int
    /// Always inside the shape, whatever the server sent.
    let hotspotX: Int
    let hotspotY: Int
    let rgba: Data

    /// From a `SessionEvent.cursor`. `nil` when the server hides the cursor
    /// (an empty shape) or the pixels don't match the size.
    init?(width: UInt32, height: UInt32, hotspotX: UInt32, hotspotY: UInt32, rgba: Data) {
        let w = Int(width), h = Int(height)
        // The sizes are untrusted: a huge pair must not overflow the product.
        let (pixels, o1) = w.multipliedReportingOverflow(by: h)
        let (bytes, o2) = pixels.multipliedReportingOverflow(by: 4)
        guard w > 0, h > 0, !o1, !o2, rgba.count == bytes else { return nil }
        self.width = w
        self.height = h
        // The server may put the hotspot outside the shape; drawing must not.
        self.hotspotX = min(Int(hotspotX), w - 1)
        self.hotspotY = min(Int(hotspotY), h - 1)
        self.rgba = rgba
    }

    /// The arrow shown until the server sends a shape: black with a white
    /// edge, hotspot at the tip.
    static let arrow: RemoteCursor = {
        let rows = [
            "X           ",
            "XX          ",
            "X.X         ",
            "X..X        ",
            "X...X       ",
            "X....X      ",
            "X.....X     ",
            "X......X    ",
            "X.......X   ",
            "X........X  ",
            "X.....XXXXX ",
            "X..X..X     ",
            "X.X X..X    ",
            "XX  X..X    ",
            "X    X..X   ",
            "     X..X   ",
            "      XX    ",
        ]
        var rgba = Data()
        for row in rows {
            for c in row {
                switch c {
                case "X": rgba.append(contentsOf: [255, 255, 255, 255])
                case ".": rgba.append(contentsOf: [0, 0, 0, 255])
                default: rgba.append(contentsOf: [0, 0, 0, 0])
                }
            }
        }
        return RemoteCursor(width: 12, height: UInt32(rows.count), hotspotX: 0, hotspotY: 0, rgba: rgba)!
    }()
}
