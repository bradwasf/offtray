//! `offtray-server healthcheck` against the real binary: the probe a
//! container image and service managers use instead of `curl`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_offtray-server");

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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[tokio::test]
async fn healthcheck_follows_the_server_lifecycle() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let data_s = data.to_str().unwrap();
    // Like the container: every interface, explicit opt-in; port 0 so tests
    // never collide (the probe then needs --port).
    let (code, _, err) = run_cli(
        home.path(),
        &[
            "init",
            "--data-dir",
            data_s,
            "--key-files",
            "--listen",
            "0.0.0.0:0",
            "--allow-non-loopback",
            "--demo",
        ],
    );
    assert_eq!(code, 0, "{err}");

    // Help is reachable both ways.
    let (code, out, _) = run_cli(home.path(), &["healthcheck", "--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("offtray-server healthcheck"), "{out}");
    let (_, out, _) = run_cli(home.path(), &["--help"]);
    assert!(out.contains("healthcheck"), "{out}");

    // A configured port of 0 cannot be probed without --port.
    let (code, _, err) = run_cli(home.path(), &["healthcheck", "--data-dir", data_s]);
    assert_eq!(code, 1);
    assert!(err.contains("--port"), "{err}");

    let mut child = Command::new(BIN)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .args(["run", "--data-dir", data_s])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stderr = Arc::new(Mutex::new(Vec::new()));
    {
        let mut pipe = child.stderr.take().unwrap();
        let buf = Arc::clone(&stderr);
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                buf.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
        });
    }
    let text = || String::from_utf8_lossy(&stderr.lock().unwrap()).into_owned();
    let mut port: Option<u16> = None;
    for _ in 0..300 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Some(rest) = text().split("is running at http://0.0.0.0:").nth(1) {
            port = rest
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok();
            break;
        }
    }
    let port = port.unwrap_or_else(|| panic!("no port:\n{}", text()));
    let port_s = port.to_string();

    // With the configuration (bind address 0.0.0.0 -> probed on 127.0.0.1).
    let (code, out, err) = run_cli(
        home.path(),
        &["healthcheck", "--data-dir", data_s, "--port", &port_s],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains(&format!(
            "healthy: /healthz answered ok on 127.0.0.1:{port}"
        )),
        "{err}"
    );
    assert_eq!(out, "");
    // --port alone reads no configuration at all.
    let (code, _, err) = run_cli(
        home.path(),
        &["healthcheck", "--port", &port_s, "--timeout", "2"],
    );
    assert_eq!(code, 0, "{err}");

    // Nothing secret in what it printed: no key material, no setup code.
    let keys = home.path().join("data.keys");
    for f in [
        "database.key",
        "blob.key",
        "server-secret.key",
        "secret-store.key",
    ] {
        let k = std::fs::read(keys.join(f)).unwrap();
        assert!(!err.contains(&hex(&k)), "{f}");
    }
    if let Ok(code_file) = std::fs::read_to_string(data.join("setup-code.txt"))
        && let Some(code) = code_file
            .split("Owner setup code: ")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
    {
        assert!(!err.contains(code));
    }

    // SIGTERM: clean exit, then the probe reports unhealthy (exit 1).
    let pid = child.id().unwrap();
    std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait())
        .await
        .expect("stops within 15 s after SIGTERM")
        .unwrap();
    assert_eq!(status.code(), Some(0), "{}", text());
    let (code, _, err) = run_cli(
        home.path(),
        &["healthcheck", "--port", &port_s, "--timeout", "1"],
    );
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("unhealthy"), "{err}");
}
