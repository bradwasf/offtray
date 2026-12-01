//! Push via IMAP IDLE on a dedicated INBOX connection (EXAMINE, so it can
//! never change state).
//!
//! `wait` parks one IDLE command and returns `Changed` on any untagged
//! mailbox update, or `Quiet` when the keepalive interval (default 25
//! minutes, below RFC 2177's 29) elapses; the connection stays open and the
//! next call re-issues IDLE. A connection that was just opened, the first
//! one or a replacement for a lost one (re-established with jittered
//! exponential backoff), is reported as `Changed` once: mail that arrived
//! before this connection selected the mailbox is never announced on it, so
//! the caller has to sync once to be sure it missed nothing. The only timer
//! while parked is the keepalive; there is no polling.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{CancellationToken, ChangeWait, ProviderError};

use crate::adapter::ImapSmtpAdapter;
use crate::imap::ImapSession;

#[derive(Debug, Default)]
pub(crate) struct IdleLane {
    session: Option<ImapSession>,
    /// Connections in a row that failed before an IDLE completed. Kept
    /// across calls: every reconnect returns to the caller first, and a
    /// server that keeps dropping IDLE must still be backed off from.
    failures: u32,
}

impl IdleLane {
    pub(crate) async fn close(&mut self) {
        self.failures = 0;
        if let Some(s) = self.session.take() {
            s.logout().await;
        }
    }

    pub(crate) fn drop_now(&mut self) {
        self.failures = 0;
        self.session = None;
    }
}

fn jitter(base: Duration) -> Duration {
    // 0.75 .. 1.25 of base, from the standard library's per-process random keys.
    let mut h = RandomState::new().build_hasher();
    h.write_u64(u64::try_from(base.as_nanos()).unwrap_or(u64::MAX));
    let r = h.finish() % 500;
    base.mul_f64(0.75 + f64::from(u32::try_from(r).unwrap_or(0)) / 1000.0)
}

async fn connect_with_backoff(
    adapter: &ImapSmtpAdapter,
    cancel: &CancellationToken,
) -> Result<Option<ImapSession>, ProviderError> {
    let backoff = adapter.runtime.reconnect_backoff;
    let mut delay = backoff.initial;
    loop {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let attempt = async {
            let mut session = adapter
                .connector
                .open_imap(cancel)
                .await
                .map_err(|f| f.error)?;
            if !session.caps.idle {
                session.logout().await;
                return Ok(None);
            }
            crate::adapter::guarded(
                cancel,
                adapter.runtime.timeouts.operation,
                session.examine("INBOX"),
            )
            .await
            .map_err(crate::errors::OpError::into_provider)?;
            Ok::<_, ProviderError>(Some(session))
        };
        match attempt.await {
            Ok(s) => return Ok(s),
            Err(e) if e.is_cancelled() => return Err(e),
            // Only transient failures are retried here; auth, TLS and policy errors surface.
            Err(e)
                if matches!(
                    e.category,
                    ErrorCategory::Transient | ErrorCategory::RateLimited
                ) =>
            {
                let wait = jitter(delay.max(e.retry_after.unwrap_or_default()));
                tokio::select! {
                    () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                    () = tokio::time::sleep(wait) => {}
                }
                delay = (delay * 2).min(backoff.max);
            }
            Err(e) => return Err(e),
        }
    }
}

pub(crate) async fn wait(
    adapter: &ImapSmtpAdapter,
    cancel: &CancellationToken,
) -> Result<ChangeWait, ProviderError> {
    if adapter.shared().server.is_some_and(|c| !c.idle) {
        return Ok(ChangeWait::Unsupported);
    }
    let mut lane = adapter.idle.lock().await;
    loop {
        let Some(session) = lane.session.take() else {
            if lane.failures > 1 {
                // A connection that keeps failing right after it opened: back off.
                let backoff = adapter.runtime.reconnect_backoff;
                let delay = backoff
                    .initial
                    .saturating_mul(1 << lane.failures.min(10))
                    .min(backoff.max);
                tokio::select! {
                    () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                    () = tokio::time::sleep(jitter(delay)) => {}
                }
            }
            let Some(s) = connect_with_backoff(adapter, cancel).await? else {
                return Ok(ChangeWait::Unsupported);
            };
            // Listening from here on. What arrived earlier was not announced
            // on this connection: one sync catches up, the next call parks.
            lane.session = Some(s);
            return Ok(ChangeWait::Changed);
        };
        let (mut handle, caps, tls) = session.idle();
        let init = tokio::select! {
            () = cancel.cancelled() => return Err(ProviderError::cancelled()),
            r = tokio::time::timeout(adapter.runtime.timeouts.operation, handle.init()) => r,
        };
        if !matches!(init, Ok(Ok(()))) {
            // Connection unusable: reconnect on the next turn.
            lane.failures = lane.failures.saturating_add(1);
            continue;
        }
        let outcome = {
            let (idle, _stop) = handle.wait_with_timeout(adapter.runtime.idle_keepalive);
            tokio::select! {
                // Dropping the IDLE future and the handle closes the connection.
                () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                r = idle => r,
            }
        };
        let result = match outcome {
            Ok(IdleResponse::NewData(_)) => ChangeWait::Changed,
            Ok(IdleResponse::Timeout) => ChangeWait::Quiet,
            // The stream ended (connection closed) or failed: reconnect.
            Ok(IdleResponse::ManualInterrupt) | Err(_) => {
                lane.failures = lane.failures.saturating_add(1);
                continue;
            }
        };
        lane.failures = 0;
        match tokio::time::timeout(Duration::from_secs(30), handle.done()).await {
            Ok(Ok(session)) => {
                let mut s = ImapSession::from_inner(session, caps, tls);
                s.drain();
                lane.session = Some(s);
            }
            _ => lane.session = None,
        }
        return Ok(result);
    }
}
