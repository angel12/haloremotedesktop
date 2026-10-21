import Foundation
import LocalAuthentication
import Security

/// Where the vault key lives between unlocks.
protocol VaultKeyStore: Sendable {
    func save(key: Data) throws
    /// Returns nil when there is no item or the user cancelled authentication.
    func load(reason: String) async throws -> Data?
    func delete()
}

struct KeychainError: LocalizedError, CustomStringConvertible {
    let status: OSStatus
    var description: String { "Keychain error \(status)" }
    var errorDescription: String? { description }
}

/// The real store: device-only Keychain item behind Face ID / Touch ID / passcode.
struct KeychainVault: VaultKeyStore {
    static let service = "com.spencermcguire.halord.vault"
    static let account = "vault-key"

    private static var baseQuery: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    func save(key: Data) throws {
        delete()
        var cfError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, .userPresence, &cfError
        ) else {
            throw cfError?.takeRetainedValue() ?? KeychainError(status: errSecParam)
        }
        var query = Self.baseQuery
        query[kSecValueData as String] = key
        query[kSecAttrAccessControl as String] = access
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw KeychainError(status: status) }
    }

    func load(reason: String) async throws -> Data? {
        try await Task.detached {
            let context = LAContext()
            context.localizedReason = reason
            var query = Self.baseQuery
            query[kSecReturnData as String] = true
            query[kSecMatchLimit as String] = kSecMatchLimitOne
            query[kSecUseAuthenticationContext as String] = context
            var result: CFTypeRef?
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            switch status {
            case errSecSuccess: return result as? Data
            case errSecItemNotFound, errSecUserCanceled, errSecAuthFailed: return nil
            default: throw KeychainError(status: status)
            }
        }.value
    }

    func delete() {
        SecItemDelete(Self.baseQuery as CFDictionary)
    }
}

/// In-memory store for unit tests.
final class EphemeralKeyStore: VaultKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var _stored: Data?

    var stored: Data? {
        get { lock.withLock { _stored } }
        set { lock.withLock { _stored = newValue } }
    }

    func save(key: Data) throws { stored = key }
    func load(reason: String) async throws -> Data? { stored }
    func delete() { stored = nil }
}

/// Never stores anything: unlocking always goes through the passphrase (UI tests).
struct NullKeyStore: VaultKeyStore {
    func save(key: Data) throws {}
    func load(reason: String) async throws -> Data? { nil }
    func delete() {}
}
