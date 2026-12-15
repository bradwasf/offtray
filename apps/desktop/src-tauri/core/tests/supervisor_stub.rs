//! The real supervisor against the stub server (`crates/offtray-ipc`
//! example `stub-server`): handshake, secrets, anomalies, crash restart,
//! fatal, escalation, force-kill of the parent and stale-server cleanup.
//!
//! The stub binary is found through `OFFTRAY_STUB_SERVER` or at
//! `<repo>/target/ipc/debug/examples/stub-server`
//! (`CARGO_TARGET_DIR=target/ipc cargo build -p offtray-ipc --example stub-server`).
//! Without it these tests are skipped with a note.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use offtray_desktop_core::layout::DataLayout;
use offtray_desktop_core::secrets::{MemoryStore, SecretBroker};
use offtray_desktop_core::supervisor::lock::{
    PidRecord, ProcessInspector, ReapOutcome, SystemInspector, reap_stale_server,
};
use offtray_desktop_core::supervisor::{
    self, HostConfig, HostEvent, HostHandle, HostSecrets, HostStatus, RestartPolicy, Timings,
};
use tokio::sync::mpsc;

fn stub() -> Option<PathBuf> {
    let path = std::env::var_os("OFFTRAY_STUB_SERVER").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../target/ipc/debug/examples/stub-server")
        },
        PathBuf::from,
    );
    if path.is_file() {
        Some(path)
    } else {
        let _ = writeln!(
            std::io::stderr(),
            "skipped: stub server not built at {}",
            path.display()
        );
        None
    }
}

fn config(
    program: PathBuf,
    root: PathBuf,
    flags: &[&str],
    policy: RestartPolicy,
    timings: Timings,
) -> HostConfig {
    let mut args = vec![OsString::from("desktop-host")];
    args.extend(flags.iter().map(OsString::from));
    HostConfig {
        program,
        args,
        layout: DataLayout::new(root),
        demo: true,
        web_root: "embedded".into(),
        device_name: "This Mac".into(),
        policy,
        timings,
    }
}

fn start(
    config: HostConfig,
) -> (
    HostHandle,
    mpsc::UnboundedReceiver<HostEvent>,
    Arc<MemoryStore>,
) {
    let keys = Arc::new(MemoryStore::default());
    let secrets = HostSecrets {
        keys: keys.clone(),
        broker: Arc::new(SecretBroker::new(Box::new(MemoryStore::default()))),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = supervisor::spawn(config, secrets, tx);
    handle.start();
    (handle, rx, keys)
}

async fn wait_status(
    handle: &HostHandle,
    limit: Duration,
    pred: impl Fn(&HostStatus) -> bool,
) -> HostStatus {
    let mut rx = handle.subscribe();
    let r = tokio::time::timeout(limit, async {
        loop {
            {
                let s = rx.borrow_and_update().clone();
                if pred(&s) {
                    return s;
                }
            }
            rx.changed().await.unwrap();
        }
    })
    .await;
    r.unwrap_or_else(|_| panic!("timed out; last status {:?}", handle.status()))
}

async fn next_running(rx: &mut mpsc::UnboundedReceiver<HostEvent>) -> HostEvent {
    next_running_with_earlier(rx).await.0
}

/// The `Running` event and every event that arrived before it.
async fn next_running_with_earlier(
    rx: &mut mpsc::UnboundedReceiver<HostEvent>,
) -> (HostEvent, Vec<HostEvent>) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut earlier = Vec::new();
        loop {
            match rx.recv().await {
                Some(e @ HostEvent::Running { .. }) => return (e, earlier),
                Some(other) => earlier.push(other),
                None => panic!("event channel closed"),
            }
        }
    })
    .await
    .expect("no Running event")
}

fn pid_gone(record: &PidRecord) -> bool {
    SystemInspector.start_time(record.pid)
        != Some((record.start_seconds, record.start_microseconds))
}

async fn wait_gone(record: &PidRecord, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if pid_gone(record) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn full_handshake_secrets_and_graceful_stop() {
    let Some(program) = stub() else { return };
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(
        program,
        dir.path().join("data"),
        &["--protocol-noise"],
        RestartPolicy::default(),
        Timings::default(),
    );
    let layout = cfg.layout.clone();
    let (handle, mut events, keys) = start(cfg);

    let (running, mut seen) = next_running_with_earlier(&mut events).await;
    let HostEvent::Running {
        origin,
        server_version,
        grant,
    } = running
    else {
        unreachable!()
    };
    assert_eq!(server_version, "0.0.0-stub");
    assert_eq!(origin.host(), "127.0.0.1");
    let session = grant.cookie.for_origin(&origin).unwrap();
    assert_eq!(session.name(), "offtray_session");
    assert_eq!(session.http_only(), Some(true));
    assert_eq!(keys.len(), 2, "database and blob keys created");
    let status = handle.status();
    assert_eq!(status.state, "running");
    assert!(status.session_ready && status.started_at.is_some());
    assert_eq!(DataLayout::mode(&layout.server_dir()), Some(0o700));
    let record = PidRecord::load(&layout.pid_path()).expect("pid record");

    // What the stub saw, through its authenticated self-test endpoint.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let cookie = format!("{}={}", session.name(), session.value());
    let selftest = async {
        loop {
            let v: serde_json::Value = client
                .get(origin.join("/api/v1/stub/selftest").unwrap())
                .header("cookie", &cookie)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if v["selftest"]["invalidKeyRejected"].is_string() {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let v = tokio::time::timeout(Duration::from_secs(10), selftest)
        .await
        .unwrap();
    assert_eq!(v["selftest"]["secrets"], "ok", "{v}");
    assert_eq!(v["selftest"]["invalidKeyRejected"], "ok", "{v}");
    let init = &v["init"];
    assert_eq!(init["dataDirMode"], "700");
    assert_eq!(init["databaseKeyBytes"], 32);
    assert_eq!(init["blobKeyBytes"], 32);
    assert_eq!(init["keysDistinct"], true);
    assert_eq!(init["bootstrapSecretLength"], 43);
    assert_eq!(init["demo"], true);
    // What the real server expects (see crates/offtray-server, desktop host mode).
    assert_eq!(init["webRoot"], "embedded");
    assert_eq!(
        init["envKeys"],
        serde_json::json!(["HOME", "PATH", "TMPDIR"])
    );
    assert_eq!(
        init["argv"],
        serde_json::json!(["desktop-host", "--protocol-noise"])
    );
    // The bootstrap secret is single use.
    let replay = client
        .post(origin.join("/api/v1/auth/desktop/exchange").unwrap())
        .header("content-type", "application/json")
        .body(
            r#"{"bootstrapSecret":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx","deviceName":"x"}"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), 401);

    // Badge and notify arrived; protocol noise was counted, not fatal.
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
        seen.push(e);
    }
    let mut saw_badge = false;
    let mut saw_notify = false;
    for e in seen {
        match e {
            HostEvent::Badge(3) => saw_badge = true,
            HostEvent::Notify { title, .. } if title == "Stub server ready" => saw_notify = true,
            _ => {}
        }
    }
    assert!(saw_badge && saw_notify);
    let counters = handle.status().stats;
    assert!(counters.unknown_types >= 2, "{counters:?}");
    assert!(counters.invalid_lines >= 2, "{counters:?}");
    assert!(counters.oversized_lines >= 1, "{counters:?}");
    assert!(counters.rejected_secret_requests >= 1, "{counters:?}");

    let t = Instant::now();
    assert!(handle.shutdown(Duration::from_secs(12)).await);
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "graceful stop took {:?}",
        t.elapsed()
    );
    assert!(
        wait_gone(&record, Duration::from_secs(2)).await,
        "server process still running"
    );
    assert!(!layout.pid_path().exists());
    // The log captured stderr (and never the secrets).
    let log = std::fs::read_to_string(layout.server_log_path()).unwrap();
    assert!(log.contains("init ok"));
    assert!(!log.contains(session.value()));
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_restarts_with_backoff_then_gives_up() {
    let Some(program) = stub() else { return };
    let dir = tempfile::tempdir().unwrap();
    let policy = RestartPolicy {
        base_delay: Duration::from_millis(50),
        max_delay: Duration::from_millis(200),
        max_restarts: 2,
        ..RestartPolicy::default()
    };
    let (handle, mut events, _) = start(config(
        program,
        dir.path().join("d"),
        &["--exit-after-ready=200"],
        policy,
        Timings::default(),
    ));
    next_running(&mut events).await;
    let status = wait_status(&handle, Duration::from_secs(20), |s| s.state == "crashed").await;
    let failure = status.failure.unwrap();
    assert_eq!(failure.title, "The server keeps stopping");
    assert!(
        failure.message.contains("exit code 3"),
        "{}",
        failure.message
    );
    // Retry from the crashed state starts again.
    handle.start();
    wait_status(&handle, Duration::from_secs(10), |s| s.state == "running").await;
    handle.shutdown(Duration::from_secs(10)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fatal_is_reported_not_retried() {
    let Some(program) = stub() else { return };
    let dir = tempfile::tempdir().unwrap();
    let (handle, _events, _) = start(config(
        program,
        dir.path().join("d"),
        &["--fatal=database_key_rejected"],
        RestartPolicy::default(),
        Timings::default(),
    ));
    let status = wait_status(&handle, Duration::from_secs(10), |s| s.state == "crashed").await;
    let failure = status.failure.unwrap();
    assert_eq!(failure.code.as_deref(), Some("database_key_rejected"));
    assert_eq!(failure.message, "Stub configured to fail.");
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_ready_times_out_and_ignored_shutdown_escalates() {
    let Some(program) = stub() else { return };
    let dir = tempfile::tempdir().unwrap();
    let timings = Timings {
        ready_timeout: Duration::from_millis(600),
        shutdown_grace: Duration::from_millis(300),
        term_grace: Duration::from_millis(300),
        kill_grace: Duration::from_millis(300),
    };
    let policy = RestartPolicy {
        base_delay: Duration::from_millis(50),
        max_restarts: 0,
        ..RestartPolicy::default()
    };
    let (handle, _e, _) = start(config(
        program.clone(),
        dir.path().join("a"),
        &["--no-ready"],
        policy,
        timings,
    ));
    let s = wait_status(&handle, Duration::from_secs(10), |s| s.state == "crashed").await;
    assert!(
        s.failure
            .unwrap()
            .message
            .contains("no ready message in time")
    );

    // A server that ignores `shutdown` and stdin EOF is stopped by SIGTERM.
    let (handle, mut events, _) = start(config(
        program,
        dir.path().join("b"),
        &["--ignore-shutdown"],
        RestartPolicy::default(),
        timings,
    ));
    next_running(&mut events).await;
    let record = PidRecord::load(&DataLayout::new(dir.path().join("b")).pid_path()).unwrap();
    let t = Instant::now();
    assert!(handle.shutdown(Duration::from_secs(5)).await);
    assert!(
        t.elapsed() >= Duration::from_millis(250),
        "escalation should wait for the grace period"
    );
    assert!(wait_gone(&record, Duration::from_secs(2)).await);
}

/// Not a test on its own: runs a supervisor in a separate process for the
/// force-kill tests below (selected through environment variables).
#[test]
fn helper_host_process() {
    let (Some(root), Some(program)) = (
        std::env::var_os("OFFTRAY_HELPER_ROOT"),
        std::env::var_os("OFFTRAY_HELPER_STUB"),
    ) else {
        return;
    };
    let flags: Vec<String> = std::env::var("OFFTRAY_HELPER_FLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_handle, mut events, _) = start(config(
            PathBuf::from(program),
            PathBuf::from(root),
            &flags,
            RestartPolicy::default(),
            Timings::default(),
        ));
        next_running(&mut events).await;
        let _ = writeln!(std::io::stdout(), "HELPER-RUNNING");
        let _ = std::io::stdout().flush();
        std::future::pending::<()>().await;
    });
}

fn spawn_helper(
    root: &std::path::Path,
    stub: &std::path::Path,
    flags: &str,
) -> std::process::Child {
    use std::io::BufRead as _;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "helper_host_process",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("OFFTRAY_HELPER_ROOT", root)
        .env("OFFTRAY_HELPER_STUB", stub)
        .env("OFFTRAY_HELPER_FLAGS", flags)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut lines = std::io::BufReader::new(stdout).lines();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "helper did not come up");
        match lines.next() {
            Some(Ok(l)) if l.contains("HELPER-RUNNING") => break,
            Some(_) => {}
            None => panic!("helper exited early"),
        }
    }
    child
}

#[tokio::test(flavor = "multi_thread")]
async fn server_never_outlives_a_force_killed_app() {
    let Some(program) = stub() else { return };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let mut helper = spawn_helper(&root, &program, "");
    let record = PidRecord::load(&DataLayout::new(&root).pid_path()).expect("pid record");
    assert!(!pid_gone(&record));
    // SIGKILL the "app": no cleanup code runs; the kernel closes the pipe.
    helper.kill().unwrap();
    let _ = helper.wait();
    assert!(
        wait_gone(&record, Duration::from_secs(5)).await,
        "server outlived the killed app"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_server_from_a_crashed_run_is_reaped() {
    let Some(program) = stub() else { return };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    // This stub ignores stdin EOF, so it survives the killed app...
    let mut helper = spawn_helper(&root, &program, "--ignore-shutdown");
    let layout = DataLayout::new(&root);
    let record = PidRecord::load(&layout.pid_path()).unwrap();
    helper.kill().unwrap();
    let _ = helper.wait();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!pid_gone(&record), "precondition: orphan is still running");
    // ...and the next launch reaps it (pid + start time must match).
    let outcome = tokio::task::spawn_blocking(move || {
        reap_stale_server(
            &layout.pid_path(),
            &SystemInspector,
            Duration::from_secs(3),
            Duration::from_secs(2),
        )
    })
    .await
    .unwrap();
    assert_eq!(outcome, ReapOutcome::Terminated);
    assert!(wait_gone(&record, Duration::from_secs(2)).await);
}
