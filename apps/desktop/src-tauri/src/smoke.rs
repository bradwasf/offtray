//! `--smoke-test`: an automated end-to-end run of the built app against the
//! bundled server (the stub until the real server exists). Temporary data
//! directory, a unique test Keychain service, no visible windows, no
//! notifications, no browser, no login items. Writes a JSON result (stdout,
//! or `--smoke-output <file>`), exits 0 on pass, 1 on a failed check, 2 when
//! the watchdog fires, and cleans up what it created.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use offtray_desktop_core::layout::DataLayout;
use offtray_desktop_core::origin::Origin;
use offtray_desktop_core::secrets::{
    BLOB_KEY_ACCOUNT, DATABASE_KEY_ACCOUNT, KeychainStore, NoInteractionGuard, SecretStore,
};
use offtray_desktop_core::supervisor::lock::{PidRecord, ProcessInspector, SystemInspector};
use offtray_ipc::ShellCommand;
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use crate::state::{RunMode, Shared, lock};
use crate::{hostctl, main_window};

pub const WATCHDOG: Duration = Duration::from_secs(90);

#[derive(Debug, Serialize)]
struct Check {
    name: String,
    ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
}

#[derive(Debug, Default)]
struct Checks(Vec<Check>);

impl Checks {
    fn add(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        self.0.push(Check {
            name: name.into(),
            ok,
            detail: detail.into(),
        });
    }
    fn passed(&self) -> bool {
        self.0.iter().all(|c| c.ok)
    }
}

/// Writes the result where it was asked for.
fn emit(shared: &Shared, value: &Value) {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    if let RunMode::Smoke { output: Some(path) } = &shared.mode {
        let _ = std::fs::write(path, &text);
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// `--smoke-hold <seconds>` (at most 600): after the checks, stay idle with
/// the server and the webview up so the footprint can be measured, then stop
/// and clean up as usual.
pub fn hold_duration() -> Duration {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == "--smoke-hold")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok())
        .map_or(Duration::ZERO, |s| Duration::from_secs(s.min(600)))
}

pub fn start_watchdog(shared: Shared) {
    let limit = WATCHDOG + hold_duration();
    let _ = std::thread::Builder::new()
        .name("smoke-watchdog".into())
        .spawn(move || {
            std::thread::sleep(limit);
            emit(&shared, &json!({ "result": "fail", "reason": "watchdog: the smoke test did not finish in time" }));
            std::process::exit(2);
        });
}

async fn wait_for(limit: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    pred()
}

pub async fn run(app: AppHandle, shared: Shared) {
    let started = Instant::now();
    let mut c = Checks::default();
    let mut code = match run_checks(&app, &shared, &mut c).await {
        Ok(()) if c.passed() => 0,
        Ok(()) => 1,
        Err(e) => {
            c.add("smoke.aborted", false, e);
            1
        }
    };
    let hold = hold_duration();
    if code == 0 && !hold.is_zero() {
        let _ = writeln!(
            std::io::stderr(),
            "SMOKE-HOLD idle for {} s",
            hold.as_secs()
        );
        tokio::time::sleep(hold).await;
    }
    if let Err(e) = stop_checks(&shared, &mut c).await {
        c.add("smoke.stop", false, e);
        code = 1;
    }
    cleanup(&app, &shared, &mut c).await;
    let code = if code == 0 && !c.passed() { 1 } else { code };
    emit(
        &shared,
        &json!({
            "result": if code == 0 { "pass" } else { "fail" },
            "durationMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
            "sandboxed": std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some(),
            "developmentBuild": crate::is_development_build(),
            "checks": c.0,
        }),
    );
    shared
        .quitting
        .store(true, std::sync::atomic::Ordering::SeqCst);
    app.exit(code);
}

#[allow(clippy::too_many_lines)]
async fn run_checks(app: &AppHandle, shared: &Shared, c: &mut Checks) -> Result<(), String> {
    // 1. Start: keys, server, handshake.
    {
        let mut conns = lock(&shared.connections);
        let id = conns
            .add_local("This Mac", 0)
            .map_err(|e| e.to_string())?
            .id;
        conns.set_active(&id).map_err(|e| e.to_string())?;
    }
    hostctl::ensure_started(app, shared)?;
    let ready = wait_for(Duration::from_secs(30), || {
        shared.host_status().is_some_and(|s| s.session_ready)
    })
    .await;
    let status = shared.host_status().unwrap_or_default();
    c.add(
        "server.ready",
        ready,
        format!(
            "state {}, origin {}",
            status.state,
            status.origin.clone().unwrap_or_default()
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
        return Ok(());
    }
    c.add(
        "handshake.healthzAndExchange",
        shared.counter("host.running") >= 1,
        "",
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

    // 2. The main webview.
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
    // All cookies, filtered here: `cookies_for_url` matches on a domain
    // name, which an IP host (127.0.0.1) does not have.
    let cookie_window = window.clone();
    let cookies = tokio::task::spawn_blocking(move || cookie_window.cookies())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let for_origin: Vec<_> = cookies
        .iter()
        .filter(|k| {
            k.domain()
                .is_some_and(|d| d.trim_start_matches('.') == origin.host())
        })
        .collect();
    c.add(
        "cookie.installedInWebview",
        for_origin
            .iter()
            .any(|k| k.name() == "offtray_session" && k.http_only() == Some(true)),
        format!(
            "{} cookie(s) for the origin, {} in the store",
            for_origin.len(),
            cookies.len()
        ),
    );
    c.add(
        "window.hidden",
        !window.is_visible().unwrap_or(true),
        "smoke mode never shows windows",
    );
    let ui_ready = wait_for(Duration::from_secs(10), || {
        shared.counter("bridge.ui_ready") >= 1
    })
    .await;
    c.add("bridge.uiReady", ui_ready, "");

    // 3. Menu command round trip, then the page's own checks.
    c.add(
        "command.dispatched",
        main_window::dispatch(app, shared, ShellCommand::Refresh),
        "",
    );
    window
        .eval("window.__stubSmoke && window.__stubSmoke();")
        .map_err(|e| e.to_string())?;
    let client = offtray_desktop_core::http::loopback_client().map_err(|e| e.to_string())?;
    let report_url = origin.join("/__stub/report").ok_or("url")?;
    let deadline = Instant::now() + Duration::from_secs(40);
    let report: Value = loop {
        if let Ok(r) = client.get(report_url.clone()).send().await
            && let Ok(v) = r.json::<Value>().await
            && v.is_object()
        {
            break v;
        }
        if Instant::now() > deadline {
            return Err("the test page did not report".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    page_checks(c, &report);

    // 4. What the shell observed.
    let n = |k: &str| shared.counter(k);
    let rejected: u64 = lock(&shared.counters)
        .iter()
        .filter(|(k, _)| k.starts_with("bridge.rejected."))
        .map(|(_, v)| *v)
        .sum();
    let invalid_posted = report["invalidPayloadsPosted"].as_u64().unwrap_or(0);
    c.add(
        "bridge.invalidPayloadsRejected",
        rejected >= invalid_posted && invalid_posted > 0,
        format!("{rejected} rejected of {invalid_posted} invalid"),
    );
    c.add(
        "bridge.noSubframeMessageAccepted",
        n("bridge.show_host_settings") == 0,
        "show_host_settings accepted from frames or invalid payloads must be 0",
    );
    c.add(
        "bridge.openExternalNeedsUserActivation",
        n("external.refused.no_user_activation") >= 1 && n("external.opened") == 0,
        "",
    );
    c.add(
        "bridge.remoteImagesToggled",
        n("bridge.remote_images.on") >= 1 && n("bridge.remote_images.off") >= 1,
        "",
    );
    c.add(
        "nav.foreignCancelled",
        n("nav.cancel.foreign_origin") >= 2,
        format!("{} cancelled", n("nav.cancel.foreign_origin")),
    );
    c.add(
        "nav.forbiddenSchemesCancelled",
        n("nav.cancel.forbidden_scheme") >= 1,
        format!("{} cancelled", n("nav.cancel.forbidden_scheme")),
    );
    let downloaded = wait_for(Duration::from_secs(5), || n("download.quarantined") >= 2).await;
    c.add(
        "download.savedQuarantinedNeverOpened",
        downloaded && n("download.requested") >= 2,
        format!(
            "{} requested, {} quarantined",
            n("download.requested"),
            n("download.quarantined")
        ),
    );
    let badges = lock(&shared.badges).clone();
    c.add(
        "native.badgeAndNotify",
        badges.contains(&3) && n("notify.requested") >= 1,
        format!(
            "badges {badges:?}, notify {} (not shown)",
            n("notify.requested")
        ),
    );
    let counters = shared.host_status().map_or_default(|s| s.stats);
    c.add(
        "ipc.unknownTypeIgnored",
        counters.unknown_types >= 1,
        format!("{counters:?}"),
    );
    c.add(
        "ipc.invalidSecretKeyAnsweredNotOk",
        counters.rejected_secret_requests >= 1,
        "",
    );
    Ok(())
}

/// Stops gracefully; the process is gone.
async fn stop_checks(shared: &Shared, c: &mut Checks) -> Result<(), String> {
    if shared.host_status().is_none() {
        return Ok(());
    }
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
    Ok(())
}

#[allow(clippy::too_many_lines)] // one assertion per smoke check
fn page_checks(c: &mut Checks, r: &Value) {
    c.add(
        "api.sessionAuthenticated",
        r["sessionStatus"] == 200,
        format!("GET /api/v1/auth/session -> {}", r["sessionStatus"]),
    );
    let st = &r["selftest"];
    c.add(
        "ipc.secretsRoundTrip",
        st["selftest"]["secrets"] == "ok",
        "secret.set/get/delete via the Keychain broker",
    );
    c.add(
        "ipc.invalidSecretKeyRejected",
        st["selftest"]["invalidKeyRejected"] == "ok",
        "",
    );
    let init = &st["init"];
    c.add(
        "ipc.initPayload",
        init["databaseKeyBytes"] == 32
            && init["blobKeyBytes"] == 32
            && init["keysDistinct"] == true
            && init["bootstrapSecretLength"] == 43
            && init["dataDirMode"] == "700",
        format!("{init}"),
    );
    c.add(
        "server.argv",
        init["argv"] == json!(["desktop-host"]),
        format!("{}", init["argv"]),
    );
    c.add(
        "server.minimalEnvironment",
        init["envKeys"] == json!(["HOME", "PATH", "TMPDIR"]),
        format!("{}", init["envKeys"]),
    );
    if std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some() {
        c.add(
            "sandbox.inheritedByServer",
            st["sandbox"]["sandboxed"] == true,
            format!("{}", st["sandbox"]),
        );
    }
    let shell = &r["shell"];
    c.add(
        "page.shellGlobal",
        shell["platform"] == "macos"
            && shell["frozen"] == true
            && shell["postIsFunction"] == true
            && r["shellTamperResisted"] == true,
        format!("{shell}"),
    );
    c.add(
        "page.shellGlobalNotInSubframe",
        r["subframeHasShell"] == false && r["subframeHasInternals"] == false,
        "",
    );
    let probe = &r["sandboxedProbe"];
    c.add(
        "ipc.sandboxedFrameCannotReachBridge",
        probe["hasInternals"] == false
            && probe["hasShell"] == false
            && probe["parentShell"] == "blocked",
        format!("{probe}"),
    );
    c.add(
        "ipc.onlyAllowlistedCommands",
        r["invokeSetupCommand"] == "denied"
            && r["invokeCorePlugin"] == "denied"
            && r["invokeWindowPlugin"] == "denied",
        format!(
            "setup {}, app {}, window {}",
            r["invokeSetupCommand"], r["invokeCorePlugin"], r["invokeWindowPlugin"]
        ),
    );
    c.add(
        "block.foreignImage",
        r["foreignImage"] == "blocked",
        format!("{}", r["foreignImage"]),
    );
    c.add(
        "block.foreignFetch",
        r["foreignFetch"] == "blocked",
        format!("{}", r["foreignFetch"]),
    );
    c.add(
        "allow.dataImage",
        r["dataImage"] == "loaded",
        format!("{}", r["dataImage"]),
    );
    c.add(
        "remoteImages.httpsOnlyImagesOnly",
        r["remoteImagesOn"] == true
            && r["foreignImageWhileImagesOn"] == "blocked"
            && r["foreignFetchWhileImagesOn"] == "blocked",
        "http: images and fetches stay blocked while https: images are allowed",
    );
    c.add(
        "deny.windowOpen",
        r["windowOpen"] == "denied" && r["windowOpenJavascript"] == "denied",
        "",
    );
    c.add(
        "bridge.invalidPayloadsRefused",
        r["invalidPayloadsAccepted"] == 0,
        format!("{} accepted", r["invalidPayloadsAccepted"]),
    );
    c.add(
        "bridge.openExternalRefusedWithoutInput",
        r["openExternalWithoutActivation"] == false,
        "",
    );
    c.add(
        "deny.foreignHitsZero",
        r["foreignHits"] == 0,
        format!(
            "requests that reached the second loopback origin: {}",
            r["foreignHits"]
        ),
    );
    c.add(
        "deny.mainFrameStayedOnOrigin",
        r["stillOnOrigin"] == true,
        "",
    );
    c.add(
        "command.shellCommandEvent",
        r["commands"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "refresh")),
        format!("{}", r["commands"]),
    );
}

async fn cleanup(app: &AppHandle, shared: &Shared, c: &mut Checks) {
    let _ = hostctl::shutdown(shared).await;
    let profile = shared
        .active_connection()
        .and_then(|conn| conn.profile_bytes());
    main_window::close(app, shared);
    tokio::time::sleep(Duration::from_millis(300)).await;
    if let Some(p) = profile {
        c.add(
            "cleanup.webviewData",
            app.remove_profile(p).await.is_ok(),
            "",
        );
    }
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
    let _ = app.get_webview_window("home");
}

/// Keeps Keychain operations from prompting during the smoke test.
pub fn keychain_guard() -> Option<NoInteractionGuard> {
    NoInteractionGuard::new().ok()
}
