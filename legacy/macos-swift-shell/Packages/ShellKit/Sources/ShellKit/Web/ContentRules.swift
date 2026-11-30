import Foundation

/// `WKContentRuleList` source that blocks every subresource load except the
/// trusted origin. This is a second, independent layer under the navigation
/// policy and the web UI's own CSP.
///
/// - `data:` is allowed for images and fonts only (mail frames render inline
///   images as `data:` URLs; no network request is involved).
/// - `blob:` URLs minted by the trusted origin are allowed.
/// - `allowRemoteHTTPSImages` adds `https:` images only. It exists for the
///   case where the owner explicitly loads remote images in one message; it
///   is off by default and is not reachable from the web UI today (the
///   contract has no message for it; see README).
public enum ContentRules {
    public static let identifier = "shell-origin-lock"

    static func regexEscape(_ s: String) -> String {
        var out = ""
        for ch in s {
            if "\\^$.|?*+()[]{}".contains(ch) { out.append("\\") }
            out.append(ch)
        }
        return out
    }

    public static func json(trustedOrigin: Origin, allowRemoteHTTPSImages: Bool = false) -> String {
        let originPattern = "^" + regexEscape(trustedOrigin.serialized) + "/"
        let blobPattern = "^blob:" + regexEscape(trustedOrigin.serialized) + "/"
        var rules: [[String: Any]] = [
            ["trigger": ["url-filter": ".*"], "action": ["type": "block"]],
            ["trigger": ["url-filter": originPattern], "action": ["type": "ignore-previous-rules"]],
            ["trigger": ["url-filter": blobPattern], "action": ["type": "ignore-previous-rules"]],
            [
                "trigger": ["url-filter": "^data:", "resource-type": ["image", "font"]],
                "action": ["type": "ignore-previous-rules"],
            ],
        ]
        if allowRemoteHTTPSImages {
            rules.append([
                "trigger": ["url-filter": "^https://", "resource-type": ["image"]],
                "action": ["type": "ignore-previous-rules"],
            ])
        }
        let data = try! JSONSerialization.data(withJSONObject: rules, options: [.sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self)
    }
}
