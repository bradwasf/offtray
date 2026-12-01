//! Serving connections: HTTP/1.1 through hyper, optional built-in TLS,
//! connection caps, header-read, idle and TLS-handshake timeouts, and
//! graceful shutdown (stop accepting, let in-flight requests finish, close
//! event streams).
//!
//! Connection exhaustion (security review F-03):
//!
//! - A global cap and a cap per client address. When either is reached, the
//!   oldest connection that never carried an authenticated request (of that
//!   address, for the per-address cap) is closed to make room; only when
//!   every candidate is authenticated is the new connection refused. An
//!   anonymous client can therefore never lock the owner's signed-in
//!   devices out.
//! - `header_read_timeout` bounds reading request headers and, since hyper
//!   restarts it whenever the connection waits for the next request, also
//!   the idle time of a keep-alive connection.
//! - Request bodies have a total read deadline (see `dispatch`), and the
//!   anonymous in-flight budget (`state::MAX_ANONYMOUS_IN_FLIGHT`) keeps
//!   unauthenticated requests from occupying every handler.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

use super::Peer;

/// Limits of one listener.
#[derive(Debug, Clone, Copy)]
pub struct ServeOptions {
    /// Most connections open at once.
    pub max_connections: usize,
    /// Most connections open at once from one client address.
    pub max_connections_per_client: usize,
    /// Reading request headers, and the idle time between keep-alive requests.
    pub header_read_timeout: Duration,
    pub tls_handshake_timeout: Duration,
    /// How long in-flight requests may take to finish at shutdown.
    pub drain_timeout: Duration,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            max_connections: 256,
            max_connections_per_client: 64,
            header_read_timeout: Duration::from_secs(10),
            tls_handshake_timeout: Duration::from_secs(10),
            drain_timeout: Duration::from_secs(5),
        }
    }
}

/// Set on a connection once one of its requests carried a valid session
/// (request extension; `dispatch` sets it).
#[derive(Debug, Clone)]
pub struct ConnAuth(pub Arc<AtomicBool>);

impl ConnAuth {
    pub fn mark(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct Entry {
    ip: IpAddr,
    authed: Arc<AtomicBool>,
    close: CancellationToken,
}

/// The open connections (ids are increasing, so the smallest is the oldest).
#[derive(Debug, Default)]
struct Registry {
    open: Mutex<HashMap<u64, Entry>>,
    next: AtomicU64,
    emptied: Notify,
}

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Entry>> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admits a connection from `ip`, closing the oldest unauthenticated one
    /// when a cap is reached. `None`: refused.
    fn admit(
        &self,
        ip: IpAddr,
        options: &ServeOptions,
    ) -> Option<(u64, Arc<AtomicBool>, CancellationToken)> {
        let mut open = self.lock();
        let from_ip = open.values().filter(|e| e.ip == ip).count();
        let need_ip = from_ip >= options.max_connections_per_client;
        let need_total = open.len() >= options.max_connections;
        if need_ip || need_total {
            let victim = open
                .iter()
                .filter(|(_, e)| !e.authed.load(Ordering::Relaxed) && (!need_ip || e.ip == ip))
                .map(|(id, _)| *id)
                .min()?;
            if let Some(e) = open.remove(&victim) {
                e.close.cancel();
            }
            tracing::warn!(target: "offtray_server::http", "connection limit reached; closed the oldest unauthenticated connection");
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let authed = Arc::new(AtomicBool::new(false));
        let close = CancellationToken::new();
        open.insert(
            id,
            Entry {
                ip,
                authed: Arc::clone(&authed),
                close: close.clone(),
            },
        );
        Some((id, authed, close))
    }

    fn release(&self, id: u64) {
        let mut open = self.lock();
        open.remove(&id);
        if open.is_empty() {
            self.emptied.notify_waiters();
        }
    }
}

/// Serves `router` on `listener` until `shutdown` is cancelled, then waits
/// (bounded) for open connections to finish.
pub async fn serve(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    router: Router,
    options: ServeOptions,
    shutdown: CancellationToken,
) {
    let registry = Arc::new(Registry::default());
    loop {
        let accepted = tokio::select! {
            () = shutdown.cancelled() => break,
            r = listener.accept() => r,
        };
        let (stream, addr) = match accepted {
            Ok(x) => x,
            Err(e) => {
                // EMFILE and friends: back off briefly instead of spinning.
                tracing::warn!(target: "offtray_server::http", kind = ?e.kind(), "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some((id, authed, close)) = registry.admit(addr.ip().to_canonical(), &options) else {
            tracing::warn!(target: "offtray_server::http", "connection limit reached; refusing a new connection");
            drop(stream);
            continue;
        };
        let _ = stream.set_nodelay(true);
        let router = router.clone();
        let tls = tls.clone();
        let shutdown = shutdown.clone();
        let registry = Arc::clone(&registry);
        tokio::spawn(async move {
            let conn = ConnCtx {
                addr,
                auth: ConnAuth(authed),
                close,
            };
            match tls {
                None => {
                    serve_connection(stream, false, conn, router, options, shutdown).await;
                }
                Some(acceptor) => {
                    let handshake = tokio::time::timeout(
                        options.tls_handshake_timeout,
                        acceptor.accept(stream),
                    )
                    .await;
                    match handshake {
                        Ok(Ok(tls_stream)) => {
                            serve_connection(tls_stream, true, conn, router, options, shutdown)
                                .await;
                        }
                        Ok(Err(_)) | Err(_) => {
                            tracing::debug!(target: "offtray_server::http", "TLS handshake failed");
                        }
                    }
                }
            }
            registry.release(id);
        });
    }
    drop(listener);
    // Wait (bounded) for open connections to drain.
    let wait = async {
        loop {
            let notified = registry.emptied.notified();
            if registry.lock().is_empty() {
                return;
            }
            notified.await;
        }
    };
    let _ = tokio::time::timeout(options.drain_timeout, wait).await;
}

struct ConnCtx {
    addr: SocketAddr,
    auth: ConnAuth,
    close: CancellationToken,
}

async fn serve_connection<S>(
    stream: S,
    tls: bool,
    conn_ctx: ConnCtx,
    router: Router,
    options: ServeOptions,
    shutdown: CancellationToken,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let peer = Peer {
        addr: conn_ctx.addr,
        tls,
    };
    let auth = conn_ctx.auth.clone();
    let service = hyper::service::service_fn(move |mut req: hyper::Request<Incoming>| {
        req.extensions_mut().insert(peer);
        req.extensions_mut().insert(auth.clone());
        let router = router.clone();
        async move { router.oneshot(req.map(axum::body::Body::new)).await }
    });
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(options.header_read_timeout)
        .max_buf_size(64 * 1024)
        .keep_alive(true);
    let conn = builder.serve_connection(TokioIo::new(stream), service);
    let mut conn = std::pin::pin!(conn);
    tokio::select! {
        _ = conn.as_mut() => {}
        // Shed to make room for another client (see the module docs).
        () = conn_ctx.close.cancelled() => {}
        () = shutdown.cancelled() => {
            conn.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(options.drain_timeout, conn.as_mut()).await;
        }
    }
}

/// Binds `addr`.
pub async fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr).await
}
