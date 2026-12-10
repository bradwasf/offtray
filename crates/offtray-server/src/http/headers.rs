//! Response headers applied to every response class.

use http::header::{self, HeaderMap, HeaderName, HeaderValue};

/// The application page (web UI). `srcdoc` mail frames inherit this policy
/// in addition to their own `default-src 'none'` policy, so it must allow
/// what the reader frame needs: inline styles (mail HTML styles itself
/// inline), `data:` images, `blob:` for attachment previews and downloads,
/// and `https:` images, which the frame's own CSP still blocks until the
/// owner chooses "Load images" for that message. No inline or eval script.
/// `worker-src` and `manifest-src` name the installable web app's service
/// worker (`/sw.js`) and manifest explicitly: same origin only.
pub const APP_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob: https:; connect-src 'self'; font-src 'self'; object-src 'none'; \
worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'none'";

/// The service worker script (`/sw.js`). A worker runs under the policy of
/// its own script response, so this is everything it may do: fetch from its
/// own origin (precaching the app shell, passing navigations through) and
/// show its own icon on notifications. No scripts are imported, nothing
/// cross-origin.
pub const SERVICE_WORKER_CSP: &str = "default-src 'none'; connect-src 'self'; img-src 'self'; \
frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// API responses (JSON, event stream) are never documents.
pub const API_CSP: &str =
    "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// The OAuth callback page: static text and one inline style, no scripts.
pub const CALLBACK_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; \
frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// An attachment previewed inline (image, PDF, plain text).
pub const INLINE_ATTACHMENT_CSP: &str = "sandbox; default-src 'none'";

/// Every powerful feature off except WebAuthn (passkeys) for this origin.
pub const PERMISSIONS_POLICY: &str = "accelerometer=(), autoplay=(), camera=(), \
display-capture=(), encrypted-media=(), geolocation=(), gyroscope=(), hid=(), \
idle-detection=(), magnetometer=(), microphone=(), midi=(), payment=(), \
picture-in-picture=(), publickey-credentials-create=(self), \
publickey-credentials-get=(self), screen-wake-lock=(), serial=(), usb=(), \
xr-spatial-tracking=()";

pub const HSTS: &str = "max-age=31536000";

const PERMISSIONS_POLICY_NAME: HeaderName = HeaderName::from_static("permissions-policy");
const COOP: HeaderName = HeaderName::from_static("cross-origin-opener-policy");
const CORP: HeaderName = HeaderName::from_static("cross-origin-resource-policy");

/// What kind of response the headers are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseClass {
    /// `/api/*` and `/healthz`.
    Api,
    /// The web UI and its assets.
    Static,
}

fn set_if_absent(headers: &mut HeaderMap, name: HeaderName, value: &'static str) {
    if !headers.contains_key(&name) {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

/// Applies the baseline headers. Handlers that need a different CSP,
/// `Cache-Control` or `Cross-Origin-Resource-Policy` set theirs first.
pub fn apply(headers: &mut HeaderMap, class: ResponseClass, https: bool) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(COOP, HeaderValue::from_static("same-origin"));
    set_if_absent(headers, CORP, "same-origin");
    headers.insert(
        PERMISSIONS_POLICY_NAME,
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    if https {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static(HSTS),
        );
    }
    headers.remove(header::SERVER);
    // Responses never vary by Origin and never allow cross-origin reads.
    headers.remove(header::ACCESS_CONTROL_ALLOW_ORIGIN);
    headers.remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    match class {
        ResponseClass::Api => {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            set_if_absent(headers, header::CONTENT_SECURITY_POLICY, API_CSP);
        }
        ResponseClass::Static => {
            set_if_absent(headers, header::CACHE_CONTROL, "no-store");
            let html = headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("text/html"));
            if html {
                set_if_absent(headers, header::CONTENT_SECURITY_POLICY, APP_CSP);
            } else {
                set_if_absent(headers, header::CONTENT_SECURITY_POLICY, API_CSP);
            }
        }
    }
}
