import Foundation

/// Which URLs may ever leave the app for the system browser.
public enum ExternalURLPolicy {
    public static let allowedSchemes: Set<String> = ["http", "https", "mailto"]
    public static let maxLength = 8192

    public enum Rejection: String, Error, Sendable {
        case tooLong, forbiddenScheme, malformed, credentialsInURL
    }

    public static func validate(_ url: URL) -> Result<URL, Rejection> {
        let string = url.absoluteString
        guard string.utf16.count <= maxLength else { return .failure(.tooLong) }
        guard let scheme = url.scheme?.lowercased(), allowedSchemes.contains(scheme) else {
            return .failure(.forbiddenScheme)
        }
        // Whitespace and control characters have no business in a link we
        // hand to another application.
        guard
            !string.unicodeScalars.contains(where: {
                $0.properties.isWhitespace || $0.properties.generalCategory.isControlOrFormat
            })
        else { return .failure(.malformed) }
        guard let c = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return .failure(.malformed) }
        switch scheme {
        case "http", "https":
            guard let host = c.percentEncodedHost, !host.isEmpty else { return .failure(.malformed) }
            // `https://bank.example@evil.example/` style links are refused.
            guard c.user == nil, c.password == nil else { return .failure(.credentialsInURL) }
        default:  // mailto
            guard !c.path.isEmpty, c.host == nil else { return .failure(.malformed) }
        }
        return .success(url)
    }

    public static func validate(string: String) -> Result<URL, Rejection> {
        guard string.utf16.count <= maxLength else { return .failure(.tooLong) }
        // Check the raw string: URL(string:) would silently percent-encode
        // spaces and bidi overrides, hiding them from the check below.
        guard
            !string.unicodeScalars.contains(where: {
                $0.properties.isWhitespace || $0.properties.generalCategory.isControlOrFormat
            })
        else { return .failure(.malformed) }
        guard let url = URL(string: string) else { return .failure(.malformed) }
        return validate(url)
    }
}

public enum NavigationKind: Sendable, Equatable {
    case linkActivated, formSubmitted, backForward, reload, formResubmitted, other
}

public enum NavigationTarget: Sendable, Equatable {
    case mainFrame, subframe, newWindow
}

public struct NavigationRequest: Sendable, Equatable {
    public var url: URL?
    public var kind: NavigationKind
    public var target: NavigationTarget
    /// The navigation was started by the main frame and that frame is at the trusted origin.
    public var sourceIsTrustedMainFrame: Bool
    /// A real mouse or key event happened in the window within the activation window.
    public var hasUserActivation: Bool
    /// `<a download>` or equivalent.
    public var wantsDownload: Bool

    public init(
        url: URL?, kind: NavigationKind, target: NavigationTarget, sourceIsTrustedMainFrame: Bool,
        hasUserActivation: Bool, wantsDownload: Bool = false
    ) {
        self.url = url
        self.kind = kind
        self.target = target
        self.sourceIsTrustedMainFrame = sourceIsTrustedMainFrame
        self.hasUserActivation = hasUserActivation
        self.wantsDownload = wantsDownload
    }
}

public enum NavigationCancelReason: String, Sendable, Equatable {
    case noURL
    case foreignOrigin
    case forbiddenScheme
    case newWindowDenied
    case untrustedSource
    case noUserActivation
    case subframeNavigation
    case downloadNotAllowed
    case invalidExternalURL
}

public enum NavigationDecision: Sendable, Equatable {
    /// Load it. `javaScript` is true only for documents at the trusted origin.
    case allow(javaScript: Bool)
    /// Hand to the download flow (save panel, quarantine, never auto-open).
    case download
    /// Cancel in the web view and open in the default browser.
    case openExternally(URL)
    case cancel(NavigationCancelReason)
}

/// The navigation allowlist. Pure: all inputs are explicit so every branch is
/// covered by the policy matrix in the tests.
public struct NavigationPolicy: Sendable {
    public let trustedOrigin: Origin

    public init(trustedOrigin: Origin) { self.trustedOrigin = trustedOrigin }

    public func decide(_ request: NavigationRequest) -> NavigationDecision {
        guard let url = request.url else { return .cancel(.noURL) }
        let scheme = url.scheme?.lowercased() ?? ""

        switch request.target {
        case .mainFrame:
            if trustedOrigin.matches(url) {
                if request.wantsDownload {
                    return request.sourceIsTrustedMainFrame ? .download : .cancel(.downloadNotAllowed)
                }
                return .allow(javaScript: true)
            }
            return external(url, scheme: scheme, request: request, otherwise: .foreignOrigin)

        case .newWindow:
            // window.open and target=_blank never create a web view. A real
            // click on an external link from the trusted UI goes to the browser.
            return external(url, scheme: scheme, request: request, otherwise: .newWindowDenied)

        case .subframe:
            if scheme == "about", url.absoluteString == "about:srcdoc" || url.absoluteString == "about:blank" {
                return .allow(javaScript: false)
            }
            if trustedOrigin.matches(url), !request.wantsDownload { return .allow(javaScript: true) }
            return .cancel(.subframeNavigation)
        }
    }

    private func external(
        _ url: URL, scheme: String, request: NavigationRequest, otherwise: NavigationCancelReason
    ) -> NavigationDecision {
        guard ExternalURLPolicy.allowedSchemes.contains(scheme) else { return .cancel(.forbiddenScheme) }
        guard request.kind == .linkActivated else { return .cancel(otherwise) }
        guard request.sourceIsTrustedMainFrame else { return .cancel(.untrustedSource) }
        guard request.hasUserActivation else { return .cancel(.noUserActivation) }
        switch ExternalURLPolicy.validate(url) {
        case .success(let valid): return .openExternally(valid)
        case .failure: return .cancel(.invalidExternalURL)
        }
    }

    public enum ResponseDecision: Sendable, Equatable {
        case allow, download, cancel
    }

    /// Response policy: attachments and unrenderable types from the trusted
    /// origin become downloads (main frame only); anything else foreign is cancelled.
    public func decideResponse(url: URL?, isMainFrame: Bool, canShowMIMEType: Bool, isAttachment: Bool)
        -> ResponseDecision
    {
        guard let url else { return .cancel }
        guard trustedOrigin.matches(url) else {
            if url.scheme == "about" { return .allow }
            return .cancel
        }
        if isAttachment || !canShowMIMEType { return isMainFrame ? .download : .cancel }
        return .allow
    }
}

/// Browsers grant "transient user activation" for a few seconds after a real
/// click or key press. The shell applies the same idea to anything that leaves
/// the app (`open_external`, link activation to the browser).
public struct UserActivation: Sendable, Equatable {
    public static let window: TimeInterval = 5

    public private(set) var lastInputAt: TimeInterval?

    public init(lastInputAt: TimeInterval? = nil) { self.lastInputAt = lastInputAt }

    public mutating func record(at time: TimeInterval) { lastInputAt = time }

    public func isActive(now: TimeInterval) -> Bool {
        guard let last = lastInputAt else { return false }
        return now >= last && now - last <= Self.window
    }
}

/// Rate limit for opening external URLs, so a misbehaving page cannot spray
/// the browser even inside an activation window.
public struct ExternalOpenGate: Sendable, Equatable {
    public static let minimumInterval: TimeInterval = 1
    public private(set) var lastOpenAt: TimeInterval?

    public init() {}

    public enum Verdict: Equatable, Sendable { case permit, noUserActivation, rateLimited }

    public mutating func evaluate(now: TimeInterval, activation: UserActivation) -> Verdict {
        guard activation.isActive(now: now) else { return .noUserActivation }
        if let last = lastOpenAt, now - last < Self.minimumInterval { return .rateLimited }
        lastOpenAt = now
        return .permit
    }
}
