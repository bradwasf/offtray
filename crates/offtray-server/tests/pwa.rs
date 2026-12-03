//! The installable web app's files: the service worker and the manifest are
//! served from the app's origin with their own headers, and the app page's
//! policy names them (`worker-src 'self'`, `manifest-src 'self'`) and nothing
//! broader.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Options, TestServer};
use offtray_server::http::headers::{APP_CSP, SERVICE_WORKER_CSP};
use offtray_server::state::WebRoot;

fn directive<'a>(csp: &'a str, name: &str) -> Option<&'a str> {
    csp.split(';')
        .map(str::trim)
        .find(|d| d.split_whitespace().next() == Some(name))
}

#[test]
fn app_policy_allows_only_same_origin_workers_and_manifests() {
    assert_eq!(directive(APP_CSP, "worker-src"), Some("worker-src 'self'"));
    assert_eq!(
        directive(APP_CSP, "manifest-src"),
        Some("manifest-src 'self'")
    );
    // Nothing else was loosened for the app page.
    assert_eq!(directive(APP_CSP, "script-src"), Some("script-src 'self'"));
    assert_eq!(
        directive(APP_CSP, "connect-src"),
        Some("connect-src 'self'")
    );
    assert!(!APP_CSP.contains("unsafe-eval"));
    assert!(!APP_CSP.contains('*'));
}

#[test]
fn worker_policy_is_same_origin_fetches_only() {
    assert_eq!(
        directive(SERVICE_WORKER_CSP, "default-src"),
        Some("default-src 'none'")
    );
    assert_eq!(
        directive(SERVICE_WORKER_CSP, "connect-src"),
        Some("connect-src 'self'")
    );
    assert_eq!(directive(SERVICE_WORKER_CSP, "script-src"), None);
    assert!(!SERVICE_WORKER_CSP.contains("https:"));
    assert!(!SERVICE_WORKER_CSP.contains('*'));
}

#[tokio::test]
async fn service_worker_and_manifest_headers() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("index.html"),
        "<!doctype html><title>pwa</title>",
    )
    .unwrap();
    std::fs::write(root.path().join("sw.js"), "/* worker */").unwrap();
    std::fs::write(
        root.path().join("manifest.webmanifest"),
        r#"{"name":"Example","start_url":"/","scope":"/"}"#,
    )
    .unwrap();
    std::fs::create_dir(root.path().join("icons")).unwrap();
    std::fs::write(
        root.path().join("icons/icon-192.png"),
        [0x89, b'P', b'N', b'G'],
    )
    .unwrap();
    let server = TestServer::with(Options {
        web_root: WebRoot::Dir(root.path().to_path_buf()),
        ..Options::default()
    })
    .await;
    let c = server.client();

    // The worker: never cached by HTTP (a new server always hands out its own
    // worker), JavaScript, and under its own narrow policy.
    let sw = c
        .send(&c.req("GET", "/sw.js").header("Service-Worker", "script"))
        .await;
    assert_eq!(sw.status, 200);
    assert_eq!(sw.text(), "/* worker */");
    assert_eq!(sw.header("cache-control"), Some("no-store"));
    assert_eq!(
        sw.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        sw.header("content-security-policy"),
        Some(SERVICE_WORKER_CSP)
    );
    // No wider scope than its own directory is ever granted.
    assert_eq!(sw.header("service-worker-allowed"), None);
    // Every baseline header is still there.
    assert_eq!(sw.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(sw.header("x-frame-options"), Some("DENY"));
    assert_eq!(sw.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(sw.header("cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(
        sw.header("cross-origin-resource-policy"),
        Some("same-origin")
    );
    assert!(sw.header("permissions-policy").is_some());

    // The manifest: its own media type, revalidated, never a document.
    let m = c.get("/manifest.webmanifest").await;
    assert_eq!(m.status, 200);
    assert_eq!(m.header("content-type"), Some("application/manifest+json"));
    assert_eq!(m.header("cache-control"), Some("no-cache"));
    assert!(
        m.header("content-security-policy")
            .unwrap()
            .starts_with("default-src 'none'")
    );
    let icon = c.get("/icons/icon-192.png").await;
    assert_eq!(icon.status, 200);
    assert_eq!(icon.header("content-type"), Some("image/png"));

    // The page names the worker and the manifest, same origin only.
    let index = c.get("/").await;
    assert_eq!(index.header("content-security-policy"), Some(APP_CSP));

    // A worker script that is not there is a plain 404, never the app page
    // (a registration must fail rather than install HTML as a worker).
    std::fs::remove_file(root.path().join("sw.js")).unwrap();
    let gone = c
        .send(
            &c.req("GET", "/sw.js")
                .header("Accept", "*/*")
                .header("Service-Worker", "script"),
        )
        .await;
    assert_eq!(gone.status, 404);

    // Host-checked like everything else.
    let r = c
        .send(
            &c.req("GET", "/manifest.webmanifest")
                .set("Host", "evil.example"),
        )
        .await;
    assert_eq!(r.status, 403);
    server.stop().await;
}
