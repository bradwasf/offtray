//! `offtray-server run`: headless mode.

use std::sync::Arc;

use offtray_contracts::api::{ServerMode, UpdateHostConfig};
use offtray_contracts::provider::{Clock, SystemClock};
use offtray_storage::Store;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use super::{Failure, blocking, load_config, load_keys, open_store, secret_store, show};
use crate::cli::RunArgs;
use crate::config::Config;
use crate::console::say;
use crate::http::server::ServeOptions;
use crate::meta;
use crate::state::WebRoot;

/// The effective settings of `run`, after applying flags over the file.
#[derive(Debug)]
struct Effective {
    config: Config,
    demo: bool,
    web_root: WebRoot,
    seed: Option<UpdateHostConfig>,
}

fn effective(args: &RunArgs, mut config: Config) -> Result<Effective, Failure> {
    if let Some(l) = args.listen {
        config.listen.address = l;
    }
    if args.allow_non_loopback {
        config.listen.allow_non_loopback = true;
    }
    if args.tls_cert.is_some() {
        config.listen.tls_cert.clone_from(&args.tls_cert);
        config.listen.tls_key.clone_from(&args.tls_key);
    }
    if !config.listen.address.ip().is_loopback() && !config.listen.allow_non_loopback {
        return Err(Failure::new(format!(
            "Refusing to listen on {}: it is not a loopback address. If you really want this, add --allow-non-loopback (or allow_non_loopback = true in the configuration).",
            config.listen.address
        )));
    }
    let web_root = match args.web_root.as_ref().or(config.server.web_root.as_ref()) {
        Some(dir) => {
            let dir = crate::config::absolute(dir)
                .map_err(|_| Failure::new("The web root path is not usable."))?;
            if !dir.is_dir() {
                return Err(Failure::new(format!("{} is not a directory.", show(&dir))));
            }
            WebRoot::Dir(dir)
        }
        None => WebRoot::Embedded,
    };
    let origins = if args.origins.is_empty() {
        config.access.origins.clone()
    } else {
        args.origins.clone()
    };
    let rp = args
        .relying_party_id
        .clone()
        .or_else(|| config.access.relying_party_id.clone());
    let seed = (!origins.is_empty()).then_some(UpdateHostConfig {
        origins,
        relying_party_id: rp,
    });
    Ok(Effective {
        demo: args.demo || config.server.demo,
        config,
        web_root,
        seed,
    })
}

fn tls_acceptor(config: &Config) -> Result<Option<TlsAcceptor>, Failure> {
    let (Some(cert), Some(key)) = (&config.listen.tls_cert, &config.listen.tls_key) else {
        return Ok(None);
    };
    let chain = std::fs::read_to_string(cert)
        .map_err(|e| Failure::new(format!("Cannot read {}: {e}", show(cert))))?;
    let key_pem = zeroize::Zeroizing::new(
        std::fs::read_to_string(key)
            .map_err(|e| Failure::new(format!("Cannot read {}: {e}", show(key))))?,
    );
    let server = offtray_tls::server_config(&chain, &key_pem, &[b"http/1.1"])
        .map_err(|e| Failure::new(format!("The TLS certificate or key is not usable: {e}.")))?;
    Ok(Some(TlsAcceptor::from(server)))
}

/// Mints and prints the owner setup code while nobody owns the server.
async fn announce_setup_code(store: &Store, auth: &crate::auth::Auth) {
    let enrolled = store.read(|rx| rx.owner().enrolled()).await.unwrap_or(true);
    if enrolled {
        return;
    }
    match auth.codes.mint_owner_setup().await {
        Ok(issued) => {
            auth.record(offtray_security::redact::SecurityEvent::OwnerSetupCodeIssued)
                .await;
            say(&format!(
                "\n  Owner setup code: {}\n\n  Open the web interface and enter this code to become the owner of this server. It works once and expires in 24 hours (`{} setup-code` prints a new one).\n",
                issued.code.expose(),
                meta::BINARY
            ));
        }
        Err(_) => say("error: could not create the owner setup code."),
    }
}

pub async fn run(args: RunArgs, shutdown: CancellationToken) -> Result<(), Failure> {
    let (config, _) = load_config(&args.locate)?;
    let eff = effective(&args, config)?;
    let config = eff.config;
    let level = args
        .log
        .as_deref()
        .or(config.server.log.as_deref())
        .and_then(crate::logging::Verbosity::parse)
        .unwrap_or_default();
    crate::logging::init(level);

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let cfg = config.clone();
    let keys = blocking(move || load_keys(&cfg)).await??;
    let store = open_store(&config, &keys, Arc::clone(&clock)).await?;
    let secrets = secret_store(&config).await?;
    let tls = tls_acceptor(&config)?;

    let listener = crate::http::server::bind(config.listen.address)
        .await
        .map_err(|e| {
            Failure::new(format!(
                "Cannot listen on {}: {e}. Is another server running there? Choose another port with --listen.",
                config.listen.address
            ))
        })?;
    let local = listener
        .local_addr()
        .map_err(|_| Failure::new("The listening socket has no address."))?;
    if !local.ip().is_loopback() {
        say(&format!(
            "warning: listening on {local}, which other machines on your network can reach.\n  Every request still needs a signed-in session, and other devices must use an\n  HTTPS origin you registered. Prefer loopback behind Tailscale Serve or your own\n  HTTPS proxy, or use --tls-cert/--tls-key. Never expose the server to the internet\n  without HTTPS."
        ));
    }

    let engine = crate::engine::compose(store.clone(), secrets, Arc::clone(&clock));
    let running = crate::startup::start(crate::startup::Setup {
        mode: ServerMode::Headless,
        demo: eff.demo,
        store: store.clone(),
        engine,
        clock,
        user_handle: crate::startup::user_handle(&keys),
        bootstrap: None,
        listener,
        tls: tls.clone(),
        web_root: eff.web_root,
        seed_origins: eff.seed,
        serve: ServeOptions::default(),
        shutdown: shutdown.clone(),
        limits: None,
    })
    .await
    .map_err(|e| Failure::new(format!("The server could not start: {e}.")))?;
    drop(keys);

    let scheme = if tls.is_some() { "https" } else { "http" };
    tracing::info!(target: "offtray_server", port = running.port, "listening");
    say(&format!(
        "Offtray server {} is running at {scheme}://{local}{}. Stop it with Ctrl-C.",
        meta::SERVER_VERSION,
        if meta::web_ui_bundled() {
            ""
        } else {
            " (API only: this build has no web interface)"
        }
    ));
    announce_setup_code(&store, &running.state.auth).await;

    shutdown.cancelled().await;
    say("Stopping...");
    running.shutdown().await;
    say("Stopped.");
    Ok(())
}
