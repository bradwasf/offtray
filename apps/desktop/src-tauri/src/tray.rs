//! The menu-bar (tray) item: status, Open, Start/Stop/Restart (host mode),
//! Servers…, Quit. Rebuilt only when the status changes (no polling).

use offtray_desktop_core::connection::ConnectionKind;
use offtray_desktop_core::identity;
use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};

use crate::state::{Shared, lock};
use crate::{home, hostctl, lifecycle, main_window};

pub const ID: &str = "offtray";

const ICON_RUNNING: &[u8] = include_bytes!("../icons/tray-template.png");
const ICON_STOPPED: &[u8] = include_bytes!("../icons/tray-template-stopped.png");

/// Human status line for the tray and the menu.
pub fn status_line(app: &AppHandle, shared: &Shared) -> (String, bool) {
    let active = shared.active_connection();
    match active {
        Some(c) if c.kind == ConnectionKind::Remote => {
            let open = main_window::current(app, shared).is_some();
            (
                if open {
                    format!("Connected to {}", c.name)
                } else {
                    format!("{} (not open)", c.name)
                },
                true,
            )
        }
        _ => match shared.host_status() {
            Some(s) => match s.state.as_str() {
                "running" if s.session_ready => (
                    match s.activity.as_deref() {
                        Some("syncing") => "Syncing…".into(),
                        Some("attention") => "An account needs attention".into(),
                        _ => "Server running on this Mac".into(),
                    },
                    true,
                ),
                "running" | "starting" => ("Server starting…".into(), true),
                "restarting" => ("Server restarting…".into(), true),
                "stopping" => ("Server stopping…".into(), false),
                "crashed" => ("Server stopped with an error".into(), false),
                _ => ("Server stopped".into(), false),
            },
            None => ("Not set up".into(), false),
        },
    }
}

/// The menu-bar item's menu for the current state.
pub fn menu(app: &AppHandle, shared: &Shared) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let (line, _) = status_line(app, shared);
    let local = lock(&shared.connections).local().is_some();
    let running = hostctl::is_running(shared);
    let mut b = MenuBuilder::new(app)
        .item(
            &MenuItemBuilder::with_id("tray.status", line)
                .enabled(false)
                .build(app)?,
        )
        .separator()
        .item(
            &MenuItemBuilder::with_id("tray.open", format!("Open {}", identity::DISPLAY_NAME))
                .build(app)?,
        );
    if local {
        b = b
            .separator()
            .item(
                &MenuItemBuilder::with_id("tray.start", "Start Server")
                    .enabled(!running)
                    .build(app)?,
            )
            .item(
                &MenuItemBuilder::with_id("tray.stop", "Stop Server")
                    .enabled(running)
                    .build(app)?,
            )
            .item(
                &MenuItemBuilder::with_id("tray.restart", "Restart Server")
                    .enabled(running)
                    .build(app)?,
            );
    }
    b.separator()
        .item(&MenuItemBuilder::with_id("servers", "Servers…").build(app)?)
        .item(&MenuItemBuilder::with_id("host_settings", "Settings…").build(app)?)
        .separator()
        .item(
            &MenuItemBuilder::with_id("quit", format!("Quit {}", identity::DISPLAY_NAME))
                .build(app)?,
        )
        .build()
}

pub fn create(app: &AppHandle, shared: &Shared) -> tauri::Result<()> {
    let icon = Image::from_bytes(ICON_STOPPED)?;
    let menu_shared = shared.clone();
    TrayIconBuilder::with_id(ID)
        .icon_templated(icon)
        .tooltip(identity::DISPLAY_NAME)
        .menu(&menu(app, shared)?)
        .show_menu_on_left_click(true)
        .on_menu_event(move |app, event| {
            crate::menu::on_event(app, &menu_shared, event.id().as_ref());
        })
        .build(app)?;
    Ok(())
}

pub fn refresh(app: &AppHandle, shared: &Shared) {
    let Some(tray) = app.tray_by_id(ID) else {
        return;
    };
    let (line, active) = status_line(app, shared);
    if let Ok(m) = menu(app, shared) {
        let _ = tray.set_menu(Some(m));
    }
    let _ = tray.set_tooltip(Some(format!("{} — {line}", identity::DISPLAY_NAME)));
    if let Ok(icon) = Image::from_bytes(if active { ICON_RUNNING } else { ICON_STOPPED }) {
        let _ = tray.set_icon_templated(Some(icon));
    }
}

pub fn on_menu_event(app: &AppHandle, shared: &Shared, id: &str) {
    match id {
        "tray.open" => lifecycle::reopen(app, shared),
        "tray.start" => {
            if hostctl::ensure_started(app, shared).is_err() {
                home::show(app, shared, Some("status"));
            }
        }
        "tray.stop" => hostctl::stop(shared),
        "tray.restart" => {
            let _ = hostctl::restart(app, shared);
        }
        _ => {}
    }
    let _ = app.get_webview_window(home::LABEL);
}
