import Foundation
import LocalAuthentication
import Security

/// Minimal secret storage interface used by the broker and the database-key
/// provider. Every store is bound to exactly one Keychain service.
public protocol SecretStore: Sendable {
    func read(account: String) throws -> Data?
    func write(account: String, data: Data) throws
    /// Idempotent: deleting a missing item succeeds.
    func delete(account: String) throws
    /// Deletes every item of this store's service. Returns how many were removed.
    @discardableResult func deleteAll() throws -> Int
}

public struct KeychainError: Error, Equatable, CustomStringConvertible {
    public let status: OSStatus
    public let operation: String

    /// The operation needed user interaction (an access prompt) and the store
    /// was configured not to allow it.
    public var wouldPrompt: Bool {
        status == errSecInteractionNotAllowed || status == errSecAuthFailed || status == errSecUserCanceled
    }

    public var description: String {
        let message = SecCopyErrorMessageString(status, nil) as String? ?? "unknown"
        return "Keychain \(operation) failed (\(status): \(message))"
    }
}

public enum KeychainInteraction {
    /// Makes every file-based Keychain operation in this process fail with
    /// `errSecInteractionNotAllowed` instead of showing an access prompt.
    /// Used by tests and the smoke test only; the app itself must be able to
    /// show the standard prompt. (The API is deprecated but is the only
    /// switch that covers legacy-keychain ACL prompts.)
    public static func disableForProcess() {
        // Called through a protocol requirement so the deliberate use of a
        // deprecated API does not produce a warning at every build.
        (LegacyKeychainSwitch.self as LegacyInteractionSwitch.Type).disableUserInteraction()
    }
}

private protocol LegacyInteractionSwitch {
    static func disableUserInteraction()
}

private enum LegacyKeychainSwitch: LegacyInteractionSwitch {
    @available(macOS, deprecated: 10.10)
    static func disableUserInteraction() {
        SecKeychainSetUserInteractionAllowed(false)
    }
}

/// Service names are the bundle id plus a purpose suffix. Tests and smoke
/// runs use a distinct base (`<bundleId>.tests…`) so they can never touch the
/// real items; debug builds use `<bundleId>.dev`.
public struct KeychainNamespace: Equatable, Sendable {
    public let base: String
    public init(base: String) { self.base = base }

    public static func production(bundleId: String) -> KeychainNamespace { .init(base: bundleId) }
    public static func development(bundleId: String) -> KeychainNamespace { .init(base: bundleId + ".dev") }
    public static func tests(bundleId: String, run: String) -> KeychainNamespace {
        .init(base: bundleId + ".tests." + run)
    }

    /// Holds the 256-bit database key.
    public var databaseService: String { base + ".database" }
    /// Holds provider credentials the server stores through `secret.set`.
    public var secretsService: String { base + ".secrets" }
}

/// Generic-password items in the user's login Keychain:
/// `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never synchronizable,
/// one fixed service per store. See README "Keychain" for why the
/// data-protection keychain is not used yet.
public struct KeychainStore: SecretStore {
    public let service: String
    /// When false, any operation that would show an access prompt fails with
    /// `KeychainError.wouldPrompt` instead. Tests and smoke runs use false.
    public let allowUserInteraction: Bool

    /// Upper bound on any single item; the broker enforces tighter limits.
    public static let maxItemBytes = 512 * 1024

    public init(service: String, allowUserInteraction: Bool) {
        precondition(!service.isEmpty)
        self.service = service
        self.allowUserInteraction = allowUserInteraction
    }

    private func baseQuery(account: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrSynchronizable as String: kCFBooleanFalse as Any,
        ]
        if let account { query[kSecAttrAccount as String] = account }
        if !allowUserInteraction {
            let context = LAContext()
            context.interactionNotAllowed = true
            query[kSecUseAuthenticationContext as String] = context
        }
        return query
    }

    public func read(account: String) throws -> Data? {
        var query = baseQuery(account: account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let data = result as? Data else { throw KeychainError(status: errSecInternalError, operation: "read") }
            return data
        case errSecItemNotFound:
            return nil
        default:
            throw KeychainError(status: status, operation: "read")
        }
    }

    public func write(account: String, data: Data) throws {
        guard data.count <= Self.maxItemBytes else { throw KeychainError(status: errSecParam, operation: "write") }
        var add = baseQuery(account: account)
        add[kSecValueData as String] = data
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        add[kSecAttrLabel as String] = service
        let status = SecItemAdd(add as CFDictionary, nil)
        switch status {
        case errSecSuccess:
            return
        case errSecDuplicateItem:
            let attributes: [String: Any] = [kSecValueData as String: data]
            let update = SecItemUpdate(baseQuery(account: account) as CFDictionary, attributes as CFDictionary)
            guard update == errSecSuccess else { throw KeychainError(status: update, operation: "update") }
        default:
            throw KeychainError(status: status, operation: "add")
        }
    }

    public func delete(account: String) throws {
        let status = SecItemDelete(baseQuery(account: account) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw KeychainError(status: status, operation: "delete")
        }
    }

    @discardableResult
    public func deleteAll() throws -> Int {
        // The file-based keychain may delete only one match per call, so loop
        // until nothing matches. The bound guards against a misbehaving API.
        var removed = 0
        for _ in 0..<10_000 {
            let status = SecItemDelete(baseQuery(account: nil) as CFDictionary)
            if status == errSecItemNotFound { return removed }
            guard status == errSecSuccess else { throw KeychainError(status: status, operation: "deleteAll") }
            removed += 1
        }
        return removed
    }
}

/// In-memory store for tests and previews.
public final class InMemorySecretStore: SecretStore, @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String: Data] = [:]
    public private(set) var failNextOperation = false

    public init() {}

    public var count: Int { lock.withLock { items.count } }
    public func setFailNextOperation() { lock.withLock { failNextOperation = true } }

    private func checkFailure(_ operation: String) throws {
        if failNextOperation {
            failNextOperation = false
            throw KeychainError(status: errSecIO, operation: operation)
        }
    }

    public func read(account: String) throws -> Data? {
        try lock.withLock {
            try checkFailure("read")
            return items[account]
        }
    }

    public func write(account: String, data: Data) throws {
        try lock.withLock {
            try checkFailure("write")
            items[account] = data
        }
    }

    public func delete(account: String) throws {
        try lock.withLock {
            try checkFailure("delete")
            items[account] = nil
        }
    }

    public func deleteAll() throws -> Int {
        try lock.withLock {
            try checkFailure("deleteAll")
            let n = items.count
            items.removeAll()
            return n
        }
    }
}
