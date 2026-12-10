//! The web UI: embedded in the binary (default) or served from a directory
//! (`--web-root`, development).
//!
//! - Only `GET` and `HEAD`.
//! - Embedded files are looked up by exact path in a fixed table, so path
//!   traversal is impossible by construction. A directory root resolves only
//!   plain segments (no `.`/`..`, no hidden files, no backslashes or NUL)
//!   and checks that the canonical result stays inside the root (no
//!   symlink escape).
//! - Navigations that match no file get `index.html` (SPA fallback): `GET`
//!   for a path whose last segment has no extension, or that accepts
//!   `text/html`. Missing assets are plain 404s.
//! - `assets/*` (content-hashed by Vite) is cached immutably; `index.html`
//!   and the service worker (`sw.js`) are `no-store`, so a new server always
//!   hands out its own shell and worker; everything else `no-cache`.
//! - `sw.js` carries its own Content-Security-Policy
//!   ([`SERVICE_WORKER_CSP`]): a worker runs under the policy of its script
//!   response, never under the page's.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use http::{HeaderValue, Method, StatusCode, header};

use super::headers::SERVICE_WORKER_CSP;
use super::{OtherTag, SharedState};
use crate::state::WebRoot;
use crate::web_assets::ASSETS;

fn embedded() -> &'static HashMap<&'static str, &'static [u8]> {
    static MAP: OnceLock<HashMap<&'static str, &'static [u8]>> = OnceLock::new();
    MAP.get_or_init(|| ASSETS.iter().copied().collect())
}

/// `Content-Type` by extension.
pub fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    match ext.to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// The service worker script, at the root so that its scope is the whole app.
pub const SERVICE_WORKER: &str = "sw.js";

fn cache_control(path: &str) -> &'static str {
    if path == "index.html" || path == SERVICE_WORKER {
        "no-store"
    } else if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// The request path as a relative key (`""` for `/`), or `None` when it
/// contains anything but plain segments.
fn clean_path(raw: &str) -> Option<String> {
    let trimmed = raw.strip_prefix('/')?;
    let mut segments = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "."
            || seg == ".."
            || seg.starts_with('.')
            || seg.contains('\\')
            || seg.contains('\0')
            || seg.contains('%')
        {
            return None;
        }
        segments.push(seg);
    }
    Some(segments.join("/"))
}

fn is_navigation(accepts_html: bool, key: &str) -> bool {
    let last = key.rsplit('/').next().unwrap_or("");
    !last.contains('.') || accepts_html
}

fn file_response(path: &str, bytes: Body, head: bool) -> Response {
    let mut r = Response::new(if head { Body::empty() } else { bytes });
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(path)),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control(path)),
    );
    if path == SERVICE_WORKER {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(SERVICE_WORKER_CSP),
        );
    }
    r
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    let mut r = Response::new(Body::from(text));
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r
}

async fn from_dir(root: &Path, key: &str) -> Option<Vec<u8>> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let candidate: PathBuf = key.split('/').fold(root.clone(), |p, s| p.join(s));
    let resolved = tokio::fs::canonicalize(&candidate).await.ok()?;
    if !resolved.starts_with(&root) {
        return None;
    }
    let meta = tokio::fs::metadata(&resolved).await.ok()?;
    if !meta.is_file() || meta.len() > 64 * 1024 * 1024 {
        return None;
    }
    tokio::fs::read(&resolved).await.ok()
}

async fn lookup(root: &WebRoot, key: &str) -> Option<Body> {
    match root {
        WebRoot::Embedded => embedded().get(key).map(|b| Body::from(*b)),
        WebRoot::Dir(dir) => from_dir(dir, key).await.map(Body::from),
    }
}

/// Fallback handler: the web UI.
pub async fn serve(State(state): State<SharedState>, req: Request) -> Response {
    let accepts_html = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"));
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    drop(req);
    let mut r = serve_inner(&state, &method, &path, accepts_html).await;
    r.extensions_mut().insert(OtherTag("static"));
    r
}

async fn serve_inner(
    state: &SharedState,
    method: &Method,
    path: &str,
    accepts_html: bool,
) -> Response {
    let head = *method == Method::HEAD;
    if *method != Method::GET && !head {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed.\n");
    }
    let Some(key) = clean_path(path) else {
        return plain(StatusCode::NOT_FOUND, "Not found.\n");
    };
    let key = if key.is_empty() {
        "index.html".to_owned()
    } else {
        key
    };
    if let Some(body) = lookup(&state.web_root, &key).await {
        return file_response(&key, body, head);
    }
    if is_navigation(accepts_html, &key)
        && let Some(body) = lookup(&state.web_root, "index.html").await
    {
        return file_response("index.html", body, head);
    }
    plain(StatusCode::NOT_FOUND, "Not found.\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_plain_segments_only() {
        assert_eq!(clean_path("/").as_deref(), Some(""));
        assert_eq!(
            clean_path("/assets/index-abc.js").as_deref(),
            Some("assets/index-abc.js")
        );
        for bad in [
            "/../etc/passwd",
            "/assets/../../x",
            "/.env",
            "/a\\b",
            "/%2e%2e/x",
            "/a/./b",
            "relative",
        ] {
            assert_eq!(clean_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn types_and_caching() {
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            content_type("assets/x-1.js"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type("a.bin"), "application/octet-stream");
        assert_eq!(cache_control("index.html"), "no-store");
        assert_eq!(
            cache_control("assets/x-1.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("favicon.ico"), "no-cache");
        assert_eq!(cache_control("sw.js"), "no-store");
        assert_eq!(
            cache_control("assets/sw.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("manifest.webmanifest"), "no-cache");
        assert_eq!(
            content_type("manifest.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(content_type("sw.js"), "text/javascript; charset=utf-8");
    }
}
