import CoreGraphics
import Dispatch
import Metal
import Synchronization

/// Where to draw the cursor overlay: a shape whose hotspot sits on a desktop
/// position (in desktop pixels, fractions allowed).
struct CursorPlacement: Equatable {
    var shape: RemoteCursor
    var x: CGFloat
    var y: CGFloat
}

/// Copies a framebuffer into a private texture (only what changed) and draws
/// it, with the cursor overlay, into a render pass. The upload holds the
/// framebuffer's lock until the GPU has copied the pixels; while it does, new
/// uploads are skipped rather than waiting on the lock.
@MainActor
final class FrameRenderer {
    static let pixelFormat: MTLPixelFormat = .bgra8Unorm
    static let maxDamage = 32
    /// The Simulator's Metal can't wrap memory it didn't allocate itself
    /// (`makeBuffer(bytesNoCopy:)` traps there), so there damaged rows are
    /// copied into a Metal buffer first. Devices and Macs read Rust's memory directly.
    #if targetEnvironment(simulator)
    static let wrapsFramebuffer = false
    #else
    static let wrapsFramebuffer = true
    #endif

    let device: MTLDevice
    private let queue: MTLCommandQueue
    private let desktopPipeline: MTLRenderPipelineState
    private let cursorPipeline: MTLRenderPipelineState
    private let nearest: MTLSamplerState
    private let linear: MTLSamplerState

    /// The desktop as last uploaded; `nil` until the first upload or after `dropTexture`.
    private(set) var texture: MTLTexture?
    /// The framebuffer's memory for the epoch being drawn, wrapped without
    /// copying (or, in the Simulator, a copy of it).
    private var buffer: MTLBuffer?
    private var bufferEpoch: UInt64?
    /// The source `buffer` wraps: every framebuffer starts at epoch 1, so the epoch alone can't tell them apart.
    private weak var bufferSource: AnyObject?
    /// An epoch whose first upload hasn't committed yet, so isn't acknowledged yet.
    private var pendingAck: UInt64?
    private var needsFullUpload = true
    private let busy = UploadFlag()
    /// Entered per committed upload, left at the very end of its completion handler.
    private let uploads = DispatchGroup()
    private var cursorTexture: (shape: RemoteCursor, texture: MTLTexture)?

    /// `nil` without a Metal device (the view then shows nothing).
    init?(device: MTLDevice? = MTLCreateSystemDefaultDevice()) {
        guard let device, let queue = device.makeCommandQueue(),
              let library = try? device.makeLibrary(source: Self.shaders, options: nil),
              let vertex = library.makeFunction(name: "quad_vertex"),
              let desktop = library.makeFunction(name: "desktop_fragment"),
              let cursor = library.makeFunction(name: "cursor_fragment") else { return nil }
        let d = MTLRenderPipelineDescriptor()
        d.vertexFunction = vertex
        d.fragmentFunction = desktop
        d.colorAttachments[0].pixelFormat = Self.pixelFormat
        let c = MTLRenderPipelineDescriptor()
        c.vertexFunction = vertex
        c.fragmentFunction = cursor
        c.colorAttachments[0].pixelFormat = Self.pixelFormat
        // Cursor pixels are straight (not premultiplied) alpha.
        c.colorAttachments[0].isBlendingEnabled = true
        c.colorAttachments[0].sourceRGBBlendFactor = .sourceAlpha
        c.colorAttachments[0].destinationRGBBlendFactor = .oneMinusSourceAlpha
        c.colorAttachments[0].sourceAlphaBlendFactor = .one
        c.colorAttachments[0].destinationAlphaBlendFactor = .oneMinusSourceAlpha
        guard let desktopPipeline = try? device.makeRenderPipelineState(descriptor: d),
              let cursorPipeline = try? device.makeRenderPipelineState(descriptor: c),
              let nearest = Self.sampler(device, .nearest),
              let linear = Self.sampler(device, .linear) else { return nil }
        self.device = device
        self.queue = queue
        self.desktopPipeline = desktopPipeline
        self.cursorPipeline = cursorPipeline
        self.nearest = nearest
        self.linear = linear
    }

    var commandQueue: MTLCommandQueue { queue }

    /// A new framebuffer (a new session): forget the old memory.
    func reset() {
        waitForUploads()
        buffer = nil
        bufferEpoch = nil
        bufferSource = nil
        pendingAck = nil
        needsFullUpload = true
    }

    /// Low memory, tab in the background: free the texture. The next upload
    /// copies the whole frame again from the framebuffer, which keeps it.
    func dropTexture() {
        texture = nil
        cursorTexture = nil
        needsFullUpload = true
    }

    /// Blocks until uploads already committed have finished: their completion
    /// handlers have run (unlocked, acknowledged, cleared the busy flag).
    func waitForUploads() {
        uploads.wait()
    }

    /// Copies what changed in `source` into the texture. Skips (returns false)
    /// while the previous upload still holds the lock. True when it committed
    /// an upload, so the next draw shows new pixels.
    func upload(from source: FramebufferSource) -> Bool {
        guard !busy.isSet else { return false }
        guard let frame = source.lock(maxDamage: Self.maxDamage) else { return false }
        let newEpoch = frame.epoch != bufferEpoch || bufferSource !== source
        if newEpoch {
            // The memory stays put until a later epoch is acknowledged.
            buffer = Self.wrapsFramebuffer
                ? device.makeBuffer(bytesNoCopy: frame.pixels, length: frame.length,
                                    options: .storageModeShared, deallocator: nil)
                : device.makeBuffer(length: frame.length, options: .storageModeShared)
            bufferEpoch = buffer == nil ? nil : frame.epoch
            bufferSource = buffer == nil ? nil : source
            pendingAck = buffer == nil ? nil : frame.epoch
            needsFullUpload = true
        }
        if texture?.width != frame.width || texture?.height != frame.height {
            texture = makeTexture(width: frame.width, height: frame.height)
            needsFullUpload = true
        }
        let rects = needsFullUpload
            ? [DamageRect(x: 0, y: 0, width: frame.width, height: frame.height)]
            : frame.damage
        guard !rects.isEmpty, let buffer, let texture,
              let commands = queue.makeCommandBuffer(),
              let blit = commands.makeBlitCommandEncoder() else {
            // The damage was taken by this frame; copy everything next time.
            if !rects.isEmpty { needsFullUpload = true }
            source.unlock()
            return false
        }
        for r in rects where r.width > 0 && r.height > 0
            && r.x + r.width <= frame.width && r.y + r.height <= frame.height {
            if !Self.wrapsFramebuffer {
                for row in r.y..<(r.y + r.height) {
                    let offset = row * frame.stride + r.x * 4
                    buffer.contents().advanced(by: offset)
                        .copyMemory(from: frame.pixels.advanced(by: offset), byteCount: r.width * 4)
                }
            }
            blit.copy(from: buffer, sourceOffset: r.y * frame.stride + r.x * 4,
                      sourceBytesPerRow: frame.stride, sourceBytesPerImage: frame.stride * r.height,
                      sourceSize: MTLSize(width: r.width, height: r.height, depth: 1),
                      to: texture, destinationSlice: 0, destinationLevel: 0,
                      destinationOrigin: MTLOrigin(x: r.x, y: r.y, z: 0))
        }
        blit.endEncoding()
        busy.set(true)
        let busy = busy, uploads = uploads, ack = pendingAck
        pendingAck = nil
        commands.addCompletedHandler { _ in
            source.unlock()
            // The first upload of a new epoch is done: the old memory can go.
            if let ack { source.ackEpoch(ack) }
            busy.set(false)
            uploads.leave()
        }
        uploads.enter()
        commands.commit()
        needsFullUpload = false
        return true
    }

    /// Draws the desktop placed by `geometry` (whose `view` is the pass's
    /// target size) and the cursor, clearing around them.
    func draw(into commands: MTLCommandBuffer, pass: MTLRenderPassDescriptor,
              geometry: DisplayGeometry, cursor: CursorPlacement?) {
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.08, green: 0.08, blue: 0.08, alpha: 1)
        guard let encoder = commands.makeRenderCommandEncoder(descriptor: pass) else { return }
        defer { encoder.endEncoding() }
        guard let texture, geometry.view.width > 0, geometry.view.height > 0 else { return }
        encoder.setRenderPipelineState(desktopPipeline)
        var quad = Self.ndc(geometry.frame, in: geometry.view)
        encoder.setVertexBytes(&quad, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
        encoder.setFragmentTexture(texture, index: 0)
        encoder.setFragmentSamplerState(geometry.scale == 1 ? nearest : linear, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)

        guard let cursor, let cursorTexture = cursorTexture(for: cursor.shape) else { return }
        let s = geometry.scale
        let tip = geometry.viewPoint(x: cursor.x, y: cursor.y)
        let rect = CGRect(x: tip.x - CGFloat(cursor.shape.hotspotX) * s, y: tip.y - CGFloat(cursor.shape.hotspotY) * s,
                          width: CGFloat(cursor.shape.width) * s, height: CGFloat(cursor.shape.height) * s)
        encoder.setRenderPipelineState(cursorPipeline)
        var cursorQuad = Self.ndc(rect, in: geometry.view)
        encoder.setVertexBytes(&cursorQuad, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
        encoder.setFragmentTexture(cursorTexture, index: 0)
        encoder.setFragmentSamplerState(s == 1 ? nearest : linear, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
    }

    private func makeTexture(width: Int, height: Int) -> MTLTexture? {
        guard width > 0, height > 0 else { return nil }
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: Self.pixelFormat, width: width,
                                                         height: height, mipmapped: false)
        d.storageMode = .private
        d.usage = .shaderRead
        return device.makeTexture(descriptor: d)
    }

    private func cursorTexture(for shape: RemoteCursor) -> MTLTexture? {
        if let cached = cursorTexture, cached.shape == shape { return cached.texture }
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba8Unorm, width: shape.width,
                                                         height: shape.height, mipmapped: false)
        d.usage = .shaderRead
        guard let texture = device.makeTexture(descriptor: d) else { return nil }
        shape.rgba.withUnsafeBytes {
            texture.replace(region: MTLRegionMake2D(0, 0, shape.width, shape.height), mipmapLevel: 0,
                            withBytes: $0.baseAddress!, bytesPerRow: shape.width * 4)
        }
        cursorTexture = (shape, texture)
        return texture
    }

    /// A view rectangle (origin top-left, pixels) as (left, top, right, bottom) in clip space.
    private static func ndc(_ r: CGRect, in view: CGSize) -> SIMD4<Float> {
        SIMD4(Float(r.minX / view.width * 2 - 1), Float(1 - r.minY / view.height * 2),
              Float(r.maxX / view.width * 2 - 1), Float(1 - r.maxY / view.height * 2))
    }

    private static func sampler(_ device: MTLDevice, _ filter: MTLSamplerMinMagFilter) -> MTLSamplerState? {
        let d = MTLSamplerDescriptor()
        d.minFilter = filter
        d.magFilter = filter
        d.sAddressMode = .clampToEdge
        d.tAddressMode = .clampToEdge
        return device.makeSamplerState(descriptor: d)
    }

    /// Compiled at run time, so the build needs no Metal toolchain.
    private static let shaders = """
    #include <metal_stdlib>
    using namespace metal;

    struct VOut { float4 position [[position]]; float2 uv; };

    // A rectangle (left, top, right, bottom in clip space) as a 4-vertex strip.
    vertex VOut quad_vertex(uint vid [[vertex_id]], constant float4 &rect [[buffer(0)]]) {
        float2 corner = float2(vid & 1, vid >> 1);
        VOut out;
        out.position = float4(mix(rect.x, rect.z, corner.x), mix(rect.y, rect.w, corner.y), 0, 1);
        out.uv = corner;
        return out;
    }

    // The framebuffer's fourth byte is unused: the desktop is always opaque.
    fragment float4 desktop_fragment(VOut in [[stage_in]], texture2d<float> tex [[texture(0)]],
                                     sampler s [[sampler(0)]]) {
        return float4(tex.sample(s, in.uv).rgb, 1);
    }

    fragment float4 cursor_fragment(VOut in [[stage_in]], texture2d<float> tex [[texture(0)]],
                                    sampler s [[sampler(0)]]) {
        return tex.sample(s, in.uv);
    }
    """
}

/// Set while an upload holds the framebuffer's lock; cleared by the GPU's
/// completion handler on another thread.
private final class UploadFlag: Sendable {
    private let value = Mutex(false)

    var isSet: Bool { value.withLock { $0 } }

    func set(_ on: Bool) {
        value.withLock { $0 = on }
    }
}
