import Foundation

/// Contract constants from `packages/contracts/src/api.ts`.
public enum ServerAPI {
    public static let prefix = "/api/v1"
    public static let healthPath = "/healthz"
    public static let exchangePath = prefix + "/auth/desktop/exchange"
    public static let sessionPath = prefix + "/auth/session"
    public static let sessionCookie = "shm_session"
    public static let sessionCookieSecure = "__Host-shm_session"
}

/// The parts of `SessionInfo` the shell cares about. The CSRF token is not
/// kept: the web UI fetches its own session info.
public struct SessionSummary: Equatable, Sendable {
    public var kind: String
    public var serverVersion: String
    public var apiVersion: String
    public var demo: Bool
}

/// A session cookie ready to install in the WKWebView cookie store. The
/// value is never logged or persisted by the shell.
public struct SessionGrant: Sendable {
    public let cookie: HTTPCookie
    public let summary: SessionSummary
}

public enum SessionHandshakeError: Error, Equatable, CustomStringConvertible {
    case healthCheckFailed(String)
    case exchangeFailed(String)
    case noSessionCookie
    case invalidSessionInfo

    public var description: String {
        switch self {
        case .healthCheckFailed(let why): return "health check failed: \(why)"
        case .exchangeFailed(let why): return "session exchange failed: \(why)"
        case .noSessionCookie: return "session exchange returned no usable session cookie"
        case .invalidSessionInfo: return "session exchange returned invalid session info"
        }
    }
}

/// Pure parsing helpers, separated for tests.
public enum SessionParsing {
    public static func isHealthy(status: Int, body: Data) -> Bool {
        guard status == 200,
            let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
            object.count == 1, object["status"] as? String == "ok"
        else { return false }
        return true
    }

    /// Picks the session cookie out of `Set-Cookie` and checks it is scoped
    /// to the trusted origin's host.
    public static func sessionCookie(setCookieHeaders: [String], origin: Origin) -> HTTPCookie? {
        let url = origin.rootURL
        for header in setCookieHeaders {
            let cookies = HTTPCookie.cookies(withResponseHeaderFields: ["Set-Cookie": header], for: url)
            for cookie in cookies {
                let expectedName = origin.scheme == "https" ? ServerAPI.sessionCookieSecure : ServerAPI.sessionCookie
                guard cookie.name == expectedName, !cookie.value.isEmpty, cookie.value.utf8.count <= 4096,
                    cookie.domain.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: ".")) == origin.host,
                    cookie.path.hasPrefix("/")
                else { continue }
                return cookie
            }
        }
        return nil
    }

    public static func sessionSummary(_ body: Data) -> SessionSummary? {
        guard let o = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
            let kind = o["kind"] as? String, kind == "desktop",
            let serverVersion = o["serverVersion"] as? String,
            let apiVersion = o["apiVersion"] as? String,
            let demo = o["demo"] as? Bool, o["csrfToken"] is String, o["sessionId"] is String
        else { return nil }
        return SessionSummary(kind: kind, serverVersion: serverVersion, apiVersion: apiVersion, demo: demo)
    }
}

/// `/healthz` then `POST /api/v1/auth/desktop/exchange`, over an ephemeral
/// URLSession that stores no cookies, uses no cache, ignores system proxies
/// and refuses redirects.
public final class SessionHandshake: NSObject, URLSessionTaskDelegate, Sendable {
    public let origin: Origin
    private let session: URLSession

    public init(origin: Origin, timeout: TimeInterval = 5) {
        self.origin = origin
        let config = URLSessionConfiguration.ephemeral
        config.httpCookieAcceptPolicy = .never
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.urlCache = nil
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.connectionProxyDictionary = [:]
        config.timeoutIntervalForRequest = timeout
        config.timeoutIntervalForResource = timeout * 2
        config.waitsForConnectivity = false
        self.session = URLSession(configuration: config)
        super.init()
    }

    deinit { session.invalidateAndCancel() }

    public func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? { nil }

    private func url(_ path: String) -> URL { URL(string: origin.serialized + path)! }

    public func checkHealth(attempts: Int = 3) async throws {
        var lastError = "no response"
        for attempt in 0..<max(attempts, 1) {
            if attempt > 0 { try await Task.sleep(for: .milliseconds(200)) }
            do {
                let (data, response) = try await session.data(for: URLRequest(url: url(ServerAPI.healthPath)), delegate: self)
                let status = (response as? HTTPURLResponse)?.statusCode ?? 0
                if SessionParsing.isHealthy(status: status, body: data) { return }
                lastError = "unexpected response (HTTP \(status))"
            } catch {
                lastError = (error as NSError).localizedDescription
            }
        }
        throw SessionHandshakeError.healthCheckFailed(lastError)
    }

    public func exchange(bootstrapSecret: Redacted<String>, deviceName: String) async throws -> SessionGrant {
        var request = URLRequest(url: url(ServerAPI.exchangePath))
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue(origin.serialized, forHTTPHeaderField: "Origin")
        request.httpBody = try JSONSerialization.data(withJSONObject: [
            "bootstrapSecret": bootstrapSecret.reveal,
            "deviceName": String(deviceName.prefix(64)),
        ])
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.data(for: request, delegate: self)
        } catch {
            throw SessionHandshakeError.exchangeFailed((error as NSError).localizedDescription)
        }
        guard let http = response as? HTTPURLResponse else { throw SessionHandshakeError.exchangeFailed("no HTTP response") }
        guard http.statusCode == 200 else { throw SessionHandshakeError.exchangeFailed("HTTP \(http.statusCode)") }
        let headers = http.value(forHTTPHeaderField: "Set-Cookie").map { [$0] } ?? []
        guard let cookie = SessionParsing.sessionCookie(setCookieHeaders: headers, origin: origin) else {
            throw SessionHandshakeError.noSessionCookie
        }
        guard let summary = SessionParsing.sessionSummary(data) else { throw SessionHandshakeError.invalidSessionInfo }
        return SessionGrant(cookie: cookie, summary: summary)
    }
}
