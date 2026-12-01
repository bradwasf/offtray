//! The HTTP(S) server of the fake and its control API.

// Handlers return ready-made error replies; boxing them buys nothing in a test fake.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, LOCATION, RETRY_AFTER};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::faults::{Fault, FaultAction, FaultId, RequestRecord, Route};
use crate::mime;
use crate::oauth::{Consent, OAuthState, TokenBehaviour, TokenPair};
use crate::state::{ListQuery, Mailbox, MailboxError, SendAsEntry, SentRecord, StoredMessage};
use crate::tls::{TlsOptions, server_config};

/// Largest request body the fake reads (Gmail's own limit is 35 MB for
/// `messages.send` through the metadata URI).
const MAX_BODY: usize = 48 * 1024 * 1024;

/// Options of a fake instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeOptions {
    /// Address of the fake account (use a reserved domain).
    pub email: String,
    /// HTTPS mode; plain HTTP when `None`.
    pub tls: Option<TlsOptions>,
}

impl FakeOptions {
    pub fn plain(email: &str) -> Self {
        Self {
            email: email.to_owned(),
            tls: None,
        }
    }
}

/// Where a delivered message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliverOptions {
    /// Label ids; default `INBOX` + `UNREAD`.
    pub labels: Vec<String>,
    /// Epoch milliseconds; default now.
    pub internal_date: Option<i64>,
}

impl Default for DeliverOptions {
    fn default() -> Self {
        Self {
            labels: vec!["INBOX".to_owned(), "UNREAD".to_owned()],
            internal_date: None,
        }
    }
}

struct ActiveFault {
    id: u64,
    fault: Fault,
    release: watch::Sender<bool>,
}

struct Inner {
    mailbox: Mutex<Mailbox>,
    oauth: Mutex<OAuthState>,
    faults: Mutex<Vec<ActiveFault>>,
    log: Mutex<Vec<RequestRecord>>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    next_fault: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A running fake Gmail API + Google OAuth server on `127.0.0.1`.
pub struct FakeGmail {
    inner: Arc<Inner>,
    addr: SocketAddr,
    ca_pem: Option<String>,
    tls_host: Option<String>,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for FakeGmail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeGmail")
            .field("addr", &self.addr)
            .field("tls", &self.tls_host.is_some())
            .finish_non_exhaustive()
    }
}

impl Drop for FakeGmail {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Decrements the in-flight counter when a request ends.
struct InFlight<'a>(&'a Inner);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl FakeGmail {
    /// Starts a fake on an ephemeral loopback port.
    pub async fn start(options: FakeOptions) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("bind: {e}"))?;
        let addr = listener.local_addr().map_err(|e| format!("addr: {e}"))?;
        let (acceptor, ca_pem) = match &options.tls {
            Some(t) => {
                let (config, ca) = server_config(t)?;
                (Some(tokio_rustls::TlsAcceptor::from(config)), Some(ca))
            }
            None => (None, None),
        };
        let inner = Arc::new(Inner {
            mailbox: Mutex::new(Mailbox::new(&options.email)),
            oauth: Mutex::new(OAuthState::default()),
            faults: Mutex::new(Vec::new()),
            log: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            next_fault: AtomicU64::new(1),
        });
        let shared = Arc::clone(&inner);
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    continue;
                };
                let inner = Arc::clone(&shared);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req| {
                        let inner = Arc::clone(&inner);
                        async move { handle(&inner, req).await }
                    });
                    let builder = hyper::server::conn::http1::Builder::new();
                    match acceptor {
                        Some(acceptor) => {
                            if let Ok(tls) = acceptor.accept(tcp).await {
                                let _ = builder.serve_connection(TokioIo::new(tls), service).await;
                            }
                        }
                        None => {
                            let _ = builder.serve_connection(TokioIo::new(tcp), service).await;
                        }
                    }
                });
            }
        });
        Ok(Self {
            inner,
            addr,
            ca_pem,
            tls_host: options.tls.map(|t| t.host),
            task,
        })
    }

    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// PEM of the CA to trust in HTTPS mode.
    pub fn ca_pem(&self) -> Option<&str> {
        self.ca_pem.as_deref()
    }

    /// Host name of the certificate in HTTPS mode.
    pub fn tls_host(&self) -> Option<&str> {
        self.tls_host.as_deref()
    }

    /* ------------------------------------------------------------- oauth */

    pub fn register_client(&self, client_id: &str, secret: Option<&str>) {
        lock(&self.inner.oauth).register_client(client_id, secret);
    }

    /// Issues tokens without a consent flow (for adapter credentials).
    pub fn issue_tokens(&self, client_id: &str) -> TokenPair {
        lock(&self.inner.oauth).issue_tokens(client_id)
    }

    /// Simulates the owner approving `authorization_url` in a browser.
    pub fn consent(&self, authorization_url: &str) -> Result<Consent, String> {
        lock(&self.inner.oauth).consent(authorization_url)
    }

    pub fn set_token_behaviour(&self, behaviour: TokenBehaviour) {
        lock(&self.inner.oauth).behaviour = behaviour;
    }

    /// Revokes every token (the owner removed the app's access).
    pub fn revoke_all_tokens(&self) {
        lock(&self.inner.oauth).revoke_all();
    }

    /// Makes every access token expired; refresh tokens keep working.
    pub fn expire_access_tokens(&self) {
        lock(&self.inner.oauth).expire_access_tokens();
    }

    /// Number of `grant_type=refresh_token` requests seen.
    pub fn refresh_requests(&self) -> u64 {
        lock(&self.inner.oauth).refresh_requests
    }

    pub fn refresh_token_live(&self, token: &str) -> bool {
        lock(&self.inner.oauth).refresh_token_live(token)
    }

    /* ----------------------------------------------------------- mailbox */

    /// Runs `f` on the mailbox (for anything the helpers below do not cover).
    pub fn mailbox<R>(&self, f: impl FnOnce(&mut Mailbox) -> R) -> R {
        f(&mut lock(&self.inner.mailbox))
    }

    /// Delivers a message as an outside sender would; returns its id.
    pub fn deliver(&self, raw: Bytes, options: &DeliverOptions) -> String {
        let labels: BTreeSet<String> = options.labels.iter().cloned().collect();
        let date = options.internal_date.unwrap_or_else(now_ms);
        self.mailbox(|m| m.insert(raw, labels, date, None))
    }

    /// Label change made by another client (validated like `modify`).
    pub fn set_labels(&self, id: &str, add: &[&str], remove: &[&str]) -> Result<bool, String> {
        let add: Vec<String> = add.iter().map(|s| (*s).to_owned()).collect();
        let remove: Vec<String> = remove.iter().map(|s| (*s).to_owned()).collect();
        self.mailbox(|m| m.change_labels(id, &add, &remove, false))
            .map_err(|e| format!("{e:?}"))
    }

    /// Permanent deletion by another client.
    pub fn delete_message(&self, id: &str) -> bool {
        self.mailbox(|m| m.remove(id))
    }

    pub fn message(&self, id: &str) -> Option<StoredMessage> {
        self.mailbox(|m| m.messages.get(id).cloned())
    }

    pub fn find_by_message_id(&self, message_id: &str) -> Vec<String> {
        self.mailbox(|m| m.find_by_message_id(message_id))
    }

    pub fn create_label(&self, name: &str) -> String {
        self.mailbox(|m| m.create_label(name))
    }

    pub fn delete_label(&self, id: &str) -> bool {
        self.mailbox(|m| m.delete_label(id))
    }

    pub fn rename_label(&self, id: &str, name: &str) -> bool {
        self.mailbox(|m| m.rename_label(id, name))
    }

    /// Every `startHistoryId` before now becomes invalid (404).
    pub fn expire_history(&self) {
        self.mailbox(Mailbox::expire_history);
    }

    pub fn history_id(&self) -> u64 {
        self.mailbox(|m| m.history_id)
    }

    pub fn add_send_as(&self, entry: SendAsEntry) {
        self.mailbox(|m| m.send_as.push(entry));
    }

    /// Messages accepted by `messages.send`.
    pub fn sent(&self) -> Vec<SentRecord> {
        self.mailbox(|m| m.sent.clone())
    }

    /* ------------------------------------------------------------ faults */

    pub fn inject(&self, fault: Fault) -> FaultId {
        let id = self.inner.next_fault.fetch_add(1, Ordering::SeqCst);
        let (release, _) = watch::channel(false);
        lock(&self.inner.faults).push(ActiveFault { id, fault, release });
        FaultId(id)
    }

    /// Removes a fault and releases requests it stalls.
    pub fn remove_fault(&self, id: FaultId) {
        let mut faults = lock(&self.inner.faults);
        if let Some(pos) = faults.iter().position(|f| f.id == id.0) {
            let f = faults.remove(pos);
            let _ = f.release.send(true);
        }
    }

    pub fn clear_faults(&self) {
        let mut faults = lock(&self.inner.faults);
        for f in faults.drain(..) {
            let _ = f.release.send(true);
        }
    }

    /* --------------------------------------------------------------- log */

    pub fn requests(&self) -> Vec<RequestRecord> {
        lock(&self.inner.log).clone()
    }

    pub fn clear_requests(&self) {
        lock(&self.inner.log).clear();
    }

    /// Highest number of requests handled at the same time.
    pub fn max_in_flight(&self) -> usize {
        self.inner.max_in_flight.load(Ordering::SeqCst)
    }

    pub fn reset_max_in_flight(&self) {
        self.inner.max_in_flight.store(0, Ordering::SeqCst);
    }
}

/* ------------------------------------------------------------------ routing */

/// `(route, message/draft/label id)` of a request.
fn classify(method: &Method, path: &str) -> (Route, Option<String>) {
    if path == "/token" {
        return (Route::Token, None);
    }
    if path == "/revoke" {
        return (Route::Revoke, None);
    }
    let Some(rest) = path.strip_prefix("/gmail/v1/users/") else {
        return (Route::Unknown, None);
    };
    let segments: Vec<&str> = rest.split('/').collect();
    let id = |i: usize| segments.get(i).map(|s| (*s).to_owned());
    let route = match (method.as_str(), segments.get(1..).unwrap_or_default()) {
        ("GET", ["profile"]) => Route::Profile,
        ("GET", ["labels"]) => Route::LabelsList,
        ("GET", ["labels", _]) => return (Route::LabelsGet, id(2)),
        ("GET", ["messages"]) => Route::MessagesList,
        ("POST", ["messages", "send"]) => Route::MessagesSend,
        ("POST", ["messages", "batchModify"]) => Route::MessagesBatchModify,
        ("POST", ["messages", "batchDelete"]) => Route::MessagesBatchDelete,
        ("GET", ["messages", _]) => return (Route::MessagesGet, id(2)),
        ("DELETE", ["messages", _]) => return (Route::MessagesDelete, id(2)),
        ("POST", ["messages", _, "modify"]) => return (Route::MessagesModify, id(2)),
        ("POST", ["messages", _, "trash"]) => return (Route::MessagesTrash, id(2)),
        ("POST", ["messages", _, "untrash"]) => return (Route::MessagesUntrash, id(2)),
        ("GET", ["history"]) => Route::HistoryList,
        ("GET", ["drafts"]) => Route::DraftsList,
        ("POST", ["drafts"]) => Route::DraftsCreate,
        ("GET", ["drafts", _]) => return (Route::DraftsGet, id(2)),
        ("PUT", ["drafts", _]) => return (Route::DraftsUpdate, id(2)),
        ("DELETE", ["drafts", _]) => return (Route::DraftsDelete, id(2)),
        ("GET", ["settings", "sendAs"]) => Route::SendAsList,
        _ => Route::Unknown,
    };
    (route, None)
}

fn user_of(path: &str) -> Option<&str> {
    path.strip_prefix("/gmail/v1/users/")?.split('/').next()
}

type Reply = Response<Full<Bytes>>;

fn status_text(status: u16) -> &'static str {
    match status {
        400 => "INVALID_ARGUMENT",
        401 => "UNAUTHENTICATED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        409 => "ABORTED",
        429 => "RESOURCE_EXHAUSTED",
        500 => "INTERNAL",
        503 => "UNAVAILABLE",
        _ => "UNKNOWN",
    }
}

/// A Google-style error body.
pub fn google_error_body(status: u16, reason: &str, message: &str) -> Value {
    json!({
        "error": {
            "code": status,
            "message": message,
            "errors": [{ "message": message, "domain": "global", "reason": reason }],
            "status": status_text(status),
        }
    })
}

fn reply(status: u16, body: &Value, retry_after: Option<&str>) -> Reply {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(CONTENT_TYPE, "application/json; charset=UTF-8");
    if let Some(r) = retry_after {
        builder = builder.header(RETRY_AFTER, r);
    }
    let bytes = if status == 204 {
        Bytes::new()
    } else {
        Bytes::from(body.to_string())
    };
    builder
        .body(Full::new(bytes))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn err(status: u16, reason: &str, message: &str) -> Reply {
    reply(status, &google_error_body(status, reason, message), None)
}

fn not_found() -> Reply {
    err(404, "notFound", "Requested entity was not found.")
}

fn unauthorized() -> Reply {
    reply(
        401,
        &json!({
            "error": {
                "code": 401,
                "message": "Request had invalid authentication credentials. Expected OAuth 2 access token, login cookie or other valid authentication credential.",
                "errors": [{
                    "message": "Invalid Credentials",
                    "domain": "global",
                    "reason": "authError",
                    "location": "Authorization",
                    "locationType": "header"
                }],
                "status": "UNAUTHENTICATED"
            }
        }),
        None,
    )
}

/// Error returned to hyper to close the connection without a response.
#[derive(Debug)]
struct Dropped;

impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection dropped by fault injection")
    }
}

impl std::error::Error for Dropped {}

/// The first matching fault (consuming one use) and its release receiver.
fn take_fault(
    inner: &Inner,
    route: Route,
    format: Option<&str>,
) -> Option<(FaultAction, watch::Receiver<bool>)> {
    let mut faults = lock(&inner.faults);
    let mut pos = None;
    for (i, f) in faults.iter_mut().enumerate() {
        let matches = f.fault.matcher.route.is_none_or(|r| r == route)
            && f.fault
                .matcher
                .format
                .as_deref()
                .is_none_or(|want| format == Some(want));
        if !matches || f.fault.times == Some(0) {
            continue;
        }
        if f.fault.after > 0 {
            f.fault.after -= 1;
            continue;
        }
        pos = Some(i);
        break;
    }
    let pos = pos?;
    let action = faults[pos].fault.action.clone();
    let rx = faults[pos].release.subscribe();
    if let Some(n) = faults[pos].fault.times.as_mut() {
        *n = n.saturating_sub(1);
        if *n == 0 {
            let f = faults.remove(pos);
            // A stall consumed by its last use still waits for an explicit release.
            if matches!(action, FaultAction::Stall) {
                faults.insert(
                    pos,
                    ActiveFault {
                        id: f.id,
                        fault: Fault {
                            times: Some(0),
                            ..f.fault
                        },
                        release: f.release,
                    },
                );
            } else {
                let _ = f.release.send(true);
            }
        }
    }
    Some((action, rx))
}

fn params(query: &str) -> Vec<(String, String)> {
    form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

#[allow(clippy::too_many_lines)] // one arm per fault action
async fn handle(inner: &Inner, req: Request<Incoming>) -> Result<Reply, Dropped> {
    let n = inner.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    inner.max_in_flight.fetch_max(n, Ordering::SeqCst);
    let _guard = InFlight(inner);

    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let host = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned);
    let bearer = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::to_owned);
    let (route, id) = classify(&method, &path);
    let q = params(&query);
    let format = q
        .iter()
        .find(|(k, _)| k == "format")
        .map(|(_, v)| v.clone());
    lock(&inner.log).push(RequestRecord {
        method: method.to_string(),
        route,
        path: path.clone(),
        query: query.clone(),
        bearer_present: bearer.is_some(),
        host,
        at: Instant::now(),
    });

    let fault = take_fault(
        inner,
        route,
        format
            .as_deref()
            .or((route == Route::MessagesGet).then_some("full")),
    );
    let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return Ok(err(413, "badRequest", "Request too large")),
    };
    if let Some((action, mut release)) = fault {
        match action {
            FaultAction::GoogleError {
                status,
                reason,
                message,
                retry_after,
            } => {
                return Ok(reply(
                    status,
                    &google_error_body(status, &reason, &message),
                    retry_after.as_deref(),
                ));
            }
            FaultAction::Json {
                status,
                body,
                retry_after,
            } => return Ok(reply(status, &body, retry_after.as_deref())),
            FaultAction::Delay(d) => tokio::time::sleep(d).await,
            FaultAction::Stall => {
                let _ = release.wait_for(|released| *released).await;
            }
            FaultAction::DropAfterBody { process } => {
                if process {
                    let _ = dispatch(inner, route, id, &path, &q, bearer.as_deref(), &body);
                }
                return Err(Dropped);
            }
            FaultAction::MalformedJson => {
                return Ok(Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Full::new(Bytes::from_static(b"{\"truncated\": ")))
                    .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))));
            }
            FaultAction::Redirect { location } => {
                return Ok(Response::builder()
                    .status(StatusCode::FOUND)
                    .header(LOCATION, location)
                    .body(Full::new(Bytes::new()))
                    .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))));
            }
        }
    }
    Ok(dispatch(
        inner,
        route,
        id,
        &path,
        &q,
        bearer.as_deref(),
        &body,
    ))
}

#[allow(clippy::too_many_arguments)]
fn dispatch(
    inner: &Inner,
    route: Route,
    id: Option<String>,
    path: &str,
    q: &[(String, String)],
    bearer: Option<&str>,
    body: &Bytes,
) -> Reply {
    match route {
        Route::Token | Route::Revoke => {
            let form: HashMap<String, String> = form_urlencoded::parse(body).into_owned().collect();
            let mut oauth = lock(&inner.oauth);
            let (status, value) = if route == Route::Token {
                oauth.token(&form)
            } else {
                oauth.revoke(&form)
            };
            reply(status, &value, None)
        }
        Route::Unknown => not_found(),
        _ => {
            if !bearer.is_some_and(|b| lock(&inner.oauth).bearer_valid(b)) {
                return unauthorized();
            }
            let mut mailbox = lock(&inner.mailbox);
            let user = user_of(path).unwrap_or_default();
            if user != "me" && !user.eq_ignore_ascii_case(&mailbox.email) {
                return err(403, "forbidden", "Delegation denied.");
            }
            api(&mut mailbox, route, id.unwrap_or_default(), q, body)
        }
    }
}

fn param<'a>(q: &'a [(String, String)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn params_all(q: &[(String, String)], name: &str) -> Vec<String> {
    q.iter()
        .filter(|(k, _)| k == name || k == &format!("{name}[]"))
        .map(|(_, v)| v.clone())
        .collect()
}

fn max_results(q: &[(String, String)]) -> Result<usize, Reply> {
    match param(q, "maxResults") {
        None => Ok(100),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=500).contains(&n) => Ok(n),
            _ => Err(err(400, "invalidArgument", "Invalid maxResults")),
        },
    }
}

fn message_json(m: &StoredMessage, format: &str, metadata_headers: &[String]) -> Value {
    let mut v = json!({
        "id": m.id,
        "threadId": m.thread_id,
        "labelIds": m.labels.iter().collect::<Vec<_>>(),
        "snippet": mime::snippet(&m.raw),
        "sizeEstimate": m.raw.len(),
        "historyId": m.history_id.to_string(),
        "internalDate": m.internal_date.to_string(),
    });
    let Some(obj) = v.as_object_mut() else {
        return v;
    };
    match format {
        "metadata" => {
            let headers: Vec<Value> = m
                .headers
                .iter()
                .filter(|(name, _)| {
                    metadata_headers.is_empty()
                        || metadata_headers
                            .iter()
                            .any(|h| h.eq_ignore_ascii_case(name))
                })
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect();
            let mime_type = mime::field(&m.headers, "content-type")
                .map_or("text/plain", |c| {
                    c.split(';').next().unwrap_or("text/plain")
                })
                .trim()
                .to_ascii_lowercase();
            obj.insert(
                "payload".to_owned(),
                json!({ "partId": "", "mimeType": mime_type, "filename": "", "headers": headers }),
            );
        }
        "raw" => {
            obj.insert("raw".to_owned(), Value::String(URL_SAFE.encode(&m.raw)));
        }
        _ => {}
    }
    v
}

fn decode_raw(value: Option<&Value>) -> Option<Bytes> {
    let s = value?.as_str()?;
    let trimmed = s.trim_end_matches('=');
    URL_SAFE_NO_PAD.decode(trimmed).ok().map(Bytes::from)
}

fn parse_list_query(q: &[(String, String)]) -> Result<ListQuery, Reply> {
    let mut query = ListQuery {
        label_ids: params_all(q, "labelIds"),
        include_spam_trash: param(q, "includeSpamTrash") == Some("true"),
        ..ListQuery::default()
    };
    if let Some(text) = param(q, "q") {
        for token in text.split_whitespace() {
            if let Some(v) = token.strip_prefix("after:") {
                query.after_secs = Some(
                    v.parse()
                        .map_err(|_| err(400, "invalidArgument", "Invalid query"))?,
                );
            } else if let Some(v) = token.strip_prefix("before:") {
                query.before_secs = Some(
                    v.parse()
                        .map_err(|_| err(400, "invalidArgument", "Invalid query"))?,
                );
            } else if let Some(v) = token.strip_prefix("rfc822msgid:") {
                query.rfc822_message_id = Some(v.to_owned());
            } else if token == "in:anywhere" {
                query.include_spam_trash = true;
            } else {
                return Err(err(
                    400,
                    "invalidArgument",
                    "Query not supported by the fake",
                ));
            }
        }
    }
    Ok(query)
}

fn draft_json(mailbox: &Mailbox, draft_id: &str) -> Value {
    let message = mailbox
        .drafts
        .get(draft_id)
        .and_then(|mid| mailbox.messages.get(mid));
    match message {
        Some(m) => json!({
            "id": draft_id,
            "message": { "id": m.id, "threadId": m.thread_id, "labelIds": m.labels.iter().collect::<Vec<_>>() }
        }),
        None => json!({ "id": draft_id }),
    }
}

fn mailbox_err(e: &MailboxError) -> Reply {
    match e {
        MailboxError::NotFound => not_found(),
        MailboxError::Invalid(m) => err(400, "invalidArgument", m),
    }
}

#[allow(clippy::too_many_lines)] // one arm per endpoint
fn api(
    mailbox: &mut Mailbox,
    route: Route,
    id: String,
    q: &[(String, String)],
    body: &Bytes,
) -> Reply {
    let json_body = || serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let ids = |v: &Value, key: &str| -> Vec<String> {
        v.get(key).and_then(Value::as_array).map_or_default(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
    };
    match route {
        Route::Profile => reply(
            200,
            &json!({
                "emailAddress": mailbox.email,
                "messagesTotal": mailbox.messages.len(),
                "threadsTotal": mailbox.messages.values().map(|m| m.thread_id.as_str()).collect::<BTreeSet<_>>().len(),
                "historyId": mailbox.history_id.to_string(),
            }),
            None,
        ),
        Route::LabelsList | Route::LabelsGet => {
            let to_json = |l: &crate::state::Label| {
                let mut v = json!({
                    "id": l.id,
                    "name": l.name,
                    "type": if l.system { "system" } else { "user" },
                });
                if let Some(obj) = v.as_object_mut() {
                    if let Some(x) = &l.label_list_visibility {
                        obj.insert("labelListVisibility".to_owned(), Value::String(x.clone()));
                    }
                    if let Some(x) = &l.message_list_visibility {
                        obj.insert("messageListVisibility".to_owned(), Value::String(x.clone()));
                    }
                }
                v
            };
            if route == Route::LabelsGet {
                return mailbox
                    .labels
                    .get(&id)
                    .map_or_else(not_found, |l| reply(200, &to_json(l), None));
            }
            let labels: Vec<Value> = mailbox.labels.values().map(to_json).collect();
            reply(200, &json!({ "labels": labels }), None)
        }
        Route::MessagesList => {
            let query = match parse_list_query(q) {
                Ok(x) => x,
                Err(r) => return r,
            };
            let max = match max_results(q) {
                Ok(x) => x,
                Err(r) => return r,
            };
            let page = mailbox.list(&query, max, param(q, "pageToken"));
            let mut v = json!({ "resultSizeEstimate": page.result_size_estimate });
            if let Some(obj) = v.as_object_mut() {
                if !page.ids.is_empty() {
                    let list: Vec<Value> = page
                        .ids
                        .iter()
                        .map(|(i, t)| json!({ "id": i, "threadId": t }))
                        .collect();
                    obj.insert("messages".to_owned(), Value::Array(list));
                }
                if let Some(t) = page.next_page_token {
                    obj.insert("nextPageToken".to_owned(), Value::String(t));
                }
            }
            reply(200, &v, None)
        }
        Route::MessagesGet => {
            let format = param(q, "format").unwrap_or("full");
            if !matches!(format, "minimal" | "metadata" | "raw") {
                return err(400, "invalidArgument", "format not implemented by the fake");
            }
            let headers = params_all(q, "metadataHeaders");
            mailbox.messages.get(&id).map_or_else(not_found, |m| {
                reply(200, &message_json(m, format, &headers), None)
            })
        }
        Route::MessagesModify => {
            let v = json_body();
            let (add, remove) = (ids(&v, "addLabelIds"), ids(&v, "removeLabelIds"));
            if add.len() > 100 || remove.len() > 100 {
                return err(400, "invalidArgument", "Too many labels");
            }
            match mailbox.change_labels(&id, &add, &remove, true) {
                Ok(_) => mailbox.messages.get(&id).map_or_else(not_found, |m| {
                    reply(200, &message_json(m, "minimal", &[]), None)
                }),
                Err(e) => mailbox_err(&e),
            }
        }
        Route::MessagesBatchModify => {
            let v = json_body();
            let targets = ids(&v, "ids");
            let (add, remove) = (ids(&v, "addLabelIds"), ids(&v, "removeLabelIds"));
            if targets.is_empty() || targets.len() > 1000 {
                return err(400, "invalidArgument", "ids must have 1 to 1000 entries");
            }
            for l in add.iter().chain(&remove) {
                if let Err(e) = mailbox.check_label(l) {
                    return mailbox_err(&e);
                }
            }
            if targets.iter().any(|t| !mailbox.messages.contains_key(t)) {
                return not_found();
            }
            for t in &targets {
                let _ = mailbox.change_labels(t, &add, &remove, false);
            }
            reply(204, &Value::Null, None)
        }
        Route::MessagesTrash | Route::MessagesUntrash => {
            let (add, remove) = if route == Route::MessagesTrash {
                (vec!["TRASH".to_owned()], vec!["SPAM".to_owned()])
            } else {
                (Vec::new(), vec!["TRASH".to_owned()])
            };
            match mailbox.change_labels(&id, &add, &remove, false) {
                Ok(_) => mailbox.messages.get(&id).map_or_else(not_found, |m| {
                    reply(200, &message_json(m, "minimal", &[]), None)
                }),
                Err(e) => mailbox_err(&e),
            }
        }
        Route::MessagesDelete | Route::MessagesBatchDelete => err(
            403,
            "insufficientPermissions",
            "Request had insufficient authentication scopes.",
        ),
        Route::HistoryList => {
            let Some(start) = param(q, "startHistoryId").and_then(|s| s.parse::<u64>().ok()) else {
                return err(400, "invalidArgument", "Missing startHistoryId");
            };
            let max = match max_results(q) {
                Ok(x) => x,
                Err(r) => return r,
            };
            let types = params_all(q, "historyTypes");
            match mailbox.history_page(
                start,
                max,
                &types,
                param(q, "labelId"),
                param(q, "pageToken"),
            ) {
                Ok(page) => {
                    let records: Vec<Value> = page
                        .records
                        .iter()
                        .map(|r| {
                            let message = json!({ "id": r.message_id, "threadId": r.thread_id, "labelIds": r.labels_after });
                            let mut v = json!({ "id": r.id.to_string(), "messages": [ { "id": r.message_id, "threadId": r.thread_id } ] });
                            if let Some(obj) = v.as_object_mut() {
                                let (key, entry) = match &r.kind {
                                    crate::state::HistoryKind::Added => ("messagesAdded", json!({ "message": message })),
                                    crate::state::HistoryKind::Deleted => ("messagesDeleted", json!({ "message": { "id": r.message_id, "threadId": r.thread_id } })),
                                    crate::state::HistoryKind::LabelsAdded(l) => ("labelsAdded", json!({ "message": message, "labelIds": l })),
                                    crate::state::HistoryKind::LabelsRemoved(l) => ("labelsRemoved", json!({ "message": message, "labelIds": l })),
                                };
                                obj.insert(key.to_owned(), json!([entry]));
                            }
                            v
                        })
                        .collect();
                    let mut v = json!({ "historyId": page.history_id.to_string() });
                    if let Some(obj) = v.as_object_mut() {
                        if !records.is_empty() {
                            obj.insert("history".to_owned(), Value::Array(records));
                        }
                        if let Some(t) = page.next_page_token {
                            obj.insert("nextPageToken".to_owned(), Value::String(t));
                        }
                    }
                    reply(200, &v, None)
                }
                Err(e) => mailbox_err(&e),
            }
        }
        Route::DraftsList => {
            let max = match max_results(q) {
                Ok(x) => x,
                Err(r) => return r,
            };
            let after = param(q, "pageToken").unwrap_or_default().to_owned();
            let all: Vec<&String> = mailbox.drafts.keys().filter(|d| **d > after).collect();
            let page: Vec<Value> = all
                .iter()
                .take(max)
                .map(|d| {
                    let m = mailbox.drafts.get(*d).cloned().unwrap_or_default();
                    let t = mailbox
                        .messages
                        .get(&m)
                        .map_or_default(|x| x.thread_id.clone());
                    json!({ "id": d, "message": { "id": m, "threadId": t } })
                })
                .collect();
            let mut v = json!({ "resultSizeEstimate": mailbox.drafts.len() });
            if let Some(obj) = v.as_object_mut() {
                if all.len() > page.len()
                    && let Some(last) = all.get(page.len() - 1)
                {
                    obj.insert("nextPageToken".to_owned(), Value::String((*last).clone()));
                }
                if !page.is_empty() {
                    obj.insert("drafts".to_owned(), Value::Array(page));
                }
            }
            reply(200, &v, None)
        }
        Route::DraftsGet => {
            if mailbox.drafts.contains_key(&id) {
                reply(200, &draft_json(mailbox, &id), None)
            } else {
                not_found()
            }
        }
        Route::DraftsCreate | Route::DraftsUpdate => {
            let v = json_body();
            let message = v.get("message");
            let Some(raw) = decode_raw(message.and_then(|m| m.get("raw"))) else {
                return err(400, "invalidArgument", "Missing draft message");
            };
            let thread = message
                .and_then(|m| m.get("threadId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let draft_id = if route == Route::DraftsCreate {
                mailbox.create_draft(raw, thread, now_ms())
            } else {
                if let Err(e) = mailbox.update_draft(&id, raw, thread, now_ms()) {
                    return mailbox_err(&e);
                }
                id
            };
            reply(200, &draft_json(mailbox, &draft_id), None)
        }
        Route::DraftsDelete => match mailbox.delete_draft(&id) {
            Ok(()) => reply(204, &Value::Null, None),
            Err(e) => mailbox_err(&e),
        },
        Route::MessagesSend => {
            let v = json_body();
            let Some(raw) = decode_raw(v.get("raw")) else {
                return err(
                    400,
                    "invalidArgument",
                    "'raw' RFC822 payload message string or uploading message via /upload/* URL required",
                );
            };
            let headers = mime::header_fields(&raw);
            let has_recipient = ["to", "cc", "bcc"]
                .iter()
                .any(|n| mime::field(&headers, n).is_some_and(|x| !mime::addresses(x).is_empty()));
            if !has_recipient {
                return err(400, "invalidArgument", "Recipient address required");
            }
            let thread = v.get("threadId").and_then(Value::as_str).map(str::to_owned);
            if let Some(t) = &thread
                && !mailbox.messages.values().any(|m| &m.thread_id == t)
            {
                return not_found();
            }
            let record = mailbox.send(raw, thread, now_ms());
            reply(
                200,
                &json!({ "id": record.id, "threadId": record.thread_id, "labelIds": ["SENT"] }),
                None,
            )
        }
        Route::SendAsList => {
            let list: Vec<Value> = mailbox
                .send_as
                .iter()
                .map(|s| {
                    let mut v = json!({
                        "sendAsEmail": s.send_as_email,
                        "displayName": s.display_name,
                        "replyToAddress": "",
                        "signature": "",
                        "isPrimary": s.is_primary,
                        "isDefault": s.is_default,
                        "treatAsAlias": !s.is_primary,
                    });
                    if let (Some(status), Some(obj)) = (&s.verification_status, v.as_object_mut()) {
                        obj.insert(
                            "verificationStatus".to_owned(),
                            Value::String(status.clone()),
                        );
                    }
                    v
                })
                .collect();
            reply(200, &json!({ "sendAs": list }), None)
        }
        Route::Token | Route::Revoke | Route::Unknown => not_found(),
    }
}

impl From<Infallible> for Dropped {
    fn from(e: Infallible) -> Self {
        match e {}
    }
}
