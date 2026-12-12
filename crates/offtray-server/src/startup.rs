//! The composition shared by `run` and `desktop-host`: host configuration,
//! application state, HTTP listener, engine start, background upkeep, and
//! the orderly shutdown.

use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::api::{
    CreateAccountRequest, ListenInfo, ListenTls, MockAccountRequest, MockDataset, ServerMode,
    UpdateHostConfig,
};
use offtray_contracts::provider::Clock;
use offtray_engine::MailEngine;
use offtray_security::bootstrap::BootstrapSecret;
use offtray_security::host_config::{ValidatedHostConfig, validate_host_config};
use offtray_security::keys::KeyMaterial;
use offtray_storage::Store;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::http::server::{ServeOptions, serve};
use crate::state::{AppState, StateParts, WebRoot};

/// The WebAuthn user handle: the first 16 bytes of a key derived from the
/// server secret (stable for the installation, not personal data).
pub fn user_handle(keys: &KeyMaterial) -> [u8; 16] {
    let mut out = [0u8; 16];
    if let Ok(k) = keys.derive("webauthn-user-handle") {
        out.copy_from_slice(&k.expose()[..16]);
    }
    out
}

/// Inputs of [`start`].
pub struct Setup {
    pub mode: ServerMode,
    pub demo: bool,
    pub store: Store,
    pub engine: Arc<dyn MailEngine>,
    pub clock: Arc<dyn Clock>,
    pub user_handle: [u8; 16],
    pub bootstrap: Option<BootstrapSecret>,
    pub listener: TcpListener,
    pub tls: Option<TlsAcceptor>,
    pub web_root: WebRoot,
    /// Origins (and RP ID) from the configuration file, stored when the
    /// database has none yet (first-run access through a proxy or a name).
    pub seed_origins: Option<UpdateHostConfig>,
    pub serve: ServeOptions,
    pub shutdown: CancellationToken,
    /// Rate limiters; `None` for the defaults (tests inject others).
    pub limits: Option<crate::state::Limits>,
    /// Data directory of a headless server (setup-code file); `None` in
    /// desktop host mode.
    pub data_dir: Option<std::path::PathBuf>,
    /// Owner-configured trusted reverse proxies (rate-limit keys only).
    pub trusted_proxies: offtray_security::guards::TrustedProxies,
}

impl std::fmt::Debug for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Setup")
            .field("mode", &self.mode)
            .field("demo", &self.demo)
            .field("tls", &self.tls.is_some())
            .field("web_root", &self.web_root)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("the listening socket has no local address")]
    Address(#[source] std::io::Error),
    #[error("storage failed while starting ({0})")]
    Storage(&'static str),
    #[error("the configured origins are invalid: {0}")]
    Origins(#[from] offtray_security::host_config::HostConfigError),
    #[error(transparent)]
    State(#[from] crate::state::StateError),
}

/// A running server.
#[derive(Debug)]
pub struct Running {
    pub state: Arc<AppState>,
    pub port: u16,
    server: JoinHandle<()>,
    pump: JoinHandle<()>,
    upkeep: JoinHandle<()>,
}

async fn host_config(
    store: &Store,
    seed: Option<UpdateHostConfig>,
) -> Result<ValidatedHostConfig, StartError> {
    let stored = store
        .read(|rx| rx.host_config().get())
        .await
        .map_err(|e| StartError::Storage(e.code()))?;
    if stored.origins.is_empty()
        && let Some(seed) = seed.filter(|s| !s.origins.is_empty())
    {
        let validated = validate_host_config(&seed.origins, seed.relying_party_id.as_deref())?;
        let canonical = UpdateHostConfig {
            origins: validated
                .origins()
                .iter()
                .map(|o| o.as_str().to_owned())
                .collect(),
            relying_party_id: validated.relying_party_id().map(str::to_owned),
        };
        store
            .transaction(move |tx| tx.host_config().set(&canonical))
            .await
            .map_err(|e| StartError::Storage(e.code()))?;
        tracing::info!(target: "offtray_server", origins = validated.origins().len(), "registered the origins from the configuration file");
        return Ok(validated);
    }
    if let Ok(v) = validate_host_config(&stored.origins, stored.relying_party_id.as_deref()) {
        Ok(v)
    } else {
        tracing::warn!(target: "offtray_server", "the stored host configuration is invalid; serving loopback only");
        Ok(ValidatedHostConfig::loopback_only())
    }
}

/// Builds the state, starts serving, the engine and the upkeep tasks.
pub async fn start(setup: Setup) -> Result<Running, StartError> {
    let local = setup.listener.local_addr().map_err(StartError::Address)?;
    let config = host_config(&setup.store, setup.seed_origins).await?;
    let listen = ListenInfo {
        loopback_only: local.ip().is_loopback(),
        port: i64::from(local.port()),
        tls: if setup.tls.is_some() {
            ListenTls::Builtin
        } else {
            ListenTls::None
        },
    };
    let state = AppState::new(StateParts {
        mode: setup.mode,
        demo: setup.demo,
        store: setup.store.clone(),
        engine: Arc::clone(&setup.engine),
        clock: setup.clock,
        user_handle: setup.user_handle,
        bootstrap: setup.bootstrap,
        port: local.port(),
        listen,
        host_config: config,
        web_root: setup.web_root,
        shutdown: setup.shutdown.clone(),
        limits: setup.limits,
        data_dir: setup.data_dir,
        trusted_proxies: setup.trusted_proxies,
    })?;

    // Upkeep at start, then once a day (see `upkeep`).
    upkeep(&state).await;

    let router = crate::http::router(Arc::clone(&state));
    let server = tokio::spawn(serve(
        setup.listener,
        setup.tls,
        router,
        setup.serve,
        setup.shutdown.clone(),
    ));
    let pump = tokio::spawn(invalidate_counts(Arc::clone(&state)));
    let upkeep = tokio::spawn(daily_upkeep(Arc::clone(&state)));

    if let Err(e) = state.engine.start().await {
        tracing::warn!(target: "offtray_server", code = %e.code, "the mail engine did not start");
    }
    if setup.demo {
        create_demo_accounts(&state).await;
    }
    Ok(Running {
        port: local.port(),
        state,
        server,
        pump,
        upkeep,
    })
}

/// How long stored action results (replays, undo) and the provider changes
/// they made are kept once done.
const ACTION_HISTORY: Duration = Duration::from_hours(30 * 24);
/// How long the security log is kept.
const SECURITY_LOG: Duration = Duration::from_hours(365 * 24);
const UPKEEP_INTERVAL: Duration = Duration::from_hours(24);

/// Keeps the database from growing without bound: expired sessions, spent
/// codes, and history past its retention. Failures are logged and retried at
/// the next run; queued and failed changes are never removed.
async fn upkeep(state: &AppState) {
    let _ = state.auth.sessions.prune_expired().await;
    let _ = state.auth.codes.prune().await;
    let now = state.auth.clock.now();
    let (Some(actions), Some(security)) = (
        now.checked_sub(ACTION_HISTORY),
        now.checked_sub(SECURITY_LOG),
    ) else {
        return;
    };
    let pruned = state
        .store
        .transaction(move |tx| {
            Ok::<_, offtray_storage::StorageError>((
                tx.mutations().prune_applied(actions)?,
                tx.operations().prune(actions)?,
                tx.security_events().prune(security)?,
            ))
        })
        .await;
    match pruned {
        Ok((mutations, operations, events)) => tracing::debug!(
            target: "offtray_server",
            mutations,
            operations,
            events,
            "upkeep: pruned history"
        ),
        Err(e) => {
            tracing::warn!(target: "offtray_server", storage = e.code(), "upkeep: pruning history failed");
        }
    }
}

async fn daily_upkeep(state: Arc<AppState>) {
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => return,
            () = tokio::time::sleep(UPKEEP_INTERVAL) => upkeep(&state).await,
        }
    }
}

/// Drops cached view counts on every engine event (and on a lag).
async fn invalidate_counts(state: Arc<AppState>) {
    let mut rx = state.engine.subscribe();
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => return,
            r = rx.recv() => match r {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => state.counts.invalidate(),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            },
        }
    }
}

/// Demo mode: two mock accounts (personal with labels, work with folders)
/// when the database has none.
async fn create_demo_accounts(state: &AppState) {
    match state.engine.list_accounts().await {
        Ok(list) if !list.is_empty() => return,
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(target: "offtray_server", code = %e.code, "demo: could not list accounts");
            return;
        }
    }
    for _ in 0..2 {
        let req = CreateAccountRequest::Mock(MockAccountRequest {
            display_name: None,
            dataset: MockDataset::Demo,
        });
        if let Err(e) = state.engine.create_account(req).await {
            tracing::warn!(target: "offtray_server", code = %e.code, "demo: could not create a mock account");
            return;
        }
    }
    tracing::info!(target: "offtray_server", "demo: created two synthetic accounts");
}

impl Running {
    /// Stops accepting, ends event streams, lets requests drain, stops the
    /// engine, then checkpoints and closes the store.
    pub async fn shutdown(self) {
        self.state.shutdown.cancel();
        let _ = self.server.await;
        let _ = self.pump.await;
        let _ = self.upkeep.await;
        self.state.push.stop().await;
        self.state.engine.stop().await;
        if let Err(e) = self.state.store.close().await {
            tracing::warn!(target: "offtray_server", storage = e.code(), "closing the store failed");
        }
    }
}
