//! [`MockProvider`]: a [`ProviderAdapter`] over a [`MockMailServer`]. It
//! behaves like a real adapter: it must be connected, honours cancellation,
//! validates cursors, reports capabilities that match the server's mailbox
//! model, appends Sent copies only where the provider does not, persists
//! its server through the host's [`AdapterStateStore`], and never touches
//! the network.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind, TlsInfo,
};
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{
    AdapterStateStore, CancellationToken, ChangeWait, MutableFlag, MutationOutcome, OutcomeError,
    ProviderAdapter, ProviderError, ProviderIdentity, ProviderMailbox, ProviderMessageFlags,
    ProviderMutation, SaveDraftRequest, SavedDraft, SendOutcome, SendRequest, SendStatus, SentCopy,
    SyncBatch, SyncRequest,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::failures::Operation;
use crate::live::LiveDemoOptions;
use crate::server::{MockMailServer, SentOutcome};

/// Behaviour of a [`MockProvider`] beyond the server it wraps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterOptions {
    /// `wait_for_changes` returns `Quiet` after this long without a change
    /// (like an IMAP IDLE refresh). `None` waits until a change or cancel.
    pub wait_window: Option<Duration>,
    /// Quiet time after a change before the snapshot is saved.
    pub persist_debounce: Duration,
    /// Start the live demo on `connect` (and stop it on `disconnect`).
    pub live_demo: Option<LiveDemoOptions>,
}

impl Default for AdapterOptions {
    fn default() -> Self {
        Self {
            wait_window: None,
            persist_debounce: Duration::from_secs(2),
            live_demo: None,
        }
    }
}

#[derive(Debug, Default)]
struct PersistInner {
    loaded: bool,
    task: Option<(tokio_util::sync::CancellationToken, JoinHandle<()>)>,
}

#[derive(Debug)]
struct Persistence {
    store: Arc<dyn AdapterStateStore>,
    inner: tokio::sync::Mutex<PersistInner>,
    /// Server version captured in the last successful save.
    saved_version: Arc<AtomicU64>,
}

/// A connected (or connectable) mock account.
#[derive(Debug)]
pub struct MockProvider {
    server: Arc<MockMailServer>,
    connected: AtomicBool,
    /// (change-log sequence, epoch) this adapter has reported through sync.
    reported: Mutex<(u64, u32)>,
    /// Bumped by `disconnect` to wake waiters.
    lifecycle: watch::Sender<u64>,
    persistence: Option<Persistence>,
    options: AdapterOptions,
}

const fn send_error(category: ErrorCategory, message: String) -> OutcomeError {
    OutcomeError { category, message }
}

fn rejected(message: &str) -> SendOutcome {
    SendOutcome {
        status: SendStatus::Rejected,
        sent_copy: SentCopy::None,
        rejected_recipients: Vec::new(),
        error: Some(send_error(ErrorCategory::Permanent, message.to_owned())),
    }
}

fn is_plausible_address(a: &str) -> bool {
    let mut parts = a.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| !c.is_whitespace() && !"<>()\",;".contains(c))
    };
    ok(local) && ok(domain)
}

impl MockProvider {
    /// An adapter without persistence or live demo.
    pub fn new(server: Arc<MockMailServer>) -> Self {
        Self::with_options(server, AdapterOptions::default(), None)
    }

    /// An adapter that persists `server` through `state` (load on the first
    /// `connect`, debounced save on change, final save on `disconnect`).
    pub fn with_options(
        server: Arc<MockMailServer>,
        options: AdapterOptions,
        state: Option<Arc<dyn AdapterStateStore>>,
    ) -> Self {
        Self {
            server,
            connected: AtomicBool::new(false),
            reported: Mutex::new((0, 0)),
            lifecycle: watch::Sender::new(0),
            persistence: state.map(|store| Persistence {
                store,
                inner: tokio::sync::Mutex::new(PersistInner::default()),
                saved_version: Arc::new(AtomicU64::new(u64::MAX)),
            }),
            options,
        }
    }

    pub fn server(&self) -> &Arc<MockMailServer> {
        &self.server
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Checks cancellation, credentials and connection, applies injected
    /// latency and stalls, then injected failures.
    async fn gate(
        &self,
        op: Operation,
        cancel: &CancellationToken,
        require_connection: bool,
    ) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        if self.server.credentials_revoked() {
            return Err(
                ProviderError::auth("The account's credentials were revoked.")
                    .with_diagnostic("revoked"),
            );
        }
        if require_connection && !self.is_connected() {
            return Err(ProviderError::not_connected().with_diagnostic("not_connected"));
        }
        let failures = self.server.failures();
        let latency = failures.latency_for(op);
        if !latency.is_zero() {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                () = self.server.time().sleep(latency) => {}
            }
        }
        if failures.is_stalled(op) {
            let mut rx = failures.stall_watch();
            while failures.is_stalled(op) {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                    r = rx.changed() => if r.is_err() { break },
                }
            }
        }
        match failures.check(op) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn reported(&self) -> (u64, u32) {
        *self
            .reported
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn note_reported(&self, seq: u64, epoch: u32) {
        let mut r = self
            .reported
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *r = if r.1 == epoch {
            (r.0.max(seq), epoch)
        } else {
            (seq, epoch)
        };
    }

    async fn start_persistence(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        let Some(p) = &self.persistence else {
            return Ok(());
        };
        let mut inner = p.inner.lock().await;
        if !inner.loaded {
            let loaded = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                r = p.store.load() => r?,
            };
            let restored = loaded.is_some_and(|snapshot| {
                let ok = self.server.restore(&snapshot).is_ok();
                if !ok {
                    // Old cursors are refused (new anchor), so the engine resyncs.
                    tracing::warn!("mock provider state could not be restored; starting fresh");
                }
                ok
            });
            let version = self.server.version();
            if !restored {
                // Persist the anchor at once so a restart keeps cursors valid.
                p.store.save(self.server.snapshot()).await?;
            }
            p.saved_version.store(version, Ordering::SeqCst);
            inner.loaded = true;
        }
        if inner.task.is_none() {
            let stop = tokio_util::sync::CancellationToken::new();
            // Subscribe now, not when the task first runs, so no change is missed.
            let handle = tokio::spawn(persist_loop(
                Arc::downgrade(&self.server),
                self.server.subscribe(),
                Arc::clone(&p.store),
                self.options.persist_debounce,
                stop.clone(),
                Arc::clone(&p.saved_version),
            ));
            inner.task = Some((stop, handle));
        }
        Ok(())
    }

    async fn stop_persistence(&self, cancel: &CancellationToken) {
        let Some(p) = &self.persistence else {
            return;
        };
        let mut inner = p.inner.lock().await;
        if let Some((stop, handle)) = inner.task.take() {
            stop.cancel();
            tokio::select! {
                _ = handle => {}
                () = cancel.cancelled() => return,
            }
        }
        if !inner.loaded {
            return;
        }
        let version = self.server.version();
        if p.saved_version.load(Ordering::SeqCst) != version {
            tokio::select! {
                r = p.store.save(self.server.snapshot()) => match r {
                    Ok(()) => p.saved_version.store(version, Ordering::SeqCst),
                    Err(e) => tracing::warn!(category = ?e.category, "mock provider state save failed"),
                },
                () = cancel.cancelled() => {}
            }
        }
    }
}

async fn persist_loop(
    server: Weak<MockMailServer>,
    mut rx: watch::Receiver<u64>,
    store: Arc<dyn AdapterStateStore>,
    debounce: Duration,
    stop: tokio_util::sync::CancellationToken,
    saved: Arc<AtomicU64>,
) {
    loop {
        tokio::select! {
            biased;
            () = stop.cancelled() => return,
            r = rx.changed() => if r.is_err() { return },
        }
        tokio::select! {
            biased;
            () = stop.cancelled() => return,
            () = tokio::time::sleep(debounce) => {}
        }
        let version = *rx.borrow_and_update();
        if saved.load(Ordering::SeqCst) == version {
            continue;
        }
        let Some(s) = server.upgrade() else { return };
        let snapshot = s.snapshot();
        drop(s);
        match store.save(snapshot).await {
            Ok(()) => saved.store(version, Ordering::SeqCst),
            Err(e) => tracing::warn!(category = ?e.category, "mock provider state save failed"),
        }
    }
}

#[async_trait]
impl ProviderAdapter for MockProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Mock
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let s = &self.server;
        let labels = s.model() == MailboxModel::Labels;
        let has = |role| s.role_key(role).is_some();
        ProviderCapabilities {
            mailbox_model: s.model(),
            native_threads: labels,
            archive: labels || has(MailboxRole::Archive),
            trash: has(MailboxRole::Trash),
            spam: has(MailboxRole::Junk),
            r#move: true,
            copy: !labels,
            star: true,
            server_drafts: has(MailboxRole::Drafts),
            server_search: false,
            push: true,
            automatic_sent_copy: labels,
            create_mailbox: false,
            send_as: true,
            incremental_sync: if labels {
                IncrementalSync::History
            } else {
                IncrementalSync::UidPoll
            },
        }
    }

    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        self.gate(Operation::Connect, cancel, false).await?;
        self.start_persistence(cancel).await?;
        if let Some(live) = self.options.live_demo
            && !self.server.live_demo_running()
        {
            self.server.start_live_demo(live)?;
        }
        self.connected.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn disconnect(&self, cancel: &CancellationToken) {
        self.connected.store(false, Ordering::SeqCst);
        self.lifecycle.send_modify(|v| *v = v.wrapping_add(1));
        if self.options.live_demo.is_some() {
            self.server.stop_live_demo();
        }
        self.stop_persistence(cancel).await;
    }

    fn tls_info(&self) -> Option<TlsInfo> {
        // There is no connection, so there is no TLS to report.
        None
    }

    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError> {
        self.gate(Operation::ListMailboxes, cancel, true).await?;
        Ok(self.server.list_mailboxes())
    }

    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError> {
        self.gate(Operation::ListIdentities, cancel, true).await?;
        Ok(self.server.list_identities())
    }

    async fn sync(
        &self,
        request: SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<SyncBatch, ProviderError> {
        self.gate(Operation::Sync, cancel, true).await?;
        let pulled = self.server.pull(&request)?;
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        self.note_reported(pulled.covered_seq, pulled.epoch);
        Ok(pulled.batch)
    }

    async fn fetch_raw(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Bytes, ProviderError> {
        self.gate(Operation::FetchRaw, cancel, true).await?;
        self.server.fetch_raw(key)
    }

    async fn mutate(
        &self,
        mutation: &ProviderMutation,
        cancel: &CancellationToken,
    ) -> Result<MutationOutcome, ProviderError> {
        self.gate(Operation::Mutate, cancel, true).await?;
        let caps = self.capabilities();
        let unsupported = |what: &str| {
            ProviderError::unsupported(format!("This account does not support {what}."))
        };
        match mutation {
            ProviderMutation::SetFlags { add, remove, .. } => {
                if !caps.star && add.iter().chain(remove).any(|f| *f == MutableFlag::Flagged) {
                    return Err(unsupported("stars"));
                }
            }
            ProviderMutation::Archive { .. } if !caps.archive => {
                return Err(unsupported("archive"));
            }
            ProviderMutation::Trash { .. } if !caps.trash => return Err(unsupported("trash")),
            ProviderMutation::Spam { .. } if !caps.spam => return Err(unsupported("spam")),
            ProviderMutation::Move { .. } if !caps.r#move => return Err(unsupported("move")),
            ProviderMutation::AddMailbox { .. }
                if caps.mailbox_model == MailboxModel::Folders && !caps.copy =>
            {
                return Err(unsupported("copy"));
            }
            ProviderMutation::RemoveMailbox { .. }
                if caps.mailbox_model == MailboxModel::Folders =>
            {
                return Err(unsupported("removing a message from a folder"));
            }
            _ => {}
        }
        if mutation.keys().is_empty() {
            return Ok(MutationOutcome::default());
        }
        let partial = self.server.failures().partial_failure();
        self.server.apply_mutation(mutation, partial.as_ref())
    }

    async fn save_draft(
        &self,
        request: SaveDraftRequest,
        cancel: &CancellationToken,
    ) -> Result<SavedDraft, ProviderError> {
        self.gate(Operation::SaveDraft, cancel, true).await?;
        if !self.capabilities().server_drafts {
            return Err(ProviderError::unsupported(
                "This account has no server drafts.",
            ));
        }
        let key = self
            .server
            .save_draft(request.raw, request.replace_key.as_deref())?;
        if self.server.failures().take_ambiguous_draft_save() {
            return Err(ProviderError::ambiguous(
                "The connection was lost while saving the draft.",
            )
            .with_diagnostic("injected:save_draft"));
        }
        Ok(SavedDraft { key })
    }

    async fn delete_draft(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        self.gate(Operation::DeleteDraft, cancel, true).await?;
        if !self.capabilities().server_drafts {
            return Err(ProviderError::unsupported(
                "This account has no server drafts.",
            ));
        }
        self.server.delete_draft(key)
    }

    async fn send(
        &self,
        request: SendRequest,
        cancel: &CancellationToken,
    ) -> Result<SendOutcome, ProviderError> {
        self.gate(Operation::Send, cancel, true).await?;
        let identities = self.server.list_identities();
        let Some(identity) = identities.iter().find(|i| i.key == request.identity_key) else {
            return Ok(rejected("Unknown sending identity."));
        };
        if !identity.provider_confirmed {
            return Ok(rejected("This address is not confirmed for sending."));
        }
        if !request
            .envelope
            .from
            .eq_ignore_ascii_case(&identity.address)
        {
            return Ok(rejected("The envelope sender does not match the identity."));
        }
        if request.envelope.to.is_empty() {
            return Ok(rejected("No recipients."));
        }
        if !request.envelope.to.iter().all(|a| is_plausible_address(a)) {
            return Ok(rejected("Invalid recipient address."));
        }
        if request.raw.is_empty() {
            return Ok(rejected("Empty message."));
        }
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        // From here on the provider has the message: cancellation no longer un-sends it.
        let ambiguous = self.server.failures().take_ambiguous_send();
        self.server.submit(
            request.raw.clone(),
            &request.envelope.from,
            &request.envelope.to,
            &request.identity_key,
            &request.message_id,
            if ambiguous {
                SentOutcome::Ambiguous
            } else {
                SentOutcome::Accepted
            },
        )?;
        if ambiguous {
            return Ok(SendOutcome {
                status: SendStatus::Unknown,
                sent_copy: SentCopy::None,
                rejected_recipients: Vec::new(),
                error: Some(send_error(
                    ErrorCategory::Ambiguous,
                    "The connection dropped after the message was submitted.".to_owned(),
                )),
            });
        }
        let sent_key = self.server.role_key(MailboxRole::Sent);
        let sent_copy = match (self.server.model(), sent_key) {
            (MailboxModel::Labels, Some(_)) => SentCopy::Provider,
            (MailboxModel::Folders, Some(key)) => {
                let flags = ProviderMessageFlags {
                    seen: true,
                    ..ProviderMessageFlags::default()
                };
                match self.server.append(request.raw.clone(), &key, flags) {
                    Ok(_) => SentCopy::Appended,
                    Err(_) => SentCopy::None,
                }
            }
            (_, None) => SentCopy::None,
        };
        if let Some(draft) = &request.draft_key {
            // The send succeeded; a draft that cannot be removed is reconciled later.
            let _ = self.server.delete_draft(draft);
        }
        Ok(SendOutcome {
            status: SendStatus::Accepted,
            sent_copy,
            rejected_recipients: Vec::new(),
            error: None,
        })
    }

    async fn wait_for_changes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ChangeWait, ProviderError> {
        self.gate(Operation::WaitForChanges, cancel, true).await?;
        let mut changes = self.server.subscribe();
        let mut lifecycle = self.lifecycle.subscribe();
        let window = self
            .options
            .wait_window
            .map(|w| self.server.time().sleep(w));
        let mut window = std::pin::pin!(async move {
            match window {
                Some(w) => w.await,
                None => std::future::pending().await,
            }
        });
        loop {
            if self.server.credentials_revoked() {
                return Err(ProviderError::auth(
                    "The account's credentials were revoked.",
                ));
            }
            if !self.is_connected() {
                return Err(ProviderError::transient(
                    "Disconnected while waiting for changes.",
                ));
            }
            let (seq, epoch) = self.server.head();
            let reported = self.reported();
            if seq > reported.0 || (epoch != reported.1 && reported.1 != 0) {
                return Ok(ChangeWait::Changed);
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                r = changes.changed() => if r.is_err() { return Ok(ChangeWait::Quiet) },
                _ = lifecycle.changed() => {}
                () = &mut window => return Ok(ChangeWait::Quiet),
            }
        }
    }
}
