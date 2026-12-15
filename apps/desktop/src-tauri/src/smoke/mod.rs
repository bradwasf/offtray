//! `--smoke-test`: automated end-to-end runs of the built app. Temporary
//! data directory, a unique test Keychain service, no visible windows, no
//! notifications, no browser, no login items. Writes a JSON result (stdout,
//! or `--smoke-output <file>`), exits 0 on pass, 1 on a failed check, 2 when
//! the watchdog fires, and cleans up what it created.
//!
//! Profiles (`--smoke-profile`):
//! - `real` (default): the bundled `offtray-server` with demo data and its
//!   real web UI ([`real`]).
//! - `stub`: the protocol stub's test page, which probes the bridge and the
//!   request policy from inside the page ([`stub`]; debug builds point
//!   `OFFTRAY_DEV_SERVER` at the stub).
//! - `client`: host mode plus a second, headless server at
//!   `--smoke-remote <origin>`; the pairing code for it is read from stdin
//!   ([`client`]).

mod client;
mod real;
mod stub;

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use offtray_desktop_core::handshake::{SESSION_COOKIE, SESSION_COOKIE_SECURE};
use offtray_desktop_core::layout::DataLayout;
use offtray_desktop_core::origin::{Origin, Scheme};
use offtray_desktop_core::secrets::{
    BLOB_KEY_ACCOUNT, DATABASE_KEY_ACCOUNT, KeychainStore, NoInteractionGuard, SecretStore,
};
use offtray_desktop_core::supervisor::lock::{
    PidRecord, ProcessInspector, SystemInspector, reap_stale_server,
};
use serde_json::{Value, json};
use tauri::webview::cookie::{Cookie, SameSite};
use tauri::{AppHandle, WebviewWindow};

use crate::automation::{Checks, wait_for};
use crate::state::{RunMode, Shared, SmokeProfile, lock};
use crate::{hostctl, main_window};

pub const WATCHDOG: Duration = Duration::from_secs(150);

/// Writes the result where it was asked for.
pub fn emit(shared: &Shared, value: &Value) {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    let output = match &shared.mode {
        RunMode::Smoke { output, .. } | RunMode::SelfCheck { output, .. } => output.clone(),
        RunMode::Normal => None,
    };
    if let Some(path) = output {
        let _ = std::fs::write(path, &text);
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// `--smoke-hold <seconds>` (at most 900): after the checks, stay idle with
/// the server and the webview up so the footprint can be measured, then stop
/// and clean up as usual.
pub fn hold_duration() -> Duration {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == "--smoke-hold")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok())
        .map_or(Duration::ZERO, |s| Duration::from_secs(s.min(900)))
}

pub fn start_watchdog(shared: Shared) {
    let limit = WATCHDOG + hold_duration();
    let _ = std::thread::Builder::new()
        .name("smoke-watchdog".into())
        .spawn(move || {
            std::thread::sleep(limit);
            // Leave nothing behind: stop the server (pid + start time must
            // match), delete the test Keychain items and the temporary data.
            let _ = reap_stale_server(
                &shared.layout.pid_path(),
                &SystemInspector,
                Duration::from_secs(3),
                Duration::from_secs(2),
            );
            let _ = KeychainStore::new(shared.keychain.database_service()).delete_all();
            let _ = KeychainStore::new(shared.keychain.secrets_service()).delete_all();
            let _ = std::fs::remove_dir_all(shared.layout.root());
            emit(
                &shared,
                &json!({ "result": "fail", "reason": "watchdog: the automated run did not finish in time" }),
            );
            std::process::exit(2);
        });
}

fn profile(shared: &Shared) -> SmokeProfile {
    match &shared.mode {
        RunMode::Smoke { profile, .. } => *profile,
        _ => SmokeProfile::Real,
    }
}

pub async fn run(app: AppHandle, shared: Shared) {
    let started = Instant::now();
    let mut c = Checks::default();
    let profile = profile(&shared);
    let outcome = match profile {
        SmokeProfile::Real => real::run(&app, &shared, &mut c).await,
        SmokeProfile::Stub => stub::run(&app, &shared, &mut c).await,
        SmokeProfile::Client => client::run(&app, &shared, &mut c).await,
    };
    let mut code = match outcome {
        Ok(()) if c.passed() => 0,
        Ok(()) => 1,
        Err(e) => {
            c.add("smoke.aborted", false, e);
            1
        }
    };
    let hold = hold_duration();
    if code == 0 && !hold.is_zero() {
        hold_idle(&app, &shared, hold).await;
    }
    if let Err(e) = stop_checks(&shared, &mut c).await {
        c.add("smoke.stop", false, e);
        code = 1;
    }
    cleanup(&app, &shared, &mut c).await;
    let code = if code == 0 && !c.passed() { 1 } else { code };
    let activity = lock(&shared.activity).clone();
    let badges = lock(&shared.badges).clone();
    emit(
        &shared,
        &json!({
            "result": if code == 0 { "pass" } else { "fail" },
            "profile": profile.as_str(),
            "durationMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
            "sandboxed": std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some(),
            "buildKind": crate::build_kind(),
            "developmentBuild": crate::is_development_build(),
            "passed": c.0.iter().filter(|x| x.ok).count(),
            "failed": c.0.iter().filter(|x| !x.ok).count(),
            "activity": activity,
            "badges": badges,
            "checks": c.0,
        }),
    );
    shared
        .quitting
        .store(true, std::sync::atomic::Ordering::SeqCst);
    app.exit(code);
}

/// Idles for a footprint measurement. With `--smoke-visible` the main
/// window is shown (without taking focus) for the duration.
async fn hold_idle(app: &AppHandle, shared: &Shared, hold: Duration) {
    let visible = matches!(shared.mode, RunMode::Smoke { visible: true, .. });
    if visible && let Some((w, _)) = main_window::current(app, shared) {
        let _ = w.show();
    }
    let _ = writeln!(
        std::io::stderr(),
        "SMOKE-HOLD idle for {} s (window {})",
        hold.as_secs(),
        if visible { "visible" } else { "hidden" }
    );
    tokio::time::sleep(hold).await;
    if visible && let Some((w, _)) = main_window::current(app, shared) {
        let _ = w.hide();
    }
}

/// Registers "This Mac" as the active connection and starts the bundled
/// server; returns once the session is ready (or the checks say why not).
pub async fn start_host(
    app: &AppHandle,
    shared: &Shared,
    c: &mut Checks,
    demo: bool,
) -> Result<Option<Origin>, String> {
    {
        let mut conns = lock(&shared.connections);
        let id = conns
            .add_local("This Mac", 0)
            .map_err(|e| e.to_string())?
            .id;
        conns.set_active(&id).map_err(|e| e.to_string())?;
    }
    lock(&shared.settings).demo = demo;
    hostctl::ensure_started(app, shared)?;
    let ready = wait_for(Duration::from_secs(40), || {
        shared.host_status().is_some_and(|s| s.session_ready)
    })
    .await;
    let status = shared.host_status().unwrap_or_default();
    c.add(
        "server.ready",
        ready,
        format!(
            "state {}, origin {}, version {}",
            status.state,
            status.origin.clone().unwrap_or_default(),
            status.server_version.clone().unwrap_or_default()
        ),
    );
    if !ready {
        if let Some(f) = status.failure {
            c.add(
                "server.failure",
                false,
                format!("{}: {}", f.title, f.message),
            );
        }
        return Ok(None);
    }
    c.add(
        "handshake.healthzAndExchange",
        shared.counter("host.running") >= 1,
        "GET /healthz exact body, then POST /api/v1/auth/desktop/exchange with Origin",
    );
    let origin = status
        .origin
        .as_deref()
        .and_then(Origin::parse)
        .ok_or("no origin")?;

    let ns = shared.keychain.clone();
    let keys_ok = tokio::task::spawn_blocking(move || {
        let store = KeychainStore::new(ns.database_service());
        matches!(store.get(DATABASE_KEY_ACCOUNT), Ok(Some(k)) if k.len() == 32)
            && matches!(store.get(BLOB_KEY_ACCOUNT), Ok(Some(k)) if k.len() == 32)
    })
    .await
    .unwrap_or(false);
    c.add(
        "keychain.databaseAndBlobKeys",
        keys_ok,
        "created under the test service",
    );
    c.add(
        "dataDir.mode0700",
        DataLayout::mode(&shared.layout.server_dir()) == Some(0o700),
        "",
    );
    Ok(Some(origin))
}

/// The main webview is at the origin with the rule list and the session
/// cookie; returns the window.
pub async fn main_page(
    app: &AppHandle,
    shared: &Shared,
    c: &mut Checks,
    origin: &Origin,
) -> Result<WebviewWindow, String> {
    let loaded = wait_for(Duration::from_secs(20), || {
        shared.counter("page.loaded") >= 1
    })
    .await;
    c.add(
        "contentRules.applied",
        shared.counter("contentRules.applied") >= 1,
        "",
    );
    c.add("page.loadedAtOrigin", loaded, "");
    let (window, _) = main_window::current(app, shared).ok_or("no main window")?;
    let cookies = session_cookies(&window, origin).await?;
    let secure = cookies.first().and_then(Cookie::secure);
    let strict = cookies.first().and_then(Cookie::same_site) == Some(SameSite::Strict);
    c.add(
        "cookie.installedInWebview",
        cookies.len() == 1 && strict && secure == Some(origin.scheme() == Scheme::Https),
        format!(
            "{} HttpOnly session cookie(s) for the origin's host, Strict {strict}, Secure {secure:?}",
            cookies.len()
        ),
    );
    c.add(
        "window.hidden",
        !window.is_visible().unwrap_or(true),
        "smoke mode never shows windows",
    );
    Ok(window)
}

/// Session cookies (`HttpOnly`) for the origin's host in the
/// window's data store. All cookies are listed and filtered here:
/// `cookies_for_url` matches on a domain name, which 127.0.0.1 is not.
/// Values stay in memory; callers compare them, never print them.
pub async fn session_cookies(
    window: &WebviewWindow,
    origin: &Origin,
) -> Result<Vec<Cookie<'static>>, String> {
    let w = window.clone();
    let cookies = tokio::task::spawn_blocking(move || w.cookies())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(cookies
        .into_iter()
        .filter(|k| {
            k.domain()
                .is_some_and(|d| d.trim_start_matches('.') == origin.host())
                && matches!(k.name(), SESSION_COOKIE | SESSION_COOKIE_SECURE)
                && k.http_only() == Some(true)
        })
        .collect())
}

/// Stops gracefully; the process is gone and the port is free again.
async fn stop_checks(shared: &Shared, c: &mut Checks) -> Result<(), String> {
    let Some(status) = shared.host_status() else {
        return Ok(());
    };
    let port = status.port;
    let record = PidRecord::load(&shared.layout.pid_path());
    let t = Instant::now();
    let stopped = hostctl::shutdown(shared).await;
    c.add(
        "server.gracefulStop",
        stopped,
        format!("stopped in {} ms", t.elapsed().as_millis()),
    );
    if let Some(r) = record {
        let gone = wait_for(Duration::from_secs(3), || {
            SystemInspector.start_time(r.pid) != Some((r.start_seconds, r.start_microseconds))
        })
        .await;
        c.add("server.processGone", gone, "");
    } else {
        c.add("server.processGone", false, "no pid record");
    }
    if let Some(port) = port {
        let free = wait_for(Duration::from_secs(3), || {
            std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
        })
        .await;
        c.add(
            "server.portReleased",
            free,
            format!("127.0.0.1:{port} can be bound again"),
        );
    }
    Ok(())
}

async fn cleanup_webviews(app: &AppHandle, shared: &Shared, c: &mut Checks) {
    // A failed host launch can leave a connection but no webview. Asking
    // WebKit to remove a profile before its first view can crash the process.
    if shared.counter("webview.created") == 0 {
        return;
    }
    main_window::close(app, shared);
    // Every saved connection's webview data store (the client profile may
    // already have removed its remote one).
    let profiles: Vec<[u8; 16]> = lock(&shared.connections)
        .items
        .iter()
        .filter_map(offtray_desktop_core::connection::Connection::profile_bytes)
        .collect();
    let mut removed = 0;
    for p in &profiles {
        // WebKit releases the closed window's store asynchronously. Retry
        // only the affected test profile, then independently verify removal.
        for delay_ms in [100, 200, 400, 800, 1600] {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            if app.remove_profile(*p).await.is_ok() {
                removed += 1;
                break;
            }
        }
    }
    let left = app
        .fetch_profile_identifiers()
        .await
        .map_or(usize::MAX, |ids| {
            ids.iter().filter(|id| profiles.contains(id)).count()
        });
    c.add(
        "cleanup.webviewData",
        removed == profiles.len() && left == 0,
        format!("{removed} data store(s) removed, {left} left"),
    );
}

async fn cleanup(app: &AppHandle, shared: &Shared, c: &mut Checks) {
    let _ = hostctl::shutdown(shared).await;
    cleanup_webviews(app, shared, c).await;
    let ns = shared.keychain.clone();
    let removed = tokio::task::spawn_blocking(move || {
        let a = KeychainStore::new(ns.database_service())
            .delete_all()
            .unwrap_or(0);
        let b = KeychainStore::new(ns.secrets_service())
            .delete_all()
            .unwrap_or(0);
        a + b
    })
    .await
    .unwrap_or(0);
    c.add(
        "cleanup.keychain",
        removed >= 2,
        format!("{removed} test item(s) deleted"),
    );
    let root: PathBuf = shared.layout.root().to_path_buf();
    let removed_dir = std::fs::remove_dir_all(&root).is_ok() && !root.exists();
    c.add("cleanup.dataDir", removed_dir, "");
}

/// Keeps Keychain operations from prompting during automated runs.
pub fn keychain_guard() -> Option<NoInteractionGuard> {
    NoInteractionGuard::new().ok()
}
