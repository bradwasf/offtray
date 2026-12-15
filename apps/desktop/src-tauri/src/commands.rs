//! Tauri commands.
//!
//! Remote (main webview, active origin only, via a runtime capability):
//! `shell_post`. Everything else is reachable only from the local setup
//! window (`capabilities/setup.json`).

// Tauri hands command arguments (state, handles, deserialized values) over
// by value; borrowing is not an option for its extractors.
#![allow(clippy::needless_pass_by_value)]

use std::time::Instant;

use offtray_desktop_core::connection::{self, MetaError, ServerMeta};
use offtray_desktop_core::identity;
use offtray_desktop_core::policy::bridge::{BridgeContext, BridgeMessage};
use offtray_desktop_core::policy::external::{GateVerdict, UserActivation};
use offtray_desktop_core::settings::Settings;
use offtray_desktop_core::supervisor::HostStatus;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, Webview};

use crate::state::{Shared, lock};
use crate::{home, hostctl, lifecycle, main_window};

// ---------------------------------------------------------------- remote

/// The single bridge entry point (`window.__OFFTRAY_SHELL__.post`).
#[tauri::command]
pub async fn shell_post(
    app: AppHandle,
    webview: Webview,
    shared: State<'_, Shared>,
    message: serde_json::Value,
    activation: Option<bool>,
) -> Result<bool, ()> {
    let shared = shared.inner().clone();
    let view = shared.main_view_for(webview.label());
    let context = BridgeContext {
        is_active_webview: view.is_some(),
        page_url: webview.url().ok(),
    };
    let Some(view) = view else {
        shared.count("bridge.rejected.wrong_webview");
        return Ok(false);
    };
    let message = match view.bridge.validate(&message, &context) {
        Ok(m) => m,
        Err(reason) => {
            shared.count(&format!("bridge.rejected.{}", reason.as_str()));
            return Ok(false);
        }
    };
    match message {
        BridgeMessage::UiReady => {
            shared.count("bridge.ui_ready");
            if let Some(m) = lock(&shared.main).as_mut() {
                m.ui_ready = true;
            }
            if !shared.is_smoke()
                && let Some(w) = app.get_webview_window(webview.label())
            {
                main_window::show(&app, &w);
            }
            Ok(true)
        }
        BridgeMessage::ShowHostSettings => {
            shared.count("bridge.show_host_settings");
            if !shared.is_smoke() {
                home::show(&app, &shared, Some("settings"));
            }
            Ok(true)
        }
        BridgeMessage::RemoteImages(enabled) => {
            shared.count(if enabled {
                "bridge.remote_images.on"
            } else {
                "bridge.remote_images.off"
            });
            let Some(w) = app.get_webview_window(webview.label()) else {
                return Ok(false);
            };
            let ok = main_window::apply_rules(&w, &view.origin, enabled)
                .await
                .is_ok();
            if ok && let Some(m) = lock(&shared.main).as_mut() {
                m.remote_images = enabled;
            }
            Ok(ok)
        }
        BridgeMessage::OpenExternal(url) => {
            // Native input events only: a page script cannot fake them.
            let mut activation_state = UserActivation::default();
            if let Some(at) = offtray_desktop_macos::last_user_input() {
                activation_state.record(at);
            }
            if activation == Some(false) {
                shared.count("external.page_reported_no_activation");
            }
            let verdict = lock(&shared.external_gate).evaluate(Instant::now(), &activation_state);
            match verdict {
                GateVerdict::Permit => {
                    shared.count("external.opened");
                    Ok(!shared.is_automated() && offtray_desktop_macos::open_url(url.as_str()))
                }
                GateVerdict::NoUserActivation => {
                    shared.count("external.refused.no_user_activation");
                    Ok(false)
                }
                GateVerdict::RateLimited => {
                    shared.count("external.refused.rate_limited");
                    Ok(false)
                }
            }
        }
    }
}

// ----------------------------------------------------------------- setup

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CmdError {
    pub kind: String,
    pub message: String,
}

impl CmdError {
    fn new(kind: &str, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
        }
    }
}

impl From<MetaError> for CmdError {
    fn from(e: MetaError) -> Self {
        let kind = serde_json::to_value(&e)
            .ok()
            .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_owned))
            .unwrap_or_else(|| "error".into());
        Self {
            kind,
            message: e.message(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    pub id: String,
    pub kind: connection::ConnectionKind,
    pub name: String,
    pub origin: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityView {
    pub name: &'static str,
    pub version: &'static str,
    pub api_version: &'static str,
    pub development_build: bool,
    pub locally_signed: bool,
    pub repository_url: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupState {
    pub identity: IdentityView,
    pub connections: Vec<ConnectionView>,
    pub active: Option<String>,
    pub host: Option<HostStatus>,
    pub settings: Settings,
    pub login_item: &'static str,
    pub data_dir: String,
    pub route: Option<String>,
    pub main_window_open: bool,
}

pub fn login_item_name() -> &'static str {
    match offtray_desktop_macos::login_item_status() {
        offtray_desktop_macos::LoginItemStatus::Enabled => "enabled",
        offtray_desktop_macos::LoginItemStatus::RequiresApproval => "requires_approval",
        offtray_desktop_macos::LoginItemStatus::NotFound => "unavailable",
        offtray_desktop_macos::LoginItemStatus::NotRegistered => "disabled",
    }
}

pub fn setup_state_value(app: &AppHandle, shared: &Shared, take_route: bool) -> SetupState {
    let connections = lock(&shared.connections).clone();
    let active = connections.active.clone();
    SetupState {
        identity: IdentityView {
            name: identity::DISPLAY_NAME,
            version: identity::VERSION,
            api_version: identity::API_VERSION,
            development_build: crate::is_development_build(),
            locally_signed: crate::build_kind() != "release",
            repository_url: identity::REPOSITORY_URL,
        },
        connections: connections
            .items
            .iter()
            .map(|c| ConnectionView {
                id: c.id.clone(),
                kind: c.kind,
                name: c.name.clone(),
                origin: c.origin.clone(),
                active: active.as_deref() == Some(c.id.as_str()),
            })
            .collect(),
        active,
        host: shared.host_status(),
        settings: lock(&shared.settings).clone(),
        login_item: login_item_name(),
        data_dir: shared.layout.root().display().to_string(),
        route: if take_route {
            home::take_route(shared)
        } else {
            None
        },
        main_window_open: main_window::current(app, shared).is_some(),
    }
}

#[tauri::command]
pub fn setup_state(app: AppHandle, shared: State<'_, Shared>) -> SetupState {
    setup_state_value(&app, shared.inner(), true)
}

/// "On this Mac": creates the keys, starts the server, continues.
#[tauri::command]
pub async fn setup_create_local(app: AppHandle, shared: State<'_, Shared>) -> Result<(), CmdError> {
    let shared = shared.inner().clone();
    let id = {
        let mut c = lock(&shared.connections);
        let existing = c.local().map(|l| l.id.clone());
        let id = match existing {
            Some(id) => id,
            None => {
                c.add_local("This Mac", now())
                    .map_err(|e| CmdError::new("connections", e.to_string()))?
                    .id
            }
        };
        c.set_active(&id)
            .map_err(|e| CmdError::new("connections", e.to_string()))?;
        id
    };
    shared.save_connections();
    hostctl::ensure_started(&app, &shared).map_err(|e| CmdError::new("host", e))?;
    let _ = id;
    home::emit_state(&app, &shared);
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    pub origin: String,
    pub suggested_name: String,
    pub meta: ServerMeta,
    pub secure: bool,
}

#[tauri::command]
pub async fn setup_check_server(address: String) -> Result<CheckResult, CmdError> {
    let origin = connection::parse_server_address(&address)
        .map_err(|reason| CmdError::from(MetaError::Address { reason }))?;
    let client = offtray_desktop_core::http::remote_client(&[])
        .map_err(|e| CmdError::new("client", e.to_string()))?;
    let meta = connection::check_server(&client, &origin, identity::API_VERSION).await?;
    Ok(CheckResult {
        suggested_name: connection::default_name(&origin),
        secure: origin.scheme() == offtray_desktop_core::origin::Scheme::Https,
        origin: origin.serialized(),
        meta,
    })
}

#[tauri::command]
pub async fn setup_add_remote(
    app: AppHandle,
    shared: State<'_, Shared>,
    origin: String,
    name: String,
) -> Result<(), CmdError> {
    let shared = shared.inner().clone();
    let parsed = connection::parse_server_address(&origin)
        .map_err(|reason| CmdError::from(MetaError::Address { reason }))?;
    let conn = {
        let mut c = lock(&shared.connections);
        let existing = c
            .items
            .iter()
            .find(|i| i.origin.as_deref() == Some(parsed.serialized().as_str()))
            .cloned();
        let conn = match existing {
            Some(e) => e,
            None => c
                .add_remote(&name, &parsed, now())
                .map_err(|e| CmdError::new("connections", e.to_string()))?,
        };
        c.set_active(&conn.id)
            .map_err(|e| CmdError::new("connections", e.to_string()))?;
        conn
    };
    shared.save_connections();
    main_window::open(&app, &shared, &conn, parsed, None)
        .await
        .map_err(|e| CmdError::new("window", e))?;
    home::hide(&app);
    home::emit_state(&app, &shared);
    crate::tray::refresh(&app, &shared);
    Ok(())
}

#[tauri::command]
pub async fn setup_open(
    app: AppHandle,
    shared: State<'_, Shared>,
    id: String,
) -> Result<(), CmdError> {
    let shared = shared.inner().clone();
    lifecycle::open_connection(&app, &shared, &id)
        .await
        .map_err(|e| CmdError::new("open", e))
}

#[tauri::command]
pub fn setup_rename(
    app: AppHandle,
    shared: State<'_, Shared>,
    id: String,
    name: String,
) -> Result<(), CmdError> {
    lock(&shared.connections)
        .rename(&id, &name)
        .map_err(|e| CmdError::new("connections", e.to_string()))?;
    shared.save_connections();
    home::emit_state(&app, shared.inner());
    crate::tray::refresh(&app, shared.inner());
    Ok(())
}

/// Removes a saved connection and its webview data. For the local server it
/// also stops the server; its encrypted data is deleted only when
/// `delete_local_data` is true (a separate, explicit confirmation in the UI).
#[tauri::command]
pub async fn setup_remove(
    app: AppHandle,
    shared: State<'_, Shared>,
    id: String,
    delete_local_data: bool,
) -> Result<(), CmdError> {
    let shared = shared.inner().clone();
    lifecycle::remove_connection(&app, &shared, &id, delete_local_data)
        .await
        .map_err(|e| CmdError::new("remove", e))
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostAction {
    Start,
    Stop,
    Restart,
}

#[tauri::command]
pub fn host_control(
    app: AppHandle,
    shared: State<'_, Shared>,
    action: HostAction,
) -> Result<(), CmdError> {
    let shared = shared.inner().clone();
    match action {
        HostAction::Start => {
            hostctl::ensure_started(&app, &shared).map_err(|e| CmdError::new("host", e))
        }
        HostAction::Stop => {
            hostctl::stop(&shared);
            Ok(())
        }
        HostAction::Restart => {
            hostctl::restart(&app, &shared).map_err(|e| CmdError::new("host", e))
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub keep_running_in_background: Option<bool>,
    pub demo: Option<bool>,
}

#[tauri::command]
pub fn settings_update(
    app: AppHandle,
    shared: State<'_, Shared>,
    patch: SettingsPatch,
) -> Settings {
    {
        let mut s = lock(&shared.settings);
        if let Some(v) = patch.keep_running_in_background {
            s.keep_running_in_background = v;
        }
        if let Some(v) = patch.demo {
            s.demo = v;
            if let Some(h) = lock(&shared.host).as_ref() {
                h.handle.set_demo(v);
            }
        }
    }
    shared.save_settings();
    home::emit_state(&app, shared.inner());
    lock(&shared.settings).clone()
}

/// Wired to the Settings toggle. Never called by tests or the smoke test.
#[tauri::command]
pub fn login_item_set(
    app: AppHandle,
    shared: State<'_, Shared>,
    enabled: bool,
) -> Result<&'static str, CmdError> {
    if shared.is_automated() {
        return Err(CmdError::new(
            "login_item",
            "not available in automated checks",
        ));
    }
    offtray_desktop_macos::set_login_item(enabled).map_err(|e| CmdError::new("login_item", e))?;
    home::emit_state(&app, shared.inner());
    Ok(login_item_name())
}

#[tauri::command]
pub fn reveal_data(shared: State<'_, Shared>) -> bool {
    offtray_desktop_macos::reveal_in_finder(&shared.layout.server_dir())
}

#[tauri::command]
pub fn show_logs(shared: State<'_, Shared>) -> bool {
    let log = shared.layout.server_log_path();
    let target = if log.exists() {
        log
    } else {
        shared.layout.logs_dir()
    };
    offtray_desktop_macos::reveal_in_finder(&target)
}

/// Opens a documentation page of the repository. Only known paths.
#[tauri::command]
pub fn open_docs(topic: String) -> bool {
    documentation_path(&topic).is_some_and(|path| {
        offtray_desktop_macos::open_url(&format!("{}/blob/main/{path}", identity::REPOSITORY_URL))
    })
}

fn documentation_path(topic: &str) -> Option<&'static str> {
    Some(match topic {
        "architecture" => "docs/architecture/ARCHITECTURE.md",
        "server" => "docs/self-hosting/server.md",
        "remote-access" => "docs/self-hosting/remote-access.md",
        "owner-setup" => "docs/self-hosting/first-run.md",
        "desktop" => "docs/getting-started/desktop-app.md",
        _ => return None,
    })
}

/// Uninstall helper, step 1: stop the server and remove the login item.
#[tauri::command]
pub async fn uninstall_stop(
    app: AppHandle,
    shared: State<'_, Shared>,
) -> Result<&'static str, CmdError> {
    let shared = shared.inner().clone();
    hostctl::shutdown(&shared).await;
    if !shared.is_automated()
        && matches!(
            offtray_desktop_macos::login_item_status(),
            offtray_desktop_macos::LoginItemStatus::Enabled
                | offtray_desktop_macos::LoginItemStatus::RequiresApproval
        )
    {
        offtray_desktop_macos::set_login_item(false).map_err(|e| CmdError::new("login_item", e))?;
    }
    home::emit_state(&app, &shared);
    Ok(login_item_name())
}

/// Uninstall helper, step 2 (explicit confirmation): delete the local
/// server's encrypted data, its keys and stored account secrets. Mail on
/// the providers is not touched.
#[tauri::command]
pub async fn delete_local_data(
    app: AppHandle,
    shared: State<'_, Shared>,
    confirm: String,
) -> Result<(), CmdError> {
    if confirm != "delete" {
        return Err(CmdError::new("confirm", "Deletion was not confirmed."));
    }
    let shared = shared.inner().clone();
    let local = lock(&shared.connections).local().map(|c| c.id.clone());
    match local {
        Some(id) => lifecycle::remove_connection(&app, &shared, &id, true)
            .await
            .map_err(|e| CmdError::new("remove", e)),
        None => lifecycle::delete_host_data(&shared)
            .await
            .map_err(|e| CmdError::new("remove", e)),
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::documentation_path;

    #[test]
    fn documentation_topics_are_fixed_repository_paths() {
        for topic in [
            "architecture",
            "server",
            "remote-access",
            "owner-setup",
            "desktop",
        ] {
            assert!(documentation_path(topic).is_some_and(|path| {
                path.starts_with("docs/")
                    && std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../..")
                        .join(path)
                        .is_file()
            }));
        }
        for topic in ["", "../README.md", "https://example.test/", "server#anchor"] {
            assert_eq!(documentation_path(topic), None);
        }
    }
}
