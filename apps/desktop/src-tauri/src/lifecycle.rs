//! Windows closing, background hosting, switching and removing connections,
//! quitting.

use std::sync::atomic::Ordering;

use offtray_desktop_core::connection::ConnectionKind;
use offtray_desktop_core::identity;
use offtray_desktop_core::secrets::{KeychainStore, SecretStore};
use tauri::{AppHandle, Manager};

use crate::state::{Shared, lock};
use crate::{home, hostctl, main_window, tray};

/// Dock icon only while a window is open; menu bar always.
pub fn set_dock_visible(app: &AppHandle, visible: bool) {
    let policy = if visible {
        tauri::ActivationPolicy::Regular
    } else {
        tauri::ActivationPolicy::Accessory
    };
    let _ = app.set_activation_policy(policy);
}

pub fn main_window_closing(shared: &Shared) {
    // Frame is saved from the window itself in `main_window_destroyed`'s
    // caller path; here only remember that the owner closed it.
    shared.count("main.closed");
}

pub fn main_window_destroyed(app: &AppHandle, shared: &Shared, label: &str) {
    {
        let mut main = lock(&shared.main);
        if main.as_ref().is_some_and(|m| m.label == label) {
            *main = None;
        }
    }
    after_window_closed(app, shared);
}

/// Decides what happens when the owner closed a window: stay in the menu
/// bar while the local server runs in the background, quit otherwise.
pub fn after_window_closed(app: &AppHandle, shared: &Shared) {
    if shared.quitting.load(Ordering::Relaxed) || shared.is_automated() {
        return;
    }
    let any_visible = app
        .webview_windows()
        .values()
        .any(|w| w.is_visible().unwrap_or(false));
    if any_visible {
        return;
    }
    let background = lock(&shared.settings).keep_running_in_background;
    if background && hostctl::is_running(shared) {
        let first_time = !lock(&shared.settings).background_notice_shown;
        if first_time {
            lock(&shared.settings).background_notice_shown = true;
            shared.save_settings();
            let _ = app.run_on_main_thread(|| {
                offtray_desktop_macos::show_notice(
                    &format!("{} keeps running in the menu bar", identity::DISPLAY_NAME),
                    "Your server on this Mac keeps syncing while the window is closed. \
                     Open it again or quit from the menu-bar icon. You can change this in Settings.",
                );
            });
        }
        set_dock_visible(app, false);
        tray::refresh(app, shared);
    } else {
        quit(app, shared);
    }
}

/// Stops the server gracefully, then exits.
pub fn quit(app: &AppHandle, shared: &Shared) {
    if shared.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some((w, _)) = main_window::current(app, shared) {
        main_window::remember_frame(&w, shared);
    }
    let (app, shared) = (app.clone(), shared.clone());
    tauri::async_runtime::spawn(async move {
        hostctl::shutdown(&shared).await;
        shared.save_settings();
        app.exit(0);
    });
}

/// What a normal launch shows: the local server's status while it starts
/// (then its UI), the saved remote server's UI, or the welcome screen.
pub fn start_normal(app: &AppHandle, shared: &Shared) {
    match shared.active_connection() {
        Some(c) if c.kind == ConnectionKind::Local => {
            home::show(app, shared, Some("status"));
            if let Err(e) = hostctl::ensure_started(app, shared) {
                shared.count(&format!("host.start_failed: {e}"));
            }
        }
        Some(c) => {
            let (a, s, id) = (app.clone(), shared.clone(), c.id);
            tauri::async_runtime::spawn(async move {
                if open_connection(&a, &s, &id).await.is_err() {
                    home::show(&a, &s, Some("servers"));
                }
            });
        }
        None => home::show(app, shared, None),
    }
    tray::refresh(app, shared);
}

/// Switches to a saved connection.
pub async fn open_connection(app: &AppHandle, shared: &Shared, id: &str) -> Result<(), String> {
    let conn = {
        let mut c = lock(&shared.connections);
        c.set_active(id).map_err(|e| e.to_string())?;
        c.get(id).cloned().ok_or("no such connection")?
    };
    shared.save_connections();
    match conn.kind {
        ConnectionKind::Local => {
            hostctl::ensure_started(app, shared)?;
            let ready = lock(&shared.host)
                .as_ref()
                .and_then(|h| h.origin.clone().zip(h.session.clone()));
            if let Some((origin, session)) = ready.filter(|_| hostctl::is_running(shared)) {
                main_window::open(app, shared, &conn, origin, Some(session)).await?;
                home::hide(app);
            } else {
                home::show(app, shared, Some("status"));
            }
        }
        ConnectionKind::Remote => {
            let origin = conn.origin().ok_or("invalid saved address")?;
            main_window::open(app, shared, &conn, origin, None).await?;
            home::hide(app);
        }
    }
    home::emit_state(app, shared);
    tray::refresh(app, shared);
    Ok(())
}

/// Removes a connection: closes its window, deletes its webview data; for
/// the local server also stops it and, only if `delete_data`, deletes the
/// encrypted data and keys.
pub async fn remove_connection(
    app: &AppHandle,
    shared: &Shared,
    id: &str,
    delete_data: bool,
) -> Result<(), String> {
    let conn = lock(&shared.connections)
        .get(id)
        .cloned()
        .ok_or("no such connection")?;
    if main_window::current(app, shared).is_some_and(|(_, v)| v.connection_id == conn.id) {
        main_window::close(app, shared);
        // Give WebKit a moment to release the data store before removing it.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    if conn.kind == ConnectionKind::Local {
        hostctl::shutdown(shared).await;
        *lock(&shared.host) = None;
        if delete_data {
            delete_host_data(shared).await?;
        }
    }
    lock(&shared.connections)
        .remove(id)
        .map_err(|e| e.to_string())?;
    shared.save_connections();
    if let Some(profile) = conn.profile_bytes()
        && app.remove_profile(profile).await.is_ok()
    {
        shared.count("profile.removed");
    }
    home::emit_state(app, shared);
    tray::refresh(app, shared);
    Ok(())
}

/// Deletes the local server's data directory, logs, keys and secrets.
pub async fn delete_host_data(shared: &Shared) -> Result<(), String> {
    hostctl::shutdown(shared).await;
    let layout = shared.layout.clone();
    let ns = shared.keychain.clone();
    tokio::task::spawn_blocking(move || {
        for dir in [layout.server_dir(), layout.logs_dir()] {
            if dir.exists() {
                std::fs::remove_dir_all(&dir)
                    .map_err(|e| format!("{}: {}", dir.display(), e.kind()))?;
            }
        }
        let _ = std::fs::remove_file(layout.state_path());
        KeychainStore::new(ns.database_service())
            .delete_all()
            .map_err(|e| e.to_string())?;
        KeychainStore::new(ns.secrets_service())
            .delete_all()
            .map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    })
    .await
    .map_err(|_| "delete task failed".to_owned())??;
    shared.count("host.data_deleted");
    Ok(())
}

/// Brings the app forward: the main window if there is one, else home.
pub fn reopen(app: &AppHandle, shared: &Shared) {
    if let Some((w, _)) = main_window::current(app, shared) {
        main_window::show(app, &w);
        return;
    }
    let local_ready = shared
        .active_connection()
        .is_some_and(|c| c.kind == ConnectionKind::Local)
        && lock(&shared.host)
            .as_ref()
            .is_some_and(|h| h.session.is_some());
    if local_ready {
        let (app, shared) = (app.clone(), shared.clone());
        tauri::async_runtime::spawn(async move {
            if let Some(id) = shared.active_connection().map(|c| c.id)
                && open_connection(&app, &shared, &id).await.is_err()
            {
                home::show(&app, &shared, None);
            }
        });
    } else if let Some(id) = shared
        .active_connection()
        .filter(|c| c.kind == ConnectionKind::Remote)
        .map(|c| c.id)
    {
        let (app, shared) = (app.clone(), shared.clone());
        tauri::async_runtime::spawn(async move {
            if open_connection(&app, &shared, &id).await.is_err() {
                home::show(&app, &shared, None);
            }
        });
    } else {
        home::show(app, shared, None);
    }
    let _ = app.get_webview_window(home::LABEL);
}
