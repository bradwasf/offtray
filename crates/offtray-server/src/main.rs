//! `offtray-server`: see `offtray-server --help` and the crate README.

use offtray_server::cli::{self, Command};
use offtray_server::commands::{self, Failure};
use offtray_server::console;
use offtray_server::logging::{self, Verbosity};
use offtray_server::meta;
use tokio_util::sync::CancellationToken;

fn version_line() -> String {
    format!(
        "{} {} (API {}, web UI {})",
        meta::BINARY,
        meta::SERVER_VERSION,
        meta::API_VERSION,
        if meta::web_ui_bundled() {
            "embedded"
        } else {
            "not bundled"
        }
    )
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let command = match cli::parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            console::say(&format!(
                "error: {e}\nRun `{} --help` for usage.",
                meta::BINARY
            ));
            std::process::exit(2);
        }
    };
    match command {
        Command::Help(text) => {
            console::out(text.unwrap_or(cli::HELP));
            return;
        }
        Command::Version => {
            console::out(&version_line());
            return;
        }
        _ => {}
    }
    let runtime = match offtray_server::runtime::build() {
        Ok(rt) => rt,
        Err(e) => {
            console::say(&format!("error: could not start the runtime: {e}"));
            std::process::exit(1);
        }
    };
    let code = runtime.block_on(async move {
        let shutdown = CancellationToken::new();
        let result: Result<(), Failure> = match command {
            Command::Init(a) => commands::init::init(a).await,
            Command::Run(a) => {
                offtray_server::runtime::cancel_on_signals(shutdown.clone());
                commands::run::run(*a, shutdown).await
            }
            Command::DesktopHost => {
                logging::init(Verbosity::Normal);
                offtray_server::runtime::cancel_on_signals(shutdown.clone());
                let code =
                    offtray_server::desktop::run(tokio::io::stdin(), tokio::io::stdout(), shutdown)
                        .await;
                return code;
            }
            Command::SetupCode(l) => commands::setup_code::setup_code(l).await,
            Command::Doctor { locate, backup } => commands::doctor::doctor(locate, backup).await,
            Command::Backup { locate, out } => commands::backup::backup(locate, out).await,
            Command::Healthcheck(a) => commands::healthcheck::healthcheck(a).await,
            Command::Backup {
                locate,
                out,
                recipient,
            } => commands::backup::backup(locate, out, recipient).await,
            Command::BackupKey(a) => commands::backup_key::backup_key(a).await,
            Command::Restore(a) => commands::restore::restore(*a).await,
            Command::Help(_) | Command::Version => Ok(()),
        };
        match result {
            Ok(()) => 0,
            Err(f) => commands::report(&f),
        }
    });
    // Do not wait for the blocking pool (stdin reader) to wind down.
    runtime.shutdown_timeout(std::time::Duration::from_millis(500));
    std::process::exit(code);
}
