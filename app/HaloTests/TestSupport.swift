import Foundation
@testable import Halo

/// Shared fixtures for tests that need a real core in a fresh data folder.
@MainActor
enum TestVault {
    static func freshDir() -> String {
        FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
    }

    /// A started store with a created vault and the Recovery Key screen confirmed (unlocked).
    static func unlockedStore(passphrase: String = "pw", keyStore: VaultKeyStore = EphemeralKeyStore()) async throws -> CoreStore {
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: keyStore)
        await store.start()
        await store.createVault(passphrase: passphrase)
        store.confirmRecoveryKeySaved()
        return store
    }
}

/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests,
/// and `test-vncd` (from `crates/vnc-testserver`) on 127.0.0.1:5959.
enum TestServer {
    static var isRunning: Bool { portOpen(2222) }
    static var vncIsRunning: Bool { portOpen(5959) }

    static func portOpen(_ port: UInt16) -> Bool {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { close(fd) }
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        return withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
            }
        }
    }
}
