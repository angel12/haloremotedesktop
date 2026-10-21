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
