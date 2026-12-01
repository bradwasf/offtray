//! The `ProviderAdapter` implementation.
//!
//! Connections: one primary IMAP connection used serially (sync, fetch,
//! mutations, drafts, Sent copies), one IDLE connection on INBOX, and a
//! short-lived SMTP connection per send. Every connection is validated by the
//! endpoint policy first and uses the TLS policy.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind, TlsInfo,
};
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    CancellationToken, ChangeWait, MutationOutcome, ProviderAdapter, ProviderError,
    ProviderIdentity, ProviderMailbox, ProviderMutation, SaveDraftRequest, SavedDraft, SendOutcome,
    SendRequest, SyncBatch, SyncRequest,
};
use tokio::sync::Mutex;

use crate::config::{ImapSmtpConfig, RuntimeOptions};
use crate::errors::OpError;
use crate::idle::IdleLane;
use crate::imap::{Connector, ImapSession, ServerCaps};
use crate::keys::parse_message_key;
use crate::mailboxes::{self, MailboxInfo, find_role};

/// The key of the account's single sending identity.
pub const PRIMARY_IDENTITY_KEY: &str = "primary";

/// Runs `fut` bounded by the cancellation token and a timeout.
pub(crate) async fn guarded<T>(
    cancel: &CancellationToken,
    timeout: Duration,
    fut: impl Future<Output = Result<T, OpError>>,
) -> Result<T, OpError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(OpError::Cancelled),
        r = tokio::time::timeout(timeout, fut) => r.unwrap_or(Err(OpError::Timeout)),
    }
}

/// Runs `$body` (an expression of type `Result<T, OpError>` using the
/// session `$s`) on the primary connection held by `$guard`, connecting
/// first if needed. Cancellation and timeouts drop the connection. With
/// `retry = true` (read-only work), a connection the server had closed is
/// replaced and the body retried once.
macro_rules! imap_op {
    ($adapter:expr, $guard:ident, $cancel:expr, retry = $retry:expr, |$s:ident| $body:expr) => {{
        let mut attempt = 0u8;
        loop {
            if $guard.is_none() {
                match $adapter.open_session($cancel).await {
                    Ok(session) => *$guard = Some(session),
                    Err(e) => break Err(e),
                }
            }
            let Some($s) = $guard.as_mut() else {
                break Err(::offtray_contracts::provider::ProviderError::not_connected());
            };
            let result =
                $crate::adapter::guarded($cancel, $adapter.runtime.timeouts.operation, async {
                    $body
                })
                .await;
            match result {
                Ok(value) => {
                    if let Some(s) = $guard.as_mut() {
                        s.drain();
                    }
                    break Ok(value);
                }
                Err(error) => {
                    if error.drops_connection() {
                        *$guard = None;
                    }
                    if $retry && attempt == 0 && error.retryable_read() {
                        attempt += 1;
                        continue;
                    }
                    break Err(error.into_provider());
                }
            }
        }
    }};
}
pub(crate) use imap_op;

#[derive(Debug, Default)]
pub(crate) struct Shared {
    pub caps: Option<ProviderCapabilities>,
    pub server: Option<ServerCaps>,
    pub tls: Option<TlsInfo>,
    pub mailboxes: Option<Vec<MailboxInfo>>,
}

/// Capabilities before `connect`: nothing is promised.
pub fn unknown_capabilities(automatic_sent_copy: bool) -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Folders,
        native_threads: false,
        archive: false,
        trash: false,
        spam: false,
        r#move: false,
        copy: false,
        star: false,
        server_drafts: false,
        server_search: false,
        push: false,
        automatic_sent_copy,
        create_mailbox: false,
        send_as: false,
        incremental_sync: IncrementalSync::UidPoll,
    }
}

/// Maps server extensions and folder roles to capabilities, honestly.
pub(crate) fn map_capabilities(
    server: ServerCaps,
    mailboxes: &[MailboxInfo],
    automatic_sent_copy: bool,
) -> ProviderCapabilities {
    let can_move = server.r#move || server.uidplus;
    let role = |r| find_role(mailboxes, r).is_some();
    ProviderCapabilities {
        mailbox_model: MailboxModel::Folders,
        native_threads: false,
        archive: can_move && role(MailboxRole::Archive),
        trash: can_move && role(MailboxRole::Trash),
        spam: can_move && role(MailboxRole::Junk),
        r#move: can_move,
        // A copy is offered only when COPYUID reports its new key.
        copy: server.uidplus,
        star: true,
        // Replacing or deleting a draft needs UID EXPUNGE, or MOVE to a trash folder.
        server_drafts: role(MailboxRole::Drafts)
            && (server.uidplus || (server.r#move && role(MailboxRole::Trash))),
        server_search: false,
        push: server.idle,
        automatic_sent_copy,
        create_mailbox: false,
        send_as: false,
        incremental_sync: if server.condstore {
            IncrementalSync::Condstore
        } else {
            IncrementalSync::UidPoll
        },
    }
}

/// One IMAP + SMTP account.
pub struct ImapSmtpAdapter {
    pub(crate) alias: String,
    pub(crate) config: ImapSmtpConfig,
    pub(crate) connector: Arc<Connector>,
    pub(crate) runtime: RuntimeOptions,
    pub(crate) automatic_sent_copy: bool,
    pub(crate) primary: Mutex<Option<ImapSession>>,
    pub(crate) idle: Mutex<IdleLane>,
    pub(crate) shared: StdMutex<Shared>,
    pub(crate) connected: AtomicBool,
}

impl std::fmt::Debug for ImapSmtpAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapSmtpAdapter")
            .field("account_alias", &self.alias)
            .finish_non_exhaustive()
    }
}

impl ImapSmtpAdapter {
    pub(crate) fn new(
        alias: String,
        config: ImapSmtpConfig,
        password: String,
        automatic_sent_copy: bool,
        runtime: RuntimeOptions,
    ) -> Self {
        let connector = Connector::new(
            config.imap.clone(),
            config.smtp.clone(),
            config.allow_private_network,
            config.extra_ca_pem.clone(),
            config.username.clone(),
            config.smtp_username.clone(),
            password,
            Arc::clone(&runtime.resolver),
            runtime.timeouts,
        );
        Self {
            alias,
            config,
            connector: Arc::new(connector),
            runtime,
            automatic_sent_copy,
            primary: Mutex::new(None),
            idle: Mutex::new(IdleLane::default()),
            shared: StdMutex::new(Shared::default()),
            connected: AtomicBool::new(false),
        }
    }

    pub(crate) fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn require_connected(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        if self.connected.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(ProviderError::not_connected())
        }
    }

    /// Opens an authenticated primary session and records its TLS details.
    pub(crate) async fn open_session(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ImapSession, ProviderError> {
        let session = self
            .connector
            .open_imap(cancel)
            .await
            .map_err(|f| f.error)?;
        let mut shared = self.shared();
        shared.tls.clone_from(&session.tls);
        shared.server = Some(session.caps);
        Ok(session)
    }

    /// Lists folders on `session` and refreshes the cache and capabilities.
    pub(crate) async fn refresh_mailboxes(
        &self,
        session: &mut ImapSession,
    ) -> Result<Vec<MailboxInfo>, OpError> {
        let entries = session.list().await?;
        let list = mailboxes::build(&entries, session.caps.special_use);
        let mut shared = self.shared();
        shared.caps = Some(map_capabilities(
            session.caps,
            &list,
            self.automatic_sent_copy,
        ));
        shared.server = Some(session.caps);
        shared.mailboxes = Some(list.clone());
        Ok(list)
    }

    /// The cached folder list, listing on the primary connection if needed.
    pub(crate) async fn mailboxes(
        &self,
        guard: &mut Option<ImapSession>,
        cancel: &CancellationToken,
    ) -> Result<Vec<MailboxInfo>, ProviderError> {
        if let Some(list) = self.shared().mailboxes.clone() {
            return Ok(list);
        }
        imap_op!(self, guard, cancel, retry = true, |s| self
            .refresh_mailboxes(s)
            .await)
    }

    pub(crate) fn server_caps(&self) -> ServerCaps {
        self.shared().server.unwrap_or_default()
    }
}

#[async_trait]
impl ProviderAdapter for ImapSmtpAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::ImapSmtp
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.shared()
            .caps
            .clone()
            .unwrap_or_else(|| unknown_capabilities(self.automatic_sent_copy))
    }

    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let mut guard = self.primary.lock().await;
        imap_op!(self, guard, cancel, retry = true, |s| self
            .refresh_mailboxes(s)
            .await)?;
        self.connected.store(true, Ordering::Release);
        let pq = self.shared().tls.as_ref().is_some_and(|t| t.post_quantum);
        tracing::info!(operation = "connect", post_quantum = pq, "imap connected");
        Ok(())
    }

    async fn disconnect(&self, cancel: &CancellationToken) {
        self.connected.store(false, Ordering::Release);
        let work = async {
            self.idle.lock().await.close().await;
            if let Some(session) = self.primary.lock().await.take() {
                session.logout().await;
            }
        };
        tokio::select! {
            () = cancel.cancelled() => {
                // Dropping the sessions closes the sockets.
                self.idle.try_lock().map(|mut l| l.drop_now()).ok();
                self.primary.try_lock().map(|mut g| g.take()).ok();
            }
            () = work => {}
        }
    }

    fn tls_info(&self) -> Option<TlsInfo> {
        self.shared().tls.clone()
    }

    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError> {
        self.require_connected(cancel)?;
        let mut guard = self.primary.lock().await;
        let list = imap_op!(self, guard, cancel, retry = true, |s| self
            .refresh_mailboxes(s)
            .await)?;
        Ok(list.into_iter().map(|m| m.provider).collect())
    }

    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError> {
        self.require_connected(cancel)?;
        Ok(vec![ProviderIdentity {
            key: PRIMARY_IDENTITY_KEY.to_owned(),
            name: self.config.display_name.clone(),
            address: self.config.email_address.clone(),
            is_default: true,
            // IMAP/SMTP cannot confirm From addresses; the closest is that the
            // address is the login the sending (SMTP) server authenticated.
            provider_confirmed: self
                .config
                .smtp_login()
                .eq_ignore_ascii_case(&self.config.email_address),
        }])
    }

    async fn sync(
        &self,
        request: SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<SyncBatch, ProviderError> {
        self.require_connected(cancel)?;
        crate::sync::run(self, request, cancel).await
    }

    async fn fetch_raw(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Bytes, ProviderError> {
        self.require_connected(cancel)?;
        let loc = parse_message_key(key)?;
        let gone = || {
            ProviderError::not_found("The message no longer exists on the server.")
                .with_diagnostic("imap:gone")
        };
        let mut guard = self.primary.lock().await;
        let raw = imap_op!(self, guard, cancel, retry = true, |s| {
            // EXAMINE: even a careless fetch could not set \Seen.
            match s.examine(&loc.path).await {
                Ok(status) if status.uid_validity == loc.uid_validity => s.fetch_raw(loc.uid).await,
                Ok(_) => Ok(None),
                Err(OpError::Provider(e))
                    if e.category == offtray_contracts::ErrorCategory::NotFound =>
                {
                    Ok(None)
                }
                Err(e) => Err(e),
            }
        })?;
        raw.map(Bytes::from).ok_or_else(gone)
    }

    async fn mutate(
        &self,
        mutation: &ProviderMutation,
        cancel: &CancellationToken,
    ) -> Result<MutationOutcome, ProviderError> {
        self.require_connected(cancel)?;
        crate::mutations::apply(self, mutation, cancel).await
    }

    async fn save_draft(
        &self,
        request: SaveDraftRequest,
        cancel: &CancellationToken,
    ) -> Result<SavedDraft, ProviderError> {
        self.require_connected(cancel)?;
        crate::mutations::save_draft(self, request, cancel).await
    }

    async fn delete_draft(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        self.require_connected(cancel)?;
        crate::mutations::delete_draft(self, key, cancel).await
    }

    async fn send(
        &self,
        request: SendRequest,
        cancel: &CancellationToken,
    ) -> Result<SendOutcome, ProviderError> {
        self.require_connected(cancel)?;
        crate::smtp::send(self, request, cancel).await
    }

    async fn wait_for_changes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ChangeWait, ProviderError> {
        self.require_connected(cancel)?;
        crate::idle::wait(self, cancel).await
    }
}
