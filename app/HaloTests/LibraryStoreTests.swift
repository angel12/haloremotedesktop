import XCTest
@testable import Halo

@MainActor
final class LibraryStoreTests: XCTestCase {
    private func unlockedLibrary() async throws -> (CoreStore, LibraryStore) {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
        let store = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        let library = try XCTUnwrap(store.library)
        return (store, library)
    }

    func testLibraryExistsOnlyWhileUnlocked() async throws {
        let (store, _) = try await unlockedLibrary()
        store.lock()
        XCTAssertNil(store.library)
    }

    func testCreateReorderAndParentForNew() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        _ = lib.newFolder(name: "B", parent: nil)
        _ = lib.newFolder(name: "C", parent: nil)
        var rows = lib.children(of: nil)
        XCTAssertEqual(rows.map(\.name), ["A", "B", "C"])
        lib.reorder(rows: rows, from: IndexSet(integer: 2), to: 0, parent: nil)
        rows = lib.children(of: nil)
        XCTAssertEqual(rows.map(\.name), ["C", "A", "B"])
        lib.selection = .node(a)
        XCTAssertEqual(lib.parentForNew(), a)
        let host = try XCTUnwrap(lib.newComputer(name: "db01", address: "10.99.4.21", protocols: [.ssh], parent: a))
        let hostRow = try XCTUnwrap(lib.row(host))
        XCTAssertEqual(hostRow.name, "db01")
        XCTAssertEqual(hostRow.kind, .host)
        lib.selection = .node(host)
        XCTAssertEqual(lib.parentForNew(), a, "a computer's parent receives new items")
    }

    func testTrashClearsSelectionAndRestores() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        lib.selection = .node(a)
        lib.trash([a])
        XCTAssertNil(lib.selection)
        XCTAssertEqual(lib.trash().map(\.name), ["A"])
        lib.restore([a])
        XCTAssertEqual(lib.children(of: nil).map(\.name), ["A"])
    }

    func testTrashClearsSelectionInsideTrashedFolder() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh], parent: a))
        lib.selection = .node(host)
        lib.trash([a])
        XCTAssertNil(lib.selection)
    }

    func testErrorsBecomeMessages() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertNil(lib.newFolder(name: "   ", parent: nil))
        XCTAssertNotNil(lib.message)
    }

    func testCredentialsRefreshAfterCreate() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertTrue(lib.createCredential(CredentialInput(
            name: "root-key", username: "root", domain: nil,
            secret: .password(password: "pw"))))
        XCTAssertEqual(lib.credentials.map(\.name), ["root-key"])
    }

    func testResetCredentialToInheritedUsesCredentialPath() async throws {
        let (_, lib) = try await unlockedLibrary()
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh], parent: nil))
        let target = Target.node(id: host)
        func credentialField() throws -> FieldModel {
            let model = try XCTUnwrap(lib.inspector(target))
            let fields = model.sections.flatMap(\.fields)
            return try XCTUnwrap(fields.first { if case .credential = $0.kind { true } else { false } })
        }
        lib.setCredential(target, choice: .prompt)
        XCTAssertNil(lib.message)
        XCTAssertTrue(try credentialField().overridden)
        lib.resetToInherited(target: target, field: try credentialField())
        XCTAssertNil(lib.message, "credential reset must not go through setField")
        XCTAssertFalse(try credentialField().overridden)
    }

    func testCredentialUsersIncludeTrashedHostsAndBlockDelete() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertTrue(lib.createCredential(CredentialInput(
            name: "k", username: "root", domain: nil, secret: .password(password: "pw"))))
        let cred = try XCTUnwrap(lib.credentials.first)
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh], parent: nil))
        lib.setCredential(.node(id: host), choice: .saved(id: cred.id))
        XCTAssertEqual(lib.credentialUsers(cred.id).map(\.id), [host])
        XCTAssertEqual(lib.credentialUsers(cred.id).first?.deleted, false)
        lib.trash([host])
        let users = lib.credentialUsers(cred.id)
        XCTAssertEqual(users.map(\.id), [host])
        XCTAssertEqual(users.first?.deleted, true)
        XCTAssertFalse(lib.deleteCredential(id: cred.id))
        XCTAssertTrue(try XCTUnwrap(lib.message).contains("empty the Trash"))
    }
}
