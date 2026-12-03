//! A small HTTP/1.1 client: hyper's connection API over a TCP stream we open
//! and a TLS stream from `offtray-tls` (so the TLS policy and the negotiated
//! `TlsInfo` are ours), a bounded keep-alive pool per origin, timeouts and
//! cancellation. Redirects are never followed (the caller sees the 3xx).

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::client::conn::http1;
use hyper::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HOST, HeaderMap, HeaderValue};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use offtray_contracts::capabilities::TlsInfo;
use offtray_contracts::provider::{CancellationToken, ProviderError};
use offtray_tls::{ClientTls, ClientTlsStream, TlsError};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::endpoints::Origin;

/// Default limit of a response body.
pub(crate) const MAX_JSON_BODY: usize = 16 * 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// TCP or TLS-over-TCP.
enum Stream {
    Plain(TcpStream),
    Tls(Box<ClientTlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

type Sender = http1::SendRequest<Full<Bytes>>;

/// One request. The bearer token is attached by the caller only for the
/// Graph origin (see `api.rs`).
pub(crate) struct HttpRequest<'a> {
    pub method: Method,
    pub origin: &'a Origin,
    /// Origin-form target (`/path?query`).
    pub target: String,
    pub content_type: Option<&'static str>,
    /// Extra request headers (Graph `Prefer` values), each sent as its own line.
    pub headers: Vec<(&'static str, String)>,
    pub body: Bytes,
    pub bearer: Option<&'a str>,
    pub timeout: Duration,
    pub max_body: usize,
    /// Use a new connection (never a pooled one).
    pub fresh: bool,
}

#[derive(Debug)]
pub(crate) struct HttpResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// Why an exchange produced no response.
#[derive(Debug)]
pub(crate) enum HttpFailure {
    /// Cancelled through the token.
    Cancelled,
    /// No connection could be made: nothing was sent.
    Connect(ProviderError),
    /// The request was handed to the connection and then the exchange failed
    /// (reset, closed, timeout, oversized or unreadable response): the server
    /// may have received and processed it.
    AfterSend { error: ProviderError, reused: bool },
}

impl HttpFailure {
    pub(crate) fn into_provider(self) -> ProviderError {
        match self {
            Self::Cancelled => ProviderError::cancelled(),
            Self::Connect(e) | Self::AfterSend { error: e, .. } => e,
        }
    }
}

fn transient(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::transient(message).with_diagnostic(diagnostic.to_owned())
}

fn tls_error(e: &TlsError) -> ProviderError {
    if e.is_transport() {
        transient(
            "The connection to Microsoft was interrupted.",
            &e.diagnostic(),
        )
    } else {
        ProviderError::tls("A secure connection to Microsoft could not be established.")
            .with_diagnostic(e.diagnostic())
    }
}

/// HTTP client of one account (or of the factory).
pub(crate) struct HttpClient {
    tls: OnceLock<Result<ClientTls, TlsError>>,
    extra_ca_pem: Option<String>,
    connect_timeout: Duration,
    max_idle: usize,
    idle: Mutex<HashMap<String, Vec<Sender>>>,
    tls_info: Mutex<HashMap<String, TlsInfo>>,
}

impl std::fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClient")
            .field("max_idle", &self.max_idle)
            .finish_non_exhaustive()
    }
}

impl HttpClient {
    pub(crate) fn new(
        extra_ca_pem: Option<String>,
        connect_timeout: Duration,
        max_idle: usize,
    ) -> Self {
        Self {
            tls: OnceLock::new(),
            extra_ca_pem,
            connect_timeout,
            max_idle,
            idle: Mutex::new(HashMap::new()),
            tls_info: Mutex::new(HashMap::new()),
        }
    }

    fn client_tls(&self) -> Result<ClientTls, ProviderError> {
        self.tls
            .get_or_init(|| ClientTls::new(self.extra_ca_pem.as_deref()))
            .clone()
            .map_err(|e| tls_error(&e))
    }

    /// Negotiated TLS of the last connection to `origin`.
    pub(crate) fn tls_info(&self, origin: &Origin) -> Option<TlsInfo> {
        lock(&self.tls_info).get(&origin.key()).cloned()
    }

    /// Drops every idle connection.
    pub(crate) fn close_idle(&self) {
        lock(&self.idle).clear();
    }

    fn take_idle(&self, origin: &Origin) -> Option<Sender> {
        let mut idle = lock(&self.idle);
        let list = idle.get_mut(&origin.key())?;
        while let Some(sender) = list.pop() {
            if !sender.is_closed() {
                return Some(sender);
            }
        }
        None
    }

    fn put_idle(&self, origin: &Origin, sender: Sender) {
        if sender.is_closed() {
            return;
        }
        let mut idle = lock(&self.idle);
        let list = idle.entry(origin.key()).or_default();
        if list.len() < self.max_idle {
            list.push(sender);
        }
    }

    async fn tcp(&self, origin: &Origin) -> Result<TcpStream, ProviderError> {
        let addrs: Vec<std::net::SocketAddr> = match origin.connect_to {
            Some(a) => vec![a],
            None => tokio::net::lookup_host((origin.host.as_str(), origin.port))
                .await
                .map_err(|_| transient("Microsoft could not be reached.", "net:dns"))?
                .collect(),
        };
        let mut last = transient("Microsoft could not be reached.", "net:no-address");
        for addr in addrs {
            match TcpStream::connect(addr).await {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    return Ok(s);
                }
                Err(e) => {
                    last = transient(
                        "Microsoft could not be reached.",
                        &format!("net:connect:{:?}", e.kind()),
                    );
                }
            }
        }
        Err(last)
    }

    async fn open(&self, origin: &Origin) -> Result<Sender, ProviderError> {
        let tcp = self.tcp(origin).await?;
        let stream = if origin.tls {
            let tls = self.client_tls()?;
            let name = offtray_tls::server_name(&origin.host).map_err(|e| tls_error(&e))?;
            let stream = tls.connect(name, tcp).await.map_err(|e| tls_error(&e))?;
            if let Some(info) = offtray_tls::describe(stream.get_ref().1) {
                lock(&self.tls_info).insert(origin.key(), info);
            }
            Stream::Tls(Box::new(stream))
        } else {
            Stream::Plain(tcp)
        };
        let (sender, connection) = http1::Builder::new()
            .handshake::<_, Full<Bytes>>(TokioIo::new(stream))
            .await
            .map_err(|_| transient("The connection to Microsoft failed.", "http:handshake"))?;
        // The connection task ends when the server closes the connection or
        // every sender is dropped; it holds no timer.
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(sender)
    }

    /// Opens (or reuses) a connection within the connect timeout.
    async fn connection(
        &self,
        origin: &Origin,
        fresh: bool,
        cancel: &CancellationToken,
    ) -> Result<(Sender, bool), HttpFailure> {
        while !fresh && let Some(mut s) = self.take_idle(origin) {
            // A kept-alive connection becomes ready once its previous
            // response is fully read; one that closed meanwhile fails here.
            let ready = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(HttpFailure::Cancelled),
                r = tokio::time::timeout(Duration::from_secs(1), s.ready()) => r,
            };
            if matches!(ready, Ok(Ok(()))) {
                return Ok((s, true));
            }
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(HttpFailure::Cancelled),
            r = tokio::time::timeout(self.connect_timeout, self.open(origin)) => match r {
                Ok(Ok(s)) => Ok((s, false)),
                Ok(Err(e)) => Err(HttpFailure::Connect(e)),
                Err(_) => Err(HttpFailure::Connect(transient(
                    "Microsoft did not respond in time.",
                    "net:connect-timeout",
                ))),
            },
        }
    }

    /// Performs one exchange. Never follows redirects.
    pub(crate) async fn execute(
        &self,
        req: HttpRequest<'_>,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, HttpFailure> {
        if cancel.is_cancelled() {
            return Err(HttpFailure::Cancelled);
        }
        let (mut sender, reused) = self.connection(req.origin, req.fresh, cancel).await?;
        let mut builder = Request::builder()
            .method(req.method.clone())
            .uri(req.target.as_str())
            .header(HOST, req.origin.authority())
            .header(CONTENT_LENGTH, req.body.len());
        if let Some(ct) = req.content_type {
            builder = builder.header(CONTENT_TYPE, ct);
        }
        for (name, value) in &req.headers {
            builder = builder.header(*name, value.as_str());
        }
        if let Some(token) = req.bearer {
            let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                HttpFailure::Connect(ProviderError::auth(
                    "The stored Microsoft authorization is unusable. Sign in to Microsoft again.",
                ))
            })?;
            value.set_sensitive(true);
            builder = builder.header(AUTHORIZATION, value);
        }
        let request = builder.body(Full::new(req.body.clone())).map_err(|_| {
            HttpFailure::Connect(ProviderError::permanent("The request could not be built."))
        })?;
        let after = |e: ProviderError| HttpFailure::AfterSend { error: e, reused };
        let exchange = async {
            let response = sender.send_request(request).await.map_err(|_| {
                after(transient(
                    "The connection to Microsoft was interrupted.",
                    "http:send",
                ))
            })?;
            let status = response.status().as_u16();
            let (parts, body) = response.into_parts();
            let body = Limited::new(body, req.max_body)
                .collect()
                .await
                .map_err(|_| {
                    after(transient(
                        "The response from Microsoft could not be read.",
                        "http:body",
                    ))
                })?
                .to_bytes();
            Ok::<_, HttpFailure>(HttpResponse {
                status,
                headers: parts.headers,
                body,
            })
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(HttpFailure::Cancelled),
            r = tokio::time::timeout(req.timeout, exchange) => match r {
                Ok(r) => r,
                Err(_) => Err(after(transient("Microsoft did not respond in time.", "http:timeout"))),
            },
        };
        if result.is_ok() {
            self.put_idle(req.origin, sender);
        }
        result
    }
}
