import Foundation

/// Creates the 256-bit database key on first run and returns it afterwards.
/// The key exists only in the Keychain and, transiently, in this process and
/// the `init` message. It is never written to disk elsewhere or logged.
public struct DatabaseKeyProvider: Sendable {
    public static let account = "database-key"
    public static let keyBytes = 32

    public enum Failure: Error, Equatable {
        /// An item exists but is not a 32-byte key. It is deliberately not
        /// overwritten: replacing it would make the existing database unreadable.
        case corruptKey
    }

    public let store: SecretStore
    public init(store: SecretStore) { self.store = store }

    /// Returns the key as standard base64 (44 characters), creating it if needed.
    public func loadOrCreate() throws -> (key: Redacted<String>, created: Bool) {
        if let existing = try store.read(account: Self.account) {
            guard existing.count == Self.keyBytes else { throw Failure.corruptKey }
            return (Redacted(existing.base64EncodedString()), false)
        }
        let fresh = try SecureRandom.bytes(Self.keyBytes)
        try store.write(account: Self.account, data: fresh)
        // Read back so a silently failing store is caught before the server
        // encrypts anything with a key we could not persist.
        guard try store.read(account: Self.account) == fresh else { throw Failure.corruptKey }
        return (Redacted(fresh.base64EncodedString()), true)
    }

    public func exists() throws -> Bool { try store.read(account: Self.account) != nil }
}

/// Serves the server's `secret.get/set/delete` requests from one Keychain
/// service. Keys were already validated against the contract pattern when the
/// message was decoded (`SecretKey`); values are size-capped again here.
public final class SecretBroker: Sendable {
    public enum Request: Equatable, Sendable {
        case get(id: Int, key: SecretKey)
        case set(id: Int, key: SecretKey, value: Redacted<String>)
        case delete(id: Int, key: SecretKey)

        public var id: Int {
            switch self {
            case .get(let id, _), .set(let id, _, _), .delete(let id, _): return id
            }
        }
    }

    public static let maxValueUTF16 = DesktopIPC.maxSecretValueUTF16
    public static let maxValueBytes = 256 * 1024

    private let store: SecretStore
    private let queue = DispatchQueue(label: "shell.secret-broker")

    public init(store: SecretStore) { self.store = store }

    /// Synchronous; Keychain calls may block, so call off the main thread
    /// (see `handleAsync`).
    public func handle(_ request: Request) -> ShellMessage {
        switch request {
        case .get(let id, let key):
            do {
                guard let data = try store.read(account: key.rawValue) else {
                    return .secretResult(id: id, ok: true, value: nil)
                }
                guard data.count <= Self.maxValueBytes, let string = String(data: data, encoding: .utf8) else {
                    return .secretResult(id: id, ok: false, value: nil)
                }
                return .secretResult(id: id, ok: true, value: Redacted(string))
            } catch {
                return .secretResult(id: id, ok: false, value: nil)
            }
        case .set(let id, let key, let value):
            let plain = value.reveal
            let data = Data(plain.utf8)
            guard plain.utf16.count <= Self.maxValueUTF16, data.count <= Self.maxValueBytes else {
                return .secretResult(id: id, ok: false, value: nil)
            }
            do {
                try store.write(account: key.rawValue, data: data)
                return .secretResult(id: id, ok: true, value: nil)
            } catch {
                return .secretResult(id: id, ok: false, value: nil)
            }
        case .delete(let id, let key):
            do {
                try store.delete(account: key.rawValue)
                return .secretResult(id: id, ok: true, value: nil)
            } catch {
                return .secretResult(id: id, ok: false, value: nil)
            }
        }
    }

    /// Runs `handle` on the broker's serial queue (requests are answered in
    /// order) and delivers the reply on that queue.
    public func handleAsync(_ request: Request, reply: @escaping @Sendable (ShellMessage) -> Void) {
        queue.async { [self] in reply(handle(request)) }
    }
}
