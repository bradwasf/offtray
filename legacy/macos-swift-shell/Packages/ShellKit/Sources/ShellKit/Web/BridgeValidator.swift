import Foundation

/// A validated `WebToShell` message.
public enum BridgeMessage: Equatable, Sendable {
    case openExternal(URL)
    case uiReady
    case showHostSettings
}

public enum BridgeRejection: String, Error, Equatable, Sendable {
    case notMainFrame
    case untrustedOrigin
    case notAnObject
    case tooLarge
    case missingType
    case unknownType
    case unexpectedField
    case invalidField
    case forbiddenScheme
}

/// Where a script message came from, as reported by WebKit.
public struct BridgeContext: Sendable, Equatable {
    public var isMainFrame: Bool
    /// `WKFrameInfo.securityOrigin` of the sending frame.
    public var frameOrigin: Origin?
    /// The web view's current main-frame URL.
    public var pageURL: URL?

    public init(isMainFrame: Bool, frameOrigin: Origin?, pageURL: URL?) {
        self.isMainFrame = isMainFrame
        self.frameOrigin = frameOrigin
        self.pageURL = pageURL
    }
}

/// Validation for the single `shell` script-message handler. Only the three
/// contract message types are accepted, only from the main frame at the
/// trusted origin, with no extra fields and bounded size.
public struct BridgeValidator: Sendable {
    public static let handlerName = "shell"
    public static let maxMessageBytes = 16 * 1024
    public static let maxURLLength = 8192

    public let trustedOrigin: Origin
    public init(trustedOrigin: Origin) { self.trustedOrigin = trustedOrigin }

    /// `body` is the object WebKit produced from the posted JS value
    /// (NSDictionary / NSString / NSNumber / NSArray / NSNull).
    public func validate(body: Any, context: BridgeContext) -> Result<BridgeMessage, BridgeRejection> {
        guard context.isMainFrame else { return .failure(.notMainFrame) }
        guard context.frameOrigin == trustedOrigin, let page = context.pageURL, trustedOrigin.matches(page) else {
            return .failure(.untrustedOrigin)
        }
        guard let object = body as? [String: Any] else { return .failure(.notAnObject) }
        guard JSONSerialization.isValidJSONObject(object),
            let encoded = try? JSONSerialization.data(withJSONObject: object),
            encoded.count <= Self.maxMessageBytes
        else { return .failure(.tooLarge) }
        guard let type = object["type"] as? String else { return .failure(.missingType) }

        func onlyKeys(_ allowed: Set<String>) -> Bool { Set(object.keys).isSubset(of: allowed) }

        switch type {
        case "ui_ready":
            return onlyKeys(["type"]) ? .success(.uiReady) : .failure(.unexpectedField)
        case "show_host_settings":
            return onlyKeys(["type"]) ? .success(.showHostSettings) : .failure(.unexpectedField)
        case "open_external":
            guard onlyKeys(["type", "url"]) else { return .failure(.unexpectedField) }
            // NSNumber/NSNull must not be coerced into a string.
            guard let raw = object["url"] as? String, raw.utf16.count <= Self.maxURLLength else {
                return .failure(.invalidField)
            }
            switch ExternalURLPolicy.validate(string: raw) {
            case .success(let url): return .success(.openExternal(url))
            case .failure(.forbiddenScheme): return .failure(.forbiddenScheme)
            case .failure: return .failure(.invalidField)
            }
        default:
            return .failure(.unknownType)
        }
    }
}
