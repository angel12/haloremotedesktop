import XCTest
@testable import Halo

@MainActor
final class ServerSignInModelTests: XCTestCase {
    private actor Fake: ServerSignInBackend {
        typealias Account = String
        var signIns: [ServerSignInStep<String>] = []
        var signInErrors: [Error?] = []
        var enrolResults: [Result<String, Error>] = []
        private(set) var signInCalls: [(user: String, totp: String)] = []
        private(set) var enrolCalls: [(url: String, token: String, totp: String)] = []

        func queue(signIn step: ServerSignInStep<String>) { signIns.append(step); signInErrors.append(nil) }
        func queue(signInError error: Error) { signIns.append(.totpRequired); signInErrors.append(error) }
        func queue(enrol result: Result<String, Error>) { enrolResults.append(result) }

        func signIn(url: String, username: String, password: String, totp: String) async throws
            -> ServerSignInStep<String> {
            signInCalls.append((username, totp))
            let step = signIns.removeFirst()
            if let error = signInErrors.removeFirst() { throw error }
            return step
        }

        func enrol(url: String, token: String, totp: String) async throws -> String {
            enrolCalls.append((url, token, totp))
            return try enrolResults.removeFirst().get()
        }
    }

    private static let info = TotpEnrolmentInfo(
        token: "tok-1", secretBase32: "JBSWY3DPEHPK3PXPJBSWY3DP", otpauthUri: "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP")
    private static let address = "https://halo.example.com"
    private static let invalidCredentials = HaloError.Failed(
        kind: .signInFailed, message: "The username, password or code is wrong.", retryable: true)

    private func make(_ fake: Fake) -> (ServerSignInModel<Fake>, Box) {
        let box = Box()
        let model = ServerSignInModel(backend: fake) { box.accounts.append($0) }
        model.username = " dana "
        model.password = "pw"
        return (model, box)
    }

    private final class Box { var accounts: [String] = [] }

    private func failure(_ kind: ErrorKind, _ message: String) -> HaloError {
        HaloError.Failed(kind: kind, message: message, retryable: kind == .directoryUnavailable)
    }

    func testInviteLookupBlocksSubmissionAndIgnoresAnEditedDestination() async {
        let fake = Fake()
        await fake.queue(signIn: .signedIn("unexpected"))
        let (model, box) = make(fake)
        model.url = "https://invite.example.com/invite/t"
        await model.lookUpInvite { server, token in
            XCTAssertEqual(server, "https://invite.example.com")
            XCTAssertEqual(token, "t")
            model.url = Self.address
            XCTAssertFalse(model.canSubmitForm)
            await model.submitForm(address: Self.address)
            return ServerInvite(username: "other", server: server)
        }
        XCTAssertTrue(box.accounts.isEmpty)
        XCTAssertEqual(model.url, Self.address)
        XCTAssertEqual(model.username, " dana ")
        XCTAssertEqual(model.password, "pw")
        XCTAssertTrue(model.canSubmitForm)
    }

    func testInviteLookupDiscardsStaleErrorsAndClearsSecretsOnSuccess() async {
        let (model, _) = make(Fake())
        model.url = "https://halo.example.com/invite/t"
        await model.lookUpInvite { _, _ in
            model.username = "new"
            throw self.failure(.serverUnreachable, "No connection.")
        }
        XCTAssertNil(model.error)
        XCTAssertEqual(model.username, "new")
        model.code = "123456"
        await model.lookUpInvite { server, _ in ServerInvite(username: "bea", server: server) }
        XCTAssertEqual(model.url, Self.address)
        XCTAssertEqual(model.username, "bea")
        XCTAssertEqual(model.password, "")
        XCTAssertEqual(model.code, "")
    }

    func testPlainSignInNeedsNoCodeAndClearsThePassword() async {
        let fake = Fake()
        await fake.queue(signIn: .signedIn("acct"))
        let (model, box) = make(fake)
        XCTAssertFalse(model.showsCode)
        XCTAssertTrue(model.canSubmitForm)
        await model.submitForm(address: Self.address)
        XCTAssertEqual(box.accounts, ["acct"])
        XCTAssertEqual(model.password, "")
        let calls = await fake.signInCalls
        XCTAssertEqual(calls.first?.user, "dana")
        XCTAssertEqual(calls.first?.totp, "")
    }

    func testTotpRequiredRevealsTheCodeFieldKeepingTypedValues() async {
        let fake = Fake()
        await fake.queue(signIn: .totpRequired)
        await fake.queue(signIn: .signedIn("acct"))
        let (model, box) = make(fake)
        await model.submitForm(address: Self.address)
        XCTAssertTrue(model.showsCode)
        XCTAssertEqual(model.password, "pw")
        XCTAssertEqual(model.username, " dana ")
        XCTAssertNil(model.error)
        XCTAssertFalse(model.canSubmitForm, "needs a code now")
        model.code = "123456"
        XCTAssertTrue(model.canSubmitForm)
        await model.submitForm(address: Self.address)
        XCTAssertEqual(box.accounts, ["acct"])
        XCTAssertEqual(model.code, "")
        XCTAssertEqual(model.password, "")
        let calls = await fake.signInCalls
        XCTAssertEqual(calls.last?.totp, "123456")
    }

    func testFailedSignInWithoutAChallengeKeepsTheCodeFieldHidden() async {
        let fake = Fake()
        await fake.queue(signInError: Self.invalidCredentials)
        let (model, box) = make(fake)
        await model.submitForm(address: Self.address)
        XCTAssertFalse(model.showsCode)
        XCTAssertEqual(model.error, Self.invalidCredentials.userMessage)
        XCTAssertTrue(box.accounts.isEmpty)
        XCTAssertEqual(model.step, .form)
    }

    func testWrongCodeInTheFormShowsTheErrorAndKeepsTheField() async {
        let fake = Fake()
        await fake.queue(signIn: .totpRequired)
        await fake.queue(signInError: Self.invalidCredentials)
        let (model, box) = make(fake)
        await model.submitForm(address: Self.address)
        XCTAssertTrue(model.showsCode)
        model.code = "000000"
        await model.submitForm(address: Self.address)
        let calls = await fake.signInCalls
        XCTAssertEqual(calls.map(\.totp), ["", "000000"])
        XCTAssertTrue(model.showsCode)
        XCTAssertEqual(model.code, "")
        XCTAssertFalse(model.canSubmitForm)
        XCTAssertEqual(model.error, Self.invalidCredentials.userMessage)
        XCTAssertTrue(box.accounts.isEmpty)
        XCTAssertEqual(model.step, .form)
    }

    func testEnrolmentWrongCodeKeepsTheStepAndTheToken() async {
        let fake = Fake()
        await fake.queue(signIn: .totpEnrolment(Self.info))
        await fake.queue(enrol: .failure(failure(.signInFailed, "That code didn't work. Check the time on your device and try again.")))
        await fake.queue(enrol: .success("acct"))
        let (model, box) = make(fake)
        await model.submitForm(address: Self.address)
        XCTAssertEqual(model.step, .enrolment(Self.info, address: Self.address))
        XCTAssertEqual(model.groupedSecret, "JBSW Y3DP EHPK 3PXP JBSW Y3DP")
        XCTAssertEqual(model.password, "pw")
        model.url = "https://different.example.com"
        model.code = "000000"
        await model.submitEnrolment()
        XCTAssertEqual(model.step, .enrolment(Self.info, address: Self.address))
        XCTAssertEqual(model.error, "That code didn't work. Check the time on your device and try again.")
        XCTAssertEqual(model.code, "")
        model.url = ""
        model.code = "123456"
        await model.submitEnrolment()
        XCTAssertEqual(box.accounts, ["acct"])
        XCTAssertEqual(model.step, .form)
        XCTAssertEqual(model.password, "")
        let calls = await fake.enrolCalls
        XCTAssertEqual(calls.map(\.url), [Self.address, Self.address])
        XCTAssertEqual(calls.map(\.token), ["tok-1", "tok-1"])
        XCTAssertEqual(calls.map(\.totp), ["000000", "123456"])
    }

    func testNetworkFailureDuringEnrolmentKeepsTheStep() async {
        let fake = Fake()
        await fake.queue(signIn: .totpEnrolment(Self.info))
        await fake.queue(enrol: .failure(failure(.serverUnreachable, "No connection.")))
        let (model, _) = make(fake)
        await model.submitForm(address: Self.address)
        model.code = "123456"
        await model.submitEnrolment()
        XCTAssertEqual(model.step, .enrolment(Self.info, address: Self.address))
        XCTAssertEqual(model.error, "No connection.")
    }

    func testExpiryReturnsToTheFormWithTheMessageAndClearsSecrets() async {
        let fake = Fake()
        await fake.queue(signIn: .totpEnrolment(Self.info))
        await fake.queue(enrol: .failure(failure(.signInFailed, "The authenticator setup expired. Sign in again to start over.")))
        let (model, box) = make(fake)
        await model.submitForm(address: Self.address)
        model.code = "123456"
        await model.submitEnrolment()
        XCTAssertEqual(model.step, .form)
        XCTAssertEqual(model.error, "The authenticator setup expired. Sign in again to start over.")
        XCTAssertEqual(model.password, "")
        XCTAssertEqual(model.code, "")
        XCTAssertFalse(model.showsCode)
        XCTAssertTrue(box.accounts.isEmpty)
    }

    func testDirectoryDownOffersTryAgainNotWrongPassword() async {
        let fake = Fake()
        await fake.queue(signInError: failure(.directoryUnavailable, "raw"))
        await fake.queue(signIn: .signedIn("acct"))
        let (model, box) = make(fake)
        await model.submitForm(address: Self.address)
        XCTAssertTrue(model.directoryDown)
        XCTAssertEqual(model.error, "halo.example.com can't reach its directory. Try again later.")
        XCTAssertEqual(model.password, "pw", "kept for Try Again")
        await model.submitForm(address: Self.address)
        XCTAssertFalse(model.directoryDown)
        XCTAssertNil(model.error)
        XCTAssertEqual(box.accounts, ["acct"])
    }

    func testDirectoryDownDuringEnrolmentKeepsTheStep() async {
        let fake = Fake()
        await fake.queue(signIn: .totpEnrolment(Self.info))
        await fake.queue(enrol: .failure(failure(.directoryUnavailable, "raw")))
        let (model, _) = make(fake)
        await model.submitForm(address: Self.address)
        model.code = "123456"
        await model.submitEnrolment()
        XCTAssertEqual(model.step, .enrolment(Self.info, address: Self.address))
        XCTAssertTrue(model.directoryDown)
        XCTAssertEqual(model.code, "123456", "kept so Try Again is enabled")
        XCTAssertTrue(model.canContinueEnrolment)
        XCTAssertTrue(model.isEnrolling)
    }

    func testDirectoryDownOnTheFormKeepsTheCodeButOtherFailuresClearIt() async {
        let fake = Fake()
        await fake.queue(signIn: .totpRequired)
        await fake.queue(signInError: failure(.directoryUnavailable, "raw"))
        await fake.queue(signInError: Self.invalidCredentials)
        let (model, _) = make(fake)
        await model.submitForm(address: Self.address)
        model.code = "123456"
        await model.submitForm(address: Self.address)
        XCTAssertEqual(model.code, "123456")
        XCTAssertTrue(model.canSubmitForm)
        await model.submitForm(address: Self.address)
        XCTAssertEqual(model.code, "")
        XCTAssertEqual(model.error, Self.invalidCredentials.userMessage)
    }

    func testCloseClearsEverythingSecret() async {
        let fake = Fake()
        await fake.queue(signIn: .totpEnrolment(Self.info))
        let (model, _) = make(fake)
        await model.submitForm(address: Self.address)
        model.code = "123456"
        model.close()
        XCTAssertEqual(model.password, "")
        XCTAssertEqual(model.code, "")
        XCTAssertEqual(model.step, .form)
        XCTAssertEqual(model.groupedSecret, "")
    }

    func testSecretGrouping() {
        XCTAssertEqual(ServerSignInModel<Fake>.grouped("ABCDEFGHIJ"), "ABCD EFGH IJ")
        XCTAssertEqual(ServerSignInModel<Fake>.grouped(""), "")
    }
}
