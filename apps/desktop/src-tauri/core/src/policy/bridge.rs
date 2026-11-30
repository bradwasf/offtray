//! Validation of messages the web UI posts through
//! `window.__OFFTRAY_SHELL__.post(message)`.
//!
//! Exactly the `WebToShell` messages of the contract are accepted, field for
//! field (no extra keys, no type coercion), at most 16 KiB, and only from the
//! active main webview whose current URL is at the active origin. Tauri only
//! injects its IPC (and the per-run invoke key) into the main frame, and the
//! remote capability is scoped to the active origin; this check is the last
//! of those layers.

use serde_json::Value;
use url::Url;

use crate::origin::Origin;
use crate::policy::external;

pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeMessage {
    OpenExternal(Url),
    UiReady,
    ShowHostSettings,
    RemoteImages(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeRejection {
    WrongWebview,
    UntrustedOrigin,
    NotAnObject,
    TooLarge,
    MissingType,
    UnknownType,
    UnexpectedField,
    InvalidField,
    ForbiddenScheme,
}

impl BridgeRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WrongWebview => "wrong_webview",
            Self::UntrustedOrigin => "untrusted_origin",
            Self::NotAnObject => "not_an_object",
            Self::TooLarge => "too_large",
            Self::MissingType => "missing_type",
            Self::UnknownType => "unknown_type",
            Self::UnexpectedField => "unexpected_field",
            Self::InvalidField => "invalid_field",
            Self::ForbiddenScheme => "forbidden_scheme",
        }
    }
}

/// Where a bridge call came from, as far as the shell can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeContext {
    /// The calling webview is the active main webview.
    pub is_active_webview: bool,
    /// The webview's current URL.
    pub page_url: Option<Url>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeValidator {
    origin: Origin,
}

impl BridgeValidator {
    pub fn new(origin: Origin) -> Self {
        Self { origin }
    }

    pub fn validate(
        &self,
        body: &Value,
        context: &BridgeContext,
    ) -> Result<BridgeMessage, BridgeRejection> {
        if !context.is_active_webview {
            return Err(BridgeRejection::WrongWebview);
        }
        if !context
            .page_url
            .as_ref()
            .is_some_and(|u| self.origin.matches(u))
        {
            return Err(BridgeRejection::UntrustedOrigin);
        }
        let Value::Object(object) = body else {
            return Err(BridgeRejection::NotAnObject);
        };
        let encoded_len = serde_json::to_vec(body).map_or(usize::MAX, |v| v.len());
        if encoded_len > MAX_MESSAGE_BYTES {
            return Err(BridgeRejection::TooLarge);
        }
        let Some(Value::String(kind)) = object.get("type") else {
            return Err(BridgeRejection::MissingType);
        };
        let only = |allowed: &[&str]| object.keys().all(|k| allowed.contains(&k.as_str()));
        match kind.as_str() {
            "ui_ready" => only(&["type"])
                .then_some(BridgeMessage::UiReady)
                .ok_or(BridgeRejection::UnexpectedField),
            "show_host_settings" => only(&["type"])
                .then_some(BridgeMessage::ShowHostSettings)
                .ok_or(BridgeRejection::UnexpectedField),
            "remote_images" => {
                if !only(&["type", "enabled"]) {
                    return Err(BridgeRejection::UnexpectedField);
                }
                match object.get("enabled") {
                    Some(Value::Bool(b)) => Ok(BridgeMessage::RemoteImages(*b)),
                    _ => Err(BridgeRejection::InvalidField),
                }
            }
            "open_external" => {
                if !only(&["type", "url"]) {
                    return Err(BridgeRejection::UnexpectedField);
                }
                let Some(Value::String(raw)) = object.get("url") else {
                    return Err(BridgeRejection::InvalidField);
                };
                match external::validate(raw) {
                    Ok(url) => Ok(BridgeMessage::OpenExternal(url)),
                    Err(external::Rejection::ForbiddenScheme) => {
                        Err(BridgeRejection::ForbiddenScheme)
                    }
                    Err(_) => Err(BridgeRejection::InvalidField),
                }
            }
            _ => Err(BridgeRejection::UnknownType),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn validator() -> BridgeValidator {
        BridgeValidator::new(Origin::trusted_loopback("http://127.0.0.1:48123", 48123).unwrap())
    }

    fn good() -> BridgeContext {
        BridgeContext {
            is_active_webview: true,
            page_url: Some(Url::parse("http://127.0.0.1:48123/inbox").unwrap()),
        }
    }

    #[test]
    fn accepts_the_four_contract_messages() {
        let v = validator();
        assert_eq!(
            v.validate(&json!({"type":"ui_ready"}), &good()),
            Ok(BridgeMessage::UiReady)
        );
        assert_eq!(
            v.validate(&json!({"type":"show_host_settings"}), &good()),
            Ok(BridgeMessage::ShowHostSettings)
        );
        assert_eq!(
            v.validate(&json!({"type":"remote_images","enabled":true}), &good()),
            Ok(BridgeMessage::RemoteImages(true))
        );
        assert_eq!(
            v.validate(
                &json!({"type":"open_external","url":"https://example.com/x"}),
                &good()
            ),
            Ok(BridgeMessage::OpenExternal(
                Url::parse("https://example.com/x").unwrap()
            ))
        );
        assert_eq!(
            v.validate(
                &json!({"type":"open_external","url":"mailto:a@example.com"}),
                &good()
            ),
            Ok(BridgeMessage::OpenExternal(
                Url::parse("mailto:a@example.com").unwrap()
            ))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // a data table
    fn rejection_matrix() {
        use BridgeRejection::*;
        let elsewhere = |u: &str| BridgeContext {
            is_active_webview: true,
            page_url: Some(Url::parse(u).unwrap()),
        };
        let cases: Vec<(&str, Value, BridgeContext, BridgeRejection)> = vec![
            (
                "other webview",
                json!({"type":"ui_ready"}),
                BridgeContext {
                    is_active_webview: false,
                    ..good()
                },
                WrongWebview,
            ),
            (
                "foreign page",
                json!({"type":"ui_ready"}),
                elsewhere("https://example.com/"),
                UntrustedOrigin,
            ),
            (
                "other port",
                json!({"type":"ui_ready"}),
                elsewhere("http://127.0.0.1:1/"),
                UntrustedOrigin,
            ),
            (
                "srcdoc page",
                json!({"type":"ui_ready"}),
                elsewhere("about:srcdoc"),
                UntrustedOrigin,
            ),
            (
                "no page",
                json!({"type":"ui_ready"}),
                BridgeContext {
                    page_url: None,
                    ..good()
                },
                UntrustedOrigin,
            ),
            ("string", json!("ui_ready"), good(), NotAnObject),
            ("number", json!(42), good(), NotAnObject),
            ("null", Value::Null, good(), NotAnObject),
            ("array", json!([{"type":"ui_ready"}]), good(), NotAnObject),
            ("empty", json!({}), good(), MissingType),
            ("numeric type", json!({"type":1}), good(), MissingType),
            (
                "unknown",
                json!({"type":"run_command","cmd":"ls"}),
                good(),
                UnknownType,
            ),
            (
                "extra field",
                json!({"type":"ui_ready","x":1}),
                good(),
                UnexpectedField,
            ),
            (
                "settings extra",
                json!({"type":"show_host_settings","path":"/"}),
                good(),
                UnexpectedField,
            ),
            (
                "images extra",
                json!({"type":"remote_images","enabled":true,"all":true}),
                good(),
                UnexpectedField,
            ),
            (
                "images missing",
                json!({"type":"remote_images"}),
                good(),
                InvalidField,
            ),
            (
                "images string",
                json!({"type":"remote_images","enabled":"yes"}),
                good(),
                InvalidField,
            ),
            (
                "images number",
                json!({"type":"remote_images","enabled":1}),
                good(),
                InvalidField,
            ),
            (
                "missing url",
                json!({"type":"open_external"}),
                good(),
                InvalidField,
            ),
            (
                "numeric url",
                json!({"type":"open_external","url":5}),
                good(),
                InvalidField,
            ),
            (
                "null url",
                json!({"type":"open_external","url":null}),
                good(),
                InvalidField,
            ),
            (
                "javascript",
                json!({"type":"open_external","url":"javascript:alert(1)"}),
                good(),
                ForbiddenScheme,
            ),
            (
                "file",
                json!({"type":"open_external","url":"file:///etc/passwd"}),
                good(),
                ForbiddenScheme,
            ),
            (
                "data",
                json!({"type":"open_external","url":"data:text/html,x"}),
                good(),
                ForbiddenScheme,
            ),
            (
                "custom",
                json!({"type":"open_external","url":"x-app://x"}),
                good(),
                ForbiddenScheme,
            ),
            (
                "credentials",
                json!({"type":"open_external","url":"https://a:b@example.com/"}),
                good(),
                InvalidField,
            ),
            (
                "bidi",
                json!({"type":"open_external","url":"https://example.com/\u{202E}gpj.exe"}),
                good(),
                InvalidField,
            ),
            (
                "long url",
                json!({"type":"open_external","url": format!("https://example.com/{}", "a".repeat(9000))}),
                good(),
                InvalidField,
            ),
            (
                "too large",
                json!({"type":"ui_ready","pad":"x".repeat(20_000)}),
                good(),
                TooLarge,
            ),
            (
                "url plus extra",
                json!({"type":"open_external","url":"https://example.com","target":"_self"}),
                good(),
                UnexpectedField,
            ),
        ];
        let v = validator();
        for (name, body, context, expected) in cases {
            assert_eq!(v.validate(&body, &context), Err(expected), "{name}");
        }
    }
}
