import Foundation

/// Where Halo keeps its data and which key store it uses.
struct LaunchConfig {
    let dataDir: URL
    let keyStore: VaultKeyStore

    static func current() -> LaunchConfig {
        #if DEBUG
        let args = UserDefaults.standard
        if let name = args.string(forKey: "HaloTestDataName") {
            let dir = FileManager.default.temporaryDirectory.appending(path: name, directoryHint: .isDirectory)
            if args.bool(forKey: "HaloResetData") { try? FileManager.default.removeItem(at: dir) }
            let keys: VaultKeyStore = args.bool(forKey: "HaloNoKeychain") ? NullKeyStore() : KeychainVault()
            return LaunchConfig(dataDir: dir, keyStore: keys)
        }
        #endif
        let dir = URL.applicationSupportDirectory.appending(path: "Halo", directoryHint: .isDirectory)
        return LaunchConfig(dataDir: dir, keyStore: KeychainVault())
    }
}
