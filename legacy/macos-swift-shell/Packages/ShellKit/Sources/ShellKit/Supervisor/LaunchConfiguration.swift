import Foundation

/// How to start the server process. No secrets ever appear here: they travel
/// only in the `init` message over stdin.
public struct ServerLaunchSpec: Equatable, Sendable {
    public var executable: URL
    public var arguments: [String]
    public var workingDirectory: URL
    /// The complete child environment. The user's environment is never inherited.
    public var environment: [String: String]
    public var webRoot: URL

    public init(executable: URL, arguments: [String], workingDirectory: URL, environment: [String: String], webRoot: URL) {
        self.executable = executable
        self.arguments = arguments
        self.workingDirectory = workingDirectory
        self.environment = environment
        self.webRoot = webRoot
    }
}

/// Paths inside the app bundle:
///
///     Contents/Helpers/node                 Node runtime (signed with the JIT entitlement)
///     Contents/Resources/server/server.mjs  server entry, plus native addons
///     Contents/Resources/web/               built web UI (index.html, assets)
public struct BundleLayout: Equatable, Sendable {
    public var contentsURL: URL
    public init(contentsURL: URL) { self.contentsURL = contentsURL }

    public var nodeURL: URL { contentsURL.appendingPathComponent("Helpers/node") }
    public var serverDirectory: URL { contentsURL.appendingPathComponent("Resources/server", isDirectory: true) }
    public var serverEntry: URL { serverDirectory.appendingPathComponent("server.mjs") }
    public var webRoot: URL { contentsURL.appendingPathComponent("Resources/web", isDirectory: true) }
}

public enum LaunchResolver {
    /// Argument telling the server it runs under the desktop shell and must
    /// read `init` from stdin (`ServerMode` 'desktop-host' in the contract).
    public static let modeArgument = "--mode=desktop-host"

    /// Developer overrides, honoured only when `allowDeveloperOverrides` is
    /// true (the app passes true only in DEBUG builds).
    public enum DevVariable {
        public static let node = "SHM_DEV_NODE"
        public static let serverEntry = "SHM_DEV_SERVER_ENTRY"
        public static let webRoot = "SHM_DEV_WEB_ROOT"
    }

    public enum Failure: Error, Equatable, CustomStringConvertible {
        case missing(String)
        case notAbsolute(String)

        public var description: String {
            switch self {
            case .missing(let what): return "The bundled \(what) is missing. The app may be damaged; reinstall it."
            case .notAbsolute(let v): return "\(v) must be an absolute path"
            }
        }
    }

    public static func minimalEnvironment(home: String, temporaryDirectory: String, development: Bool) -> [String: String] {
        [
            "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "HOME": home,
            "TMPDIR": temporaryDirectory,
            "NODE_ENV": development ? "development" : "production",
        ]
    }

    public static func resolve(
        bundle: BundleLayout,
        environment: [String: String],
        allowDeveloperOverrides: Bool,
        home: String,
        temporaryDirectory: String,
        fileExists: (URL) -> Bool = { FileManager.default.fileExists(atPath: $0.path) }
    ) throws -> ServerLaunchSpec {
        var node = bundle.nodeURL
        var entry = bundle.serverEntry
        var web = bundle.webRoot
        var development = false

        if allowDeveloperOverrides {
            func override(_ name: String) throws -> URL? {
                guard let value = environment[name], !value.isEmpty else { return nil }
                guard value.hasPrefix("/") else { throw Failure.notAbsolute(name) }
                return URL(fileURLWithPath: value)
            }
            if let v = try override(DevVariable.node) { node = v; development = true }
            if let v = try override(DevVariable.serverEntry) { entry = v; development = true }
            if let v = try override(DevVariable.webRoot) { web = v; development = true }
        }

        guard fileExists(node) else { throw Failure.missing("server runtime") }
        guard fileExists(entry) else { throw Failure.missing("server") }
        guard fileExists(web) else { throw Failure.missing("web interface") }

        return ServerLaunchSpec(
            executable: node,
            arguments: [entry.path, modeArgument],
            workingDirectory: entry.deletingLastPathComponent(),
            environment: minimalEnvironment(home: home, temporaryDirectory: temporaryDirectory, development: development),
            webRoot: web
        )
    }
}
