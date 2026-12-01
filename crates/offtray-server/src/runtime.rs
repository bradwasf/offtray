//! The Tokio runtime and process signals.
//!
//! A background service: one async thread (`current_thread`) answers HTTP
//! and drives the engine; blocking work (SQLite, files) runs on a small
//! blocking pool whose threads run at utility `QoS` on macOS and exit after
//! ten idle seconds, so an idle server has one thread parked in `kevent`.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// Most threads of the blocking pool (storage uses one writer and three
/// readers; the rest is file I/O and parsing).
pub const MAX_BLOCKING_THREADS: usize = 8;

pub fn build() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .thread_keep_alive(Duration::from_secs(10))
        .thread_name("offtray-blocking")
        .on_thread_start(|| {
            crate::qos::background_thread();
        })
        .build()
}

/// Cancels `token` on SIGINT or SIGTERM.
pub fn cancel_on_signals(token: CancellationToken) {
    tokio::spawn(async move {
        let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        else {
            let _ = tokio::signal::ctrl_c().await;
            token.cancel();
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
            () = token.cancelled() => return,
        }
        tracing::info!(target: "offtray_server", "shutting down (signal)");
        token.cancel();
    });
}
