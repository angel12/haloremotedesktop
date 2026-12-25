#if DEBUG
import Foundation

/// App Store screenshots: a debug build launched with `-HaloTestDataName <name>
/// -HaloResetData YES -HaloNoKeychain YES -HaloDemoData YES` starts with a vault of made-up
/// computers instead of the welcome screen. Two of them reach the local test servers that
/// `scripts/screenshots/serve.sh` starts: web-01 over SSH, and Studio over VNC.
/// Only test data is ever filled: without `-HaloTestDataName` nothing happens.
@MainActor
enum DemoData {
    static let passphrase = "demo vault passphrase"

    static func seedIfAsked(_ store: AppStore) async {
        let args = UserDefaults.standard
        guard args.string(forKey: "HaloTestDataName") != nil, store.phase == .welcome else { return }
        // Most UI tests need an empty unlocked vault. VaultFlowTests still drives
        // first launch and confirms the recovery key through the real controls.
        if args.bool(forKey: "HaloResetData"), args.bool(forKey: "HaloNoKeychain"),
           args.bool(forKey: "HaloTestEmptyVault") {
            await store.createVault(passphrase: "correct horse battery")
            store.confirmRecoveryKeySaved()
            return
        }
        guard args.bool(forKey: "HaloDemoData") else { return }
        await store.createVault(passphrase: passphrase, name: "Personal")
        store.confirmRecoveryKeySaved()
        guard let library = store.vaults.first?.library else { return }
        fill(library, sshPort: port("HaloDemoSSHPort", 2222), vncPort: port("HaloDemoVNCPort", 5959))
    }

    private static func port(_ key: String, _ fallback: Int64) -> Int64 {
        let value = UserDefaults.standard.integer(forKey: key)
        return value > 0 ? Int64(value) : fallback
    }

    private static func fill(_ lib: LibraryStore, sshPort: Int64, vncPort: Int64) {
        lib.createCredential(CredentialInput(name: "Server admin", username: "halo", domain: nil,
                                             secret: .password(password: "halo-test")))
        lib.createCredential(CredentialInput(name: "Studio screen", username: "halo", domain: nil,
                                             secret: .password(password: "halotest")))
        let admin = lib.credentials.first { $0.name == "Server admin" }?.id
        let screen = lib.credentials.first { $0.name == "Studio screen" }?.id

        let cloud = lib.newFolder(name: "Cloud", parent: nil)
        let office = lib.newFolder(name: "Office", parent: nil)
        let lab = lib.newFolder(name: "Home Lab", parent: nil)

        let web = lib.newComputer(name: "web-01", address: "web-01.example.com", protocols: [.ssh], parent: cloud)
        local(lib, web, port: sshPort, credential: admin)
        _ = lib.newComputer(name: "web-02", address: "web-02.example.com", protocols: [.ssh], parent: cloud)
        _ = lib.newComputer(name: "db-primary", address: "db-1.example.com", protocols: [.ssh], parent: cloud)
        _ = lib.newComputer(name: "build-runner", address: "10.20.0.14", protocols: [.ssh], parent: cloud)

        let studio = lib.newComputer(name: "Studio", address: "mac-02.local", protocols: [.vnc], parent: office)
        local(lib, studio, port: vncPort, credential: screen)
        _ = lib.newComputer(name: "Front Desk PC", address: "192.168.10.21", protocols: [.rdp], parent: office)
        _ = lib.newComputer(name: "Design iMac", address: "mac-01.local", protocols: [.screenSharing],
                            parent: office)
        _ = lib.newComputer(name: "Print Server", address: "192.168.10.5", protocols: [.rdp, .ssh], parent: office)

        _ = lib.newComputer(name: "pve-01", address: "192.168.1.10", protocols: [.proxmox], parent: lab)
        _ = lib.newComputer(name: "NAS", address: "192.168.1.20", protocols: [.ssh], parent: lab)
        _ = lib.newComputer(name: "PiKVM", address: "192.168.1.30", protocols: [.piKvm], parent: lab)
        _ = lib.newComputer(name: "Raspberry Pi", address: "192.168.1.40", protocols: [.ssh, .vnc], parent: lab)

        lib.setFavorite([web, studio].compactMap { $0 }, true)
    }

    /// Points a computer's one connection at a test server on this Mac.
    private static func local(_ lib: LibraryStore, _ host: String?, port: Int64, credential: String?) {
        guard let host, let endpoint = lib.row(host)?.endpoints.first?.id else { return }
        let target = Target.endpoint(host: host, endpoint: endpoint)
        lib.setField(target, key: "address_override", input: .set(value: .text(value: "127.0.0.1")))
        lib.setField(target, key: "port", input: .set(value: .integer(value: port)))
        if let credential { lib.setCredential(.node(id: host), choice: .saved(id: credential)) }
    }
}
#endif
