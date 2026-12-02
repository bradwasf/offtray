//! Shared application state.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use offtray_desktop_core::connection::{Connection, Connections};
use offtray_desktop_core::handshake::{SessionCookie, SessionToken};
use offtray_desktop_core::layout::{DataLayout, read_json_or_default, write_json};
use offtray_desktop_core::origin::Origin;
use offtray_desktop_core::policy::bridge::BridgeValidator;
use offtray_desktop_core::policy::external::ExternalOpenGate;
use offtray_desktop_core::secrets::KeychainNamespace;
use offtray_desktop_core::settings::Settings;
use offtray_desktop_core::supervisor::{HostHandle, HostStatus};

/// Which end-to-end run `--smoke-test` performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmokeProfile {
    /// The bundled real server and its real web UI (the default).
    Real,
    /// The protocol stub (`OFFTRAY_DEV_SERVER` in debug builds): its test
    /// page drives the bridge and request-policy probes.
    Stub,
    /// Host mode plus a connection to a second, headless server
    /// (`--smoke-remote`); the pairing code arrives on stdin.
    Client,
}

impl SmokeProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Real => "real",
            Self::Stub => "stub",
            Self::Client => "client",
        }
    }
}

/// How this process runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    Normal,
    /// `--smoke-test`: temporary data, test Keychain service, no visible
    /// windows (unless `visible` during a hold), quits by itself.
    Smoke {
        output: Option<std::path::PathBuf>,
        profile: SmokeProfile,
        remote: Option<String>,
        visible: bool,
    },
    /// `--self-check` (debug builds only): the normal launch paths with
    /// visible windows, but temporary data, a test Keychain service, no
    /// notifications, badges, login items or browser; quits by itself.
    /// Never constructed in release builds (the flag is compiled out).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    SelfCheck {
        output: Option<std::path::PathBuf>,
        screenshots: Option<std::path::PathBuf>,
    },
}

/// The local server's session for the webview: the cookie (installed in its
/// cookie store) and the session token (given to the page's main frame as
/// `__OFFTRAY_SHELL__.sessionToken`). Memory only; never logged or saved.
#[derive(Debug, Clone)]
pub struct HostSession {
    pub cookie: SessionCookie,
    pub token: SessionToken,
}

/// The webview showing a server's UI.
#[derive(Debug, Clone)]
pub struct MainView {
    pub label: String,
    pub connection_id: String,
    pub origin: Origin,
    pub bridge: BridgeValidator,
    pub remote_images: bool,
    pub ui_ready: bool,
    pub content_rules_active: bool,
    /// The session token baked into this webview's bridge script (host
    /// mode); a new token needs a new webview.
    pub session_token: Option<SessionToken>,
}

/// The host-mode server, when this Mac runs one.
#[derive(Debug, Clone)]
pub struct Host {
    pub handle: HostHandle,
    /// Session of the current server launch (memory only; never logged or
    /// persisted), re-installed when the window is reopened.
    pub session: Option<HostSession>,
    pub origin: Option<Origin>,
}

#[derive(Debug)]
pub struct App {
    pub mode: RunMode,
    pub layout: DataLayout,
    pub keychain: KeychainNamespace,
    pub connections: Mutex<Connections>,
    pub settings: Mutex<Settings>,
    pub host: Mutex<Option<Host>>,
    pub main: Mutex<Option<MainView>>,
    pub external_gate: Mutex<ExternalOpenGate>,
    pub counters: Mutex<BTreeMap<String, u64>>,
    pub badges: Mutex<Vec<u64>>,
    /// Every `activity` state received, in order (diagnostics, smoke test).
    pub activity: Mutex<Vec<String>>,
    pub seq: AtomicU64,
    pub quitting: AtomicBool,
    /// Downloads in flight: URL -> chosen path (to quarantine on finish).
    pub downloads: Mutex<BTreeMap<String, std::path::PathBuf>>,
    pub server_program: Option<std::path::PathBuf>,
    /// Screen the setup window should show next.
    pub home_route: Mutex<Option<String>>,
}

/// Locks a mutex, recovering from poisoning (state stays usable).
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub type Shared = Arc<App>;

/// Diagnostic histories keep at most this many entries.
pub const HISTORY_CAP: usize = 64;

/// Appends to a diagnostic history, dropping the oldest entry when full.
pub fn push_capped<T>(history: &mut Vec<T>, value: T) {
    if history.len() >= HISTORY_CAP {
        history.remove(0);
    }
    history.push(value);
}

impl App {
    pub fn new(
        mode: RunMode,
        layout: DataLayout,
        keychain: KeychainNamespace,
        server_program: Option<std::path::PathBuf>,
    ) -> Self {
        let connections = Connections::load(&layout.connections_path());
        let settings: Settings = read_json_or_default(&layout.settings_path());
        Self {
            mode,
            layout,
            keychain,
            connections: Mutex::new(connections),
            settings: Mutex::new(settings),
            host: Mutex::new(None),
            main: Mutex::new(None),
            external_gate: Mutex::new(ExternalOpenGate::default()),
            counters: Mutex::new(BTreeMap::new()),
            badges: Mutex::new(Vec::new()),
            activity: Mutex::new(Vec::new()),
            seq: AtomicU64::new(0),
            quitting: AtomicBool::new(false),
            downloads: Mutex::new(BTreeMap::new()),
            server_program,
            home_route: Mutex::new(None),
        }
    }

    /// `--smoke-test`: windows stay hidden.
    pub fn is_smoke(&self) -> bool {
        matches!(self.mode, RunMode::Smoke { .. })
    }

    /// Any automated run (`--smoke-test`, `--self-check`): no side effects
    /// outside the app (notifications, Dock badge, browser, login item,
    /// save panels, notices), temporary data only.
    pub fn is_automated(&self) -> bool {
        !matches!(self.mode, RunMode::Normal)
    }

    pub fn count(&self, key: &str) {
        *lock(&self.counters).entry(key.to_owned()).or_default() += 1;
    }

    pub fn counter(&self, key: &str) -> u64 {
        lock(&self.counters).get(key).copied().unwrap_or(0)
    }

    /// The sum of every counter whose key starts with `prefix`.
    pub fn counter_prefix(&self, prefix: &str) -> u64 {
        lock(&self.counters)
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(_, v)| *v)
            .sum()
    }

    pub fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn save_connections(&self) {
        let c = lock(&self.connections).clone();
        let _ = c.save(&self.layout.connections_path());
    }

    pub fn save_settings(&self) {
        let s = lock(&self.settings).clone();
        let _ = write_json(&self.layout.settings_path(), &s);
    }

    pub fn active_connection(&self) -> Option<Connection> {
        lock(&self.connections).active().cloned()
    }

    pub fn host_status(&self) -> Option<HostStatus> {
        lock(&self.host).as_ref().map(|h| h.handle.status())
    }

    /// The main view if `label` is the active main webview.
    pub fn main_view_for(&self, label: &str) -> Option<MainView> {
        lock(&self.main)
            .as_ref()
            .filter(|m| m.label == label)
            .cloned()
    }
}
