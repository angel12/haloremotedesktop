import Foundation
@testable import Halo

/// Shared fixtures for tests that need real vaults in a fresh root folder.
@MainActor
enum TestVault {
    static func freshDir() -> String {
        FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
    }

    /// A started store with one created vault and its Recovery Key confirmed (unlocked).
    static func unlockedStore(passphrase: String = "pw", keyStore: VaultKeyStore = EphemeralKeyStore(),
                              kind: VaultKind = .local) async throws -> AppStore {
        let store = AppStore(root: URL(filePath: freshDir()), keyStore: keyStore)
        await store.start()
        await store.createVault(passphrase: passphrase, kind: kind)
        store.confirmRecoveryKeySaved()
        return store
    }
}

/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests,
/// `test-vncd` (from `crates/vnc-testserver`) on 127.0.0.1:5959, and `test-rdpd` (from
/// `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on 3391, and `test-pved` (from
/// `crates/proxmox-testserver`) on 127.0.0.1:8007 with its log on 8008.
enum TestServer {
    static var isRunning: Bool { portOpen(2222) }
    static var vncIsRunning: Bool { portOpen(5959) }
    static var rdpIsRunning: Bool { portOpen(3390) }
    static var pvedIsRunning: Bool { portOpen(8007) }

    static func portOpen(_ port: UInt16) -> Bool {
        let fd = connected(port)
        if fd >= 0 { close(fd) }
        return fd >= 0
    }

    /// What `test-rdpd` has received so far: one line per key, pointer event,
    /// clipboard text or size request (`size <w> <h> <scale>`). The log covers
    /// the server's whole life, so tests compare counts from before and after.
    static func rdpLog() -> String { log(port: 3391) }

    /// The API requests `test-pved` has answered so far, one line each:
    /// `<method> <path under /api2/json> <status> <token id>`, then
    /// `websockets <n>`. It covers the server's whole life too.
    static func pvedLog() -> String { log(port: 8008) }

    /// Everything a log port sends before it closes.
    fileprivate static func log(port: UInt16, timeoutSeconds: Int = 30) -> String {
        let fd = connected(port)
        guard fd >= 0 else { return "" }
        defer { close(fd) }
        // A server that keeps the connection open can't hang the test.
        var timeout = timeval(tv_sec: timeoutSeconds, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var out = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = read(fd, &buffer, buffer.count)
            if n <= 0 { break }
            out.append(contentsOf: buffer[..<n])
        }
        return String(decoding: out, as: UTF8.self)
    }

    /// How many of the log's lines start with `prefix`.
    static func lines(in log: String, startingWith prefix: String) -> Int {
        log.split(separator: "\n").filter { $0.hasPrefix(prefix) }.count
    }

    /// A socket connected to 127.0.0.1:`port`, or -1.
    private static func connected(_ port: UInt16) -> Int32 {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return -1 }
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        let ok = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
            }
        }
        if !ok { close(fd) }
        return ok ? fd : -1
    }
}

/// `test-halo-server` (from `crates/server-testserver`) on 127.0.0.1:8787, with a TOTP code
/// for its user on 8788. Each code works once: read the port again for every sign-in (it
/// may wait up to 30 s for an unused code). Its data lives until it stops, so its user may
/// already have a key pair: tests use one Halo passphrase throughout.
enum TestHaloServer {
    static let url = "http://127.0.0.1:8787"
    static let username = "ada"
    static let password = "halo-test-password"
    static let passphrase = "halo server passphrase"

    static var isRunning: Bool { TestServer.portOpen(8787) }

    /// A code the server hasn't accepted yet.
    static func code() -> String {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return "" }
        defer { close(fd) }
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = UInt16(8788).bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        let ok = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
            }
        }
        guard ok else { return "" }
        // EOF requests the local account code immediately. Without it the
        // server waits a second for an optional directory username.
        guard shutdown(fd, SHUT_WR) == 0 else { return "" }
        var timeout = timeval(tv_sec: 40, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var out = Data()
        var buffer = [UInt8](repeating: 0, count: 64)
        while true {
            let n = read(fd, &buffer, buffer.count)
            if n <= 0 { break }
            out.append(contentsOf: buffer[..<n])
        }
        return String(decoding: out, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private enum SetupFailure: Error {
        case missingCode, unexpectedChallenge
    }

    /// Sign-in registers a device, so a lost response is unsafe to replay.
    @MainActor
    static func signIn(_ store: AppStore) async throws -> ServerStore {
        var stage = "get sign-in code"
        do {
            let totp = await Task.detached { code() }.value
            guard !totp.isEmpty else { throw SetupFailure.missingCode }
            stage = "sign in"
            let step = try await store.signInToServer(
                url: url, username: username, password: password, totp: totp)
            guard case .signedIn(let account) = step else { throw SetupFailure.unexpectedChallenge }
            let server = account.server
            if !account.hasKeyPair {
                stage = "create key pair"
                do {
                    _ = try await store.setUpKeyPair(server, passphrase: passphrase)
                    return server
                } catch let error as HaloError where error.kind == .keyPairExists {}
            }
            stage = "unlock key pair"
            // Only the existing key-pair GET is safe to repeat.
            do {
                try await store.unlockKeyPair(server, secret: passphrase, isRecoveryKey: false)
            } catch let error as HaloError where error.kind == .serverUnreachable && error.isRetryable {
                print("TestHaloServer lost the key-pair connection, retrying once")
                try await store.unlockKeyPair(server, secret: passphrase, isRecoveryKey: false)
            }
            return server
        } catch {
            // XCTest can lose the underlying error during serialization.
            print("TestHaloServer failed to \(stage): \(error)")
            throw error
        }
    }
}
