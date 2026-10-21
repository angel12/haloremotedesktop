import SwiftUI
import UIKit
import CoreGraphics
import Darwin

// Throwaway harness: connect via the Rust C API, show frames as CGImage, log phases and stats.
// Settings come from the launch environment (HALO_RDP_*), never from the UI.

@main
struct RDPSpikeApp: App {
    @StateObject private var session = Session()
    var body: some Scene {
        WindowGroup { ContentView().environmentObject(session) }
    }
}

final class Session: ObservableObject {
    @Published var image: CGImage?
    @Published var log: [String] = []
    @Published var stats = ""
    @Published var connected = false

    private var handle: OpaquePointer?
    private var shown = 0
    private var lastCPU = Session.cpuTime()
    private var lastWall = Date()
    private var statsTimer: Timer?
    private let env = ProcessInfo.processInfo.environment

    init() {
        if env["HALO_SPIKE_AUTOCONNECT"] == "1" {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { self.connect() }
        }
        if let secs = env["HALO_SPIKE_SECONDS"].flatMap(Double.init) {
            DispatchQueue.main.asyncAfter(deadline: .now() + secs) {
                self.append("auto-stop after \(Int(secs))s")
                self.disconnect()
                DispatchQueue.main.asyncAfter(deadline: .now() + 2) { exit(0) }
            }
        }
    }

    func connect() {
        guard handle == nil else { return }
        UIApplication.shared.isIdleTimerDisabled = true
        let host = env["HALO_RDP_HOST"] ?? ""
        guard !host.isEmpty else { append("HALO_RDP_HOST missing from launch environment"); return }
        let port = UInt16(env["HALO_RDP_PORT"] ?? "") ?? 3389
        let ctx = Unmanaged.passRetained(self).toOpaque()
        append("connecting to host (port \(port)) at 1920x1080")
        handle = halo_spike_connect(host, port, env["HALO_RDP_USER"] ?? "", env["HALO_RDP_DOMAIN"] ?? "",
                                    env["HALO_RDP_PASSWORD"] ?? "", 1920, 1080, env["RDPSPIKE_CODECS"] ?? "",
                                    env["HALO_SPIKE_SCENARIO"] ?? "", UInt32(env["HALO_SPIKE_SECONDS"] ?? "") ?? 0,
                                    ctx, { ctx, line in
            let s = Unmanaged<Session>.fromOpaque(ctx!).takeUnretainedValue()
            let text = String(cString: line!)
            DispatchQueue.main.async { s.append(text) }
        }, { ctx, rgba, w, h, stride in
            let s = Unmanaged<Session>.fromOpaque(ctx!).takeUnretainedValue()
            // Copy out of the Rust buffer; this is the naive path spike 4 replaces with Metal.
            guard let data = CFDataCreate(nil, rgba, Int(stride * h)),
                  let provider = CGDataProvider(data: data),
                  let img = CGImage(width: Int(w), height: Int(h), bitsPerComponent: 8, bitsPerPixel: 32,
                                    bytesPerRow: Int(stride), space: CGColorSpaceCreateDeviceRGB(),
                                    bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                                    provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
            else { return }
            DispatchQueue.main.async { s.image = img; s.shown += 1 }
        })
        connected = true
        statsTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.tick() }
    }

    func disconnect() {
        if let h = handle { halo_spike_disconnect(h) }
        handle = nil
        connected = false
    }

    func mouse(_ p: CGPoint, in size: CGSize, buttons: UInt8) {
        guard let h = handle, let img = image else { return }
        // Map from the aspect-fit view rect to remote pixels.
        let scale = min(size.width / CGFloat(img.width), size.height / CGFloat(img.height))
        let ox = (size.width - CGFloat(img.width) * scale) / 2, oy = (size.height - CGFloat(img.height) * scale) / 2
        let x = max(0, min(CGFloat(img.width - 1), (p.x - ox) / scale))
        let y = max(0, min(CGFloat(img.height - 1), (p.y - oy) / scale))
        halo_spike_mouse(h, UInt16(x), UInt16(y), buttons)
    }

    private func tick() {
        let cpu = Session.cpuTime(), now = Date()
        let pct = (cpu - lastCPU) / now.timeIntervalSince(lastWall) * 100
        stats = String(format: "ui_fps=%d cpu=%.0f%%", shown, pct)
        print("ui " + stats)
        shown = 0; lastCPU = cpu; lastWall = now
    }

    private func append(_ s: String) {
        print(s)
        log.append(s)
        if log.count > 200 { log.removeFirst(log.count - 200) }
    }

    /// Total user+system CPU seconds for the process (all threads); >100% means more than one core.
    static func cpuTime() -> Double {
        var usage = rusage()
        getrusage(RUSAGE_SELF, &usage)
        func secs(_ t: timeval) -> Double { Double(t.tv_sec) + Double(t.tv_usec) / 1e6 }
        return secs(usage.ru_utime) + secs(usage.ru_stime)
    }
}

struct ContentView: View {
    @EnvironmentObject var session: Session
    @State private var down = false

    var body: some View {
        VStack(spacing: 4) {
            HStack {
                Button(session.connected ? "Disconnect" : "Connect") {
                    session.connected ? session.disconnect() : session.connect()
                }
                Text(session.stats).font(.system(.caption, design: .monospaced))
                Spacer()
            }.padding(.horizontal)
            GeometryReader { geo in
                ZStack {
                    Color.black
                    if let img = session.image {
                        Image(decorative: img, scale: 1).resizable().interpolation(.medium).aspectRatio(contentMode: .fit)
                    }
                }
                .contentShape(Rectangle())
                .gesture(DragGesture(minimumDistance: 0)
                    .onChanged { v in
                        session.mouse(v.location, in: geo.size, buttons: down ? 0 : 1)
                        down = true
                    }
                    .onEnded { v in
                        session.mouse(v.location, in: geo.size, buttons: 0x80)
                        down = false
                    })
            }
            ScrollView {
                VStack(alignment: .leading) {
                    ForEach(Array(session.log.suffix(12).enumerated()), id: \.offset) { _, l in
                        Text(l).font(.system(size: 9, design: .monospaced)).lineLimit(2)
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.frame(height: 110).padding(.horizontal)
        }
    }
}
