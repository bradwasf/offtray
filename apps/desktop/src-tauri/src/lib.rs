//! Offtray desktop app (Tauri 2): a thin, locked-down native shell that
//! either supervises a local `offtray-server` (host mode) or connects to a
//! server the owner hosts elsewhere (client mode), and shows the server's
//! web UI. Policy and state machines live in `offtray-desktop-core`; the
//! platform glue Tauri lacks lives in `offtray-desktop-macos`.

mod automation;
mod commands;
mod home;
mod hostctl;
mod lifecycle;
mod main_window;
mod menu;
#[cfg(debug_assertions)]
mod selfcheck;
mod smoke;
mod state;
mod tray;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use offtray_desktop_core::identity::{self, Flavor};
use offtray_desktop_core::layout::DataLayout;
use offtray_desktop_core::secrets::KeychainNamespace;
use offtray_desktop_core::supervisor::lock::{
    InstanceLock, LockError, SystemInspector, reap_stale_server,
};
use tauri::RunEvent;

use crate::state::{App, RunMode, Shared, SmokeProfile, lock};

/// A stable local source build is distinct from a Developer ID distribution.
pub fn build_kind() -> &'static str {
    match option_env!("OFFTRAY_BUILD_KIND") {
        Some("source-release") => "source-release",
        Some("release") => "release",
        _ => "local-development",
    }
}

pub fn is_development_build() -> bool {
    build_kind() == "local-development"
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn parse_mode() -> RunMode {
    let args: Vec<String> = std::env::args().collect();
    #[cfg(debug_assertions)]
    if args.iter().any(|a| a == "--self-check") {
        return RunMode::SelfCheck {
            output: arg_value(&args, "--self-check-output").map(PathBuf::from),
            screenshots: arg_value(&args, "--self-check-screenshots").map(PathBuf::from),
        };
    }
    if !args.iter().any(|a| a == "--smoke-test") {
        return RunMode::Normal;
    }
    let profile = match arg_value(&args, "--smoke-profile").as_deref() {
        None | Some("real") => SmokeProfile::Real,
        Some("stub") => SmokeProfile::Stub,
        Some("client") => SmokeProfile::Client,
        Some(_) => std::process::exit(64),
    };
    RunMode::Smoke {
        output: arg_value(&args, "--smoke-output").map(PathBuf::from),
        profile,
        remote: arg_value(&args, "--smoke-remote"),
        visible: args.iter().any(|a| a == "--smoke-visible"),
    }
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
    let automated = !matches!(mode, RunMode::Normal);
    let (layout, keychain) = if automated {
        let run = random_suffix();
        let kind = if smoke { "smoke" } else { "selfcheck" };
        (
            DataLayout::new(std::env::temp_dir().join(format!("offtray-{kind}-{run}"))),
            KeychainNamespace::tests(identity::BUNDLE_ID, &format!("{kind}-{run}")),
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
    let instance = if automated {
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
    if !automated {
        let _ = reap_stale_server(
            &layout.pid_path(),
            &SystemInspector,
            Duration::from_secs(3),
            Duration::from_secs(2),
        );
    }

    let shared: Shared = Arc::new(App::new(mode, layout, keychain, server_program()));
    let keychain_guard = if automated {
        smoke::keychain_guard()
    } else {
        None
    };
    if automated {
        smoke::start_watchdog(shared.clone());
    }

    let setup_shared = shared.clone();
    let app = tauri::Builder::default()
        .manage(shared.clone())
        .invoke_handler(tauri::generate_handler![
            commands::shell_post,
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
            #[cfg(debug_assertions)]
            if matches!(shared.mode, RunMode::SelfCheck { .. }) {
                let (a, s) = (handle.clone(), shared.clone());
                tauri::async_runtime::spawn(async move { selfcheck::run(a, s).await });
                return Ok(());
            }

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

            lifecycle::start_normal(&handle, &shared);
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
