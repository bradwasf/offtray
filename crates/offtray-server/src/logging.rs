//! Logs: plain text on stderr (never stdout), no colours.
//!
//! What is logged: operation categories, route templates, statuses,
//! durations, request ids, reason codes. What never is: subjects, bodies,
//! addresses, filenames, cookies, tokens, codes, keys, secret-bearing URLs
//! or raw paths and queries. `webauthn_rs*` and the protocol crates are
//! kept at `warn`.

use tracing::Level;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// Verbosity chosen on the command line or in the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Verbosity {
    Quiet,
    #[default]
    Normal,
    Debug,
}

impl Verbosity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "quiet" | "warn" => Some(Self::Quiet),
            "normal" | "info" => Some(Self::Normal),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    const fn ours(self) -> Level {
        match self {
            Self::Quiet => Level::WARN,
            Self::Normal => Level::INFO,
            Self::Debug => Level::DEBUG,
        }
    }
}

/// The filter: our crates at the chosen level, third-party at `warn`.
pub fn filter(verbosity: Verbosity) -> Targets {
    let ours = verbosity.ours();
    Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("offtray_server", ours)
        .with_target("offtray_engine", ours)
        .with_target("offtray_storage", ours)
        .with_target("offtray_provider_mock", ours)
        .with_target("offtray_provider_imap", Level::INFO.min(ours))
        // Connect, send and sign-in outcomes; their per-request debug lines
        // stay off, as for IMAP.
        .with_target("offtray_provider_gmail", Level::INFO.min(ours))
        .with_target("offtray_provider_graph", Level::INFO.min(ours))
        .with_target("offtray_security", ours)
        // Local AI: `ai request done` / `ai request failed` with the task, an
        // outcome code and the duration (docs/features/local-ai.md).
        .with_target("offtray_ai", ours)
        .with_target("webauthn_rs", Level::WARN)
        .with_target("webauthn_rs_core", Level::WARN)
        .with_target("webauthn_rs_proto", Level::WARN)
        .with_target("hyper", Level::WARN)
        .with_target("async_imap", Level::WARN)
        .with_target("async_smtp", Level::WARN)
}

/// Installs the global subscriber writing to `writer`. A second call (tests)
/// leaves the first one in place.
pub fn init_with<W>(verbosity: Verbosity, writer: W)
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(true)
        .with_writer(writer);
    let _ = tracing_subscriber::registry()
        .with(layer)
        .with(filter(verbosity))
        .try_init();
}

/// Installs the global subscriber writing to stderr.
pub fn init(verbosity: Verbosity) {
    init_with(verbosity, std::io::stderr);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ai_outcomes_are_logged_at_the_default_level() {
        let normal = filter(Verbosity::Normal);
        assert!(normal.would_enable("offtray_ai", &Level::INFO));
        assert!(!normal.would_enable("offtray_ai", &Level::DEBUG));
        assert!(!filter(Verbosity::Quiet).would_enable("offtray_ai", &Level::INFO));
    }

    #[test]
    fn provider_outcomes_are_logged_and_request_traces_are_not() {
        for target in [
            "offtray_provider_imap",
            "offtray_provider_gmail",
            "offtray_provider_graph",
        ] {
            assert!(
                filter(Verbosity::Normal).would_enable(target, &Level::INFO),
                "{target}"
            );
            assert!(
                !filter(Verbosity::Debug).would_enable(target, &Level::DEBUG),
                "{target}"
            );
            assert!(
                !filter(Verbosity::Quiet).would_enable(target, &Level::INFO),
                "{target}"
            );
        }
    }
}
