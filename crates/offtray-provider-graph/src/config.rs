//! Persisted configuration (no secrets), credentials and the OAuth
//! authorization (secret store only), scopes and code-level runtime options.

use std::fmt;
use std::time::Duration;

use offtray_contracts::microsoft::is_microsoft_tenant;
use offtray_contracts::provider::{ProviderError, SecretJson};
use serde::{Deserialize, Serialize};

use crate::endpoints::MicrosoftEndpoints;

/// Prefix of Microsoft Graph delegated permissions in scope strings.
pub const GRAPH_SCOPE_PREFIX: &str = "https://graph.microsoft.com/";
/// Read, update, move, copy and delete messages; create drafts.
pub const MAIL_READ_WRITE_SCOPE: &str = "https://graph.microsoft.com/Mail.ReadWrite";
/// Send mail as the signed-in user.
pub const MAIL_SEND_SCOPE: &str = "https://graph.microsoft.com/Mail.Send";
/// Read the signed-in user's profile (`GET /me`): the mailbox address.
pub const USER_READ_SCOPE: &str = "https://graph.microsoft.com/User.Read";
/// A refresh token, so the server keeps syncing without the owner present.
pub const OFFLINE_ACCESS_SCOPE: &str = "offline_access";

/// Scopes requested in the consent URL, space-separated in order. Nothing
/// else: no `openid` (no ID token is needed; `GET /me` identifies the
/// mailbox), no `Mail.ReadWrite.Shared`, no `MailboxSettings`, no
/// application permissions.
pub const REQUESTED_SCOPES: [&str; 4] = [
    OFFLINE_ACCESS_SCOPE,
    MAIL_READ_WRITE_SCOPE,
    MAIL_SEND_SCOPE,
    USER_READ_SCOPE,
];

/// The tenant used when the owner does not choose one: work, school and
/// personal Microsoft accounts.
pub const DEFAULT_TENANT: &str = "common";

fn invalid(what: &str) -> ProviderError {
    ProviderError::permanent("The Microsoft account settings are invalid.")
        .with_diagnostic(format!("config:{what}"))
}

fn invalid_credentials(what: &str) -> ProviderError {
    ProviderError::auth(
        "The stored Microsoft authorization is unusable. Sign in to Microsoft again.",
    )
    .with_diagnostic(format!("credentials:{what}"))
}

pub(crate) fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// An Application (client) ID: a GUID.
pub(crate) fn valid_client_id(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The tenant in its canonical (lowercase) form, or `None` when invalid.
pub(crate) fn normalize_tenant(tenant: Option<&str>) -> Option<String> {
    let t = tenant.unwrap_or(DEFAULT_TENANT).trim().to_ascii_lowercase();
    is_microsoft_tenant(&t).then_some(t)
}

/// Token-ish values: printable ASCII without spaces, bounded.
pub(crate) fn valid_token(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| b.is_ascii_graphic())
}

/// The short name of a granted scope: Microsoft reports Graph permissions
/// either as `https://graph.microsoft.com/Mail.Send` or as `Mail.Send`.
pub(crate) fn short_scope(scope: &str) -> &str {
    scope
        .get(..GRAPH_SCOPE_PREFIX.len())
        .filter(|p| p.eq_ignore_ascii_case(GRAPH_SCOPE_PREFIX))
        .map_or(scope, |_| &scope[GRAPH_SCOPE_PREFIX.len()..])
}

/// True when `granted` includes the Graph permission `full` (compared
/// case-insensitively by short name).
pub(crate) fn has_scope(granted: &[String], full: &str) -> bool {
    let want = short_scope(full);
    granted
        .iter()
        .any(|g| short_scope(g).eq_ignore_ascii_case(want))
}

/// True when the grant allows reading, organizing and sending mail.
pub(crate) fn has_mail_scopes(granted: &[String]) -> bool {
    has_scope(granted, MAIL_READ_WRITE_SCOPE) && has_scope(granted, MAIL_SEND_SCOPE)
}

pub(crate) fn valid_address(address: &str) -> bool {
    (3..=320).contains(&address.len()) && address.contains('@') && !has_control(address)
}

/// Secret-free account configuration persisted by the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphConfig {
    pub version: u8,
    /// The mailbox address (`mail`, else `userPrincipalName`, of `GET /me`).
    pub email_address: String,
    pub display_name: String,
    /// The Entra tenant the account signs in through.
    pub tenant: String,
}

impl GraphConfig {
    pub const VERSION: u8 = 1;

    pub fn from_json(value: &serde_json::Value) -> Result<Self, ProviderError> {
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| invalid("schema"))?;
        if config.version != Self::VERSION {
            return Err(invalid("version"));
        }
        if !valid_address(&config.email_address) {
            return Err(invalid("emailAddress"));
        }
        if config.display_name.len() > 512 || has_control(&config.display_name) {
            return Err(invalid("displayName"));
        }
        if normalize_tenant(Some(&config.tenant)).as_deref() != Some(config.tenant.as_str()) {
            return Err(invalid("tenant"));
        }
        Ok(config)
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Tokens and client identity, stored only in the secret store. A public
/// client: there is no client secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphCredentials {
    pub version: u8,
    pub client_id: String,
    pub tenant: String,
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token_expires_at: Option<i64>,
    /// Scopes Microsoft reported as granted.
    #[serde(default)]
    pub scopes: Vec<String>,
}

impl fmt::Debug for GraphCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphCredentials")
            .field("version", &self.version)
            .field("client_id", &"<redacted>")
            .field("tenant", &self.tenant)
            .field("refresh_token", &"<redacted>")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field("access_token_expires_at", &self.access_token_expires_at)
            .field("scopes", &self.scopes)
            .finish()
    }
}

impl GraphCredentials {
    pub const VERSION: u8 = 1;

    pub fn from_secret(secret: &SecretJson) -> Result<Self, ProviderError> {
        let c: Self = serde_json::from_value(secret.expose().clone())
            .map_err(|_| invalid_credentials("schema"))?;
        c.check()?;
        Ok(c)
    }

    pub(crate) fn check(&self) -> Result<(), ProviderError> {
        if self.version != Self::VERSION {
            return Err(invalid_credentials("version"));
        }
        if !valid_client_id(&self.client_id) {
            return Err(invalid_credentials("clientId"));
        }
        if normalize_tenant(Some(&self.tenant)).as_deref() != Some(self.tenant.as_str()) {
            return Err(invalid_credentials("tenant"));
        }
        if !valid_token(&self.refresh_token, 16 * 1024) {
            return Err(invalid_credentials("refreshToken"));
        }
        if self
            .access_token
            .as_deref()
            .is_some_and(|s| !valid_token(s, 16 * 1024))
        {
            return Err(invalid_credentials("accessToken"));
        }
        Ok(())
    }

    pub fn to_secret(&self) -> SecretJson {
        SecretJson::new(serde_json::to_value(self).unwrap_or(serde_json::Value::Null))
    }
}

/// Result of a completed OAuth flow, handed to `setup` through
/// `ProviderSetupContext::authorization`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphAuthorization {
    pub version: u8,
    pub credentials: GraphCredentials,
    pub email_address: String,
    #[serde(default)]
    pub display_name: String,
}

impl fmt::Debug for GraphAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphAuthorization")
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}

impl GraphAuthorization {
    pub const VERSION: u8 = 1;

    pub fn from_secret(secret: &SecretJson) -> Result<Self, ProviderError> {
        let bad = |what: &str| {
            ProviderError::permanent("The Microsoft authorization is invalid. Sign in again.")
                .with_diagnostic(format!("authorization:{what}"))
        };
        let a: Self = serde_json::from_value(secret.expose().clone()).map_err(|_| bad("schema"))?;
        if a.version != Self::VERSION {
            return Err(bad("version"));
        }
        if !valid_address(&a.email_address) {
            return Err(bad("address"));
        }
        a.credentials.check()?;
        Ok(a)
    }

    pub fn to_secret(&self) -> SecretJson {
        SecretJson::new(serde_json::to_value(self).unwrap_or(serde_json::Value::Null))
    }
}

/// Network timeouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// TCP connect plus TLS handshake.
    pub connect: Duration,
    /// One ordinary Graph or token request, including reading the response.
    pub request: Duration,
    /// `GET /messages/{id}/$value` (large bodies).
    pub fetch_raw: Duration,
    /// `sendMail` and draft uploads.
    pub send: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(15),
            request: Duration::from_secs(60),
            fetch_raw: Duration::from_secs(180),
            send: Duration::from_secs(180),
        }
    }
}

/// Client-side pacing of Graph requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaOptions {
    /// Sustained rate. Outlook allows 10,000 requests per 10 minutes per app
    /// and mailbox; the default keeps a 10 % margin.
    pub requests_per_minute: u32,
    /// Bucket size (burst).
    pub burst: u32,
}

impl Default for QuotaOptions {
    fn default() -> Self {
        Self {
            requests_per_minute: 900,
            burst: 100,
        }
    }
}

/// Code-level options (composition root and tests; never user input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeOptions {
    pub(crate) endpoints: MicrosoftEndpoints,
    pub timeouts: Timeouts,
    /// Requests in flight per account (Outlook allows 4 per app and mailbox).
    pub max_concurrency: usize,
    pub quota: QuotaOptions,
    /// A `Retry-After` longer than this fails at once (`rate_limited`)
    /// instead of waiting inside the call.
    pub max_rate_limit_wait: Duration,
    /// Largest delta page requested (`Prefer: odata.maxpagesize`).
    pub max_page_size: usize,
    /// Graph requests one `sync` call may make before returning `more`.
    pub max_requests_per_sync: usize,
    /// Most messages a delta round filtered by `receivedDateTime` returns
    /// (Graph documents 5,000); a round that reaches it restarts unfiltered.
    pub filtered_round_cap: u64,
    /// Refresh the access token this long before it expires.
    pub refresh_margin: Duration,
    /// Idle keep-alive connections kept per origin.
    pub max_idle_connections: usize,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            endpoints: MicrosoftEndpoints::microsoft(),
            timeouts: Timeouts::default(),
            max_concurrency: 4,
            quota: QuotaOptions::default(),
            max_rate_limit_wait: Duration::from_secs(30),
            max_page_size: 100,
            max_requests_per_sync: 32,
            filtered_round_cap: 5000,
            refresh_margin: Duration::from_secs(300),
            max_idle_connections: 4,
        }
    }
}

impl RuntimeOptions {
    pub fn endpoints(&self) -> &MicrosoftEndpoints {
        &self.endpoints
    }

    /// Replaces the Microsoft endpoints (feature `test-endpoints` only).
    #[cfg(feature = "test-endpoints")]
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: MicrosoftEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_compare_by_short_name() {
        let granted = vec![
            "https://graph.microsoft.com/Mail.ReadWrite".to_owned(),
            "mail.send".to_owned(),
        ];
        assert!(has_mail_scopes(&granted));
        assert!(!has_scope(&granted, USER_READ_SCOPE));
        assert!(!has_mail_scopes(&["Mail.Read".to_owned()]));
        assert_eq!(
            short_scope("HTTPS://GRAPH.MICROSOFT.COM/User.Read"),
            "User.Read"
        );
    }

    #[test]
    fn client_ids_and_tenants() {
        assert!(valid_client_id("00000000-0000-4000-8000-00000000c1d0"));
        assert!(!valid_client_id("client-id-1234.apps.example.test"));
        assert_eq!(normalize_tenant(None).as_deref(), Some("common"));
        assert_eq!(
            normalize_tenant(Some("Contoso.Example.com")).as_deref(),
            Some("contoso.example.com")
        );
        assert_eq!(normalize_tenant(Some("bad tenant")), None);
    }
}
