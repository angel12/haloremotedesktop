import XCTest
@testable import Halo

@MainActor
final class SharedCredentialsTests: XCTestCase {
    private func access(_ role: MemberRole, _ scope: CredentialScope, edit: Bool = true) -> VaultAccess {
        VaultAccess(role: role, scope: scope, canEdit: edit, canCreateCredentials: scope == .all && edit,
                    canManage: role == .manager)
    }

    // MARK: Save for me

    func testSaveForMeIsOfferedOnlyToMembersWithoutEveryCredential() {
        let password = CredentialPromptKind.usernamePassword(usernameHint: nil)
        XCTAssertFalse(SaveForMe.isOffered(access: nil, kind: password), "not a shared vault")
        XCTAssertFalse(SaveForMe.isOffered(access: access(.manager, .all), kind: password))
        XCTAssertFalse(SaveForMe.isOffered(access: access(.editor, .all), kind: password))
        XCTAssertTrue(SaveForMe.isOffered(access: access(.viewer, .none, edit: false), kind: password))
        XCTAssertTrue(SaveForMe.isOffered(access: access(.editor, .selected(credentialIds: ["c"])), kind: password))
        XCTAssertTrue(SaveForMe.isOffered(access: access(.viewer, .none, edit: false),
                                          kind: .apiToken(idHint: nil)))
        XCTAssertFalse(SaveForMe.isOffered(access: access(.viewer, .none, edit: false),
                                           kind: .keyPassphrase(keyName: "k")))
        XCTAssertFalse(SaveForMe.isOffered(access: access(.viewer, .none, edit: false),
                                           kind: .passwordOnly(maxLen: nil)))
    }

    func testSaveToComputerNeedsWriteAccess() {
        XCTAssertTrue(SaveForMe.offersSaveToComputer(canSave: true, access: nil))
        XCTAssertTrue(SaveForMe.offersSaveToComputer(canSave: true, access: access(.editor, .all)))
        XCTAssertFalse(SaveForMe.offersSaveToComputer(canSave: true, access: access(.viewer, .all, edit: false)))
        XCTAssertFalse(SaveForMe.offersSaveToComputer(canSave: false, access: nil))
    }

    func testTheSavedSignInIsNamedForTheComputer() {
        let password = SaveForMe.input(hostName: "web1", kind: .usernamePassword(usernameHint: nil),
                                       username: "root", secret: "pw")
        XCTAssertEqual(password, CredentialInput(name: "web1", username: "root", domain: nil,
                                                 secret: .password(password: "pw")))
        let token = SaveForMe.input(hostName: "pve", kind: .apiToken(idHint: nil), username: "u@pve!t", secret: "s")
        XCTAssertEqual(token?.secret, .apiToken(secret: "s"))
        XCTAssertNil(SaveForMe.input(hostName: "h", kind: .passwordOnly(maxLen: nil), username: "", secret: "x"))
    }

    func testSaveForMeWaitsForASuccessfulConnection() async throws {
        let tab = SessionTab(hostId: "h1", endpointId: "e1", hostName: "web1", protocolTitle: "SSH",
                             appearance: TerminalAppearance(model: nil))
        var saved: [CredentialInput] = []
        tab.saveForMeHandler = { saved.append($0); return nil }
        let input = CredentialInput(name: "web1", username: "root", domain: nil, secret: .password(password: "pw"))
        tab.apply(.credentialPrompt(promptId: 1, kind: .usernamePassword(usernameHint: nil), reason: .missing,
                                    canSave: false, savingReplaces: false, message: nil))
        tab.answerCredential(CredentialAnswer(username: "root", secret: "pw", save: false), saveForMe: input)
        XCTAssertTrue(saved.isEmpty, "nothing is kept on submit")
        tab.phase = .authenticating
        XCTAssertTrue(saved.isEmpty)
        tab.phase = .connected
        XCTAssertEqual(saved, [input])
        tab.phase = .reconnecting(attempt: 1, nextRetrySecs: 1)
        tab.phase = .connected
        XCTAssertEqual(saved.count, 1, "kept once")
    }

    func testARejectedSignInIsNotKept() {
        let tab = SessionTab(hostId: "h1", endpointId: "e1", hostName: "web1", protocolTitle: "SSH",
                             appearance: TerminalAppearance(model: nil))
        var saved: [CredentialInput] = []
        tab.saveForMeHandler = { saved.append($0); return nil }
        let input = CredentialInput(name: "web1", username: "root", domain: nil, secret: .password(password: "bad"))
        tab.apply(.credentialPrompt(promptId: 1, kind: .usernamePassword(usernameHint: nil), reason: .missing,
                                    canSave: false, savingReplaces: false, message: nil))
        tab.answerCredential(CredentialAnswer(username: "root", secret: "bad", save: false), saveForMe: input)
        tab.apply(.credentialPrompt(promptId: 2, kind: .usernamePassword(usernameHint: nil), reason: .rejected,
                                    canSave: false, savingReplaces: false, message: nil))
        tab.phase = .connected
        XCTAssertTrue(saved.isEmpty)
    }

    func testAFailedSaveBecomesANotice() {
        let tab = SessionTab(hostId: "h1", endpointId: "e1", hostName: "web1", protocolTitle: "SSH",
                             appearance: TerminalAppearance(model: nil))
        tab.saveForMeHandler = { _ in "Your role doesn't allow this." }
        let input = CredentialInput(name: "web1", username: "root", domain: nil, secret: .password(password: "pw"))
        tab.apply(.credentialPrompt(promptId: 1, kind: .usernamePassword(usernameHint: nil), reason: .missing,
                                    canSave: false, savingReplaces: false, message: nil))
        tab.answerCredential(CredentialAnswer(username: "root", secret: "pw", save: false), saveForMe: input)
        tab.phase = .connected
        XCTAssertEqual(tab.notice, "Your role doesn't allow this.")
    }

    // MARK: Joining

    func testTheSharerLineCarriesOnlyAKeyChangedWarning() {
        var info = ServerVaultInfo(vaultId: "v", createdAt: 0, entryId: nil, sharedBy: nil, sharedById: nil,
                                   sharedByTrust: nil)
        XCTAssertNil(SharerSummary(info), "a vault the person made names no sharer")
        info.sharedBy = "ada"
        info.sharedById = "u1"
        XCTAssertEqual(SharerSummary(info)?.line, "Shared by ada")
        XCTAssertNil(SharerSummary(info)?.badge, "neutral until the vault is added")
        info.sharedByTrust = .verified
        XCTAssertNil(SharerSummary(info)?.badge, "unverified server data never shows Verified")
        info.sharedByTrust = .new
        XCTAssertNil(SharerSummary(info)?.badge)
        info.sharedByTrust = .keyChanged
        XCTAssertEqual(SharerSummary(info)?.badge, .keyChanged, "a warning is safe to show")
        info.sharedBy = ""
        XCTAssertNil(SharerSummary(info))
    }

    // MARK: Shared with

    private func member(_ name: String, scope: CredentialScope, departed: Bool = false) -> MemberInfo {
        MemberInfo(userId: "id-\(name)", username: name, role: .editor, scope: scope, trust: .new,
                   fingerprint: FingerprintInfo(digits: "1", qrPayload: "p"), isMe: false, departed: departed, viaGroups: [])
    }

    func testSharedWithListsAllAccessAndTheSelectedHolders() async throws {
        let fake = FakeMembers()
        fake.info = MembersInfo(members: [
            member("ada", scope: .all), member("bea", scope: .selected(credentialIds: ["c1"])),
            member("cy", scope: .selected(credentialIds: [])), member("dan", scope: .none),
            member("eve", scope: .selected(credentialIds: ["c1"]), departed: true),
        ], myRole: .manager, rotationDue: false, rotating: false)
        fake.holders = ["id-bea", "id-eve", "id-dan"]
        let model = CredentialSharingModel(members: fake, credentialId: "c1")
        XCTAssertEqual(model.summary, "No one")
        await model.load()
        XCTAssertEqual(model.allAccess.map(\.username), ["ada"])
        XCTAssertEqual(model.selectable.map(\.username), ["bea", "cy"], "None and departed members aren't listed")
        XCTAssertEqual(model.shared, ["id-bea"])
        XCTAssertEqual(model.summary, "All-access members, bea")
        XCTAssertFalse(model.changed)
        model.setShared(true, for: "id-cy")
        XCTAssertTrue(model.changed)
        XCTAssertFalse(model.narrows)
        XCTAssertEqual(model.summary, "All-access members, bea")
        model.discardChanges()
        XCTAssertEqual(model.shared, ["id-bea"])
        XCTAssertFalse(model.changed)
        model.setShared(true, for: "id-cy")
        model.setShared(false, for: "id-bea")
        XCTAssertTrue(model.narrows, "taking it away rotates keys")
        let ok = await model.save()
        XCTAssertTrue(ok)
        XCTAssertEqual(model.summary, "All-access members, cy")
        XCTAssertEqual(fake.calls.last, "share c1 [\"id-cy\"]")
        XCTAssertFalse(model.changed)
    }

    func testSharingIsFrozenUntilSaveCompletes() async {
        let fake = FakeMembers()
        fake.info = MembersInfo(members: [member("cy", scope: .selected(credentialIds: []))],
                                myRole: .manager, rotationDue: false, rotating: false)
        let model = CredentialSharingModel(members: fake, credentialId: "c1")
        await model.load()
        model.setShared(true, for: "id-cy")
        let gate = DispatchSemaphore(value: 0)
        let started = expectation(description: "Sharing request started")
        fake.onShare = {
            started.fulfill()
            _ = gate.wait(timeout: .now() + 5)
        }
        let save = Task { await model.save() }
        await fulfillment(of: [started], timeout: 2)
        XCTAssertTrue(model.saving)
        model.setShared(false, for: "id-cy")
        model.discardChanges()
        XCTAssertEqual(model.shared, ["id-cy"])
        XCTAssertEqual(model.summary, "No one")
        let second = await model.save()
        XCTAssertFalse(second)
        gate.signal()
        let saved = await save.value
        XCTAssertTrue(saved)
        XCTAssertEqual(model.summary, "cy")
        XCTAssertFalse(model.changed)

        fake.onShare = nil
        fake.failing = HaloError.Failed(kind: .notAllowed, message: "raw", retryable: false)
        model.setShared(false, for: "id-cy")
        let removed = await model.save()
        XCTAssertFalse(removed)
        XCTAssertTrue(model.changed)
        XCTAssertEqual(model.summary, "cy")
        XCTAssertNotNil(model.error)
        model.discardChanges()
        XCTAssertNil(model.error)
        XCTAssertEqual(model.shared, ["id-cy"])
    }

    func testASharingErrorShowsItsMessage() async {
        let fake = FakeMembers()
        fake.failing = HaloError.Failed(kind: .notAllowed, message: "raw", retryable: false)
        let model = CredentialSharingModel(members: fake, credentialId: "c1")
        await model.load()
        XCTAssertEqual(model.error, "Your role doesn't allow this.")
        XCTAssertTrue(model.loaded)
        let saved = await model.save()
        XCTAssertFalse(saved)
    }
}
