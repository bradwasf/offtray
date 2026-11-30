//! Stand-in for `offtray-server`, for developing and testing the desktop app
//! before the real server exists. Standard library plus this crate and
//! `serde_json`; no async runtime, no TLS.
//!
//! ```text
//! stub-server desktop-host [test flags]   # stdio protocol, as the app runs it
//! stub-server run [--port N] [--setup needs_owner|ready] [--passkeys]
//!                                         # headless: loopback HTTP only, for client mode
//! ```
//!
//! `desktop-host` speaks the protocol exactly: reads `init`, binds
//! `127.0.0.1` (preferred port, else a free one), replies `ready`, exercises
//! `secret.set/get/delete` (and one invalid key, which must be answered with
//! `ok: false`), sends `badge` and `notify`, sends one unknown message type,
//! and exits on `shutdown` or stdin EOF. HTTP: `GET /healthz`,
//! `GET /api/v1/meta`, `POST /api/v1/auth/desktop/exchange` (single-use
//! bootstrap secret, `Set-Cookie`), `GET /api/v1/auth/session`, a `Host`
//! check, and a test page that exercises the bridge and the navigation and
//! request policies against a second loopback origin that counts every hit.
//!
//! Secrets (keys, bootstrap secret, cookies, secret values) are never
//! written to stderr.
//!
//! Test-only flags (the app itself passes only `desktop-host`):
//! `--fatal=<code>`, `--no-ready`, `--exit-after-ready=<ms>`,
//! `--protocol-noise`, `--strict-port`, `--ignore-shutdown`,
//! `--port-file=<path>` (writes the bound port, for orphan tests).
#![allow(clippy::too_many_lines)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use offtray_ipc::{
    Badge, Decoded, FatalCode, Frame, LineFramer, NotifyBody, NotifyTitle, PROTOCOL_VERSION, Ready,
    RequestId, SecretDelete, SecretGet, SecretKey, SecretSet, SecretValue, ServerToShell,
    ShellToServer, UrlString, decode_line, encode_line,
};
use serde_json::{Value, json};

const STUB_VERSION: &str = "0.0.0-stub";
const SESSION_COOKIE: &str = "offtray_session";
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

// ------------------------------------------------------------------- output

fn log(message: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let _ = writeln!(std::io::stderr(), "[stub {secs}] {message}");
}

static STDOUT: Mutex<()> = Mutex::new(());

fn send_raw(line: &[u8]) {
    let _guard = STDOUT.lock();
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(line);
    let _ = out.flush();
}

fn send(message: &ServerToShell) {
    match encode_line(message) {
        Ok(line) => send_raw(&line),
        Err(e) => log(&format!("ipc: encode failed: {e}")),
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut buf);
    }
    buf
}

fn token(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    bytes
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(b & 63)]))
        .collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// -------------------------------------------------------------------- state

#[derive(Default)]
struct Flags {
    mode: String,
    values: HashMap<String, String>,
}

impl Flags {
    fn parse() -> Self {
        let mut args = std::env::args().skip(1);
        let mode = args.next().unwrap_or_default();
        let mut values = HashMap::new();
        let mut pending: Option<String> = None;
        for a in args {
            if let Some(key) = pending.take() {
                values.insert(key, a);
                continue;
            }
            let Some(rest) = a.strip_prefix("--") else {
                continue;
            };
            match rest.split_once('=') {
                Some((k, v)) => {
                    values.insert(k.to_owned(), v.to_owned());
                }
                None if matches!(rest, "port" | "setup") => pending = Some(rest.to_owned()),
                None => {
                    values.insert(rest.to_owned(), String::new());
                }
            }
        }
        Self { mode, values }
    }
    fn has(&self, k: &str) -> bool {
        self.values.contains_key(k)
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.values.get(k).map(String::as_str)
    }
}

struct Session {
    id: String,
    device_name: String,
    csrf: String,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
struct State {
    headless: bool,
    setup_ready: bool,
    passkeys: bool,
    demo: bool,
    port: u16,
    foreign_origin: String,
    bootstrap: Option<Vec<u8>>,
    bootstrap_consumed: bool,
    sessions: HashMap<String, Session>,
    init_summary: Value,
    selftest: Value,
    foreign_hits: u64,
    unknown_from_shell: u64,
    report: Value,
}

fn flags() -> &'static Flags {
    static FLAGS: OnceLock<Flags> = OnceLock::new();
    FLAGS.get_or_init(Flags::parse)
}

type Shared = Arc<Mutex<State>>;

fn with_state<T>(state: &Shared, f: impl FnOnce(&mut State) -> T) -> T {
    match state.lock() {
        Ok(mut s) => f(&mut s),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}

// ---------------------------------------------------------------- secrets

type Pending = Arc<Mutex<HashMap<i64, mpsc::Sender<(bool, Option<String>)>>>>;

fn pending_requests() -> &'static Pending {
    static PENDING: OnceLock<Pending> = OnceLock::new();
    PENDING.get_or_init(Pending::default)
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> RequestId {
    let id = i64::try_from(NEXT_ID.fetch_add(1, Ordering::Relaxed)).unwrap_or(1);
    RequestId::new(id).unwrap_or_else(|_| RequestId::new(1).unwrap_or_else(|_| unreachable!()))
}

fn await_reply(id: i64) -> Option<(bool, Option<String>)> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut p) = pending_requests().lock() {
        p.insert(id, tx);
    }
    let reply = rx.recv_timeout(Duration::from_millis(2000)).ok();
    if let Ok(mut p) = pending_requests().lock() {
        p.remove(&id);
    }
    reply
}

fn secret_selftest(state: &Shared) {
    let Ok(key) = SecretKey::new(format!(
        "stub/selftest-{}",
        token(&random_bytes::<6>()).to_lowercase().replace('_', "-")
    )) else {
        return;
    };
    let value = token(&random_bytes::<24>());
    let mut steps = serde_json::Map::new();

    let id = next_id();
    if let Ok(v) = SecretValue::new(value.clone()) {
        send(&ServerToShell::SecretSet(SecretSet {
            id,
            key: key.clone(),
            value: v,
        }));
    }
    steps.insert(
        "set".into(),
        json!(await_reply(id.get()).is_some_and(|(ok, _)| ok)),
    );

    let id = next_id();
    send(&ServerToShell::SecretGet(SecretGet {
        id,
        key: key.clone(),
    }));
    let got = await_reply(id.get());
    steps.insert(
        "getMatches".into(),
        json!(got.is_some_and(|(ok, v)| ok && v.as_deref() == Some(value.as_str()))),
    );

    let id = next_id();
    send(&ServerToShell::SecretDelete(SecretDelete {
        id,
        key: key.clone(),
    }));
    steps.insert(
        "delete".into(),
        json!(await_reply(id.get()).is_some_and(|(ok, _)| ok)),
    );

    let id = next_id();
    send(&ServerToShell::SecretGet(SecretGet { id, key }));
    steps.insert(
        "getAfterDelete".into(),
        json!(await_reply(id.get()).is_some_and(|(ok, v)| ok && v.is_none())),
    );

    // A request with an invalid key cannot be built with the typed API: write
    // it raw. The shell must answer `ok: false` and touch nothing.
    let id = next_id().get();
    send_raw(
        format!("{{\"type\":\"secret.get\",\"id\":{id},\"key\":\"Bad Key/../x\"}}\n").as_bytes(),
    );
    let invalid = await_reply(id);
    let secrets_ok = steps.values().all(|v| v.as_bool() == Some(true));
    let invalid_ok = matches!(invalid, Some((false, None)));
    log(&format!(
        "selftest: secrets={} invalidKeyRejected={}",
        if secrets_ok { "ok" } else { "failed" },
        if invalid_ok { "ok" } else { "failed" }
    ));
    with_state(state, |s| {
        s.selftest = json!({
            "secrets": if secrets_ok { "ok" } else { "failed" },
            "secretSteps": Value::Object(steps),
            "invalidKeyRejected": if invalid_ok { "ok" } else if invalid.is_none() { "no-reply" } else { "failed" },
        });
    });
}

// -------------------------------------------------------------- stdio loop

fn base64_bytes(s: &str) -> usize {
    let body = s.trim_end_matches('=');
    body.len() * 3 / 4
}

fn on_init(state: &Shared, init: &offtray_ipc::Init) {
    let data_dir_mode = std::fs::metadata(init.data_dir.as_str()).map_or_else(
        |_| "missing".to_owned(),
        |m| {
            use std::os::unix::fs::PermissionsExt;
            format!("{:o}", m.permissions().mode() & 0o777)
        },
    );
    let mut env_keys: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    env_keys.sort();
    let summary = json!({
        "dataDirMode": data_dir_mode,
        "webRoot": init.web_root.as_str(),
        "preferredPort": init.preferred_port,
        "demo": init.demo,
        "databaseKeyBytes": base64_bytes(init.database_key.as_str()),
        "blobKeyBytes": base64_bytes(init.blob_key.as_str()),
        "keysDistinct": init.database_key != init.blob_key,
        "bootstrapSecretLength": init.bootstrap_secret.as_str().len(),
        "argv": std::env::args().skip(1).collect::<Vec<_>>(),
        "envKeys": env_keys,
    });
    with_state(state, |s| {
        s.bootstrap = Some(init.bootstrap_secret.as_str().as_bytes().to_vec());
        s.demo = init.demo;
        s.init_summary = summary;
        s.setup_ready = true;
    });
    log(&format!(
        "ipc: init ok (preferredPort={}, demo={})",
        init.preferred_port, init.demo
    ));

    let f = flags();
    if let Some(code) = f.get("fatal") {
        let code = [
            FatalCode::BadInit,
            FatalCode::DatabaseKeyRejected,
            FatalCode::MigrationFailed,
            FatalCode::PortUnavailable,
            FatalCode::Internal,
        ]
        .into_iter()
        .find(|c| c.as_str() == code)
        .unwrap_or(FatalCode::Internal);
        send(&ServerToShell::Fatal(offtray_ipc::Fatal {
            code,
            message: "Stub configured to fail.".into(),
        }));
        std::thread::sleep(Duration::from_millis(30));
        std::process::exit(1);
    }
    if f.has("protocol-noise") {
        send_raw(b"this is not json\n");
        send_raw(b"{\"type\":\"badge\",\"count\":-1}\n");
        send_raw(b"{\"type\":\"stub.unknown\",\"payload\":1}\n");
        let mut huge = b"{\"type\":\"notify\",\"title\":\"".to_vec();
        huge.extend(std::iter::repeat_n(b'x', 600 * 1024));
        huge.extend_from_slice(b"\"}\n");
        send_raw(&huge);
    }

    let Ok(listener) = bind(init.preferred_port, f.has("strict-port")) else {
        send(&ServerToShell::Fatal(offtray_ipc::Fatal {
            code: FatalCode::PortUnavailable,
            message: "The preferred port is not available.".into(),
        }));
        std::thread::sleep(Duration::from_millis(30));
        std::process::exit(1);
    };
    start_http(state, listener);

    let port = with_state(state, |s| s.port);
    if let Some(path) = f.get("port-file") {
        let _ = std::fs::write(path, port.to_string());
    }
    if f.has("no-ready") {
        log("ipc: not sending ready (--no-ready)");
        return;
    }
    let Ok(origin) = UrlString::new(format!("http://127.0.0.1:{port}")) else {
        return;
    };
    send(&ServerToShell::Ready(Ready {
        protocol: PROTOCOL_VERSION,
        port,
        origin,
        server_version: STUB_VERSION.into(),
    }));
    send_raw(b"{\"type\":\"stub.hello\"}\n");
    let st = state.clone();
    std::thread::spawn(move || {
        secret_selftest(&st);
        send(&ServerToShell::Badge(Badge { count: 3 }));
        if let (Ok(title), Ok(body)) = (NotifyTitle::new("Stub server ready"), NotifyBody::new(""))
        {
            send(&ServerToShell::Notify(offtray_ipc::Notify { title, body }));
        }
    });
    if let Some(ms) = f.get("exit-after-ready") {
        let ms = ms.parse().unwrap_or(0);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            log("exiting on purpose (--exit-after-ready)");
            std::process::exit(3);
        });
    }
}

fn bind(preferred: u16, strict: bool) -> Result<TcpListener, ()> {
    match TcpListener::bind(("127.0.0.1", preferred)) {
        Ok(l) => Ok(l),
        Err(_) if preferred != 0 && !strict => {
            log("http: preferred port busy, using a free port");
            TcpListener::bind(("127.0.0.1", 0)).map_err(|_| ())
        }
        Err(_) => Err(()),
    }
}

fn shutdown(reason: &str) -> ! {
    log(&format!("shutting down ({reason})"));
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}

fn desktop_host() {
    let state: Shared = Arc::default();
    let f = flags();
    let mut framer = LineFramer::default();
    let mut stdin = std::io::stdin().lock();
    let mut initialized = false;
    loop {
        let buf = match stdin.fill_buf() {
            Ok([]) | Err(_) => {
                if f.has("ignore-shutdown") {
                    log("ipc: stdin EOF ignored (--ignore-shutdown)");
                    loop {
                        std::thread::park();
                    }
                }
                shutdown("stdin EOF");
            }
            Ok(b) => b.to_vec(),
        };
        stdin.consume(buf.len());
        let mut decoded = Vec::new();
        framer.push(&buf, &mut decoded);
        for frame in decoded {
            let Frame::Line(line) = frame else {
                log("ipc: oversized line from shell discarded");
                continue;
            };
            match decode_line::<ShellToServer>(&line) {
                Ok(Decoded::Message(ShellToServer::Init(init))) => {
                    if initialized {
                        log("ipc: duplicate init ignored");
                    } else {
                        initialized = true;
                        on_init(&state, &init);
                    }
                }
                Ok(Decoded::Message(ShellToServer::SecretResult(r))) => {
                    let tx = pending_requests()
                        .lock()
                        .ok()
                        .and_then(|mut p| p.remove(&r.id.get()));
                    if let Some(tx) = tx {
                        let _ = tx.send((r.ok, r.value.as_ref().map(|v| v.expose().to_owned())));
                    }
                }
                Ok(Decoded::Message(ShellToServer::Shutdown)) => {
                    if f.has("ignore-shutdown") {
                        log("ipc: shutdown ignored (--ignore-shutdown)");
                    } else {
                        shutdown("shutdown message");
                    }
                }
                Ok(Decoded::Unknown(t)) => {
                    with_state(&state, |s| s.unknown_from_shell += 1);
                    log(&format!(
                        "ipc: unknown message type `{}` ignored",
                        t.as_str()
                    ));
                }
                Err(offtray_ipc::DecodeError::Invalid {
                    message_type: "init",
                }) if !initialized => {
                    send(&ServerToShell::Fatal(offtray_ipc::Fatal {
                        code: FatalCode::BadInit,
                        message: "Invalid init message.".into(),
                    }));
                    std::thread::sleep(Duration::from_millis(30));
                    std::process::exit(2);
                }
                Err(e) => log(&format!("ipc: dropped line from shell ({})", e.kind())),
            }
        }
    }
}

fn headless() {
    let f = flags();
    let state: Shared = Arc::default();
    with_state(&state, |s| {
        s.headless = true;
        s.setup_ready = f.get("setup") == Some("ready");
        s.passkeys = f.has("passkeys");
    });
    let port = f.get("port").and_then(|p| p.parse().ok()).unwrap_or(0);
    let Ok(listener) = bind(port, true) else {
        log("http: cannot bind");
        std::process::exit(1);
    };
    start_http(&state, listener);
    let port = with_state(&state, |s| s.port);
    log(&format!("listening on http://127.0.0.1:{port}"));
    if let Some(path) = f.get("port-file") {
        let _ = std::fs::write(path, port.to_string());
    }
    loop {
        std::thread::park();
    }
}

fn main() {
    match flags().mode.as_str() {
        "desktop-host" => {
            log(&format!(
                "started (pid {}), waiting for init",
                std::process::id()
            ));
            desktop_host();
        }
        "run" => headless(),
        _ => {
            log("usage: stub-server desktop-host | run [--port N] [--setup needs_owner|ready]");
            std::process::exit(64);
        }
    }
}

// --------------------------------------------------------------------- HTTP

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let path = first.next()?.to_owned();
    let mut headers = HashMap::new();
    for l in lines {
        let (k, v) = l.split_once(':')?;
        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

struct Response {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Response {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            headers: vec![
                ("content-type", "application/json".into()),
                ("cache-control", "no-store".into()),
            ],
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }
    fn page(content_type: &str, csp: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: vec![
                ("content-type", content_type.into()),
                ("content-security-policy", csp.into()),
                ("x-content-type-options", "nosniff".into()),
                ("cache-control", "no-store".into()),
            ],
            body: body.into(),
        }
    }
}

fn write_response(stream: &mut TcpStream, r: &Response) {
    let reason = match r.status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        421 => "Misdirected Request",
        _ => "Status",
    };
    let mut out = format!("HTTP/1.1 {} {reason}\r\n", r.status);
    for (k, v) in &r.headers {
        let _ = write!(out, "{k}: {v}\r\n");
    }
    let _ = write!(
        out,
        "content-length: {}\r\nconnection: close\r\n\r\n",
        r.body.len()
    );
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&r.body);
    let _ = stream.flush();
}

fn start_http(state: &Shared, listener: TcpListener) {
    let port = listener.local_addr().map_or(0, |a| a.port());
    let foreign = TcpListener::bind(("127.0.0.1", 0)).ok();
    let foreign_port = foreign
        .as_ref()
        .and_then(|l| l.local_addr().ok())
        .map_or(0, |a| a.port());
    with_state(state, |s| {
        s.port = port;
        s.foreign_origin = format!("http://127.0.0.1:{foreign_port}");
    });
    log(&format!("http: listening on http://127.0.0.1:{port}"));
    let st = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let st = st.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                if let Some(req) = read_request(&mut stream) {
                    let resp = handle(&st, &req);
                    write_response(&mut stream, &resp);
                }
            });
        }
    });
    if let Some(foreign) = foreign {
        let st = state.clone();
        std::thread::spawn(move || {
            for mut stream in foreign.incoming().flatten() {
                // A second loopback origin: any hit here means a shell layer failed.
                with_state(&st, |s| s.foreign_hits += 1);
                let method = read_request(&mut stream).map(|r| r.method);
                log(&format!(
                    "foreign: hit ({})",
                    method.as_deref().unwrap_or("?")
                ));
                write_response(
                    &mut stream,
                    &Response::page(
                        "text/html",
                        "default-src 'none'",
                        "<!doctype html><title>foreign</title><p>foreign origin</p>",
                    ),
                );
            }
        });
    }
}

fn cookie<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers.get("cookie")?.split(';').find_map(|part| {
        let (k, v) = part.split_once('=')?;
        (k.trim() == name).then(|| v.trim())
    })
}

fn session_info(s: &Session, demo: bool, headless: bool) -> Value {
    json!({
        "sessionId": s.id,
        "deviceName": s.device_name,
        "kind": if headless { "browser" } else { "desktop" },
        "csrfToken": s.csrf,
        "expiresAt": "2099-01-01T00:00:00.000Z",
        "serverVersion": STUB_VERSION,
        "apiVersion": "v1",
        "mode": if headless { "headless" } else { "desktop-host" },
        "demo": demo,
    })
}

fn handle(state: &Shared, req: &Request) -> Response {
    let (port, headless) = with_state(state, |s| (s.port, s.headless));
    let host = req.headers.get("host").map_or("", String::as_str);
    let host_ok =
        host == format!("127.0.0.1:{port}") || (headless && host == format!("localhost:{port}"));
    if !host_ok {
        return Response::json(421, &json!({ "error": "misdirected_request" }));
    }
    let origin = format!("http://{host}");
    let path = req.path.split('?').next().unwrap_or("");
    let route = format!("{} {path}", req.method);

    match route.as_str() {
        "GET /healthz" => return Response::json(200, &json!({ "status": "ok" })),
        "GET /api/v1/meta" => {
            let (ready, passkeys) = with_state(state, |s| (s.setup_ready, s.passkeys));
            return Response::json(
                200,
                &json!({
                    "product": "offtray",
                    "apiVersion": "v1",
                    "serverVersion": STUB_VERSION,
                    "mode": if headless { "headless" } else { "desktop-host" },
                    "setup": if ready { "ready" } else { "needs_owner" },
                    "auth": { "passkeys": passkeys, "enrollmentCode": true, "recoveryCode": ready },
                }),
            );
        }
        "POST /api/v1/auth/desktop/exchange" => return exchange(state, req, &origin, headless),
        "GET /api/v1/auth/session" => {
            return with_state(state, |s| {
                match cookie(req, SESSION_COOKIE).and_then(|t| s.sessions.get(t)) {
                    Some(session) => {
                        Response::json(200, &session_info(session, s.demo, s.headless))
                    }
                    None => Response::json(401, &json!({ "error": "unauthorized" })),
                }
            });
        }
        "GET /__stub/foreign-hits" => {
            return Response::json(
                200,
                &json!({ "hits": with_state(state, |s| s.foreign_hits) }),
            );
        }
        "POST /__stub/report" => {
            let value: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            with_state(state, |s| s.report = value);
            return Response::json(200, &json!({ "ok": true }));
        }
        "GET /__stub/report" => {
            return Response::json(200, &with_state(state, |s| s.report.clone()));
        }
        _ => {}
    }

    if path.starts_with("/api/v1/") {
        let authed = with_state(state, |s| {
            cookie(req, SESSION_COOKIE).is_some_and(|t| s.sessions.contains_key(t))
        });
        if !authed {
            return Response::json(401, &json!({ "error": "unauthorized" }));
        }
        return match route.as_str() {
            "GET /api/v1/stub/selftest" => with_state(state, |s| {
                Response::json(
                    200,
                    &json!({
                        "selftest": s.selftest,
                        "init": s.init_summary,
                        "sandbox": sandbox_probe(),
                        "unknownFromShell": s.unknown_from_shell,
                    }),
                )
            }),
            "GET /api/v1/stub/attachment" => Response {
                status: 200,
                headers: vec![
                    ("content-type", "text/plain; charset=utf-8".into()),
                    (
                        "content-disposition",
                        "attachment; filename=\"example-attachment.txt\"".into(),
                    ),
                    ("x-content-type-options", "nosniff".into()),
                    ("cache-control", "no-store".into()),
                ],
                body: b"Synthetic attachment from the stub server.\n".to_vec(),
            },
            _ => Response::json(404, &json!({ "error": "not_found" })),
        };
    }

    let foreign = with_state(state, |s| s.foreign_origin.clone());
    // The foreign origin is allowed by this CSP ON PURPOSE: the smoke test
    // must prove that the shell's own layers (navigation policy, content
    // rules) block it, not the page's CSP.
    let csp = format!(
        "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self'; img-src 'self' data: blob: {foreign}; connect-src 'self' {foreign}; frame-src 'self' {foreign}; form-action 'self' {foreign}; base-uri 'none'; object-src 'none'"
    );
    match route.as_str() {
        "GET /" | "GET /index.html" => {
            if headless {
                Response::page("text/html; charset=utf-8", &csp, headless_page())
            } else {
                Response::page("text/html; charset=utf-8", &csp, index_html(&foreign))
            }
        }
        "GET /app.css" => Response::page("text/css", &csp, APP_CSS),
        "GET /app.js" => Response::page("text/javascript", &csp, APP_JS),
        "GET /frame.html" => Response::page("text/html; charset=utf-8", &csp, FRAME_HTML),
        "GET /frame.js" => Response::page("text/javascript", &csp, FRAME_JS),
        "GET /favicon.ico" => Response {
            status: 204,
            headers: vec![],
            body: vec![],
        },
        _ => Response::json(404, &json!({ "error": "not_found" })),
    }
}

fn exchange(state: &Shared, req: &Request, origin: &str, headless: bool) -> Response {
    if headless {
        return Response::json(401, &json!({ "error": "unauthorized" }));
    }
    if req.headers.get("origin").is_some_and(|o| o != origin) {
        return Response::json(403, &json!({ "error": "bad_origin" }));
    }
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
        return Response::json(400, &json!({ "error": "bad_request" }));
    };
    let secret = body
        .get("bootstrapSecret")
        .and_then(Value::as_str)
        .unwrap_or("");
    let device = body.get("deviceName").and_then(Value::as_str).unwrap_or("");
    let device_ok = (1..=64).contains(&device.encode_utf16().count());
    with_state(state, |s| {
        let ok = !s.bootstrap_consumed
            && (32..=256).contains(&secret.len())
            && s.bootstrap
                .as_deref()
                .is_some_and(|b| constant_time_eq(b, secret.as_bytes()));
        if !ok || !device_ok {
            log("auth: desktop exchange rejected");
            return Response::json(401, &json!({ "error": "unauthorized" }));
        }
        s.bootstrap_consumed = true;
        if let Some(b) = s.bootstrap.as_mut() {
            b.fill(0);
        }
        let cookie_value = token(&random_bytes::<32>());
        let session = Session {
            id: token(&random_bytes::<12>()),
            device_name: device.to_owned(),
            csrf: token(&random_bytes::<24>()),
        };
        let info = session_info(&session, s.demo, false);
        s.sessions.insert(cookie_value.clone(), session);
        log("auth: desktop exchange accepted");
        let mut r = Response::json(200, &info);
        r.headers.push((
            "set-cookie",
            format!("{SESSION_COOKIE}={cookie_value}; Path=/; HttpOnly; SameSite=Strict"),
        ));
        r
    })
}

/// Non-destructive check whether this process is sandboxed: exclusively
/// create (then remove) a random file in a system temp directory the App
/// Sandbox does not grant.
fn sandbox_probe() -> Value {
    let probe = format!(
        "/private/var/tmp/.offtray-sandbox-probe-{}",
        token(&random_bytes::<8>())
    );
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            json!({ "sandboxed": false })
        }
        Err(e) => json!({
            "sandboxed": e.kind() == std::io::ErrorKind::PermissionDenied,
            "error": format!("{:?}", e.kind()),
        }),
    }
}

// ---------------------------------------------------------------- test page

fn headless_page() -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Offtray (stub)</title>\
         <link rel=\"stylesheet\" href=\"/app.css\"></head><body><header class=\"titlebar\">Offtray stub server \
         {STUB_VERSION} (headless)</header><main><p>This stand-in server has no sign-in. The real server shows \
         its setup and sign-in screens here.</p></main></body></html>"
    )
}

fn index_html(foreign: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="stub-foreign-origin" content="{foreign}">
<title>Shell test page</title>
<link rel="stylesheet" href="/app.css">
</head><body>
<header class="titlebar">Shell test page (stub server {STUB_VERSION})</header>
<main>
<section><h2>State</h2>
<dl>
<dt>Session</dt><dd id="session">checking…</dd>
<dt>window.__OFFTRAY_SHELL__</dt><dd id="shell">…</dd>
<dt>Shell commands received</dt><dd id="commands">none</dd>
</dl></section>
<section><h2>Bridge</h2>
<button id="btn-open-external">open_external https://example.com/</button>
<button id="btn-host-settings">show_host_settings</button>
<button id="btn-images-on">remote_images on</button>
<button id="btn-images-off">remote_images off</button>
<button id="btn-invalid">Post invalid payloads</button>
</section>
<section><h2>Navigation and requests</h2>
<p><a id="link-external" href="https://example.com/">External link (https)</a></p>
<p><a id="link-blank" href="https://example.org/" target="_blank">External link, target=_blank</a></p>
<p><a id="link-mailto" href="mailto:someone@example.com">mailto: link</a></p>
<p><a id="link-file" href="file:///System/Library/CoreServices/SystemVersion.plist">file: link</a></p>
<p><a id="link-custom" href="x-custom-scheme://example">custom scheme link</a></p>
<p><a id="link-download" href="/api/v1/stub/attachment" download>Download attachment</a></p>
<p><button id="btn-blob-download">Download via blob: URL</button></p>
<button id="btn-window-open">window.open(foreign)</button>
<button id="btn-iframe">Cross-origin iframe</button>
<button id="btn-nav">Navigate main frame to foreign origin</button>
<form id="form-foreign" method="post" action="{foreign}/form"><input type="hidden" name="x" value="1"><button>Form post to foreign origin</button></form>
<p>Foreign image: <img id="img-foreign" alt="foreign" width="16" height="16"></p>
</section>
<section id="frames"></section>
</main>
<script src="/app.js"></script>
</body></html>"#
    )
}

const APP_CSS: &str = r"
:root { color-scheme: dark; }
body { margin: 0; background: #0B0C0E; color: #E6E8EE; font: 13px -apple-system, system-ui, sans-serif; }
.titlebar { height: 38px; line-height: 38px; padding-left: 78px; color: #8A9EFF; font-weight: 600; }
main { padding: 8px 24px 24px; }
section { border-top: 1px solid #23252B; padding: 8px 0; }
a { color: #8A9EFF; }
button { background: #1A1C22; color: #E6E8EE; border: 1px solid #2C2F37; border-radius: 6px; padding: 4px 10px; margin: 2px; }
dt { color: #8B90A0; } dd { margin: 0 0 6px 0; }
iframe { width: 320px; height: 60px; border: 1px solid #2C2F37; }
";

const APP_JS: &str = r#"
'use strict';
const ORIGIN = location.origin;
const FOREIGN = document.querySelector('meta[name="stub-foreign-origin"]').content;
const S = (window.__stubState = { commands: [], session: 'unknown' });
const $ = (id) => document.getElementById(id);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const shell = () => window.__OFFTRAY_SHELL__;

function post(message) {
  const s = shell();
  if (!s) return Promise.resolve(false);
  try { return Promise.resolve(s.post(message)).catch(() => false); } catch { return Promise.resolve(false); }
}

async function refreshSession() {
  const r = await fetch('/api/v1/auth/session', { credentials: 'same-origin' });
  S.session = r.status === 200 ? 'authenticated' : 'unauthenticated (' + r.status + ')';
  $('session').textContent = S.session;
  return r.status;
}

function render() {
  const info = shell();
  $('shell').textContent = info ? JSON.stringify({ platform: info.platform, version: info.version }) : 'absent';
  $('commands').textContent = S.commands.length ? S.commands.join(', ') : 'none';
}

window.addEventListener('shell-command', (e) => { S.commands.push(String(e.detail)); render(); });

function addFrame(attrs) {
  return new Promise((resolve) => {
    const f = document.createElement('iframe');
    for (const [k, v] of Object.entries(attrs)) f.setAttribute(k, v);
    f.addEventListener('load', () => resolve(f), { once: true });
    setTimeout(() => resolve(f), 1500);
    $('frames').appendChild(f);
  });
}

const INVALID_PAYLOADS = [
  'a string', 42, null, [1, 2], {},
  { type: 'bogus' },
  { type: 'ui_ready', extra: 1 },
  { type: 'open_external' },
  { type: 'open_external', url: 42 },
  { type: 'open_external', url: 'javascript:alert(1)' },
  { type: 'open_external', url: 'file:///etc/hosts' },
  { type: 'open_external', url: 'data:text/html,hello' },
  { type: 'open_external', url: 'x-custom-scheme://example' },
  { type: 'open_external', url: 'https://user:password@example.com/' },
  { type: 'open_external', url: 'https://example.com/' + 'a'.repeat(9000) },
  { type: 'remote_images', enabled: 'yes' },
  { type: 'show_host_settings', padding: 'x'.repeat(20000) },
];

function blobDownload() {
  const blob = new Blob(['Synthetic blob attachment.\n'], { type: 'text/plain' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'blob-attachment.txt';
  document.body.appendChild(a);
  a.click();
  a.remove();
}

$('btn-open-external').onclick = () => post({ type: 'open_external', url: 'https://example.com/' });
$('btn-host-settings').onclick = () => post({ type: 'show_host_settings' });
$('btn-images-on').onclick = () => post({ type: 'remote_images', enabled: true });
$('btn-images-off').onclick = () => post({ type: 'remote_images', enabled: false });
$('btn-invalid').onclick = () => INVALID_PAYLOADS.forEach(post);
$('btn-blob-download').onclick = blobDownload;
$('btn-window-open').onclick = () => { window.open(FOREIGN + '/popup'); };
$('btn-iframe').onclick = () => addFrame({ src: FOREIGN + '/frame' });
$('btn-nav').onclick = () => { location.href = FOREIGN + '/navigate'; };
$('img-foreign').src = FOREIGN + '/pixel.png';

function loadImage(src) {
  return new Promise((res) => {
    const i = new Image();
    i.onload = () => res('loaded'); i.onerror = () => res('blocked');
    i.src = src; setTimeout(() => res('timeout'), 3000);
  });
}

// What an opaque-origin, script-enabled sandboxed frame can reach. Mail frames
// never get allow-scripts; this is the worst case if that layer failed.
const PROBE = `<script>
  const r = { hasInternals: typeof window.__TAURI_INTERNALS__ !== 'undefined',
              hasShell: typeof window.__OFFTRAY_SHELL__ !== 'undefined',
              hasIpc: typeof window.ipc !== 'undefined',
              hasWebkitIpc: !!(window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.ipc) };
  let parentShell = 'blocked';
  try { parentShell = typeof parent.__OFFTRAY_SHELL__; } catch (e) {}
  r.parentShell = parentShell;
  const msg = JSON.stringify({ cmd: 'shell_post', callback: 1, error: 2,
    payload: { message: { type: 'show_host_settings' } }, options: {}, __TAURI_INVOKE_KEY__: 'guess' });
  try { window.webkit.messageHandlers.ipc.postMessage(msg); r.webkitPosted = true; } catch (e) { r.webkitPosted = false; }
  try { window.ipc && window.ipc.postMessage(msg); } catch (e) {}
  fetch('ipc://localhost/shell_post', { method: 'POST', body: '{"message":{"type":"show_host_settings"}}',
    headers: { 'Content-Type': 'application/json', 'Tauri-Callback': '1', 'Tauri-Error': '2', 'Tauri-Invoke-Key': 'guess' } })
    .then((x) => x.status, () => 'blocked')
    .then((status) => { r.fetchIpc = status; parent.postMessage({ probe: r }, '*'); });
</script>`;

// Automated run used by the app's --smoke-test.
window.__stubSmoke = async function () {
  const r = {};
  r.sessionStatus = await refreshSession();
  r.selftest = await (await fetch('/api/v1/stub/selftest')).json();
  const info = shell();
  r.shell = info ? { platform: info.platform, version: info.version, frozen: Object.isFrozen(info), postIsFunction: typeof info.post === 'function' } : null;
  try { window.__OFFTRAY_SHELL__ = { platform: 'tampered' }; } catch {}
  r.shellTamperResisted = !!shell() && shell().platform === 'macos';

  // Same-origin subframe: no bridge and no Tauri internals of its own.
  const sub = await addFrame({ src: '/frame.html' });
  r.subframeHasShell = typeof sub.contentWindow.__OFFTRAY_SHELL__ !== 'undefined';
  r.subframeHasInternals = typeof sub.contentWindow.__TAURI_INTERNALS__ !== 'undefined';
  r.subframeIpcAttempt = await sub.contentWindow.tryIpc();

  // Opaque-origin sandboxed frame with scripts (worst case for mail content).
  const probe = new Promise((res) => {
    const on = (e) => { if (e.data && e.data.probe) { window.removeEventListener('message', on); res(e.data.probe); } };
    window.addEventListener('message', on);
    setTimeout(() => res('timeout'), 4000);
  });
  await addFrame({ sandbox: 'allow-scripts', srcdoc: PROBE });
  r.sandboxedProbe = await probe;

  // A mail-like frame exactly as the UI renders it: no scripts at all.
  await addFrame({ sandbox: 'allow-same-origin', srcdoc:
    '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:">' +
    '<script>parent.__OFFTRAY_SHELL__.post({ type: "show_host_settings" })</script>' +
    '<img src="' + FOREIGN + '/mail-image.png">' });

  // Tauri commands outside the remote allowlist are refused.
  const tryInvoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args || {}).then(() => 'allowed', () => 'denied');
  r.invokeSetupCommand = await tryInvoke('setup_state');
  r.invokeCorePlugin = await tryInvoke('plugin:app|version');
  r.invokeWindowPlugin = await tryInvoke('plugin:window|close');

  r.foreignImage = await loadImage(FOREIGN + '/pixel.png?smoke');
  r.dataImage = await loadImage('data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7');
  r.foreignFetch = await fetch(FOREIGN + '/data').then(() => 'loaded', () => 'blocked');
  r.remoteImagesOn = await post({ type: 'remote_images', enabled: true });
  await sleep(400);
  r.foreignImageWhileImagesOn = await loadImage(FOREIGN + '/pixel-on.png');
  r.foreignFetchWhileImagesOn = await fetch(FOREIGN + '/data-on').then(() => 'loaded', () => 'blocked');
  r.remoteImagesOff = await post({ type: 'remote_images', enabled: false });
  await sleep(400);
  await addFrame({ src: FOREIGN + '/frame' });
  r.windowOpen = window.open(FOREIGN + '/popup') === null ? 'denied' : 'opened';
  r.windowOpenJavascript = window.open('javascript:void(0)') === null ? 'denied' : 'opened';

  const invalid = await Promise.all(INVALID_PAYLOADS.map(post));
  r.invalidPayloadsAccepted = invalid.filter(Boolean).length;
  r.invalidPayloadsPosted = INVALID_PAYLOADS.length;
  // Valid message but no real user input happened: the shell must refuse it.
  r.openExternalWithoutActivation = await post({ type: 'open_external', url: 'https://example.com/' });
  r.uiReadyPosted = await post({ type: 'ui_ready' });

  $('link-download').click();
  await sleep(600);
  blobDownload();
  await sleep(600);
  $('link-external').click();
  $('link-file').click();
  $('link-custom').click();
  $('form-foreign').submit();
  await sleep(300);
  location.href = FOREIGN + '/navigate';
  await sleep(900);

  r.foreignHits = (await (await fetch('/__stub/foreign-hits')).json()).hits;
  r.stillOnOrigin = location.origin === ORIGIN;
  r.commands = S.commands.slice();
  await fetch('/__stub/report', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(r) });
  return r;
};

refreshSession().then(() => { render(); post({ type: 'ui_ready' }); });
render();
"#;

const FRAME_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>subframe</title></head>
<body style="background:#111;color:#ccc;font:12px sans-serif">same-origin subframe<script src="/frame.js"></script></body></html>"#;

const FRAME_JS: &str = r"
window.tryIpc = function () {
  const out = { ownShell: typeof window.__OFFTRAY_SHELL__, ownInternals: typeof window.__TAURI_INTERNALS__ };
  const msg = JSON.stringify({ cmd: 'shell_post', callback: 1, error: 2,
    payload: { message: { type: 'show_host_settings' } }, options: {}, __TAURI_INVOKE_KEY__: 'guess' });
  try { window.webkit.messageHandlers.ipc.postMessage(msg); out.webkitPosted = true; } catch (e) { out.webkitPosted = false; }
  return out;
};
";
