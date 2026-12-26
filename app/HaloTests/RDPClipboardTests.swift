import XCTest
#if os(macOS)
import AppKit
#endif
import UniformTypeIdentifiers
@testable import Halo

final class RDPClipboardTests: XCTestCase {
    #if os(macOS)
    @MainActor
    func testNativePasteboardKeepsFormatsTogetherAndDefersFileReads() throws {
        let native = NSPasteboard.withUniqueName()
        defer { native.releaseGlobally() }
        let board = SystemPasteboard(board: native)
        let parts = try RDPClipboard.parts(text: "hello", html: Data("<strong>hello</strong>".utf8),
                                           rtf: Data("{\\rtf1 hello}".utf8), image: nil)
        XCTAssertTrue(board.writeRDP(parts))
        XCTAssertEqual(native.pasteboardItems?.count, 1)
        XCTAssertEqual(try board.readRDP(includeFiles: false), parts)

        native.setData(Data([0]), forType: .png)
        XCTAssertEqual(try board.readRDP(includeFiles: false), parts)

        let files: [ClipboardPart] = [.file(name: "hello.txt", data: Data("hello".utf8))]
        XCTAssertTrue(board.writeRDP(files))
        defer { if let directory = board.stagedFiles { try? FileManager.default.removeItem(at: directory) } }
        XCTAssertNil(try board.readRDP(includeFiles: false))
        XCTAssertEqual(try board.readRDP(includeFiles: true), files)

        let context = try XCTUnwrap(CGContext(data: nil, width: 2, height: 2, bitsPerComponent: 8,
            bytesPerRow: 8, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        let bmp = try XCTUnwrap(RDPClipboard.encode(try XCTUnwrap(context.makeImage()), as: .bmp))
        XCTAssertTrue(board.writeRDP([.png(data: Data([0])), .dib(data: Data(bmp.dropFirst(14)))]))
        XCTAssertNotNil(native.data(forType: .png))

        SecretPasteboard.copy("hidden", to: native)
        XCTAssertEqual(native.string(forType: .string), "hidden")
        XCTAssertNil(board.string)
        XCTAssertEqual(try board.readRDP(includeFiles: false), [])
        XCTAssertEqual(try board.readRDP(includeFiles: true), [])
    }
    #else
    @MainActor
    func testProviderBackedFilesRoundTrip() async throws {
        let files: [ClipboardPart] = [.file(name: "hello.txt", data: Data("hello".utf8)),
                                      .file(name: "data.bin", data: Data([1, 2, 3]))]
        let urls = try SystemPasteboard().stageFiles(files)
        defer { try? FileManager.default.removeItem(at: urls[0].deletingLastPathComponent()) }
        let result = try await IOSClipboard.read(IOSClipboard.fileProviders(urls))
        XCTAssertEqual(result, files)
    }
    #endif

    func testHTMLByteOffsetsAndTextFallback() throws {
        let html = Data("<b>你好 😀</b>".utf8), rtf = Data("{\\rtf1 hello}".utf8)
        let parts = try RDPClipboard.parts(text: "你好 😀", html: html, rtf: rtf, image: nil)
        XCTAssertEqual(parts.count, 3)
        XCTAssertEqual(parts.first, .text(text: "你好 😀"))
        guard case .html(let data) = parts[1] else { return XCTFail("Missing HTML") }
        XCTAssertEqual(RDPClipboard.nativeHTML(data), html)
        XCTAssertEqual(parts.last, .rtf(data: rtf))
        XCTAssertNil(RDPClipboard.nativeHTML(Data("StartFragment:-1\r\nEndFragment:10".utf8)))
    }

    func testImageHasPNGAndWindowsBitmapRepresentations() throws {
        let context = try XCTUnwrap(CGContext(data: nil, width: 5, height: 3, bitsPerComponent: 8,
            bytesPerRow: 20, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 5, height: 3))
        let parts = try RDPClipboard.parts(text: nil, html: nil, rtf: nil, image: context.makeImage())
        XCTAssertEqual(parts.count, 2)
        var png: Data?
        var bitmap: Data?
        for part in parts {
            switch part {
            case .png(let data): png = data
            case .dib(let data), .dibV5(let data): bitmap = try XCTUnwrap(RDPClipboard.bitmap(data))
            default: return XCTFail("Unexpected format")
            }
        }
        for raw in [try XCTUnwrap(png, "Missing PNG"), try XCTUnwrap(bitmap, "Missing DIB or DIBV5")] {
            let decoded = try XCTUnwrap(RDPClipboard.image(raw))
            XCTAssertEqual(decoded.width, 5)
            XCTAssertEqual(decoded.height, 3)
        }
        XCTAssertNil(RDPClipboard.bitmap(Data(repeating: 0, count: 40)))
    }

    @MainActor
    func testFileCopiesUseNewDirectoriesAndRejectPaths() throws {
        let board = SystemPasteboard()
        let parts: [ClipboardPart] = [.file(name: "first.txt", data: Data("hello".utf8)),
                                      .file(name: "empty", data: Data())]
        let urls = try board.stageFiles(parts)
        defer { try? FileManager.default.removeItem(at: urls[0].deletingLastPathComponent()) }
        XCTAssertEqual(try RDPClipboard.files(urls), parts)
        XCTAssertThrowsError(try board.stageFiles([.file(name: "../escape", data: Data())]))
        XCTAssertThrowsError(try board.stageFiles(parts + parts))
        XCTAssertThrowsError(try RDPClipboard.files([urls[0].deletingLastPathComponent()]))
    }
}
