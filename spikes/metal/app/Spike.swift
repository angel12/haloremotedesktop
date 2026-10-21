// Throwaway spike harness: draws the Rust-owned framebuffer via a no-copy
// MTLBuffer, blitting only damaged rects. Shared by the macOS and iOS builds.

import Metal
import MetalKit
import QuartzCore
#if os(macOS)
import AppKit
#else
import UIKit
#endif

enum CopyMode: String, CaseIterable { case damage, replace, fullblit }
enum LockMode: String { case gpu, encode }

let scenarioNames = ["a-small", "b-window", "c-scroll"]

func log(_ s: String) {
    print(s)
    fflush(stdout)
    NSLog("%@", s) // shows up in device console too
}

func physFootprintMB() -> Double {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let kr = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
    }
    return kr == KERN_SUCCESS ? Double(info.phys_footprint) / 1_048_576 : -1
}

var tornLogged = 0
var phase = "start"
var phaseAt: UInt64 = 0
func setPhase(_ p: String) { phase = p; phaseAt = nowNs() }
func startWatchdog() {
    Thread {
        while true {
            sleep(2)
            let stuck = Double(nowNs() &- phaseAt) / 1e9
            if stuck > 2 { log("WATCHDOG main stuck \(String(format: "%.1f", stuck))s in phase=\(phase)") }
        }
    }.start()
}
func nowNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

/// Accumulates one measurement window. Only touched on the main thread.
final class Window {
    var ticks = 0, frames = 0, damageTicks = 0
    var damagePx = 0.0
    var mainCpuNs: UInt64 = 0
    var presentDeltas: [Double] = []
    var lastPresent: CFTimeInterval = 0
    var blitGpu: [Double] = [], renderGpu: [Double] = []
    var lockHold: [Double] = []
    var lockWaitMain: [Double] = []
    var verified = 0, mismatched = 0
    let startWall = nowNs()
    let startProcCpu = clock_gettime_nsec_np(CLOCK_PROCESS_CPUTIME_ID)
    var startStats: HaloStats

    init(stats: HaloStats) { startStats = stats }
}

func mean(_ a: [Double]) -> Double { a.isEmpty ? 0 : a.reduce(0, +) / Double(a.count) }
func pct(_ a: [Double], _ p: Double) -> Double {
    guard !a.isEmpty else { return 0 }
    let s = a.sorted()
    return s[min(s.count - 1, Int(Double(s.count) * p))]
}

final class Renderer {
    let device: MTLDevice
    let queue: MTLCommandQueue
    let pipeline: MTLRenderPipelineState
    let session: OpaquePointer
    let width: Int, height: Int

    var fbBuffer: MTLBuffer?
    var fbEpoch: UInt64 = 0
    var fbStride = 0
    let texPrivate: MTLTexture
    let texShared: MTLTexture

    var mode: CopyMode = .damage
    var lockMode: LockMode = .gpu
    var verify = false
    var needFull = true
    var rects = [HaloRect](repeating: HaloRect(), count: 64)
    var win: Window

    init(device: MTLDevice, width: Int, height: Int) {
        self.device = device
        self.width = width
        self.height = height
        queue = device.makeCommandQueue()!

        let src = """
        #include <metal_stdlib>
        using namespace metal;
        struct V { float4 pos [[position]]; float2 uv; };
        vertex V vmain(uint vid [[vertex_id]]) {
            float2 p = float2((vid << 1) & 2, vid & 2);
            V o; o.pos = float4(p * 2 - 1, 0, 1); o.uv = float2(p.x, 1 - p.y); return o;
        }
        fragment float4 fmain(V in [[stage_in]], texture2d<float> t [[texture(0)]]) {
            constexpr sampler s(filter::linear);
            return t.sample(s, in.uv);
        }
        """
        let lib = try! device.makeLibrary(source: src, options: nil)
        let pd = MTLRenderPipelineDescriptor()
        pd.vertexFunction = lib.makeFunction(name: "vmain")
        pd.fragmentFunction = lib.makeFunction(name: "fmain")
        pd.colorAttachments[0].pixelFormat = .bgra8Unorm
        pipeline = try! device.makeRenderPipelineState(descriptor: pd)

        let td = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: width, height: height, mipmapped: false)
        td.usage = .shaderRead
        td.storageMode = .private
        texPrivate = device.makeTexture(descriptor: td)!
        #if os(macOS)
        td.storageMode = device.hasUnifiedMemory ? .shared : .managed
        #else
        td.storageMode = .shared
        #endif
        texShared = device.makeTexture(descriptor: td)!

        let align = device.minimumLinearTextureAlignment(for: .bgra8Unorm)
        session = halo_spike_start(UInt32(width), UInt32(height), UInt32(align), 0, 60)
        win = Window(stats: halo_spike_stats(session))
    }

    func wrap(_ fb: HaloFb) {
        guard fb.epoch != fbEpoch else { return }
        // Rust owns the memory and outlives the buffer, so no deallocator.
        fbBuffer = device.makeBuffer(bytesNoCopy: fb.ptr, length: Int(fb.len), options: .storageModeShared, deallocator: nil)
        precondition(fbBuffer != nil, "bytesNoCopy refused the Rust framebuffer")
        fbEpoch = fb.epoch
        fbStride = Int(fb.stride)
        log("wrapped fb \(fb.width)x\(fb.height) stride=\(fb.stride) len=\(fb.len) ptr=\(fb.ptr!) page=\(getpagesize())")
    }

    func resetWindow() {
        win = Window(stats: halo_spike_stats(session))
    }

    /// One display-link tick.
    func tick(drawable: () -> CAMetalDrawable?) {
        let cpu0 = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)
        defer { win.mainCpuNs += clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) - cpu0 }
        win.ticks += 1

        let tLock = nowNs()
        setPhase("halo_fb_lock")
        let fb = halo_fb_lock(session)
        setPhase("after lock")
        let tGot = nowNs()
        win.lockWaitMain.append(Double(tGot - tLock) / 1e6)
        wrap(fb)
        var n = rects.withUnsafeMutableBufferPointer { halo_fb_take_damage(session, $0.baseAddress, $0.count) }
        if needFull {
            rects[0] = HaloRect(x: 0, y: 0, w: UInt32(width), h: UInt32(height))
            n = 1
            needFull = false
        }
        if n == 0 {
            halo_fb_unlock(session)
            setPhase("idle")
            return
        }
        win.damageTicks += 1
        var px = 0
        for i in 0..<n { px += Int(rects[i].w) * Int(rects[i].h) }
        win.damagePx += Double(px)

        let buf = fbBuffer!
        let stride = fbStride
        let session = self.session
        let upload = queue.makeCommandBuffer()!
        var snapshot: [[UInt8]] = []
        var readback: MTLBuffer?
        let damaged = Array(rects[0..<n])

        if verify {
            for r in damaged {
                var bytes = [UInt8](repeating: 0, count: Int(r.w * r.h * 4))
                bytes.withUnsafeMutableBytes { dst in
                    for row in 0..<Int(r.h) {
                        let off = (Int(r.y) + row) * stride + Int(r.x) * 4
                        memcpy(dst.baseAddress! + row * Int(r.w) * 4, fb.ptr! + off, Int(r.w) * 4)
                    }
                }
                snapshot.append(bytes)
            }
        }

        var raw: MTLBuffer?
        if verify, let r = damaged.first, damaged.count == 1 {
            raw = device.makeBuffer(length: Int(r.h) * stride, options: .storageModeShared)
            let b = upload.makeBlitCommandEncoder()!
            b.copy(from: buf, sourceOffset: Int(r.y) * stride, to: raw!, destinationOffset: 0, size: Int(r.h) * stride)
            b.endEncoding()
        }
        var verifyCmd: MTLCommandBuffer?
        let tex: MTLTexture
        switch mode {
        case .replace:
            tex = texShared
            // Baseline: CPU copies the whole frame every tick that has damage.
            setPhase("replace")
            texShared.replace(region: MTLRegionMake2D(0, 0, width, height), mipmapLevel: 0, withBytes: fb.ptr!, bytesPerRow: stride)
            halo_fb_unlock(session)
        case .damage, .fullblit:
            tex = texPrivate
            let blit = upload.makeBlitCommandEncoder()!
            let list = mode == .fullblit ? [HaloRect(x: 0, y: 0, w: UInt32(width), h: UInt32(height))] : damaged
            for r in list {
                blit.copy(from: buf, sourceOffset: Int(r.y) * stride + Int(r.x) * 4,
                          sourceBytesPerRow: stride, sourceBytesPerImage: stride * Int(r.h),
                          sourceSize: MTLSize(width: Int(r.w), height: Int(r.h), depth: 1),
                          to: texPrivate, destinationSlice: 0, destinationLevel: 0,
                          destinationOrigin: MTLOrigin(x: Int(r.x), y: Int(r.y), z: 0))
            }
            blit.endEncoding()
            if verify {
                // Separate command buffer so the readback is ordered after the upload copies.
                let rbCmd = queue.makeCommandBuffer()!
                let blit = rbCmd.makeBlitCommandEncoder()!
                defer { blit.endEncoding(); verifyCmd = rbCmd }
                let total = damaged.reduce(0) { $0 + Int($1.w * $1.h * 4) }
                readback = device.makeBuffer(length: max(total, 16), options: .storageModeShared)
                var off = 0
                for r in damaged {
                    blit.copy(from: texPrivate, sourceSlice: 0, sourceLevel: 0,
                              sourceOrigin: MTLOrigin(x: Int(r.x), y: Int(r.y), z: 0),
                              sourceSize: MTLSize(width: Int(r.w), height: Int(r.h), depth: 1),
                              to: readback!, destinationOffset: off,
                              destinationBytesPerRow: Int(r.w) * 4, destinationBytesPerImage: Int(r.w * r.h * 4))
                    off += Int(r.w * r.h * 4)
                }
            }
        }

        let lockMode = self.lockMode
        let holdsLock = mode != .replace
        let fbPtr = fb.ptr!
        let vcmd = verifyCmd
        // In verify runs the check (and the gpu-mode unlock) waits for the readback buffer too.
        (vcmd ?? upload).addCompletedHandler { cb in
            // Still holding the lock in gpu mode: did the CPU-visible framebuffer
            // change since the snapshot? (distinguishes lock bug from stale GPU read)
            var fbChanged = 0
            if holdsLock && lockMode == .gpu && !snapshot.isEmpty {
                for (i, s) in snapshot.enumerated() {
                    let r = damaged[i]
                    let rowBytes = Int(r.w) * 4
                    for row in 0..<Int(r.h) {
                        let src = fbPtr + (Int(r.y) + row) * stride + Int(r.x) * 4
                        if memcmp(src, s.withUnsafeBytes { $0.baseAddress! } + row * rowBytes, rowBytes) != 0 { fbChanged += 1 }
                    }
                }
            }
            if holdsLock && lockMode == .gpu { halo_fb_unlock(session) }
            let tDone = nowNs()
            var bad = false
            if let rb = readback {
                var off = 0
                for (i, s) in snapshot.enumerated() {
                    if memcmp(rb.contents() + off, s, s.count) != 0 {
                        bad = true
                        let r = damaged[i]
                        let rowBytes = Int(r.w) * 4
                        var rowsDiff = 0
                        for row in 0..<Int(r.h) where memcmp(rb.contents() + off + row * rowBytes, s.withUnsafeBytes { $0.baseAddress! } + row * rowBytes, rowBytes) != 0 { rowsDiff += 1 }
                        var rawRows = -1
                        if let raw = raw {
                            rawRows = 0
                            for row in 0..<Int(r.h) where memcmp(raw.contents() + row * stride + Int(r.x) * 4, s.withUnsafeBytes { $0.baseAddress! } + row * rowBytes, rowBytes) != 0 { rawRows += 1 }
                        }
                        if tornLogged < 5 {
                            tornLogged += 1
                            log("TORN lock=\(lockMode) rect \(i)/\(damaged.count) \(r.x),\(r.y) \(r.w)x\(r.h) rowsDiffering=\(rowsDiff)/\(r.h) fbRowsChangedUnderLock=\(fbChanged) rawBufferCopyRowsDiffering=\(rawRows)")
                        }
                    }
                    off += s.count
                }
            }
            let gpu = (cb.gpuEndTime - cb.gpuStartTime) * 1000
            DispatchQueue.main.async {
                if holdsLock { self.win.lockHold.append(Double(tDone - tGot) / 1e6) }
                if readback != nil { self.win.verified += 1; if bad { self.win.mismatched += 1 } }
                if cb.gpuEndTime > 0 { self.win.blitGpu.append(gpu) }
            }
        }
        setPhase("commit")
        upload.commit()
        vcmd?.commit()
        if holdsLock && lockMode == .encode { halo_fb_unlock(session) }

        setPhase("nextDrawable")
        guard let d = drawable() else { return }
        setPhase("render")
        let render = queue.makeCommandBuffer()!
        let rp = MTLRenderPassDescriptor()
        rp.colorAttachments[0].texture = d.texture
        rp.colorAttachments[0].loadAction = .dontCare
        rp.colorAttachments[0].storeAction = .store
        let enc = render.makeRenderCommandEncoder(descriptor: rp)!
        enc.setRenderPipelineState(pipeline)
        enc.setFragmentTexture(tex, index: 0)
        enc.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        enc.endEncoding()
        #if !targetEnvironment(simulator)
        d.addPresentedHandler { dr in
            let t = dr.presentedTime
            DispatchQueue.main.async {
                guard t > 0 else { return }
                if self.win.lastPresent > 0 { self.win.presentDeltas.append((t - self.win.lastPresent) * 1000) }
                self.win.lastPresent = t
            }
        }
        #endif
        render.addCompletedHandler { cb in
            let gpu = (cb.gpuEndTime - cb.gpuStartTime) * 1000
            DispatchQueue.main.async { self.win.renderGpu.append(gpu) }
        }
        render.present(d)
        render.commit()
        win.frames += 1
        setPhase("idle")
    }

    func report(label: String) -> String {
        let w = win
        let wall = Double(nowNs() - w.startWall) / 1e9
        let procCpu = Double(clock_gettime_nsec_np(CLOCK_PROCESS_CPUTIME_ID) - w.startProcCpu) / 1e9
        let st = halo_spike_stats(session)
        let writerCpu = Double(st.writer_cpu_ns - w.startStats.writer_cpu_ns) / 1e9
        let updates = Double(st.writer_updates - w.startStats.writer_updates)
        let fps = w.presentDeltas.isEmpty ? Double(w.frames) / wall : 1000 / mean(w.presentDeltas)
        return String(format: "%@ | fps %.1f | frame ms mean %.2f p99 %.2f max %.2f | main-thread CPU %.1f%% | process CPU %.1f%% | writer CPU %.1f%% (%.0f upd/s) | render-side CPU %.1f%% | blit GPU ms %.3f | render GPU ms %.3f | damage Mpx/tick %.3f | lock hold ms mean %.3f max %.3f | main lock wait ms p99 %.3f | writer lock wait max ms %.3f | footprint MB %.0f%@",
                      label, fps, mean(w.presentDeltas), pct(w.presentDeltas, 0.99), w.presentDeltas.max() ?? 0,
                      Double(w.mainCpuNs) / 1e9 / wall * 100, procCpu / wall * 100, writerCpu / wall * 100, updates / wall,
                      (procCpu - writerCpu) / wall * 100,
                      mean(w.blitGpu), mean(w.renderGpu), w.damageTicks == 0 ? 0 : w.damagePx / Double(w.damageTicks) / 1e6,
                      mean(w.lockHold), w.lockHold.max() ?? 0, pct(w.lockWaitMain, 0.99),
                      Double(st.writer_lock_wait_max_ns) / 1e6, physFootprintMB(),
                      w.verified > 0 ? String(format: " | verified %d torn %d", w.verified, w.mismatched) : "")
    }
}

/// Drives the sweep: each step is (configure, seconds to measure).
final class Sweep {
    struct Step { let label: String; let apply: (Renderer) -> Void; let seconds: Double }
    var steps: [Step] = []
    var i = -1
    var deadline: UInt64 = 0
    var measuring = false
    let warmup = 1.5
    var onDone: () -> Void = {}

    init(full: Bool) {
        let secs = full ? 6.0 : 20.0
        if full {
            for s in 0..<3 {
                for m in CopyMode.allCases {
                    steps.append(Step(label: "\(scenarioNames[s]) \(m.rawValue) lock=gpu", apply: { r in
                        halo_spike_set_scenario(r.session, UInt32(s), 60); r.mode = m; r.lockMode = .gpu; r.verify = false; r.needFull = true
                    }, seconds: secs))
                }
            }
        }
        // Race checks: unthrottled writer, verify every frame.
        let gpuOnly = ProcessInfo.processInfo.arguments.contains("racegpu")
        for s in [1, 2] {
            for lm in (gpuOnly ? [LockMode.gpu, .gpu] : [LockMode.encode, .gpu]) {
                steps.append(Step(label: "RACE \(scenarioNames[s]) damage lock=\(lm.rawValue) writer=240Hz", apply: { r in
                    halo_spike_set_scenario(r.session, UInt32(s), 240); r.mode = .damage; r.lockMode = lm; r.verify = true; r.needFull = true
                }, seconds: secs))
            }
        }
    }

    var warming = false

    func poll(_ r: Renderer) {
        let now = nowNs()
        if now < deadline { return }
        if measuring {
            log(r.report(label: steps[i].label))
            measuring = false
        } else if warming {
            r.resetWindow()
            tornLogged = 0
            warming = false
            measuring = true
            deadline = now + UInt64(steps[i].seconds * 1e9)
            return
        }
        i += 1
        guard i < steps.count else { deadline = .max; onDone(); return }
        steps[i].apply(r)
        warming = true
        deadline = now + UInt64(warmup * 1e9)
    }
}

func fbSize() -> (Int, Int) {
    let env = ProcessInfo.processInfo.environment["HALO_SIZE"] ?? ProcessInfo.processInfo.arguments.dropFirst().first(where: { $0.hasPrefix("size=") })?.dropFirst(5).description ?? "1080"
    return env == "4k" ? (3840, 2160) : (1920, 1080)
}

func probeRules(_ device: MTLDevice) {
    let page = Int(getpagesize())
    log("device=\(device.name) unified=\(device.hasUnifiedMemory) page=\(page) minLinearTexAlign(bgra8)=\(device.minimumLinearTextureAlignment(for: .bgra8Unorm)) maxBufferLength=\(device.maxBufferLength)")
    var p: UnsafeMutableRawPointer?
    posix_memalign(&p, page, page * 4)
    let queue = device.makeCommandQueue()!
    func tryBuf(_ name: String, _ ptr: UnsafeMutableRawPointer, _ len: Int, _ opts: MTLResourceOptions) {
        guard let b = device.makeBuffer(bytesNoCopy: ptr, length: len, options: opts, deallocator: nil) else {
            log("probe \(name): nil"); return
        }
        // Does the GPU see a CPU write made after wrapping (i.e. truly aliased)?
        let marker = UInt32.random(in: 1...UInt32.max)
        ptr.storeBytes(of: marker, as: UInt32.self)
        let out = device.makeBuffer(length: 16, options: .storageModeShared)!
        let cb = queue.makeCommandBuffer()!
        let bl = cb.makeBlitCommandEncoder()!
        bl.copy(from: b, sourceOffset: 0, to: out, destinationOffset: 0, size: 4)
        bl.endEncoding(); cb.commit(); cb.waitUntilCompleted()
        let seen = out.contents().load(as: UInt32.self)
        log("probe \(name): ok contents==ptr \(b.contents() == ptr) gpuSeesLaterWrite \(seen == marker) err=\(String(describing: cb.error))")
    }
    tryBuf("aligned ptr, len=page, shared", p!, page, .storageModeShared)
    tryBuf("aligned ptr, len=page+4, shared", p!, page + 4, .storageModeShared)
    tryBuf("ptr+4096, len=page, shared", p! + 4096, page, .storageModeShared)
    tryBuf("ptr+64, len=page, shared", p! + 64, page, .storageModeShared)
    #if os(macOS)
    tryBuf("aligned ptr, len=page, managed", p!, page, .storageModeManaged)
    #endif
}

#if os(macOS)
final class AppDelegate: NSObject, NSApplicationDelegate {
    var window: NSWindow!
    var view: MTKView!
    var renderer: Renderer!
    var sweep: Sweep?
    var link: CADisplayLink!

    func applicationDidFinishLaunching(_ n: Notification) {
        let device = MTLCreateSystemDefaultDevice()!
        let args = ProcessInfo.processInfo.arguments
        if args.contains("probe") { probeRules(device); exit(0) }
        let (w, h) = fbSize()
        renderer = Renderer(device: device, width: w, height: h)
        // Put the window on the largest screen (the 4K external if attached).
        let screen = NSScreen.screens.max(by: { $0.frame.width * $0.backingScaleFactor < $1.frame.width * $1.backingScaleFactor })!
        let frame = screen.visibleFrame.insetBy(dx: 40, dy: 40)
        window = NSWindow(contentRect: frame, styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false, screen: screen)
        window.title = "Halo Metal spike \(w)x\(h)"
        view = MTKView(frame: window.contentView!.bounds, device: device)
        view.autoresizingMask = [.width, .height]
        view.colorPixelFormat = .bgra8Unorm
        view.framebufferOnly = true
        view.isPaused = true
        view.enableSetNeedsDisplay = false
        view.autoResizeDrawable = false
        view.drawableSize = CGSize(width: w, height: h)
        window.contentView!.addSubview(view)
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        log("screen=\(screen.localizedName) backing=\(screen.backingScaleFactor) maxFPS=\(screen.maximumFramesPerSecond)")

        if args.contains("sweep") || args.contains("race") {
            sweep = Sweep(full: args.contains("sweep"))
            sweep!.onDone = { log("SWEEP DONE"); exit(0) }
        }
        link = view.displayLink(target: self, selector: #selector(step))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)

        NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [unowned self] e in
            switch e.charactersIgnoringModifiers {
            case "b": self.renderer.mode = self.renderer.mode == .damage ? .replace : .damage; self.renderer.needFull = true
            case "1", "2", "3": halo_spike_set_scenario(self.renderer.session, UInt32(Int(e.charactersIgnoringModifiers!)! - 1), 60)
            case "l": self.renderer.lockMode = self.renderer.lockMode == .gpu ? .encode : .gpu
            default: break
            }
            log("mode=\(self.renderer.mode) lock=\(self.renderer.lockMode)")
            return nil
        }
    }

    @objc func step() {
        sweep?.poll(renderer)
        renderer.tick { (self.view.layer as? CAMetalLayer)?.nextDrawable() }
    }
}

@main
struct Main {
    static func main() {
        let app = NSApplication.shared
        let d = AppDelegate()
        app.delegate = d
        app.setActivationPolicy(.regular)
        app.run()
    }
}
#else
final class SpikeVC: UIViewController {
    var mtk: MTKView!
    var renderer: Renderer!
    var sweep: Sweep?
    var link: CADisplayLink!
    var label: UILabel!

    override func viewDidLoad() {
        super.viewDidLoad()
        let device = MTLCreateSystemDefaultDevice()!
        probeRules(device)
        UIApplication.shared.isIdleTimerDisabled = true
        startWatchdog()
        let (w, h) = (1920, 1080)
        renderer = Renderer(device: device, width: w, height: h)
        mtk = MTKView(frame: view.bounds, device: device)
        mtk.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        mtk.colorPixelFormat = .bgra8Unorm
        mtk.framebufferOnly = true
        mtk.isPaused = true
        mtk.enableSetNeedsDisplay = false
        mtk.autoResizeDrawable = false
        mtk.drawableSize = CGSize(width: w, height: h)
        mtk.contentMode = .scaleAspectFit
        view.addSubview(mtk)
        label = UILabel(frame: CGRect(x: 20, y: 50, width: 600, height: 30))
        label.textColor = .white
        label.text = "tap: toggle damage/replace"
        view.addSubview(label)
        view.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tap)))
        log("screen maxFPS=\(UIScreen.main.maximumFramesPerSecond)")

        sweep = Sweep(full: !ProcessInfo.processInfo.arguments.contains(where: { $0.hasPrefix("race") }))
        sweep!.onDone = { [weak self] in log("SWEEP DONE"); self?.sweep = nil }
        link = CADisplayLink(target: self, selector: #selector(step))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
    }

    override var prefersStatusBarHidden: Bool { true }

    @objc func tap() {
        renderer.mode = renderer.mode == .damage ? .replace : .damage
        renderer.needFull = true
        label.text = "mode=\(renderer.mode.rawValue)"
    }

    @objc func step() {
        sweep?.poll(renderer)
        renderer.tick { (self.mtk.layer as? CAMetalLayer)?.nextDrawable() }
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        let w = UIWindow(windowScene: scene as! UIWindowScene)
        w.rootViewController = SpikeVC()
        w.makeKeyAndVisible()
        window = w
    }
}

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ app: UIApplication, configurationForConnecting s: UISceneSession, options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let c = UISceneConfiguration(name: nil, sessionRole: s.role)
        c.delegateClass = SceneDelegate.self
        return c
    }
}
#endif
