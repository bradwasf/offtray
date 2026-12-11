//! The provider adapter contract (`provider.ts`, redesigned for Rust).
//!
//! An adapter translates one mail system (Gmail API, IMAP+SMTP, Microsoft
//! Graph, the synthetic mock) into the operations of [`ProviderAdapter`]. The
//! sync and mutation engine (`offtray-engine`) is the only caller. Adapters
//! never touch the database, the HTTP API or the UI, and adding a provider must
//! not require UI changes.
//!
//! # Rules every adapter must follow
//!
//! - All keys are provider identifiers scoped to ONE account. Never reuse
//!   state across accounts.
//! - Report what the provider actually did. Never substitute a destructive
//!   operation for a missing capability (no delete in place of archive).
//! - Fetching must not change provider state (use non-mutating fetches; never
//!   mark read).
//! - Fail with a [`ProviderError`] carrying an accurate category; the engine
//!   decides on retries.
//! - Honour the [`CancellationToken`] promptly and release connections. A
//!   cancelled call returns [`ProviderError::cancelled()`] (check
//!   [`ProviderError::is_cancelled`]), never an error of another category.
//! - A call made before `connect()` fails with [`ProviderError::not_connected()`]
//!   (category `transient`).
//! - Message-ID values (`headers.message_id`, `in_reply_to`, `references`)
//!   keep their angle brackets exactly as they appear in the header.
//! - `SyncChange::MailboxRemove` for a label implies that label is dropped
//!   from every message.
//! - `ProviderMutation::RemoveMailbox` on a folders provider is `unsupported`:
//!   removing a folder copy would be an expunge.
//! - Labels providers have no archive mailbox: archived means "no inbox label".
//! - Never log message content, addresses, filenames or credentials.
//!
//! # Sync is pull-based
//!
//! The TypeScript contract streamed batches from an async iterator. Here the
//! engine pulls: it calls [`ProviderAdapter::sync`] with the cursor of the
//! last committed batch, commits the returned changes **and** the returned
//! cursor in one transaction, and calls again with the new cursor while
//! [`SyncBatch::more`] is true. A crash therefore resumes without skipping or
//! repeating work, and the trait stays object safe.
//!
//! - **Baseline:** on the first call (`cursor: None`) the adapter must record
//!   its incremental baseline (history id, delta token, HIGHESTMODSEQ/UIDNEXT)
//!   *before* it starts listing existing mail, and carry it inside every
//!   cursor of the initial sync, so mail that arrives during an initial sync
//!   is reported by the first incremental batch instead of being missed.
//! - **Invalid cursor:** when incremental state is stale (expired Gmail
//!   history id, UIDVALIDITY of the whole account gone, unparseable cursor),
//!   fail with category `invalid_cursor`. The engine then restarts with
//!   `cursor: None` and runs a full reconciliation that preserves app-local
//!   data (drafts, pins, snoozes, pending mutations).
//! - An adapter returns at most `batch_size` changes per call and may return
//!   an empty batch with `more: false` when nothing changed.
//!
//! # Waiting for changes
//!
//! [`ProviderAdapter::wait_for_changes`] returns [`ChangeWait::Unsupported`]
//! by default. Adapters with push (`capabilities.push`) override it and return
//! [`ChangeWait::Changed`] when the provider signals, or [`ChangeWait::Quiet`]
//! when their wait window ends without a signal.
//!
//! # Concurrency and logging
//!
//! Methods take `&self`: adapters keep connection state behind their own
//! (async) locks and must be safe to call from several tasks. Adapters log with
//! the `tracing` macros inside the span the engine opens for the account (it
//! carries the opaque `account_alias`, never the address). Fields are
//! operation metadata only (operation, duration, counts, categories, protocol
//! response codes).

mod error;
mod types;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
pub use tokio_util::sync::CancellationToken;

pub use error::ProviderError;
pub use types::{
    ChangeWait, Envelope, HEADER_SIGNAL_MAX, MutableFlag, MutationItemOutcome, MutationItemStatus,
    MutationOutcome, OutcomeError, ProviderIdentity, ProviderMailbox, ProviderMessage,
    ProviderMessageFlags, ProviderMessageHeaders, ProviderMutation, SIGNAL_HEADERS,
    SaveDraftRequest, SavedDraft, SecretJson, SecretKey, SendOutcome, SendRequest, SendStatus,
    SentCopy, SyncBatch, SyncChange, SyncRequest, header_signal, list_post_allows,
};

use crate::api::{
    AccountTestResult, CreateAccountRequest, ImapSmtpSettings, ReauthorizeAccountRequest,
};
use crate::capabilities::{ProviderCapabilities, ProviderKind, ProviderPreset, TlsInfo};
use crate::ids::Instant;

/* ------------------------------------------------------------------ adapter */

/// One connected provider account. See the module docs for the rules.
#[async_trait]
pub trait ProviderAdapter: Send + Sync + fmt::Debug {
    fn kind(&self) -> ProviderKind;

    /// Capabilities of this specific account, known after `connect`.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Authenticate and verify the account is usable. Idempotent.
    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError>;

    /// Release connections and timers. Best effort, never fails, safe to call
    /// repeatedly. Returns early when `cancel` fires.
    async fn disconnect(&self, cancel: &CancellationToken);

    /// Negotiated transport security of the primary connection, if known.
    fn tls_info(&self) -> Option<TlsInfo>;

    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError>;

    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError>;

    /// Pull the next batch of changes after `request.cursor`. See "Sync is
    /// pull-based" in the module docs.
    async fn sync(
        &self,
        request: SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<SyncBatch, ProviderError>;

    /// Complete RFC 5322 source of one message. Must not alter flags.
    async fn fetch_raw(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Bytes, ProviderError>;

    /// Apply one mutation. Per-item outcomes; fail only for whole-request failures.
    async fn mutate(
        &self,
        mutation: &ProviderMutation,
        cancel: &CancellationToken,
    ) -> Result<MutationOutcome, ProviderError>;

    /// Store a provider draft. Requires `capabilities.server_drafts`.
    async fn save_draft(
        &self,
        request: SaveDraftRequest,
        cancel: &CancellationToken,
    ) -> Result<SavedDraft, ProviderError>;

    /// Remove a provider draft. An unknown key is a no-op.
    async fn delete_draft(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError>;

    /// Submit a message. Refused identities and refused messages are
    /// `Ok(SendOutcome { status: Rejected, .. })`; a connection lost after the
    /// message may have been accepted is `Ok(SendOutcome { status: Unknown, .. })`.
    /// `Err` is for failures before anything was submitted.
    async fn send(
        &self,
        request: SendRequest,
        cancel: &CancellationToken,
    ) -> Result<SendOutcome, ProviderError>;

    /// Wait until the provider signals a change (IMAP IDLE and similar). The
    /// default reports [`ChangeWait::Unsupported`] immediately; the engine
    /// then polls.
    async fn wait_for_changes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ChangeWait, ProviderError> {
        let _ = cancel;
        Ok(ChangeWait::Unsupported)
    }
}

/* ------------------------------------------------------------- host services */

/// Persists rotated credentials (for example refreshed OAuth tokens) in the
/// secret store.
#[async_trait]
pub trait CredentialSink: Send + Sync + fmt::Debug {
    async fn save(&self, credentials: SecretJson) -> Result<(), ProviderError>;
}

/// Small adapter-private durable state, stored encrypted by the host and
/// purged with the account (e.g. the mock provider's snapshot). Not for
/// credentials and not for the sync cursor.
#[async_trait]
pub trait AdapterStateStore: Send + Sync + fmt::Debug {
    async fn load(&self) -> Result<Option<String>, ProviderError>;
    async fn save(&self, value: String) -> Result<(), ProviderError>;
}

/// Injected time source, so adapters and tests stay deterministic.
pub trait Clock: Send + Sync + fmt::Debug {
    fn now(&self) -> Instant;
}

/// The real wall clock (clamped to the range [`Instant`] can represent).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        let millis = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
            Err(e) => i64::try_from(e.duration().as_millis()).map_or(i64::MIN, |ms| -ms),
        };
        let clamped = millis.clamp(Instant::MIN.as_millis(), Instant::MAX.as_millis());
        Instant::from_millis(clamped).unwrap_or(Instant::UNIX_EPOCH)
    }
}

/// Everything a factory needs to build an adapter. Credentials come from the
/// secret store, never the database.
#[derive(Clone)]
pub struct AdapterContext {
    /// Opaque account alias for logs (never the email address).
    pub account_alias: String,
    /// Persisted, secret-free configuration produced by [`ProviderFactory::setup`].
    pub config: serde_json::Value,
    /// Credentials from the secret store.
    pub credentials: SecretJson,
    pub credential_sink: Arc<dyn CredentialSink>,
    pub state: Arc<dyn AdapterStateStore>,
    pub clock: Arc<dyn Clock>,
}

impl fmt::Debug for AdapterContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdapterContext")
            .field("account_alias", &self.account_alias)
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}

/* ------------------------------------------------------------------ factory */

/// What a factory derives from a create-account request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAccountSetup {
    /// Persisted in the database. Must contain no secrets.
    pub config: serde_json::Value,
    /// Persisted only in the secret store.
    pub credentials: SecretJson,
    pub display_name: String,
    pub email_address: String,
    pub preset_id: Option<String>,
}

/// Context of [`ProviderFactory::setup`].
#[derive(Clone)]
pub struct ProviderSetupContext {
    pub cancel: CancellationToken,
    pub clock: Arc<dyn Clock>,
    /// Result of this factory's own [`ProviderOAuthFlow::complete`], when the
    /// request references an authorization.
    pub authorization: Option<SecretJson>,
}

impl fmt::Debug for ProviderSetupContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSetupContext")
            .field("cancelled", &self.cancel.is_cancelled())
            .field("authorization", &self.authorization)
            .finish_non_exhaustive()
    }
}

/// Input of [`ProviderOAuthFlow::begin`].
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthBeginRequest {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    /// Microsoft only: the validated Entra tenant. Other providers receive
    /// `None`.
    pub tenant: Option<String>,
}

impl fmt::Debug for OAuthBeginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthBeginRequest")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("redirect_uri", &self.redirect_uri)
            .field("tenant", &self.tenant)
            .finish()
    }
}

/// Output of [`ProviderOAuthFlow::begin`].
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthBegin {
    pub authorization_url: String,
    /// Single-use, unguessable value echoed by the provider redirect.
    pub state: String,
    /// Opaque flow state (PKCE verifier and client details). The host keeps
    /// it in memory only.
    pub pending: SecretJson,
}

impl fmt::Debug for OAuthBegin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthBegin")
            .field("authorization_url", &"<redacted>")
            .field("state", &"<redacted>")
            .field("pending", &self.pending)
            .finish()
    }
}

/// Output of [`ProviderOAuthFlow::complete`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCompletion {
    /// Opaque authorization handed to [`ProviderFactory::setup`] through
    /// [`ProviderSetupContext::authorization`].
    pub authorization: SecretJson,
    pub email_address: String,
}

/// Loopback OAuth with a bring-your-own client.
#[async_trait]
pub trait ProviderOAuthFlow: Send + Sync + fmt::Debug {
    /// Start an authorization. Fails only if the request is unusable or
    /// randomness is unavailable.
    fn begin(&self, request: &OAuthBeginRequest) -> Result<OAuthBegin, ProviderError>;

    /// Exchange the authorization `code` from the redirect.
    async fn complete(
        &self,
        pending: &SecretJson,
        code: &str,
        cancel: &CancellationToken,
    ) -> Result<OAuthCompletion, ProviderError>;
}

/// How the host creates accounts and adapters for one provider kind. Each
/// provider crate exports exactly one factory; the server composes them and
/// the engine uses only this trait.
#[async_trait]
pub trait ProviderFactory: Send + Sync + fmt::Debug {
    fn kind(&self) -> ProviderKind;

    fn presets(&self) -> Vec<ProviderPreset>;

    /// Validate the request, verify the account is reachable (without sending
    /// mail) and derive what to persist.
    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError>;

    /// Validate the persisted config and credentials, then build an adapter.
    /// Does no I/O; the engine calls `connect` afterwards.
    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError>;

    /// Step-by-step connection test that never sends mail (IMAP/SMTP only).
    /// The default fails with category `unsupported`.
    async fn test_connection(
        &self,
        settings: &ImapSmtpSettings,
        cancel: &CancellationToken,
    ) -> Result<AccountTestResult, ProviderError> {
        let _ = (settings, cancel);
        Err(ProviderError::unsupported(
            "This provider has no connection test.",
        ))
    }

    /// New credentials for an existing account (re-authorisation), checked
    /// without touching the account: sign in as [`Self::setup`] does (IMAP
    /// and SMTP, or the profile behind an OAuth grant) from the account's
    /// persisted `config` and the owner's `request`, and derive the config
    /// and credentials to store in place of the old ones. `ctx.authorization`
    /// is this factory's own completed OAuth result when the request names
    /// one.
    ///
    /// Must bind to the same mailbox: credentials of another one fail with
    /// category `conflict`, and the returned `email_address` is the
    /// account's (the host compares it too). Nothing is persisted here; a
    /// failure leaves the account as it was. The default fails with
    /// category `unsupported` (providers without credentials, such as the
    /// mock provider).
    async fn reauthorize(
        &self,
        config: &serde_json::Value,
        request: &ReauthorizeAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        let _ = (config, request, ctx);
        Err(ProviderError::unsupported(
            "This account has no credentials to renew.",
        ))
    }

    /// The OAuth flow, for providers that authorize with OAuth.
    fn oauth(&self) -> Option<&dyn ProviderOAuthFlow> {
        None
    }

    /// Revokes the stored credentials at the provider when the account is
    /// removed (for example an OAuth refresh token). Best effort: the host
    /// deletes the credentials whatever this returns. The default does
    /// nothing (providers with nothing to revoke).
    async fn revoke(
        &self,
        credentials: &SecretJson,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        let _ = (credentials, cancel);
        Ok(())
    }
}
