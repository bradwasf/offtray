//! Host mode: owns the supervisor of the local server and reacts to its
//! events (session ready -> main window, badge, notifications, crashes).

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use offtray_desktop_core::connection::ConnectionKind;
use offtray_desktop_core::identity;
use offtray_desktop_core::secrets::{KeychainStore, SecretBroker};
use offtray_desktop_core::supervisor::{
    self, HostConfig, HostEvent, HostSecrets, RestartPolicy, Timings,
};
use tauri::{AppHandle, Emitter};

use crate::state::{Host, HostSession, Shared, lock};
use crate::{home, main_window, tray};

/// Graceful stop budget: `shutdown`, then SIGTERM, then SIGKILL, plus slack.
pub const SHUTDOWN_LIMIT: Duration = Duration::from_secs(12);

pub fn ensure_started(app: &AppHandle, shared: &Shared) -> Result<(), String> {
    if let Some(h) = lock(&shared.host).as_ref() {
        h.handle.start();
        return Ok(());
    }
    let program = shared
        .server_program
        .clone()
        .ok_or_else(|| "The server program was not found in the app bundle.".to_owned())?;
    let config = HostConfig {
        program,
        args: vec![OsString::from("desktop-host")],
        layout: shared.layout.clone(),
        demo: lock(&shared.settings).demo,
        web_root: "embedded".into(),
        device_name: identity::DESKTOP_DEVICE_NAME.into(),
        policy: RestartPolicy::default(),
        timings: Timings::default(),
    };
    let secrets = HostSecrets {
        keys: Arc::new(KeychainStore::new(shared.keychain.database_service())),
        broker: Arc::new(SecretBroker::new(Box::new(KeychainStore::new(
            shared.keychain.secrets_service(),
        )))),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let runtime = tauri::async_runtime::handle();
    let handle = {
        let _guard = runtime.inner().enter();
        supervisor::spawn(config, secrets, tx)
    };
    let mut status = handle.subscribe();
    handle.start();
    *lock(&shared.host) = Some(Host {
        handle,
        session: None,
        origin: None,
    });

    // Status changes -> tray, setup UI.
    let (status_app, status_shared) = (app.clone(), shared.clone());
    tauri::async_runtime::spawn(async move {
        while status.changed().await.is_ok() {
            let s = status.borrow_and_update().clone();
            tray::refresh(&status_app, &status_shared);
            let _ = status_app.emit_to(home::LABEL, "host-status", s);
        }
    });

    // Supervisor events.
    let (event_app, event_shared) = (app.clone(), shared.clone());
    tauri::async_runtime::spawn(async move {
        while let Some(event) = rx.recv().await {
            on_event(&event_app, &event_shared, event).await;
        }
    });
    Ok(())
}

async fn on_event(app: &AppHandle, shared: &Shared, event: HostEvent) {
    match event {
        HostEvent::Running { origin, grant, .. } => {
            if let Some(h) = lock(&shared.host).as_mut() {
                h.session = Some(HostSession {
                    cookie: grant.cookie.clone(),
                    token: grant.token.clone(),
                });
                h.origin = Some(origin.clone());
            }
            shared.count("host.running");
            let active = shared.active_connection();
            if let Some(conn) = active.filter(|c| c.kind == ConnectionKind::Local) {
                let session = HostSession {
                    cookie: grant.cookie,
                    token: grant.token,
                };
                match main_window::open(app, shared, &conn, origin, Some(session)).await {
                    Ok(()) => {
                        if !shared.is_smoke() {
                            home::hide(app);
                        }
                    }
                    Err(e) => {
                        shared.count("main.open_failed");
                        home::show(app, shared, Some("status"));
                        let _ = app.emit_to(home::LABEL, "main-error", e);
                    }
                }
            }
            home::emit_state(app, shared);
        }
        HostEvent::Down => {
            if let Some(h) = lock(&shared.host).as_mut() {
                h.session = None;
            }
            let local_shown = main_window::current(app, shared).is_some_and(|(_, v)| {
                lock(&shared.connections)
                    .get(&v.connection_id)
                    .is_some_and(|c| c.kind == ConnectionKind::Local)
            });
            if local_shown && !shared.quitting.load(std::sync::atomic::Ordering::Relaxed) {
                main_window::close(app, shared);
                home::show(app, shared, Some("status"));
            }
            home::emit_state(app, shared);
        }
        HostEvent::Badge(count) => {
            crate::state::push_capped(&mut lock(&shared.badges), count);
            if !shared.is_automated() {
                let _ = app.run_on_main_thread(move || {
                    offtray_desktop_macos::set_dock_badge(count);
                });
            }
        }
        HostEvent::Activity(state) => {
            shared.count(&format!("activity.{}", state.as_str()));
            crate::state::push_capped(&mut lock(&shared.activity), state.as_str().to_owned());
            // The status watcher refreshes the tray (the status carries it).
        }
        HostEvent::Notify { title, body } => {
            shared.count("notify.requested");
            if !shared.is_automated() {
                offtray_desktop_macos::notify(&title, &body);
            }
        }
    }
}

pub fn stop(shared: &Shared) {
    if let Some(h) = lock(&shared.host).as_ref() {
        h.handle.stop();
    }
}

pub fn restart(app: &AppHandle, shared: &Shared) -> Result<(), String> {
    let existing = lock(&shared.host).as_ref().map(|h| h.handle.clone());
    match existing {
        Some(h) => {
            h.restart();
            Ok(())
        }
        None => ensure_started(app, shared),
    }
}

/// Stops the server and waits for it (bounded).
pub async fn shutdown(shared: &Shared) -> bool {
    let handle = lock(&shared.host).as_ref().map(|h| h.handle.clone());
    match handle {
        Some(h) => h.shutdown(SHUTDOWN_LIMIT).await,
        None => true,
    }
}

pub fn is_running(shared: &Shared) -> bool {
    shared
        .host_status()
        .is_some_and(|s| matches!(s.state.as_str(), "starting" | "running" | "restarting"))
}
