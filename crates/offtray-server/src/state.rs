//! Process-wide state shared by every request.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use offtray_contracts::api::{ListenInfo, ServerMode, ViewCounts};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::provider::Clock;
use offtray_contracts::{Instant, SessionId};
use offtray_engine::MailEngine;
use offtray_security::bootstrap::BootstrapSecret;
use offtray_security::guards::{HostPolicy, InvalidPort, TrustedProxies};
use offtray_security::host_config::ValidatedHostConfig;
use offtray_security::rate_limit::{
    AuthRateLimiter, DEFAULT_MAX_KEYS, InvalidRateLimit, RateLimit, TokenBucketLimiter,
};
use offtray_storage::Store;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::auth::Auth;

/// Where the web UI comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebRoot {
    /// Built into the binary (or the placeholder page).
    Embedded,
    /// A directory on disk (development).
    Dir(PathBuf),
}

/// The owner's host configuration and the guard built from it.
#[derive(Debug, Clone)]
pub struct HostState {
    pub config: ValidatedHostConfig,
    pub policy: HostPolicy,
}

/// Session-scoped limits for expensive routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Expensive {
    Search,
    AccountTest,
    AccountCreate,
    OAuthStart,
    Actions,
    Upload,
    PairingCode,
}

impl Expensive {
    const ALL: [Self; 7] = [
        Self::Search,
        Self::AccountTest,
        Self::AccountCreate,
        Self::OAuthStart,
        Self::Actions,
        Self::Upload,
        Self::PairingCode,
    ];

    const fn limit(self) -> RateLimit {
        const fn ms(n: u64) -> Duration {
            Duration::from_millis(n)
        }
        match self {
            Self::Search => RateLimit::new(30, ms(500)),
            Self::AccountTest | Self::AccountCreate | Self::OAuthStart => {
                RateLimit::new(5, ms(10_000))
            }
            // Bulk actions cost more than one token (see dispatch).
            Self::Actions => RateLimit::new(120, ms(250)),
            Self::Upload => RateLimit::new(20, ms(2_000)),
            Self::PairingCode => RateLimit::new(10, ms(30_000)),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::AccountTest => "account_test",
            Self::AccountCreate => "account_create",
            Self::OAuthStart => "oauth_start",
            Self::Actions => "actions",
            Self::Upload => "upload",
            Self::PairingCode => "pairing_code",
        }
    }
}

/// Every rate limiter of the server (in memory, per process).
#[derive(Debug)]
pub struct Limits {
    /// The public authentication routes (per client and global presets).
    pub auth: AuthRateLimiter,
    /// Other public routes (`/meta`, `/healthz`, the OAuth callback): per client.
    pub public_client: TokenBucketLimiter,
    /// Other public routes: global.
    pub public_global: TokenBucketLimiter,
    /// Expensive session routes, keyed by session.
    pub expensive: BTreeMap<Expensive, TokenBucketLimiter>,
}

impl Limits {
    /// The production limits.
    pub fn new(clock: &Arc<dyn Clock>) -> Result<Self, InvalidRateLimit> {
        Self::with_auth(AuthRateLimiter::with_defaults(clock)?, clock)
    }

    /// The production limits for everything but the public authentication
    /// routes (tests use generous ones there).
    pub fn with_auth(
        auth: AuthRateLimiter,
        clock: &Arc<dyn Clock>,
    ) -> Result<Self, InvalidRateLimit> {
        let mut expensive = BTreeMap::new();
        for e in Expensive::ALL {
            expensive.insert(
                e,
                TokenBucketLimiter::new(e.limit(), 1_000, Arc::clone(clock))?,
            );
        }
        Ok(Self {
            auth,
            public_client: TokenBucketLimiter::new(
                RateLimit::new(120, Duration::from_millis(100)),
                DEFAULT_MAX_KEYS,
                Arc::clone(clock),
            )?,
            public_global: TokenBucketLimiter::new(
                RateLimit::new(1_000, Duration::from_millis(10)),
                1,
                Arc::clone(clock),
            )?,
            expensive,
        })
    }
}

/// Cached `GET /conversations/counts` (about 20 ms at 100 000 messages),
/// invalidated by every engine event.
#[derive(Debug, Default)]
pub struct ViewCountCache {
    inner: Mutex<(u64, Option<ViewCounts>)>,
}

impl ViewCountCache {
    pub fn get(&self) -> (u64, Option<ViewCounts>) {
        let g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (g.0, g.1.clone())
    }

    /// Stores `counts` computed at `generation` unless invalidated since.
    pub fn put(&self, generation: u64, counts: ViewCounts) {
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.0 == generation {
            g.1 = Some(counts);
        }
    }

    pub fn invalidate(&self) {
        let mut g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.0 = g.0.wrapping_add(1);
        g.1 = None;
    }
}

/// Open event streams per session (bounded).
#[derive(Debug, Default)]
pub struct StreamRegistry {
    inner: Mutex<(usize, HashMap<SessionId, usize>)>,
}

/// Most event streams one session may hold open.
pub const MAX_STREAMS_PER_SESSION: usize = 4;
/// Most event streams in total.
pub const MAX_STREAMS: usize = 64;

/// Releases a stream slot on drop.
#[derive(Debug)]
pub struct StreamSlot {
    registry: Arc<AppState>,
    session: SessionId,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut g = self
            .registry
            .streams
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.0 = g.0.saturating_sub(1);
        if let Some(n) = g.1.get_mut(&self.session) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                g.1.remove(&self.session);
            }
        }
    }
}

/// Inputs of [`AppState::new`].
#[derive(Debug)]
pub struct StateParts {
    pub mode: ServerMode,
    pub demo: bool,
    pub store: Store,
    pub engine: Arc<dyn MailEngine>,
    pub clock: Arc<dyn Clock>,
    /// 16 opaque bytes (WebAuthn user handle), derived from the server secret.
    pub user_handle: [u8; 16],
    pub bootstrap: Option<BootstrapSecret>,
    pub port: u16,
    pub listen: ListenInfo,
    pub host_config: ValidatedHostConfig,
    pub web_root: WebRoot,
    pub shutdown: CancellationToken,
    /// Rate limiters; `None` for the defaults.
    pub limits: Option<Limits>,
    /// The data directory of a headless server (the console's setup-code
    /// file lives there); `None` in desktop host mode.
    pub data_dir: Option<PathBuf>,
    /// Reverse proxies whose forwarding header gives the client address for
    /// rate limiting (configured by the owner; default none).
    pub trusted_proxies: TrustedProxies,
}

/// Requests to public routes that may be in flight at once (security review
/// F-03). A slot is taken only once the request body has arrived and is
/// held while the handler runs (milliseconds for every public route).
pub const MAX_ANONYMOUS_IN_FLIGHT: usize = 32;
/// Of those, at most this many from one client network (an IPv4 address,
/// an IPv6 /64; the forwarded client behind a configured trusted proxy).
pub const MAX_ANONYMOUS_PER_CLIENT: usize = 4;
/// Of those, this many are reserved for networks holding no slot at all, so
/// no set of clients can occupy every slot (security review F-12).
pub const ANONYMOUS_RESERVED: usize = 8;

#[derive(Debug, Default)]
struct BudgetState {
    held: HashMap<String, usize>,
    shared: usize,
    reserved: usize,
}

/// The anonymous in-flight budget (security review F-11, F-12):
///
/// - `MAX_ANONYMOUS_IN_FLIGHT - ANONYMOUS_RESERVED` shared slots, at most
///   `MAX_ANONYMOUS_PER_CLIENT` per client network;
/// - `ANONYMOUS_RESERVED` slots usable only by a network holding none.
///
/// Guarantee: a request from a network holding no slot is refused only when
/// every shared slot is held (that takes at least 6 networks at 4 each) and
/// every reserved slot is held by a different further network: fewer than
/// 14 simultaneously active networks can never make a fresh network's
/// request wait. Whatever key a request claims, the total never exceeds the
/// global ceiling.
#[derive(Debug)]
pub struct AnonymousBudget {
    state: Mutex<BudgetState>,
    shared_cap: usize,
    reserved_cap: usize,
    per_client_cap: usize,
}

/// One admitted anonymous request; frees its slot when dropped.
#[derive(Debug)]
pub struct AnonymousSlot {
    budget: Arc<AnonymousBudget>,
    client: String,
    reserved: bool,
}

impl AnonymousBudget {
    pub fn new(global: usize, per_client: usize, reserved: usize) -> Arc<Self> {
        let reserved = reserved.min(global);
        Arc::new(Self {
            state: Mutex::new(BudgetState::default()),
            shared_cap: global - reserved,
            reserved_cap: reserved,
            per_client_cap: per_client.max(1),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A slot for `client`, or `None`.
    pub fn try_admit(self: &Arc<Self>, client: &str) -> Option<AnonymousSlot> {
        let mut st = self.lock();
        let held = st.held.get(client).copied().unwrap_or(0);
        if held >= self.per_client_cap {
            return None;
        }
        let reserved = if st.shared < self.shared_cap {
            st.shared += 1;
            false
        } else if held == 0 && st.reserved < self.reserved_cap {
            st.reserved += 1;
            true
        } else {
            return None;
        };
        st.held.insert(client.to_owned(), held + 1);
        Some(AnonymousSlot {
            budget: Arc::clone(self),
            client: client.to_owned(),
            reserved,
        })
    }
}

impl Drop for AnonymousSlot {
    fn drop(&mut self) {
        let mut st = self.budget.lock();
        if self.reserved {
            st.reserved = st.reserved.saturating_sub(1);
        } else {
            st.shared = st.shared.saturating_sub(1);
        }
        if let Some(n) = st.held.get_mut(&self.client) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                st.held.remove(&self.client);
            }
        }
    }
}

/// The file the console's setup code is written to when stderr is not a
/// terminal (security review F-07).
pub const SETUP_CODE_FILE: &str = "setup-code.txt";

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error(transparent)]
    Session(#[from] offtray_security::sessions::SessionError),
    #[error(transparent)]
    RateLimit(#[from] InvalidRateLimit),
    #[error(transparent)]
    Port(#[from] InvalidPort),
}

/// Everything a request handler can reach.
#[derive(Debug)]
pub struct AppState {
    pub mode: ServerMode,
    pub demo: bool,
    pub started_at: Instant,
    pub store: Store,
    pub engine: Arc<dyn MailEngine>,
    pub auth: Auth,
    pub bootstrap: Option<BootstrapSecret>,
    host: RwLock<HostState>,
    pub port: u16,
    pub listen: ListenInfo,
    pub limits: Limits,
    pub counts: ViewCountCache,
    /// Events the server itself emits (preferences changed, ...), merged
    /// into every event stream with the engine's.
    pub server_events: broadcast::Sender<ServerEvent>,
    /// Sessions that ended (logout, revocation): their streams close.
    pub ended: broadcast::Sender<SessionId>,
    streams: StreamRegistry,
    pub shutdown: CancellationToken,
    pub web_root: WebRoot,
    /// Reverse proxies whose forwarded headers may be used (for rate-limit
    /// keys only; never authentication, never the scheme or host the guards
    /// check). Empty unless the owner configured `access.trusted_proxies`.
    pub trusted_proxies: TrustedProxies,
    /// Budget of anonymous in-flight requests ([`MAX_ANONYMOUS_IN_FLIGHT`],
    /// [`MAX_ANONYMOUS_PER_CLIENT`] per client key).
    pub anonymous: Arc<AnonymousBudget>,
    /// Optional local AI (off until the owner enables it; never contacts
    /// anything but a loopback endpoint).
    pub ai: Arc<offtray_ai::AiService>,
    /// Web Push (installed after start; see [`crate::push::install`]).
    pub push: crate::push::PushHandle,
    data_dir: Option<PathBuf>,
}

impl AppState {
    pub fn new(parts: StateParts) -> Result<Arc<Self>, StateError> {
        let policy = HostPolicy::new(parts.port, &parts.host_config)?;
        let auth = Auth::new(
            parts.store.clone(),
            Arc::clone(&parts.clock),
            parts.user_handle,
        )?;
        let limits = match parts.limits {
            Some(l) => l,
            None => Limits::new(&parts.clock)?,
        };
        let (server_events, _) = broadcast::channel(64);
        let (ended, _) = broadcast::channel(64);
        Ok(Arc::new(Self {
            mode: parts.mode,
            demo: parts.demo,
            started_at: parts.clock.now(),
            store: parts.store,
            engine: parts.engine,
            auth,
            bootstrap: parts.bootstrap,
            host: RwLock::new(HostState {
                config: parts.host_config,
                policy,
            }),
            port: parts.port,
            listen: parts.listen,
            limits,
            counts: ViewCountCache::default(),
            server_events,
            ended,
            streams: StreamRegistry::default(),
            shutdown: parts.shutdown,
            web_root: parts.web_root,
            trusted_proxies: parts.trusted_proxies,
            anonymous: AnonymousBudget::new(
                MAX_ANONYMOUS_IN_FLIGHT,
                MAX_ANONYMOUS_PER_CLIENT,
                ANONYMOUS_RESERVED,
            ),
            ai: Arc::new(offtray_ai::AiService::new(
                Arc::new(offtray_ai::OllamaClient::default()),
                Arc::new(|| {
                    offtray_security::tokens::random_id().unwrap_or_else(|_| "0".to_owned())
                }),
                offtray_ai::DEFAULT_QUEUE,
            )),
            push: crate::push::PushHandle::default(),
            data_dir: parts.data_dir,
        }))
    }

    /// Where the console's setup code file is (headless only).
    pub fn setup_code_file(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join(SETUP_CODE_FILE))
    }

    /// Deletes the console's setup-code file once it is no longer needed
    /// (the server has an owner, or a pairing code was redeemed).
    pub fn forget_setup_code_file(&self) {
        if let Some(path) = self.setup_code_file()
            && let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(target: "offtray_server", kind = ?e.kind(), "could not delete the setup code file");
        }
    }

    /// A snapshot of the host configuration and guard.
    pub fn host(&self) -> HostState {
        self.host
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Replaces the host configuration (after it was stored).
    pub fn set_host_config(&self, config: ValidatedHostConfig) -> Result<(), InvalidPort> {
        let policy = HostPolicy::new(self.port, &config)?;
        let mut g = self
            .host
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = HostState { config, policy };
        Ok(())
    }

    /// Reserves an event-stream slot for `session`, or `None` at the cap.
    pub fn open_stream(self: &Arc<Self>, session: &SessionId) -> Option<StreamSlot> {
        let mut g = self
            .streams
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let per = g.1.get(session).copied().unwrap_or(0);
        if g.0 >= MAX_STREAMS || per >= MAX_STREAMS_PER_SESSION {
            return None;
        }
        g.0 += 1;
        g.1.insert(session.clone(), per + 1);
        drop(g);
        Some(StreamSlot {
            registry: Arc::clone(self),
            session: session.clone(),
        })
    }

    /// Tells open event streams of `session` that it ended.
    pub fn session_ended(&self, session: &SessionId) {
        let _ = self.ended.send(session.clone());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn one_client_holds_at_most_its_share_and_keys_never_raise_the_ceiling() {
        let b = AnonymousBudget::new(8, 2, 2);
        let a1 = b.try_admit("a").unwrap();
        let _a2 = b.try_admit("a").unwrap();
        assert!(b.try_admit("a").is_none(), "per-client cap");
        // Cycling keys only splits the global ceiling.
        let others: Vec<_> = (0..10)
            .filter_map(|i| b.try_admit(&format!("k{i}")))
            .collect();
        assert_eq!(others.len(), 6);
        assert!(b.try_admit("fresh").is_none(), "global ceiling");
        drop(a1);
        assert!(b.try_admit("a").is_some(), "freed when the request ends");
    }

    /// F-12 reproduction: eight networks at their share no longer fill the
    /// budget; a fresh network always finds a slot while fewer than 14
    /// networks are active, and networks already holding slots cannot take
    /// the reserve.
    #[test]
    fn a_fresh_network_is_admitted_while_fewer_than_14_networks_flood() {
        let b = AnonymousBudget::new(
            MAX_ANONYMOUS_IN_FLIGHT,
            MAX_ANONYMOUS_PER_CLIENT,
            ANONYMOUS_RESERVED,
        );
        let mut held = Vec::new();
        for n in 0..13 {
            for _ in 0..10 {
                if let Some(s) = b.try_admit(&format!("attacker-{n}")) {
                    held.push(s);
                }
            }
        }
        // 6 networks fill the shared 24, 7 more take one reserved slot each.
        assert_eq!(held.len(), 31);
        assert!(
            b.try_admit("attacker-0").is_none(),
            "a holder cannot take the reserve"
        );
        let owner = b.try_admit("owner");
        assert!(owner.is_some(), "the owner's network is admitted");
        assert!(b.try_admit("one-more").is_none(), "the ceiling holds");
    }
}
