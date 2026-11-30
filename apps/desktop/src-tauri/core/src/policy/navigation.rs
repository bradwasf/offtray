//! Navigation, new-window and download policy for the main webview.
//!
//! Tauri's navigation handler (wry `WKNavigationDelegate`) reports only the
//! URL: not the frame, the navigation type or whether a user gesture caused
//! it. The policy is therefore URL-only and errs on the side of cancelling:
//!
//! - the active origin (any frame) is allowed;
//! - `about:blank` and `about:srcdoc` are allowed because sandboxed mail
//!   frames are `srcdoc` documents (a main-frame navigation to them is
//!   possible only for the app's own scripts and lands on an empty page);
//! - everything else is cancelled: other origins and ports, `localhost`
//!   aliases, credentials in URLs, `javascript:`, `file:`, `data:`, `blob:`
//!   and custom schemes. External links are never opened from a navigation:
//!   the UI opens them through the bridge (`open_external`) after a real
//!   user action.
//!
//! `window.open` never creates a webview. Downloads (`<a download>`,
//! `Content-Disposition: attachment`) are allowed only from the active
//! origin or a `blob:` URL it created, and always go through a save panel.

use url::Url;

use crate::origin::Origin;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    Malformed,
    ForeignOrigin,
    Credentials,
    ForbiddenScheme,
}

impl CancelReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::ForeignOrigin => "foreign_origin",
            Self::Credentials => "credentials",
            Self::ForbiddenScheme => "forbidden_scheme",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavDecision {
    Allow,
    Cancel(CancelReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadDecision {
    /// Ask for a destination with a save panel.
    AskWhereToSave,
    Refuse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationPolicy {
    origin: Origin,
}

impl NavigationPolicy {
    pub fn new(origin: Origin) -> Self {
        Self { origin }
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn decide(&self, raw: &str) -> NavDecision {
        if raw == "about:blank" || raw == "about:srcdoc" {
            return NavDecision::Allow;
        }
        let Ok(url) = Url::parse(raw) else {
            return NavDecision::Cancel(CancelReason::Malformed);
        };
        match url.scheme() {
            "http" | "https" => {
                if !url.username().is_empty() || url.password().is_some() {
                    NavDecision::Cancel(CancelReason::Credentials)
                } else if self.origin.matches(&url) {
                    NavDecision::Allow
                } else {
                    NavDecision::Cancel(CancelReason::ForeignOrigin)
                }
            }
            _ => NavDecision::Cancel(CancelReason::ForbiddenScheme),
        }
    }

    /// `window.open`, `target=_blank`: never a new webview.
    pub fn decide_new_window(&self, _url: &str) -> NavDecision {
        NavDecision::Cancel(CancelReason::ForeignOrigin)
    }

    pub fn decide_download(&self, raw: &str) -> DownloadDecision {
        let Ok(url) = Url::parse(raw) else {
            return DownloadDecision::Refuse;
        };
        let from_origin = match url.scheme() {
            "http" | "https" => self.origin.matches(&url),
            // `blob:<origin>/<uuid>`: the inner URL carries the creator's origin.
            "blob" => Url::parse(url.path()).is_ok_and(|inner| self.origin.matches(&inner)),
            _ => false,
        };
        if from_origin {
            DownloadDecision::AskWhereToSave
        } else {
            DownloadDecision::Refuse
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn policy() -> NavigationPolicy {
        NavigationPolicy::new(Origin::trusted_loopback("http://127.0.0.1:48123", 48123).unwrap())
    }

    #[test]
    #[allow(clippy::too_many_lines)] // a data table
    fn navigation_matrix() {
        use CancelReason::*;
        use NavDecision::*;
        let app = "http://127.0.0.1:48123/";
        let cases: Vec<(&str, String, NavDecision)> = vec![
            ("initial load", app.into(), Allow),
            ("in-app path", format!("{app}inbox?x=1#m"), Allow),
            (
                "upper-case scheme",
                "HTTP://127.0.0.1:48123/x".into(),
                Allow,
            ),
            ("srcdoc mail frame", "about:srcdoc".into(), Allow),
            ("about:blank frame", "about:blank".into(), Allow),
            (
                "other about page",
                "about:config".into(),
                Cancel(ForbiddenScheme),
            ),
            (
                "https external",
                "https://example.com/a".into(),
                Cancel(ForeignOrigin),
            ),
            (
                "http external",
                "http://example.com/".into(),
                Cancel(ForeignOrigin),
            ),
            (
                "other loopback port",
                "http://127.0.0.1:48124/".into(),
                Cancel(ForeignOrigin),
            ),
            (
                "localhost alias",
                "http://localhost:48123/".into(),
                Cancel(ForeignOrigin),
            ),
            (
                "ipv6 loopback alias",
                "http://[::1]:48123/".into(),
                Cancel(ForeignOrigin),
            ),
            (
                "https same host",
                "https://127.0.0.1:48123/".into(),
                Cancel(ForeignOrigin),
            ),
            (
                "credentials in app url",
                "http://u:p@127.0.0.1:48123/".into(),
                Cancel(Credentials),
            ),
            (
                "credentials external",
                "https://bank.example@evil.example/".into(),
                Cancel(Credentials),
            ),
            (
                "mailto",
                "mailto:a@example.com".into(),
                Cancel(ForbiddenScheme),
            ),
            (
                "javascript:",
                "javascript:alert(1)".into(),
                Cancel(ForbiddenScheme),
            ),
            ("file:", "file:///etc/hosts".into(), Cancel(ForbiddenScheme)),
            ("data:", "data:text/html,x".into(), Cancel(ForbiddenScheme)),
            (
                "blob:",
                "blob:http://127.0.0.1:48123/x".into(),
                Cancel(ForbiddenScheme),
            ),
            (
                "custom scheme",
                "x-app://open".into(),
                Cancel(ForbiddenScheme),
            ),
            (
                "tauri scheme",
                "tauri://localhost/".into(),
                Cancel(ForbiddenScheme),
            ),
            (
                "ipc scheme",
                "ipc://localhost/cmd".into(),
                Cancel(ForbiddenScheme),
            ),
            ("empty", String::new(), Cancel(Malformed)),
            ("relative", "/inbox".into(), Cancel(Malformed)),
        ];
        let p = policy();
        for (name, url, expected) in cases {
            assert_eq!(p.decide(&url), expected, "{name}");
        }
        for url in [
            "https://example.com/",
            "http://127.0.0.1:48123/",
            "javascript:1",
        ] {
            assert!(matches!(p.decide_new_window(url), Cancel(_)), "{url}");
        }
    }

    #[test]
    fn download_matrix() {
        use DownloadDecision::*;
        let p = policy();
        let cases = [
            (
                "http://127.0.0.1:48123/api/v1/attachments/a1",
                AskWhereToSave,
            ),
            (
                "blob:http://127.0.0.1:48123/6f9c1d2e-0000-4000-8000-000000000000",
                AskWhereToSave,
            ),
            ("blob:http://127.0.0.1:48124/6f9c", Refuse),
            ("blob:null/6f9c", Refuse),
            ("https://example.com/malware.dmg", Refuse),
            ("data:application/octet-stream;base64,AAAA", Refuse),
            ("file:///etc/hosts", Refuse),
            ("http://localhost:48123/a", Refuse),
            ("not a url", Refuse),
        ];
        for (url, expected) in cases {
            assert_eq!(p.decide_download(url), expected, "{url}");
        }
    }
}
