//! The host-mode driver: runs the [`Supervisor`] state machine against a real
//! child process (`offtray-server desktop-host`) on the Tokio runtime.
//!
//! Event driven: the only timers are one-shot (ready timeout, stop
//! escalation, restart backoff); nothing polls while the server runs.
//!
//! Per launch: read (or create) the database and blob keys from the
//! Keychain, make a fresh bootstrap secret, spawn the server with a minimal
//! explicit environment and stdin/stdout pipes, write `init`, record the pid
//! and start time. stderr goes to a size-capped rotating log on a dedicated
//! thread. On `ready` (origin must be exactly `http://127.0.0.1:<port>`):
//! `/healthz`, then the desktop exchange, then [`HostEvent::Running`] with
//! the session cookie for the webview. `secret.*` requests are served by the
//! broker; an invalid key gets `ok: false`.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use offtray_ipc::{
    DecodeError, Decoded, Frame, Init, NdjsonReader, NdjsonWriter, NonEmptyString,
    PROTOCOL_VERSION, ServerToShell, ShellToServer, decode_line, request_id_of,
};
use serde::Serialize;
use tokio::sync::{mpsc, watch};

use super::lock::{PidRecord, ProcessInspector, SystemInspector};
use super::log::RotatingLog;
use super::state::{
    Effect, Event, Failure, ProcessExit, RestartPolicy, ServerReady, Signal, State, Supervisor,
    Timings,
};
use crate::handshake::{self, SessionGrant};
use crate::layout::{DataLayout, ShellState, read_json_or_default, write_json};
use crate::origin::Origin;
use crate::secrets::{self, SecretBroker, SecretStore};

/// Everything needed to launch the server.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub program: PathBuf,
    /// Always `["desktop-host"]` in the app; tests add stub flags.
    pub args: Vec<OsString>,
    pub layout: DataLayout,
    pub demo: bool,
    /// Sent as `init.webRoot` (the Rust server embeds its UI; see README).
    pub web_root: String,
    pub device_name: String,
    pub policy: RestartPolicy,
    pub timings: Timings,
}

impl HostConfig {
    /// The exact environment the server gets: nothing is inherited.
    pub fn environment() -> Vec<(OsString, OsString)> {
        let home = std::env::var_os("HOME").unwrap_or_else(|| OsString::from("/"));
        let tmp = std::env::temp_dir().into_os_string();
        vec![
            (
                OsString::from("PATH"),
                OsString::from("/usr/bin:/bin:/usr/sbin:/sbin"),
            ),
            (OsString::from("HOME"), home),
            (OsString::from("TMPDIR"), tmp),
        ]
    }
}

/// Secret material for the host: the key store and the broker.
pub struct HostSecrets {
    /// `<namespace>.database`: database and blob keys.
    pub keys: Arc<dyn SecretStore>,
    /// `<namespace>.secrets`: the server's secrets.
    pub broker: Arc<SecretBroker>,
}

impl std::fmt::Debug for HostSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostSecrets")
    }
}

/// Counters for protocol anomalies (exposed for diagnostics and the smoke test).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolStats {
    pub unknown_types: u64,
    pub invalid_lines: u64,
    pub oversized_lines: u64,
    pub rejected_secret_requests: u64,
    pub secret_requests: u64,
}

/// A snapshot for the UI (settings, tray, error screen).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatus {
    /// `idle`, `starting`, `running`, `stopping`, `stopped`, `restarting`, `crashed`.
    pub state: String,
    pub port: Option<u16>,
    pub origin: Option<String>,
    pub server_version: Option<String>,
    /// Unix milliseconds when the current server became ready.
    pub started_at: Option<u64>,
    /// The session exchange succeeded and the UI can be loaded.
    pub session_ready: bool,
    pub attempt: usize,
    pub restart_in_ms: Option<u64>,
    pub failure: Option<FailureInfo>,
    pub stats: ProtocolStats,
    /// The server's last `activity` (`idle`, `syncing`, `attention`) while
    /// it runs; `None` before the first one and whenever it is not running.
    pub activity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureInfo {
    pub title: String,
    pub message: String,
    pub code: Option<String>,
}

impl FailureInfo {
    fn from(failure: &Failure) -> Self {
        match failure {
            Failure::LaunchFailed(reason) => Self {
                title: "The server could not be started".into(),
                message: reason.clone(),
                code: None,
            },
            Failure::Fatal(code, message) => Self {
                title: match code {
                    offtray_ipc::FatalCode::DatabaseKeyRejected => {
                        "The encrypted data could not be opened".into()
                    }
                    offtray_ipc::FatalCode::MigrationFailed => {
                        "The data could not be upgraded".into()
                    }
                    offtray_ipc::FatalCode::PortUnavailable => "No local port was available".into(),
                    offtray_ipc::FatalCode::BadInit => {
                        "The server rejected its start parameters".into()
                    }
                    offtray_ipc::FatalCode::Internal => "The server stopped with an error".into(),
                },
                message: message
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .collect(),
                code: Some(code.as_str().into()),
            },
            Failure::CrashLoop {
                crashes,
                last_exit,
                last_reason,
            } => Self {
                title: "The server keeps stopping".into(),
                message: format!(
                    "It stopped {crashes} times in a few minutes{}{}. Offtray stopped retrying; see the log for details.",
                    last_exit.map_or_default(|e| format!(" (last: {e})")),
                    last_reason.as_ref().map_or_default(|r| format!(", {r}")),
                ),
                code: None,
            },
        }
    }
}

/// Events for the app.
#[derive(Debug, Clone)]
pub enum HostEvent {
    /// The server is ready and the session cookie is available.
    Running {
        origin: Origin,
        server_version: String,
        grant: Box<SessionGrant>,
    },
    /// The running server went away (crash, stop, restart).
    Down,
    Badge(u64),
    /// Coarse activity for the menu-bar item (no account or mail detail).
    Activity(offtray_ipc::ActivityState),
    Notify {
        title: String,
        body: String,
    },
}

#[derive(Debug)]
enum Command {
    Start,
    Stop,
    Restart,
    SetDemo(bool),
}

/// Handle to a running host driver.
#[derive(Debug, Clone)]
pub struct HostHandle {
    commands: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<HostStatus>,
}

impl HostHandle {
    pub fn start(&self) {
        let _ = self.commands.send(Command::Start);
    }
    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }
    pub fn restart(&self) {
        let _ = self.commands.send(Command::Restart);
    }
    /// Takes effect at the next launch.
    pub fn set_demo(&self, demo: bool) {
        let _ = self.commands.send(Command::SetDemo(demo));
    }
    pub fn status(&self) -> HostStatus {
        self.status.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<HostStatus> {
        self.status.clone()
    }

    /// Stops the server and waits until it is gone (or `limit` passes).
    pub async fn shutdown(&self, limit: Duration) -> bool {
        self.stop();
        let mut rx = self.status.clone();
        let done = |s: &HostStatus| matches!(s.state.as_str(), "stopped" | "idle" | "crashed");
        tokio::time::timeout(limit, async {
            loop {
                if done(&rx.borrow_and_update()) {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await
        .is_ok()
    }
}

enum Internal {
    Sup(Event),
    Spawned {
        generation: u64,
        result: Result<Proc, String>,
    },
    Message {
        generation: u64,
        message: ServerToShell,
    },
    RejectSecret {
        generation: u64,
        id: offtray_ipc::RequestId,
    },
    Anomaly {
        kind: &'static str,
    },
    Handshake {
        generation: u64,
        result: Result<SessionGrant, String>,
    },
}

enum Outgoing {
    Message(ShellToServer),
    Close,
}

struct Proc {
    pid: i32,
    writer: mpsc::UnboundedSender<Outgoing>,
    bootstrap: offtray_ipc::BootstrapSecret,
}

/// Starts the driver on the current Tokio runtime. The server is not
/// started until [`HostHandle::start`].
pub fn spawn(
    config: HostConfig,
    secrets: HostSecrets,
    events: mpsc::UnboundedSender<HostEvent>,
) -> HostHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(HostStatus {
        state: "idle".into(),
        ..HostStatus::default()
    });
    let driver = Driver::new(config, secrets, events, status_tx);
    tokio::spawn(driver.run(cmd_rx));
    HostHandle {
        commands: cmd_tx,
        status: status_rx,
    }
}

struct Driver {
    config: HostConfig,
    secrets: HostSecrets,
    events: mpsc::UnboundedSender<HostEvent>,
    status: watch::Sender<HostStatus>,
    sup: Supervisor,
    epoch: Instant,
    proc: Option<(u64, Proc)>,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal_rx: Option<mpsc::UnboundedReceiver<Internal>>,
    stats: ProtocolStats,
    session_ready: bool,
    started_at: Option<u64>,
    activity: Option<offtray_ipc::ActivityState>,
    log: Arc<Mutex<RotatingLog>>,
    inspector: SystemInspector,
}

impl Driver {
    fn new(
        config: HostConfig,
        secrets: HostSecrets,
        events: mpsc::UnboundedSender<HostEvent>,
        status: watch::Sender<HostStatus>,
    ) -> Self {
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let log = RotatingLog::new(
            config.layout.server_log_path(),
            RotatingLog::DEFAULT_MAX_BYTES,
            RotatingLog::DEFAULT_KEEP,
        );
        Self {
            sup: Supervisor::new(config.policy, config.timings),
            config,
            secrets,
            events,
            status,
            epoch: Instant::now(),
            proc: None,
            internal_tx,
            internal_rx: Some(internal_rx),
            stats: ProtocolStats::default(),
            session_ready: false,
            started_at: None,
            activity: None,
            log: Arc::new(Mutex::new(log)),
            inspector: SystemInspector,
        }
    }

    fn now(&self) -> Duration {
        self.epoch.elapsed()
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let Some(mut internal) = self.internal_rx.take() else {
            return;
        };
        loop {
            tokio::select! {
                cmd = commands.recv() => match cmd {
                    Some(Command::Start) => self.feed(Event::Start),
                    Some(Command::Stop) => self.feed(Event::Stop),
                    Some(Command::Restart) => self.feed(Event::Restart),
                    Some(Command::SetDemo(demo)) => self.config.demo = demo,
                    // Every handle is gone: stop the server, then end.
                    None => {
                        self.feed(Event::Stop);
                        while self.sup.state().is_active() {
                            match internal.recv().await {
                                Some(msg) => self.on_internal(msg),
                                None => break,
                            }
                        }
                        return;
                    }
                },
                Some(msg) = internal.recv() => self.on_internal(msg),
            }
        }
    }

    fn feed(&mut self, event: Event) {
        let before = self.sup.state().clone();
        let effects = self.sup.handle(event, self.now());
        for effect in effects {
            self.apply(effect);
        }
        let after = self.sup.state().clone();
        if before != after {
            if matches!(before, State::Running(_)) && !matches!(after, State::Running(_)) {
                self.session_ready = false;
                self.started_at = None;
                self.activity = None;
                let _ = self.events.send(HostEvent::Down);
            }
            if !matches!(
                after,
                State::Starting { .. } | State::Running(_) | State::Stopping
            ) {
                // The process is gone (or about to be relaunched).
            }
        }
        self.publish();
    }

    fn publish(&self) {
        let state = self.sup.state();
        let mut status = HostStatus {
            state: state.name().into(),
            session_ready: self.session_ready,
            started_at: self.started_at,
            stats: self.stats.clone(),
            ..HostStatus::default()
        };
        match state {
            State::Running(r) => {
                status.activity = self.activity.map(|a| a.as_str().to_owned());
                status.port = Some(r.port);
                status.origin = Some(r.origin.serialized());
                status.server_version = Some(r.server_version.clone());
            }
            State::Starting { attempt } => status.attempt = *attempt,
            State::Restarting { attempt, delay } => {
                status.attempt = *attempt;
                status.restart_in_ms = u64::try_from(delay.as_millis()).ok();
            }
            State::Crashed(f) => status.failure = Some(FailureInfo::from(f)),
            _ => {}
        }
        self.status.send_replace(status);
    }

    fn after(&self, delay: Duration, msg: impl FnOnce() -> Internal + Send + 'static) {
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = tx.send(msg());
        });
    }

    fn proc_for(&self, generation: u64) -> Option<&Proc> {
        self.proc
            .as_ref()
            .filter(|(g, _)| *g == generation)
            .map(|(_, p)| p)
    }

    #[allow(clippy::needless_pass_by_value)]
    fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::Launch { generation } => self.launch(generation),
            Effect::ScheduleReadyTimeout { generation, after } => {
                self.after(after, move || {
                    Internal::Sup(Event::ReadyTimeout { generation })
                });
            }
            Effect::SendShutdown { generation } => {
                if let Some(p) = self.proc_for(generation) {
                    let _ = p.writer.send(Outgoing::Message(ShellToServer::Shutdown));
                }
            }
            Effect::CloseStdin { generation } => {
                if let Some(p) = self.proc_for(generation) {
                    let _ = p.writer.send(Outgoing::Close);
                }
            }
            Effect::Signal { generation, signal } => {
                if let Some(p) = self.proc_for(generation) {
                    self.inspector.signal(p.pid, signal);
                }
            }
            Effect::ScheduleStopTimer {
                generation,
                stage,
                after,
            } => {
                self.after(after, move || {
                    Internal::Sup(Event::StopTimerFired { generation, stage })
                });
            }
            Effect::ScheduleRestart { token, after } => {
                self.after(after, move || {
                    Internal::Sup(Event::RestartTimerFired { token })
                });
            }
            Effect::ClearPreferredPort => {
                let _ = write_json(&self.config.layout.state_path(), &ShellState::default());
            }
        }
    }

    fn launch(&mut self, generation: u64) {
        let config = self.config.clone();
        let keys = self.secrets.keys.clone();
        let tx = self.internal_tx.clone();
        let log = self.log.clone();
        tokio::spawn(async move {
            let result = launch_process(config, keys, generation, tx.clone(), log).await;
            let _ = tx.send(Internal::Spawned { generation, result });
        });
    }

    fn on_internal(&mut self, msg: Internal) {
        match msg {
            Internal::Sup(event) => {
                if let Event::Exited { generation, .. } = &event
                    && self.proc.as_ref().is_some_and(|(g, _)| g == generation)
                {
                    self.proc = None;
                    let _ = std::fs::remove_file(self.config.layout.pid_path());
                }
                self.feed(event);
            }
            Internal::Spawned { generation, result } => match result {
                Ok(proc) => {
                    if generation == self.sup.generation() {
                        self.proc = Some((generation, proc));
                        self.feed(Event::Launched { generation });
                    } else {
                        // A launch that finished after a newer one started.
                        let _ = proc.writer.send(Outgoing::Close);
                        self.inspector.signal(proc.pid, Signal::Term);
                    }
                }
                Err(reason) => self.feed(Event::LaunchFailed { generation, reason }),
            },
            Internal::Message {
                generation,
                message,
            } => self.on_message(generation, message),
            Internal::RejectSecret { generation, id } => {
                self.stats.rejected_secret_requests += 1;
                if let Some(p) = self.proc_for(generation) {
                    let _ = p.writer.send(Outgoing::Message(ShellToServer::SecretResult(
                        SecretBroker::rejected(id),
                    )));
                }
                self.publish();
            }
            Internal::Anomaly { kind } => {
                match kind {
                    "unknown" => self.stats.unknown_types += 1,
                    "oversized" => self.stats.oversized_lines += 1,
                    _ => self.stats.invalid_lines += 1,
                }
                self.publish();
            }
            Internal::Handshake { generation, result } => {
                if generation != self.sup.generation()
                    || !matches!(self.sup.state(), State::Running(_))
                {
                    return;
                }
                match result {
                    Ok(grant) => {
                        let State::Running(ready) = self.sup.state().clone() else {
                            return;
                        };
                        self.session_ready = true;
                        self.started_at = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .ok()
                            .and_then(|d| u64::try_from(d.as_millis()).ok());
                        let _ = self.events.send(HostEvent::Running {
                            origin: ready.origin.clone(),
                            server_version: ready.server_version.clone(),
                            grant: Box::new(grant),
                        });
                        self.publish();
                    }
                    Err(reason) => self.feed(Event::PostReadyFailed { generation, reason }),
                }
            }
        }
    }

    fn on_message(&mut self, generation: u64, message: ServerToShell) {
        if generation != self.sup.generation() {
            return;
        }
        match message {
            ServerToShell::Ready(r) => {
                let Some(origin) = Origin::trusted_loopback(r.origin.as_str(), r.port) else {
                    self.feed(Event::ReadyInvalid {
                        generation,
                        reason: "the server reported an origin that is not http://127.0.0.1:<port>"
                            .into(),
                    });
                    return;
                };
                let ready = ServerReady::new(r.port, origin.clone(), &r.server_version);
                let _ = write_json(
                    &self.config.layout.state_path(),
                    &ShellState {
                        preferred_port: r.port,
                    },
                );
                self.feed(Event::Ready { generation, ready });
                if !matches!(self.sup.state(), State::Running(_)) {
                    return;
                }
                let Some(p) = self.proc_for(generation) else {
                    return;
                };
                let secret = p.bootstrap.clone();
                let device = self.config.device_name.clone();
                let tx = self.internal_tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        let client = crate::http::loopback_client().map_err(|e| e.to_string())?;
                        handshake::check_health(&client, &origin)
                            .await
                            .map_err(|e| e.to_string())?;
                        handshake::exchange(&client, &origin, &secret, &device)
                            .await
                            .map_err(|e| e.to_string())
                    }
                    .await;
                    let _ = tx.send(Internal::Handshake { generation, result });
                });
            }
            ServerToShell::Fatal(f) => self.feed(Event::Fatal {
                generation,
                code: f.code,
                message: f.message,
            }),
            m @ (ServerToShell::SecretGet(_)
            | ServerToShell::SecretSet(_)
            | ServerToShell::SecretDelete(_)) => {
                self.stats.secret_requests += 1;
                let Some(p) = self.proc_for(generation) else {
                    return;
                };
                let writer = p.writer.clone();
                let broker = self.secrets.broker.clone();
                tokio::task::spawn_blocking(move || {
                    if let Some(result) = broker.handle(&m) {
                        let _ = writer.send(Outgoing::Message(ShellToServer::SecretResult(result)));
                    }
                });
            }
            ServerToShell::Activity(a) => {
                if self.activity != Some(a.state) {
                    self.activity = Some(a.state);
                    let _ = self.events.send(HostEvent::Activity(a.state));
                    self.publish();
                }
            }
            ServerToShell::Badge(b) => {
                let _ = self.events.send(HostEvent::Badge(b.count));
            }
            ServerToShell::Notify(n) => {
                let _ = self.events.send(HostEvent::Notify {
                    title: n.title.as_str().to_owned(),
                    body: n.body.as_str().to_owned(),
                });
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn launch_process(
    config: HostConfig,
    keys: Arc<dyn SecretStore>,
    generation: u64,
    tx: mpsc::UnboundedSender<Internal>,
    log: Arc<Mutex<RotatingLog>>,
) -> Result<Proc, String> {
    let layout = config.layout.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        layout
            .prepare()
            .map_err(|e| format!("The data folder could not be prepared ({}).", e.kind()))?;
        let keys = secrets::host_keys(keys.as_ref()).map_err(|e| {
            if e.would_prompt() {
                "Access to the encryption keys in your Keychain was not allowed.".to_owned()
            } else {
                format!("The encryption keys could not be read from the Keychain ({e}).")
            }
        })?;
        let bootstrap = secrets::bootstrap_secret().map_err(|e| e.to_string())?;
        let state: ShellState = read_json_or_default(&layout.state_path());
        Ok::<_, String>((keys, bootstrap, state.preferred_port))
    })
    .await
    .map_err(|_| "launch task failed".to_owned())??;
    let (keys, bootstrap, preferred_port) = prepared;

    if !config.program.is_file() {
        return Err("The server program is missing from the app bundle.".into());
    }
    let mut child = tokio::process::Command::new(&config.program)
        .args(&config.args)
        .env_clear()
        .envs(HostConfig::environment())
        .current_dir(config.layout.server_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(false)
        .spawn()
        .map_err(|e| format!("The server could not be started ({}).", e.kind()))?;
    let pid = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .ok_or_else(|| "the server exited immediately".to_owned())?;
    if let Some(record) = PidRecord::for_pid(&SystemInspector, pid) {
        let _ = record.save(&config.layout.pid_path());
    }

    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("the server's pipes are unavailable".into());
    };

    // stderr -> rotating log, on a plain thread (blocking file I/O).
    if let Ok(fd) = stderr.into_owned_fd() {
        let mut file = std::fs::File::from(fd);
        std::thread::Builder::new()
            .name("offtray-server-stderr".into())
            .spawn(move || {
                let mut framer = offtray_ipc::LineFramer::new(16 * 1024);
                let mut buf = [0u8; 8192];
                loop {
                    let n = match file.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut lines = Vec::new();
                    framer.push(&buf[..n], &mut lines);
                    if let Ok(mut log) = log.lock() {
                        for f in lines {
                            let _ = match f {
                                Frame::Line(l) => log.write_line(&l),
                                Frame::Oversized => log.write_line(b"[line too long, dropped]"),
                                Frame::TruncatedAtEof => Ok(()),
                            };
                        }
                    }
                }
            })
            .map_err(|_| "could not start the log thread".to_owned())?;
    }

    // stdin writer.
    let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Outgoing>();
    tokio::spawn(async move {
        let mut writer = NdjsonWriter::new(stdin);
        while let Some(out) = writer_rx.recv().await {
            match out {
                Outgoing::Message(m) => {
                    if writer.send(&m).await.is_err() {
                        break;
                    }
                }
                Outgoing::Close => break,
            }
        }
        // Dropping the writer closes the server's stdin.
    });

    // stdout reader.
    let reader_tx = tx.clone();
    tokio::spawn(async move {
        let mut reader = NdjsonReader::new(stdout);
        while let Ok(Some(frame)) = reader.next_frame().await {
            let msg = match frame {
                Frame::Line(line) => match decode_line::<ServerToShell>(&line) {
                    Ok(Decoded::Message(message)) => Internal::Message {
                        generation,
                        message,
                    },
                    Ok(Decoded::Unknown(_)) => Internal::Anomaly { kind: "unknown" },
                    Err(DecodeError::Invalid { message_type })
                        if message_type.starts_with("secret.") =>
                    {
                        match request_id_of(&line) {
                            Some(id) => Internal::RejectSecret { generation, id },
                            None => Internal::Anomaly { kind: "invalid" },
                        }
                    }
                    Err(_) => Internal::Anomaly { kind: "invalid" },
                },
                Frame::Oversized => Internal::Anomaly { kind: "oversized" },
                Frame::TruncatedAtEof => Internal::Anomaly { kind: "invalid" },
            };
            if reader_tx.send(msg).is_err() {
                break;
            }
        }
    });

    // exit watcher.
    tokio::spawn(async move {
        let exit = match child.wait().await {
            Ok(status) => {
                use std::os::unix::process::ExitStatusExt as _;
                match (status.code(), status.signal()) {
                    (Some(code), _) => ProcessExit::Exited(code),
                    (None, Some(sig)) => ProcessExit::Signaled(sig),
                    (None, None) => ProcessExit::Exited(-1),
                }
            }
            Err(_) => ProcessExit::Exited(-1),
        };
        let _ = tx.send(Internal::Sup(Event::Exited { generation, exit }));
    });

    let data_dir = config
        .layout
        .server_dir()
        .to_str()
        .and_then(|s| NonEmptyString::new(s).ok())
        .ok_or_else(|| "the data folder path is not valid UTF-8".to_owned())?;
    let init = ShellToServer::Init(Init {
        protocol: PROTOCOL_VERSION,
        data_dir,
        web_root: NonEmptyString::new(config.web_root.clone()).map_err(|_| "webRoot".to_owned())?,
        database_key: keys.database,
        blob_key: keys.blob,
        bootstrap_secret: bootstrap.clone(),
        preferred_port,
        demo: config.demo,
    });
    writer_tx
        .send(Outgoing::Message(init))
        .map_err(|_| "the server closed its input".to_owned())?;

    Ok(Proc {
        pid,
        writer: writer_tx,
        bootstrap,
    })
}
