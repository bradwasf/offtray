//! The `client` smoke profile: host mode (demo) as in `real`, then client
//! mode against a second, headless `offtray-server` at `--smoke-remote`
//! (started by `scripts/test-client-mode.sh`). The pairing code for that
//! server is read from stdin (never argv or the environment) and only typed
//! into its sign-in screen.
//!
//! Proves: the `meta` check (product, API version, setup state), the
//! connection opens its own webview at that origin with its own data store,
//! the web UI shows its sign-in screen, pairing-code sign-in reaches the
//! inbox, the local server's session cookie is not in the remote store (both
//! servers are on 127.0.0.1, where cookies ignore the port, so a shared store
//! would send it), and removing the connection deletes its data store.

use std::io::BufRead as _;
use std::time::Duration;

use offtray_desktop_core::connection::{self, ServerMode, SetupState};
use offtray_desktop_core::identity;
use serde_json::json;
use tauri::AppHandle;
use tauri::webview::cookie::Cookie;
use zeroize::Zeroizing;

use crate::automation::{Checks, is, num, page, wait_for};
use crate::state::{RunMode, Shared, lock};
use crate::{lifecycle, main_window};

fn read_code() -> Option<Zeroizing<String>> {
    let mut line = Zeroizing::new(String::new());
    std::io::stdin().lock().read_line(&mut line).ok()?;
    let code: String = line
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    (code.len() >= 8 && code.len() <= 64).then(|| Zeroizing::new(code))
}

#[allow(clippy::too_many_lines)] // one assertion per smoke check
pub async fn run(app: &AppHandle, shared: &Shared, c: &mut Checks) -> Result<(), String> {
    let RunMode::Smoke {
        remote: Some(remote),
        ..
    } = &shared.mode
    else {
        return Err("--smoke-remote <origin> is required for the client profile".into());
    };
    let remote = remote.clone();
    let code = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(read_code),
    )
    .await
    .map_err(|_| "no pairing code on stdin".to_owned())?
    .map_err(|e| e.to_string())?
    .ok_or("no pairing code on stdin")?;

    // 1. The local server and its UI, as in the real profile.
    let Some(local_origin) = super::start_host(app, shared, c, true).await? else {
        return Ok(());
    };
    let local_window = super::main_page(app, shared, c, &local_origin).await?;
    let ui_ready = wait_for(Duration::from_secs(30), || {
        shared.counter("bridge.ui_ready") >= 1
    })
    .await;
    c.add("local.uiReady", ui_ready, "");
    let local_cookies = super::session_cookies(&local_window, &local_origin).await?;
    let local_profile = shared.active_connection().map(|c| c.profile);

    // 2. "On a server I host": address and meta check (as the setup UI does).
    let origin = connection::parse_server_address(&remote)
        .map_err(|e| format!("address: {}", e.message()))?;
    let client = offtray_desktop_core::http::remote_client(&[]).map_err(|e| e.to_string())?;
    let meta = connection::check_server(&client, &origin, identity::API_VERSION).await;
    c.add(
        "client.metaCheck",
        meta.as_ref().is_ok_and(|m| {
            m.product == "offtray"
                && m.api_version == identity::API_VERSION
                && !m.server_version.is_empty()
                && m.mode == ServerMode::Headless
                && m.setup == SetupState::Ready
                && m.auth.enrollment_code
        }),
        match &meta {
            Ok(m) => format!(
                "product {}, apiVersion {}, serverVersion {}, mode {:?}, setup {:?}",
                m.product, m.api_version, m.server_version, m.mode, m.setup
            ),
            Err(e) => e.message(),
        },
    );
    meta.map_err(|e| e.message())?;

    // 3. Add the connection and open it (as `setup_add_remote`).
    let conn = {
        let mut conns = lock(&shared.connections);
        let conn = conns
            .add_remote("Test server", &origin, crate::commands::now())
            .map_err(|e| e.to_string())?;
        conns.set_active(&conn.id).map_err(|e| e.to_string())?;
        conn
    };
    let loads = shared.counter("page.loaded");
    let ready_before = shared.counter("bridge.ui_ready");
    main_window::open(app, shared, &conn, origin.clone(), None).await?;
    let loaded = wait_for(Duration::from_secs(20), || {
        shared.counter("page.loaded") > loads
    })
    .await;
    let (window, view) = main_window::current(app, shared).ok_or("no main window")?;
    c.add(
        "client.webviewAtRemoteOrigin",
        loaded
            && view.origin == origin
            && view.connection_id == conn.id
            && window.url().is_ok_and(|u| origin.matches(&u)),
        format!("{} (window {})", origin.serialized(), view.label),
    );
    let remote_before = super::session_cookies(&window, &origin).await?;
    c.add(
        "client.isolatedDataStore",
        local_cookies.len() == 1
            && remote_before.is_empty()
            && local_profile.is_some_and(|p| p != conn.profile),
        format!(
            "local store: {} session cookie(s); remote store before sign-in: {} (same host 127.0.0.1, different port)",
            local_cookies.len(),
            remote_before.len()
        ),
    );

    // 4. The web UI's sign-in screen, then pairing-code sign-in.
    let s = page(&window, "signInScreen", &json!([20000])).await?;
    let anonymous = page(&window, "session", &json!([])).await?;
    c.add(
        "client.signInScreen",
        is(&s, "signInScreen", &json!(true))
            && is(&s, "pairingOffered", &json!(true))
            && is(&s, "inbox", &json!(false))
            && num(&anonymous, "status") == 401,
        format!(
            "{s}; GET /auth/session before sign-in -> {}",
            anonymous["status"]
        ),
    );
    // Through the UI's own form when it offers one. Otherwise (the UI shows
    // its "not signed in" message instead, see the README's known issues)
    // the same request from the page, then a reload, so the rest of client
    // mode is still exercised; `client.signInScreen` stays failed then.
    let via_form = is(&s, "pairingOffered", &json!(true));
    let p = if via_form {
        page(&window, "pair", &json!([code.as_str()])).await?
    } else {
        let r = page(&window, "pairViaApi", &json!([code.as_str()])).await?;
        let loads = shared.counter("page.loaded");
        window
            .navigate(origin.root_url())
            .map_err(|e| e.to_string())?;
        let _ = wait_for(Duration::from_secs(15), || {
            shared.counter("page.loaded") > loads
        })
        .await;
        r
    };
    drop(code);
    let session = page(&window, "session", &json!([])).await?;
    let remote_ready = wait_for(Duration::from_secs(20), || {
        shared.counter("bridge.ui_ready") > ready_before
    })
    .await;
    c.add(
        "client.pairingCodeSignIn",
        (if via_form {
            is(&p, "inbox", &json!(true))
        } else {
            num(&p, "status") == 200 && is(&p, "kind", &json!("browser"))
        }) && remote_ready,
        format!(
            "{} {p}; session {session}; ui_ready from the remote UI: {remote_ready}",
            if via_form {
                "through the sign-in form:"
            } else {
                "through the page's API (no sign-in form shown):"
            }
        ),
    );
    let inbox = page(&window, "inbox", &json!([20000])).await?;
    c.add(
        "client.remoteInbox",
        num(&inbox, "sidebarAccounts") == 2
            && is(&inbox, "allAccountsInSidebar", &json!(true))
            && num(&inbox, "conversationRows") > 0,
        inbox.to_string(),
    );
    let shell = page(&window, "shell", &json!([])).await?;
    c.add(
        "client.bridgeAtRemoteOrigin",
        is(&shell, "present", &json!(true))
            && is(&shell, "origin", &json!(origin.serialized()))
            && is(&shell, "sessionTokenType", &json!("undefined"))
            && is(&shell, "keys", &json!(["platform", "post", "version"])),
        "bridge present at the remote origin, without a session token (the app does not sign in for the owner in client mode)",
    );
    let remote_after = super::session_cookies(&window, &origin).await?;
    c.add(
        "client.cookiesNotShared",
        remote_after.len() == 1
            && local_cookies.len() == 1
            && remote_after.first().map(Cookie::value) != local_cookies.first().map(Cookie::value),
        format!(
            "remote store after sign-in: {} session cookie(s), different from the local server's",
            remote_after.len()
        ),
    );

    // 5. Removing the connection deletes its webview data store.
    let profile = conn.profile_bytes().ok_or("no profile id")?;
    let before = app
        .fetch_profile_identifiers()
        .await
        .is_ok_and(|ids| ids.contains(&profile));
    lifecycle::remove_connection(app, shared, &conn.id, false).await?;
    let after = app
        .fetch_profile_identifiers()
        .await
        .map_or(true, |ids| ids.contains(&profile));
    c.add(
        "client.removeDeletesWebviewData",
        before
            && !after
            && shared.counter("profile.removed") >= 1
            && lock(&shared.connections).get(&conn.id).is_none(),
        format!("data store listed before: {before}, after: {after}"),
    );
    Ok(())
}
