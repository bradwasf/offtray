//! Default-deny request policy for the main webview, expressed as a `WebKit`
//! content rule list (`WKContentRuleList`) and as an equivalent Rust model
//! so the matrix can be unit-tested without a webview.
//!
//! Allowed: the active origin; `blob:` URLs it created; `data:` images and
//! fonts (inline mail images). While the UI has sent
//! `remote_images { enabled: true }`, `https:` **images** are allowed too
//! (nothing else). Everything else is blocked, including other loopback
//! ports. This layer sits under the navigation policy and the UI's own CSP
//! and sandboxed mail frames; it is a second, independent control.

use serde_json::{Value, json};

use crate::origin::Origin;

/// Identifier under which the compiled list is stored by `WebKit`.
pub const RULE_LIST_ID: &str = "offtray-origin-lock";

/// `WebKit` content-blocker resource types (the subset the model needs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType {
    Document,
    Image,
    StyleSheet,
    Script,
    Font,
    Raw,
    SvgDocument,
    Media,
    Popup,
    Ping,
    Fetch,
    WebSocket,
    Other,
}

impl ResourceType {
    pub fn webkit_name(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Image => "image",
            Self::StyleSheet => "style-sheet",
            Self::Script => "script",
            Self::Font => "font",
            Self::Raw => "raw",
            Self::SvgDocument => "svg-document",
            Self::Media => "media",
            Self::Popup => "popup",
            Self::Ping => "ping",
            Self::Fetch => "fetch",
            Self::WebSocket => "websocket",
            Self::Other => "other",
        }
    }
}

fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        if "\\^$.|?*+()[]{}".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The content rule list source (JSON) for `origin`.
pub fn content_rules(origin: &Origin, allow_remote_https_images: bool) -> String {
    let serialized = regex_escape(&origin.serialized());
    let mut rules = vec![
        json!({ "trigger": { "url-filter": ".*" }, "action": { "type": "block" } }),
        json!({ "trigger": { "url-filter": format!("^{serialized}/") }, "action": { "type": "ignore-previous-rules" } }),
        json!({ "trigger": { "url-filter": format!("^blob:{serialized}/") }, "action": { "type": "ignore-previous-rules" } }),
        json!({ "trigger": { "url-filter": "^data:", "resource-type": ["image", "font"] }, "action": { "type": "ignore-previous-rules" } }),
    ];
    if allow_remote_https_images {
        rules.push(json!({
            "trigger": { "url-filter": "^https://", "resource-type": ["image"] },
            "action": { "type": "ignore-previous-rules" }
        }));
    }
    Value::Array(rules).to_string()
}

/// The Rust model of [`content_rules`]: is a load of `url` with `kind` allowed?
pub fn request_allowed(
    origin: &Origin,
    allow_remote_https_images: bool,
    url: &str,
    kind: ResourceType,
) -> bool {
    let prefix = format!("{}/", origin.serialized());
    let lower = url.to_ascii_lowercase();
    if lower.starts_with(&prefix) || lower.starts_with(&format!("blob:{prefix}")) {
        return true;
    }
    if lower.starts_with("data:") && matches!(kind, ResourceType::Image | ResourceType::Font) {
        return true;
    }
    allow_remote_https_images && lower.starts_with("https://") && kind == ResourceType::Image
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// Evaluates the JSON rule list the way `WebKit` does (last matching rule
    /// wins; `ignore-previous-rules` cancels earlier blocks), with the
    /// `regex` crate, case-insensitively (`WebKit`'s default).
    fn evaluate(rules_json: &str, url: &str, kind: ResourceType) -> bool {
        let rules: Vec<Value> = serde_json::from_str(rules_json).unwrap();
        let mut blocked = false;
        for rule in rules {
            let trigger = &rule["trigger"];
            let filter = trigger["url-filter"].as_str().unwrap();
            let re = regex::RegexBuilder::new(filter)
                .case_insensitive(true)
                .build()
                .unwrap();
            let type_ok = trigger["resource-type"]
                .as_array()
                .is_none_or(|types| types.iter().any(|t| t.as_str() == Some(kind.webkit_name())));
            if re.is_match(url) && type_ok {
                match rule["action"]["type"].as_str().unwrap() {
                    "block" => blocked = true,
                    "ignore-previous-rules" => blocked = false,
                    other => panic!("unexpected action {other}"),
                }
            }
        }
        !blocked
    }

    #[test]
    fn rules_and_model_agree_on_the_matrix() {
        use ResourceType::*;
        let origins = [
            Origin::trusted_loopback("http://127.0.0.1:48123", 48123).unwrap(),
            Origin::parse("https://mail.example.com").unwrap(),
            Origin::parse("https://mail.example.com:8443").unwrap(),
        ];
        let kinds = [
            Document,
            Image,
            StyleSheet,
            Script,
            Font,
            Raw,
            SvgDocument,
            Media,
            Popup,
            Ping,
            Fetch,
            WebSocket,
            Other,
        ];
        let urls = |o: &Origin| {
            let s = o.serialized();
            vec![
                format!("{s}/"),
                format!("{s}/app.js"),
                format!("{s}/api/v1/events"),
                format!("blob:{s}/6f9c1d2e"),
                format!("{s}.evil.example/"),
                format!("{s}0/"),
                "http://127.0.0.1:48124/".to_owned(),
                "http://localhost:48123/".to_owned(),
                "https://tracker.example/pixel.gif".to_owned(),
                "http://tracker.example/pixel.gif".to_owned(),
                "data:image/png;base64,AAAA".to_owned(),
                "data:text/html,<script>".to_owned(),
                "blob:https://evil.example/x".to_owned(),
                "wss://evil.example/socket".to_owned(),
                "ipc://localhost/shell_post".to_owned(),
                "file:///etc/hosts".to_owned(),
            ]
        };
        for origin in &origins {
            for images in [false, true] {
                let json = content_rules(origin, images);
                for url in urls(origin) {
                    for kind in kinds {
                        assert_eq!(
                            evaluate(&json, &url, kind),
                            request_allowed(origin, images, &url, kind),
                            "{origin} images={images} {url} {kind:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn expected_decisions() {
        use ResourceType::*;
        let o = Origin::trusted_loopback("http://127.0.0.1:48123", 48123).unwrap();
        let allowed = |images, url: &str, kind| request_allowed(&o, images, url, kind);
        assert!(allowed(false, "http://127.0.0.1:48123/app.js", Script));
        assert!(allowed(false, "blob:http://127.0.0.1:48123/x", Raw));
        assert!(allowed(false, "data:image/gif;base64,R0lG", Image));
        assert!(!allowed(false, "data:text/html,x", Document));
        assert!(!allowed(false, "http://127.0.0.1:48124/pixel.png", Image));
        assert!(!allowed(false, "https://example.com/pixel.png", Image));
        assert!(allowed(true, "https://example.com/pixel.png", Image));
        assert!(!allowed(true, "http://example.com/pixel.png", Image));
        assert!(!allowed(true, "https://example.com/data.json", Fetch));
        assert!(!allowed(true, "https://example.com/x.css", StyleSheet));
        assert!(!allowed(true, "https://example.com/", Document));
        // The rule list blocks remote images by default and says so.
        assert!(!content_rules(&o, false).contains("https://"));
        assert!(content_rules(&o, true).contains("^https://"));
        assert!(content_rules(&o, false).contains(r"^http://127\\.0\\.0\\.1:48123/"));
    }
}
