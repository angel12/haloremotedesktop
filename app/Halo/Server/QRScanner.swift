#if os(iOS)
import AVFoundation
import SwiftUI
import UIKit

/// The camera behind Scan Their Code. Everything that blocks (configuring and starting the
/// session) runs on its own queue; the metadata delegate answers there too, and the code
/// is handed on once.
final class QRScanSession: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "halo.qr-scan")
    private let onCode: @Sendable (String) -> Void
    private let onUnavailable: @Sendable () -> Void
    /// Touched only on `queue`.
    private var configured = false
    private var delivered = false

    init(onCode: @escaping @Sendable (String) -> Void, onUnavailable: @escaping @Sendable () -> Void) {
        self.onCode = onCode
        self.onUnavailable = onUnavailable
    }

    func start() {
        queue.async { [self] in
            if !configured {
                guard let device = AVCaptureDevice.default(for: .video),
                      let input = try? AVCaptureDeviceInput(device: device),
                      session.canAddInput(input) else { return onUnavailable() }
                session.addInput(input)
                let output = AVCaptureMetadataOutput()
                guard session.canAddOutput(output) else { return onUnavailable() }
                session.addOutput(output)
                output.setMetadataObjectsDelegate(self, queue: queue)
                output.metadataObjectTypes = [.qr]
                configured = true
            }
            if !session.isRunning { session.startRunning() }
        }
    }

    func stop() {
        queue.async { [self] in
            if session.isRunning { session.stopRunning() }
        }
    }

    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput metadataObjects: [AVMetadataObject],
                        from connection: AVCaptureConnection) {
        guard !delivered,
              let code = metadataObjects.compactMap({ ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }).first
        else { return }
        delivered = true
        onCode(code)
    }

    /// A scan again after a wrong or foreign code.
    func rearm() { queue.async { [self] in delivered = false } }
}

/// Camera permission, as the scan sheet needs to tell it.
enum CameraPermission {
    case allowed, denied, unavailable

    static func request() async -> CameraPermission {
        guard AVCaptureDevice.default(for: .video) != nil else { return .unavailable }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: return .allowed
        case .notDetermined: return await AVCaptureDevice.requestAccess(for: .video) ? .allowed : .denied
        default: return .denied
        }
    }
}

private final class PreviewView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
    var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
}

struct QRScannerView: UIViewRepresentable {
    let scanner: QRScanSession

    func makeUIView(context: Context) -> UIView {
        let view = PreviewView()
        view.previewLayer.session = scanner.session
        view.previewLayer.videoGravity = .resizeAspectFill
        scanner.start()
        return view
    }

    func updateUIView(_ view: UIView, context: Context) {}

    static func dismantleUIView(_ view: UIView, coordinator: ()) {
        (view as? PreviewView)?.previewLayer.session = nil
    }
}

/// Scan Their Code (iPhone): asks for the camera, shows what it sees, and answers the first
/// QR code through `verifyScan`.
struct ScanTheirCodeSheet: View {
    @Environment(\.dismiss) private var dismiss
    let username: String
    /// Compares the scanned text with the person's pinned key.
    let verify: (String) async -> VerifyOutcome
    @State private var permission: CameraPermission?
    @State private var scanner: QRScanSession?
    @State private var outcome: VerifyOutcome?

    var body: some View {
        NavigationStack {
            VStack(spacing: 12) {
                switch permission {
                case nil:
                    ProgressView()
                case .denied:
                    ContentUnavailableView {
                        Label("Camera access is off", systemImage: "camera.fill")
                    } description: {
                        Text("Allow the camera for Halo in Settings, or compare the digits instead.")
                    } actions: {
                        if let url = URL(string: UIApplication.openSettingsURLString) {
                            Link("Open Settings", destination: url)
                        }
                    }
                    .accessibilityIdentifier("scanCameraDenied")
                case .unavailable:
                    ContentUnavailableView("No camera", systemImage: "camera.fill",
                                           description: Text("Compare the digits instead."))
                        .accessibilityIdentifier("scanNoCamera")
                case .allowed:
                    if let scanner {
                        QRScannerView(scanner: scanner)
                            .clipShape(RoundedRectangle(cornerRadius: 12))
                            .accessibilityLabel("Camera")
                    }
                }
                if let outcome {
                    Label(outcome.message, systemImage: outcome.isMatch ? "checkmark.seal.fill" : "xmark.octagon.fill")
                        .foregroundStyle(outcome.isMatch ? Color.green : Color.red)
                        .accessibilityIdentifier("scanResult")
                    if !outcome.isMatch, permission == .allowed {
                        Button("Scan Again") {
                            self.outcome = nil
                            scanner?.rearm()
                        }
                        .accessibilityIdentifier("scanAgain")
                    }
                } else if permission == .allowed {
                    Text("Point the camera at \(username)'s code.").font(.caption).foregroundStyle(.secondary)
                }
            }
            .padding()
            .navigationTitle("Scan Their Code")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
            }
        }
        .task {
            let result = await CameraPermission.request()
            permission = result
            guard result == .allowed else { return }
            scanner = QRScanSession(
                onCode: { code in
                    Task { @MainActor in
                        let result = await verify(code)
                        outcome = result
                        if result.isMatch { scanner?.stop() }
                    }
                },
                onUnavailable: { Task { @MainActor in permission = .unavailable } })
        }
        .onDisappear { scanner?.stop() }
    }
}
#endif
