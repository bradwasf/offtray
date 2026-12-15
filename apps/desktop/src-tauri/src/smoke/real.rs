//! The `real` smoke profile (default): the bundled `offtray-server` with the
//! demo flag and its embedded web UI. The checks drive the UI the way an
//! owner would (clicks, the native menu command, "Load images", an
//! attachment download) through compiled-in page helpers (`page.js`) and
//! observe the native side (counters, cookie store, Keychain, rule list,
//! TCP probes). Results carry counts and booleans, never mail content.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use offtray_desktop_core::handshake;
use offtray_desktop_core::identity;
use offtray_desktop_core::origin::Origin;
use offtray_desktop_core::secrets::{KeychainStore, MemoryStore, SecretStore, host_keys};
use offtray_desktop_core::supervisor::HostConfig;
use offtray_ipc::{
    Decoded, FatalCode, Init, NdjsonReader, NonEmptyString, PROTOCOL_VERSION, ServerToShell,
    ShellCommand, ShellToServer, encode_line,
};
use serde_json::{Value, json};
use tauri::{AppHandle, WebviewWindow};
use tokio::io::AsyncWriteExt as _;
use url::Url;

use crate::automation::{Checks, is, num, page, wait_for};
use crate::main_window;
use crate::state::{Shared, lock};

/// The secret-store key under which the server keeps its server secret
/// (`offtray-server`'s `SERVER_SECRET_KEY`).
const SERVER_SECRET_KEY: &str = "server/secret";

#[allow(clippy::too_many_lines)] // one assertion per smoke check
pub async fn run(app: &AppHandle, shared: &Shared, c: &mut Checks) -> Result<(), String> {
    let Some(origin) = super::start_host(app, shared, c, true).await? else {
        return Ok(());
    };
    healthz(&origin, c).await;
    session_routes(shared, &origin, c).await;
    let window = super::main_page(app, shared, c, &origin).await?;
    ui(app, shared, c, &window).await?;
    remote_images_and_attachments(shared, c, &window).await?;
    bridge_and_policy(app, shared, c, &window, &origin).await?;
    broker_and_activity(shared, c, &window).await?;
    gmail_consent(app, shared, c, &window, &origin).await?;
    sandbox_probe(shared, c).await;
    Ok(())
}

/// Which server behaviour this run met (security review F-02): does the
/// session cookie alone still authenticate `GET /auth/session`, and does the
/// cookie plus the session token? Rust-side requests, values never printed.
async fn session_routes(shared: &Shared, origin: &Origin, c: &mut Checks) {
    let Some(session) = lock(&shared.host).as_ref().and_then(|h| h.session.clone()) else {
        c.add("api.sessionToken", false, "no host session");
        return;
    };
    let probe = |with_token: bool| {
        let session = session.clone();
        let origin = origin.clone();
        async move {
            let client = offtray_desktop_core::http::loopback_client().ok()?;
            let cookie = session.cookie.for_origin(&origin)?;
            let mut req = client
                .get(origin.join(handshake::SESSION_PATH)?)
                .header("cookie", format!("{}={}", cookie.name(), cookie.value()));
            if with_token {
                req = req.header("x-csrf-token", session.token.as_str());
            }
            Some(req.send().await.ok()?.status().as_u16())
        }
    };
    let cookie_only = probe(false).await;
    let with_token = probe(true).await;
    c.add(
        "api.sessionToken",
        with_token == Some(200),
        format!(
            "GET /api/v1/auth/session: cookie + x-csrf-token -> {}; cookie only -> {} ({})",
            with_token.unwrap_or(0),
            cookie_only.unwrap_or(0),
            if cookie_only == Some(401) {
                "server requires the session token (F-02 fix present)"
            } else {
                "server still accepts the cookie alone (F-02 fix not in this server build)"
            }
        ),
    );
}

async fn healthz(origin: &Origin, c: &mut Checks) {
    let ok = async {
        let client = offtray_desktop_core::http::loopback_client().ok()?;
        let r = client
            .get(origin.join(handshake::HEALTH_PATH)?)
            .send()
            .await
            .ok()?;
        let status = r.status().as_u16();
        let body = r.bytes().await.ok()?;
        Some(handshake::is_healthy(status, &body))
    }
    .await
    .unwrap_or(false);
    c.add("http.healthz", ok, "exactly {\"status\":\"ok\"}");
}

#[allow(clippy::too_many_lines)] // one assertion per smoke check
async fn ui(
    app: &AppHandle,
    shared: &Shared,
    c: &mut Checks,
    window: &WebviewWindow,
) -> Result<(), String> {
    let ui_ready = wait_for(Duration::from_secs(30), || {
        shared.counter("bridge.ui_ready") >= 1
    })
    .await;
    c.add("bridge.uiReady", ui_ready, "ui_ready posted by the real UI");

    let s = page(window, "shell", &json!([])).await?;
    let token_len = lock(&shared.main)
        .as_ref()
        .and_then(|m| m.session_token.as_ref().map(|t| t.as_str().len()))
        .unwrap_or(0);
    c.add(
        "page.shellGlobal",
        is(&s, "present", &json!(true))
            && is(&s, "top", &json!(true))
            && is(
                &s,
                "origin",
                &json!(lock(&shared.main).as_ref().map(|m| m.origin.serialized())),
            )
            && is(&s, "platform", &json!("macos"))
            && is(&s, "version", &json!(identity::VERSION))
            && is(
                &s,
                "keys",
                &json!(["platform", "post", "sessionToken", "version"]),
            )
            && is(&s, "postIsFunction", &json!(true))
            && is(&s, "frozen", &json!(true))
            && is(&s, "writable", &json!(false))
            && is(&s, "configurable", &json!(false))
            && is(&s, "tamperResisted", &json!(true)),
        s.to_string(),
    );
    c.add(
        "page.sessionTokenInMainFrame",
        is(&s, "sessionTokenType", &json!("string"))
            && token_len > 0
            && num(&s, "sessionTokenLength") == u64::try_from(token_len).unwrap_or(0),
        format!(
            "__OFFTRAY_SHELL__.sessionToken: a string of {} characters, the token of the app's desktop session",
            num(&s, "sessionTokenLength")
        ),
    );
    c.add(
        "page.uiDetectedShell",
        is(&s, "dataShell", &json!("macos")),
        "the UI switched to its Mac shell layout (data-shell=macos)",
    );

    let inbox = page(window, "inbox", &json!([25000])).await?;
    c.add(
        "ui.inboxWithBothDemoAccounts",
        num(&inbox, "apiAccounts") == 2
            && is(&inbox, "allAccountsInSidebar", &json!(true))
            && num(&inbox, "conversationRows") > 0,
        inbox.to_string(),
    );
    let session = page(window, "session", &json!([])).await?;
    c.add(
        "api.desktopSession",
        num(&session, "status") == 200 && is(&session, "kind", &json!("desktop")),
        session.to_string(),
    );

    c.add(
        "command.dispatched",
        main_window::dispatch(app, shared, ShellCommand::CommandPalette),
        "command_palette from the native side",
    );
    let p = page(window, "palette", &json!([])).await?;
    c.add(
        "command.paletteOpened",
        is(&p, "opened", &json!(true)) && is(&p, "closed", &json!(true)),
        p.to_string(),
    );

    // Title bar: Tauri's own `data-tauri-drag-region` handler. Synthetic
    // presses show which presses it takes (a drag) and which reach the page
    // (clicks); a real drag needs a real mouse (see README).
    let d = page(window, "drag", &json!([])).await?;
    c.add(
        "titlebar.tauriDragRegions",
        num(&d, "regions") >= 2
            && num(&d, "dragSamples") > 0
            && num(&d, "headerControls") > 0
            && num(&d, "headerControlsSwallowed") == 0
            && num(&d, "separatorsSwallowed") == 0,
        format!(
            "{} drag regions; {} of {} presses in the top 28 px started a drag (not: {}); {} header controls and {} pane separators, {} and {} swallowed",
            num(&d, "regions"),
            num(&d, "dragSamples"),
            num(&d, "samples"),
            d.get("notDraggable").map_or_default(ToString::to_string),
            num(&d, "headerControls"),
            num(&d, "separators"),
            num(&d, "headerControlsSwallowed"),
            num(&d, "separatorsSwallowed")
        ),
    );
    c.add(
        "titlebar.noControlsInTopStrip",
        num(&d, "controlsInTopStrip") == 0,
        d.get("controlsInTopStripWhat")
            .map_or_default(ToString::to_string),
    );
    let before = window.is_maximized().unwrap_or(false);
    let _ = page(window, "doublePress", &json!([])).await?;
    let zoomed = wait_for(Duration::from_secs(3), || {
        window.is_maximized().unwrap_or(before) != before
    })
    .await;
    let _ = page(window, "doublePress", &json!([])).await?;
    let restored = wait_for(Duration::from_secs(3), || {
        window.is_maximized().unwrap_or(!before) == before
    })
    .await;
    c.add(
        "titlebar.doubleClickZooms",
        zoomed && restored,
        format!(
            "double press on a header: zoomed {zoomed}, second double press restored {restored}"
        ),
    );
    let acl = page(window, "windowPluginAcl", &json!([])).await?;
    c.add(
        "ipc.windowPluginOnlyDragCommands",
        is(&acl, "toggleMaximize", &json!("allowed"))
            && is(&acl, "toggleMaximizeBack", &json!("allowed"))
            && is(&acl, "close", &json!("denied"))
            && is(&acl, "setTitle", &json!("denied"))
            && is(&acl, "appVersion", &json!("denied"))
            && is(&acl, "setupCommand", &json!("denied")),
        acl.to_string(),
    );
    c.add(
        "window.stillHidden",
        !window.is_visible().unwrap_or(true),
        "",
    );
    Ok(())
}

/// Counts TCP connections that reach a loopback listener (the `https:`
/// image probe: a request the rule list lets through opens a connection;
/// a blocked one never does).
struct Probe {
    port: u16,
    hits: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}

impl Probe {
    async fn start() -> Result<Self, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let hits = Arc::new(AtomicU64::new(0));
        let counted = hits.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        Ok(Self { port, hits, task })
    }
    fn url(&self, n: u32) -> String {
        format!("https://127.0.0.1:{}/probe-{n}.png", self.port)
    }
    fn hits(&self) -> u64 {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one assertion per smoke check
async fn remote_images_and_attachments(
    shared: &Shared,
    c: &mut Checks,
    window: &WebviewWindow,
) -> Result<(), String> {
    let t = page(window, "targets", &json!([])).await?;
    let images = t.get("images").and_then(Value::as_str).map(str::to_owned);
    let attachment = t
        .get("attachment")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let other = t.get("other").and_then(Value::as_str).map(str::to_owned);
    c.add(
        "demo.targetsFound",
        images.is_some() && attachment.is_some() && other.is_some(),
        format!(
            "inbox conversations {}; one with blocked remote images: {}; one with an attachment: {}",
            num(&t, "total"),
            images.is_some(),
            attachment.is_some()
        ),
    );
    let (Some(images), Some(attachment), Some(other)) = (images, attachment, other) else {
        return Ok(());
    };

    // The conversation with blocked remote images, in the sandboxed frame.
    let o = page(window, "open", &json!([images])).await?;
    c.add(
        "ui.conversationOpened",
        is(&o, "opened", &json!(true)),
        o.to_string(),
    );
    let before_settings = shared.counter("bridge.show_host_settings");
    let f = page(window, "mailFrame", &json!([])).await?;
    let tokens: Vec<&str> = f
        .get("sandboxTokens")
        .and_then(Value::as_array)
        .map_or_default(|a| a.iter().filter_map(Value::as_str).collect());
    c.add(
        "mailFrame.sandboxedWithoutScripts",
        is(&f, "found", &json!(true))
            && is(&f, "sandboxAttribute", &json!(true))
            && is(&f, "srcdoc", &json!(true))
            && !tokens.contains(&"allow-scripts")
            && !tokens.contains(&"allow-top-navigation")
            && !tokens.contains(&"allow-popups")
            && is(&f, "cspMeta", &json!(true))
            && is(&f, "cspDefaultNone", &json!(true)),
        f.to_string(),
    );
    c.add(
        "mailFrame.cannotReachBridge",
        is(&f, "frameHasShell", &json!(false))
            && is(&f, "frameHasInternals", &json!(false))
            && is(&f, "frameSessionTokenVisible", &json!(false))
            && is(&f, "scriptRan", &json!(false))
            && shared.counter("bridge.show_host_settings") == before_settings,
        "no bridge, session token or IPC global in the frame; a script inserted into it does not run, so its post to the parent bridge never arrives",
    );

    // Remote images: blocked by the rule list until "Load images", then
    // https: images reach the network, then blocked again after leaving.
    let probe = Probe::start().await?;
    let _ = page(window, "probeImage", &json!([probe.url(1)])).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let hits_off = probe.hits();
    let li = page(window, "loadImages", &json!([])).await?;
    let on = wait_for(Duration::from_secs(10), || {
        shared.counter("bridge.remote_images.on") >= 1
            && lock(&shared.main).as_ref().is_some_and(|m| m.remote_images)
    })
    .await;
    let _ = page(window, "probeImage", &json!([probe.url(2)])).await?;
    let _ = wait_for(Duration::from_secs(4), || probe.hits() > hits_off).await;
    let hits_on = probe.hits();
    let left = page(window, "open", &json!([other])).await?;
    let off = wait_for(Duration::from_secs(10), || {
        shared.counter("bridge.remote_images.off") >= 1
            && lock(&shared.main)
                .as_ref()
                .is_some_and(|m| !m.remote_images)
    })
    .await;
    let _ = page(window, "probeImage", &json!([probe.url(3)])).await?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let hits_after = probe.hits();
    c.add(
        "remoteImages.blockedBeforeLoadImages",
        hits_off == 0,
        format!("{hits_off} connection(s) to the https: image probe"),
    );
    c.add(
        "remoteImages.allowedAfterLoadImages",
        is(&li, "clicked", &json!(true)) && on && hits_on > hits_off,
        format!(
            "the UI posted remote_images {{enabled:true}} ({li}); probe connections {hits_off} -> {hits_on}"
        ),
    );
    c.add(
        "remoteImages.blockedAgainAfterLeaving",
        is(&left, "opened", &json!(true)) && off && hits_after == hits_on,
        format!(
            "remote_images {{enabled:false}} after opening another conversation: {off}; probe connections {hits_on} -> {hits_after}"
        ),
    );
    drop(probe);

    // Attachment: the UI's blob: + <a download> path, through the download
    // handler (automated runs save into their temp dir instead of showing
    // the save panel), quarantined, never opened.
    let before = shared.counter("download.quarantined");
    let o = page(window, "open", &json!([attachment])).await?;
    let d = page(window, "downloadAttachment", &json!([])).await?;
    let saved = wait_for(Duration::from_secs(15), || {
        shared.counter("download.quarantined") > before
    })
    .await;
    let dir = shared.layout.root().join("downloads");
    let files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .map_or_default(|r| r.filter_map(Result::ok).map(|e| e.path()).collect());
    let quarantined = files
        .iter()
        .filter(|p| offtray_desktop_macos::is_quarantined(p))
        .count();
    c.add(
        "download.savedQuarantinedNeverOpened",
        is(&o, "opened", &json!(true))
            && is(&d, "clicked", &json!(true))
            && saved
            && quarantined >= 1
            && shared.counter("download.refused") == 0,
        format!(
            "{} requested, {} file(s) saved, {quarantined} quarantined; save panel not shown in automated runs; nothing opened",
            shared.counter("download.requested"),
            files.len()
        ),
    );
    Ok(())
}

async fn bridge_and_policy(
    _app: &AppHandle,
    shared: &Shared,
    c: &mut Checks,
    window: &WebviewWindow,
    origin: &Origin,
) -> Result<(), String> {
    let x = page(window, "openExternal", &json!([])).await?;
    c.add(
        "bridge.openExternalRefusedWithoutUserGesture",
        is(&x, "accepted", &json!(false))
            && shared.counter("external.refused.no_user_activation") >= 1
            && shared.counter("external.opened") == 0,
        x.to_string(),
    );
    let w = page(window, "windowOpen", &json!([])).await?;
    c.add(
        "deny.windowOpen",
        is(&w, "opened", &json!(false)),
        w.to_string(),
    );
    let before = shared.counter("nav.cancel.foreign_origin");
    let n = page(window, "navigateAway", &json!([])).await?;
    c.add(
        "nav.foreignCancelled",
        shared.counter("nav.cancel.foreign_origin") > before
            && is(&n, "stillOnOrigin", &json!(origin.serialized())),
        n.to_string(),
    );
    Ok(())
}

/// A synthetic OAuth client ID and secret for the Gmail check. Never sent
/// anywhere: the consent page is not opened and no code is exchanged.
const SMOKE_CLIENT_ID: &str = "1234567890-offtray-smoke.apps.googleusercontent.com";
const SMOKE_CLIENT_SECRET: &str = "offtray-smoke-client-secret";

/// Adding a Gmail account from inside the app, up to Google: Settings >
/// Accounts > Add account > Gmail in the real UI, the consent link handed to
/// the bridge, and Google's redirect to the server's loopback callback played
/// from outside the webview as a browser would send it (no cookie, no
/// `Origin`, cross-site). The consent is declined (`error=access_denied`), so
/// nothing needs Google or the network; a granted consent continues with the
/// code exchange covered by `crates/offtray-server/tests/gmail.rs`.
#[allow(clippy::too_many_lines)] // one assertion per smoke check
async fn gmail_consent(
    app: &AppHandle,
    shared: &Shared,
    c: &mut Checks,
    window: &WebviewWindow,
    origin: &Origin,
) -> Result<(), String> {
    let refused_before = shared.counter("external.refused.no_user_activation");
    let rejected_before = shared.counter_prefix("bridge.rejected.");
    let opened = main_window::dispatch(app, shared, ShellCommand::Settings);
    let s = page(
        window,
        "gmailStart",
        &json!([SMOKE_CLIENT_ID, SMOKE_CLIENT_SECRET]),
    )
    .await?;
    let callback = origin.join("/api/v1/oauth/callback");
    let redirect = callback.as_ref().map(Url::as_str);
    let text = |k: &str| s.get(k).and_then(Value::as_str);
    c.add(
        "gmail.consentStartedFromUi",
        opened
            && is(&s, "step", &json!("waiting"))
            && is(&s, "status", &json!("pending"))
            && is(&s, "secretCleared", &json!(true))
            && is(&s, "waiting", &json!(true)),
        format!(
            "Settings from the native command: {opened}; reached {}; authorization {}; secret field cleared {}; waiting shown {}",
            s.get("step").map_or_default(ToString::to_string),
            s.get("status").map_or_default(ToString::to_string),
            s.get("secretCleared").map_or_default(ToString::to_string),
            s.get("waiting").map_or_default(ToString::to_string),
        ),
    );
    c.add(
        "gmail.loopbackRedirectUri",
        redirect.is_some()
            && text("redirectUri") == redirect
            && text("redirectUriShown") == redirect
            && text("consentRedirectUri") == redirect,
        format!(
            "the UI shows, and the consent link carries, the app server's own callback {}",
            redirect.unwrap_or("(none)")
        ),
    );
    c.add(
        "gmail.consentLink",
        text("consentProtocol") == Some("https:")
            && text("consentHost") == Some("accounts.google.com")
            && is(&s, "consentClientIdMatches", &json!(true))
            && is(&s, "consentHasSecret", &json!(false))
            && text("scope") == Some("https://www.googleapis.com/auth/gmail.modify")
            && text("responseType") == Some("code")
            && text("codeChallengeMethod") == Some("S256")
            && num(&s, "stateLength") >= 32,
        format!(
            "{}//{}; the owner's client ID; no client secret in the URL: {}; scope {}; response_type {}; PKCE {}; state of {} characters",
            text("consentProtocol").unwrap_or("?"),
            text("consentHost").unwrap_or("?"),
            is(&s, "consentHasSecret", &json!(false)),
            text("scope").unwrap_or("?"),
            text("responseType").unwrap_or("?"),
            text("codeChallengeMethod").unwrap_or("?"),
            num(&s, "stateLength"),
        ),
    );
    let refused = shared.counter("external.refused.no_user_activation") - refused_before;
    let rejected = shared.counter_prefix("bridge.rejected.") - rejected_before;
    c.add(
        "gmail.consentLinkThroughBridge",
        refused >= 1 && rejected == 0 && shared.counter("external.opened") == 0,
        format!(
            "\"Open Google sign-in\" posted open_external; the bridge accepted the link ({rejected} rejected) and the gate held it for want of a real click ({refused}); a real click opens the default browser"
        ),
    );

    let (Some(callback), Some(state), Some(authorization_id)) = (
        callback,
        text("state").map(str::to_owned),
        text("authorizationId").map(str::to_owned),
    ) else {
        return Ok(());
    };
    let first = browser_redirect(&callback, &state).await;
    let o = page(window, "gmailOutcome", &json!([authorization_id])).await?;
    let replay = browser_redirect(&callback, &state).await;
    c.add(
        "gmail.browserRedirectReachesServer",
        first.as_ref().is_some_and(|r| {
            r.status == 200
                && r.html
                && r.csp_default_none
                && r.body.contains("Authorization did not complete")
        }),
        format!(
            "GET /api/v1/oauth/callback?state=…&error=access_denied, no cookie, no Origin, cross-site: {}",
            first.as_ref().map_or_else(|| "no answer".to_owned(), BrowserAnswer::summary)
        ),
    );
    c.add(
        "gmail.declinedConsentShownAndNothingConnected",
        is(&o, "denied", &json!(true))
            && num(&o, "apiStatus") == 200
            && is(&o, "authorizationStatus", &json!("denied"))
            && is(&o, "consentUrlCleared", &json!(true))
            && num(&o, "accounts") == 2
            && num(&o, "gmailAccounts") == 0
            && is(&o, "backToForm", &json!(true))
            && is(&o, "closed", &json!(true)),
        o.to_string(),
    );
    c.add(
        "gmail.redirectStateSingleUse",
        replay
            .as_ref()
            .is_some_and(|r| r.status == 200 && r.body.contains("Authorization did not complete")),
        format!(
            "the same redirect again: {}",
            replay
                .as_ref()
                .map_or_else(|| "no answer".to_owned(), BrowserAnswer::summary)
        ),
    );
    Ok(())
}

struct BrowserAnswer {
    status: u16,
    html: bool,
    csp_default_none: bool,
    body: String,
}

impl BrowserAnswer {
    fn summary(&self) -> String {
        let page = if self.body.contains("Authorization did not complete") {
            "the static \"did not complete\" page"
        } else if self.body.contains("Account connected") {
            "the static \"connected\" page"
        } else {
            "another page"
        };
        format!(
            "{} {page}, text/html {}, CSP default-src 'none' {}",
            self.status, self.html, self.csp_default_none
        )
    }
}

/// Google's redirect after a declined consent, as the system browser sends
/// it to the loopback redirect URI.
async fn browser_redirect(callback: &Url, state: &str) -> Option<BrowserAnswer> {
    let mut url = callback.clone();
    url.query_pairs_mut()
        .append_pair("state", state)
        .append_pair("error", "access_denied");
    let client = offtray_desktop_core::http::loopback_client().ok()?;
    let r = client
        .get(url)
        .header("accept", "text/html")
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .send()
        .await
        .ok()?;
    let header = |name: &str| {
        r.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map_or_default(str::to_owned)
    };
    let html = header("content-type").starts_with("text/html");
    let csp_default_none = header("content-security-policy").starts_with("default-src 'none'");
    let status = r.status().as_u16();
    let body = r.text().await.ok()?;
    Some(BrowserAnswer {
        status,
        html,
        csp_default_none,
        body,
    })
}

async fn broker_and_activity(
    shared: &Shared,
    c: &mut Checks,
    window: &WebviewWindow,
) -> Result<(), String> {
    let stats = shared.host_status().map_or_default(|s| s.stats);
    let ns = shared.keychain.clone();
    let stored = tokio::task::spawn_blocking(move || {
        matches!(
            KeychainStore::new(ns.secrets_service()).get(SERVER_SECRET_KEY),
            Ok(Some(v)) if !v.is_empty()
        )
    })
    .await
    .unwrap_or(false);
    c.add(
        "ipc.secretBrokerRoundTrip",
        stats.secret_requests >= 2 && stats.rejected_secret_requests == 0 && stored,
        format!(
            "{} secret request(s) from the server, all answered; its server secret (set on first run) is stored under the test service",
            stats.secret_requests
        ),
    );

    let s = page(window, "syncAll", &json!([])).await?;
    let statuses_ok = s
        .get("statuses")
        .and_then(Value::as_array)
        .is_some_and(|a| {
            !a.is_empty() && a.iter().all(|v| v.as_u64().is_some_and(|n| n / 100 == 2))
        });
    let synced = wait_for(Duration::from_secs(20), || {
        let a = lock(&shared.activity);
        a.iter().any(|x| x == "syncing") && a.last().is_some_and(|x| x == "idle")
    })
    .await;
    let activity = lock(&shared.activity).clone();
    let status_activity = shared.host_status().and_then(|s| s.activity);
    c.add(
        "ipc.activity",
        statuses_ok && synced && status_activity.as_deref() == Some("idle"),
        format!("sync requests {s}; activity {activity:?}; status {status_activity:?}"),
    );
    let badges = lock(&shared.badges).clone();
    c.add(
        "ipc.badge",
        !badges.is_empty() && badges.iter().any(|b| *b > 0),
        format!("badge counts {badges:?} (Dock badge not set in automated runs)"),
    );
    let stats = shared.host_status().map_or_default(|s| s.stats);
    c.add(
        "ipc.noProtocolAnomalies",
        stats.invalid_lines == 0 && stats.oversized_lines == 0 && stats.unknown_types == 0,
        format!("{stats:?}"),
    );
    Ok(())
}

/// Sandboxed builds: launches the bundled server once more with a data
/// directory outside the app's container. A server that inherited the
/// sandbox cannot create it and answers `fatal`. Fresh random keys that are
/// never stored; the process is stopped afterwards.
async fn sandbox_probe(shared: &Shared, c: &mut Checks) {
    if std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_none() {
        return;
    }
    let outside = std::path::PathBuf::from(format!(
        "/private/var/tmp/offtray-sandbox-probe-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let result = probe_outside(shared, &outside).await;
    let (ok, detail) = match result {
        Ok((code, message)) => (
            code == FatalCode::Internal && !outside.exists(),
            format!(
                "desktop-host with dataDir {}: fatal {} ({message})",
                outside.display(),
                code.as_str()
            ),
        ),
        Err(e) => (false, e),
    };
    c.add("sandbox.serverCannotWriteOutsideContainer", ok, detail);
    c.add(
        "sandbox.serverWorksInsideContainer",
        shared.counter("host.running") >= 1
            && offtray_desktop_core::layout::DataLayout::mode(&shared.layout.server_dir())
                == Some(0o700)
            && shared.layout.server_dir().join("mail.db").exists(),
        "the same binary opened its database in the container, listened on 127.0.0.1 and synced the mock provider (checks above)",
    );
}

async fn probe_outside(
    shared: &Shared,
    outside: &std::path::Path,
) -> Result<(FatalCode, String), String> {
    let program = shared.server_program.clone().ok_or("no server program")?;
    let keys = host_keys(&MemoryStore::default()).map_err(|e| e.to_string())?;
    let init = ShellToServer::Init(Init {
        protocol: PROTOCOL_VERSION,
        data_dir: NonEmptyString::new(outside.display().to_string()).map_err(|_| "path")?,
        web_root: NonEmptyString::new("embedded").map_err(|_| "webRoot")?,
        database_key: keys.database,
        blob_key: keys.blob,
        bootstrap_secret: offtray_desktop_core::secrets::bootstrap_secret()
            .map_err(|e| e.to_string())?,
        preferred_port: 0,
        demo: false,
    });
    let line = encode_line(&init).map_err(|e| e.to_string())?;
    let mut child = tokio::process::Command::new(program)
        .arg("desktop-host")
        .env_clear()
        .envs(HostConfig::environment())
        .current_dir(shared.layout.root())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn: {}", e.kind()))?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    stdin.write_all(&line).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;
    let mut reader = NdjsonReader::new(stdout);
    let first = tokio::time::timeout(
        Duration::from_secs(20),
        reader.next_message::<ServerToShell>(),
    )
    .await;
    drop(stdin);
    let outcome = match first {
        Ok(Ok(Some(Ok(Decoded::Message(ServerToShell::Fatal(f)))))) => Ok((f.code, f.message)),
        Ok(Ok(Some(Ok(Decoded::Message(ServerToShell::Ready(_)))))) => {
            Err("the server started outside the container (not confined)".to_owned())
        }
        other => Err(format!("unexpected answer: {}", short(&other))),
    };
    if tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    outcome
}

fn short<T: std::fmt::Debug>(v: &T) -> String {
    format!("{v:?}").chars().take(120).collect()
}
