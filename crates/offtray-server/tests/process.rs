//! Process-level tests: the real `offtray-server` binary.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use common::Client;
use offtray_ipc::{Decoded, ServerToShell, decode_line};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

const BIN: &str = env!("CARGO_BIN_EXE_offtray-server");
const SECRET: &str = "process-test-bootstrap-secret-0123456789abcdefghijklmnop";

fn b64(k: &[u8; 32]) -> String {
    base64::engine::general_purpose::STANDARD.encode(k)
}

fn base_command(home: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("TMPDIR", home)
        .kill_on_drop(true);
    c
}

/// Collects a child's stderr.
fn drain(mut stderr: tokio::process::ChildStderr) -> Arc<Mutex<Vec<u8>>> {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let b = Arc::clone(&buf);
    tokio::spawn(async move {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            b.lock().unwrap().extend_from_slice(&chunk[..n]);
        }
    });
    buf
}

/// The desktop app's side of the pipe.
struct Shell {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// The app's Keychain (secret.* round trips).
    keychain: Arc<Mutex<HashMap<String, String>>>,
    /// Every raw stdout line.
    pub raw: Vec<String>,
    /// Answer secret requests with `ok: false`.
    refuse: bool,
}

#[derive(Debug, Clone)]
struct Init {
    data_dir: PathBuf,
    db: [u8; 32],
    blob: [u8; 32],
    port: u16,
}

impl Init {
    fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            db: common::random_key(),
            blob: common::random_key(),
            port: 0,
        }
    }

    fn line(&self) -> String {
        json!({
            "type": "init",
            "protocol": 1,
            "dataDir": self.data_dir,
            "webRoot": "embedded",
            "databaseKey": b64(&self.db),
            "blobKey": b64(&self.blob),
            "bootstrapSecret": SECRET,
            "preferredPort": self.port,
            "demo": false,
        })
        .to_string()
    }
}

impl Shell {
    fn spawn(home: &Path, keychain: Arc<Mutex<HashMap<String, String>>>) -> Self {
        let mut child = base_command(home)
            .arg("desktop-host")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let stderr = drain(child.stderr.take().unwrap());
        Self {
            child,
            stdin,
            lines,
            stderr,
            keychain,
            raw: Vec::new(),
            refuse: false,
        }
    }

    async fn send_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).await.unwrap();
        stdin.write_all(b"\n").await.unwrap();
        stdin.flush().await.unwrap();
    }

    /// The next protocol message (asserting the line is one).
    async fn next(&mut self, wait: Duration) -> Option<ServerToShell> {
        let line = tokio::time::timeout(wait, self.lines.next_line())
            .await
            .ok()?
            .ok()??;
        self.raw.push(line.clone());
        match decode_line::<ServerToShell>(line.as_bytes()) {
            Ok(Decoded::Message(m)) => Some(m),
            other => panic!("stdout carried a non-protocol line ({other:?})"),
        }
    }

    /// Answers `secret.*` until a message that is not a secret request.
    async fn until(&mut self, wait: Duration) -> Option<ServerToShell> {
        loop {
            let m = self.next(wait).await?;
            let (id, reply_value) = match &m {
                ServerToShell::SecretGet(g) => {
                    let v = self.keychain.lock().unwrap().get(g.key.as_str()).cloned();
                    (g.id.get(), v.map_or(Value::Null, Value::String))
                }
                ServerToShell::SecretSet(s) => {
                    self.keychain
                        .lock()
                        .unwrap()
                        .insert(s.key.as_str().to_owned(), s.value.as_str().to_owned());
                    (s.id.get(), Value::Null)
                }
                ServerToShell::SecretDelete(d) => {
                    self.keychain.lock().unwrap().remove(d.key.as_str());
                    (d.id.get(), Value::Null)
                }
                _ => return Some(m),
            };
            let reply = if self.refuse {
                json!({ "type": "secret.result", "id": id, "ok": false, "value": null })
            } else {
                json!({ "type": "secret.result", "id": id, "ok": true, "value": reply_value })
            };
            self.send_line(&reply.to_string()).await;
        }
    }

    async fn wait_exit(&mut self, wait: Duration) -> Option<i32> {
        tokio::time::timeout(wait, self.child.wait())
            .await
            .ok()
            .and_then(Result::ok)
            .map(|s| s.code().unwrap_or(-1))
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }
}

async fn ready(shell: &mut Shell) -> u16 {
    let started = std::time::Instant::now();
    match shell.until(Duration::from_secs(30)).await {
        Some(ServerToShell::Ready(r)) => {
            assert!(started.elapsed() < Duration::from_secs(30));
            assert_eq!(r.origin.as_str(), format!("http://127.0.0.1:{}", r.port));
            assert_eq!(r.protocol, 1);
            r.port
        }
        other => panic!("expected ready, got {other:?}\n{}", shell.stderr()),
    }
}

fn port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

#[tokio::test]
async fn desktop_host_handshake_secrets_and_shutdown() {
    let home = tempfile::tempdir().unwrap();
    let keychain = Arc::new(Mutex::new(HashMap::new()));
    let init = Init::new(home.path().join("server"));
    let mut shell = Shell::spawn(home.path(), Arc::clone(&keychain));
    shell.send_line(&init.line()).await;
    let port = ready(&mut shell).await;

    // The server secret went to the app's Keychain (round trip), not to disk.
    let stored = keychain
        .lock()
        .unwrap()
        .get("server/secret")
        .cloned()
        .unwrap();
    assert!(stored.len() >= 43);
    let mode = std::fs::metadata(home.path().join("server")).unwrap();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
        0o700
    );

    // HTTP: health, then the bootstrap exchange exactly as the app does it.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let c = Client::loopback(addr);
    let r = c.get("/healthz").await;
    assert_eq!(r.text(), r#"{"status":"ok"}"#);
    let r = c
        .post(
            "/api/v1/auth/desktop/exchange",
            &json!({ "bootstrapSecret": SECRET, "deviceName": "This Mac" }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["mode"], "desktop-host");

    // Activity and badge arrive as protocol messages.
    let mut saw_activity = false;
    let mut saw_badge = false;
    while let Some(m) = shell.until(Duration::from_secs(3)).await {
        match m {
            ServerToShell::Activity(_) => saw_activity = true,
            ServerToShell::Badge(b) => {
                saw_badge = true;
                assert_eq!(b.count, 0);
            }
            _ => {}
        }
        if saw_activity && saw_badge {
            break;
        }
    }
    assert!(saw_activity && saw_badge);

    // Shutdown: exits 0 promptly, port released.
    shell.send_line(r#"{"type":"shutdown"}"#).await;
    assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(0));
    assert!(port_free(port));
    // stdout carried protocol lines only (checked line by line in `next`).
    assert_ne!(shell.raw.len(), 0);
    let err = shell.stderr();
    for secret in [SECRET, &b64(&init.db), &b64(&init.blob), &stored] {
        assert!(!err.contains(secret), "a secret reached stderr");
    }

    // Second start: the stored server secret is read back, not replaced.
    let mut shell = Shell::spawn(home.path(), Arc::clone(&keychain));
    shell.send_line(&init.line()).await;
    let port = ready(&mut shell).await;
    assert_eq!(keychain.lock().unwrap().get("server/secret"), Some(&stored));
    assert!(shell.raw.iter().all(|l| !l.contains("secret.set")));
    // stdin EOF: exits 0, port released.
    drop(shell.stdin.take());
    assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(0));
    assert!(port_free(port));
}

#[tokio::test]
async fn desktop_host_fatal_errors() {
    let home = tempfile::tempdir().unwrap();
    let keychain = Arc::new(Mutex::new(HashMap::new()));

    // Malformed init.
    for bad in [
        "not json".to_owned(),
        r#"{"type":"shutdown"}"#.to_owned(),
        r#"{"type":"init","protocol":1}"#.to_owned(),
    ] {
        let mut shell = Shell::spawn(home.path(), Arc::clone(&keychain));
        shell.send_line(&bad).await;
        match shell.next(Duration::from_secs(10)).await {
            Some(ServerToShell::Fatal(f)) => assert_eq!(f.code.as_str(), "bad_init", "{bad}"),
            other => panic!("{bad}: {other:?}"),
        }
        assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(1));
    }
    // Valid shape, invalid values: equal keys; relative data directory.
    let mut same = Init::new(home.path().join("server"));
    same.blob = same.db;
    let mut relative = Init::new(PathBuf::from("relative/dir"));
    relative.port = 0;
    for init in [same, relative] {
        let mut shell = Shell::spawn(home.path(), Arc::clone(&keychain));
        shell.send_line(&init.line()).await;
        match shell.next(Duration::from_secs(10)).await {
            Some(ServerToShell::Fatal(f)) => assert_eq!(f.code.as_str(), "bad_init"),
            other => panic!("{other:?}"),
        }
        assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(1));
    }

    // A database created with one key, opened with another.
    let good = Init::new(home.path().join("server2"));
    let mut shell = Shell::spawn(home.path(), Arc::clone(&keychain));
    shell.send_line(&good.line()).await;
    ready(&mut shell).await;
    shell.send_line(r#"{"type":"shutdown"}"#).await;
    assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(0));
    let mut wrong = good.clone();
    wrong.db = common::random_key();
    let mut shell = Shell::spawn(home.path(), Arc::clone(&keychain));
    shell.send_line(&wrong.line()).await;
    match shell.until(Duration::from_secs(10)).await {
        Some(ServerToShell::Fatal(f)) => assert_eq!(f.code.as_str(), "database_key_rejected"),
        other => panic!("{other:?}"),
    }
    assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(1));

    // The app refuses the secret requests.
    let mut shell = Shell::spawn(home.path(), Arc::new(Mutex::new(HashMap::new())));
    shell.refuse = true;
    shell
        .send_line(&Init::new(home.path().join("server3")).line())
        .await;
    match shell.until(Duration::from_secs(40)).await {
        Some(ServerToShell::Fatal(f)) => assert_eq!(f.code.as_str(), "internal"),
        other => panic!("{other:?}"),
    }
    assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(1));
}

#[tokio::test]
async fn desktop_host_falls_back_to_a_free_port() {
    let home = tempfile::tempdir().unwrap();
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = busy.local_addr().unwrap().port();
    let mut init = Init::new(home.path().join("server"));
    init.port = taken;
    let mut shell = Shell::spawn(home.path(), Arc::new(Mutex::new(HashMap::new())));
    shell.send_line(&init.line()).await;
    let port = ready(&mut shell).await;
    assert_ne!(port, taken);
    drop(busy);
    shell.send_line(r#"{"type":"shutdown"}"#).await;
    assert_eq!(shell.wait_exit(Duration::from_secs(10)).await, Some(0));
}

/* ------------------------------------------------------------- headless */

fn run_cli(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = std::process::Command::new(BIN)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

struct Headless {
    child: Child,
    stderr: Arc<Mutex<Vec<u8>>>,
}

/// The code in `<data>/setup-code.txt` (`<label>: <code>` on the first line).
fn code_in_file(data: &Path, label: &str) -> Option<String> {
    let text = std::fs::read_to_string(data.join("setup-code.txt")).ok()?;
    let rest = text.split(&format!("{label}: ")).nth(1)?;
    // Only a complete line: the file may be read while it is being written.
    let (line, _) = rest.split_once('\n')?;
    Some(line.split_whitespace().next()?.to_owned())
}

impl Headless {
    async fn start(home: &Path, data: &Path, extra: &[&str]) -> (Self, u16, String) {
        let mut child = base_command(home)
            .arg("run")
            .arg("--data-dir")
            .arg(data)
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = drain(child.stderr.take().unwrap());
        let me = Self { child, stderr };
        let mut port = None;
        let mut code = String::new();
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let text = me.text();
            if port.is_none()
                && let Some(rest) = text.split("is running at http://127.0.0.1:").nth(1)
            {
                // Digits only: a build without the web UI appends a note
                // before the full stop.
                port = rest
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .ok();
            }
            // stderr is a pipe here, not a terminal: the code is in the
            // data directory's setup-code.txt (F-07), never in the output.
            if let Some(c) = code_in_file(data, "Owner setup code") {
                code = c;
            }
            if port.is_some()
                && (!code.is_empty() || text.contains("Owner setup") || text.contains("listening"))
            {
                // The file may be written a little after the port is
                // announced (more so on a busy machine): poll for it.
                for _ in 0..60 {
                    if !code.is_empty() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if let Some(c) = code_in_file(data, "Owner setup code") {
                        code = c;
                    }
                }
                break;
            }
        }
        let port = port.unwrap_or_else(|| panic!("no port:\n{}", me.text()));
        (me, port, code)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    /// Waits for `needle` in the output. Another thread reads the pipe, so
    /// text the server has already written may not be here yet.
    async fn wait_for_text(&self, needle: &str) -> bool {
        for _ in 0..100 {
            if self.text().contains(needle) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn terminate(&mut self) -> Option<i32> {
        let pid = self.child.id().unwrap();
        std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(15), self.child.wait())
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|s| s.code())
    }
}

fn init_args(data: &Path, demo: bool) -> Vec<String> {
    let mut a = vec![
        "init".to_owned(),
        "--data-dir".to_owned(),
        data.display().to_string(),
        "--key-files".to_owned(),
        "--listen".to_owned(),
        "127.0.0.1:0".to_owned(),
    ];
    if demo {
        a.push("--demo".to_owned());
    }
    a
}

#[tokio::test]
async fn headless_init_run_setup_code_and_sigterm() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let args = init_args(&data, false);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _, err) = run_cli(home.path(), &args);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("Next steps"));
    // Layout and modes.
    let mode = |p: &Path| {
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(p).unwrap().permissions())
            & 0o777
    };
    let keys = home.path().join("data.keys");
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&keys), 0o700);
    for f in [
        "database.key",
        "blob.key",
        "server-secret.key",
        "secret-store.key",
    ] {
        assert_eq!(mode(&keys.join(f)), 0o600, "{f}");
    }
    assert_eq!(mode(&data.join("offtray.toml")), 0o600);
    // Refuses to overwrite.
    let (code, _, err) = run_cli(home.path(), &args);
    assert_eq!(code, 1);
    assert!(err.contains("already exists"));

    // Non-loopback needs the explicit flag.
    let (code, _, err) = run_cli(
        home.path(),
        &[
            "run",
            "--data-dir",
            data.to_str().unwrap(),
            "--listen",
            "0.0.0.0:0",
        ],
    );
    assert_eq!(code, 1);
    assert!(err.contains("--allow-non-loopback"), "{err}");

    let (mut server, port, setup) = Headless::start(home.path(), &data, &[]).await;
    assert_eq!(setup.len(), 24, "{}", server.text());
    // F-07: stderr is not a terminal here, so the code is never printed:
    // it is in a 0600 file in the data directory, and the output says where.
    assert!(
        server.wait_for_text("setup-code.txt").await,
        "{}",
        server.text()
    );
    assert!(!server.text().contains(&setup), "the code reached stderr");
    let file = data.join("setup-code.txt");
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut c = Client::loopback(addr);
    assert_eq!(c.get("/api/v1/meta").await.json()["setup"], "needs_owner");
    let r = c.enroll(&setup, "Laptop").await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(c.get("/api/v1/meta").await.json()["setup"], "ready");
    assert!(!file.exists(), "the code file is deleted once owned");
    assert_eq!(c.enroll(&setup, "Again").await.status, 409);

    // `setup-code` on an owned server prints a pairing code (console recovery),
    // while the server runs (the store is shared between processes).
    let (code, _, err) = run_cli(
        home.path(),
        &["setup-code", "--data-dir", data.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{err}");
    let pairing = code_in_file(&data, "Pairing code").unwrap();
    assert!(!err.contains(&pairing), "not printed without a terminal");
    let mut phone = Client::loopback(addr);
    assert_eq!(phone.enroll(&pairing, "Phone").await.status, 200);
    assert!(!file.exists(), "deleted once used");

    // doctor: a clean report with no key material.
    let (code, _, report) = run_cli(
        home.path(),
        &["doctor", "--data-dir", data.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{report}");
    assert!(
        report.contains("database opens and is encrypted"),
        "{report}"
    );
    for f in ["database.key", "blob.key", "server-secret.key"] {
        let k = std::fs::read(keys.join(f)).unwrap();
        let hex = k.iter().fold(String::new(), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        });
        assert!(!report.contains(&hex));
        assert!(!report.contains(&base64::engine::general_purpose::STANDARD.encode(&k)));
    }

    // backup while running.
    let out = home.path().join("backup");
    let (code, _, err) = run_cli(
        home.path(),
        &[
            "backup",
            "--data-dir",
            data.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.join("mail.db").exists());
    // The summary says what is NOT in the backup and pluralises correctly.
    assert!(err.contains("NOT included"), "{err}");
    assert!(err.contains("the keys"));
    assert!(!err.contains(" 1 files"));
    // doctor checks the backup without changing it.
    let before: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    let (code, _, report) = run_cli(
        home.path(),
        &[
            "doctor",
            "--data-dir",
            data.to_str().unwrap(),
            "--backup",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{report}");
    assert!(
        report.contains("the backup opens with this installation's keys"),
        "{report}"
    );
    assert!(report.contains("backup integrity check passed"), "{report}");
    let after: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(before, after, "doctor left the backup as it was");

    // SIGTERM: clean exit, port released, nothing secret on stderr.
    assert_eq!(server.terminate().await, Some(0));
    assert!(port_free(port));
    assert!(server.wait_for_text("Stopped.").await, "{}", server.text());
    let text = server.text();
    let cookie = c.cookie.clone().unwrap();
    assert!(!text.contains(cookie.split_once('=').unwrap().1));
    assert!(!text.contains(c.csrf.as_deref().unwrap()));
}

#[tokio::test]
async fn help_and_version() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, _) = run_cli(home.path(), &["--help"]);
    assert_eq!(code, 0);
    for cmd in ["init", "run", "setup-code", "doctor", "backup", "version"] {
        assert!(out.contains(cmd), "{cmd}");
    }
    for cmd in ["init", "run", "setup-code", "doctor", "backup", "version"] {
        let (code, out, _) = run_cli(home.path(), &[cmd, "--help"]);
        assert_eq!(code, 0, "{cmd}");
        assert!(
            out.contains(&format!("offtray-server {cmd}")),
            "{cmd}: {out}"
        );
    }
    let (code, out, _) = run_cli(home.path(), &["version"]);
    assert_eq!(code, 0);
    assert!(out.starts_with(concat!(
        "offtray-server ",
        env!("CARGO_PKG_VERSION"),
        " (API v1"
    )));
    let (code, _, err) = run_cli(home.path(), &["frobnicate"]);
    assert_eq!(code, 2);
    assert!(err.contains("unknown command"));
}

/// The real engine and the mock provider through the real binary: demo
/// accounts, enrolment, reading, Done and undo, sending, events.
#[tokio::test]
async fn demo_mode_end_to_end_with_the_real_engine() {
    if !cfg!(feature = "engine") {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let args = init_args(&data, true);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    assert_eq!(run_cli(home.path(), &args).0, 0);
    let (mut server, port, setup) = Headless::start(home.path(), &data, &[]).await;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut c = Client::loopback(addr);
    let r = c.enroll(&setup, "Smoke").await;
    assert_eq!(r.status, 200, "{}", r.text());
    let mut events = c.events().await;
    assert_eq!(
        events.next_event(Duration::from_secs(5)).await.unwrap()["type"],
        "hello"
    );

    // Two demo accounts, synced from the mock provider.
    let accounts = c.get("/api/v1/accounts").await.json();
    let accounts = accounts["items"].as_array().unwrap().clone();
    assert_eq!(accounts.len(), 2, "{accounts:?}");
    let mut page = Value::Null;
    for _ in 0..100 {
        page = c
            .get("/api/v1/conversations?view=inbox&limit=10")
            .await
            .json();
        if page["items"].as_array().is_some_and(|i| !i.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let conv = page["items"][0].clone();
    assert!(conv["id"].is_string(), "{page}");

    // Open a conversation and a body.
    let detail = c
        .get(&format!(
            "/api/v1/conversations/{}",
            conv["id"].as_str().unwrap()
        ))
        .await;
    assert_eq!(detail.status, 200);
    let message_id = detail.json()["messages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = c.get(&format!("/api/v1/messages/{message_id}/body")).await;
    assert_eq!(body.status, 200, "{}", body.text());

    // Done, then undo.
    let op = "op_smoke-done-0001";
    let r = c
        .post(
            "/api/v1/actions",
            &json!({ "operationId": op, "type": "done", "conversationIds": [conv["id"]] }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(r.json()["undoable"].as_bool().unwrap());
    let r = c
        .send(&c.req("POST", &format!("/api/v1/actions/{op}/undo")))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());

    // Send a message (no Undo Send wait), to the mock's sent log.
    let r = c
        .send(
            &c.req("PATCH", "/api/v1/preferences")
                .json(&json!({ "undoSendSeconds": 0 })),
        )
        .await;
    assert_eq!(r.status, 200);
    let account_id = accounts[0]["id"].as_str().unwrap();
    let draft = c
        .post(
            "/api/v1/drafts",
            &json!({ "accountId": account_id, "kind": "new" }),
        )
        .await;
    assert_eq!(draft.status, 200, "{}", draft.text());
    let draft = draft.json();
    let r = c
        .send(
            &c.req(
                "PUT",
                &format!("/api/v1/drafts/{}", draft["id"].as_str().unwrap()),
            )
            .json(&json!({
                "expectedRevision": draft["revision"],
                "content": {
                    "identityId": draft["identityId"],
                    "to": [{ "name": null, "address": "recipient@example.org" }],
                    "cc": [], "bcc": [],
                    "subject": "Synthetic smoke test",
                    "bodyText": "Hello from the smoke test.",
                    "bodyHtml": null,
                },
            })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let revision = r.json()["revision"].clone();
    let r = c
        .post(
            &format!("/api/v1/drafts/{}/send", draft["id"].as_str().unwrap()),
            &json!({ "idempotencyKey": "op_smoke-send-0001", "expectedRevision": revision }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let outbox_id = r.json()["id"].as_str().unwrap().to_owned();
    // The engine reports the job on the event stream; a sent job leaves the
    // default outbox listing.
    let mut kinds = std::collections::BTreeSet::new();
    let mut sent = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !sent && tokio::time::Instant::now() < deadline {
        let Some(ev) = events.next_event(Duration::from_secs(1)).await else {
            continue;
        };
        kinds.insert(ev["type"].as_str().unwrap().to_owned());
        if ev["type"] == "outbox" && ev["item"]["id"] == outbox_id.as_str() {
            sent = ev["item"]["status"] == "sent";
        }
    }
    assert!(sent, "{kinds:?}\n{}", server.text());
    let list = c.get("/api/v1/outbox").await.json();
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["id"] != outbox_id.as_str()),
        "{list}"
    );
    assert!(kinds.contains("changed"), "{kinds:?}");
    assert_eq!(server.terminate().await, Some(0));
    assert!(port_free(port));
}

/// CPU time of a process in milliseconds (`ps -o time`, 10 ms resolution).
fn cpu_ms(pid: u32) -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let t = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    // [[dd-]hh:]mm:ss.cc
    let (rest, frac) = t.split_once('.').unwrap_or((&t, "0"));
    let mut secs = 0u64;
    for part in rest.split([':', '-']) {
        secs = secs * 60 + part.parse::<u64>().unwrap_or(0);
    }
    secs * 1000 + frac.parse::<u64>().unwrap_or(0) * 10
}

/// Prints the measured numbers (the point of the footprint test).
#[allow(clippy::print_stderr)]
fn report_footprint(line: &str) {
    eprintln!("{line}");
}

/// Footprint regression guard (ignored by default: run it on a release
/// build, see the README). The real server in demo mode, both accounts
/// synced and one event stream open, stays idle for 60 seconds: CPU time
/// grows by at most a few milliseconds and the engine logs no activity at
/// all (debug level) beyond the documented event-stream keep-alive.
///
/// `cargo test --release -p offtray-server --test process -- --ignored --nocapture idle_footprint`
#[tokio::test]
#[ignore = "takes over a minute; run on a release build (see README)"]
async fn idle_footprint() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let args = init_args(&data, true);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    assert_eq!(run_cli(home.path(), &args).0, 0);
    let (mut server, port, setup) = Headless::start(home.path(), &data, &["--log", "debug"]).await;
    let pid = server.child.id().unwrap();
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut c = Client::loopback(addr);
    assert_eq!(c.enroll(&setup, "Footprint").await.status, 200);
    // Wait for the initial sync, the history backfill and the body prefetch.
    for _ in 0..600 {
        let accounts = c.get("/api/v1/accounts").await.json();
        let items = accounts["items"].as_array().cloned().unwrap_or_default();
        if items.len() == 2
            && items
                .iter()
                .all(|a| a["sync"]["phase"] == "idle" && a["sync"]["coverage"]["complete"] == true)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut events = c.events().await;
    assert_eq!(events.status, 200);
    // Let the prefetch and the provider's debounced snapshot finish.
    tokio::time::sleep(Duration::from_secs(10)).await;
    let log_before = server.text().len();
    let cpu_before = cpu_ms(pid);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let cpu_after = cpu_ms(pid);
    let window = server.text()[log_before..].to_owned();
    let activity: Vec<&str> = window
        .lines()
        .filter(|l| l.contains("offtray_engine") || l.contains("offtray_provider"))
        .collect();
    let grew = cpu_after.saturating_sub(cpu_before);
    report_footprint(&format!(
        "idle footprint: cpu {cpu_before} ms -> {cpu_after} ms (+{grew} ms over 60 s); engine/provider log lines in the window: {}",
        activity.len()
    ));
    assert!(
        activity.is_empty(),
        "activity while idle:\n{}",
        activity.join("\n")
    );
    assert!(grew <= 20, "CPU time grew by {grew} ms while idle");
    // The keep-alive comment is the only traffic on the stream (every 50 s).
    drop(events.next_event(Duration::from_millis(10)).await);
    assert_eq!(server.terminate().await, Some(0));
}
