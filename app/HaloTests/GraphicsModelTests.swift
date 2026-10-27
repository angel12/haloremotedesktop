import XCTest
@testable import Halo

final class GraphicsModelTests: XCTestCase {
    func testSmartSizingLetterboxesAndActualSizeIsOneToOne() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500))
        XCTAssertEqual(g.scale, 0.5)
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 125, width: 500, height: 250), "letterboxed top and bottom")
        XCTAssertFalse(g.canPan)
        g.mode = .actualSize
        XCTAssertEqual(g.scale, 1)
        XCTAssertEqual(g.frame, CGRect(x: -250, y: 0, width: 1000, height: 500), "centred, wider than the view")
        XCTAssertTrue(g.canPan)
    }

    func testPanningStopsAtTheDesktopsEdges() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        g.panBy(dx: 100, dy: 40)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -150, y: 0), "no vertical pan: the desktop fits")
        g.panBy(dx: 1000, dy: 0)
        XCTAssertEqual(g.frame.minX, 0, "the left edge stops at the view's")
        g.panBy(dx: -5000, dy: 0)
        XCTAssertEqual(g.frame.maxX, 500, "and the right edge too")
    }

    func testViewPointsMapToDesktopPixels() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500))
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 250, y: 250)), PixelPoint(x: 500, y: 250))
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: -10, y: 10)), PixelPoint(x: 0, y: 0), "clamped into the desktop")
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 600, y: 600)), PixelPoint(x: 999, y: 499))
        XCTAssertEqual(g.viewPoint(x: 500, y: 250), CGPoint(x: 250, y: 250))
        g.mode = .actualSize
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 0, y: 0)), PixelPoint(x: 250, y: 0))
    }

    func testAZeroSizedViewMapsToTheOrigin() {
        let smart = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: .zero)
        XCTAssertEqual(smart.desktopPoint(at: CGPoint(x: 5, y: 5)), PixelPoint(x: 0, y: 0), "scale is 0: no trap")
        // Actual size stays 1:1 (centred on a zero view), so it maps normally.
        let actual = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: .zero, mode: .actualSize)
        XCTAssertEqual(actual.desktopPoint(at: CGPoint(x: 5, y: 5)), PixelPoint(x: 505, y: 255))
    }

    func testZoomKeepsTheAnchorStillAndResets() {
        var g = DisplayGeometry(desktop: CGSize(width: 400, height: 400), view: CGSize(width: 400, height: 400))
        let anchor = CGPoint(x: 100, y: 300)
        let under = g.desktopPoint(at: anchor)
        g.zoomBy(2, anchor: anchor)
        XCTAssertEqual(g.scale, 2)
        XCTAssertEqual(g.desktopPoint(at: anchor), under, "the point under the fingers stays put")
        g.zoomBy(100, anchor: anchor)
        XCTAssertEqual(g.scale, DisplayGeometry.maxZoom)
        g.zoomBy(0.001, anchor: anchor)
        XCTAssertEqual(g.scale, 1, "never smaller than the mode's own scale")
        g.zoomBy(3, anchor: anchor)
        g.resetZoom()
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 0, width: 400, height: 400))
    }

    func testAShrinkingDesktopSettlesThePan() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        g.panBy(dx: 250, dy: 0)
        g.desktop = CGSize(width: 400, height: 300)
        g.settle()
        XCTAssertEqual(g.frame, CGRect(x: 50, y: 100, width: 400, height: 300), "centred again")
    }

    func testPointerMovesAreLimitedTo120ASecond() {
        var t = PointerThrottle()
        XCTAssertEqual(t.move(to: PixelPoint(x: 1, y: 1), at: 0), PixelPoint(x: 1, y: 1), "the first move goes at once")
        XCTAssertNil(t.move(to: PixelPoint(x: 2, y: 2), at: 0.001))
        XCTAssertNil(t.move(to: PixelPoint(x: 3, y: 3), at: 0.002), "a newer move replaces the waiting one")
        XCTAssertNil(t.due(at: 0.005), "not yet")
        XCTAssertEqual(t.due(at: 0.009), PixelPoint(x: 3, y: 3))
        XCTAssertNil(t.due(at: 0.02), "nothing waits now")
        XCTAssertNil(t.move(to: PixelPoint(x: 4, y: 4), at: 0.0095))
        XCTAssertEqual(t.flush(at: 0.0096), PixelPoint(x: 4, y: 4), "a click takes the waiting move first")
        XCTAssertNil(t.flush(at: 0.0097))
        // 1000 moves over one second send at most 121 (one at each end).
        var t2 = PointerThrottle()
        var sent = 0
        for i in 0..<1000 {
            let now = Double(i) / 1000
            if t2.move(to: PixelPoint(x: UInt32(i), y: 0), at: now) != nil { sent += 1 }
            if t2.due(at: now) != nil { sent += 1 }
        }
        XCTAssertLessThanOrEqual(sent, 121)
        XCTAssertGreaterThanOrEqual(sent, 100)
    }

    func testCursorShapesKeepTheirHotspotInside() throws {
        let rgba = Data(repeating: 255, count: 4 * 3 * 2)
        let c = try XCTUnwrap(RemoteCursor(width: 4, height: 3, hotspotX: 9, hotspotY: 1, rgba: Data(count: 48)))
        XCTAssertEqual(c.hotspotX, 3, "clamped into the shape")
        XCTAssertEqual(c.hotspotY, 1)
        XCTAssertNil(RemoteCursor(width: 0, height: 0, hotspotX: 0, hotspotY: 0, rgba: Data()), "hidden")
        XCTAssertNil(RemoteCursor(width: 4, height: 3, hotspotX: 0, hotspotY: 0, rgba: rgba), "wrong length")
        XCTAssertNil(RemoteCursor(width: .max, height: .max, hotspotX: 0, hotspotY: 0, rgba: Data()), "no overflow")
        let arrow = RemoteCursor.arrow
        XCTAssertEqual(arrow.rgba.count, arrow.width * arrow.height * 4)
        XCTAssertEqual(arrow.hotspotX, 0)
    }

    func testSettingsComeFromTheInspectorModel() {
        func model(_ fields: [(String, FieldValue)]) -> InspectorModel {
            InspectorModel(title: "t", sections: [InspectorSection(
                id: "s", title: "Screen Sharing",
                fields: fields.map { key, value in
                    FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
                               inheritable: true, overridden: true)
                })], links: [])
        }
        XCTAssertEqual(GraphicalSettings(model: nil), .standard)
        let s = GraphicalSettings(model: model([
            ("screen_sharing.scaling", .choice(id: "actual_size")),
            ("screen_sharing.resize_to_window", .bool(value: false)),
            ("screen_sharing.clipboard", .bool(value: false)),
            ("ssh.font_size", .integer(value: 3)),
        ]))
        XCTAssertEqual(s.scaling, .actualSize)
        XCTAssertFalse(s.resizeToWindow)
        XCTAssertFalse(s.clipboard)
        XCTAssertFalse(s.viewOnly)
        XCTAssertTrue(GraphicalSettings(model: model([("vnc.view_only", .bool(value: true))])).viewOnly)
        XCTAssertEqual(GraphicalSettings(model: model([("vnc.scaling", .choice(id: "stretch"))])).scaling,
                       .smartSizing, "unknown ids fall back")
        XCTAssertEqual(GraphicalSettings.scalingKey(for: .vnc), "vnc.scaling")
        XCTAssertNil(GraphicalSettings.scalingKey(for: .ssh))
    }
}
