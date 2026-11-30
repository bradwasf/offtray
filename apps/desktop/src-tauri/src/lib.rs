//! Offtray desktop app (Tauri 2): a thin, locked-down native shell that
//! either supervises a local `offtray-server` (host mode) or connects to a
//! server the owner hosts elsewhere (client mode), and shows the server's
//! web UI. Policy and state machines live in `offtray-desktop-core`; the
//! platform glue Tauri lacks lives in `offtray-desktop-macos`.

mod commands;
mod home;
mod hostctl;
mod lifecycle;
mod main_window;
mod menu;
mod smoke;
mod state;
mod tray;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use offtray_desktop_core::connection::ConnectionKind;
use offtray_desktop_core::identity::{self, Flavor};
use offtray_desktop_core::layout::DataLayout;
use offtray_desktop_core::secrets::KeychainNamespace;
use offtray_desktop_core::supervisor::lock::{
    InstanceLock, LockError, SystemInspector, reap_stale_server,
};
use tauri::RunEvent;

use crate::state::{App, RunMode, Shared, lock};

/// `local-development` unless the build script stamped a signed release.
pub fn is_development_build() -> bool {
    option_env!("OFFTRAY_BUILD_KIND") != Some("release")
}

fn parse_mode() -> RunMode {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--smoke-test") {
        return RunMode::Normal;
    }
    let output = args
        .iter()
        .position(|a| a == "--smoke-output")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    RunMode::Smoke { output }
}

/// The bundled server: `Contents/MacOS/offtray-server` (Tauri `externalBin`).
/// Debug builds may override it with `OFFTRAY_DEV_SERVER` (absolute path);
/// release builds ignore the variable (the code is compiled out).
fn server_program() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("OFFTRAY_DEV_SERVER").map(PathBuf::from)
        && p.is_absolute()
        && p.is_file()
    {
        return Some(p);
    }
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join("offtray-server");
    candidate.is_file().then_some(candidate)
}

fn random_suffix() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_owned()
}

#[allow(clippy::too_many_lines)]
pub fn run() {
    let mode = parse_mode();
    let smoke = matches!(mode, RunMode::Smoke { .. });
    let (layout, keychain) = if smoke {
        let run = random_suffix();
        (
            DataLayout::new(std::env::temp_dir().join(format!("offtray-smoke-{run}"))),
            KeychainNamespace::tests(identity::BUNDLE_ID, &format!("smoke-{run}")),
        )
    } else {
        let namespace = Flavor::current().namespace();
        let layout = DataLayout::standard(&namespace)
            .unwrap_or_else(|_| DataLayout::new(std::env::temp_dir().join(&namespace)));
        (layout, KeychainNamespace::new(namespace))
    };
    if layout.prepare().is_err() {
        std::process::exit(70);
    }

    // One app instance per data directory. A second copy started directly
    // (Finder and `open` already activate the running app) exits quietly.
    let instance = if smoke {
        None
    } else {
        match InstanceLock::acquire(&layout.lock_path()) {
            Ok(l) => Some(l),
            Err(LockError::AlreadyLocked) => std::process::exit(0),
            Err(LockError::Io(_)) => None,
        }
    };
    // A server orphaned by a crashed previous run is stopped first (only if
    // pid and start time match the record).
    if !smoke {
        let _ = reap_stale_server(
            &layout.pid_path(),
            &SystemInspector,
            Duration::from_secs(3),
            Duration::from_secs(2),
        );
    }

    let shared: Shared = Arc::new(App::new(mode, layout, keychain, server_program()));
    let keychain_guard = if smoke { smoke::keychain_guard() } else { None };
    if smoke {
        smoke::start_watchdog(shared.clone());
    }

    let setup_shared = shared.clone();
    let app = tauri::Builder::default()
        .manage(shared.clone())
        .invoke_handler(tauri::generate_handler![
            commands::shell_post,
            commands::shell_window,
            commands::setup_state,
            commands::setup_create_local,
            commands::setup_check_server,
            commands::setup_add_remote,
            commands::setup_open,
            commands::setup_rename,
            commands::setup_remove,
            commands::host_control,
            commands::settings_update,
            commands::login_item_set,
            commands::reveal_data,
            commands::show_logs,
            commands::open_docs,
            commands::uninstall_stop,
            commands::delete_local_data,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let shared = setup_shared.clone();
            app.set_activation_policy(if smoke {
                tauri::ActivationPolicy::Accessory
            } else {
                tauri::ActivationPolicy::Regular
            });
            let menu = menu::build(&handle)?;
            app.set_menu(menu)?;
            let menu_shared = shared.clone();
            app.on_menu_event(move |app, event| {
                menu::on_event(app, &menu_shared, event.id().as_ref());
            });
            offtray_desktop_macos::install_input_monitor();

            if smoke {
                let (a, s) = (handle.clone(), shared.clone());
                tauri::async_runtime::spawn(async move { smoke::run(a, s).await });
                return Ok(());
            }
            tray::create(&handle, &shared)?;

            // SIGTERM/SIGINT take the same graceful path as Quit.
            let (sig_app, sig_shared) = (handle.clone(), shared.clone());
            tauri::async_runtime::spawn(async move {
                use tokio::signal::unix::{SignalKind, signal};
                if let (Ok(mut term), Ok(mut int)) = (
                    signal(SignalKind::terminate()),
                    signal(SignalKind::interrupt()),
                ) {
                    tokio::select! {
                        _ = term.recv() => {}
                        _ = int.recv() => {}
                    }
                    lifecycle::quit(&sig_app, &sig_shared);
                }
            });

            match shared.active_connection() {
                Some(c) if c.kind == ConnectionKind::Local => {
                    home::show(&handle, &shared, Some("status"));
                    if let Err(e) = hostctl::ensure_started(&handle, &shared) {
                        shared.count(&format!("host.start_failed: {e}"));
                    }
                }
                Some(c) => {
                    let (a, s, id) = (handle.clone(), shared.clone(), c.id);
                    tauri::async_runtime::spawn(async move {
                        if lifecycle::open_connection(&a, &s, &id).await.is_err() {
                            home::show(&a, &s, Some("servers"));
                        }
                    });
                }
                None => home::show(&handle, &shared, None),
            }
            tray::refresh(&handle, &shared);
            Ok(())
        })
        .build(tauri::generate_context!());
    let Ok(app) = app else {
        std::process::exit(70);
    };

    app.run(move |handle, event| match event {
        RunEvent::ExitRequested { code, api, .. } => {
            // The last window closed: `lifecycle` decides between staying in
            // the menu bar and quitting. Explicit exits (`app.exit`) proceed.
            if code.is_none() {
                api.prevent_exit();
            }
        }
        RunEvent::Reopen { .. } => {
            if !shared.is_smoke() {
                lifecycle::reopen(handle, &shared);
            }
        }
        RunEvent::Exit => {
            // Last resort (for example the Dock's Quit): never leave the
            // server running. stdin EOF would stop it as well.
            if !shared.quitting.load(std::sync::atomic::Ordering::SeqCst) {
                let s = shared.clone();
                tauri::async_runtime::block_on(async move {
                    hostctl::shutdown(&s).await;
                });
            }
            let _ = &instance;
            let _ = &keychain_guard;
            let _ = lock(&shared.main).take();
        }
        _ => {}
    });
}
