//! `offtray-server desktop-host`: the server as the desktop app's child
//! process, speaking the stdio protocol of `offtray-ipc`.
//!
//! 1. Read `init` (first line, within [`INIT_TIMEOUT`]) and validate it.
//! 2. Open the store with the supplied keys (`database_key_rejected`,
//!    `migration_failed` on failure).
//! 3. Start the secret broker (`secret.*` over the pipe) and fetch or
//!    create the server secret under [`SERVER_SECRET_KEY`].
//! 4. Compose the engine, bind `127.0.0.1` on the preferred port or a free
//!    one (`port_unavailable` if neither works), send `ready` with origin
//!    `http://127.0.0.1:<port>`.
//! 5. Run until `shutdown`, stdin EOF or SIGINT/SIGTERM; then stop
//!    accepting, close event streams, stop the engine, checkpoint and close
//!    the store, exit 0.
//!
//! stdout carries only protocol lines (one writer task owns it); logs go
//! to stderr and never contain the keys, the bootstrap secret or secret
//! values.

pub mod broker;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use offtray_contracts::api::ServerMode;
use offtray_contracts::provider::{Clock, SecretKey, SystemClock};
use offtray_ipc::{
    Decoded, Fatal, FatalCode, Init, NdjsonReader, NdjsonWriter, PROTOCOL_VERSION, Ready,
    ServerToShell, ShellToServer, UrlString,
};
use offtray_security::bootstrap::BootstrapSecret;
use offtray_security::keys::KeyMaterial;
use offtray_security::secret_store::SecretStore;
use offtray_security::{Key32, SecretString};
use offtray_storage::{Key256, OpenOptions, StorageError, Store, StoreKeys};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use self::broker::SecretBroker;
use crate::http::server::ServeOptions;
use crate::meta;
use crate::state::WebRoot;

/// How long the app has to send `init`.
pub const INIT_TIMEOUT: Duration = Duration::from_secs(10);
/// Secret-store key of the server secret in the app's Keychain service.
pub const SERVER_SECRET_KEY: &str = "server/secret";

/// A fatal start-up problem: what the app shows.
#[derive(Debug, Clone)]
pub struct FatalError {
    pub code: FatalCode,
    pub message: &'static str,
}

impl FatalError {
    const fn new(code: FatalCode, message: &'static str) -> Self {
        Self { code, message }
    }
}

fn decode_key(b64: &str) -> Option<Key32> {
    let s = b64.trim_end_matches('=');
    let engines = [
        base64::engine::general_purpose::STANDARD_NO_PAD,
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ];
    engines.iter().find_map(|e| {
        let bytes = Zeroizing::new(e.decode(s).ok()?);
        Key32::from_slice(&bytes)
    })
}

/// Validated contents of `init`.
#[derive(Debug)]
pub struct Validated {
    pub data_dir: PathBuf,
    pub web_root: WebRoot,
    pub database_key: Key32,
    pub blob_key: Key32,
    pub bootstrap: BootstrapSecret,
    pub preferred_port: u16,
    pub demo: bool,
}

/// Checks `init` beyond its wire bounds.
pub fn validate_init(init: &Init) -> Result<Validated, FatalError> {
    let bad = |m| FatalError::new(FatalCode::BadInit, m);
    let data_dir = PathBuf::from(init.data_dir.as_str());
    if !data_dir.is_absolute() {
        return Err(bad("The data directory must be an absolute path."));
    }
    let web_root = match init.web_root.as_str() {
        "embedded" => WebRoot::Embedded,
        dir => {
            let p = PathBuf::from(dir);
            if !p.is_absolute() || !p.is_dir() {
                return Err(bad(
                    "The web root must be \"embedded\" or an existing absolute directory.",
                ));
            }
            WebRoot::Dir(p)
        }
    };
    let database_key = decode_key(init.database_key.as_str())
        .ok_or(bad("The database key must be 32 bytes, base64."))?;
    let blob_key =
        decode_key(init.blob_key.as_str()).ok_or(bad("The blob key must be 32 bytes, base64."))?;
    if offtray_security::tokens::constant_time_eq(database_key.expose(), blob_key.expose()) {
        return Err(bad("The database and blob keys must be independent."));
    }
    let bootstrap = BootstrapSecret::new(init.bootstrap_secret.as_str())
        .map_err(|_| bad("The bootstrap secret is too short."))?;
    Ok(Validated {
        data_dir,
        web_root,
        database_key,
        blob_key,
        bootstrap,
        preferred_port: init.preferred_port,
        demo: init.demo,
    })
}

/// The fatal code for a store that does not open.
pub fn storage_fatal(e: &StorageError) -> FatalError {
    if e.is_key_rejected() {
        FatalError::new(
            FatalCode::DatabaseKeyRejected,
            "The database could not be opened with the key from the Keychain.",
        )
    } else if e.is_migration_failure() {
        FatalError::new(
            FatalCode::MigrationFailed,
            "The database could not be upgraded to this version.",
        )
    } else {
        FatalError::new(FatalCode::Internal, "The database could not be opened.")
    }
}

/// Binds 127.0.0.1 on `preferred` (when non-zero), else on a free port.
pub async fn bind_loopback(preferred: u16) -> Result<TcpListener, FatalError> {
    if preferred != 0
        && let Ok(l) = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, preferred))).await
    {
        return Ok(l);
    }
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .map_err(|_| {
            FatalError::new(
                FatalCode::PortUnavailable,
                "No loopback port could be opened.",
            )
        })
}

async fn server_secret(broker: &SecretBroker) -> Result<Key32, FatalError> {
    let fail = || {
        FatalError::new(
            FatalCode::Internal,
            "The server secret could not be read from or saved to the Keychain.",
        )
    };
    let key = SecretKey::new(SERVER_SECRET_KEY).map_err(|_| fail())?;
    if let Some(v) = broker.get(&key).await.map_err(|_| fail())? {
        return decode_key(v.expose()).ok_or_else(fail);
    }
    let fresh = Key32::generate().map_err(|_| fail())?;
    let encoded =
        SecretString::new(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(fresh.expose()));
    broker.set(&key, &encoded).await.map_err(|_| fail())?;
    Ok(fresh)
}

/// Runs desktop host mode over `input`/`output` (stdin/stdout in the real
/// process). Returns the exit code.
pub async fn run<R, W>(input: R, output: W, shutdown: CancellationToken) -> i32
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut reader = NdjsonReader::new(input);
    let mut writer = NdjsonWriter::new(output);

    // 1. init
    let first = tokio::select! {
        () = shutdown.cancelled() => return 0,
        r = tokio::time::timeout(INIT_TIMEOUT, reader.next_message::<ShellToServer>()) => r,
    };
    let init = match first {
        Ok(Ok(Some(Ok(Decoded::Message(ShellToServer::Init(init)))))) => init,
        Ok(Ok(None)) => return 0,
        _ => {
            tracing::error!(target: "offtray_server::desktop", "the first message was not a valid init");
            let _ = writer
                .send(&ServerToShell::Fatal(Fatal {
                    code: FatalCode::BadInit,
                    message: "The first message must be a valid init.".to_owned(),
                }))
                .await;
            return 1;
        }
    };
    let validated = match validate_init(&init) {
        Ok(v) => v,
        Err(f) => return fatal(&mut writer, &f).await,
    };
    drop(init);

    // The writer task owns stdout from here on.
    let (out_tx, mut out_rx) = mpsc::channel::<ServerToShell>(64);
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if writer.send(&msg).await.is_err() {
                break;
            }
        }
        let _ = writer.close().await;
    });

    let broker = Arc::new(SecretBroker::new(out_tx.clone()));
    let stop = shutdown.clone();
    let reader_broker = Arc::clone(&broker);
    let reader_task = tokio::spawn(async move {
        loop {
            match reader.next_message::<ShellToServer>().await {
                Ok(Some(Ok(Decoded::Message(ShellToServer::SecretResult(r))))) => {
                    reader_broker.deliver(r);
                }
                Ok(Some(Ok(Decoded::Message(ShellToServer::Shutdown)))) => {
                    tracing::info!(target: "offtray_server::desktop", "shutdown requested by the app");
                    break;
                }
                Ok(Some(Ok(Decoded::Message(ShellToServer::Init(_))))) => {
                    tracing::warn!(target: "offtray_server::desktop", "ignored a second init");
                }
                Ok(Some(Ok(Decoded::Unknown(t)))) => {
                    tracing::debug!(target: "offtray_server::desktop", kind = t.as_str(), "ignored an unknown message");
                }
                Ok(Some(Err(e))) => {
                    tracing::warn!(target: "offtray_server::desktop", error = %e, "ignored an invalid line");
                }
                Ok(None) | Err(_) => {
                    tracing::info!(target: "offtray_server::desktop", "the app closed the pipe");
                    break;
                }
            }
        }
        reader_broker.close();
        stop.cancel();
    });

    let code = match serve(validated, &broker, out_tx.clone(), shutdown.clone()).await {
        Ok(()) => 0,
        Err(f) => {
            let _ = out_tx
                .send(ServerToShell::Fatal(Fatal {
                    code: f.code,
                    message: f.message.to_owned(),
                }))
                .await;
            1
        }
    };
    shutdown.cancel();
    reader_task.abort();
    drop(broker);
    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;
    code
}

async fn fatal<W: AsyncWrite + Unpin>(writer: &mut NdjsonWriter<W>, f: &FatalError) -> i32 {
    tracing::error!(target: "offtray_server::desktop", code = f.code.as_str(), "cannot start");
    let _ = writer
        .send(&ServerToShell::Fatal(Fatal {
            code: f.code,
            message: f.message.to_owned(),
        }))
        .await;
    1
}

async fn serve(
    v: Validated,
    broker: &Arc<SecretBroker>,
    out: mpsc::Sender<ServerToShell>,
    shutdown: CancellationToken,
) -> Result<(), FatalError> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    if let Err(e) = crate::config::ensure_private_dir(&v.data_dir) {
        tracing::error!(target: "offtray_server::desktop", kind = ?e.kind(), "cannot create the data directory");
        return Err(FatalError::new(
            FatalCode::Internal,
            "The data directory could not be created.",
        ));
    }
    // Refuse a second server (or a running restore) on the same directory.
    let _instance = crate::commands::lock::try_acquire(&v.data_dir).map_err(|_| {
        FatalError::new(
            FatalCode::Internal,
            "Another Offtray server is using the data directory.",
        )
    })?;
    let keys = StoreKeys::new(
        Key256::from_bytes(v.database_key.expose()).map_err(|e| storage_fatal(&e))?,
        Key256::from_bytes(v.blob_key.expose()).map_err(|e| storage_fatal(&e))?,
    )
    .map_err(|e| storage_fatal(&e))?;
    let store = Store::open(OpenOptions::new(&v.data_dir, keys).clock(Arc::clone(&clock)))
        .await
        .map_err(|e| {
            tracing::error!(target: "offtray_server::desktop", storage = e.code(), "the store did not open");
            storage_fatal(&e)
        })?;

    let server_secret = match server_secret(broker).await {
        Ok(s) => s,
        Err(f) => {
            let _ = store.close().await;
            return Err(f);
        }
    };
    let material = KeyMaterial::from_parts(v.database_key, v.blob_key, server_secret)
        .map_err(|_| FatalError::new(FatalCode::BadInit, "The keys must be independent values."))?;
    let secrets: Arc<dyn SecretStore> = Arc::clone(broker) as Arc<dyn SecretStore>;
    let push_secrets = Arc::clone(&secrets);
    let engine = crate::engine::compose(store.clone(), secrets, Arc::clone(&clock));

    let listener = match bind_loopback(v.preferred_port).await {
        Ok(l) => l,
        Err(f) => {
            let _ = store.close().await;
            return Err(f);
        }
    };
    let running = crate::startup::start(crate::startup::Setup {
        mode: ServerMode::DesktopHost,
        demo: v.demo,
        store: store.clone(),
        engine: Arc::clone(&engine),
        clock: Arc::clone(&clock),
        user_handle: crate::startup::user_handle(&material),
        bootstrap: Some(v.bootstrap),
        listener,
        tls: None,
        web_root: v.web_root,
        seed_origins: None,
        serve: ServeOptions {
            max_connections: 64,
            ..ServeOptions::default()
        },
        shutdown: shutdown.clone(),
        limits: None,
        data_dir: None,
        trusted_proxies: offtray_security::guards::TrustedProxies::none(),
    })
    .await
    .map_err(|e| {
        tracing::error!(target: "offtray_server::desktop", error = %e, "the server did not start");
        FatalError::new(FatalCode::Internal, "The server could not start.")
    })?;
    drop(material);
    crate::push::install_default(&running.state, push_secrets);

    let origin = format!("http://127.0.0.1:{}", running.port);
    let ready = ServerToShell::Ready(Ready {
        protocol: PROTOCOL_VERSION,
        port: running.port,
        origin: UrlString::new(origin)
            .map_err(|_| FatalError::new(FatalCode::Internal, "bad origin"))?,
        server_version: meta::SERVER_VERSION.to_owned(),
    });
    let _ = out.send(ready).await;
    tracing::info!(target: "offtray_server::desktop", port = running.port, "ready");

    let notifier = tokio::spawn(
        crate::notifier::Notifier {
            engine,
            store,
            clock,
            out,
            shutdown: shutdown.clone(),
        }
        .run(),
    );

    shutdown.cancelled().await;
    tracing::info!(target: "offtray_server::desktop", "stopping");
    let _ = notifier.await;
    running.shutdown().await;
    Ok(())
}
