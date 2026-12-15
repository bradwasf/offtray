//! The app's own window ("home"): welcome, setup, Servers, Settings, and the
//! native loading / error states. It loads only the bundled setup UI and has
//! its own capability (`capabilities/setup.json`).

use offtray_desktop_core::identity;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::main_window::BACKGROUND;
use crate::state::{Shared, lock};

pub const LABEL: &str = "home";

/// Remembers which screen to show next (consumed by `setup_state`).
pub fn set_route(shared: &Shared, route: Option<&str>) {
    *lock(&shared.home_route) = route.map(str::to_owned);
}

/// The requested screen. Read, not consumed: the next `show` replaces it
/// (React may ask twice while mounting).
pub fn take_route(shared: &Shared) -> Option<String> {
    lock(&shared.home_route).clone()
}

fn is_local_ui(url: &tauri::Url) -> bool {
    if url.scheme() == "tauri" && url.host_str() == Some("localhost") {
        return true;
    }
    // `tauri dev` serves the setup UI from the Vite dev server.
    cfg!(debug_assertions)
        && url.scheme() == "http"
        && url.host_str() == Some("localhost")
        && url.port() == Some(5183)
}

pub fn show(app: &AppHandle, shared: &Shared, route: Option<&str>) {
    if shared.is_smoke() {
        return;
    }
    set_route(shared, route);
    crate::lifecycle::set_dock_visible(app, true);
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = app.emit_to(LABEL, "navigate", route.unwrap_or(""));
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let closed_shared = shared.clone();
    let closed_app = app.clone();
    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title(identity::DISPLAY_NAME)
        .inner_size(820.0, 640.0)
        .min_inner_size(560.0, 500.0)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .background_color(BACKGROUND)
        .devtools(cfg!(debug_assertions))
        .allow_link_preview(false)
        .zoom_hotkeys_enabled(false)
        .disable_drag_drop_handler()
        .on_navigation(is_local_ui)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .build();
    match built {
        Ok(w) => {
            w.on_window_event(move |event| {
                match event {
                    // Refresh approval status after returning from System Settings.
                    tauri::WindowEvent::Focused(true) => emit_state(&closed_app, &closed_shared),
                    tauri::WindowEvent::Destroyed => {
                        crate::lifecycle::after_window_closed(&closed_app, &closed_shared);
                    }
                    _ => {}
                }
            });
            let _ = w.set_focus();
        }
        Err(_) => shared.count("home.build_failed"),
    }
}

pub fn hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.close();
    }
}

/// Pushes the current state to the setup UI.
pub fn emit_state(app: &AppHandle, shared: &Shared) {
    if app.get_webview_window(LABEL).is_some() {
        let state = crate::commands::setup_state_value(app, shared, false);
        let _ = app.emit_to(LABEL, "app-state", state);
    }
}
