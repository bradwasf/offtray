//! Tauri build script. The app ACL manifest lists every custom command, so
//! each one needs an explicit permission: the setup window gets the setup
//! commands (`capabilities/setup.json`); the main webview gets only
//! `shell_post` and `shell_window`, through a capability added at runtime
//! and scoped to the active server origin.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = tauri_build::AppManifest::new().commands(&[
        // Remote (main webview, active origin only).
        "shell_post",
        "shell_window",
        // Local setup window only.
        "setup_state",
        "setup_create_local",
        "setup_check_server",
        "setup_add_remote",
        "setup_open",
        "setup_rename",
        "setup_remove",
        "host_control",
        "settings_update",
        "login_item_set",
        "reveal_data",
        "show_logs",
        "open_docs",
        "uninstall_stop",
        "delete_local_data",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))?;
    Ok(())
}
