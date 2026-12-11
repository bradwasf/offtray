//! Serving connections: HTTP/1.1 through hyper, optional built-in TLS,
//! connection caps, header-read, idle and TLS-handshake timeouts, and
//! graceful shutdown (stop accepting, let in-flight requests finish, close
//! event streams).
//!
//! Connection exhaustion (security review F-03):
//!
//! - A global cap and a cap per client network (an IPv4 address, an IPv6
//!   /64; see [`Registry::admit`]): a network at its cap can only displace
//!   its own oldest connection that never carried an authenticated request,
//!   never another network's; at the global cap the busiest network pays,
//!   and a connection accepted moments ago is spared while older ones can
//!   go. Signed-in connections are never closed to make room. Behind a
//!   reverse proxy every client shares the proxy's address here: the proxy
//!   must limit connections itself.
//! - `header_read_timeout` bounds reading request headers and, since hyper
//!   restarts it whenever the connection waits for the next request, also
//!   the idle time of a keep-alive connection.
//! - Request bodies have a total read deadline (see `dispatch`), and the
//!   anonymous in-flight budget (`state::MAX_ANONYMOUS_IN_FLIGHT`) keeps
//!   unauthenticated requests from occupying every handler.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// What the server knows about one connection (request extension).
/// `dispatch` marks it signed in once one of its requests carried a valid
/// session, and counts the anonymous requests it has in flight.
#[derive(Debug, Clone, Default)]
pub struct ConnAuth {
    authed: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
}

impl ConnAuth {
    pub fn mark(&self) {
        self.authed.store(true, Ordering::Relaxed);
    }

    /// Marks an anonymous request in flight on this connection until the
    /// guard is dropped (bounded by the body deadline and the handler
    /// timeout): such a connection is evicted only after idle ones.
    pub fn anonymous_request(&self) -> ActiveRequest {
        self.active.fetch_add(1, Ordering::Relaxed);
        ActiveRequest(Arc::clone(&self.active))
    }

    fn signed_in(&self) -> bool {
        self.authed.load(Ordering::Relaxed)
    }

    fn busy(&self) -> bool {
        self.active.load(Ordering::Relaxed) > 0
    }
}

/// See [`ConnAuth::anonymous_request`].
#[derive(Debug)]
pub struct ActiveRequest(Arc<AtomicUsize>);

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// How long a newly accepted connection is spared from eviction while older
/// unauthenticated ones exist: time to complete the TLS handshake and send its
/// first request (security review N-1).
const NEW_CONNECTION_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct Entry {
    /// The client network (`super::client_network`).
    net: IpAddr,
    /// When the connection was accepted.
    since: Instant,
    conn: ConnAuth,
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

    /// Admits a connection from `ip`, counted by client network (an IPv4
    /// address, an IPv6 /64; security review F-11, F-12):
    ///
    /// - at its own per-network cap, a network can only displace its OWN
    ///   oldest connection that never carried a signed-in request, never
    ///   another network's; otherwise the newcomer is refused;
    /// - at the global cap, a newcomer whose network already holds strictly
    ///   more connections than any other is refused; otherwise a connection that
    ///   never carried a signed-in request is closed: of the busiest
    ///   network(s) first; idle ones older than [`NEW_CONNECTION_GRACE`]
    ///   (oldest first), then newer ones (newest first), then older ones
    ///   with an anonymous request in flight (oldest first). So a newcomer is always admitted while such a connection
    ///   exists, whatever the number of attacking networks, and has time for
    ///   its first request before churn can close it.
    ///
    /// Signed-in connections are never closed to make room. `None`: refused.
    fn admit(
        &self,
        ip: IpAddr,
        options: &ServeOptions,
    ) -> Option<(u64, ConnAuth, CancellationToken)> {
        self.admit_at(ip, options, Instant::now())
    }

    /// [`Self::admit`] at a given time (tests inject it).
    fn admit_at(
        &self,
        ip: IpAddr,
        options: &ServeOptions,
        now: Instant,
    ) -> Option<(u64, ConnAuth, CancellationToken)> {
        let net = super::client_network(ip);
        let mut open = self.lock();
        let mut per_net: HashMap<IpAddr, usize> = HashMap::new();
        for e in open.values() {
            *per_net.entry(e.net).or_default() += 1;
        }
        let mine = per_net.get(&net).copied().unwrap_or(0);
        // Candidates in eviction order: busiest network; then idle ones past
        // the grace period (oldest first), then ones within it (newest
        // first, so a churn of newcomers displaces itself, not a connection
        // still sending its first request), then busy ones past it (oldest
        // first).
        let pick = |only: Option<IpAddr>| {
            open.iter()
                .filter(|(_, e)| !e.conn.signed_in() && only.is_none_or(|n| e.net == n))
                .min_by_key(|(id, e)| {
                    let fresh = now.saturating_duration_since(e.since) < NEW_CONNECTION_GRACE;
                    let (tier, order) = match (fresh, e.conn.busy()) {
                        (false, false) => (0, **id),
                        (true, _) => (1, u64::MAX - **id),
                        (false, true) => (2, **id),
                    };
                    (
                        std::cmp::Reverse(per_net.get(&e.net).copied().unwrap_or(0)),
                        tier,
                        order,
                    )
                })
                .map(|(id, _)| *id)
        };
        let victim = if mine >= options.max_connections_per_client {
            Some(pick(Some(net))?)
        } else if open.len() >= options.max_connections {
            let others_max = per_net
                .iter()
                .filter(|(n, _)| **n != net)
                .map(|(_, c)| *c)
                .max()
                .unwrap_or(0);
            if mine > others_max {
                return None;
            }
            Some(pick(None)?)
        } else {
            None
        };
        if let Some(v) = victim
            && let Some(e) = open.remove(&v)
        {
            e.close.cancel();
            tracing::warn!(target: "offtray_server::http", "connection limit reached; closed a connection that never signed in");
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let conn = ConnAuth::default();
        let close = CancellationToken::new();
        open.insert(
            id,
            Entry {
                net,
                since: now,
                conn: conn.clone(),
                close: close.clone(),
            },
        );
        Some((id, conn, close))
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
        let Some((id, conn, close)) = registry.admit(addr.ip(), &options) else {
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
                auth: conn,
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn opts(total: usize, per: usize) -> ServeOptions {
        ServeOptions {
            max_connections: total,
            max_connections_per_client: per,
            ..ServeOptions::default()
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// F-11: a flooding network only ever displaces its own connections.
    #[test]
    fn a_flooding_address_never_closes_another_address_connections() {
        let r = Registry::default();
        let o = opts(8, 4);
        let (_, _, owner_close) = r.admit(ip("192.0.2.10"), &o).unwrap();
        let mut flood = Vec::new();
        for _ in 0..1_000 {
            if let Some((_, _, c)) = r.admit(ip("192.0.2.66"), &o) {
                flood.push(c);
            }
        }
        assert!(
            !owner_close.is_cancelled(),
            "the other address was not touched"
        );
        assert!(flood.iter().filter(|c| !c.is_cancelled()).count() <= 4);
        assert!(r.admit(ip("192.0.2.11"), &o).is_some());
    }

    /// F-12: addresses within one IPv6 /64 are one client for the caps.
    #[test]
    fn one_ipv6_slash_64_is_one_client() {
        let r = Registry::default();
        let o = opts(256, 4);
        let (_, _, other) = r.admit(ip("2001:db8:9::1"), &o).unwrap();
        let mut flood = Vec::new();
        for i in 0..1_000u32 {
            let addr = format!("2001:db8:1:2::{:x}:{:x}", i >> 16, i & 0xffff);
            if let Some((_, _, c)) = r.admit(ip(&addr), &o) {
                flood.push(c);
            }
        }
        assert!(
            flood.iter().filter(|c| !c.is_cancelled()).count() <= 4,
            "one /64, one share"
        );
        assert!(!other.is_cancelled());
        assert!(r.admit(ip("2001:db8:9::2"), &o).is_some());
    }

    /// F-12 reproduction: 256+ networks holding one connection each must
    /// not lock the owner out; the owner is admitted and stays while it
    /// signs in (a request in flight), even as the churn continues.
    #[test]
    fn many_networks_at_the_global_cap_never_lock_the_owner_out() {
        for attackers in [128u32, 256, 300, 1_000] {
            let r = Registry::default();
            let o = opts(256, 64);
            let t0 = Instant::now();
            for i in 0..attackers {
                let _ = r.admit_at(ip(&format!("10.{}.{}.1", i / 250, i % 250)), &o, t0);
            }
            let (_, owner, owner_close) = r
                .admit_at(ip("192.0.2.10"), &o, t0)
                .unwrap_or_else(|| panic!("owner refused with {attackers} attackers"));
            // Signing in: a request in flight on that connection, past its
            // grace period.
            let _active = owner.anonymous_request();
            let later = t0 + 2 * NEW_CONNECTION_GRACE;
            for i in 0..attackers {
                let _ = r.admit_at(
                    ip(&format!("10.{}.{}.2", 100 + i / 250, i % 250)),
                    &o,
                    later,
                );
            }
            assert!(
                !owner_close.is_cancelled(),
                "{attackers} attackers evicted the owner mid sign-in"
            );
        }
    }

    /// Review N-1: 256+ networks hold one connection each and keep them
    /// "busy". A connection counts as busy only while it holds an anonymous
    /// slot (`dispatch` marks it after the body arrives), so at most
    /// `MAX_ANONYMOUS_IN_FLIGHT` are; the rest send bodies that never finish
    /// and stay idle. A connection accepted later outlasts the churn while it
    /// sends its first request.
    #[test]
    fn a_new_connection_survives_churn_from_busy_networks() {
        let busy_cap = crate::state::MAX_ANONYMOUS_IN_FLIGHT;
        for attackers in [256u32, 300, 1_000] {
            let r = Registry::default();
            let o = opts(256, 64);
            let t0 = Instant::now();
            let mut held = Vec::new();
            for i in 0..attackers {
                if let Some((_, c, _)) =
                    r.admit_at(ip(&format!("10.{}.{}.1", i / 250, i % 250)), &o, t0)
                    && held.len() < busy_cap
                {
                    held.push(c.anonymous_request());
                }
            }
            let later = t0 + 2 * NEW_CONNECTION_GRACE;
            let (_, _, owner_close) = r
                .admit_at(ip("192.0.2.10"), &o, later)
                .unwrap_or_else(|| panic!("owner refused with {attackers} attackers"));
            let churn = later + Duration::from_millis(100);
            for i in 0..attackers {
                let _ = r.admit_at(
                    ip(&format!("10.{}.{}.2", 100 + i / 250, i % 250)),
                    &o,
                    churn,
                );
            }
            assert!(
                !owner_close.is_cancelled(),
                "{attackers} attackers evicted a new connection"
            );
        }
    }

    /// The grace period is not a shield: once it is over, a connection that
    /// never signed in is evicted like any other.
    #[test]
    fn the_grace_period_ends() {
        let r = Registry::default();
        let o = opts(2, 2);
        let t0 = Instant::now();
        let (_, _, first) = r.admit_at(ip("192.0.2.1"), &o, t0).unwrap();
        let (_, _, second) = r
            .admit_at(ip("192.0.2.2"), &o, t0 + NEW_CONNECTION_GRACE)
            .unwrap();
        // The first is past its grace period, the second is not.
        assert!(
            r.admit_at(
                ip("192.0.2.3"),
                &o,
                t0 + NEW_CONNECTION_GRACE + Duration::from_secs(1)
            )
            .is_some()
        );
        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
    }

    #[test]
    fn idle_unauthenticated_connections_go_before_busy_ones() {
        let r = Registry::default();
        let o = opts(3, 3);
        let t0 = Instant::now();
        let (_, busy, busy_close) = r.admit_at(ip("192.0.2.1"), &o, t0).unwrap();
        let _active = busy.anonymous_request();
        let (_, _, idle_close) = r.admit_at(ip("192.0.2.2"), &o, t0).unwrap();
        let _ = r.admit_at(ip("192.0.2.3"), &o, t0).unwrap();
        let later = t0 + 2 * NEW_CONNECTION_GRACE;
        assert!(r.admit_at(ip("192.0.2.4"), &o, later).is_some());
        assert!(!busy_close.is_cancelled(), "the busy (older) one stays");
        assert!(idle_close.is_cancelled());
    }

    #[test]
    fn at_the_global_cap_the_busiest_network_pays() {
        let r = Registry::default();
        let o = opts(6, 6);
        let t0 = Instant::now();
        let mut busy = Vec::new();
        for _ in 0..5 {
            busy.push(r.admit_at(ip("192.0.2.66"), &o, t0).unwrap().2);
        }
        let (_, quiet, quiet_close) = r.admit_at(ip("192.0.2.10"), &o, t0).unwrap();
        quiet.mark();
        let later = t0 + 2 * NEW_CONNECTION_GRACE;
        // Full. The busiest network's newcomer is refused...
        assert!(r.admit_at(ip("192.0.2.66"), &o, later).is_none());
        // ...another network displaces its oldest idle unauthenticated
        // connection, never the signed-in one.
        assert!(r.admit_at(ip("192.0.2.12"), &o, later).is_some());
        assert!(busy[0].is_cancelled());
        assert!(!quiet_close.is_cancelled());
    }

    #[test]
    fn signed_in_connections_are_never_displaced() {
        let r = Registry::default();
        let o = opts(4, 2);
        for _ in 0..2 {
            let (_, c, _) = r.admit(ip("192.0.2.1"), &o).unwrap();
            c.mark();
        }
        assert!(
            r.admit(ip("192.0.2.1"), &o).is_none(),
            "refused, not evicted"
        );
    }
}
