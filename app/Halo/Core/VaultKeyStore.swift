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

    private static let tokenLock = NSLock()

    private static func alternate(_ account: String) -> String? {
        account.hasPrefix(VaultKeyAccount.refreshToken("")) ? account + ".next" : nil
    }

    func save(key: Data, account: String) throws {
        try Self.save(key: key, account: account, update: SecItemUpdate,
                      add: { SecItemAdd($0, nil) })
    }

    static func save(key: Data, account: String,
                     update: (CFDictionary, CFDictionary) -> OSStatus,
                     remove: (CFDictionary) -> OSStatus = SecItemDelete,
                     add: (CFDictionary) -> OSStatus) throws {
        // Preserve the existing access control and value if replacement fails.
        var query = Self.query(account)
        if alternate(account) == nil {
            let result = update(query as CFDictionary, [kSecValueData as String: key] as CFDictionary)
            if result == errSecSuccess { return }
            guard result == errSecItemNotFound else { throw KeychainError(status: result) }
        }
        var cfError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, Self.accessibility(for: account), .userPresence, &cfError
        ) else {
            throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
        }
        query[kSecValueData as String] = key
        query[kSecAttrAccessControl as String] = access
        // Updating a presence-protected item can prompt. Rotate between two
        // protected slots so the previous token survives a failed insertion.
        if let other = alternate(account) {
            try tokenLock.withLock {
                var old = other
                var status = add(query as CFDictionary)
                if status == errSecDuplicateItem {
                    // The primary wins if a previous rotation was interrupted.
                    let cleanup = remove(Self.query(other) as CFDictionary)
                    guard cleanup == errSecSuccess || cleanup == errSecItemNotFound else {
                        throw KeychainError(status: cleanup)
                    }
                    old = account
                    query[kSecAttrAccount as String] = other
                    status = add(query as CFDictionary)
                }
                guard status == errSecSuccess else { throw KeychainError(status: status) }
                let removed = remove(Self.query(old) as CFDictionary)
                guard removed == errSecSuccess || removed == errSecItemNotFound else {
                    throw KeychainError(status: removed)
                }
            }
            return
        }
        let status = add(query as CFDictionary)
        guard status == errSecSuccess else { throw KeychainError(status: status) }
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
            let wanted = Set(accounts + accounts.compactMap(Self.alternate))
            var keys: [String: Data] = [:]
            for item in result as? [[String: Any]] ?? [] {
                guard let account = item[kSecAttrAccount as String] as? String, wanted.contains(account),
                      let data = item[kSecValueData as String] as? Data else { continue }
                keys[account] = data
            }
            for account in accounts {
                if let other = Self.alternate(account), let token = keys.removeValue(forKey: other), keys[account] == nil {
                    keys[account] = token
                }
            }
            return keys
        }.value
    }

    func delete(account: String) {
        Self.tokenLock.withLock {
            if let other = Self.alternate(account) { SecItemDelete(Self.query(other) as CFDictionary) }
            SecItemDelete(Self.query(account) as CFDictionary)
        }
    }

    func contains(account: String) -> Bool {
        Self.exists(account) || Self.alternate(account).map(Self.exists) == true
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
    private static func exists(_ account: String) -> Bool {
        let context = LAContext()
        context.interactionNotAllowed = true
        var query = query(account)
        query[kSecReturnAttributes as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        query[kSecUseAuthenticationContext as String] = context
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        return status == errSecSuccess || status == errSecInteractionNotAllowed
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
