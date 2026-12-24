import Foundation
import Security

/// Minimal generic-password Keychain wrapper.
enum Keychain {
    private static let service = "com.nichokas.SDAT"

    static func get(_ key: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var out: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &out) == errSecSuccess,
              let data = out as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    /// Deletes every item this app stored.
    static func wipe() {
        SecItemDelete([kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service] as CFDictionary)
    }

    @discardableResult
    static func set(_ key: String, _ value: String?) -> Bool {
        let base: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
        ]
        guard let value else {
            let status = SecItemDelete(base as CFDictionary)
            return status == errSecSuccess || status == errSecItemNotFound
        }
        let attrs: [String: Any] = [
            kSecValueData as String: Data(value.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        let status = SecItemUpdate(base as CFDictionary, attrs as CFDictionary)
        if status == errSecItemNotFound {
            var add = base
            add[kSecValueData as String] = attrs[kSecValueData as String]
            add[kSecAttrAccessible as String] = attrs[kSecAttrAccessible as String]
            return SecItemAdd(add as CFDictionary, nil) == errSecSuccess
        }
        return status == errSecSuccess
    }
}

/// TIDAL session kept in the Keychain; read by tonearm-core through the TokenStore callback.
final class KeychainTokenStore: TokenStore, @unchecked Sendable {
    private struct StoredSession: Codable {
        let refreshToken: String
        let userId: String
    }

    private static let sessionKey = "tidal.session"
    private static let legacyRefreshKey = "tidal.refresh_token"
    private static let legacyUserKey = "tidal.user_id"
    private let lock = NSLock()
    private var loaded = false
    private var cached: StoredSession?

    private func readSession() -> StoredSession? {
        lock.lock()
        defer { lock.unlock() }
        if loaded { return cached }
        let session: StoredSession?
        if let raw = Keychain.get(Self.sessionKey),
           let data = raw.data(using: .utf8),
           let decoded = try? JSONDecoder().decode(StoredSession.self, from: data)
        {
            session = decoded
        } else if let refresh = Keychain.get(Self.legacyRefreshKey) {
            session = StoredSession(refreshToken: refresh, userId: Keychain.get(Self.legacyUserKey) ?? "")
        } else {
            session = nil
        }
        // Only cache a successful read; transient Keychain errors (e.g. before first unlock) retry.
        if let session {
            cached = session
            loaded = true
        }
        return session
    }

    func credentials() -> LoginTokens? {
        readSession().map { LoginTokens(refreshToken: $0.refreshToken, userId: $0.userId) }
    }

    func refreshToken() -> String? { readSession()?.refreshToken }
    func userId() -> String? { readSession()?.userId }

    func save(_ tokens: LoginTokens) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        let session = StoredSession(refreshToken: tokens.refreshToken, userId: tokens.userId)
        guard let data = try? JSONEncoder().encode(session),
              Keychain.set(Self.sessionKey, String(decoding: data, as: UTF8.self)) else { return false }
        Keychain.set(Self.legacyRefreshKey, nil)
        Keychain.set(Self.legacyUserKey, nil)
        cached = session
        loaded = true
        return true
    }

    func clear() {
        lock.lock()
        defer { lock.unlock() }
        Keychain.set(Self.sessionKey, nil)
        Keychain.set(Self.legacyRefreshKey, nil)
        Keychain.set(Self.legacyUserKey, nil)
        cached = nil
        loaded = true
    }
}
