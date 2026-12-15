//! `--self-check` (debug builds only): launches the app the way an owner
//! would, with visible windows, and records what was created, then quits by
//! itself. Temporary data directory and a test Keychain service (as in the
//! smoke test); no notifications, Dock badge, login item, browser, save
//! panel or notices (`App::is_automated`).
//!
//! 1. First launch, nothing saved: the normal start path shows the welcome
//!    screen (setup window). Windows, the menu bar and the menu-bar item are
//!    recorded and the window is snapshotted.
//! 2. Launch with a saved local server: the normal start path again (status
//!    screen, server start, then the main window with the real UI). Windows,
//!    the menu-bar item's status and menu are recorded; snapshot.
//! 3. Host Settings… and Servers… (menu actions) open the setup window on
//!    those screens; a menu command reaches the page; snapshots.
//! 4. Stop, clean up, write the report (`--self-check-output FILE`, else
//!    stdout), exit.
//!
//! Snapshots use `WebKit`'s own `takeSnapshot` (no screen-recording
//! permission): `--self-check-screenshots DIR`.

use std::path::PathBuf;
use std::time::Duration;

use offtray_desktop_core::secrets::{KeychainStore, SecretStore as _};
use serde_json::{Value, json};
use tauri::menu::MenuItemKind;
use tauri::{AppHandle, Manager, WebviewWindow, Wry};

use crate::automation::{Checks, eval_json, is, num, page, snapshot, wait_for};
use crate::state::{RunMode, Shared, lock};
use crate::{home, hostctl, lifecycle, main_window, menu, tray};

fn screenshots_dir(shared: &Shared) -> Option<PathBuf> {
    match &shared.mode {
        RunMode::SelfCheck { screenshots, .. } => screenshots.clone(),
        _ => None,
    }
}

fn describe_items(items: &[MenuItemKind<Wry>]) -> Vec<Value> {
    items
        .iter()
        .map(|i| {
            if let Some(s) = i.as_submenu() {
                json!({
                    "submenu": s.text().unwrap_or_default(),
                    "items": describe_items(&s.items().unwrap_or_default()),
                })
            } else if let Some(m) = i.as_menuitem() {
                json!({ "id": m.id().0, "title": m.text().unwrap_or_default(), "enabled": m.is_enabled().unwrap_or(false) })
            } else if let Some(p) = i.as_predefined_menuitem() {
                let t = p.text().unwrap_or_default();
                if t.is_empty() { json!("—") } else { json!({ "predefined": t }) }
            } else {
                json!({ "id": i.id().0 })
            }
        })
        .collect()
}

fn windows(app: &AppHandle) -> Vec<Value> {
    let mut list: Vec<Value> = app
        .webview_windows()
        .values()
        .map(|w| {
            let size = w
                .inner_size()
                .ok()
                .zip(w.scale_factor().ok())
                .map(|(s, f)| s.to_logical::<f64>(f));
            json!({
                "label": w.label(),
                "visible": w.is_visible().unwrap_or(false),
                "title": w.title().unwrap_or_default(),
                "url": w.url().map_or_default(|u| if u.scheme() == "tauri" { u.to_string() } else { format!("{}://{}", u.scheme(), u.host_str().unwrap_or_default()) }),
                "size": size.map(|s| format!("{:.0}x{:.0}", s.width, s.height)),
            })
        })
        .collect();
    list.sort_by_key(|v| v["label"].as_str().unwrap_or_default().to_owned());
    list
}

async fn shot(window: &WebviewWindow, dir: Option<&PathBuf>, name: &str) -> Value {
    let Some(dir) = dir else {
        return json!("not requested");
    };
    tokio::time::sleep(Duration::from_millis(900)).await;
    // WebKit snapshots show accelerated animations at their start value: let
    // the finite entrance animations end first (spinners keep running).
    let _ = eval_json(
        window,
        "for (const a of document.getAnimations()) { const t = a.effect && a.effect.getComputedTiming(); if (t && Number.isFinite(t.endTime)) a.finish(); } await new Promise(r => setTimeout(r, 150)); return 'null';".into(),
    )
    .await;
    match snapshot(window).await {
        Ok(png) => {
            let path = dir.join(name);
            match std::fs::write(&path, &png) {
                Ok(()) => json!({ "file": path.display().to_string(), "bytes": png.len() }),
                Err(e) => json!({ "error": e.kind().to_string() }),
            }
        }
        Err(e) => json!({ "error": e }),
    }
}

/// The setup window's screen (its `<main>` heading), for the report.
async fn home_screen(app: &AppHandle) -> Value {
    let Some(w) = app.get_webview_window(home::LABEL) else {
        return Value::Null;
    };
    for _ in 0..40 {
        let v = eval_json(
            &w,
            "const h = document.querySelector('h1, h2'); return JSON.stringify({ ready: document.readyState, heading: h ? h.textContent.trim().slice(0, 80) : null });".into(),
        )
        .await
        .unwrap_or(Value::Null);
        if v.get("heading").is_some_and(Value::is_string) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Value::Null
}

#[allow(clippy::too_many_lines)] // one linear script
pub async fn run(app: AppHandle, shared: Shared) {
    let mut c = Checks::default();
    let dir = screenshots_dir(&shared);
    if let Some(d) = &dir {
        let _ = std::fs::create_dir_all(d);
    }
    // Never the first-close notice in an automated run.
    lock(&shared.settings).background_notice_shown = true;

    // 1. First launch: nothing saved.
    lifecycle::start_normal(&app, &shared);
    let home_up = wait_for(Duration::from_secs(10), || {
        app.get_webview_window(home::LABEL)
            .is_some_and(|w| w.is_visible().unwrap_or(false))
    })
    .await;
    let welcome = home_screen(&app).await;
    let first_windows = windows(&app);
    let app_menu = app
        .menu()
        .and_then(|m| m.items().ok())
        .map_or_default(|i| describe_items(&i));
    let tray_up = app.tray_by_id(tray::ID).is_some();
    let tray_first = tray::menu(&app, &shared)
        .ok()
        .and_then(|m| m.items().ok())
        .map_or_default(|i| describe_items(&i));
    let welcome_shot = match app.get_webview_window(home::LABEL) {
        Some(w) => shot(&w, dir.as_ref(), "selfcheck-01-welcome.png").await,
        None => Value::Null,
    };
    c.add(
        "launch.firstRunShowsSetupWindow",
        home_up && first_windows.len() == 1 && welcome.get("heading").is_some_and(Value::is_string),
        format!("{welcome}"),
    );
    c.add(
        "launch.menuBar",
        app_menu.len() == 8,
        format!("{} top-level menus", app_menu.len()),
    );
    c.add("launch.menuBarItem", tray_up, "tray icon created");

    // 2. Launch with a saved local server.
    {
        let mut conns = lock(&shared.connections);
        if let Ok(conn) = conns.add_local("This Mac", crate::commands::now()) {
            let _ = conns.set_active(&conn.id);
        }
    }
    lock(&shared.settings).demo = true;
    shared.save_connections();
    shared.save_settings();
    home::hide(&app);
    let _ = wait_for(Duration::from_secs(5), || {
        app.get_webview_window(home::LABEL).is_none()
    })
    .await;
    lifecycle::start_normal(&app, &shared);
    let status_screen = wait_for(Duration::from_secs(5), || {
        app.get_webview_window(home::LABEL).is_some()
    })
    .await;
    let main_up = wait_for(Duration::from_secs(45), || {
        main_window::current(&app, &shared)
            .is_some_and(|(w, v)| v.ui_ready && w.is_visible().unwrap_or(false))
    })
    .await;
    let home_closed = wait_for(Duration::from_secs(5), || {
        app.get_webview_window(home::LABEL).is_none()
    })
    .await;
    let second_windows = windows(&app);
    let (status_line, _) = tray::status_line(&app, &shared);
    let tray_second = tray::menu(&app, &shared)
        .ok()
        .and_then(|m| m.items().ok())
        .map_or_default(|i| describe_items(&i));
    let mut inbox = Value::Null;
    let mut inbox_shot = Value::Null;
    let mut palette = Value::Null;
    if let Some((w, _)) = main_window::current(&app, &shared) {
        inbox = page(&w, "inbox", &json!([25000]))
            .await
            .unwrap_or(Value::Null);
        inbox_shot = shot(&w, dir.as_ref(), "selfcheck-02-inbox.png").await;
        menu::on_event(&app, &shared, "cmd.command_palette");
        palette = page(&w, "palette", &json!([])).await.unwrap_or(Value::Null);
    }
    c.add(
        "launch.savedServerShowsStatusThenMainWindow",
        status_screen && main_up && home_closed,
        format!("status screen first: {status_screen}; main window visible with ui_ready: {main_up}; setup window closed: {home_closed}"),
    );
    c.add(
        "launch.realUiInbox",
        num(&inbox, "apiAccounts") == 2 && is(&inbox, "allAccountsInSidebar", &json!(true)),
        inbox.to_string(),
    );
    c.add(
        "menu.commandReachesPage",
        is(&palette, "opened", &json!(true)),
        palette.to_string(),
    );
    c.add(
        "menuBarItem.status",
        status_line.contains("running") || status_line.contains("Syncing"),
        status_line.clone(),
    );

    // 3. Settings and Servers windows (menu actions).
    menu::on_event(&app, &shared, "host_settings");
    let settings_up = wait_for(Duration::from_secs(8), || {
        app.get_webview_window(home::LABEL)
            .is_some_and(|w| w.is_visible().unwrap_or(false))
    })
    .await;
    let settings_screen = home_screen(&app).await;
    let settings_shot = match app.get_webview_window(home::LABEL) {
        Some(w) => shot(&w, dir.as_ref(), "selfcheck-03-settings.png").await,
        None => Value::Null,
    };
    menu::on_event(&app, &shared, "servers");
    tokio::time::sleep(Duration::from_millis(600)).await;
    let servers_screen = home_screen(&app).await;
    let servers_shot = match app.get_webview_window(home::LABEL) {
        Some(w) => shot(&w, dir.as_ref(), "selfcheck-04-servers.png").await,
        None => Value::Null,
    };
    let third_windows = windows(&app);
    c.add(
        "windows.settings",
        settings_up && settings_screen.get("heading").is_some_and(Value::is_string),
        settings_screen.to_string(),
    );
    c.add(
        "windows.servers",
        servers_screen.get("heading").is_some_and(Value::is_string),
        servers_screen.to_string(),
    );

    // 4. Stop and clean up.
    let stopped = hostctl::shutdown(&shared).await;
    c.add("quit.serverStopped", stopped, "");
    home::hide(&app);
    main_window::close(&app, &shared);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let profiles: Vec<[u8; 16]> = lock(&shared.connections)
        .items
        .iter()
        .filter_map(offtray_desktop_core::connection::Connection::profile_bytes)
        .collect();
    for p in &profiles {
        let _ = app.remove_profile(*p).await;
    }
    let ns = shared.keychain.clone();
    let removed = tokio::task::spawn_blocking(move || {
        KeychainStore::new(ns.database_service())
            .delete_all()
            .unwrap_or(0)
            + KeychainStore::new(ns.secrets_service())
                .delete_all()
                .unwrap_or(0)
    })
    .await
    .unwrap_or(0);
    c.add(
        "cleanup.keychain",
        removed >= 2,
        format!("{removed} test item(s) deleted"),
    );
    let root = shared.layout.root().to_path_buf();
    c.add(
        "cleanup.dataDir",
        std::fs::remove_dir_all(&root).is_ok() && !root.exists(),
        "",
    );

    let code = i32::from(!c.passed());
    crate::smoke::emit(
        &shared,
        &json!({
            "result": if code == 0 { "pass" } else { "fail" },
            "mode": "self-check",
            "buildKind": crate::build_kind(),
            "developmentBuild": crate::is_development_build(),
            "firstLaunch": { "windows": first_windows, "setupScreen": welcome, "screenshot": welcome_shot },
            "menuBar": app_menu,
            "menuBarItem": { "created": tray_up, "menuFirstLaunch": tray_first, "menuWithServer": tray_second, "status": status_line },
            "savedServerLaunch": { "windows": second_windows, "inbox": inbox, "screenshot": inbox_shot, "palette": palette },
            "settingsAndServers": { "windows": third_windows, "settings": settings_screen, "settingsScreenshot": settings_shot, "servers": servers_screen, "serversScreenshot": servers_shot },
            "checks": c.0,
        }),
    );
    shared
        .quitting
        .store(true, std::sync::atomic::Ordering::SeqCst);
    app.exit(code);
}
