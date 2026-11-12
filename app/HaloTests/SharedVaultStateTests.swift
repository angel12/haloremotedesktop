import XCTest
@testable import Halo

/// Slice 3 / P4 task 1: the bridge's new callbacks, a vault's role and its banners.
@MainActor
final class SharedVaultStateTests: XCTestCase {
    private func info(rotationDue: Bool = false, rotating: Bool = false,
                      role: MemberRole = .manager) -> MembersInfo {
        MembersInfo(members: [], myRole: role, rotationDue: rotationDue, rotating: rotating)
    }

    private func localVault() async throws -> VaultStore {
        let store = try await TestVault.unlockedStore()
        return try XCTUnwrap(store.vaults.first)
    }

    // MARK: Bridge

    func testTheBridgeForwardsTheFiveSharedVaultCallbacks() {
        let members = expectation(description: "members")
        let rotation = expectation(description: "rotation")
        let trust = expectation(description: "trust")
        let forbidden = expectation(description: "forbidden")
        let adminRemoved = expectation(description: "admin removed")
        let bridge = ServerBridge(
            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
            onMembers: { entry in
                XCTAssertEqual(entry, "e1")
                members.fulfill()
            },
            onRotation: { entry, done, total in
                XCTAssertEqual([entry, "\(done)/\(total)"], ["e1", "2/5"])
                rotation.fulfill()
            },
            onTrustProblem: { _, problem in
                XCTAssertEqual(problem, .keyChanged(username: "bob"))
                trust.fulfill()
            },
            onForbidden: { entry, record in
                XCTAssertEqual([entry, record], ["e1", "r1"])
                forbidden.fulfill()
            },
            onAdminRemoved: { entry, names in
                XCTAssertEqual([entry] + names, ["e1", "bob"])
                adminRemoved.fulfill()
            })
        bridge.membersChanged(entryId: "e1")
        bridge.rotationProgress(entryId: "e1", done: 2, total: 5)
        bridge.vaultTrustProblem(entryId: "e1", problem: .keyChanged(username: "bob"))
        bridge.recordForbidden(entryId: "e1", recordId: "r1")
        bridge.membersRemovedByAdmin(entryId: "e1", usernames: ["bob"])
        wait(for: [members, rotation, trust, forbidden, adminRemoved], timeout: 5)
    }

    func testTheBridgeForwardsTheFourGroupCallbacks() {
        let rules = expectation(description: "rules")
        let progress = expectation(description: "progress")
        let refused = expectation(description: "refused")
        let left = expectation(description: "left")
        let bridge = ServerBridge(
            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
            onGroupRulesRemoved: { entry, names in
                XCTAssertEqual([entry] + names, ["e1", "ops", "dev"])
                rules.fulfill()
            },
            onGroupGrantsProgress: { entry, adding, sequence in
                XCTAssertEqual([entry, "\(adding)", "\(sequence)"], ["e1", "3", "1"])
                progress.fulfill()
            },
            onGroupGrantRefused: { entry, username, reason in
                XCTAssertEqual([entry, username, reason], ["e1", "dana", "No."])
                refused.fulfill()
            },
            onLeftGroups: { entry, names in
                XCTAssertEqual([entry] + names, ["e1", "a", "b"])
                left.fulfill()
            })
        bridge.groupRulesRemovedByAdmin(entryId: "e1", groupNames: ["ops", "dev"])
        bridge.groupGrantsProgress(entryId: "e1", adding: 3)
        bridge.groupGrantRefused(entryId: "e1", username: "dana", reason: "No.")
        bridge.membersLeftGroups(entryId: "e1", usernames: ["a", "b"])
        wait(for: [rules, progress, refused, left], timeout: 5)
    }

    // MARK: Directory group notices

    func testGroupGrantProgressShowsAQuietBannerAndZeroClearsIt() async throws {
        let vault = try await localVault()
        vault.groupGrantsProgress(adding: 3)
        XCTAssertEqual(vault.sharedNotices, [.addingFromGroups(count: 3)])
        XCTAssertEqual(vault.sharedNotices.first?.title, "Adding 3 members from groups…")
        XCTAssertEqual(vault.sharedNotices.first?.isDismissible, false)
        XCTAssertEqual(vault.sharedNotices.first?.isBlocking, false)
        vault.groupGrantsProgress(adding: 1)
        XCTAssertEqual(vault.sharedNotices.first?.title, "Adding 1 member from groups…")
        vault.groupGrantsProgress(adding: 0)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testLockingOrSigningOutClearsTheAddingBanner() async throws {
        let vault = try await localVault()
        vault.groupGrantsProgress(adding: 2)
        vault.lock()
        XCTAssertTrue(vault.sharedNotices.isEmpty, "an interrupted pass leaves no banner")
    }

    func testAnOlderProgressUpdateIsIgnored() async throws {
        let vault = try await localVault()
        vault.groupGrantsProgress(adding: 0, sequence: 5)
        vault.groupGrantsProgress(adding: 3, sequence: 4)
        XCTAssertTrue(vault.sharedNotices.isEmpty, "the late 3 arrived after the 0 that followed it")
        vault.groupGrantsProgress(adding: 2, sequence: 6)
        XCTAssertEqual(vault.sharedNotices, [.addingFromGroups(count: 2)])
        vault.clearGroupGrantsProgress()
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testTheBridgeNumbersProgressCallsInOrder() {
        let seen = Mutex()
        let bridge = ServerBridge(
            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
            onGroupGrantsProgress: { _, _, sequence in seen.add(sequence) })
        for n in 0..<3 { bridge.groupGrantsProgress(entryId: "e1", adding: UInt32(n)) }
        XCTAssertEqual(seen.values, [1, 2, 3])
    }

    func testOnlyTheNewestGroupNoticesAreKept() async throws {
        let vault = try await localVault()
        for n in 0..<(VaultStore.groupNoticeLimit + 3) { vault.groupGrantRefused(username: "u\(n)", reason: "No.") }
        XCTAssertEqual(vault.groupNotices.count, VaultStore.groupNoticeLimit)
        XCTAssertEqual(vault.groupNotices.first?.title, "u3: No.")
    }

    func testARefusedGrantReloadsTheMembers() async throws {
        let store = try await TestVault.unlockedStore()
        let vault = try XCTUnwrap(store.vaults.first)
        let fetched = Mutex()
        await store.noteGroupGrantRefused(vault, username: "dana", reason: "No.") {
            fetched.add(1)
            return self.info(rotationDue: true)
        }
        XCTAssertEqual(fetched.values, [1])
        XCTAssertTrue(vault.sharedNotices.map(\.title).contains("dana: No."))
        XCTAssertTrue(vault.sharedNotices.contains(.rotationPending), "the refreshed list was applied")
    }

    func testARefusedGroupGrantIsADismissibleNoticeWithTheNameAndReason() async throws {
        let vault = try await localVault()
        vault.groupGrantRefused(username: "dana", reason: "That person's key changed.")
        vault.groupGrantRefused(username: "dana", reason: "That person's key changed.")
        vault.groupGrantRefused(username: "", reason: "...and 2 more group grants were refused.")
        let notices = vault.sharedNotices
        XCTAssertEqual(notices.map(\.title), ["dana: That person's key changed.",
                                              "...and 2 more group grants were refused."])
        XCTAssertTrue(notices.allSatisfy(\.isDismissible))
        XCTAssertEqual(Set(notices.map(\.identifier)).count, 2)
        vault.dismiss(notices[0])
        XCTAssertEqual(vault.sharedNotices.map(\.title), ["...and 2 more group grants were refused."])
    }

    func testMembersWhoLeftTheirGroupsAreOneNoticePerCall() async throws {
        let vault = try await localVault()
        vault.membersLeftGroups(["ann", "bob"])
        vault.membersLeftGroups(["cy"])
        vault.membersLeftGroups([])
        XCTAssertEqual(vault.sharedNotices.map(\.title), [
            "ann, bob no longer have access through their groups.",
            "cy no longer has access through their groups."])
        vault.dismiss(vault.sharedNotices[0])
        XCTAssertEqual(vault.sharedNotices.count, 1)
    }

    func testRulesRemovedByAnAdministratorAreANotice() async throws {
        let vault = try await localVault()
        vault.groupRulesRemovedByAdmin(["halo-ops", "halo-dev"])
        let notice = try XCTUnwrap(vault.sharedNotices.first)
        XCTAssertEqual(notice.title, "An administrator removed the group rules for halo-ops, halo-dev.")
        XCTAssertTrue(notice.isDismissible)
        vault.dismiss(notice)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    // MARK: Access

    func testAVaultWithoutARoleIsFullyEditable() async throws {
        let vault = try await localVault()
        XCTAssertNil(vault.access)
        XCTAssertTrue(vault.canEdit)
        let library = try XCTUnwrap(vault.library)
        XCTAssertTrue(library.canEdit)
        XCTAssertTrue(library.canCreateCredentials)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testAViewerCannotEditOrCreateItems() async throws {
        let store = try await TestVault.unlockedStore()
        let library = try XCTUnwrap(store.library)
        XCTAssertTrue(store.canCreateItems)
        library.access = VaultAccess(role: .viewer, scope: .none, canEdit: false, canCreateCredentials: false,
                                     canManage: false)
        XCTAssertFalse(library.canEdit)
        XCTAssertFalse(library.canCreateCredentials)
        XCTAssertFalse(store.canCreateItems)
    }

    func testAnEditorWithSelectedScopeEditsButCreatesNoCredentials() async throws {
        let vault = try await localVault()
        let library = try XCTUnwrap(vault.library)
        library.access = VaultAccess(role: .editor, scope: .selected(credentialIds: ["c1"]), canEdit: true,
                                     canCreateCredentials: false, canManage: false)
        XCTAssertTrue(library.canEdit)
        XCTAssertFalse(library.canCreateCredentials)
    }

    func testOnlyAMemberWithEveryCredentialDeletesOneAndOnlyAManagerManages() async throws {
        let vault = try await localVault()
        XCTAssertTrue(vault.canManage, "a vault with no role is the owner's")
        let library = try XCTUnwrap(vault.library)
        XCTAssertTrue(library.createCredential(CredentialInput(
            name: "db", username: "root", domain: nil, secret: .password(password: "pw"))))
        let id = try XCTUnwrap(library.credentials.first { $0.name == "db" }).id
        library.access = VaultAccess(role: .editor, scope: .selected(credentialIds: [id]), canEdit: true,
                                     canCreateCredentials: false, canManage: false)
        XCTAssertFalse(library.canManage)
        XCTAssertFalse(library.deleteCredential(id: id))
        XCTAssertEqual(library.message, "Your role doesn't allow this.")
        XCTAssertEqual(library.credentials.map(\.name), ["db"])
        library.access = VaultAccess(role: .editor, scope: .all, canEdit: true, canCreateCredentials: true,
                                     canManage: false)
        XCTAssertFalse(library.canManage)
        XCTAssertTrue(library.deleteCredential(id: id))
        XCTAssertTrue(library.credentials.isEmpty)
    }

    func testARemovalSignedOnTheAdministratorsWordIsANoticeUntilDismissed() async throws {
        let vault = try await localVault()
        vault.membersRemovedByAdmin(["bob", "cy"])
        vault.membersRemovedByAdmin(["bob"])
        XCTAssertEqual(vault.sharedNotices, [.removedByAdmin(username: "bob"), .removedByAdmin(username: "cy")])
        let bob = try XCTUnwrap(vault.sharedNotices.first)
        XCTAssertEqual(bob.title, "bob was removed by the server administrator")
        XCTAssertEqual(bob.identifier, "removedByAdmin-bob")
        XCTAssertTrue(bob.isDismissible)
        XCTAssertFalse(bob.isBlocking)
        vault.dismiss(bob)
        XCTAssertEqual(vault.sharedNotices, [.removedByAdmin(username: "cy")])
    }

    func testViewerReorderAndTrashAreRefused() async throws {
        let vault = try await localVault()
        let library = try XCTUnwrap(vault.library)
        let folder = try XCTUnwrap(library.newFolder(name: "F", parent: nil))
        library.access = VaultAccess(role: .viewer, scope: .none, canEdit: false, canCreateCredentials: false,
                                     canManage: false)
        library.selection = .folder(folder)
        library.trashSelection()
        XCTAssertEqual(library.children(of: nil).map(\.name), ["F"])
    }

    func testEveryViewerMutationIsRefusedBeforeItReachesTheCore() async throws {
        let vault = try await localVault()
        let library = try XCTUnwrap(vault.library)
        let folder = try XCTUnwrap(library.newFolder(name: "F", parent: nil))
        let host = try XCTUnwrap(library.newComputer(name: "H", address: "10.0.0.1", protocols: [.ssh], parent: nil))
        let endpoint = try XCTUnwrap(library.row(host)?.endpoints.first).id
        library.trash([host])
        library.access = VaultAccess(role: .viewer, scope: .none, canEdit: false, canCreateCredentials: false,
                                     canManage: false)
        let tree = library.children(of: nil).map(\.name)
        let trashed = library.trash().map(\.name)
        let refused = "Your role doesn't allow this."

        func check(_ what: String, _ attempt: () -> Void, file: StaticString = #filePath, line: UInt = #line) {
            library.message = nil
            let before = library.revision
            attempt()
            XCTAssertEqual(library.message, refused, what, file: file, line: line)
            XCTAssertEqual(library.revision, before, "\(what) changed nothing", file: file, line: line)
        }
        check("newFolder") { XCTAssertNil(library.newFolder(name: "X", parent: nil)) }
        check("newComputer") {
            XCTAssertNil(library.newComputer(name: "X", address: "a", protocols: [.ssh], parent: nil))
        }
        check("rename") { XCTAssertFalse(library.rename(folder, to: "Y")) }
        check("move") { XCTAssertFalse(library.move([host], into: folder)) }
        check("favorite") { library.setFavorite([folder], true) }
        check("trash") { library.trash([folder]) }
        check("restore") { library.restore([host]) }
        check("emptyTrash") { library.emptyTrash() }
        check("addEndpoint") { library.addEndpoint(host: host, protocol: .vnc) }
        check("removeEndpoint") { library.removeEndpoint(host: host, endpoint: endpoint) }
        check("makeDefault") { library.makeDefault(host: host, endpoint: endpoint) }
        check("setField") { library.setField(.node(id: host), key: "address", input: .inherit) }
        check("setCredential") { library.setCredential(.node(id: host), choice: .inherit) }
        check("setProxmoxGuest") { XCTAssertFalse(library.setProxmoxGuest(host: host, endpoint: endpoint, guest: nil)) }
        check("trustProxmoxCertificate") {
            XCTAssertFalse(library.trustProxmoxCertificate(endpoint: endpoint, sha256: "00"))
        }
        XCTAssertEqual(library.children(of: nil).map(\.name), tree)
        XCTAssertEqual(library.trash().map(\.name), trashed)
    }

    func testAMembersChangeReloadsRotationState() async throws {
        let vault = try await localVault()
        vault.membersChanged(info: info(rotationDue: true))
        XCTAssertEqual(vault.sharedNotices, [.rotationPending])
        vault.membersChanged(info: info(rotationDue: true, role: .editor))
        XCTAssertTrue(vault.sharedNotices.isEmpty, "only Managers see Key rotation pending")
        vault.membersChanged(info: info(rotationDue: false))
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    // MARK: Banners

    func testARotationShowsProgressUntilTheMembersChange() async throws {
        let vault = try await localVault()
        vault.rotationProgress(done: 0, total: 0)
        XCTAssertEqual(vault.sharedNotices.first?.title, "Updating keys for \(vault.name)…")
        guard case .updatingKeys(_, let counting)? = vault.sharedNotices.first else { return XCTFail("no banner") }
        XCTAssertNil(counting.fraction)
        vault.rotationProgress(done: 3, total: 4)
        guard case .updatingKeys(_, let progress)? = vault.sharedNotices.first else { return XCTFail("no banner") }
        XCTAssertEqual(progress.fraction, 0.75)
        vault.membersChanged(info: info(rotationDue: true))
        XCTAssertEqual(vault.sharedNotices, [.rotationPending], "the rotation ended; it is still due")
    }

    private func changedMember() -> MemberInfo {
        MemberInfo(userId: "u2", username: "bob", role: .viewer, scope: .none, trust: .keyChanged,
                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: false, viaGroups: [])
    }

    func testAKeyChangedBannerStaysWhileAMemberStillShowsIt() async throws {
        let vault = try await localVault()
        vault.report(.keyChanged(username: "bob"))
        let notice = try XCTUnwrap(vault.sharedNotices.first)
        XCTAssertEqual(notice.title, "bob's key changed")
        XCTAssertTrue(notice.isBlocking)
        vault.membersChanged(info: nil)
        XCTAssertFalse(vault.sharedNotices.isEmpty, "a failed list read doesn't clear it")
        vault.membersChanged(info: MembersInfo(members: [changedMember()], myRole: .manager, rotationDue: false,
                                               rotating: false))
        XCTAssertFalse(vault.sharedNotices.isEmpty, "a successful list that still shows the change doesn't either")
        vault.membersChanged(info: MembersInfo(members: [changedMember()], myRole: .manager, rotationDue: false,
                                               rotating: false), afterVerifiedRefetch: true)
        XCTAssertFalse(vault.sharedNotices.isEmpty, "not even after Rust's refetch, while the pin shows it")
        vault.membersChanged(info: info())
        XCTAssertTrue(vault.sharedNotices.isEmpty, "they were removed: nobody's key is changed")
    }

    func testAMismatchClearsOnlyAfterAVerifiedRefetch() async throws {
        let vault = try await localVault()
        vault.report(.keysMismatch)
        vault.membersChanged(info: info())
        XCTAssertEqual(vault.sharedNotices.count, 1, "list() proves nothing about the keys")
        vault.membersChanged(info: nil, afterVerifiedRefetch: true)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
        vault.report(.logMismatch)
        vault.membersChanged(info: info())
        XCTAssertEqual(vault.sharedNotices.count, 1)
        vault.membersChanged(info: info(), afterVerifiedRefetch: true)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testTheRotationBannerClearsWhenNothingIsRotatingOrTheListIsUnreadable() async throws {
        let vault = try await localVault()
        vault.rotationProgress(done: 1, total: 4)
        vault.membersChanged(info: info(rotating: true))
        XCTAssertEqual(vault.sharedNotices.count, 1, "still rotating")
        vault.membersChanged(info: nil)
        XCTAssertTrue(vault.sharedNotices.isEmpty, "an unreadable list must not leave it stuck")
        vault.rotationProgress(done: 4, total: 4)
        vault.membersChanged(info: info(rotating: false))
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testASlowEarlierMemberListCannotUndoALaterOne() async throws {
        let store = try await TestVault.unlockedStore()
        let vault = try XCTUnwrap(store.vaults.first)
        let late = info(rotationDue: true)
        let current = info(rotationDue: false)
        let first = Task {
            await store.refreshMembers(of: vault) {
                try? await Task.sleep(for: .milliseconds(300))
                return late
            }
        }
        try await Task.sleep(for: .milliseconds(50))
        await store.refreshMembers(of: vault) { current }
        XCTAssertFalse(vault.rotationDue)
        await first.value
        XCTAssertFalse(vault.rotationDue, "the slow first answer was dropped")
    }

    func testAnEventsVerifiedRefetchSurvivesBeingOvertaken() async throws {
        let store = try await TestVault.unlockedStore()
        let vault = try XCTUnwrap(store.vaults.first)
        vault.report(.keysMismatch)
        let event = Task {
            await store.refreshMembers(of: vault, afterEvent: true) {
                try? await Task.sleep(for: .milliseconds(200))
                return nil
            }
        }
        try await Task.sleep(for: .milliseconds(30))
        let fresh = info()
        await store.refreshMembers(of: vault) { fresh }
        await event.value
        XCTAssertTrue(vault.sharedNotices.isEmpty, "the newest answer carries the event's verification")
    }

    func testTheThreeTrustProblemsHaveTheirOwnWords() {
        let keys = SharedVaultNotice.trust(.keysMismatch, vault: "Work")
        XCTAssertEqual(keys.title, "This vault's keys don't match its signed member list")
        let log = SharedVaultNotice.trust(.logMismatch, vault: "Work")
        XCTAssertTrue(try XCTUnwrap(log.detail).contains(
            "This server's member list for Work doesn't match what this device saw before"))
        XCTAssertEqual(Set([keys.identifier, log.identifier,
                            SharedVaultNotice.trust(.keyChanged(username: "a"), vault: "Work").identifier]).count, 3)
    }

    func testARefusedEditShowsTheNoticeUntilDismissed() async throws {
        let vault = try await localVault()
        vault.recordForbidden()
        XCTAssertEqual(vault.sharedNotices.map(\.title), ["You no longer have permission to edit this"])
        XCTAssertFalse(vault.sharedNotices[0].isBlocking)
        vault.permissionNotice = false
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testAnOpenErrorBecomesTheBlockingNotice() async throws {
        let vault = try await localVault()
        vault.noteOpenError(HaloError.Failed(kind: .keysMismatch, message: "x", retryable: false))
        XCTAssertEqual(vault.sharedNotices, [.trust(.keysMismatch, vault: vault.name)])
        vault.noteOpenError(HaloError.Failed(kind: .serverUnreachable, message: "x", retryable: true))
        XCTAssertEqual(vault.sharedNotices.count, 1)
    }

    // MARK: Error wording

    func testSharedVaultErrorsMapToTrustProblemsAndWording() {
        func err(_ kind: ErrorKind, _ text: String = "m") -> HaloError {
            .Failed(kind: kind, message: text, retryable: false)
        }
        XCTAssertEqual(err(.keyChanged, "bob's key changed. Remove them.").trustProblem, .keyChanged(username: "bob"))
        XCTAssertEqual(err(.memberLogMismatch).trustProblem, .logMismatch)
        XCTAssertEqual(err(.keysMismatch).trustProblem, .keysMismatch)
        XCTAssertNil(err(.notAllowed).trustProblem)
        XCTAssertEqual(presentableMessage(err(.keyChanged, "bob's key changed. Remove them.")),
                       "bob's key changed. Remove them.")
        XCTAssertEqual(presentableMessage(err(.keysMismatch)), "This vault's keys don't match its signed member list.")
        XCTAssertTrue(presentableMessage(err(.lastManager)).contains("at least one Manager"))
        XCTAssertEqual(presentableMessage(err(.notAllowed)), "Your role doesn't allow this.")
        XCTAssertEqual(presentableMessage(err(.invalid, "plain")), "plain")
        for kind in [ErrorKind.keyChanged, .memberLogMismatch, .keysMismatch, .lastManager, .notAllowed] {
            XCTAssertNotNil(err(kind).title)
        }
        XCTAssertNil(err(.invalid).title)
    }

    // MARK: Admin recovery (slice 5)

    func testATurnedOnVaultIsADismissibleNoticeWithTurnOff() async throws {
        let vault = try await localVault()
        vault.noteRecoveryTurnedOn()
        let notice = try XCTUnwrap(vault.sharedNotices.first)
        XCTAssertEqual(notice, .recoveryTurnedOn(vault: vault.name))
        XCTAssertEqual(notice.title, "\(vault.name) is now recoverable by admins")
        XCTAssertEqual(notice.identifier, "recoveryTurnedOn")
        XCTAssertEqual(notice.actionTitle, "Turn Off…")
        XCTAssertTrue(notice.isDismissible)
        XCTAssertFalse(notice.isBlocking)
        vault.dismiss(notice)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
        vault.noteRecoveryTurnedOn()
        vault.recoveryTurnedOff()
        XCTAssertTrue(vault.sharedNotices.isEmpty, "turning it off ends the notice")
    }

    func testAChangedRecoveryKeyStaysUntilTrustedAndShowsItsFingerprint() async throws {
        let vault = try await localVault()
        vault.noteRecoveryKeyChanged(fingerprint: "11111 22222")
        let notice = try XCTUnwrap(vault.sharedNotices.first)
        XCTAssertEqual(notice, .recoveryKeyChanged(fingerprint: "11111 22222"))
        XCTAssertEqual(notice.title, "The server's recovery key changed")
        XCTAssertTrue(try XCTUnwrap(notice.detail).contains("11111 22222"))
        XCTAssertEqual(notice.identifier, "recoveryKeyChanged")
        XCTAssertEqual(notice.actionTitle, "Trust New Key…")
        XCTAssertFalse(notice.isDismissible)
        vault.dismiss(notice)
        XCTAssertEqual(vault.sharedNotices.count, 1, "only trusting the key ends it")
        vault.recoveryKeyTrusted()
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testMembersWaitingForAReaddAreCountedUntilNoneAreLeft() async throws {
        let vault = try await localVault()
        vault.pendingRecovers(count: 1)
        XCTAssertEqual(vault.sharedNotices.map(\.title), ["Waiting for you: 1 member with reset keys"])
        vault.pendingRecovers(count: 2)
        let notice = try XCTUnwrap(vault.sharedNotices.first)
        XCTAssertEqual(notice.title, "Waiting for you: 2 members with reset keys")
        XCTAssertEqual(notice.identifier, "pendingRecovers")
        XCTAssertFalse(notice.isDismissible)
        XCTAssertNotNil(notice.actionTitle)
        vault.pendingRecovers(count: 0)
        XCTAssertTrue(vault.sharedNotices.isEmpty)
    }

    func testARefusedRegrantIsADismissibleNoticeKeptOnce() async throws {
        let vault = try await localVault()
        vault.regrantRefused(message: "Its recovery copy doesn't match.")
        vault.regrantRefused(message: "Its recovery copy doesn't match.")
        vault.regrantRefused(message: "Its member list doesn't check out.")
        let notices = vault.sharedNotices
        XCTAssertEqual(notices.count, 2)
        XCTAssertEqual(notices[0].title, "Couldn't recover a member's access to this vault")
        XCTAssertEqual(notices[0].detail, "Its recovery copy doesn't match.")
        XCTAssertTrue(notices.allSatisfy(\.isDismissible))
        XCTAssertNil(notices[0].actionTitle)
        XCTAssertEqual(Set(notices.map(\.identifier)).count, 2)
        vault.dismiss(notices[0])
        XCTAssertEqual(vault.sharedNotices.map(\.detail), ["Its member list doesn't check out."])
    }

    func testRecoveryNoticeIdentifiersAreDistinct() {
        let notices: [SharedVaultNotice] = [.recoveryTurnedOn(vault: "Work"), .recoveryKeyChanged(fingerprint: "1"),
                                            .pendingRecovers(count: 1), .regrantRefused(message: "x")]
        XCTAssertEqual(Set(notices.map(\.identifier)).count, notices.count)
    }

    func testRecoveryErrorsHaveTheirOwnWords() {
        func err(_ kind: ErrorKind, _ text: String = "m") -> HaloError {
            .Failed(kind: kind, message: text, retryable: false)
        }
        XCTAssertEqual(presentableMessage(err(.recoveryNotSetUp)), "No recovery key is set up on this server yet.")
        XCTAssertEqual(presentableMessage(err(.notRecoveryAdmin)), "Only Recovery admins can do that.")
        XCTAssertEqual(presentableMessage(err(.recoveryRequestPending)),
                       "You already asked for recovery. Wait for a Recovery admin, or cancel the request.")
        XCTAssertEqual(presentableMessage(err(.keysReset)),
                       "An administrator reset your keys. Ask for recovery to set up new ones.")
        XCTAssertEqual(presentableMessage(err(.recoveryKeyChanged)), "The server's recovery key changed.")
        XCTAssertEqual(presentableMessage(err(.escrowMismatch)),
                       "This vault's recovery copy doesn't match its signed member list.")
        XCTAssertEqual(presentableMessage(err(.breakGlassMismatch)),
                       "That code doesn't match this server's recovery key.")
        // An approval that stood is not a failed approval: Rust's words are kept, whatever the kind.
        let stood = "The request was approved, but Team's recovery copy doesn't match its signed member list."
        XCTAssertEqual(presentableMessage(err(.escrowMismatch, stood)), stood)
        XCTAssertEqual(presentableMessage(err(.memberLogMismatch, stood)), stood)
    }
}

/// Collects values from any thread.
private final class Mutex: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [UInt64] = []
    func add(_ value: UInt64) { lock.withLock { items.append(value) } }
    var values: [UInt64] { lock.withLock { items } }
}
