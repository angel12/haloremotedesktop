import CoreGraphics
import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation

/// The QR code of a fingerprint (`FingerprintInfo.qrPayload`, "halo-fp:<user id>:<hex>").
enum FingerprintQR {
    /// A QR code for `payload`, `scale` pixels per module (nearest-neighbour, so the edges stay
    /// crisp however it is shown) with the four-module quiet zone scanners need. Nil if
    /// CoreImage can't make one.
    static func image(for payload: String, scale: Int = 8) -> CGImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(payload.utf8)
        filter.correctionLevel = "M"
        guard let code = filter.outputImage else { return nil }
        let factor = CGFloat(max(1, scale))
        let scaled = code.samplingNearest().transformed(by: CGAffineTransform(scaleX: factor, y: factor))
        let border = 4 * factor
        let canvas = scaled.extent.insetBy(dx: -border, dy: -border)
        let white = CIImage(color: .white).cropped(to: canvas)
        let composed = scaled.composited(over: white)
        return CIContext().createCGImage(composed, from: canvas)
    }

    /// The user id a payload names, or nil if it isn't a Halo fingerprint code.
    static func userId(in payload: String) -> String? {
        let prefix = "halo-fp:"
        guard payload.hasPrefix(prefix) else { return nil }
        let rest = payload.dropFirst(prefix.count)
        guard let colon = rest.lastIndex(of: ":") else { return nil }
        let id = rest[..<colon]
        return id.isEmpty ? nil : String(id)
    }
}

/// What scanning someone's code told us.
enum VerifyOutcome: Equatable {
    /// Their code matches the key pinned on this device; they are marked Verified.
    case verified
    /// A Halo code that doesn't match the key pinned for them.
    case mismatch
    /// A Halo code for someone else than the person being verified.
    case wrongPerson
    /// Halo has no key pinned for this person yet, so there is nothing to compare the code with.
    case notSeenYet
    /// This person's key changed since it was pinned; a code can't verify it.
    case keyChanged
    /// Not a Halo fingerprint code.
    case notHaloCode
    case failed(String)

    var isMatch: Bool { self == .verified }

    var message: String {
        switch self {
        case .verified: "Match. Their fingerprint is verified."
        case .mismatch: "Doesn't match. Don't trust this person's key until you've checked with them another way."
        case .wrongPerson: "That code belongs to someone else."
        case .notSeenYet:
            "Halo hasn't seen this person's key yet, so there is nothing to compare with. Search for them or open the member list first, then scan again."
        case .keyChanged:
            "This person's key changed. A code can't verify it: remove them and add them again after checking with them."
        case .notHaloCode: "That isn't a Halo fingerprint code."
        case .failed(let text): text
        }
    }
}
