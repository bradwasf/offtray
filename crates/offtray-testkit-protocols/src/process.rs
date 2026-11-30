//! The child process and the NDJSON request/response loop.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

/// Set to `1` to skip protocol tests (visibly) when Node or the pnpm install
/// is unavailable.
pub const SKIP_ENV: &str = "OFFTRAY_SKIP_PROTOCOL_TESTS";
/// Optional override of the repository root.
pub const REPO_ROOT_ENV: &str = "OFFTRAY_REPO_ROOT";
/// Optional override of the Node executable.
pub const NODE_ENV: &str = "OFFTRAY_NODE";

const CLI: &str = "packages/testing-protocols/src/cli.ts";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STDERR_LINES: usize = 64;

/// Failure of the fake-server child process or of one request.
#[derive(Debug, thiserror::Error)]
pub enum FakesError {
    #[error(
        "the repository root (with {CLI}) was not found; set {REPO_ROOT_ENV} or set {SKIP_ENV}=1 to skip protocol tests"
    )]
    RepoRootNotFound,
    #[error(
        "the workspace dependencies are not installed (no node_modules/tsx under {0}); run `corepack enable && pnpm install`, or set {SKIP_ENV}=1 to skip protocol tests"
    )]
    NotInstalled(PathBuf),
    #[error(
        "Node.js could not be started ({0}); install Node 24 or set {NODE_ENV}, or set {SKIP_ENV}=1 to skip protocol tests"
    )]
    NodeUnavailable(String),
    #[error("the fake-server process exited or closed its output (stderr tail: {0})")]
    ProcessGone(String),
    #[error("the fake-server process did not answer within {0:?}")]
    Timeout(Duration),
    #[error("fake-server request failed: {code}: {message}")]
    Remote { code: String, message: String },
    #[error("unexpected reply from the fake-server process: {0}")]
    Protocol(String),
    #[error("i/o error talking to the fake-server process: {0}")]
    Io(#[from] std::io::Error),
}

impl FakesError {
    /// The remote error code (`not_found`, `failed`, ...) for `Remote` errors.
    pub fn remote_code(&self) -> Option<&str> {
        match self {
            Self::Remote { code, .. } => Some(code),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, FakesError>;

struct Io {
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

/// One fake-server child process. Every server it starts lives until the
/// process ends. The child is killed when this value is dropped, and it also
/// exits on its own when its stdin closes (for example if the test process
/// dies).
pub struct FakeServers {
    io: Mutex<Io>,
    child: StdMutex<Option<Child>>,
    stderr: Arc<StdMutex<VecDeque<String>>>,
}

impl std::fmt::Debug for FakeServers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeServers").finish_non_exhaustive()
    }
}

/// True when the environment asks to skip protocol tests.
pub fn skip_requested() -> bool {
    std::env::var(SKIP_ENV).is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Finds the repository root: `OFFTRAY_REPO_ROOT`, else the nearest ancestor
/// of this crate (or of the current directory) that contains the CLI.
pub fn repo_root() -> Result<PathBuf> {
    if let Ok(root) = std::env::var(REPO_ROOT_ENV) {
        let root = PathBuf::from(root);
        return if root.join(CLI).is_file() {
            Ok(root)
        } else {
            Err(FakesError::RepoRootNotFound)
        };
    }
    let starts = [
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        std::env::current_dir().unwrap_or_default(),
    ];
    starts
        .iter()
        .flat_map(|start| start.ancestors().map(Path::to_path_buf).collect::<Vec<_>>())
        .find(|dir| dir.join(CLI).is_file())
        .ok_or(FakesError::RepoRootNotFound)
}

impl FakeServers {
    /// Starts the fake-server process, or returns `Ok(None)` (after printing a
    /// visible notice) when [`SKIP_ENV`] is set.
    #[allow(
        clippy::print_stderr,
        reason = "test helper: a skipped protocol test must be visible in the test output"
    )]
    pub async fn spawn_or_skip(test: &str) -> Result<Option<Self>> {
        if skip_requested() {
            eprintln!("SKIPPED {test}: {SKIP_ENV}=1 (protocol fakes not started)");
            return Ok(None);
        }
        Self::spawn().await.map(Some)
    }

    /// Starts the fake-server process and checks that it answers.
    pub async fn spawn() -> Result<Self> {
        let root = repo_root()?;
        if !root.join("node_modules/tsx/package.json").is_file() {
            return Err(FakesError::NotInstalled(root));
        }
        let node = std::env::var(NODE_ENV).unwrap_or_else(|_| "node".to_owned());
        let mut child = Command::new(&node)
            .args(["--import", "tsx", CLI])
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| FakesError::NodeUnavailable(e.to_string()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(FakesError::Protocol("child stdio missing".to_owned()));
        };
        let tail = Arc::new(StdMutex::new(VecDeque::with_capacity(STDERR_LINES)));
        let sink = Arc::clone(&tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(mut buf) = sink.lock() {
                    if buf.len() == STDERR_LINES {
                        buf.pop_front();
                    }
                    buf.push_back(line);
                }
            }
        });
        let fakes = Self {
            io: Mutex::new(Io {
                stdin,
                stdout: BufReader::new(stdout).lines(),
                next_id: 1,
            }),
            child: StdMutex::new(Some(child)),
            stderr: tail,
        };
        fakes.ping().await?;
        Ok(fakes)
    }

    fn stderr_tail(&self) -> String {
        self.stderr.lock().map_or_else(
            |_| String::new(),
            |b| b.iter().cloned().collect::<Vec<_>>().join(" | "),
        )
    }

    /// Sends one request and returns its `result` object.
    pub async fn call_raw(&self, method: &str, params: Value) -> Result<Value> {
        let mut io = self.io.lock().await;
        let id = io.next_id;
        io.next_id += 1;
        let mut line = serde_json::to_vec(&serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(|e| FakesError::Protocol(e.to_string()))?;
        line.push(b'\n');
        let exchange = async {
            io.stdin.write_all(&line).await?;
            io.stdin.flush().await?;
            io.stdout.next_line().await
        };
        let reply = match tokio::time::timeout(REQUEST_TIMEOUT, exchange).await {
            Err(_) => return Err(FakesError::Timeout(REQUEST_TIMEOUT)),
            Ok(Err(_) | Ok(None)) => {
                drop(io);
                // Give the stderr reader a moment to collect the last lines.
                tokio::time::sleep(Duration::from_millis(50)).await;
                return Err(FakesError::ProcessGone(self.stderr_tail()));
            }
            Ok(Ok(Some(reply))) => reply,
        };
        drop(io);
        let mut reply: Value =
            serde_json::from_str(&reply).map_err(|e| FakesError::Protocol(e.to_string()))?;
        if reply.get("id").and_then(Value::as_u64) != Some(id) {
            return Err(FakesError::Protocol(format!(
                "reply id mismatch for {method}"
            )));
        }
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(reply
                .get_mut("result")
                .map_or_else(|| Value::Object(serde_json::Map::new()), Value::take));
        }
        let error = reply.get("error").cloned().unwrap_or(Value::Null);
        Err(FakesError::Remote {
            code: error
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }

    /// Sends one typed request.
    pub async fn call<P: Serialize + ?Sized, R: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<R> {
        let params =
            serde_json::to_value(params).map_err(|e| FakesError::Protocol(e.to_string()))?;
        let result = self.call_raw(method, params).await?;
        serde_json::from_value(result).map_err(|e| FakesError::Protocol(format!("{method}: {e}")))
    }

    /// Closes stdin (the process stops every server and exits) and waits up
    /// to five seconds before killing it.
    pub async fn shutdown(self) {
        let child = self.child.lock().ok().and_then(|mut c| c.take());
        let Io { stdin, .. } = self.io.into_inner();
        drop(stdin);
        if let Some(mut child) = child
            && tokio::time::timeout(Duration::from_secs(5), child.wait())
                .await
                .is_err()
        {
            let _ = child.kill().await;
        }
    }
}
