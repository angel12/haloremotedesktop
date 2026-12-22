import Foundation
import Darwin
import ImageIO
import UniformTypeIdentifiers
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// Native pasteboards hold HTML directly. Windows CF_HTML uses UTF-8 byte
/// offsets into a document, including the ASCII header itself.
enum RDPClipboard {
    static let limit = 7 * 1024 * 1024
    static let stagingRoot = FileManager.default.temporaryDirectory.appendingPathComponent("Halo-RDP-Clipboard", isDirectory: true)

    static let charset = Data(#"<meta charset="utf-8">"#.utf8)

    static func windowsHTML(_ fragment: Data) -> Data {
        let html = fragment.starts(with: charset) ? Data(fragment.dropFirst(charset.count)) : fragment
        let prefix = Data("<html><body><!--StartFragment-->".utf8)
        let suffix = Data("<!--EndFragment--></body></html>".utf8)
        func header(_ start: Int) -> Data {
            let fragment = start + prefix.count
            let end = fragment + html.count
            return Data(String(format: "Version:1.0\r\nStartHTML:%010d\r\nEndHTML:%010d\r\nStartFragment:%010d\r\nEndFragment:%010d\r\n",
                               start, end + suffix.count, fragment, end).utf8)
        }
        return header(header(0).count) + prefix + html + suffix + Data([0])
    }

    static func nativeHTML(_ data: Data) -> Data? {
        let header = String(decoding: data.prefix(4096), as: UTF8.self).split(whereSeparator: \.isNewline)
        func offset(_ field: String) -> Int? {
            guard let line = header.first(where: { $0.hasPrefix(field) }) else { return nil }
            return Int(line.dropFirst(field.count).trimmingCharacters(in: .whitespaces))
        }
        guard let start = offset("StartFragment:"), let end = offset("EndFragment:"),
              start >= 0, start < end, end <= data.count else { return nil }
        return data.subdata(in: start..<end)
    }

    /// Windows omits the BMP file header. Account for palettes and external
    /// channel masks before passing the complete BMP to ImageIO.
    static func bitmap(_ dib: Data) -> Data? {
        guard dib.count >= 40 else { return nil }
        func uint(_ offset: Int) -> Int {
            Int(UInt32(littleEndian: dib.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: offset, as: UInt32.self) }))
        }
        let size = uint(0), depth = Int(dib[14]), compression = uint(16)
        guard [40, 52, 56, 108, 124].contains(size), [1, 4, 8, 16, 24, 32].contains(depth),
              [0, 3, 6].contains(compression) else { return nil }
        let colors = uint(32) == 0 && depth <= 8 ? 1 << depth : uint(32)
        let masks = size == 40 ? (compression == 3 ? 12 : compression == 6 ? 16 : 0) : 0
        let offset = size + masks + colors * 4
        guard offset < dib.count else { return nil }
        var bmp = Data("BM".utf8)
        for value in [dib.count + 14, 0, offset + 14] {
            withUnsafeBytes(of: UInt32(value).littleEndian) { bmp.append(contentsOf: $0) }
        }
        return bmp + dib
    }

    static func image(_ data: Data) -> CGImage? {
        guard data.count <= 64 * 1024 * 1024,
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let w = props[kCGImagePropertyPixelWidth] as? Int,
              let h = props[kCGImagePropertyPixelHeight] as? Int,
              w > 0, h > 0, w <= 128_000_000 / h, max(w, h) <= 65_536 else { return nil }
        let scale = min(1, sqrt(16_777_216 / Double(w * h)))
        // Apply the camera orientation and bound the decoded pixel count.
        let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true,
                                       kCGImageSourceCreateThumbnailWithTransform: true,
                                       kCGImageSourceThumbnailMaxPixelSize: Int(Double(max(w, h)) * scale)]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    static func encode(_ image: CGImage, as type: UTType) -> Data? {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(data, type.identifier as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(destination, image, nil)
        guard CGImageDestinationFinalize(destination) else { return nil }
        return data as Data
    }

    private static func fittedBitmap(_ image: CGImage, room: Int) -> CGImage? {
        guard room > 256 else { return nil }
        let scale = sqrt(Double(room - 256) / (4 * Double(image.width) * Double(image.height)))
        if scale >= 1 { return image }
        let width = Int(Double(image.width) * scale), height = Int(Double(image.height) * scale)
        guard width > 0, height > 0,
              let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                      bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        context.interpolationQuality = .high
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return context.makeImage()
    }

    static func parts(text: String?, html: Data?, rtf: Data?, image: CGImage?) throws -> [ClipboardPart] {
        var result: [ClipboardPart] = []
        var room = limit
        if let text {
            guard text.utf8.count <= 1024 * 1024 else { throw ClipboardError.tooLarge }
            result.append(.text(text: text))
            room -= text.utf8.count
        }
        if let html, html.count + 256 <= room {
            let encoded = windowsHTML(html)
            result.append(.html(data: encoded))
            room -= encoded.count
        }
        if let rtf, rtf.count <= room {
            result.append(.rtf(data: rtf))
            room -= rtf.count
        }
        if let image {
            // Keep at least half the image budget for bitmap-only Windows
            // apps. A nearly full-budget PNG would leave a tiny thumbnail.
            let bitmapReserve = min(room / 2, image.width * image.height * 4 + 256)
            if let png = encode(image, as: .png), png.count <= room - bitmapReserve {
                result.append(.png(data: png))
                room -= png.count
            }
            if let bitmap = fittedBitmap(image, room: room), let bmp = encode(bitmap, as: .bmp),
               bmp.count > 54, bmp.count - 14 <= room {
                let dib = Data(bmp.dropFirst(14))
                result.append(dib.first == 124 ? .dibV5(data: dib) : .dib(data: dib))
            }
        }
        if result.isEmpty && (html != nil || rtf != nil || image != nil) { throw ClipboardError.tooLarge }
        return result
    }

    static func files(_ urls: [URL], limit: Int = RDPClipboard.limit) throws -> [ClipboardPart] {
        guard !urls.isEmpty, urls.count <= 64 else { throw ClipboardError.files }
        var room = limit
        return try urls.map { url in
            guard url.isFileURL else { throw ClipboardError.files }
            let accessing = url.startAccessingSecurityScopedResource()
            defer { if accessing { url.stopAccessingSecurityScopedResource() } }
            let descriptor = url.withUnsafeFileSystemRepresentation { path in
                path.map { Darwin.open($0, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC) } ?? -1
            }
            guard descriptor >= 0 else { throw ClipboardError.files }
            let handle = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
            defer { try? handle.close() }
            var info = stat()
            guard fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG else { throw ClipboardError.files }
            let size = Int(info.st_size)
            room -= url.lastPathComponent.utf8.count
            guard size >= 0, size <= room else { throw ClipboardError.tooLarge }
            let bytes = try handle.read(upToCount: size + 1) ?? Data()
            guard bytes.count == size else { throw ClipboardError.files }
            room -= bytes.count
            return .file(name: url.lastPathComponent, data: bytes)
        }
    }
}

enum ClipboardError: LocalizedError {
    case tooLarge, files, invalidImage, unsupported, fileStreamingUnavailable
    var errorDescription: String? {
        switch self {
        case .tooLarge: "Clipboard too large. Copy up to 1 MiB of text or 7 MiB in total."
        case .fileStreamingUnavailable: "This RDP session hasn’t enabled file clipboard sharing."
        case .files: "Copy up to 64 regular files with Windows-compatible names."
        case .unsupported: "Halo couldn’t read this clipboard format."
        case .invalidImage: "Halo couldn’t read this clipboard image."
        }
    }
}

extension SystemPasteboard {
    func readRDP(includeFiles: Bool) throws -> [ClipboardPart]? {
        #if os(macOS)
        guard !concealed else { return [] }
        if board.types?.contains(.fileURL) == true {
            guard includeFiles else { return nil }
            let urls = board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
            return try RDPClipboard.files(urls)
        }
        var imageTypes: [NSPasteboard.PasteboardType] = [.png, .tiff]
        for type in board.types ?? [] where !imageTypes.contains(type) {
            if UTType(type.rawValue)?.conforms(to: .image) == true { imageTypes.append(type) }
        }
        let image = imageTypes.lazy.compactMap { self.board.data(forType: $0).flatMap(RDPClipboard.image) }.first
        let parts = try RDPClipboard.parts(text: string, html: board.data(forType: .html),
                                           rtf: board.data(forType: .rtf), image: image)
        if board.availableType(from: imageTypes) != nil && parts.isEmpty { throw ClipboardError.invalidImage }
        return parts
        #else
        let board = UIPasteboard.general
        if let urls = board.urls, urls.contains(where: \.isFileURL) {
            guard includeFiles else { return nil }
            return try RDPClipboard.files(urls)
        }
        return try RDPClipboard.parts(text: string, html: board.data(forPasteboardType: UTType.html.identifier),
                                      rtf: board.data(forPasteboardType: UTType.rtf.identifier), image: board.image?.cgImage)
        #endif
    }

    /// Materialize only leaf names in a new private directory. Never interpret
    /// the remote file name as a URL or overwrite any pre-existing file.
    func stageFiles(_ parts: [ClipboardPart]) throws -> [URL] {
        let directory = RDPClipboard.stagingRoot.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        do {
            return try parts.map { part in
                guard case .file(let name, let data) = part, !name.isEmpty, name != ".", name != "..",
                      !name.contains("/"), !name.contains("\\"), !name.contains(":"), !name.contains("\0") else { throw ClipboardError.files }
                var url = directory.appendingPathComponent(name)
                try data.write(to: url, options: .withoutOverwriting)
                #if os(macOS)
                var values = URLResourceValues()
                values.quarantineProperties = ["LSQuarantineType": "LSQuarantineTypeOtherDownload",
                                               "LSQuarantineAgentName": "Halo"]
                try url.setResourceValues(values)
                #endif
                return url
            }
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
    }

    func writeRDP(_ parts: [ClipboardPart]) -> Bool {
        if case .file = parts.first {
            guard let urls = try? stageFiles(parts), let directory = urls.first?.deletingLastPathComponent() else { return false }
            #if os(macOS)
            board.clearContents()
            guard board.writeObjects(urls as [NSURL]) else {
                try? FileManager.default.removeItem(at: directory)
                return false
            }
            #else
            IOSClipboard.publish(urls)
            #endif
            if let stagedFiles { try? FileManager.default.removeItem(at: stagedFiles) }
            stagedFiles = directory
            let generation = changeCount
            Task { @MainActor [weak self] in
                // Keep Finder's URLs alive for as long as this copy is active.
                while self?.stagedFiles == directory {
                    try? await Task.sleep(for: .seconds(30))
                    guard let self, self.stagedFiles == directory else { return }
                    if self.changeCount != generation {
                        try? FileManager.default.removeItem(at: directory)
                        self.stagedFiles = nil
                        return
                    }
                }
            }
            return true
        }
        var item: [String: Data] = [:]
        for part in parts {
            switch part {
            case .text(let text): item[UTType.utf8PlainText.identifier] = Data(text.utf8)
            case .html(let data):
                item[UTType.html.identifier] = RDPClipboard.nativeHTML(data).map { RDPClipboard.charset + $0 }
            case .rtf(let data): item[UTType.rtf.identifier] = data
            case .png(let data), .dib(let data), .dibV5(let data):
                guard item[UTType.png.identifier] == nil else { continue }
                let raw: Data?
                if case .png = part { raw = data } else { raw = RDPClipboard.bitmap(data) }
                if let raw, let image = RDPClipboard.image(raw) {
                    item[UTType.png.identifier] = RDPClipboard.encode(image, as: .png)
                }
            case .file: return false
            }
        }
        guard !item.isEmpty else { return false }
        #if os(macOS)
        let entry = NSPasteboardItem()
        for (type, bytes) in item { entry.setData(bytes, forType: .init(type)) }
        board.clearContents()
        return board.writeObjects([entry])
        #else
        UIPasteboard.general.items = [item]
        return true
        #endif
    }
}

#if os(iOS)
/// Read the providers authorized by the paste gesture. File representation
/// URLs expire when the completion handler returns, so read the bytes there.
@MainActor
enum IOSClipboard {
    static func publish(_ urls: [URL]) {
        UIPasteboard.general.itemProviders = fileProviders(urls)
    }

    static func fileProviders(_ urls: [URL]) -> [NSItemProvider] {
        urls.map { url in
            let provider = NSItemProvider()
            provider.suggestedName = url.lastPathComponent
            provider.preferredPresentationStyle = .attachment
            let type = UTType(filenameExtension: url.pathExtension) ?? .data
            provider.registerFileRepresentation(forTypeIdentifier: type.identifier, fileOptions: [], visibility: .all) { done in
                done(url, false, nil)
                return nil
            }
            return provider
        }
    }

    private static func file(_ provider: NSItemProvider, room: Int) async throws -> ClipboardPart {
        let name = provider.suggestedName
        guard let type = provider.registeredTypeIdentifiers.first(where: {
            $0 != UTType.fileURL.identifier && $0 != UTType.url.identifier && UTType($0)?.conforms(to: .data) == true
        }) else {
            // Never open a path merely because a provider returned its string.
            guard let url = await providedURL(provider), url.isFileURL,
                  url.startAccessingSecurityScopedResource() else { throw ClipboardError.files }
            defer { url.stopAccessingSecurityScopedResource() }
            guard let part = try RDPClipboard.files([url], limit: room).first else { throw ClipboardError.files }
            return part
        }
        return try await withCheckedThrowingContinuation { continuation in
            provider.loadFileRepresentation(forTypeIdentifier: type) { url, _ in
                do {
                    guard let url, case .file(let generated, let bytes) = try RDPClipboard.files([url], limit: room).first
                    else { throw ClipboardError.files }
                    var filename = name.flatMap { $0.isEmpty ? nil : $0 } ?? generated
                    if (filename as NSString).pathExtension.isEmpty, !url.pathExtension.isEmpty {
                        filename += "." + url.pathExtension
                    }
                    guard filename.utf8.count + bytes.count <= room else { throw ClipboardError.tooLarge }
                    continuation.resume(returning: .file(name: filename, data: bytes))
                } catch { continuation.resume(throwing: error) }
            }
        }
    }

    private static func providedURL(_ provider: NSItemProvider) async -> URL? {
        await withCheckedContinuation { continuation in
            provider.loadObject(ofClass: NSURL.self) { url, _ in
                continuation.resume(returning: url as? URL)
            }
        }
    }

    static func read(_ providers: [NSItemProvider]) async throws -> [ClipboardPart] {
        guard let first = providers.first, providers.count <= 64 else { throw ClipboardError.files }
        func isFile(_ provider: NSItemProvider) -> Bool {
            provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
                || provider.preferredPresentationStyle == .attachment
                || ![UTType.text, .rtf, .image, .url].contains(where: { provider.hasItemConformingToTypeIdentifier($0.identifier) })
        }
        if providers.count > 1 && providers.allSatisfy({ !isFile($0) && $0.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) }) {
            var strings: [String] = []
            var room = 1024 * 1024
            for provider in providers {
                guard let text = await bytes(.plainText, from: provider).flatMap({ String(data: $0, encoding: .utf8) }) else { throw ClipboardError.unsupported }
                room -= text.utf8.count + (strings.isEmpty ? 0 : 1)
                guard room >= 0 else { throw ClipboardError.tooLarge }
                strings.append(text)
            }
            return [.text(text: strings.joined(separator: "\n"))]
        }
        if providers.count > 1 || isFile(first) {
            var room = RDPClipboard.limit
            var files: [ClipboardPart] = []
            for provider in providers {
                let part = try await file(provider, room: room)
                if case .file(let name, let data) = part { room -= name.utf8.count + data.count }
                files.append(part)
            }
            return files
        }

        func bytes(_ type: UTType, from provider: NSItemProvider) async -> Data? {
            guard provider.hasItemConformingToTypeIdentifier(type.identifier) else { return nil }
            return await withCheckedContinuation { continuation in
                provider.loadDataRepresentation(forTypeIdentifier: type.identifier) { data, _ in
                    continuation.resume(returning: data)
                }
            }
        }
        var text = await bytes(.plainText, from: first).flatMap { String(data: $0, encoding: .utf8) }
        if text == nil, first.hasItemConformingToTypeIdentifier(UTType.url.identifier),
           let url = await providedURL(first), !url.isFileURL { text = url.absoluteString }
        let html = await bytes(.html, from: first)
        let rtf = await bytes(.rtf, from: first)
        let image = await bytes(.image, from: first).flatMap(RDPClipboard.image)
        let parts = try RDPClipboard.parts(text: text, html: html, rtf: rtf, image: image)
        guard !parts.isEmpty else { throw ClipboardError.unsupported }
        return parts
    }
}
#endif
