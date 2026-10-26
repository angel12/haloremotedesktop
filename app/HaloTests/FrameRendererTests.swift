import Metal
import Synchronization
import XCTest
@testable import Halo

/// A framebuffer in Swift memory, laid out like Rust's: page-aligned, rows
/// 256-byte aligned. Records how the renderer locks it.
final class TestFramebuffer: FramebufferSource, @unchecked Sendable {
    struct Record {
        var locks = 0
        var unlocks = 0
        var lockedTwice = 0
        var acked: [UInt64] = []
        var held = false
        var damage: [DamageRect] = []
    }

    private(set) var width = 0
    private(set) var height = 0
    private(set) var stride = 0
    private(set) var epoch: UInt64 = 0
    private var memory: UnsafeMutableRawPointer?
    private var length = 0
    private let record = Mutex(Record())

    init(width: Int, height: Int) {
        resize(width: width, height: height)
    }

    deinit {
        free(memory)
    }

    var snapshot: Record { record.withLock { $0 } }

    /// A new epoch with new memory showing the test pattern. (The old memory
    /// is freed at once: tests only resize between uploads.)
    func resize(width: Int, height: Int) {
        free(memory)
        let page = Int(getpagesize())
        self.width = width
        self.height = height
        stride = (width * 4 + 255) / 256 * 256
        length = max((stride * height + page - 1) / page * page, page)
        var p: UnsafeMutableRawPointer?
        posix_memalign(&p, page, length)
        memory = p
        epoch += 1
        for y in 0..<height {
            for x in 0..<width {
                set(x: x, y: y, to: Self.pattern(x: x, y: y))
            }
        }
        record.withLock { $0.damage = [] }
    }

    /// Rust's test pattern: B = x, G = y, R = x ^ y (low bytes).
    static func pattern(x: Int, y: Int) -> [UInt8] {
        [UInt8(x & 0xFF), UInt8(y & 0xFF), UInt8((x ^ y) & 0xFF), 0]
    }

    func set(x: Int, y: Int, to bgrx: [UInt8]) {
        let p = memory!.advanced(by: y * stride + x * 4).assumingMemoryBound(to: UInt8.self)
        for i in 0..<4 { p[i] = bgrx[i] }
    }

    func damage(_ rect: DamageRect) {
        record.withLock { $0.damage.append(rect) }
    }

    func lock(maxDamage: Int) -> LockedFrame? {
        let damage: [DamageRect] = record.withLock {
            if $0.held { $0.lockedTwice += 1 }
            $0.held = true
            $0.locks += 1
            let damage = $0.damage
            $0.damage = []
            return damage
        }
        return LockedFrame(pixels: memory!, width: width, height: height, stride: stride, length: length,
                           epoch: epoch, damage: damage)
    }

    func unlock() {
        record.withLock {
            $0.held = false
            $0.unlocks += 1
        }
    }

    func ackEpoch(_ epoch: UInt64) {
        record.withLock { $0.acked.append(epoch) }
    }
}

@MainActor
extension FrameRenderer {
    /// Draws into an offscreen texture of the geometry's view size and reads
    /// it back as BGRA rows.
    func render(_ geometry: DisplayGeometry, cursor: CursorPlacement? = nil) -> [UInt8] {
        let w = Int(geometry.view.width), h = Int(geometry.view.height)
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: Self.pixelFormat, width: w, height: h,
                                                         mipmapped: false)
        d.storageMode = .private
        d.usage = .renderTarget
        let target = device.makeTexture(descriptor: d)!
        let readback = device.makeBuffer(length: w * h * 4, options: .storageModeShared)!
        let commands = commandQueue.makeCommandBuffer()!
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].storeAction = .store
        draw(into: commands, pass: pass, geometry: geometry, cursor: cursor)
        let blit = commands.makeBlitCommandEncoder()!
        blit.copy(from: target, sourceSlice: 0, sourceLevel: 0, sourceOrigin: MTLOrigin(),
                  sourceSize: MTLSize(width: w, height: h, depth: 1), to: readback, destinationOffset: 0,
                  destinationBytesPerRow: w * 4, destinationBytesPerImage: w * h * 4)
        blit.endEncoding()
        commands.commit()
        commands.waitUntilCompleted()
        return Array(UnsafeBufferPointer(start: readback.contents().assumingMemoryBound(to: UInt8.self),
                                         count: w * h * 4))
    }
}

/// The offscreen Metal pixel test (spec §11): what the renderer draws matches
/// the framebuffer exactly at actual size, through damage and resizes.
@MainActor
final class FrameRendererTests: XCTestCase {
    private func renderer() throws -> FrameRenderer {
        try XCTUnwrap(FrameRenderer(), "Metal is available")
    }

    private func oneToOne(_ fb: TestFramebuffer) -> DisplayGeometry {
        DisplayGeometry(desktop: CGSize(width: fb.width, height: fb.height),
                        view: CGSize(width: fb.width, height: fb.height), mode: .actualSize)
    }

    /// The pattern as the renderer should draw it: opaque BGRA.
    private func expected(_ fb: TestFramebuffer, changes: [(Int, Int, [UInt8])] = []) -> [UInt8] {
        var out = [UInt8]()
        out.reserveCapacity(fb.width * fb.height * 4)
        for y in 0..<fb.height {
            for x in 0..<fb.width {
                var px = TestFramebuffer.pattern(x: x, y: y)
                if let change = changes.first(where: { $0.0 == x && $0.1 == y }) { px = change.2 }
                px[3] = 255
                out.append(contentsOf: px)
            }
        }
        return out
    }

    private func uploaded(_ r: FrameRenderer, _ fb: TestFramebuffer) -> Bool {
        let done = r.upload(from: fb)
        r.waitForUploads()
        return done
    }

    func testTheFirstFrameMatchesTheFramebufferAndItsEpochIsAcknowledged() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 300, height: 200)
        XCTAssertTrue(uploaded(r, fb))
        XCTAssertFalse(fb.snapshot.held, "the completion handler has run")
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb))
        XCTAssertEqual(fb.snapshot.acked, [1], "acknowledged after its first upload")
        XCTAssertEqual(fb.snapshot.unlocks, 1, "unlocked by the completion handler")
        XCTAssertFalse(uploaded(r, fb), "nothing changed, nothing uploaded")
        XCTAssertEqual(fb.snapshot.unlocks, 2, "but the lock was still released")
        XCTAssertEqual(fb.snapshot.acked, [1], "acknowledged once")
    }

    func testOnlyDamagedPixelsAreCopied() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 64, height: 64)
        XCTAssertTrue(uploaded(r, fb))
        let red: [UInt8] = [0, 0, 255, 0]
        fb.set(x: 5, y: 6, to: red)
        fb.set(x: 40, y: 40, to: red) // changed without damage: not uploaded
        fb.damage(DamageRect(x: 5, y: 6, width: 1, height: 1))
        XCTAssertTrue(uploaded(r, fb))
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb, changes: [(5, 6, red)]))
    }

    func testAResizeIsDrawnFromTheNewMemoryAndAcknowledged() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 64, height: 48)
        XCTAssertTrue(uploaded(r, fb))
        fb.resize(width: 100, height: 70)
        XCTAssertTrue(uploaded(r, fb))
        XCTAssertEqual(r.texture?.width, 100)
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb))
        XCTAssertEqual(fb.snapshot.acked, [1, 2])
    }

    func testANewSourceIsWrappedEvenWithoutReset() throws {
        let r = try renderer()
        let a = TestFramebuffer(width: 64, height: 48)
        XCTAssertTrue(uploaded(r, a))
        let b = TestFramebuffer(width: 32, height: 32)
        XCTAssertTrue(uploaded(r, b))
        XCTAssertEqual(r.render(oneToOne(b)), expected(b))
        XCTAssertEqual(b.snapshot.acked, [1])
    }

    func testATickWhileAnUploadHoldsTheLockIsSkipped() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 512, height: 512)
        // Back to back, without waiting: later calls either skip or find the
        // lock already released; none may lock twice.
        for _ in 0..<20 {
            fb.damage(DamageRect(x: 0, y: 0, width: 512, height: 512))
            _ = r.upload(from: fb)
        }
        r.waitForUploads()
        let s = fb.snapshot
        XCTAssertEqual(s.lockedTwice, 0)
        XCTAssertEqual(s.locks, s.unlocks)
        XCTAssertFalse(s.held)
    }

    func testADroppedTextureIsUploadedInFull() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 32, height: 32)
        XCTAssertTrue(uploaded(r, fb))
        r.dropTexture()
        XCTAssertNil(r.texture)
        XCTAssertTrue(uploaded(r, fb), "everything again, though nothing was damaged")
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb))
        XCTAssertEqual(fb.snapshot.acked, [1], "same epoch, no new acknowledgement")
    }

    func testTheCursorIsDrawnAtItsHotspotOverTheDesktop() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 32, height: 32)
        XCTAssertTrue(uploaded(r, fb))
        // 2×2 opaque green with the hotspot at its bottom-right pixel.
        let green = Data([0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255])
        let shape = try XCTUnwrap(RemoteCursor(width: 2, height: 2, hotspotX: 1, hotspotY: 1, rgba: green))
        let out = r.render(oneToOne(fb), cursor: CursorPlacement(shape: shape, x: 10, y: 10))
        let pixel = { (x: Int, y: Int) in Array(out[(y * 32 + x) * 4..<(y * 32 + x) * 4 + 4]) }
        XCTAssertEqual(pixel(9, 9), [0, 255, 0, 255], "BGRA green, up and left of the hotspot")
        XCTAssertEqual(pixel(10, 10), [0, 255, 0, 255])
        XCTAssertEqual(pixel(11, 11), [11, 11, 0, 255], "the desktop past the cursor")
    }

    func testSmartSizingLetterboxes() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 40, height: 20)
        XCTAssertTrue(uploaded(r, fb))
        let out = r.render(DisplayGeometry(desktop: CGSize(width: 40, height: 20), view: CGSize(width: 80, height: 80)))
        let pixel = { (x: Int, y: Int) in Array(out[(y * 80 + x) * 4..<(y * 80 + x) * 4 + 4]) }
        XCTAssertEqual(pixel(40, 5), [20, 20, 20, 255], "the letterbox above the desktop")
        XCTAssertEqual(pixel(40, 40)[3], 255)
        XCTAssertNotEqual(pixel(40, 40), [20, 20, 20, 255], "the desktop in the middle")
    }
}
