import Foundation

/// Swift side of `packages/contracts/src/desktop-ipc.ts`. A contract-drift
/// test compares the constants and enums below with the TypeScript source.
public enum DesktopIPC {
    public static let protocolVersion = 1
    /// Maximum accepted length of one server -> shell line. The largest valid
    /// message is a `secret.set` with a 65 536-unit value, which JSON-escapes
    /// to at most ~393 KiB; anything longer is not a valid message.
    public static let maxInboundLineBytes = 512 * 1024
    public static let maxSecretValueUTF16 = 65_536
    public static let maxNotifyTitleUTF16 = 120
    public static let maxNotifyBodyUTF16 = 240
}

public enum FatalCode: String, Sendable, CaseIterable {
    case badInit = "bad_init"
    case databaseKeyRejected = "database_key_rejected"
    case migrationFailed = "migration_failed"
    case portUnavailable = "port_unavailable"
    case `internal` = "internal"
}

/// A decoded, validated server -> shell message.
public enum ServerMessage: Equatable, Sendable {
    case ready(protocolVersion: Int, port: Int, origin: String, serverVersion: String)
    case fatal(code: FatalCode, message: String)
    case secretGet(id: Int, key: SecretKey)
    case secretSet(id: Int, key: SecretKey, value: Redacted<String>)
    case secretDelete(id: Int, key: SecretKey)
    case badge(count: Int)
    case notify(title: String, body: String)
    /// A syntactically valid message whose `type` this shell does not know.
    /// Ignored (and counted) for forward compatibility.
    case unknown(type: String)
}

public enum ProtocolDecodeError: Error, Equatable, Sendable {
    /// Not valid UTF-8 JSON, not an object, or no string `type`.
    case malformed
    /// Known `type` but a missing or invalid field.
    case invalid(type: String, field: String)
}

public enum ServerMessageDecoder {
    private struct Envelope: Decodable { let type: String }
    private struct Ready: Decodable {
        let protocolVersion: Int
        let port: Int
        let origin: String
        let serverVersion: String
        enum CodingKeys: String, CodingKey {
            case protocolVersion = "protocol"
            case port, origin, serverVersion
        }
    }
    private struct Fatal: Decodable { let code: String; let message: String }
    private struct KeyOnly: Decodable { let id: Int; let key: String }
    private struct SetSecret: Decodable { let id: Int; let key: String; let value: String }
    private struct Badge: Decodable { let count: Int }
    private struct Notify: Decodable { let title: String; let body: String }

    public static func decode(_ line: Data) -> Result<ServerMessage, ProtocolDecodeError> {
        let decoder = JSONDecoder()
        guard let envelope = try? decoder.decode(Envelope.self, from: line) else { return .failure(.malformed) }
        let type = envelope.type
        func body<T: Decodable>(_: T.Type) -> T? { try? decoder.decode(T.self, from: line) }
        func invalid(_ field: String) -> Result<ServerMessage, ProtocolDecodeError> {
            .failure(.invalid(type: type, field: field))
        }

        switch type {
        case "ready":
            guard let m = body(Ready.self) else { return invalid("shape") }
            guard m.protocolVersion == DesktopIPC.protocolVersion else { return invalid("protocol") }
            guard (1...65535).contains(m.port) else { return invalid("port") }
            guard URL(string: m.origin)?.scheme != nil else { return invalid("origin") }
            return .success(.ready(protocolVersion: m.protocolVersion, port: m.port, origin: m.origin, serverVersion: m.serverVersion))
        case "fatal":
            guard let m = body(Fatal.self) else { return invalid("shape") }
            guard let code = FatalCode(rawValue: m.code) else { return invalid("code") }
            return .success(.fatal(code: code, message: m.message))
        case "secret.get", "secret.delete":
            guard let m = body(KeyOnly.self) else { return invalid("shape") }
            guard let key = SecretKey(m.key) else { return invalid("key") }
            return .success(type == "secret.get" ? .secretGet(id: m.id, key: key) : .secretDelete(id: m.id, key: key))
        case "secret.set":
            guard let m = body(SetSecret.self) else { return invalid("shape") }
            guard let key = SecretKey(m.key) else { return invalid("key") }
            guard m.value.utf16.count <= DesktopIPC.maxSecretValueUTF16 else { return invalid("value") }
            return .success(.secretSet(id: m.id, key: key, value: Redacted(m.value)))
        case "badge":
            guard let m = body(Badge.self) else { return invalid("shape") }
            guard m.count >= 0 else { return invalid("count") }
            return .success(.badge(count: m.count))
        case "notify":
            guard let m = body(Notify.self) else { return invalid("shape") }
            guard m.title.utf16.count <= DesktopIPC.maxNotifyTitleUTF16 else { return invalid("title") }
            guard m.body.utf16.count <= DesktopIPC.maxNotifyBodyUTF16 else { return invalid("body") }
            return .success(.notify(title: m.title, body: m.body))
        default:
            // Bound what we keep of an unknown type name: it is only counted.
            return .success(.unknown(type: String(type.prefix(64))))
        }
    }
}

/// Everything the server needs to start, sent once as `init`.
public struct InitPayload: Equatable, Sendable {
    public var dataDir: String
    public var webRoot: String
    public var databaseKey: Redacted<String>
    public var bootstrapSecret: Redacted<String>
    public var preferredPort: Int
    public var demo: Bool

    public init(
        dataDir: String, webRoot: String, databaseKey: Redacted<String>, bootstrapSecret: Redacted<String>,
        preferredPort: Int, demo: Bool
    ) {
        self.dataDir = dataDir
        self.webRoot = webRoot
        self.databaseKey = databaseKey
        self.bootstrapSecret = bootstrapSecret
        self.preferredPort = preferredPort
        self.demo = demo
    }
}

/// A shell -> server message.
public enum ShellMessage: Equatable, Sendable {
    case `init`(InitPayload)
    case secretResult(id: Int, ok: Bool, value: Redacted<String>?)
    case shutdown

    /// One NDJSON line, including the terminating newline. Keys are sorted so
    /// the encoding is deterministic. JSON escaping guarantees the payload
    /// itself never contains a raw newline.
    public func encodedLine() throws -> Data {
        let object: [String: Any]
        switch self {
        case .`init`(let p):
            object = [
                "type": "init",
                "protocol": DesktopIPC.protocolVersion,
                "dataDir": p.dataDir,
                "webRoot": p.webRoot,
                "databaseKey": p.databaseKey.reveal,
                "bootstrapSecret": p.bootstrapSecret.reveal,
                "preferredPort": p.preferredPort,
                "demo": p.demo,
            ]
        case .secretResult(let id, let ok, let value):
            object = [
                "type": "secret.result",
                "id": id,
                "ok": ok,
                "value": value.map { $0.reveal as Any } ?? NSNull(),
            ]
        case .shutdown:
            object = ["type": "shutdown"]
        }
        var data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys, .withoutEscapingSlashes])
        data.append(0x0A)
        return data
    }
}
