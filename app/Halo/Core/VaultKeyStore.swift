import Foundation
import LocalAuthentication
import Security

/// Keychain account names: one item per vault (spec §4.2), and the one item Halo kept
/// before multiple vaults, moved on the first unlock (§6 step 4).
enum VaultKeyAccount {
    static let legacy = "vault-key"
    static func of(_ vaultId: String) -> String { "vault-key.\(vaultId)" }
}

/// Where vault keys live between unlocks.
protocol VaultKeyStore: Sendable {
    func save(key: Data, account: String) throws
    /// Reads every listed item that exists, behind one authentication. Missing items are
    /// left out; a cancelled prompt gives an empty result.
    func load(accounts: [String], reason: String) async throws -> [String: Data]
    func delete(account: String)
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

    private static func query(_ account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    func save(key: Data, account: String) throws {
        delete(account: account)
        var cfError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, .userPresence, &cfError
        ) else {
            throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
        }
        var query = Self.query(account)
        query[kSecValueData as String] = key
        query[kSecAttrAccessControl as String] = access
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw KeychainError(status: status) }
    }

    /// One prompt for every vault: the policy is evaluated once on a context that every
    /// item read then reuses (`kSecUseAuthenticationContext`). Only items that exist are
    /// read, so a device with none never prompts.
    func load(accounts: [String], reason: String) async throws -> [String: Data] {
        try await Task.detached {
            let present = accounts.filter(Self.exists)
            guard !present.isEmpty else { return [:] }
            let context = LAContext()
            context.localizedReason = reason
            do {
                try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)
            } catch let error as LAError {
                switch error.code {
                case .userCancel, .appCancel, .systemCancel, .userFallback, .authenticationFailed: return [:]
                default: throw error
                }
            }
            var keys: [String: Data] = [:]
            for account in present {
                var query = Self.query(account)
                query[kSecReturnData as String] = true
                query[kSecMatchLimit as String] = kSecMatchLimitOne
                query[kSecUseAuthenticationContext as String] = context
                var result: CFTypeRef?
                let status = SecItemCopyMatching(query as CFDictionary, &result)
                switch status {
                case errSecSuccess: keys[account] = result as? Data
                case errSecItemNotFound, errSecUserCanceled, errSecAuthFailed: continue
                default: throw KeychainError(status: status)
                }
            }
            return keys
        }.value
    }

    func delete(account: String) {
        SecItemDelete(Self.query(account) as CFDictionary)
    }

    /// Whether an item exists. Asks for attributes only, which needs no authentication.
    private static func exists(_ account: String) -> Bool {
        var query = query(account)
        query[kSecReturnAttributes as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        return SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess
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
}

/// Never stores anything: unlocking always goes through the passphrase (UI tests).
struct NullKeyStore: VaultKeyStore {
    func save(key: Data, account: String) throws {}
    func load(accounts: [String], reason: String) async throws -> [String: Data] { [:] }
    func delete(account: String) {}
}
