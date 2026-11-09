import XCTest
@testable import Halo

final class ServerAddressTests: XCTestCase {
    // MARK: Addresses (server spec §5.1 step 1)

    func testHttpsIsAssumedAndTheAddressIsNormalized() {
        XCTAssertEqual(ServerAddress.check("halo.example.com"), .ok(url: "https://halo.example.com", warning: nil))
        XCTAssertEqual(ServerAddress.check(" HTTPS://Halo.Example.com:8443/halo/ "),
                       .ok(url: "https://halo.example.com:8443/halo", warning: nil))
    }

    func testPlainHttpIsRefusedOnPublicAddresses() {
        guard case .refused = ServerAddress.check("http://halo.example.com") else {
            return XCTFail("a public http:// address must be refused")
        }
        guard case .refused = ServerAddress.check("http://8.8.8.8") else { return XCTFail("public IP") }
        guard case .refused = ServerAddress.check("http://172.32.0.1") else { return XCTFail("outside 172.16/12") }
        guard case .refused = ServerAddress.check("http://100.128.0.1") else { return XCTFail("outside 100.64/10") }
        guard case .refused = ServerAddress.check("ftp://halo.example.com") else { return XCTFail("ftp") }
        guard case .refused = ServerAddress.check("") else { return XCTFail("empty") }
    }

    func testPlainHttpOnLocalAndPrivateAddressesWarns() {
        for address in ["http://localhost:8080", "http://127.0.0.1:8787", "http://10.0.0.5", "http://172.16.4.2",
                        "http://172.31.255.1", "http://192.168.1.20:8080", "http://nas.local", "http://[::1]:8787",
                        "http://[fd12::1]", "http://169.254.3.3", "http://100.64.0.1", "http://100.127.255.254:8080"] {
            guard case .ok(_, let warning) = ServerAddress.check(address) else {
                XCTFail("\(address) should be allowed")
                continue
            }
            XCTAssertEqual(warning, ServerAddress.plainHttpWarning, address)
        }
        XCTAssertEqual(ServerAddress.check("http://127.0.0.1:8787/"),
                       .ok(url: "http://127.0.0.1:8787", warning: ServerAddress.plainHttpWarning))
    }

    // MARK: Links

    func testAHaloServerLinkPrefillsURLAndUsername() throws {
        let link = try XCTUnwrap(URL(string: "halo://server?url=https%3A%2F%2Fhalo.example.com&user=ada%40home"))
        XCTAssertEqual(ServerLink.parse(link), .signIn(url: "https://halo.example.com", username: "ada@home"))
        let request = ServerSignInRequest(link: try XCTUnwrap(ServerLink.parse(link)))
        XCTAssertEqual(request.url, "https://halo.example.com")
        XCTAssertEqual(request.username, "ada@home")
        XCTAssertEqual(request.purpose, .addVault)
    }

    func testAnInviteLinkNamesItsServerAndToken() {
        XCTAssertEqual(ServerLink.parse("https://halo.example.com/invite/abc123"),
                       .invite(server: "https://halo.example.com", token: "abc123"))
        XCTAssertEqual(ServerLink.parse("http://127.0.0.1:8787/halo/invite/t0k"),
                       .invite(server: "http://127.0.0.1:8787/halo", token: "t0k"))
    }

    func testOtherLinksAreIgnored() {
        XCTAssertNil(ServerLink.parse("halo://vault?id=1"))
        XCTAssertNil(ServerLink.parse("halo://server?user=ada"))
        XCTAssertNil(ServerLink.parse("https://halo.example.com/admin"))
        XCTAssertNil(ServerLink.parse("not a link"))
    }

    @MainActor
    func testOpeningALinkShowsTheServerSheet() throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        store.open(try XCTUnwrap(URL(string: "halo://server?url=http%3A%2F%2F127.0.0.1%3A8787&user=ada")))
        XCTAssertEqual(store.serverSignIn?.url, "http://127.0.0.1:8787")
        XCTAssertEqual(store.serverSignIn?.username, "ada")
        store.serverSignIn = nil
        store.open(try XCTUnwrap(URL(string: "https://example.com/elsewhere")))
        XCTAssertNil(store.serverSignIn)
    }

    /// A link arriving while a sign-in is setting up the key pair doesn't replace the sheet.
    @MainActor
    func testALinkIsIgnoredWhileASignInIsPastItsForm() throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        store.serverSignIn = ServerSignInRequest(url: "https://a.example.com", username: "ada")
        let shown = store.serverSignIn?.id
        store.serverSignInInProgress = true
        store.open(try XCTUnwrap(URL(string: "halo://server?url=https%3A%2F%2Fb.example.com&user=bob")))
        XCTAssertEqual(store.serverSignIn?.id, shown)
        store.serverSignInInProgress = false
        store.open(try XCTUnwrap(URL(string: "halo://server?url=https%3A%2F%2Fb.example.com&user=bob")))
        XCTAssertEqual(store.serverSignIn?.username, "bob")
    }
}
