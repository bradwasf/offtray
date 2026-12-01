//! Persisted configuration (no secrets), credentials and the OAuth
//! authorization (secret store only), and code-level runtime options.

use std::fmt;
use std::time::Duration;

use offtray_contracts::provider::{ProviderError, SecretJson};
use serde::{Deserialize, Serialize};

use crate::endpoints::GoogleEndpoints;

/// The only scope requested: read, modify labels, drafts and send; no
/// permanent deletion (see README, "Scopes").
pub const GMAIL_MODIFY_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

/// Scopes requested in the consent URL, space-separated in order.
pub const REQUESTED_SCOPES: [&str; 1] = [GMAIL_MODIFY_SCOPE];

/// The full-access scope (includes permanent deletion). Never requested.
pub const FULL_MAIL_SCOPE: &str = "https://mail.google.com/";

fn invalid(what: &str) -> ProviderError {
    ProviderError::permanent("The Gmail account settings are invalid.")
        .with_diagnostic(format!("config:{what}"))
}

fn invalid_credentials(what: &str) -> ProviderError {
    ProviderError::auth("The stored Google authorization is unusable. Sign in to Google again.")
        .with_diagnostic(format!("credentials:{what}"))
}

pub(crate) fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Plausible OAuth client id (Google's look like `123-abc.apps.googleusercontent.com`).
pub(crate) fn valid_client_id(id: &str) -> bool {
    (8..=256).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// Token-ish values: printable ASCII without spaces, bounded.
pub(crate) fn valid_token(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| b.is_ascii_graphic())
}

/// Secret-free account configuration persisted by the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GmailConfig {
    pub version: u8,
    /// The authorized Gmail address (from `users.getProfile`).
    pub email_address: String,
    pub display_name: String,
}

impl GmailConfig {
    pub const VERSION: u8 = 1;

    pub fn from_json(value: &serde_json::Value) -> Result<Self, ProviderError> {
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| invalid("schema"))?;
        if config.version != Self::VERSION {
            return Err(invalid("version"));
        }
        if config.email_address.len() < 3
            || config.email_address.len() > 320
            || !config.email_address.contains('@')
            || has_control(&config.email_address)
        {
            return Err(invalid("emailAddress"));
        }
        if config.display_name.len() > 512 || has_control(&config.display_name) {
            return Err(invalid("displayName"));
        }
        Ok(config)
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Tokens and client identity, stored only in the secret store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GmailCredentials {
    pub version: u8,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token_expires_at: Option<i64>,
    /// Scopes Google reported as granted.
    #[serde(default)]
    pub scopes: Vec<String>,
}

impl fmt::Debug for GmailCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GmailCredentials")
            .field("version", &self.version)
            .field("client_id", &"<redacted>")
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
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

impl GmailCredentials {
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
        if self
            .client_secret
            .as_deref()
            .is_some_and(|s| !valid_token(s, 256))
        {
            return Err(invalid_credentials("clientSecret"));
        }
        if !valid_token(&self.refresh_token, 2048) {
            return Err(invalid_credentials("refreshToken"));
        }
        if self
            .access_token
            .as_deref()
            .is_some_and(|s| !valid_token(s, 4096))
        {
            return Err(invalid_credentials("accessToken"));
        }
        Ok(())
    }

    pub fn to_secret(&self) -> SecretJson {
        SecretJson::new(serde_json::to_value(self).unwrap_or(serde_json::Value::Null))
    }
}

/// Result of a completed OAuth flow ([`ProviderOAuthFlow::complete`](offtray_contracts::provider::ProviderOAuthFlow::complete)),
/// handed to `setup` through `ProviderSetupContext::authorization`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GmailAuthorization {
    pub version: u8,
    pub credentials: GmailCredentials,
    pub email_address: String,
}

impl fmt::Debug for GmailAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GmailAuthorization")
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}

impl GmailAuthorization {
    pub const VERSION: u8 = 1;

    pub fn from_secret(secret: &SecretJson) -> Result<Self, ProviderError> {
        let a: Self = serde_json::from_value(secret.expose().clone()).map_err(|_| {
            ProviderError::permanent("The Google authorization is invalid. Sign in again.")
                .with_diagnostic("authorization:schema")
        })?;
        if a.version != Self::VERSION {
            return Err(ProviderError::permanent(
                "The Google authorization is invalid. Sign in again.",
            )
            .with_diagnostic("authorization:version"));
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
    /// One ordinary API or token request, including reading the response.
    pub request: Duration,
    /// `messages.get?format=raw` (large bodies).
    pub fetch_raw: Duration,
    /// `messages.send` and draft uploads.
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

/// Client-side pacing of Gmail quota units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaOptions {
    /// Sustained rate. Google's per-user limit is 6,000 units per minute;
    /// the default keeps a 10 % margin.
    pub units_per_minute: u32,
    /// Bucket size (burst).
    pub burst_units: u32,
}

impl Default for QuotaOptions {
    fn default() -> Self {
        Self {
            units_per_minute: 5_400,
            burst_units: 600,
        }
    }
}

/// Code-level options (composition root and tests; never user input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeOptions {
    pub(crate) endpoints: GoogleEndpoints,
    pub timeouts: Timeouts,
    /// Requests in flight per account (Gmail answers 429 to many parallel requests).
    pub max_concurrency: usize,
    pub quota: QuotaOptions,
    /// A `Retry-After` longer than this fails at once (`rate_limited`)
    /// instead of waiting inside the call.
    pub max_rate_limit_wait: Duration,
    /// Messages listed and fetched per initial-sync call (at most).
    pub initial_page_size: usize,
    /// Refresh the access token this long before it expires.
    pub refresh_margin: Duration,
    /// Idle keep-alive connections kept per origin.
    pub max_idle_connections: usize,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            endpoints: GoogleEndpoints::google(),
            timeouts: Timeouts::default(),
            max_concurrency: 4,
            quota: QuotaOptions::default(),
            max_rate_limit_wait: Duration::from_secs(30),
            initial_page_size: 100,
            refresh_margin: Duration::from_secs(300),
            max_idle_connections: 4,
        }
    }
}

impl RuntimeOptions {
    pub fn endpoints(&self) -> &GoogleEndpoints {
        &self.endpoints
    }

    /// Replaces the Google endpoints (feature `test-endpoints` only).
    #[cfg(feature = "test-endpoints")]
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: GoogleEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }
}
