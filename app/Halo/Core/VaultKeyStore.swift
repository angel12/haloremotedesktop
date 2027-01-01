import Foundation
import LocalAuthentication
import Security

/// Keychain account names: one item per vault (spec §4.2), and the one item Halo kept
/// before multiple vaults, moved on the first unlock (§6 step 4). A server account has two
/// (server spec §5.1 step 4): its refresh token and its key pair's 64 private bytes.
enum VaultKeyAccount {
    static let legacy = "vault-key"
    static func of(_ vaultId: String) -> String { "vault-key.\(vaultId)" }
    static func refreshToken(_ accountId: String) -> String { "server-refresh.\(accountId)" }
    static func serverKey(_ accountId: String) -> String { "server-key.\(accountId)" }
}

/// Where vault keys live between unlocks.
protocol VaultKeyStore: Sendable {
    func save(key: Data, account: String) throws
    /// Reads every listed item that exists, behind one authentication. Missing items are
    /// left out; a cancelled prompt gives an empty result.
    func load(accounts: [String], reason: String) async throws -> [String: Data]
    func delete(account: String)
    /// Whether the item exists, without authentication (a refresh token that wasn't read
    /// because the prompt was cancelled is not a signed-out account).
    func contains(account: String) -> Bool
}

extension VaultKeyStore {
    /// Stores that can't tell (test doubles) say no.
    func contains(account: String) -> Bool { false }
}

/// One vault's Keychain item.
struct VaultKeyItem: Sendable {
    let store: VaultKeyStore
    let account: String

    init(store: VaultKeyStore, vaultId: String) {
        self.store = store
        account = VaultKeyAccount.of(vaultId)
    }

    func save(key: Data) throws { try store.save(key: key, account: account) }
    func delete() { store.delete(account: account) }
}

struct KeychainError: LocalizedError, CustomStringConvertible {
    let status: OSStatus
    var description: String { "Keychain error \(status)" }
    var errorDescription: String? { description }
}

/// The real store: device-only Keychain items behind Face ID / Touch ID / passcode.
struct KeychainVault: VaultKeyStore {
    static let service = "com.spencermcguire.halord.vault"

    /// Halo's items: one account's, or every one (nil).
    private static func query(_ account: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecUseDataProtectionKeychain as String: true,
        ]
        if let account { query[kSecAttrAccount as String] = account }
        return query
    }

    private static let writeLock = NSLock()

    // Advance around three fixed names. Normally just one exists. If an add
    // committed before a crash, the successor of the other item is newer,
    // including across wraparound. No clock or separate commit marker is needed.
    private static func slots(_ account: String) -> [String] {
        [account, account + ".next", account + ".third"]
    }

    static func currentSlot(_ account: String, exists: (String) throws -> Bool) rethrows -> String? {
        let names = slots(account)
        let present = try names.map(exists)
        for i in names.indices where present[i] && !present[(i + 1) % names.count] {
            return names[i]
        }
        return nil
    }

    func save(key: Data, account: String) throws {
        try Self.save(key: key, account: account, exists: Self.exists,
                      remove: SecItemDelete, add: { SecItemAdd($0, nil) })
    }

    static func save(key: Data, account: String, exists: (String) throws -> Bool,
                     remove: (CFDictionary) -> OSStatus, add: (CFDictionary) -> OSStatus) throws {
        var cfError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, Self.accessibility(for: account), .userPresence, &cfError
        ) else {
            throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
        }
        try writeLock.withLock {
            let names = slots(account)
            let current = try currentSlot(account, exists: exists)
            let index = current.flatMap { names.firstIndex(of: $0) }
            let next = names[((index ?? -1) + 1) % names.count]
            // Finish an interrupted cleanup before inserting another item.
            if let index { try discard(names[(index + 2) % names.count], remove: remove) }
            var item = query(next)
            item[kSecValueData as String] = key
            item[kSecAttrAccessControl as String] = access
            let status = add(item as CFDictionary)
            guard status == errSecSuccess else { throw KeychainError(status: status) }
            // Insertion commits the new value. A later save retries cleanup.
            if let current { try? discard(current, remove: remove) }
        }
    }

    /// One prompt for every item: a single query reads all of Halo's items, and only the
    /// listed accounts are kept. Only listed items that exist count, so a device with none
    /// never prompts (`exists` itself never prompts).
    func load(accounts: [String], reason: String) async throws -> [String: Data] {
        try await Task.detached {
            guard accounts.contains(where: self.contains) else { return [:] }
            let context = LAContext()
            context.localizedReason = reason
            var query = Self.query(nil)
            query[kSecReturnData as String] = true
            query[kSecReturnAttributes as String] = true
            query[kSecMatchLimit as String] = kSecMatchLimitAll
            query[kSecUseAuthenticationContext as String] = context
            var result: CFTypeRef?
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            switch status {
            case errSecSuccess: break
            case errSecItemNotFound, errSecUserCanceled, errSecAuthFailed: return [:]
            default: throw KeychainError(status: status)
            }
            let wanted = Set(accounts.flatMap(Self.slots))
            var keys: [String: Data] = [:]
            for item in result as? [[String: Any]] ?? [] {
                guard let account = item[kSecAttrAccount as String] as? String, wanted.contains(account),
                      let data = item[kSecValueData as String] as? Data else { continue }
                keys[account] = data
            }
            var selected: [String: Data] = [:]
            for account in accounts {
                if let slot = Self.currentSlot(account, exists: { keys[$0] != nil }) {
                    selected[account] = keys[slot]
                }
            }
            return selected
        }.value
    }

    private static func discard(_ name: String, remove: (CFDictionary) -> OSStatus) throws {
        let status = remove(query(name) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw KeychainError(status: status)
        }
    }

    func delete(account: String) {
        do {
            try Self.delete(account: account, exists: Self.exists, remove: SecItemDelete)
        } catch {
            vaultLog.error("Keychain deletion failed")
        }
    }

    static func delete(account: String, exists: (String) throws -> Bool,
                       remove: (CFDictionary) -> OSStatus) throws {
        try writeLock.withLock {
            // A partial deletion must never make an obsolete key current again.
            let current = try currentSlot(account, exists: exists)
            for name in slots(account) where name != current { try discard(name, remove: remove) }
            if let current { try discard(current, remove: remove) }
        }
    }

    func contains(account: String) -> Bool {
        Self.writeLock.withLock {
            Self.slots(account).contains { (try? Self.exists($0)) == true }
        }
    }

    /// Refresh tokens are rotated by sync while the device may be locked (Halo in the
    /// background), so they are writable after the first unlock; reading still needs
    /// `.userPresence`. Vault keys and server private keys stay WhenUnlocked.
    static func accessibility(for account: String) -> CFString {
        account.hasPrefix(VaultKeyAccount.refreshToken(""))
            ? kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            : kSecAttrAccessibleWhenUnlockedThisDeviceOnly
    }

    /// Whether an item exists, never prompting. Asking for attributes alone can still show
    /// Face ID / Touch ID for a `.userPresence` item (one extra prompt per unlock), so the
    /// query runs on a context that refuses interaction: an item that would need it exists.
    private static func exists(_ account: String) throws -> Bool {
        let context = LAContext()
        context.interactionNotAllowed = true
        var query = query(account)
        query[kSecReturnAttributes as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        query[kSecUseAuthenticationContext as String] = context
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess, errSecInteractionNotAllowed: return true
        case errSecItemNotFound: return false
        default: throw KeychainError(status: status)
        }
    }
}

/// In-memory store for unit tests. `loads` counts prompts.
final class EphemeralKeyStore: VaultKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var _items: [String: Data] = [:]
    private var _loads = 0

    var items: [String: Data] {
        get { lock.withLock { _items } }
        set { lock.withLock { _items = newValue } }
    }

    /// How many times `load` ran: each would be one Face ID / Touch ID prompt.
    var loads: Int { lock.withLock { _loads } }

    /// Single-vault tests: the only item. Setting replaces every item's key; nil deletes all.
    var stored: Data? {
        get { lock.withLock { _items.count == 1 ? _items.first?.value : nil } }
        set {
            lock.withLock {
                guard let newValue else { return _items.removeAll() }
                for account in Array(_items.keys) { _items[account] = newValue }
            }
        }
    }

    func save(key: Data, account: String) throws { lock.withLock { _items[account] = key } }

    func load(accounts: [String], reason: String) async throws -> [String: Data] {
        lock.withLock {
            _loads += 1
            return _items.filter { accounts.contains($0.key) }
        }
    }

    func delete(account: String) { lock.withLock { _ = _items.removeValue(forKey: account) } }

    func contains(account: String) -> Bool { lock.withLock { _items[account] != nil } }
}

/// Never stores anything: unlocking always goes through the passphrase (UI tests).
struct NullKeyStore: VaultKeyStore {
    func save(key: Data, account: String) throws {}
    func load(accounts: [String], reason: String) async throws -> [String: Data] { [:] }
    func delete(account: String) {}
}
