//! Offtray's sync and mutation engine.
//!
//! [`api::MailEngine`] is the boundary the HTTP server codes against. Plain
//! reads (conversation lists, mailboxes, counts, drafts, preferences, device
//! sessions) go straight to `offtray-storage`; everything that involves
//! providers, parsing, queues or schedulers goes through the engine.
//!
//! Build one with [`build_engine`]; see the crate README for the
//! architecture (tasks, channels, timers) and the exact semantics of every
//! action, snooze, sending and folder copies.

pub mod api;
pub mod time;

mod accounts;
mod actions;
mod bodies;
mod body_work;
mod compose;
mod drafts_sync;
mod engine;
mod error;
mod events;
mod html_cache;
mod oauth;
mod outbox;
mod runtime;
mod schedulers;
mod shared;
mod sync;

use std::sync::Arc;
use std::time::Duration;

pub use api::{AttachmentContent, DraftAttachmentUpload, EngineError, EngineStatus, MailEngine};
pub use body_work::{BodyStage, BodyWorkHook, OVERRUN_RETRY_AFTER};
pub use offtray_mail::retry::RetryPolicy;
pub use time::{ManualClock, Timer, TokioTimer};

/// Everything the engine is built from (agreed with the server).
#[derive(Debug)]
pub struct EngineDeps {
    pub store: offtray_storage::Store,
    pub secrets: Arc<dyn offtray_security::secret_store::SecretStore>,
    pub providers: Vec<Arc<dyn offtray_contracts::provider::ProviderFactory>>,
    pub clock: Arc<dyn offtray_contracts::provider::Clock>,
    pub options: EngineOptions,
}

/// Tunables. `Default` gives the production values listed in the README.
#[derive(Debug, Clone)]
pub struct EngineOptions {
    /// Waits for the clock's instants. `None`: Tokio timers on `clock`.
    pub timer: Option<Arc<dyn Timer>>,
    /// Initial sync covers mail received within this window (recent mail
    /// first). `None`: all history at once.
    pub initial_sync_window: Option<Duration>,
    /// After the initial window, fetch the rest of the history in a second
    /// pass (coverage becomes complete).
    pub backfill_history: bool,
    /// Upper bound of changes per provider sync call.
    pub sync_batch_size: usize,
    /// Interval of incremental syncs for providers without push.
    pub poll_interval: Duration,
    /// Every provider call except waiting for changes and sending is
    /// cancelled after this long.
    pub provider_call_timeout: Duration,
    /// Backoff for sync and mutations (jittered, honours Retry-After).
    pub retry_policy: RetryPolicy,
    /// Background body prefetch covers mail received within this window.
    pub prefetch_window: Duration,
    /// Messages larger than this are not prefetched (opened on demand).
    pub prefetch_max_bytes: u64,
    /// Concurrent background body fetches (whole engine).
    pub prefetch_concurrency: usize,
    /// Concurrent on-demand body fetches (whole engine).
    pub fetch_concurrency: usize,
    /// Messages larger than this are not downloaded (`too_large`).
    pub max_message_bytes: u64,
    /// Largest draft attachment.
    pub max_attachment_bytes: u64,
    /// Most attachments per draft.
    pub max_draft_attachments: usize,
    /// All attachments of a draft together.
    pub max_draft_attachment_total_bytes: u64,
    /// A scheduled send overdue by more than this (the server was down) is
    /// held for the owner instead of being sent.
    pub scheduled_send_grace: Duration,
    /// Concurrent sends (whole engine).
    pub send_concurrency: usize,
    /// Pending OAuth authorizations expire after this long.
    pub oauth_ttl: Duration,
    /// Most OAuth authorizations held in memory at once.
    pub max_pending_oauth: usize,
    /// Capacity of the event broadcast channel.
    pub event_capacity: usize,
    /// Most time a request waits for a body to be parsed and sanitized. A
    /// job that runs longer finishes once and the message is recorded as
    /// too expensive to display (security review F-10) until one open after
    /// [`OVERRUN_RETRY_AFTER`] succeeds within the budget.
    pub body_budget: Duration,
    /// Blocking workers for parse and sanitize work (whole engine).
    pub body_workers: usize,
    /// Most jobs waiting for a worker; beyond that requests answer
    /// `unavailable` with a retry hint.
    pub body_queue: usize,
    /// Test seam: observes every parse and sanitize job. `None` in production.
    pub body_hook: Option<Arc<dyn BodyWorkHook>>,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            timer: None,
            initial_sync_window: Some(Duration::from_hours(90 * 24)),
            backfill_history: true,
            sync_batch_size: 500,
            poll_interval: Duration::from_mins(5),
            provider_call_timeout: Duration::from_mins(5),
            retry_policy: RetryPolicy::default(),
            prefetch_window: Duration::from_hours(14 * 24),
            prefetch_max_bytes: 2 * 1024 * 1024,
            prefetch_concurrency: 2,
            fetch_concurrency: 4,
            max_message_bytes: 50 * 1024 * 1024,
            max_attachment_bytes: 25 * 1024 * 1024,
            max_draft_attachments: 50,
            max_draft_attachment_total_bytes: 25 * 1024 * 1024,
            scheduled_send_grace: offtray_mail::time::DEFAULT_SCHEDULED_SEND_GRACE,
            send_concurrency: 2,
            oauth_ttl: Duration::from_mins(10),
            max_pending_oauth: 16,
            event_capacity: 256,
            body_budget: Duration::from_secs(10),
            body_workers: 2,
            body_queue: 16,
            body_hook: None,
        }
    }
}

/// Builds the engine. Nothing runs until [`MailEngine::start`].
pub fn build_engine(deps: EngineDeps) -> Arc<dyn MailEngine> {
    Arc::new(engine::Engine::new(deps))
}
