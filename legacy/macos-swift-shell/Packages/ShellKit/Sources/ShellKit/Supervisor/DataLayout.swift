import Foundation

/// The per-install data directory:
///
///     <root>/                 0700, handed to the server as `dataDir`;
///                             the server owns everything except:
///     <root>/shell/           0700, shell-owned state
///         instance.lock       single-instance flock
///         server.pid          pid + start time of the running server
///         state.json          preferred port from the last run (0600)
///     <root>/logs/            0700
///         server.log[.1.2]    server stderr, size-capped and rotated (0600)
///
/// In release builds `<root>` is `~/Library/Application Support/<bundleId>/`
/// as resolved inside the app's sandbox container.
public struct DataLayout: Equatable, Sendable {
    public let root: URL

    public init(root: URL) { self.root = root }

    public static func standard(bundleId: String, fileManager: FileManager = .default) throws -> DataLayout {
        let support = try fileManager.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        return DataLayout(root: support.appendingPathComponent(bundleId, isDirectory: true))
    }

    public var shellDirectory: URL { root.appendingPathComponent("shell", isDirectory: true) }
    public var logsDirectory: URL { root.appendingPathComponent("logs", isDirectory: true) }
    public var lockURL: URL { shellDirectory.appendingPathComponent("instance.lock") }
    public var pidURL: URL { shellDirectory.appendingPathComponent("server.pid") }
    public var stateURL: URL { shellDirectory.appendingPathComponent("state.json") }
    public var serverLogURL: URL { logsDirectory.appendingPathComponent("server.log") }

    /// Creates the directories with mode 0700 and tightens them if they exist
    /// with looser permissions.
    public func prepare(fileManager: FileManager = .default) throws {
        for dir in [root, shellDirectory, logsDirectory] {
            try fileManager.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try fileManager.setAttributes([.posixPermissions: 0o700], ofItemAtPath: dir.path)
        }
    }

    public func permissions(of url: URL) -> Int? {
        (try? FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber)?.intValue
    }
}

/// Small shell-owned state that survives restarts. Nothing secret.
public struct ShellState: Codable, Equatable, Sendable {
    public var preferredPort: Int

    public init(preferredPort: Int = 0) { self.preferredPort = preferredPort }

    public static func load(from url: URL) -> ShellState {
        guard let data = try? Data(contentsOf: url),
            let state = try? JSONDecoder().decode(ShellState.self, from: data),
            (0...65535).contains(state.preferredPort)
        else { return ShellState() }
        return state
    }

    public func save(to url: URL) throws {
        let data = try JSONEncoder().encode(self)
        try data.write(to: url, options: [.atomic])
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }
}
