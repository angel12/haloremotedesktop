import XCTest
@testable import Halo

@MainActor
final class LibraryStoreTests: XCTestCase {
    private func unlockedLibrary() async throws -> (AppStore, LibraryStore) {
        let store = try await TestVault.unlockedStore()
        let library = try XCTUnwrap(store.library)
        return (store, library)
    }

    func testPublicKeyLoadingYieldsMainActorAndRejectsStaleResults() async throws {
        for invalidation in 0..<3 {
            let (store, library) = try await unlockedLibrary()
            let started = expectation(description: "background derivation started")
            let release = DispatchSemaphore(value: 0)
            let task = Task {
                try await library.sshPublicKey("test", load: {
                    XCTAssertFalse(Thread.isMainThread)
                    started.fulfill()
                    XCTAssertEqual(release.wait(timeout: .now() + 5), .success,
                                   "main actor could not invalidate a running derivation")
                    return SshPublicKeyInfo(line: "public", fingerprint: "fingerprint", keyType: "ssh-ed25519")
                })
            }
            await fulfillment(of: [started], timeout: 3)
            // This main-actor code executes while derivation remains blocked.
            switch invalidation {
            case 0: library.apply(ChangeSet(nodes: [], structure: false, credentials: true, vault: false))
            case 1: store.lock()
            default: task.cancel()
            }
            release.signal()
            do {
                _ = try await task.value
                XCTFail("stale/cancelled public key was published")
            } catch is CancellationError {
                // Expected: no stale value reaches PublicKeySection.
            }
        }
    }

    func testPublicKeyAsyncCallerLoadsRealKeyAndPropagatesErrors() async throws {
        let (_, library) = try await unlockedLibrary()
        let id = try XCTUnwrap(library.generateSshKey(name: "test", username: "user"))
        let info = try await library.sshPublicKey(id)
        XCTAssertTrue(info.line.hasPrefix("ssh-ed25519 "))
        do {
            _ = try await library.sshPublicKey("invalid")
            XCTFail("expected invalid credential error")
        } catch {
            XCTAssertFalse(error is CancellationError)
        }
    }

    /// A Proxmox connection's guest is chosen and cleared through the library;
    /// without a token the picker is told so before anything is sent.
    func testAProxmoxGuestIsChosenAndListingNeedsAToken() async throws {
        let (_, library) = try await unlockedLibrary()
        let id = try XCTUnwrap(library.newComputer(name: "pve", address: "127.0.0.1", protocols: [.proxmox],
                                                  parent: nil))
        let endpoint = try XCTUnwrap(library.row(id)?.endpoints.first?.id)
        XCTAssertNil(library.proxmoxGuest(host: id, endpoint: endpoint))
        let web = ProxmoxGuestRecord(node: "pve2", vmid: 104, kind: .qemu, name: "web-01")
        XCTAssertTrue(library.setProxmoxGuest(host: id, endpoint: endpoint, guest: web))
        XCTAssertEqual(library.proxmoxGuest(host: id, endpoint: endpoint), web)
        XCTAssertFalse(library.setProxmoxGuest(host: id, endpoint: endpoint,
                                               guest: ProxmoxGuestRecord(node: " ", vmid: 1, kind: .qemu, name: nil)))
        XCTAssertEqual(library.message, "Choose a guest.")
        XCTAssertTrue(library.setProxmoxGuest(host: id, endpoint: endpoint, guest: nil))
        XCTAssertNil(library.proxmoxGuest(host: id, endpoint: endpoint))

        let picker = GuestPickerModel(endpointId: endpoint)
        await picker.load(library)
        XCTAssertEqual(picker.phase, .failed(.NoGuestToken))
        XCTAssertFalse(library.trustProxmoxCertificate(endpoint: endpoint, sha256: "AB"),
                       "nothing was seen to trust")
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

    /// Rust marks only the trashed folder; its children are hidden, not marked.
    func testHostInsideTrashedFolderIsNotLive() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertTrue(lib.createCredential(CredentialInput(
            name: "k", username: "root", domain: nil, secret: .password(password: "pw"))))
        let cred = try XCTUnwrap(lib.credentials.first)
        let folder = try XCTUnwrap(lib.newFolder(name: "Prod", parent: nil))
        let host = try XCTUnwrap(lib.newComputer(name: "db01", address: "10.99.4.21", protocols: [.ssh], parent: folder))
        lib.setCredential(.node(id: host), choice: .saved(id: cred.id))
        XCTAssertNotNil(lib.row(host))
        XCTAssertTrue(lib.isLive(host))
        XCTAssertEqual(lib.credentialUsage(cred.id).map(\.inTrash), [false])
        lib.trash([folder])
        XCTAssertNil(lib.row(host), "a host inside a trashed folder isn't live")
        XCTAssertFalse(lib.isLive(host))
        let usage = lib.credentialUsage(cred.id)
        XCTAssertEqual(usage.map(\.row.id), [host])
        XCTAssertEqual(usage.map(\.inTrash), [true], "Used by marks it (in Trash)")
    }

    func testRenameAndMoveReportSuccess() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        let b = try XCTUnwrap(lib.newFolder(name: "B", parent: nil))
        XCTAssertTrue(lib.rename(a, to: "A2"))
        XCTAssertFalse(lib.rename(a, to: "   "))
        XCTAssertNotNil(lib.message)
        XCTAssertTrue(lib.move([b], into: a))
        XCTAssertFalse(lib.move([a], into: b), "a folder can't move into its own child")
        XCTAssertEqual(lib.children(of: a).map(\.name), ["B"])
    }

    func testDeferredSelectionCannotOverrideTrashAnotherSelectionOrLock() async throws {
        let (store, lib) = try await unlockedLibrary()
        let trashed = try XCTUnwrap(lib.newFolder(name: "Trash me", parent: nil))
        lib.trash([trashed])
        await Task.yield()
        XCTAssertNil(lib.selection)

        let first = try XCTUnwrap(lib.newFolder(name: "First", parent: nil))
        let second = try XCTUnwrap(lib.newFolder(name: "Second", parent: nil))
        await Task.yield()
        XCTAssertEqual(lib.selection, .node(second))
        _ = lib.newFolder(name: "Third", parent: nil)
        lib.selection = .node(first)
        await Task.yield()
        XCTAssertEqual(lib.selection, .node(first))

        _ = lib.newFolder(name: "Fourth", parent: nil)
        store.lock()
        await Task.yield()
        XCTAssertNil(lib.workspace.selection)
    }

    func testNewItemsAreSelectedAndParentExpanded() async throws {
        let (_, lib) = try await unlockedLibrary()
        let a = try XCTUnwrap(lib.newFolder(name: "A", parent: nil))
        await Task.yield()
        XCTAssertEqual(lib.selection, .node(a))
        let b = try XCTUnwrap(lib.newFolder(name: "B", parent: a))
        await Task.yield()
        XCTAssertEqual(lib.selection, .node(b))
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh], parent: b))
        await Task.yield()
        XCTAssertEqual(lib.selection, .node(host))
        XCTAssertTrue(lib.expandedFolders.isSuperset(of: [a, b]), "the new item's folders open")
        // The iPhone list uses the selection as "the folder on screen"; it keeps it.
        lib.workspace.selectsNewItems = false
        lib.selection = .folder(a)
        _ = lib.newFolder(name: "C", parent: a)
        await Task.yield()
        XCTAssertEqual(lib.selection, .folder(a))
    }

    func testTrashSelectionMovesTheSelectedNode() async throws {
        let (_, lib) = try await unlockedLibrary()
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh, .rdp], parent: nil))
        let endpoint = try XCTUnwrap(lib.row(host)?.endpoints.first?.id)
        lib.selection = .endpoint(host: host, endpoint: endpoint)
        lib.trashSelection()
        XCTAssertNotNil(lib.row(host), "a selected connection isn't a node to trash")
        lib.selection = .node(host)
        lib.trashSelection()
        XCTAssertNil(lib.row(host))
        XCTAssertNil(lib.selection)
    }

    func testEffectiveCredentialNameForAConnection() async throws {
        let (_, lib) = try await unlockedLibrary()
        XCTAssertTrue(lib.createCredential(CredentialInput(
            name: "root-key", username: "root", domain: nil, secret: .password(password: "pw"))))
        let cred = try XCTUnwrap(lib.credentials.first)
        let folder = try XCTUnwrap(lib.newFolder(name: "Prod", parent: nil))
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh], parent: folder))
        let endpoint = try XCTUnwrap(lib.row(host)?.endpoints.first?.id)
        XCTAssertEqual(lib.effectiveCredential(host: host, endpoint: endpoint), "Ask when connecting")
        lib.setCredential(.node(id: folder), choice: .saved(id: cred.id))
        XCTAssertEqual(lib.effectiveCredential(host: host, endpoint: endpoint), "root-key", "inherited from Prod")
        lib.setCredential(.endpoint(host: host, endpoint: endpoint), choice: .noCredential)
        XCTAssertEqual(lib.effectiveCredential(host: host, endpoint: endpoint), "No credential")
    }

    func testFailedRemoveEndpointKeepsSelection() async throws {
        let (_, lib) = try await unlockedLibrary()
        let host = try XCTUnwrap(lib.newComputer(name: "h", address: "h.local", protocols: [.ssh], parent: nil))
        let missing = UUID().uuidString
        lib.selection = .endpoint(host: host, endpoint: missing)
        lib.removeEndpoint(host: host, endpoint: missing)
        XCTAssertNotNil(lib.message)
        XCTAssertEqual(lib.selection, .endpoint(host: host, endpoint: missing))
    }

    func testSearchIgnoresSurroundingSpaces() async throws {
        let (_, lib) = try await unlockedLibrary()
        _ = lib.newComputer(name: "db01", address: "10.99.4.21", protocols: [.ssh], parent: nil)
        lib.searchText = "  10.99.4  "
        XCTAssertEqual(lib.searchHits().map(\.row.name), ["db01"])
    }

    /// One selection, search and sheet for every vault's library.
    func testLibrariesShareOneSelectionSearchAndSheet() async throws {
        let store = try await TestVault.unlockedStore()
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let halo = try XCTUnwrap(store.vaults.first?.library)
        let other = try XCTUnwrap(work.library)
        let a = try XCTUnwrap(halo.newFolder(name: "A", parent: nil))
        let b = try XCTUnwrap(other.newFolder(name: "B", parent: nil))
        halo.selection = .node(a)
        XCTAssertNil(other.selection)
        XCTAssertEqual(store.workspace.selection, VaultItem(vault: halo.vaultId, item: .node(a)))
        XCTAssertTrue(store.library === halo)
        other.selection = .node(b)
        XCTAssertNil(halo.selection)
        XCTAssertTrue(store.library === other, "the focused vault follows the selection")
        halo.selection = nil
        XCTAssertEqual(other.selection, .node(b), "clearing another vault's selection leaves this one")
        halo.searchText = "x"
        XCTAssertEqual(other.searchText, "x")
        other.sheet = .credentials
        XCTAssertNil(halo.sheet)
        XCTAssertFalse(store.canCreateItems, "a sheet is up")
        other.sheet = nil
        XCTAssertTrue(store.canCreateItems)
    }

    func testDraggedNodesCarryTheirVault() {
        let node = UUID().uuidString
        let drag = NodeDrag(vault: "v1", node: node)
        XCTAssertEqual(NodeDrag.parse([drag.payload, "plain text", "halo-node:v1:not-a-uuid"]), [drag])
    }

    /// A vault's sheet and selection go when its library does: nothing can act on a
    /// locked vault, or be hosted in another vault's library.
    func testLockingAVaultDropsItsSheetAndSelection() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let halo = try XCTUnwrap(store.vaults.first)
        let b = try XCTUnwrap(work.library?.newFolder(name: "B", parent: nil))
        work.library?.selection = .node(b)
        work.library?.sheet = .rename(id: b, name: "B")
        work.lock()
        XCTAssertNil(store.workspace.sheet)
        XCTAssertNil(store.workspace.selection)
        XCTAssertNil(store.openSheet)

        // Another vault's sheet survives this one locking.
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        let a = try XCTUnwrap(halo.library?.newFolder(name: "A", parent: nil))
        await Task.yield()
        halo.library?.selection = .node(a)
        halo.library?.sheet = .settings
        work.lock()
        XCTAssertEqual(store.workspace.sheet?.vault, halo.id)
        XCTAssertEqual(store.workspace.selection, VaultItem(vault: halo.id, item: .node(a)))
        XCTAssertEqual(store.openSheet?.vault, halo.id)

        // Lock all, then unlock only Work: Halo's sheet doesn't come back in Work.
        work.library?.sheet = nil
        let ok2 = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok2)
        halo.library?.sheet = .settings
        store.lock()
        _ = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertNil(store.workspace.sheet)
        XCTAssertNil(store.openSheet)
    }

    /// iPhone: no vault's new items take the selection ("the folder on screen").
    func testNoLibrarySelectsNewItemsWhenTheWorkspaceSaysNot() async throws {
        let store = try await TestVault.unlockedStore()
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let other = try XCTUnwrap(work.library)
        store.workspace.selectsNewItems = false
        let f = try XCTUnwrap(other.newFolder(name: "F", parent: nil))
        other.selection = .folder(f)
        _ = other.newFolder(name: "X", parent: f)
        await Task.yield()
        XCTAssertEqual(other.selection, .folder(f))
    }
}

@MainActor
final class ScreenLayoutTests: XCTestCase {
    func testTheLayoutIsKeptForTheNextLaunch() throws {
        let file = FileManager.default.temporaryDirectory.appending(path: "layout-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: file) }
        let first = Workspace(layoutFile: file)
        first.collapsed = ["vault-a", "workspace:w", "favorites:vault-b"]
        first.expandedFolders["vault-a"] = ["folder-1"]
        first.inspectorHidden = true

        let next = Workspace(layoutFile: file)
        XCTAssertEqual(next.collapsed, ["vault-a", "workspace:w", "favorites:vault-b"])
        XCTAssertEqual(next.expandedFolders, ["vault-a": ["folder-1"]])
        XCTAssertTrue(next.inspectorHidden)
        XCTAssertFalse(Workspace().inspectorHidden, "without a file nothing is kept")
    }

    func testAnOlderOrUnreadableFileStartsFromTheDefaults() throws {
        let file = FileManager.default.temporaryDirectory.appending(path: "layout-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: file) }
        try Data(#"{"collapsed":["v"]}"#.utf8).write(to: file)
        let older = Workspace(layoutFile: file)
        XCTAssertEqual(older.collapsed, ["v"])
        XCTAssertFalse(older.inspectorHidden)
        try Data("not json".utf8).write(to: file)
        XCTAssertEqual(Workspace(layoutFile: file).collapsed, [])
    }
}
