//! The main window: a locked-down webview showing the active server's UI.
//!
//! Every launch of a server origin gets a fresh window label and a runtime
//! capability scoped to exactly that origin and label, granting only
//! `shell_post` plus the two window-plugin commands Tauri's own
//! `data-tauri-drag-region` handler uses (`start_dragging`,
//! `internal_toggle_maximize`). The window is created at `about:blank`;
//! the content rule list is compiled and attached, the session cookie (host
//! mode) is installed, and only then does it navigate to the origin.

use std::sync::{Arc, Mutex};

use offtray_desktop_core::connection::Connection;
use offtray_desktop_core::handshake::SessionCookie;
use offtray_desktop_core::identity;
use offtray_desktop_core::origin::Origin;
use offtray_desktop_core::policy::bridge::BridgeValidator;
use offtray_desktop_core::policy::download::sanitize;
use offtray_desktop_core::policy::navigation::{DownloadDecision, NavDecision, NavigationPolicy};
use offtray_desktop_core::policy::requests;
use offtray_desktop_core::scripts;
use offtray_desktop_core::settings::WindowFrame;
use offtray_ipc::ShellCommand;
use tauri::ipc::CapabilityBuilder;
use tauri::webview::cookie::{Cookie, SameSite};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::state::{HostSession, MainView, Shared, lock};

/// `#0B0C0E`: the UI's dark background, to avoid white flashes.
pub const BACKGROUND: tauri::window::Color = tauri::window::Color(0x0B, 0x0C, 0x0E, 0xFF);

/// Opens (or reuses) the main window for `connection` at `origin`.
pub async fn open(
    app: &AppHandle,
    shared: &Shared,
    connection: &Connection,
    origin: Origin,
    session: Option<HostSession>,
) -> Result<(), String> {
    let token = session.as_ref().map(|s| s.token.clone());
    let current = lock(&shared.main).clone();
    // Reuse the window only while its bridge script carries the same session
    // token (a server restart means a new session and a new webview).
    if let Some(current) = current
        && current.connection_id == connection.id
        && current.origin == origin
        && current.session_token == token
        && let Some(w) = app.get_webview_window(&current.label)
    {
        {
            if let Some(s) = &session {
                install_cookie(&w, &s.cookie).map_err(|e| e.to_string())?;
            }
            w.navigate(origin.root_url()).map_err(|e| e.to_string())?;
            if !shared.is_smoke() {
                show(app, &w);
            }
            return Ok(());
        }
    }
    close(app, shared);

    let label = format!("main-{}", shared.next_seq());
    app.add_capability(
        CapabilityBuilder::new(format!("remote-{label}"))
            .remote(origin.capability_pattern())
            .local(false)
            .window(label.clone())
            .webview(label.clone())
            .permission("allow-shell-post")
            // Title-bar dragging and double-click zoom through Tauri's
            // `data-tauri-drag-region` handler. Nothing else of the window
            // plugin (no close, no create, no size or position setters).
            .permission("core:window:allow-start-dragging")
            .permission("core:window:allow-internal-toggle-maximize"),
    )
    .map_err(|e| format!("capability: {e}"))?;

    let policy = NavigationPolicy::new(origin.clone());
    *lock(&shared.main) = Some(MainView {
        label: label.clone(),
        connection_id: connection.id.clone(),
        origin: origin.clone(),
        bridge: BridgeValidator::new(origin.clone()),
        remote_images: false,
        ui_ready: false,
        content_rules_active: false,
        session_token: token.clone(),
    });

    let window = build(
        app,
        shared,
        &label,
        connection,
        &origin,
        policy,
        token.as_ref(),
    )?;

    // Default-deny request rules first; fail closed if they cannot be set.
    if let Err(e) = apply_rules(&window, &origin, false).await {
        let _ = window.destroy();
        *lock(&shared.main) = None;
        return Err(format!(
            "The webview's request filter could not be set up ({e})."
        ));
    }
    if let Some(m) = lock(&shared.main).as_mut() {
        m.content_rules_active = true;
    }
    shared.count("contentRules.applied");
    if let Some(s) = &session {
        install_cookie(&window, &s.cookie).map_err(|e| e.to_string())?;
    }
    window
        .navigate(origin.root_url())
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn build(
    app: &AppHandle,
    shared: &Shared,
    label: &str,
    connection: &Connection,
    origin: &Origin,
    policy: NavigationPolicy,
    token: Option<&offtray_desktop_core::handshake::SessionToken>,
) -> Result<WebviewWindow, String> {
    let blank: tauri::Url = "about:blank".parse().map_err(|_| "url".to_owned())?;
    let nav_shared = shared.clone();
    let dl_shared = shared.clone();
    let load_shared = shared.clone();
    let win_shared = shared.clone();
    let nav_policy = policy.clone();
    let load_origin = origin.clone();
    let load_app = app.clone();

    let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::External(blank))
        .title(identity::DISPLAY_NAME)
        .inner_size(1280.0, 820.0)
        .min_inner_size(WindowFrame::MIN_WIDTH, WindowFrame::MIN_HEIGHT)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .background_color(BACKGROUND)
        .visible(false)
        .devtools(cfg!(debug_assertions))
        .allow_link_preview(false)
        .disable_drag_drop_handler()
        .zoom_hotkeys_enabled(false)
        .initialization_script(scripts::bridge(
            identity::VERSION,
            origin,
            token.map(offtray_desktop_core::handshake::SessionToken::as_str),
        ))
        .on_navigation(move |url| match nav_policy.decide(url.as_str()) {
            NavDecision::Allow => true,
            NavDecision::Cancel(reason) => {
                nav_shared.count(&format!("nav.cancel.{}", reason.as_str()));
                false
            }
        })
        .on_new_window(move |_url, _features| NewWindowResponse::Deny)
        .on_download(move |_webview, event| on_download(&dl_shared, &policy, event))
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished && load_origin.matches(payload.url()) {
                load_shared.count("page.loaded");
                if !load_shared.is_smoke() {
                    show(&load_app, &window);
                }
            }
        });
    if let Some(profile) = connection.profile_bytes() {
        builder = builder.profile_identifier(profile);
    }
    if shared.is_smoke() {
        // Hidden window: keep timers running for the automated checks.
        builder = builder
            .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled);
    }
    if let Some(frame) = lock(&shared.settings).window.filter(WindowFrame::sane) {
        builder = builder
            .inner_size(frame.width, frame.height)
            .position(frame.x, frame.y);
    }
    let window = builder.build().map_err(|e| e.to_string())?;
    shared.count("webview.created");
    let close_app = app.clone();
    let close_label = label.to_owned();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { .. } = event {
            if let Some(w) = close_app.get_webview_window(&close_label) {
                remember_frame(&w, &win_shared);
            }
            crate::lifecycle::main_window_closing(&win_shared);
        }
    });
    let destroyed_shared = shared.clone();
    let destroyed_label = label.to_owned();
    let destroyed_app = app.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Destroyed = event {
            crate::lifecycle::main_window_destroyed(
                &destroyed_app,
                &destroyed_shared,
                &destroyed_label,
            );
        }
    });
    Ok(window)
}

fn on_download(shared: &Shared, policy: &NavigationPolicy, event: DownloadEvent<'_>) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            shared.count("download.requested");
            if policy.decide_download(url.as_str()) == DownloadDecision::Refuse {
                shared.count("download.refused");
                return false;
            }
            let suggested = destination
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned);
            let name = sanitize(suggested.as_deref());
            let chosen = if shared.is_automated() {
                // Automated checks never show panels: save into their temp dir.
                let dir = shared.layout.root().join("downloads");
                let _ = std::fs::create_dir_all(&dir);
                Some(dir.join(format!("{}-{name}", shared.next_seq())))
            } else {
                choose_path(&name)
            };
            let Some(path) = chosen else {
                shared.count("download.cancelled");
                return false;
            };
            destination.clone_from(&path);
            lock(&shared.downloads).insert(url.to_string(), path);
            true
        }
        DownloadEvent::Finished { url, success, .. } => {
            if let Some(path) = lock(&shared.downloads).remove(url.as_str()) {
                if success && quarantine(&path) {
                    shared.count("download.quarantined");
                } else if success {
                    shared.count("download.unquarantined");
                }
            }
            true
        }
        _ => false,
    }
}

#[cfg(target_os = "macos")]
fn choose_path(name: &str) -> Option<std::path::PathBuf> {
    offtray_desktop_macos::choose_save_path(name)
}

#[cfg(target_os = "macos")]
fn quarantine(path: &std::path::Path) -> bool {
    offtray_desktop_macos::quarantine(path, identity::DISPLAY_NAME).is_ok()
        && offtray_desktop_macos::is_quarantined(path)
}

/// Compiles and attaches the content rule list; resolves when active.
pub async fn apply_rules(
    window: &WebviewWindow,
    origin: &Origin,
    remote_images: bool,
) -> Result<(), String> {
    let json = requests::content_rules(origin, remote_images);
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    window
        .with_webview(move |pv| {
            let tx = tx.clone();
            offtray_desktop_macos::apply_content_rules(
                pv.inner(),
                requests::RULE_LIST_ID,
                &json,
                move |r| {
                    if let Some(tx) = lock(&tx).take() {
                        let _ = tx.send(r);
                    }
                },
            );
        })
        .map_err(|e| e.to_string())?;
    tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .map_err(|_| "timed out".to_owned())?
        .map_err(|_| "cancelled".to_owned())?
}

fn install_cookie(window: &WebviewWindow, c: &SessionCookie) -> tauri::Result<()> {
    window.set_cookie(webview_cookie(c))
}

fn webview_cookie(c: &SessionCookie) -> Cookie<'static> {
    let mut cookie = Cookie::build((c.name.clone(), c.value.as_str().to_owned()))
        .domain(c.host.clone())
        .path(c.path.clone())
        .http_only(true)
        .same_site(SameSite::Strict);
    // Wry maps Some(false) to the string "FALSE". Foundation treats the
    // presence of that property as Secure, even on the HTTP loopback host.
    if c.secure {
        cookie = cookie.secure(true);
    }
    cookie.build()
}

pub fn show(app: &AppHandle, window: &WebviewWindow) {
    crate::lifecycle::set_dock_visible(app, true);
    let _ = window.show();
    let _ = window.set_focus();
}

/// Closes the main window (if any).
pub fn close(app: &AppHandle, shared: &Shared) {
    let current = lock(&shared.main).take();
    if let Some(m) = current
        && let Some(w) = app.get_webview_window(&m.label)
    {
        let _ = w.destroy();
    }
}

/// The active main window, if any.
pub fn current(app: &AppHandle, shared: &Shared) -> Option<(WebviewWindow, MainView)> {
    let view = lock(&shared.main).clone()?;
    app.get_webview_window(&view.label).map(|w| (w, view))
}

/// Sends a menu/shortcut command into the page.
pub fn dispatch(app: &AppHandle, shared: &Shared, command: ShellCommand) -> bool {
    let Some((window, view)) = current(app, shared) else {
        return false;
    };
    window
        .eval(scripts::dispatch(command, &view.origin))
        .is_ok()
}

/// Saves the window frame (logical points) for the next launch.
pub fn remember_frame(window: &WebviewWindow, shared: &Shared) {
    let Ok(scale) = window.scale_factor() else {
        return;
    };
    let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
    let pos = pos.to_logical::<f64>(scale);
    let size = size.to_logical::<f64>(scale);
    let frame = WindowFrame {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
        maximized: window.is_maximized().unwrap_or(false),
    };
    if frame.sane() && !shared.is_automated() {
        lock(&shared.settings).window = Some(frame);
        shared.save_settings();
    }
}

#[cfg(test)]
mod tests {
    use offtray_desktop_core::handshake::parse_session_cookie;

    use super::{Origin, SameSite, webview_cookie};

    #[test]
    fn webview_preserves_secure_attribute_presence() -> Result<(), &'static str> {
        for (url, header, secure) in [
            (
                "http://127.0.0.1:8484",
                "offtray_session=example; Path=/; HttpOnly; SameSite=Strict",
                None,
            ),
            (
                "https://mail.example.test",
                "__Host-offtray_session=example; Path=/; HttpOnly; SameSite=Strict; Secure",
                Some(true),
            ),
        ] {
            let origin = Origin::parse(url).ok_or("test origin")?;
            let session = parse_session_cookie([header], &origin).ok_or("test cookie")?;
            let cookie = webview_cookie(&session);
            assert_eq!(cookie.secure(), secure);
            assert_eq!(cookie.http_only(), Some(true));
            assert_eq!(cookie.same_site(), Some(SameSite::Strict));
            assert_eq!(cookie.domain(), Some(origin.host()));
            assert_eq!(cookie.path(), Some("/"));
        }
        Ok(())
    }
}
