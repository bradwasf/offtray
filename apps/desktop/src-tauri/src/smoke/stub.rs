//! The `stub` smoke profile: the protocol stub (`crates/offtray-ipc`
//! example) and its test page, which probes the bridge, the navigation and
//! request policies and frame isolation from inside the page and reports to
//! the stub (`/__stub/report`). Its `selftest` also proves the exact `init`
//! payload, argv, environment and (sandboxed builds) sandbox inheritance.

use std::time::{Duration, Instant};

use offtray_ipc::ShellCommand;
use serde_json::{Value, json};
use tauri::AppHandle;

use crate::automation::{Checks, wait_for};
use crate::main_window;
use crate::state::{Shared, lock};

/// The stub profile: the bundled (or `OFFTRAY_DEV_SERVER`) stub server and
/// its test page.
#[allow(clippy::too_many_lines)]
pub async fn run(app: &AppHandle, shared: &Shared, c: &mut Checks) -> Result<(), String> {
    let Some(origin) = super::start_host(app, shared, c, false).await? else {
        return Ok(());
    };
    let window = super::main_page(app, shared, c, &origin).await?;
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
