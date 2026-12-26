#if os(macOS)
import Security
import XCTest
@testable import Halo

final class WorkspaceStoreTests: XCTestCase {
    private struct Feed: WorkspaceFeed {
        var title: String
        var appID = "app"

        func loadWorkspace(address: String, username: String, password: String,
                           pinnedSha256: String?) async throws -> WorkspaceLoad {
            let app = WorkspaceApp(id: appID, title: title, desktop: false, rdpFile: Data(title.utf8),
                                   icon: nil, iconType: "png")
            return .loaded(publisher: title, certificateSha256: nil, apps: [app])
        }
    }

    @MainActor
    private final class Passwords: WorkspacePasswordStore {
        var items: [UUID: String] = [:]
        var deletions: [UUID] = []
        func save(_ password: String, for id: UUID) { items[id] = password }
        func load(_ id: UUID) -> String? { items[id] }
        func delete(_ id: UUID) {
            deletions.append(id)
            items[id] = nil
        }
    }

    @MainActor
    func testKeychainFallbackAndFailureOfBothWrites() async throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        var attempts: [Bool] = []
        let fallback = WorkspacePasswords { query in
            let protected = query[kSecUseDataProtectionKeychain as String] as? Bool == true
            attempts.append(protected)
            return protected ? errSecMissingEntitlement : errSecSuccess
        }
        try fallback.save("password", for: UUID())
        XCTAssertEqual(attempts, [true, false])

        let store = WorkspaceStore(dir: dir, passwords: WorkspacePasswords { _ in errSecAuthFailed })
        let error = await store.add(address: "rd.example", username: "user", password: "password",
                                    core: Feed(title: "App"))
        XCTAssertTrue(error?.contains("Keychain") == true)
        XCTAssertTrue(store.workspaces.isEmpty)
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: dir.path).isEmpty)
    }

    @MainActor
    func testFailedListWriteUndoesAddition() async throws {
        let files = FileManager.default
        let dir = files.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? files.removeItem(at: dir) }
        try files.createDirectory(at: dir.appending(path: "workspaces.json"), withIntermediateDirectories: true)
        let passwords = Passwords()
        let store = WorkspaceStore(dir: dir, passwords: passwords)
        let error = await store.add(address: "rd.example", username: "user", password: "password",
                                    core: Feed(title: "App"))
        XCTAssertNotNil(error)
        XCTAssertTrue(store.workspaces.isEmpty)
        XCTAssertTrue(passwords.items.isEmpty)
        XCTAssertEqual(passwords.deletions.count, 1)
        XCTAssertEqual(try files.contentsOfDirectory(atPath: dir.path), ["workspaces.json"])
    }

    @MainActor
    func testRefreshKeepsLegacyFilesUntilNewListIsPublished() async throws {
        let files = FileManager.default
        let dir = files.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? files.removeItem(at: dir) }
        let app = SavedApp(id: "app", title: "Old", desktop: false, rdpFile: "app.rdp")
        let old = SavedWorkspace(address: "rd.example", username: "user", name: "Old", apps: [app])
        let folder = dir.appending(path: old.id.uuidString)
        try files.createDirectory(at: folder, withIntermediateDirectories: true)
        let oldFile = folder.appending(path: "app.rdp")
        try Data("Old".utf8).write(to: oldFile)
        let list = dir.appending(path: "workspaces.json")
        let original = try JSONEncoder().encode([old])
        try original.write(to: list)
        let passwords = Passwords()
        passwords.save("password", for: old.id)
        let store = WorkspaceStore(dir: dir, passwords: passwords)

        // A file name longer than the filesystem permits fails while staging.
        await store.refresh(old.id, core: Feed(title: "New", appID: String(repeating: "x", count: 300)))
        XCTAssertNotNil(store.errors[old.id])
        XCTAssertEqual(try Data(contentsOf: list), original)
        XCTAssertEqual(try Data(contentsOf: oldFile), Data("Old".utf8))

        try files.removeItem(at: list)
        try files.createDirectory(at: list, withIntermediateDirectories: false)
        await store.refresh(old.id, core: Feed(title: "New"))
        XCTAssertNotNil(store.errors[old.id])
        XCTAssertEqual(store.workspaces, [old])
        XCTAssertEqual(try Data(contentsOf: oldFile), Data("Old".utf8))
        XCTAssertEqual(Set(try files.contentsOfDirectory(atPath: dir.path)), [old.id.uuidString, "workspaces.json"])
        store.remove(old.id)
        XCTAssertEqual(store.workspaces, [old])
        XCTAssertEqual(passwords.load(old.id), "password")

        try files.removeItem(at: list)
        await store.refresh(old.id, core: Feed(title: "New"))
        XCTAssertNil(store.errors[old.id])
        XCTAssertFalse(files.fileExists(atPath: folder.path))
        let reopened = WorkspaceStore(dir: dir, passwords: passwords)
        let updated = try XCTUnwrap(reopened.workspaces.first)
        XCTAssertEqual(updated.id, old.id)
        XCTAssertEqual(updated.name, "New")
        let newFile = dir.appending(path: try XCTUnwrap(updated.filesID).uuidString).appending(path: "app.rdp")
        XCTAssertEqual(try Data(contentsOf: newFile), Data("New".utf8))
    }
}
#endif
