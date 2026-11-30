import Foundation

/// A web origin (scheme, host, port) with explicit default ports.
public struct Origin: Hashable, Sendable, CustomStringConvertible {
    public let scheme: String
    public let host: String
    public let port: Int

    public init?(scheme: String, host: String, port: Int) {
        let scheme = scheme.lowercased()
        let host = host.lowercased()
        guard !scheme.isEmpty, !host.isEmpty else { return nil }
        let resolved = port == 0 ? (Self.defaultPort(for: scheme) ?? 0) : port
        guard (1...65535).contains(resolved) else { return nil }
        self.scheme = scheme
        self.host = host
        self.port = resolved
    }

    /// The origin of a hierarchical URL. URLs that carry credentials have no
    /// usable origin here: they are treated as foreign everywhere.
    public init?(url: URL) {
        guard let c = URLComponents(url: url, resolvingAgainstBaseURL: false),
            let scheme = c.scheme, let host = c.percentEncodedHost, !host.isEmpty,
            c.user == nil, c.password == nil
        else { return nil }
        self.init(scheme: scheme, host: host, port: c.port ?? 0)
    }

    static func defaultPort(for scheme: String) -> Int? {
        switch scheme {
        case "http": return 80
        case "https": return 443
        default: return nil
        }
    }

    public var serialized: String {
        Self.defaultPort(for: scheme) == port ? "\(scheme)://\(host)" : "\(scheme)://\(host):\(port)"
    }

    public var description: String { serialized }

    /// `serialized` plus a trailing slash: the URL the shell loads.
    public var rootURL: URL { URL(string: serialized + "/")! }

    /// True when `url` belongs to exactly this origin.
    public func matches(_ url: URL) -> Bool { Origin(url: url) == self }

    /// Validates the `ready.origin` the server reported. The shell only ever
    /// trusts plain-HTTP IPv4 loopback on the port the server reported, with
    /// no path, query, fragment or credentials. A server that reports
    /// anything else is treated as broken, never followed.
    public static func trustedLoopback(_ string: String, expectedPort: Int) -> Origin? {
        guard string.utf8.count <= 64,
            let c = URLComponents(string: string),
            c.scheme == "http", c.percentEncodedHost == "127.0.0.1",
            c.user == nil, c.password == nil, c.query == nil, c.fragment == nil,
            c.percentEncodedPath.isEmpty || c.percentEncodedPath == "/",
            let port = c.port, port == expectedPort, (1...65535).contains(port)
        else { return nil }
        return Origin(scheme: "http", host: "127.0.0.1", port: port)
    }
}
