//! Request and response bodies of the HTTP API (`api.ts`).
//!
//! Request types (bodies and queries) reject unknown fields and must be
//! checked with [`Validate::validate`] before use. Types holding secrets
//! (bootstrap secrets, enrolment and recovery codes, passwords, OAuth client
//! secrets and codes, CSRF tokens) redact them in their `Debug` output.
//!
//! Route schemas that `api.ts` declares inline (without an exported name)
//! are named here after their route: [`UpdateAccountRequest`],
//! [`AccountFilterQuery`], [`OAuthCallbackQuery`], [`AttachmentQuery`],
//! the `ItemList<T>` responses, and the `*Path` parameter structs.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::capabilities::{ProviderCapabilities, ProviderPreset, ServerEndpoint, TlsInfo};
use crate::domain::{
    Account, ConversationSummary, Draft, DraftContent, DraftContentPatch, DraftKind, EmailAddress,
    Mailbox, OutboxItem, Priority,
};
use crate::errors::ErrorCategory;
use crate::ids::{
    AccountId, AttachmentId, ConversationId, Cursor, DraftId, FolderId, Instant, MailboxId,
    MessageId, OperationId, OutboxId, SessionId,
};
use crate::validate::{Validate, Validator};

/// Prints `"<redacted>"` in place of a secret.
struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Prints `Some(<redacted>)` or `None` for an optional secret.
fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
}

/* --------------------------------------------------------------------- auth */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerMode {
    DesktopHost,
    Headless,
}

/// Kind of signed-in device (`SessionInfo.kind`, `DeviceSession.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Desktop,
    Browser,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionInfo {
    pub session_id: SessionId,
    pub device_name: String,
    pub kind: DeviceKind,
    /// Must be echoed in the `X-CSRF-Token` header of every non-GET request.
    pub csrf_token: String,
    pub expires_at: Instant,
    pub server_version: String,
    pub api_version: String,
    pub mode: ServerMode,
    /// True when the server runs on synthetic demo data.
    pub demo: bool,
}

impl fmt::Debug for SessionInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionInfo")
            .field("session_id", &self.session_id)
            .field("device_name", &self.device_name)
            .field("kind", &self.kind)
            .field("csrf_token", &Redacted)
            .field("expires_at", &self.expires_at)
            .field("server_version", &self.server_version)
            .field("api_version", &self.api_version)
            .field("mode", &self.mode)
            .field("demo", &self.demo)
            .finish()
    }
}

/// Exchange of the per-launch desktop bootstrap secret for a session cookie. Shell-only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopExchangeRequest {
    /// 32-256 characters.
    pub bootstrap_secret: String,
    /// 1-64 characters.
    pub device_name: String,
}

impl fmt::Debug for DesktopExchangeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopExchangeRequest")
            .field("bootstrap_secret", &Redacted)
            .field("device_name", &self.device_name)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceSession {
    pub id: SessionId,
    pub device_name: String,
    pub kind: DeviceKind,
    pub created_at: Instant,
    pub last_seen_at: Instant,
    pub expires_at: Instant,
    pub current: bool,
}

/* -------------------------------------------------- setup, devices, passkeys */

/// The literal `"offtray"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Product {
    #[default]
    Offtray,
}

/// `needs_owner`: nobody has enrolled yet; the first-run setup must be
/// completed with the console code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    NeedsOwner,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
// Mirrors the wire shape of the contract: four independent capability flags.
#[allow(clippy::struct_excessive_bools)]
pub struct ServerAuthMethods {
    /// At least one passkey is registered and usable on this origin.
    pub passkeys: bool,
    /// This origin can register and use passkeys (HTTPS with a relying party
    /// configured), whether or not one exists yet.
    pub passkeys_available: bool,
    /// A one-time code from the server console or a signed-in device can enrol this device.
    pub enrollment_code: bool,
    pub recovery_code: bool,
}

/// Unauthenticated description of a server. Reveals nothing about accounts,
/// mail or configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerMeta {
    pub product: Product,
    pub api_version: String,
    pub server_version: String,
    pub mode: ServerMode,
    pub setup: SetupState,
    pub auth: ServerAuthMethods,
}

/// Enrol this device with a one-time code (console setup code or pairing code).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnrollRequest {
    /// 8-256 characters.
    pub code: String,
    /// 1-64 characters.
    pub device_name: String,
}

impl fmt::Debug for EnrollRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollRequest")
            .field("code", &Redacted)
            .field("device_name", &self.device_name)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingCode {
    /// Shown once. Grouped for typing, e.g. `K7QF-2M9X-TD4P`.
    pub code: String,
    pub expires_at: Instant,
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingCode")
            .field("code", &Redacted)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Passkey {
    /// 1-128 characters.
    pub id: String,
    /// At most 64 characters.
    pub name: String,
    pub created_at: Instant,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub last_used_at: Option<Instant>,
}

/// A registered passkey and the session it rotated to (store
/// `session.csrf_token` as the new session token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeyRegistration {
    pub passkey: Passkey,
    pub session: SessionInfo,
}

/// One owner decision about an outbox item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveOutboxRequest {
    pub action: crate::domain::OutboxAction,
}

/// A WebAuthn ceremony in progress. `options` is the standard JSON form for
/// `navigator.credentials`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeyChallenge {
    /// 1-128 characters.
    pub challenge_id: String,
    pub options: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeyRegisterVerify {
    /// 1-128 characters.
    pub challenge_id: String,
    /// 1-64 characters.
    pub name: String,
    /// `PublicKeyCredential.toJSON()` of the created credential.
    pub credential: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeyLoginVerify {
    /// 1-128 characters.
    pub challenge_id: String,
    /// 1-64 characters.
    pub device_name: String,
    /// `PublicKeyCredential.toJSON()` of the assertion.
    pub credential: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryStatus {
    pub remaining: u64,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub generated_at: Option<Instant>,
}

/// Fresh recovery codes. Returned exactly once; only hashes are stored.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryCodes {
    pub codes: Vec<String>,
    pub generated_at: Instant,
}

impl fmt::Debug for RecoveryCodes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecoveryCodes")
            .field("codes", &format_args!("<{} redacted>", self.codes.len()))
            .field("generated_at", &self.generated_at)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoverySignIn {
    /// 8-256 characters.
    pub code: String,
    /// 1-64 characters.
    pub device_name: String,
}

impl fmt::Debug for RecoverySignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecoverySignIn")
            .field("code", &Redacted)
            .field("device_name", &self.device_name)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenTls {
    None,
    Builtin,
}

/// Where the server is listening, for display only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenInfo {
    pub loopback_only: bool,
    pub port: i64,
    pub tls: ListenTls,
}

/// How this server may be reached. Loopback is always allowed; every other
/// origin must be listed explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostConfig {
    /// Exact HTTPS origins the owner has approved (URLs, at most 8).
    pub origins: Vec<String>,
    /// WebAuthn relying-party ID (at most 253 characters). Changing it
    /// invalidates existing passkeys. `None` until a remote origin is configured.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub relying_party_id: Option<String>,
    pub listen: ListenInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateHostConfig {
    /// URLs, at most 8.
    pub origins: Vec<String>,
    /// At most 253 characters.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub relying_party_id: Option<String>,
}

/* ------------------------------------------------------------------- health */

/// The literal `"ok"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    #[default]
    Ok,
}

/// Unauthenticated liveness (`GET /healthz`, outside the API prefix).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub status: HealthStatus,
}

/// Storage encryption actually in effect, verified at startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageStatus {
    pub encrypted: bool,
    pub cipher: String,
    pub schema_version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountStatus {
    pub account_id: AccountId,
    pub phase: String,
    pub pending_mutations: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerStatus {
    pub server_version: String,
    pub api_version: String,
    pub mode: ServerMode,
    pub demo: bool,
    pub started_at: Instant,
    pub storage: StorageStatus,
    pub accounts: Vec<AccountStatus>,
    pub outbox_pending: u64,
}

/* ----------------------------------------------------------------- accounts */

/// The literal `"password"` (the `type` of [`PasswordAuth`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasswordAuthType {
    #[default]
    Password,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasswordAuth {
    #[serde(rename = "type")]
    pub auth_type: PasswordAuthType,
    /// IMAP user name (1-320 characters); also the SMTP user name when
    /// `smtp_username` is absent.
    pub username: String,
    /// SMTP user name when it differs from the IMAP one (1-320 characters).
    /// Apple's iCloud Mail settings, for example, give the name part of the
    /// address for IMAP and the full address for SMTP. Not a secret.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub smtp_username: Option<String>,
    /// Full address to try once for IMAP if the server rejects `username`
    /// (3-320 characters). Only sent by a client that derived `username` from
    /// a preset's documented default, never for a typed user name. The
    /// provider accepts it only as `username` + `@` + domain.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub imap_username_fallback: Option<String>,
    /// App-specific password where the provider offers one (1-1024
    /// characters). Stored in the secret store, never in the database or logs.
    pub password: String,
}

impl fmt::Debug for PasswordAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordAuth")
            .field("auth_type", &self.auth_type)
            .field("username", &self.username)
            .field("smtp_username", &self.smtp_username)
            .field("imap_username_fallback", &self.imap_username_fallback)
            .field("password", &Redacted)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImapSmtpSettings {
    pub imap: ServerEndpoint,
    pub smtp: ServerEndpoint,
    pub auth: PasswordAuth,
    /// Explicit owner approval to connect to loopback, private or link-local
    /// addresses and non-standard ports. Defaults to `false`. Never relaxes
    /// TLS verification.
    #[serde(default)]
    pub allow_private_network: bool,
    /// Extra PEM certificate authorities to trust for this account only (at
    /// most 65 536 characters). There is no way to skip verification.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub extra_ca_pem: Option<String>,
}

/// Which synthetic dataset a mock account loads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MockDataset {
    #[default]
    Demo,
    Empty,
    Large,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MockAccountRequest {
    /// 1-128 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
    #[serde(default)]
    pub dataset: MockDataset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImapSmtpAccountRequest {
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub preset_id: Option<String>,
    /// 1-128 characters.
    pub display_name: String,
    /// 3-320 characters.
    pub email_address: String,
    pub settings: ImapSmtpSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GmailAccountRequest {
    /// Reference to a completed loopback OAuth authorization held by the
    /// server (1-128 characters).
    pub authorization_id: String,
    /// 1-128 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
}

/// Discriminated by `provider`.
#[allow(
    clippy::large_enum_variant,
    reason = "one short-lived value per account-creation request; boxing would change the variant's shape for every caller"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "kebab-case")]
pub enum CreateAccountRequest {
    Mock(MockAccountRequest),
    ImapSmtp(ImapSmtpAccountRequest),
    Gmail(GmailAccountRequest),
    MicrosoftGraph(crate::microsoft::MicrosoftAccountRequest),
}

impl CreateAccountRequest {
    pub const fn provider(&self) -> crate::capabilities::ProviderKind {
        use crate::capabilities::ProviderKind;
        match self {
            Self::Mock(_) => ProviderKind::Mock,
            Self::ImapSmtp(_) => ProviderKind::ImapSmtp,
            Self::Gmail(_) => ProviderKind::Gmail,
            Self::MicrosoftGraph(_) => ProviderKind::MicrosoftGraph,
        }
    }

    /// The completed OAuth authorization this request refers to, for
    /// providers that sign in with OAuth.
    pub fn authorization_id(&self) -> Option<&str> {
        match self {
            Self::Gmail(g) => Some(&g.authorization_id),
            Self::MicrosoftGraph(m) => Some(&m.authorization_id),
            Self::Mock(_) | Self::ImapSmtp(_) => None,
        }
    }
}

/// New credentials for an existing IMAP/SMTP account (the `imap-smtp` tag
/// of [`ReauthorizeAccountRequest`]). The IMAP user name, servers and
/// address stay as they are.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImapSmtpReauthorization {
    /// The new password or app password (1-1024 characters). Stored in the
    /// secret store, never in the database, logs or responses.
    pub password: String,
    /// A new SMTP user name (1-320 characters). Absent: keep the account's
    /// current one; the IMAP user name itself: SMTP uses the IMAP one again.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub smtp_username: Option<String>,
}

impl fmt::Debug for ImapSmtpReauthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapSmtpReauthorization")
            .field("password", &Redacted)
            .field("smtp_username", &self.smtp_username)
            .finish()
    }
}

/// A completed OAuth authorization for an existing account's own mailbox
/// (the `gmail` and `microsoft-graph` tags of [`ReauthorizeAccountRequest`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OAuthReauthorization {
    /// Reference to a completed OAuth authorization held by the server
    /// (1-128 characters).
    pub authorization_id: String,
}

/// New credentials for an existing account, keeping its local data.
/// Discriminated by `provider`, which must be the account's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "kebab-case")]
pub enum ReauthorizeAccountRequest {
    ImapSmtp(ImapSmtpReauthorization),
    Gmail(OAuthReauthorization),
    MicrosoftGraph(OAuthReauthorization),
}

impl ReauthorizeAccountRequest {
    pub const fn provider(&self) -> crate::capabilities::ProviderKind {
        use crate::capabilities::ProviderKind;
        match self {
            Self::ImapSmtp(_) => ProviderKind::ImapSmtp,
            Self::Gmail(_) => ProviderKind::Gmail,
            Self::MicrosoftGraph(_) => ProviderKind::MicrosoftGraph,
        }
    }

    /// The completed OAuth authorization this request refers to, for
    /// providers that sign in with OAuth.
    pub fn authorization_id(&self) -> Option<&str> {
        match self {
            Self::Gmail(g) | Self::MicrosoftGraph(g) => Some(&g.authorization_id),
            Self::ImapSmtp(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountTestStepName {
    Resolve,
    ImapConnect,
    ImapAuth,
    ImapCapabilities,
    SmtpConnect,
    SmtpAuth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountTestStep {
    pub name: AccountTestStepName,
    pub ok: bool,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub error_category: Option<ErrorCategory>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub message: Option<String>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub tls: Option<TlsInfo>,
}

/// Result of a connection test. Never sends mail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountTestResult {
    pub ok: bool,
    pub steps: Vec<AccountTestStep>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub capabilities: Option<ProviderCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderCatalog {
    pub presets: Vec<ProviderPreset>,
}

/// Body of `PATCH /accounts/{accountId}` (inline in `api.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateAccountRequest {
    /// 1-128 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
    /// 0-7.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub color_index: Option<u8>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub paused: Option<bool>,
}

/// Query of `GET /mailboxes` and `GET /drafts` (inline in `api.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountFilterQuery {
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_id: Option<AccountId>,
}

/* ------------------------------------------------------------ conversations */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewId {
    Inbox,
    Unread,
    Priority,
    Pinned,
    Snoozed,
    /// Archived mail. "Done" is the app's name for the provider archive operation.
    Done,
    Drafts,
    Scheduled,
    Sent,
    Junk,
    Trash,
    All,
}

impl ViewId {
    pub const ALL: [Self; 12] = [
        Self::Inbox,
        Self::Unread,
        Self::Priority,
        Self::Pinned,
        Self::Snoozed,
        Self::Done,
        Self::Drafts,
        Self::Scheduled,
        Self::Sent,
        Self::Junk,
        Self::Trash,
        Self::All,
    ];
}

const fn default_list_limit() -> u32 {
    50
}

/// Query of `GET /conversations`. Exactly one of `view`, `mailbox_id` or
/// `folder_id` selects the list (enforced by `validate()`); `account_id`
/// narrows a unified view or a folder to one account. Boolean filters travel as the strings
/// `"true"`/`"false"`; `limit` (1-200, default 50) as a decimal string or number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationListQuery {
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub view: Option<ViewId>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub mailbox_id: Option<MailboxId>,
    /// An app-only folder: its conversations not snoozed and not only in
    /// trash or junk (ADR 0025).
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub folder_id: Option<FolderId>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_id: Option<AccountId>,
    #[serde(
        default,
        with = "crate::wire::query_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub unread: Option<bool>,
    #[serde(
        default,
        with = "crate::wire::query_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub starred: Option<bool>,
    #[serde(
        default,
        with = "crate::wire::query_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub has_attachment: Option<bool>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub priority: Option<Priority>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub after: Option<Instant>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub before: Option<Instant>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub cursor: Option<Cursor>,
    #[serde(
        default = "default_list_limit",
        deserialize_with = "crate::wire::query_uint"
    )]
    pub limit: u32,
}

impl Default for ConversationListQuery {
    fn default() -> Self {
        Self {
            view: None,
            mailbox_id: None,
            folder_id: None,
            account_id: None,
            unread: None,
            starred: None,
            has_attachment: None,
            priority: None,
            after: None,
            before: None,
            cursor: None,
            limit: default_list_limit(),
        }
    }
}

/// What a [`ConversationListQuery`] lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSelector<'a> {
    View(ViewId),
    Mailbox(&'a MailboxId),
    /// An app-only folder (ADR 0025).
    Folder(&'a FolderId),
}

impl ConversationListQuery {
    /// The selected list, or `None` when the query is invalid (none or
    /// several of `view`, `mailboxId` and `folderId` given).
    pub fn selector(&self) -> Option<ListSelector<'_>> {
        match (self.view, &self.mailbox_id, &self.folder_id) {
            (Some(view), None, None) => Some(ListSelector::View(view)),
            (None, Some(mailbox), None) => Some(ListSelector::Mailbox(mailbox)),
            (None, None, Some(folder)) => Some(ListSelector::Folder(folder)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationPage {
    pub items: Vec<ConversationSummary>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewCounts {
    /// Unread conversation counts per unified view (views may be missing).
    pub unified: BTreeMap<ViewId, u64>,
    /// Unread inbox conversations per account (keyed by account id string).
    pub accounts: BTreeMap<String, u64>,
    /// Total items for views where a total is more useful than an unread count.
    pub totals: BTreeMap<ViewId, u64>,
    /// Unread conversations per app-only folder (keyed by folder id string),
    /// as its folder view lists them; every folder listed.
    pub folders: BTreeMap<String, u64>,
}

/// Query of `GET /messages/{messageId}/body`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageBodyQuery {
    /// Explicit, per-request owner choice to fetch remote images for this one message.
    #[serde(
        default,
        with = "crate::wire::query_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_images: Option<bool>,
}

/// Query of `GET /messages/{messageId}/attachments/{attachmentId}` (inline in `api.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentQuery {
    #[serde(
        default,
        with = "crate::wire::query_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub inline: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RawHeaders {
    pub message_id: MessageId,
    /// Raw header block as text. Render as text only, never as markup.
    pub headers: String,
}

/* ------------------------------------------------------------------ actions */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionType {
    /// Archive: leave the inbox, keep the mail. Never deletes.
    Done,
    /// Return to the inbox from Done, trash or junk.
    Restore,
    MarkRead,
    MarkUnread,
    Star,
    Unstar,
    Pin,
    Unpin,
    Trash,
    Spam,
    NotSpam,
    Move,
    AddLabel,
    RemoveLabel,
    Snooze,
    Unsnooze,
    SetPriority,
    /// App-only: file in `folder_id`, or take out of its folder with
    /// `folder_id: Some(None)` (ADR 0025).
    SetFolder,
}

impl ActionType {
    pub const ALL: [Self; 18] = [
        Self::Done,
        Self::Restore,
        Self::MarkRead,
        Self::MarkUnread,
        Self::Star,
        Self::Unstar,
        Self::Pin,
        Self::Unpin,
        Self::Trash,
        Self::Spam,
        Self::NotSpam,
        Self::Move,
        Self::AddLabel,
        Self::RemoveLabel,
        Self::Snooze,
        Self::Unsnooze,
        Self::SetPriority,
        Self::SetFolder,
    ];
}

/// Body of `POST /actions`. At least one conversation or message is required
/// (enforced by `validate()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    /// Idempotency key: replaying the same request returns the original result.
    pub operation_id: OperationId,
    #[serde(rename = "type")]
    pub action: ActionType,
    /// At most 500. Defaults to empty.
    #[serde(default)]
    pub conversation_ids: Vec<ConversationId>,
    /// Message-level targeting, for read/star within a conversation. At most 500. Defaults to empty.
    #[serde(default)]
    pub message_ids: Vec<MessageId>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub mailbox_id: Option<MailboxId>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub snooze_until: Option<Instant>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub priority: Option<Priority>,
    /// For `set_folder`: `Some(Some(id))` files in the folder, `Some(None)`
    /// takes the conversations out of their folder. Required for `set_folder`
    /// (enforced by `validate()`).
    #[allow(clippy::option_option)]
    #[serde(
        default,
        deserialize_with = "crate::wire::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub folder_id: Option<Option<FolderId>>,
}

/// `queued`: accepted and applied locally, provider confirmation pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    Queued,
    Applied,
    PartiallyFailed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionFailure {
    pub id: String,
    pub category: ErrorCategory,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionResult {
    pub operation_id: OperationId,
    pub status: ActionStatus,
    pub affected_conversation_ids: Vec<ConversationId>,
    pub undoable: bool,
    pub failures: Vec<ActionFailure>,
}

/* ------------------------------------------------------------------- drafts */

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateDraftRequest {
    pub account_id: AccountId,
    pub kind: DraftKind,
    /// Source message for replies and forwards. Must belong to `account_id`.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub in_reply_to_message_id: Option<MessageId>,
    /// Omit to let the server prefill recipients, subject and quoted text.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub content: Option<DraftContentPatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateDraftRequest {
    /// The revision the client last saw (at least 1). A mismatch yields 409
    /// with the current draft.
    pub expected_revision: u64,
    pub content: DraftContent,
}

/// `{ "items": [...] }` list responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "T: Deserialize<'de>"))]
pub struct ItemList<T> {
    pub items: Vec<T>,
}

impl<T> ItemList<T> {
    pub const fn new(items: Vec<T>) -> Self {
        Self { items }
    }
}

impl<T> Default for ItemList<T> {
    fn default() -> Self {
        Self { items: Vec::new() }
    }
}

pub type DraftList = ItemList<Draft>;
pub type OutboxList = ItemList<OutboxItem>;
/// Correspondents derived from mail already held locally. Never leaves the server.
pub type RecipientSuggestions = ItemList<EmailAddress>;
/// Response of `GET /auth/passkeys`.
pub type PasskeyList = ItemList<Passkey>;
/// Response of `GET /auth/devices`.
pub type DeviceList = ItemList<DeviceSession>;
/// Response of `GET /accounts`.
pub type AccountList = ItemList<Account>;
/// Response of `GET /mailboxes`.
pub type MailboxList = ItemList<Mailbox>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendDraftRequest {
    pub idempotency_key: OperationId,
    /// At least 1.
    pub expected_revision: u64,
    /// Scheduled send time. `None` (the default) sends after the Undo Send window.
    #[serde(default)]
    pub send_at: Option<Instant>,
}

/* ------------------------------------------------------------------- search */

const fn default_search_limit() -> u32 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchQuery {
    /// Free text plus structured filters (1-512 characters).
    pub q: String,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_id: Option<AccountId>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub cursor: Option<Cursor>,
    /// 1-100, default 30.
    #[serde(
        default = "default_search_limit",
        deserialize_with = "crate::wire::query_uint"
    )]
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchFilterEntry {
    pub key: String,
    pub value: String,
}

/// Filters the server understood, and parts of the query it ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchInterpretation {
    pub text: String,
    pub filters: Vec<SearchFilterEntry>,
    pub warnings: Vec<String>,
}

/// Search only covers mail held locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchCoverage {
    pub complete: bool,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub oldest_indexed_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchPage {
    pub items: Vec<ConversationSummary>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub next_cursor: Option<Cursor>,
    pub interpreted: SearchInterpretation,
    pub coverage: SearchCoverage,
}

/* ------------------------------------------------------------- recipients */

const fn default_suggest_limit() -> u32 {
    8
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientSuggestQuery {
    /// 1-128 characters.
    pub q: String,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_id: Option<AccountId>,
    /// 1-20, default 8.
    #[serde(
        default = "default_suggest_limit",
        deserialize_with = "crate::wire::query_uint"
    )]
    pub limit: u32,
}

/* -------------------------------------------------------------------- oauth */

/// The bring-your-own OAuth providers: `"gmail"` or `"microsoft-graph"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OAuthProvider {
    #[default]
    Gmail,
    MicrosoftGraph,
}

/// Bring-your-own OAuth client. Nothing is brokered by the project.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartOAuthRequest {
    pub provider: OAuthProvider,
    /// 8-256 characters.
    pub client_id: String,
    /// 1-256 characters. Stored in the secret store, never in the database.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_secret: Option<String>,
    /// Microsoft only: the Entra tenant (`common`, `consumers`,
    /// `organizations`, a tenant ID or domain). See
    /// [`crate::microsoft::MicrosoftTenant`].
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub tenant: Option<crate::microsoft::MicrosoftTenant>,
}

impl fmt::Debug for StartOAuthRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartOAuthRequest")
            .field("provider", &self.provider)
            .field("client_id", &self.client_id)
            .field("client_secret", &redact_opt(self.client_secret.as_ref()))
            .field("tenant", &self.tenant)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthStatus {
    Pending,
    Complete,
    Denied,
    Failed,
    Expired,
}

/// The redirect URI the owner must register with the provider before
/// creating an OAuth client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OAuthRedirect {
    pub redirect_uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OAuthAuthorization {
    pub authorization_id: String,
    /// Provider consent URL to open in the system browser on an explicit
    /// click. Present while pending.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub authorization_url: Option<String>,
    /// Exact loopback redirect URI to register with the provider.
    pub redirect_uri: String,
    pub status: OAuthStatus,
    /// Address of the authorized mailbox once complete.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub email_address: Option<String>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub message: Option<String>,
}

/// Query of `GET /oauth/callback` (inline in `api.ts`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OAuthCallbackQuery {
    /// At most 512 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub state: Option<String>,
    /// At most 4096 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub code: Option<String>,
    /// At most 256 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub error: Option<String>,
}

impl fmt::Debug for OAuthCallbackQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthCallbackQuery")
            .field("state", &redact_opt(self.state.as_ref()))
            .field("code", &redact_opt(self.code.as_ref()))
            .field("error", &self.error)
            .finish()
    }
}

/* -------------------------------------------------------------- path params */

macro_rules! path_params {
    ($($(#[$meta:meta])* $name:ident { $($field:ident : $ty:ty),+ $(,)? })*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            pub struct $name {
                $(pub $field: $ty,)+
            }
        )*
    };
}

path_params! {
    /// `/accounts/{accountId}...`
    AccountPath { account_id: AccountId }
    /// `/conversations/{conversationId}`
    ConversationPath { conversation_id: ConversationId }
    /// `/messages/{messageId}/...`
    MessagePath { message_id: MessageId }
    /// `/messages/{messageId}/attachments/{attachmentId}`
    MessageAttachmentPath { message_id: MessageId, attachment_id: AttachmentId }
    /// `/drafts/{draftId}...`
    DraftPath { draft_id: DraftId }
    /// `/drafts/{draftId}/attachments/{attachmentId}`
    DraftAttachmentPath { draft_id: DraftId, attachment_id: AttachmentId }
    /// `/actions/{operationId}/undo`
    OperationPath { operation_id: OperationId }
    /// `/outbox/{outboxId}/cancel`
    OutboxPath { outbox_id: OutboxId }
    /// `/auth/devices/{sessionId}`
    SessionPath { session_id: SessionId }
    /// `/auth/passkeys/{passkeyId}` (`passkeyId`: 1-128 characters)
    PasskeyPath { passkey_id: String }
    /// `/oauth/authorizations/{authorizationId}` (`authorizationId`: 1-128 characters)
    OAuthAuthorizationPath { authorization_id: String }
}

/* --------------------------------------------------------------- validation */

crate::no_bounds!(
    ServerMode,
    DeviceKind,
    DeviceSession,
    Product,
    SetupState,
    ServerAuthMethods,
    ServerMeta,
    ListenTls,
    HealthStatus,
    Health,
    PasswordAuthType,
    MockDataset,
    AccountTestStepName,
    AccountTestStep,
    ViewId,
    RawHeaders,
    ActionType,
    ActionStatus,
    ActionFailure,
    ActionResult,
    SearchFilterEntry,
    SearchInterpretation,
    SearchCoverage,
    OAuthProvider,
    OAuthStatus,
    MessageBodyQuery,
    AttachmentQuery,
    AccountFilterQuery,
    AccountPath,
    ConversationPath,
    MessagePath,
    MessageAttachmentPath,
    DraftPath,
    DraftAttachmentPath,
    OperationPath,
    OutboxPath,
    SessionPath,
    SessionInfo,
    PairingCode,
    RecoveryCodes,
    ResolveOutboxRequest,
);

impl Validate for DesktopExchangeRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("bootstrapSecret", &self.bootstrap_secret, 32, 256);
        v.str_len("deviceName", &self.device_name, 1, 64);
    }
}

impl Validate for EnrollRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("code", &self.code, 8, 256);
        v.str_len("deviceName", &self.device_name, 1, 64);
    }
}

impl Validate for RecoverySignIn {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("code", &self.code, 8, 256);
        v.str_len("deviceName", &self.device_name, 1, 64);
    }
}

impl Validate for PasskeyRegistration {
    fn validate_into(&self, v: &mut Validator) {
        v.child("passkey", &self.passkey);
        v.child("session", &self.session);
    }
}

impl Validate for Passkey {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("id", &self.id, 1, 128);
        v.str_len("name", &self.name, 0, 64);
    }
}

impl Validate for PasskeyChallenge {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("challengeId", &self.challenge_id, 1, 128);
    }
}

impl Validate for PasskeyRegisterVerify {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("challengeId", &self.challenge_id, 1, 128);
        v.str_len("name", &self.name, 1, 64);
    }
}

impl Validate for PasskeyLoginVerify {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("challengeId", &self.challenge_id, 1, 128);
        v.str_len("deviceName", &self.device_name, 1, 64);
    }
}

impl Validate for RecoveryStatus {
    fn validate_into(&self, v: &mut Validator) {
        v.uint("remaining", self.remaining, 0, u64::MAX);
    }
}

fn validate_origins(v: &mut Validator, origins: &[String], relying_party_id: Option<&str>) {
    v.max_items("origins", origins.len(), 8);
    v.at("origins", |v| {
        for (i, origin) in origins.iter().enumerate() {
            v.at(i, |v| {
                v.check(crate::validate::is_url(origin), || {
                    "must be an absolute URL".to_owned()
                });
            });
        }
    });
    v.opt_str_len("relyingPartyId", relying_party_id, 0, 253);
}

impl Validate for HostConfig {
    fn validate_into(&self, v: &mut Validator) {
        validate_origins(v, &self.origins, self.relying_party_id.as_deref());
        v.at("listen", |v| v.safe_int("port", self.listen.port));
    }
}

impl Validate for UpdateHostConfig {
    fn validate_into(&self, v: &mut Validator) {
        validate_origins(v, &self.origins, self.relying_party_id.as_deref());
    }
}

impl Validate for ServerStatus {
    fn validate_into(&self, v: &mut Validator) {
        v.at("storage", |v| {
            v.safe_int("schemaVersion", self.storage.schema_version);
        });
        v.at("accounts", |v| {
            for (i, a) in self.accounts.iter().enumerate() {
                v.at(i, |v| v.safe_int("pendingMutations", a.pending_mutations));
            }
        });
        v.uint("outboxPending", self.outbox_pending, 0, u64::MAX);
    }
}

impl Validate for PasswordAuth {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("username", &self.username, 1, 320);
        v.opt_str_len("smtpUsername", self.smtp_username.as_deref(), 1, 320);
        v.opt_str_len(
            "imapUsernameFallback",
            self.imap_username_fallback.as_deref(),
            3,
            320,
        );
        v.str_len("password", &self.password, 1, 1024);
    }
}

impl Validate for ImapSmtpSettings {
    fn validate_into(&self, v: &mut Validator) {
        v.child("imap", &self.imap);
        v.child("smtp", &self.smtp);
        v.child("auth", &self.auth);
        v.opt_str_len("extraCaPem", self.extra_ca_pem.as_deref(), 0, 65_536);
    }
}

impl Validate for MockAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.opt_str_len("displayName", self.display_name.as_deref(), 1, 128);
    }
}

impl Validate for ImapSmtpAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("displayName", &self.display_name, 1, 128);
        v.str_len("emailAddress", &self.email_address, 3, 320);
        v.child("settings", &self.settings);
    }
}

impl Validate for GmailAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("authorizationId", &self.authorization_id, 1, 128);
        v.opt_str_len("displayName", self.display_name.as_deref(), 1, 128);
    }
}

impl Validate for CreateAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        match self {
            Self::Mock(r) => r.validate_into(v),
            Self::ImapSmtp(r) => r.validate_into(v),
            Self::Gmail(r) => r.validate_into(v),
            Self::MicrosoftGraph(r) => r.validate_into(v),
        }
    }
}

impl Validate for ImapSmtpReauthorization {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("password", &self.password, 1, 1024);
        v.opt_str_len("smtpUsername", self.smtp_username.as_deref(), 1, 320);
    }
}

impl Validate for OAuthReauthorization {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("authorizationId", &self.authorization_id, 1, 128);
    }
}

impl Validate for ReauthorizeAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        match self {
            Self::ImapSmtp(r) => r.validate_into(v),
            Self::Gmail(r) | Self::MicrosoftGraph(r) => r.validate_into(v),
        }
    }
}

impl Validate for AccountTestResult {
    fn validate_into(&self, _: &mut Validator) {}
}

impl Validate for ProviderCatalog {
    fn validate_into(&self, v: &mut Validator) {
        v.child("presets", &self.presets);
    }
}

impl Validate for UpdateAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.opt_str_len("displayName", self.display_name.as_deref(), 1, 128);
        if let Some(color) = self.color_index {
            v.uint("colorIndex", u64::from(color), 0, 7);
        }
    }
}

impl Validate for ConversationListQuery {
    fn validate_into(&self, v: &mut Validator) {
        if self.selector().is_none() {
            v.error("exactly one of view, mailboxId or folderId is required");
        }
        v.uint("limit", u64::from(self.limit), 1, 200);
    }
}

impl Validate for ConversationPage {
    fn validate_into(&self, v: &mut Validator) {
        v.child("items", &self.items);
    }
}

impl Validate for ViewCounts {
    fn validate_into(&self, v: &mut Validator) {
        // Counts are u64 already; only the safe-integer bound remains.
        for (name, map) in [("unified", &self.unified), ("totals", &self.totals)] {
            v.at(name, |v| {
                for count in map.values() {
                    v.check_uint(*count, 0, u64::MAX);
                }
            });
        }
        for (name, map) in [("accounts", &self.accounts), ("folders", &self.folders)] {
            v.at(name, |v| {
                for count in map.values() {
                    v.check_uint(*count, 0, u64::MAX);
                }
            });
        }
    }
}

impl Validate for ActionRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.max_items("conversationIds", self.conversation_ids.len(), 500);
        v.max_items("messageIds", self.message_ids.len(), 500);
        if self.conversation_ids.is_empty() && self.message_ids.is_empty() {
            v.error("at least one conversation or message is required");
        }
        if self.action == ActionType::SetFolder && self.folder_id.is_none() {
            v.at("folderId", |v| {
                v.error("set_folder requires folderId (a folder id or null)");
            });
        }
    }
}

impl Validate for CreateDraftRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.child("content", &self.content);
    }
}

impl Validate for UpdateDraftRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.uint("expectedRevision", self.expected_revision, 1, u64::MAX);
        v.child("content", &self.content);
    }
}

impl<T: Validate> Validate for ItemList<T> {
    fn validate_into(&self, v: &mut Validator) {
        v.child("items", &self.items);
    }
}

impl Validate for SendDraftRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.uint("expectedRevision", self.expected_revision, 1, u64::MAX);
    }
}

impl Validate for SearchQuery {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("q", &self.q, 1, 512);
        v.uint("limit", u64::from(self.limit), 1, 100);
    }
}

impl Validate for SearchPage {
    fn validate_into(&self, v: &mut Validator) {
        v.child("items", &self.items);
    }
}

impl Validate for RecipientSuggestQuery {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("q", &self.q, 1, 128);
        v.uint("limit", u64::from(self.limit), 1, 20);
    }
}

impl Validate for StartOAuthRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("clientId", &self.client_id, 8, 256);
        v.opt_str_len("clientSecret", self.client_secret.as_deref(), 1, 256);
    }
}

impl Validate for OAuthRedirect {
    fn validate_into(&self, v: &mut Validator) {
        v.url("redirectUri", &self.redirect_uri);
    }
}

impl Validate for OAuthAuthorization {
    fn validate_into(&self, v: &mut Validator) {
        if let Some(url) = &self.authorization_url {
            v.url("authorizationUrl", url);
        }
        v.url("redirectUri", &self.redirect_uri);
    }
}

impl Validate for OAuthCallbackQuery {
    fn validate_into(&self, v: &mut Validator) {
        v.opt_str_len("state", self.state.as_deref(), 0, 512);
        v.opt_str_len("code", self.code.as_deref(), 0, 4096);
        v.opt_str_len("error", self.error.as_deref(), 0, 256);
    }
}

impl Validate for PasskeyPath {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("passkeyId", &self.passkey_id, 1, 128);
    }
}

impl Validate for OAuthAuthorizationPath {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("authorizationId", &self.authorization_id, 1, 128);
    }
}
