//! Helpers shared by the app's automated checks (`--smoke-test` and, in
//! debug builds, `--self-check`): a check list, polling, running compiled-in
//! scripts in the main frame and reading their JSON result, and webview
//! snapshots. Nothing here is reachable from web content.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use offtray_desktop_core::scripts::js_string;
use serde::Serialize;
use serde_json::Value;
use tauri::WebviewWindow;

use crate::state::lock;

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug, Default)]
pub struct Checks(pub Vec<Check>);

impl Checks {
    pub fn add(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        self.0.push(Check {
            name: name.into(),
            ok,
            detail: detail.into(),
        });
    }
    pub fn passed(&self) -> bool {
        self.0.iter().all(|c| c.ok)
    }
}

/// Polls `pred` every 100 ms until it holds or `limit` passes.
pub async fn wait_for(limit: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    pred()
}

/// The page-side helpers of the real-UI checks (`H.<name>(...)`).
const PAGE_HELPERS: &str = include_str!("smoke/page.js");

/// Runs `body` as an async function body in the main frame (page world) and
/// parses the string it returns as JSON.
pub async fn eval_json(window: &WebviewWindow, body: String) -> Result<Value, String> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    window
        .with_webview(move |pv| {
            let tx = tx.clone();
            offtray_desktop_macos::call_async_js(pv.inner(), &body, move |r| {
                if let Some(tx) = lock(&tx).take() {
                    let _ = tx.send(r);
                }
            });
        })
        .map_err(|e| e.to_string())?;
    let text = tokio::time::timeout(Duration::from_secs(45), rx)
        .await
        .map_err(|_| "the script timed out".to_owned())?
        .map_err(|_| "the script was cancelled".to_owned())??;
    serde_json::from_str(&text).map_err(|_| "the script returned invalid JSON".to_owned())
}

/// Calls `H[name](...args)` from `smoke/page.js` in the main frame.
pub async fn page(window: &WebviewWindow, name: &str, args: &Value) -> Result<Value, String> {
    let args = match args {
        Value::Array(_) => args.to_string(),
        Value::Null => "[]".to_owned(),
        other => format!("[{other}]"),
    }
    .replace('\u{2028}', "\\u2028")
    .replace('\u{2029}', "\\u2029");
    let body = format!(
        "{PAGE_HELPERS}\nreturn JSON.stringify(await H[{name}](...{args}));",
        name = js_string(name),
    );
    eval_json(window, body).await
}

/// A PNG snapshot of what the window's webview renders (`--self-check`).
#[cfg(debug_assertions)]
pub async fn snapshot(window: &WebviewWindow) -> Result<Vec<u8>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<Vec<u8>, String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    window
        .with_webview(move |pv| {
            let tx = tx.clone();
            offtray_desktop_macos::snapshot_png(pv.inner(), move |r| {
                if let Some(tx) = lock(&tx).take() {
                    let _ = tx.send(r);
                }
            });
        })
        .map_err(|e| e.to_string())?;
    tokio::time::timeout(Duration::from_secs(15), rx)
        .await
        .map_err(|_| "the snapshot timed out".to_owned())?
        .map_err(|_| "the snapshot was cancelled".to_owned())?
}

/// `true` when a value at `path` (dot separated) equals `expected`.
pub fn is(v: &Value, path: &str, expected: &Value) -> bool {
    path.split('.')
        .try_fold(v, |acc, key| acc.get(key))
        .is_some_and(|x| x == expected)
}

/// A number at `path`, 0 when absent.
pub fn num(v: &Value, path: &str) -> u64 {
    path.split('.')
        .try_fold(v, |acc, key| acc.get(key))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}
