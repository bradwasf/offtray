//! The HTTP(S) server of the fake and its control API.

// Handlers return ready-made error replies; boxing them buys nothing in a test fake.
#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, IF_MATCH, LOCATION, RETRY_AFTER};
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
use crate::state::{
    DeleteRecord, DeltaError, DeltaItem, DeltaPage, FlagStatus, Mailbox, SentRecord, StoredMessage,
    parse_iso,
};
use crate::tls::{TlsOptions, server_config};

/// Largest request body the fake reads.
const MAX_BODY: usize = 48 * 1024 * 1024;
/// Graph's limit for a request carrying a MIME message (`sendMail`,
/// creating a message): 4 MB.
pub const MAX_MIME_REQUEST: usize = 4 * 1024 * 1024;
/// Default page size of delta queries without `odata.maxpagesize`.
const DEFAULT_PAGE: usize = 10;

/// Options of a fake instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeOptions {
    /// Address of the fake account (use a reserved domain).
    pub email: String,
    /// HTTPS mode; plain HTTP when `None`.
    pub tls: Option<TlsOptions>,
    /// Create the well-known Archive folder.
    pub with_archive: bool,
    /// Answer `429` (`ApplicationThrottled`, `Retry-After: 1`) beyond this
    /// many Graph requests in flight (Outlook allows 4 per app and mailbox).
    pub concurrency_limit: Option<usize>,
}

impl FakeOptions {
    pub fn plain(email: &str) -> Self {
        Self {
            email: email.to_owned(),
            tls: None,
            with_archive: true,
            concurrency_limit: None,
        }
    }
}

/// Where a delivered message goes and how it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliverOptions {
    /// Folder id or well-known name; default `inbox`.
    pub folder: String,
    /// Epoch milliseconds; default now.
    pub received_ms: Option<i64>,
    pub is_read: bool,
    pub flagged: bool,
}

impl Default for DeliverOptions {
    fn default() -> Self {
        Self {
            folder: "inbox".to_owned(),
            received_ms: None,
            is_read: false,
            flagged: false,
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
    api_in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    next_fault: AtomicU64,
    scheme: &'static str,
    concurrency_limit: Option<usize>,
    /// Origin used in `@odata.nextLink`/`deltaLink` instead of the request's.
    link_origin: Mutex<Option<String>>,
    /// `mail` of `GET /me`; `None` reports `null` (some personal accounts).
    profile_mail: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A running fake Microsoft Graph + identity platform on `127.0.0.1`.
pub struct FakeGraph {
    inner: Arc<Inner>,
    addr: SocketAddr,
    ca_pem: Option<String>,
    tls_host: Option<String>,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for FakeGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeGraph")
            .field("addr", &self.addr)
            .field("tls", &self.tls_host.is_some())
            .finish_non_exhaustive()
    }
}

impl Drop for FakeGraph {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Decrements an in-flight counter when a request ends.
struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl FakeGraph {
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
            mailbox: Mutex::new(Mailbox::new(&options.email, options.with_archive)),
            oauth: Mutex::new(OAuthState::default()),
            faults: Mutex::new(Vec::new()),
            log: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
            api_in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            next_fault: AtomicU64::new(1),
            scheme: if options.tls.is_some() {
                "https"
            } else {
                "http"
            },
            concurrency_limit: options.concurrency_limit,
            link_origin: Mutex::new(None),
            profile_mail: Mutex::new(Some(options.email.clone())),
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

    /// Registers a public client (no secret) accepting any redirect URI.
    pub fn register_client(&self, client_id: &str) {
        lock(&self.inner.oauth).register_client(client_id);
    }

    /// Restricts the client to registered redirect URIs (loopback ports ignored).
    pub fn register_redirect(&self, client_id: &str, uri: &str) {
        lock(&self.inner.oauth).register_redirect(client_id, uri);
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

    /// Revokes every token (the owner removed the app's consent).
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

    /// Tenant path segments of every token request, in order.
    pub fn token_tenants(&self) -> Vec<String> {
        lock(&self.inner.oauth).token_tenants.clone()
    }

    /// `scope` parameters of every token request, in order.
    pub fn token_scopes(&self) -> Vec<Option<String>> {
        lock(&self.inner.oauth).token_scopes.clone()
    }

    /* ----------------------------------------------------------- mailbox */

    /// Runs `f` on the mailbox (for anything the helpers below do not cover).
    pub fn mailbox<R>(&self, f: impl FnOnce(&mut Mailbox) -> R) -> R {
        f(&mut lock(&self.inner.mailbox))
    }

    /// Delivers a message as an outside sender would; returns its id.
    pub fn deliver(&self, raw: Bytes, options: &DeliverOptions) -> String {
        let received = options.received_ms.unwrap_or_else(now_ms);
        self.mailbox(|m| {
            let folder = m
                .folder(&options.folder)
                .map_or_else(|| options.folder.clone(), |f| f.id.clone());
            let flag = if options.flagged {
                FlagStatus::Flagged
            } else {
                FlagStatus::NotFlagged
            };
            m.insert(raw, &folder, received, options.is_read, flag, false)
        })
    }

    /// Read state and flag changed by another client.
    pub fn set_flags(&self, id: &str, is_read: Option<bool>, flag: Option<FlagStatus>) -> bool {
        self.mailbox(|m| m.update(id, is_read, flag))
    }

    /// A move made by another client (folder id or well-known name).
    pub fn move_message(&self, id: &str, folder: &str) -> bool {
        self.mailbox(|m| match m.folder(folder).map(|f| f.id.clone()) {
            Some(f) => m.move_to(id, &f),
            None => false,
        })
    }

    /// Deletion by another client.
    pub fn delete_message(&self, id: &str) -> bool {
        self.mailbox(|m| m.remove(id))
    }

    pub fn message(&self, id: &str) -> Option<StoredMessage> {
        self.mailbox(|m| m.messages.get(id).cloned())
    }

    pub fn find_by_message_id(&self, message_id: &str) -> Vec<String> {
        self.mailbox(|m| m.find_by_message_id(message_id))
    }

    /// Id of a well-known folder (`inbox`, `archive`, `sentitems`, ...).
    pub fn well_known_id(&self, name: &str) -> Option<String> {
        self.mailbox(|m| m.well_known_id(name))
    }

    pub fn create_folder(&self, name: &str) -> String {
        self.mailbox(|m| m.create_folder(name))
    }

    pub fn create_child_folder(&self, name: &str, parent_id: &str) -> String {
        self.mailbox(|m| m.create_folder_in(name, parent_id))
    }

    pub fn delete_folder(&self, id: &str) -> bool {
        self.mailbox(|m| m.delete_folder(id))
    }

    pub fn rename_folder(&self, id: &str, name: &str) -> bool {
        self.mailbox(|m| m.rename_folder(id, name))
    }

    /// Every delta token becomes invalid (`410 Gone`, `SyncStateNotFound`).
    pub fn expire_delta_tokens(&self) {
        self.mailbox(Mailbox::expire_delta_tokens);
    }

    /// Messages accepted by `sendMail`.
    pub fn sent(&self) -> Vec<SentRecord> {
        self.mailbox(|m| m.sent.clone())
    }

    /// `DELETE /me/messages/{id}` requests carried out.
    pub fn deletes(&self) -> Vec<DeleteRecord> {
        self.mailbox(|m| m.deletes.clone())
    }

    /// `permanentDelete` requests (always refused).
    pub fn permanent_delete_attempts(&self) -> u64 {
        self.mailbox(|m| m.permanent_delete_attempts)
    }

    /// Message delta pages of `page` items whatever the client asks for.
    pub fn set_message_page_override(&self, page: Option<usize>) {
        self.mailbox(|m| m.message_page_override = page);
    }

    /// Makes `@odata.nextLink`/`deltaLink` point at another origin (to test
    /// that clients refuse to follow them).
    pub fn set_link_origin(&self, origin: Option<&str>) {
        *lock(&self.inner.link_origin) = origin.map(str::to_owned);
    }

    /// The `mail` property of `GET /me` (`None` reports `null`).
    pub fn set_profile_mail(&self, mail: Option<&str>) {
        *lock(&self.inner.profile_mail) = mail.map(str::to_owned);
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

/// Percent-decodes one path segment (no `+` handling: this is a path).
fn decode_segment(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `(route, id)` of a request; for the token endpoint the id is the tenant.
fn classify(method: &Method, path: &str) -> (Route, Option<String>) {
    // Graph paths are case-insensitive, and links use the key syntax
    // `mailfolders('<id>')` as well as `mailFolders/<id>`.
    let mut segments: Vec<String> = Vec::new();
    for raw in path.trim_start_matches('/').split('/') {
        let seg = decode_segment(raw);
        let lower = seg.to_ascii_lowercase();
        if let Some(key) = lower
            .strip_prefix("mailfolders('")
            .and_then(|_| seg.get("mailfolders('".len()..seg.len().saturating_sub(2)))
            .filter(|_| seg.ends_with("')"))
        {
            segments.push("mailFolders".to_owned());
            segments.push(key.to_owned());
            continue;
        }
        segments.push(match lower.as_str() {
            "mailfolders" => "mailFolders".to_owned(),
            "sendmail" => "sendMail".to_owned(),
            "permanentdelete" => "permanentDelete".to_owned(),
            "me" | "messages" | "delta" | "move" | "copy" | "$value" | "oauth2" | "token" => lower,
            _ => seg,
        });
    }
    let s: Vec<&str> = segments.iter().map(String::as_str).collect();
    let id = |i: usize| s.get(i).map(|v| (*v).to_owned());
    match (method.as_str(), s.as_slice()) {
        ("POST", [tenant, "oauth2", "v2.0", "token"]) => (Route::Token, Some((*tenant).to_owned())),
        ("GET", ["v1.0", "me"]) => (Route::Me, None),
        ("GET", ["v1.0", "me", "mailFolders", "delta"]) => (Route::FoldersDelta, None),
        ("GET", ["v1.0", "me", "mailFolders", _]) => (Route::FolderGet, id(3)),
        ("GET", ["v1.0", "me", "mailFolders", _, "messages", "delta"]) => {
            (Route::MessagesDelta, id(3))
        }
        ("POST", ["v1.0", "me", "messages"]) => (Route::MessageCreate, None),
        ("POST", ["v1.0", "me", "sendMail"]) => (Route::SendMail, None),
        ("GET", ["v1.0", "me", "messages", _]) => (Route::MessageGet, id(3)),
        ("PATCH", ["v1.0", "me", "messages", _]) => (Route::MessagePatch, id(3)),
        ("DELETE", ["v1.0", "me", "messages", _]) => (Route::MessageDelete, id(3)),
        ("GET", ["v1.0", "me", "messages", _, "$value"]) => (Route::MessageValue, id(3)),
        ("POST", ["v1.0", "me", "messages", _, "move"]) => (Route::MessageMove, id(3)),
        ("POST", ["v1.0", "me", "messages", _, "copy"]) => (Route::MessageCopy, id(3)),
        ("POST", ["v1.0", "me", "messages", _, "permanentDelete"]) => {
            (Route::MessagePermanentDelete, id(3))
        }
        _ => (Route::Unknown, None),
    }
}

type Reply = Response<Full<Bytes>>;

/// A Graph-style error body.
pub fn graph_error_body(code: &str, message: &str) -> Value {
    json!({
        "error": {
            "code": code,
            "message": message,
            "innerError": {
                "date": "2026-01-01T00:00:00",
                "request-id": "00000000-0000-4000-8000-0000000000aa",
                "client-request-id": "00000000-0000-4000-8000-0000000000bb",
            }
        }
    })
}

fn reply(status: u16, body: &Value, retry_after: Option<&str>) -> Reply {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(CONTENT_TYPE, "application/json");
    if let Some(r) = retry_after {
        builder = builder.header(RETRY_AFTER, r);
    }
    let bytes = if matches!(status, 202 | 204) {
        Bytes::new()
    } else {
        Bytes::from(body.to_string())
    };
    builder
        .body(Full::new(bytes))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn err(status: u16, code: &str, message: &str) -> Reply {
    reply(status, &graph_error_body(code, message), None)
}

fn not_found() -> Reply {
    err(
        404,
        "ErrorItemNotFound",
        "The specified object was not found in the store.",
    )
}

fn bad_request(message: &str) -> Reply {
    err(400, "ErrorInvalidRequest", message)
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
fn take_fault(inner: &Inner, route: Route) -> Option<(FaultAction, watch::Receiver<bool>)> {
    let mut faults = lock(&inner.faults);
    let mut pos = None;
    for (i, f) in faults.iter_mut().enumerate() {
        let matches = f.fault.matcher.route.is_none_or(|r| r == route);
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

/// What one request carried, for `dispatch`.
struct Req {
    route: Route,
    id: Option<String>,
    query: Vec<(String, String)>,
    bearer: Option<String>,
    prefer: String,
    content_type: Option<String>,
    /// `scheme://host` the client addressed.
    origin: String,
    /// `If-Match` precondition, if any.
    if_match: Option<String>,
    body: Bytes,
}

#[allow(clippy::too_many_lines)] // one arm per fault action
async fn handle(inner: &Inner, req: Request<Incoming>) -> Result<Reply, Dropped> {
    let n = inner.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    inner.max_in_flight.fetch_max(n, Ordering::SeqCst);
    let _guard = InFlight(&inner.in_flight);

    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let header = |name| {
        req.headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .map(str::to_owned)
    };
    let host = header(HOST);
    let bearer = header(AUTHORIZATION).and_then(|h| h.strip_prefix("Bearer ").map(str::to_owned));
    let content_type = header(CONTENT_TYPE);
    let if_match = header(IF_MATCH);
    let prefer = req
        .headers()
        .get_all("prefer")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ");
    let (route, id) = classify(&method, &path);
    lock(&inner.log).push(RequestRecord {
        method: method.to_string(),
        route,
        path: path.clone(),
        query: query.clone(),
        bearer_present: bearer.is_some(),
        host: host.clone(),
        prefer: prefer.clone(),
        content_type: content_type.clone(),
        at: Instant::now(),
    });
    let _api_guard = route.is_api().then(|| {
        inner.api_in_flight.fetch_add(1, Ordering::SeqCst);
        InFlight(&inner.api_in_flight)
    });

    let fault = take_fault(inner, route);
    let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return Ok(err(413, "RequestEntityTooLarge", "Request too large")),
    };
    let request = Req {
        route,
        id,
        query: form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect(),
        bearer,
        prefer,
        content_type,
        origin: format!("{}://{}", inner.scheme, host.unwrap_or_default()),
        if_match,
        body,
    };
    if let Some((action, mut release)) = fault {
        match action {
            FaultAction::GraphError {
                status,
                code,
                message,
                retry_after,
            } => {
                return Ok(reply(
                    status,
                    &graph_error_body(&code, &message),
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
                    let _ = dispatch(inner, &request);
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
    if route.is_api()
        && let Some(limit) = inner.concurrency_limit
        && inner.api_in_flight.load(Ordering::SeqCst) > limit
    {
        return Ok(reply(
            429,
            &graph_error_body(
                "ApplicationThrottled",
                "Application is over its MailboxConcurrency limit.",
            ),
            Some("1"),
        ));
    }
    Ok(dispatch(inner, &request))
}

fn param<'a>(q: &'a [(String, String)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn max_page_size(prefer: &str) -> usize {
    prefer
        .split(',')
        .find_map(|p| p.trim().strip_prefix("odata.maxpagesize="))
        .and_then(|n| n.trim().parse::<usize>().ok())
        .map_or(DEFAULT_PAGE, |n| n.clamp(1, 1000))
}

fn dispatch(inner: &Inner, req: &Req) -> Reply {
    match req.route {
        Route::Token => {
            let form: HashMap<String, String> =
                form_urlencoded::parse(&req.body).into_owned().collect();
            let tenant = req.id.clone().unwrap_or_default();
            let (status, value) = lock(&inner.oauth).token(&tenant, &form);
            reply(status, &value, None)
        }
        Route::Unknown => err(
            400,
            "BadRequest",
            "Resource not found for the segment of the request.",
        ),
        _ => {
            if !req
                .bearer
                .as_deref()
                .is_some_and(|b| lock(&inner.oauth).bearer_valid(b))
            {
                return err(
                    401,
                    "InvalidAuthenticationToken",
                    "Access token has expired or is not yet valid.",
                );
            }
            if !req.prefer.contains("IdType=\"ImmutableId\"") {
                // The fake models immutable ids only; a client that does
                // not ask for them would see ids change on every move.
                return bad_request("The fake requires Prefer: IdType=\"ImmutableId\".");
            }
            let link_origin = lock(&inner.link_origin)
                .clone()
                .unwrap_or_else(|| req.origin.clone());
            let profile_mail = lock(&inner.profile_mail).clone();
            let mut mailbox = lock(&inner.mailbox);
            api(&mut mailbox, req, &link_origin, profile_mail.as_deref())
        }
    }
}

fn delta_reply(page: DeltaPage, base: &str, kind: &str) -> Reply {
    let value: Vec<Value> = page
        .items
        .into_iter()
        .map(|i| match i {
            DeltaItem::Upsert(v) => v,
            DeltaItem::Removed(id) => json!({
                "@odata.type": format!("#microsoft.graph.{kind}"),
                "id": id,
                "@removed": { "reason": "deleted" },
            }),
        })
        .collect();
    let mut body = json!({
        "@odata.context": format!("https://graph.microsoft.com/v1.0/$metadata#Collection({kind})"),
        "value": value,
    });
    if let Some(obj) = body.as_object_mut() {
        if let Some(t) = page.next {
            obj.insert(
                "@odata.nextLink".to_owned(),
                Value::String(format!("{base}?$skiptoken={t}")),
            );
        }
        if let Some(t) = page.delta {
            obj.insert(
                "@odata.deltaLink".to_owned(),
                Value::String(format!("{base}?$deltatoken={t}")),
            );
        }
    }
    reply(200, &body, None)
}

fn delta_error(e: DeltaError) -> Reply {
    match e {
        DeltaError::Expired => err(
            410,
            "SyncStateNotFound",
            "The sync state generation is not found.",
        ),
        DeltaError::Malformed => err(400, "SyncStateInvalid", "The sync state is invalid."),
        DeltaError::NoFolder => not_found(),
    }
}

/// `receivedDateTime ge|gt <iso>` (the only filter delta supports).
fn parse_filter(filter: &str) -> Option<i64> {
    let mut parts = filter.split_whitespace();
    if parts.next()? != "receivedDateTime" {
        return None;
    }
    let op = parts.next()?;
    let at = parse_iso(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    match op {
        "ge" => Some(at),
        "gt" => Some(at + 1),
        _ => None,
    }
}

fn decode_mime(req: &Req) -> Result<Bytes, Reply> {
    if req.body.len() > MAX_MIME_REQUEST {
        return Err(err(
            413,
            "ErrorRequestEntityTooLarge",
            "The request is larger than 4 MB.",
        ));
    }
    if !req
        .content_type
        .as_deref()
        .is_some_and(|c| c.to_ascii_lowercase().starts_with("text/plain"))
    {
        return Err(bad_request("The fake accepts MIME content only."));
    }
    let text: String = String::from_utf8_lossy(&req.body)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    STANDARD.decode(text).map(Bytes::from).map_err(|_| {
        err(
            400,
            "ErrorMimeContentInvalidBase64String",
            "Invalid base64 string for MIME content.",
        )
    })
}

fn body_json(req: &Req) -> Result<Value, Reply> {
    serde_json::from_slice(&req.body)
        .map_err(|_| bad_request("Unable to read JSON request payload."))
}

#[allow(clippy::too_many_lines)] // one arm per route
fn api(mailbox: &mut Mailbox, req: &Req, link_origin: &str, profile_mail: Option<&str>) -> Reply {
    let id = req.id.clone().unwrap_or_default();
    let select = param(&req.query, "$select");
    match req.route {
        Route::Me => reply(
            200,
            &json!({
                "id": "00000000-0000-4000-8000-0000000000cc",
                "displayName": mailbox.display_name,
                "mail": profile_mail,
                "userPrincipalName": mailbox.email,
            }),
            None,
        ),
        Route::FolderGet => match mailbox.folder(&id) {
            Some(f) => reply(200, &mailbox.folder_json(f), None),
            None => not_found(),
        },
        Route::FoldersDelta => {
            let page = max_page_size(&req.prefer);
            match mailbox.folders_delta(
                param(&req.query, "$skiptoken"),
                param(&req.query, "$deltatoken"),
                page,
            ) {
                Ok(p) => delta_reply(
                    p,
                    &format!("{link_origin}/v1.0/me/mailFolders/delta"),
                    "mailFolder",
                ),
                Err(e) => delta_error(e),
            }
        }
        Route::MessagesDelta => {
            let ge = match param(&req.query, "$filter") {
                Some(f) => match parse_filter(f) {
                    Some(v) => Some(v),
                    None => {
                        return err(
                            400,
                            "ErrorInvalidUrlQueryFilter",
                            "The query filter contains one or more invalid nodes.",
                        );
                    }
                },
                None => None,
            };
            let page = mailbox
                .message_page_override
                .unwrap_or_else(|| max_page_size(&req.prefer));
            let Some(folder_id) = mailbox.folder(&id).map(|f| f.id.clone()) else {
                return not_found();
            };
            match mailbox.messages_delta(
                &folder_id,
                param(&req.query, "$skiptoken"),
                param(&req.query, "$deltatoken"),
                ge,
                select,
                page,
            ) {
                Ok(p) => delta_reply(
                    p,
                    &format!(
                        "{link_origin}/v1.0/me/mailfolders('{}')/messages/delta",
                        encode_segment(&folder_id)
                    ),
                    "message",
                ),
                Err(e) => delta_error(e),
            }
        }
        Route::MessageGet => match mailbox.messages.get(&id) {
            Some(m) => reply(200, &mailbox.message_json(m, select), None),
            None => not_found(),
        },
        Route::MessageValue => match mailbox.messages.get(&id) {
            Some(m) => Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "text/plain")
                .body(Full::new(m.raw.clone()))
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))),
            None => not_found(),
        },
        Route::MessagePatch => {
            let body = match body_json(req) {
                Ok(b) => b,
                Err(r) => return r,
            };
            let is_read = match body.get("isRead") {
                None => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => return bad_request("isRead must be a boolean."),
            };
            let flag = match body.get("flag").map(|f| f.get("flagStatus")) {
                None => None,
                Some(Some(Value::String(s))) => match FlagStatus::parse(s) {
                    Some(f) => Some(f),
                    None => return bad_request("Unknown flagStatus."),
                },
                Some(_) => return bad_request("flag.flagStatus is required."),
            };
            if !mailbox.update(&id, is_read, flag) {
                return not_found();
            }
            match mailbox.messages.get(&id) {
                Some(m) => reply(200, &mailbox.message_json(m, None), None),
                None => not_found(),
            }
        }
        Route::MessageMove | Route::MessageCopy => {
            let body = match body_json(req) {
                Ok(b) => b,
                Err(r) => return r,
            };
            let Some(dest) = body
                .get("destinationId")
                .and_then(Value::as_str)
                .and_then(|d| mailbox.folder(d))
                .map(|f| f.id.clone())
            else {
                return not_found();
            };
            if !mailbox.messages.contains_key(&id) {
                return not_found();
            }
            let target = if req.route == Route::MessageMove {
                mailbox.move_to(&id, &dest);
                Some(id)
            } else {
                mailbox.copy_to(&id, &dest)
            };
            match target.and_then(|t| mailbox.messages.get(&t)) {
                Some(m) => reply(201, &mailbox.message_json(m, None), None),
                None => not_found(),
            }
        }
        Route::MessageCreate => {
            let raw = match decode_mime(req) {
                Ok(r) => r,
                Err(e) => return e,
            };
            let Some(drafts) = mailbox.well_known_id("drafts") else {
                return not_found();
            };
            let new = mailbox.insert(raw, &drafts, now_ms(), true, FlagStatus::NotFlagged, true);
            match mailbox.messages.get(&new) {
                Some(m) => reply(201, &mailbox.message_json(m, None), None),
                None => not_found(),
            }
        }
        Route::MessageDelete => {
            let Some((was_draft, seq)) = mailbox.messages.get(&id).map(|m| (m.is_draft, m.seq))
            else {
                return not_found();
            };
            // Like Graph: a stale `If-Match` refuses the delete.
            if let Some(etag) = &req.if_match
                && *etag != format!("W/\"CQAAABYAAAD{seq}\"")
            {
                return err(
                    412,
                    "ErrorIrresolvableConflict",
                    "The change key does not match.",
                );
            }
            mailbox.deletes.push(DeleteRecord {
                id: id.clone(),
                was_draft,
            });
            // Graph moves deleted items to Recoverable Items (not a mail folder).
            mailbox.remove(&id);
            reply(204, &Value::Null, None)
        }
        Route::MessagePermanentDelete => {
            mailbox.permanent_delete_attempts += 1;
            err(
                403,
                "ErrorAccessDenied",
                "The fake refuses permanentDelete; Offtray must never call it.",
            )
        }
        Route::SendMail => {
            let raw = match decode_mime(req) {
                Ok(r) => r,
                Err(e) => return e,
            };
            let fields = mime::header_fields(&raw);
            let from = mime::addresses(mime::field(&fields, "from").unwrap_or_default());
            if from
                .first()
                .is_none_or(|f| !f.eq_ignore_ascii_case(&mailbox.email))
            {
                return err(
                    403,
                    "ErrorSendAsDenied",
                    "The user account which was used to submit this request does not have the right to send mail on behalf of the specified sending account.",
                );
            }
            let mut to: Vec<String> = Vec::new();
            for name in ["to", "cc", "bcc"] {
                for a in mime::addresses(mime::field(&fields, name).unwrap_or_default()) {
                    if !to.contains(&a) {
                        to.push(a);
                    }
                }
            }
            if to.is_empty() {
                return err(
                    400,
                    "ErrorInvalidRecipients",
                    "At least one recipient is not valid.",
                );
            }
            let message_id =
                mime::field(&fields, "message-id").and_then(|v| mime::msg_ids(v).pop());
            mailbox.sent.push(SentRecord {
                message_id,
                to,
                raw: raw.clone(),
            });
            if let Some(sent) = mailbox.well_known_id("sentitems") {
                mailbox.insert(raw, &sent, now_ms(), true, FlagStatus::NotFlagged, false);
            }
            reply(202, &Value::Null, None)
        }
        Route::Token | Route::Unknown => not_found(),
    }
}

/// Percent-encodes a path segment (ids may contain `=`, `+` or `/`).
pub fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_round_trip() {
        let id = "AAMk+a/b=c";
        assert_eq!(decode_segment(&encode_segment(id)), id);
        let (route, got) = classify(
            &Method::GET,
            &format!("/v1.0/me/messages/{}/$value", encode_segment(id)),
        );
        assert_eq!(route, Route::MessageValue);
        assert_eq!(got.as_deref(), Some(id));
        let (route, got) = classify(
            &Method::GET,
            &format!(
                "/v1.0/me/mailfolders('{}')/messages/delta",
                encode_segment(id)
            ),
        );
        assert_eq!(route, Route::MessagesDelta);
        assert_eq!(got.as_deref(), Some(id));
    }

    #[test]
    fn filters() {
        assert_eq!(
            parse_filter("receivedDateTime ge 2026-01-15T12:00:00Z"),
            Some(1_768_478_400_000)
        );
        assert_eq!(parse_filter("subject eq 'x'"), None);
    }

    #[test]
    fn page_sizes() {
        assert_eq!(
            max_page_size("IdType=\"ImmutableId\", odata.maxpagesize=3"),
            3
        );
        assert_eq!(max_page_size("IdType=\"ImmutableId\""), DEFAULT_PAGE);
    }
}
