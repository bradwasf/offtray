//! Serving connections: HTTP/1.1 through hyper, optional built-in TLS,
//! connection caps, header-read, idle and TLS-handshake timeouts, and
//! graceful shutdown (stop accepting, let in-flight requests finish, close
//! event streams).
//!
//! Connection exhaustion (security review F-03):
//!
//! - A global cap, a cap per client network (an IPv4 address, an IPv6 /64)
//!   and one per wider network (an IPv4 /24, an IPv6 /48; twice the
//!   per-network cap, so one address never fills its wider network; see
//!   [`Registry::admit`]): a network at its cap can only displace its own
//!   oldest connection that never carried an authenticated request, never
//!   another network's; at a wider network's cap the busiest network of it
//!   pays; at the global cap the busiest network pays, and only with an
//!   idle connection past its grace period: when there is none, the
//!   newcomer is refused, so an admitted connection keeps its grace period.
//!   Signed-in connections are never closed to make room.
//!   Behind a reverse proxy every client shares the proxy's address here:
//!   the proxy must limit connections itself.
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
    /// Most connections open at once from one client network (an IPv4
    /// address, an IPv6 /64).
    pub max_connections_per_client: usize,
    /// Most connections that never carried a signed-in request open at
    /// once from one wider network (an IPv4 /24, an IPv6 /48), so that one
    /// site cannot fill the whole table. Keep it well above
    /// `max_connections_per_client`, so that one address cannot fill its
    /// wider network alone (security review M-1).
    pub max_connections_per_wide_network: usize,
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
            max_connections_per_wide_network: 128,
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
    /// timeout): such a connection is not closed to make room for another
    /// network.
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

/// The wider network a client address belongs to for
/// [`ServeOptions::max_connections_per_wide_network`]: an IPv4 /24, an IPv6
/// /48 (IPv4-mapped IPv6 addresses count as IPv4). One site or customer
/// commonly holds a whole /48 (65536 /64s) or several IPv4 addresses of one
/// /24, so these caps keep one of them from filling the table.
fn wide_network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(std::net::Ipv4Addr::from(u32::from(v4) & !0xff)),
        IpAddr::V6(v6) => IpAddr::V6(std::net::Ipv6Addr::from(
            u128::from(v6) & !((1u128 << 80) - 1),
        )),
    }
}

/// How long a newly accepted connection is never closed to make room for
/// another network: time to complete the TLS handshake and send its first
/// request (security review N-1 and the re-verification follow-up).
const NEW_CONNECTION_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct Entry {
    /// The client network (`super::client_network`).
    net: IpAddr,
    /// The wider network (`wide_network`).
    wide: IpAddr,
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

/// Per network: all connections and those never signed in. Per wider
/// network: those never signed in.
type Counts = (HashMap<IpAddr, (usize, usize)>, HashMap<IpAddr, usize>);

fn count(open: &HashMap<u64, Entry>) -> Counts {
    let mut per_net: HashMap<IpAddr, (usize, usize)> = HashMap::new();
    let mut per_wide: HashMap<IpAddr, usize> = HashMap::new();
    for e in open.values() {
        let anon = usize::from(!e.conn.signed_in());
        let n = per_net.entry(e.net).or_default();
        n.0 += 1;
        n.1 += anon;
        *per_wide.entry(e.wide).or_default() += anon;
    }
    (per_net, per_wide)
}

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Entry>> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admits a connection from `ip`. Connections are counted by client
    /// network (an IPv4 address, an IPv6 /64) and by wider network (an IPv4
    /// /24, an IPv6 /48; security review F-11, F-12, M-1 and the
    /// re-verification follow-up):
    ///
    /// - at its own per-network cap, a network can only displace its OWN
    ///   oldest connection that never carried a signed-in request, never
    ///   another network's; otherwise the newcomer is refused;
    /// - a wider network's cap counts only connections that never carried a
    ///   signed-in request (a household's signed-in devices do not use up its
    ///   share) and is twice the per-network cap, so one address never fills
    ///   its wider network alone. At it, the newcomer can only displace a
    ///   connection of that wider network: an idle one past
    ///   [`NEW_CONNECTION_GRACE`] (the busiest network's first, oldest
    ///   first); failing that, the busiest network of the wider network pays
    ///   with an idle connection within its grace period (newest first), but
    ///   only if it holds at least two more unauthenticated connections than
    ///   the newcomer's network, so it still holds at least as many after the
    ///   swap: an attacker sharing the owner's /24 or /48 cannot keep the
    ///   owner out with young connections, and the newcomer's network never
    ///   becomes the busier one, so two networks cannot evict each other's
    ///   young connections back and forth;
    /// - at the global cap, a newcomer whose network already holds strictly
    ///   more unauthenticated connections than any other is refused;
    ///   otherwise an idle unauthenticated connection older than
    ///   [`NEW_CONNECTION_GRACE`] is closed: of the busiest wider network,
    ///   then the busiest network first, oldest first. Failing that, a wider
    ///   network other than the newcomer's holding more than a quarter of
    ///   the table gives up its newest idle connection. When there is none,
    ///   the newcomer is refused.
    ///
    /// Signed-in connections are never closed to make room, and outside its
    /// own network's cap neither is a connection with an anonymous request
    /// in flight (at most `MAX_ANONYMOUS_IN_FLIGHT`, each bounded by the body
    /// deadline and the handler timeout), nor one within its grace period
    /// except that of a network holding at least two more unauthenticated
    /// connections than the newcomer's in the same wider network. So a
    /// connection that is admitted keeps its grace period to send its first
    /// request unless its network is the busiest of its wider network, and
    /// is not closed while it signs in. `None`: refused.
    ///
    /// Refusing rather than evicting a young connection at the global cap is
    /// the trade-off of the re-verification follow-up: when connections from
    /// many networks arrive faster than the table frees up (more than
    /// `max_connections` per grace period), evicting the newest let every
    /// attacker connection close the owner's new one milliseconds after it
    /// was admitted, so the owner never got in. Refusing instead means the
    /// owner's attempt is refused only while no idle connection past its
    /// grace period exists; such connections appear at about
    /// `max_connections` per grace period (about 51/s by default) whatever
    /// the attacker does, an attempt that finds one is admitted and then
    /// kept, and a browser retries. The attacker must keep the table
    /// saturated from more than four wider networks (none holding more than
    /// a quarter of the table) and outrun that rate many times over to keep the owner out, which is a
    /// connection flood no admission rule can absorb. Within one wider
    /// network the same holds only for an attacker spread over many
    /// networks of it, each holding no more than the owner's: an attacker
    /// on the owner's LAN or in its ISP's /24 or /48 with one or a few
    /// addresses pays for the owner's connections with its own.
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
        let wide = wide_network(ip);
        let mut open = self.lock();
        // All connections (for the per-network cap) and unauthenticated ones
        // (for the wider network's cap and to rank who pays: the owner's
        // signed-in connections must not make the owner's network look busy
        // nor use up its wider network's share).
        let (per_net, per_wide) = count(&open);
        let (mine, mine_anon) = per_net.get(&net).copied().unwrap_or_default();
        let wide_mine = per_wide.get(&wide).copied().unwrap_or(0);
        let net_anon = |n: &IpAddr| per_net.get(n).map_or(0, |c| c.1);
        let fresh = |e: &Entry| now.saturating_duration_since(e.since) < NEW_CONNECTION_GRACE;
        let rank = |e: &Entry| {
            (
                std::cmp::Reverse(per_wide.get(&e.wide).copied().unwrap_or(0)),
                std::cmp::Reverse(net_anon(&e.net)),
            )
        };
        // Within its own network a churn of newcomers displaces itself:
        // idle ones past the grace period (oldest first), then ones within
        // it (newest first), then busy ones (oldest first).
        let own = || {
            open.iter()
                .filter(|(_, e)| !e.conn.signed_in() && e.net == net)
                .min_by_key(|(id, e)| match (fresh(e), e.conn.busy()) {
                    (false, false) => (0, **id),
                    (true, _) => (1, u64::MAX - **id),
                    (false, true) => (2, **id),
                })
                .map(|(id, _)| *id)
        };
        // Making room for another network: only idle connections past the
        // grace period, of the busiest wider network and network first.
        let other = |only_wide: Option<IpAddr>| {
            open.iter()
                .filter(|(_, e)| {
                    !e.conn.signed_in()
                        && !e.conn.busy()
                        && !fresh(e)
                        && only_wide.is_none_or(|w| e.wide == w)
                })
                .min_by_key(|(id, e)| (rank(e), **id))
                .map(|(id, _)| *id)
        };
        // At the wider network's cap, failing that: an idle connection within
        // its grace period of the busiest network of the newcomer's wider
        // network (newest first), if that network holds at least two more
        // unauthenticated connections than the newcomer's.
        let busiest_in_wide = || {
            open.iter()
                .filter(|(_, e)| {
                    e.wide == wide
                        && e.net != net
                        && !e.conn.signed_in()
                        && !e.conn.busy()
                        && net_anon(&e.net) >= mine_anon.saturating_add(2)
                })
                .min_by_key(|(id, e)| (std::cmp::Reverse(net_anon(&e.net)), u64::MAX - **id))
                .map(|(id, _)| *id)
        };
        // At the global cap, failing that: an idle connection within its
        // grace period of a wider network (not the newcomer's) holding more
        // than a quarter of the table, busiest first and its newest first.
        // Without this, two wider networks at their cap fill the table with
        // young connections and refuse everyone else (review of `8043887`,
        // finding A). One address never qualifies (its cap is a quarter), so
        // an owner's network is never made to pay by this rule.
        let crowded_wide = || {
            let quarter = options.max_connections / 4;
            open.iter()
                .filter(|(_, e)| {
                    e.wide != wide
                        && !e.conn.signed_in()
                        && !e.conn.busy()
                        && per_wide.get(&e.wide).copied().unwrap_or(0) > quarter
                })
                .min_by_key(|(id, e)| (rank(e), u64::MAX - **id))
                .map(|(id, _)| *id)
        };
        let victim = if mine >= options.max_connections_per_client {
            Some(own()?)
        } else if wide_mine >= options.max_connections_per_wide_network {
            Some(other(Some(wide)).or_else(busiest_in_wide)?)
        } else if open.len() >= options.max_connections {
            let others_max = per_net
                .iter()
                .filter(|(n, _)| **n != net)
                .map(|(_, c)| c.1)
                .max()
                .unwrap_or(0);
            if mine_anon > others_max {
                return None;
            }
            Some(other(None).or_else(crowded_wide)?)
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
                wide,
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
            // The attackers hold their connections: once those are past the
            // grace period, the owner displaces one.
            let held = t0 + NEW_CONNECTION_GRACE;
            let (_, owner, owner_close) = r
                .admit_at(ip("192.0.2.10"), &o, held)
                .unwrap_or_else(|| panic!("owner refused with {attackers} attackers"));
            // Signing in: a request in flight on that connection, past its
            // grace period.
            let _active = owner.anonymous_request();
            let later = t0 + 3 * NEW_CONNECTION_GRACE;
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

    /// Re-verification follow-up: a steady churn of more than
    /// `max_connections` connections per grace period (100/s against 256
    /// per 5 s), from distinct IPv6 /64s or from 300 reused IPv4 addresses,
    /// held open. Evicting the newest young connection let each attacker
    /// connection close the owner's new one within milliseconds. Now a full
    /// table of young connections refuses newcomers, so some of the owner's
    /// attempts are refused, but every one that is admitted keeps its grace
    /// period, and one that starts a request (signs in) is kept throughout.
    #[test]
    fn an_admitted_connection_keeps_its_grace_period_under_fast_churn() {
        type Source = Box<dyn Fn(u32) -> String>;
        let sources: [(&str, Source); 3] = [
            (
                "a /48 and /64 each",
                Box::new(|n| format!("2001:db8:{:x}:{:x}::1", n % 0x1_0000, n % 0x1_0000)),
            ),
            (
                "/64s in eight /48s",
                Box::new(|n| format!("2001:db8:{:x}:{:x}::1", n % 8, n % 0x1_0000)),
            ),
            (
                "300 reused IPv4 addresses",
                Box::new(|n| {
                    let k = n % 300;
                    format!("10.{}.{}.1", k / 250, k % 250)
                }),
            ),
        ];
        let step = Duration::from_millis(10); // 100 connections/s
        let steps = 2_000u32; // 20 s
        let owner_every = 25; // an owner attempt every 250 ms
        for (name, attacker) in &sources {
            let r = Registry::default();
            let o = opts(256, 64);
            let t0 = Instant::now();
            let mut owner_admitted = Vec::new();
            let mut owner_refused = 0u32;
            let mut attackers_refused = 0u32;
            let mut signing_in: Option<(CancellationToken, ActiveRequest)> = None;
            for n in 0..steps {
                let now = t0 + step * n;
                if r.admit_at(ip(&attacker(n)), &o, now).is_none() {
                    attackers_refused += 1;
                }
                if n % owner_every == 0 {
                    match r.admit_at(ip("192.0.2.10"), &o, now) {
                        Some((_, conn, close)) => {
                            if signing_in.is_none() {
                                signing_in = Some((close.clone(), conn.anonymous_request()));
                            }
                            owner_admitted.push((now, close));
                        }
                        None => owner_refused += 1,
                    }
                }
                assert!(r.lock().len() <= o.max_connections, "{name}: over the cap");
                for (at, close) in &owner_admitted {
                    if now.saturating_duration_since(*at) < NEW_CONNECTION_GRACE {
                        assert!(
                            !close.is_cancelled(),
                            "{name}: an owner connection admitted {:?} ago was evicted",
                            now.saturating_duration_since(*at)
                        );
                    }
                }
                if let Some((close, _)) = &signing_in {
                    assert!(!close.is_cancelled(), "{name}: evicted while signing in");
                }
            }
            // The table is full of young connections much of the time:
            // newcomers are refused rather than evicting them...
            assert!(attackers_refused > 0, "{name}: the cap was never reached");
            assert!(owner_refused > 0, "{name}: the owner was never refused");
            // ...but connections past their grace period keep freeing room,
            // so the owner does get in.
            assert!(
                owner_admitted.len() >= 5,
                "{name}: the owner got in {} times in {} attempts",
                owner_admitted.len(),
                steps / owner_every
            );
        }
    }

    /// At the global cap with only young (or busy) connections from other
    /// networks, a newcomer is refused and nothing is evicted; once one is
    /// past its grace period, it goes.
    #[test]
    fn a_table_of_young_connections_refuses_newcomers() {
        let r = Registry::default();
        let o = opts(4, 4);
        let t0 = Instant::now();
        let mut held = Vec::new();
        for i in 0..4 {
            held.push(r.admit_at(ip(&format!("10.0.{i}.1")), &o, t0).unwrap());
        }
        let _busy = held[0].1.anonymous_request();
        let almost = t0 + NEW_CONNECTION_GRACE.saturating_sub(Duration::from_millis(1));
        assert!(r.admit_at(ip("192.0.2.10"), &o, almost).is_none());
        assert!(held.iter().all(|(_, _, c)| !c.is_cancelled()));
        let after = t0 + NEW_CONNECTION_GRACE;
        assert!(r.admit_at(ip("192.0.2.10"), &o, after).is_some());
        assert!(!held[0].2.is_cancelled(), "a busy connection is kept");
        assert!(held[1].2.is_cancelled(), "the oldest idle one goes");
        assert!(!held[2].2.is_cancelled() && !held[3].2.is_cancelled());
    }

    /// One IPv6 /48 (any number of /64s) or one IPv4 /24 holds at most
    /// `max_connections_per_wide_network`, so it cannot fill the table; a
    /// newcomer from it can only displace one of its own wider network's
    /// connections, never another's.
    #[test]
    fn one_wider_network_cannot_fill_the_table() {
        for (flood, other) in [
            (
                Box::new(|i: u32| format!("2001:db8:1:{i:x}::1")) as Box<dyn Fn(u32) -> String>,
                "2001:db8:2::1",
            ),
            (
                Box::new(|i: u32| format!("198.51.100.{}", 1 + i % 254)),
                "192.0.2.10",
            ),
        ] {
            let r = Registry::default();
            let o = opts(256, 64);
            let t0 = Instant::now();
            let (_, _, other_close) = r.admit_at(ip(other), &o, t0).unwrap();
            let mut flood_conns = Vec::new();
            for i in 0..1_000 {
                if let Some((_, _, c)) = r.admit_at(ip(&flood(i)), &o, t0) {
                    flood_conns.push(c);
                }
            }
            let live = |v: &Vec<CancellationToken>| v.iter().filter(|c| !c.is_cancelled()).count();
            assert_eq!(live(&flood_conns), o.max_connections_per_wide_network);
            // Within the grace period a newcomer of the full wider network
            // is refused; after it, it displaces that network's oldest.
            let later = t0 + NEW_CONNECTION_GRACE;
            for i in 1_000..2_000 {
                if let Some((_, _, c)) = r.admit_at(ip(&flood(i)), &o, later) {
                    flood_conns.push(c);
                }
            }
            assert_eq!(live(&flood_conns), o.max_connections_per_wide_network);
            assert!(!other_close.is_cancelled(), "another network was touched");
            assert!(r.admit_at(ip(other), &o, later).is_some());
        }
    }

    /// Review M-1: attackers sharing the owner's /24 (or /48) keep their
    /// connections young (20 new per second per address against a cap of
    /// 64, so none reaches the grace period). One address cannot fill its
    /// wider network; two can, and then the busiest pays. The owner, trying
    /// every 250 ms, is admitted every time, keeps each connection for its
    /// grace period and is not closed while it signs in.
    #[test]
    fn attackers_in_the_owner_wider_network_cannot_keep_it_out() {
        let cases: [(&str, &[&str], &str); 4] = [
            ("one IPv4 address", &["192.0.2.66"], "192.0.2.11"),
            (
                "two IPv4 addresses",
                &["192.0.2.66", "192.0.2.67"],
                "192.0.2.11",
            ),
            ("one IPv6 /64", &["2001:db8:1:66::1"], "2001:db8:1:11::1"),
            (
                "two IPv6 /64s",
                &["2001:db8:1:66::1", "2001:db8:1:67::1"],
                "2001:db8:1:11::1",
            ),
        ];
        let step = Duration::from_millis(50); // 20 connections/s per address
        let steps = 400u32; // 20 s
        let owner_every = 5; // an owner attempt every 250 ms
        for (name, attackers, owner_ip) in cases {
            let r = Registry::default();
            let o = ServeOptions::default();
            assert!(o.max_connections_per_wide_network > o.max_connections_per_client);
            let t0 = Instant::now();
            let mut attacker_conns = Vec::new();
            let mut owner_admitted = Vec::new();
            let mut signing_in: Option<(CancellationToken, ActiveRequest)> = None;
            for n in 0..steps {
                let now = t0 + step * n;
                for a in attackers {
                    if let Some((_, _, c)) = r.admit_at(ip(a), &o, now) {
                        attacker_conns.push((now, c));
                    }
                }
                if n % owner_every == 0 {
                    let (_, conn, close) = r
                        .admit_at(ip(owner_ip), &o, now)
                        .unwrap_or_else(|| panic!("{name}: the owner was refused at {n}"));
                    if signing_in.is_none() {
                        signing_in = Some((close.clone(), conn.anonymous_request()));
                    }
                    owner_admitted.push((now, close));
                }
                for (at, close) in &owner_admitted {
                    if now.saturating_duration_since(*at) < NEW_CONNECTION_GRACE {
                        assert!(
                            !close.is_cancelled(),
                            "{name}: an owner connection admitted {:?} ago was evicted",
                            now.saturating_duration_since(*at)
                        );
                    }
                }
                if let Some((close, _)) = &signing_in {
                    assert!(!close.is_cancelled(), "{name}: evicted while signing in");
                }
            }
            // The attackers really did keep only young connections.
            let end = t0 + step * (steps - 1);
            assert!(
                attacker_conns
                    .iter()
                    .filter(|(_, c)| !c.is_cancelled())
                    .all(|(at, _)| end.saturating_duration_since(*at) < NEW_CONNECTION_GRACE),
                "{name}: an attacker connection outlived its grace period"
            );
        }
    }

    /// Review of `8043887`, finding A: attackers filling the table from two
    /// wider networks (each at its cap, every connection young) do not keep
    /// an owner on a third network out, and do not evict it within its
    /// grace period.
    #[test]
    fn two_full_wider_networks_do_not_keep_another_network_out() {
        let attackers = ["192.0.2.66", "192.0.2.67", "198.51.100.66", "198.51.100.67"];
        let owner_ip = "203.0.113.11";
        let o = ServeOptions::default();
        assert_eq!(
            o.max_connections_per_wide_network * 2,
            o.max_connections,
            "the scenario needs two wider networks to fill the table"
        );
        for per_second in [20u32, 200] {
            let r = Registry::default();
            let step = Duration::from_secs(1) / per_second;
            let steps = per_second * 20;
            let owner_every = (per_second / 4).max(1); // every 250 ms
            let t0 = Instant::now();
            let mut owner_admitted = Vec::new();
            for n in 0..steps {
                let now = t0 + step * n;
                for a in attackers {
                    let _ = r.admit_at(ip(a), &o, now);
                }
                if n % owner_every == 0 {
                    let (_, _, close) = r
                        .admit_at(ip(owner_ip), &o, now)
                        .unwrap_or_else(|| panic!("{per_second}/s: the owner was refused at {n}"));
                    owner_admitted.push((now, close));
                }
                for (at, close) in &owner_admitted {
                    if now.saturating_duration_since(*at) < NEW_CONNECTION_GRACE {
                        assert!(
                            !close.is_cancelled(),
                            "{per_second}/s: an owner connection admitted {:?} ago was evicted",
                            now.saturating_duration_since(*at)
                        );
                    }
                }
                assert!(r.lock().len() <= o.max_connections);
            }
        }
    }

    /// Review M-1: a household's signed-in connections do not use up its
    /// wider network's share.
    #[test]
    fn signed_in_connections_do_not_count_toward_the_wider_network_cap() {
        let r = Registry::default();
        let o = ServeOptions::default();
        let t0 = Instant::now();
        let mut held = Vec::new();
        for host in 1..=3 {
            for _ in 0..60 {
                let (_, c, close) = r.admit_at(ip(&format!("192.0.2.{host}")), &o, t0).unwrap();
                c.mark();
                held.push(close);
            }
        }
        assert!(held.len() > o.max_connections_per_wide_network);
        assert!(r.admit_at(ip("192.0.2.4"), &o, t0).is_some());
        assert!(held.iter().all(|c| !c.is_cancelled()));
    }

    /// Within a full wider network, busiest-pays never makes two networks
    /// evict each other: a newcomer whose network holds as many as (or one
    /// fewer than) the busiest is refused while every connection is young.
    #[test]
    fn a_full_wider_network_does_not_trade_young_connections_back_and_forth() {
        let r = Registry::default();
        let o = ServeOptions {
            max_connections_per_client: 4,
            max_connections_per_wide_network: 7,
            ..ServeOptions::default()
        };
        let t0 = Instant::now();
        let mut first = Vec::new();
        for _ in 0..4 {
            first.push(r.admit_at(ip("192.0.2.1"), &o, t0).unwrap().2);
        }
        let mut second = Vec::new();
        for _ in 0..3 {
            second.push(r.admit_at(ip("192.0.2.2"), &o, t0).unwrap().2);
        }
        let live = |v: &[CancellationToken]| v.iter().filter(|c| !c.is_cancelled()).count();
        // 4 against 3: refused, nothing evicted.
        assert!(r.admit_at(ip("192.0.2.2"), &o, t0).is_none());
        assert_eq!((live(&first), live(&second)), (4, 3));
        // A third network (0) displaces the busiest network's newest.
        let (_, _, third) = r.admit_at(ip("192.0.2.3"), &o, t0).unwrap();
        assert!(first[3].is_cancelled());
        assert_eq!((live(&first), live(&second)), (3, 3));
        // Now 3, 3, 1: the third network's next newcomer gets in (3 >= 1+2)
        // and takes the newest of the two busiest; then 3 against 2 and 2:
        // refused.
        assert!(r.admit_at(ip("192.0.2.3"), &o, t0).is_some());
        assert!(second[2].is_cancelled());
        assert_eq!((live(&first), live(&second)), (3, 2));
        assert!(r.admit_at(ip("192.0.2.3"), &o, t0).is_none());
        assert!(r.admit_at(ip("192.0.2.2"), &o, t0).is_none());
        assert!(!third.is_cancelled());
        assert_eq!((live(&first), live(&second)), (3, 2));
    }

    /// The owner's signed-in connections do not make the owner's network
    /// the "busiest": its new connection is admitted at the global cap and
    /// is not the first to go.
    #[test]
    fn signed_in_connections_do_not_make_a_network_pay() {
        let r = Registry::default();
        let o = opts(256, 64);
        let t0 = Instant::now();
        for _ in 0..3 {
            let (_, c, _) = r.admit_at(ip("192.0.2.10"), &o, t0).unwrap();
            c.mark();
        }
        for i in 0..253u32 {
            let _ = r.admit_at(ip(&format!("10.{}.{}.1", i / 250, i % 250)), &o, t0);
        }
        let held = t0 + NEW_CONNECTION_GRACE;
        let (_, _, owner_close) = r
            .admit_at(ip("192.0.2.10"), &o, held)
            .unwrap_or_else(|| panic!("the owner is refused"));
        // Past the owner's grace period too: attackers' older idle
        // connections go first.
        let later = held + NEW_CONNECTION_GRACE;
        for i in 0..100u32 {
            assert!(
                r.admit_at(
                    ip(&format!("10.{}.{}.2", 100 + i / 250, i % 250)),
                    &o,
                    later
                )
                .is_some()
            );
        }
        assert!(!owner_close.is_cancelled());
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
