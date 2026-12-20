import Foundation

/// Where Halo keeps its data and which key store it uses.
struct LaunchConfig {
    let dataDir: URL
    let keyStore: VaultKeyStore

    static func current() -> LaunchConfig {
        let dir = dataDirectory
        #if DEBUG
        let args = UserDefaults.standard
        if args.string(forKey: "HaloTestDataName") != nil {
            if args.bool(forKey: "HaloResetData") { try? FileManager.default.removeItem(at: dir) }
            let keys: VaultKeyStore = args.bool(forKey: "HaloNoKeychain") ? NullKeyStore() : KeychainVault()
            return LaunchConfig(dataDir: dir, keyStore: keys)
        }
        #endif
        return LaunchConfig(dataDir: dir, keyStore: KeychainVault())
    }

    /// Halo's data folder, without `current()`'s reset: Application Support › Halo, or in a
    /// debug build launched with `-HaloTestDataName <name>`, that name in the temporary folder.
    /// Everything Halo keeps on disk belongs under it, so test data never sees the real data.
    static var dataDirectory: URL {
        #if DEBUG
        if let name = UserDefaults.standard.string(forKey: "HaloTestDataName") {
            return FileManager.default.temporaryDirectory.appending(path: name, directoryHint: .isDirectory)
        }
        #endif
        return URL.applicationSupportDirectory.appending(path: "Halo", directoryHint: .isDirectory)
    }
}
