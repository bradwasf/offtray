//! Persisted configuration (no secrets), credentials (secret store only) and
//! code-level runtime options (composition root and tests, never user input).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::capabilities::ServerEndpoint;
use offtray_contracts::provider::{ProviderError, SecretJson};
use serde::{Deserialize, Serialize};

use crate::endpoint::{Resolver, SystemResolver};
use crate::presets::UsernameForm;

/// Secret-free account configuration produced by `setup` and persisted by the
/// host.
///
/// Fields added after version 1 shipped are optional (`#[serde(default)]`),
/// so configs stored before them keep loading unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImapSmtpConfig {
    /// Schema version of this object.
    pub version: u8,
    pub imap: ServerEndpoint,
    pub smtp: ServerEndpoint,
    /// IMAP login name; also SMTP's when `smtp_username` is `None`. After a
    /// setup that used a preset's derivation, the form that worked.
    pub username: String,
    /// SMTP login name when it differs from `username`. Not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smtp_username: Option<String>,
    /// Which derived form of the address IMAP accepted at setup, when the
    /// user name was derived from a preset's guidance rather than typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imap_username_form: Option<UsernameForm>,
    /// The account's own address: its single sending identity.
    pub email_address: String,
    pub display_name: String,
    /// Preset the account was created from (`custom` or `None` for manual settings).
    pub preset_id: Option<String>,
    /// Explicit owner approval for a private-network server. Always false for public presets.
    pub allow_private_network: bool,
    /// Owner-supplied CA bundle (PEM) for a private server.
    pub extra_ca_pem: Option<String>,
}

impl ImapSmtpConfig {
    pub const VERSION: u8 = 1;

    pub fn from_json(value: &serde_json::Value) -> Result<Self, ProviderError> {
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| {
            ProviderError::permanent("The account settings are invalid.")
                .with_diagnostic("config:schema")
        })?;
        let invalid = |field: &str| {
            ProviderError::permanent("The account settings are invalid.")
                .with_diagnostic(format!("config:{field}"))
        };
        if config.version != Self::VERSION {
            return Err(invalid("version"));
        }
        if config.username.is_empty()
            || config.username.len() > 320
            || has_control(&config.username)
        {
            return Err(invalid("username"));
        }
        if let Some(smtp) = &config.smtp_username
            && (smtp.is_empty() || smtp.len() > 320 || has_control(smtp))
        {
            return Err(invalid("smtpUsername"));
        }
        if config.email_address.len() < 3 || config.email_address.len() > 320 {
            return Err(invalid("emailAddress"));
        }
        if let Some(pem) = &config.extra_ca_pem {
            offtray_tls::parse_ca_pem(pem).map_err(|_| invalid("extraCaPem"))?;
        }
        Ok(config)
    }

    /// The login name used for SMTP.
    pub fn smtp_login(&self) -> &str {
        self.smtp_username.as_deref().unwrap_or(&self.username)
    }
}

pub(crate) fn has_control(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
}

/// Password (or app-specific password) from the secret store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImapSmtpCredentials {
    pub password: String,
}

impl fmt::Debug for ImapSmtpCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ImapSmtpCredentials(<redacted>)")
    }
}

impl ImapSmtpCredentials {
    pub fn from_secret(secret: &SecretJson) -> Result<Self, ProviderError> {
        let creds: Self = serde_json::from_value(secret.expose().clone()).map_err(|_| {
            ProviderError::permanent("The stored credentials are invalid.")
                .with_diagnostic("credentials:schema")
        })?;
        if creds.password.is_empty() || creds.password.len() > 1024 || has_control(&creds.password)
        {
            return Err(
                ProviderError::permanent("The stored credentials are invalid.")
                    .with_diagnostic("credentials:password"),
            );
        }
        Ok(creds)
    }

    pub fn to_secret(&self) -> SecretJson {
        SecretJson::new(serde_json::json!({ "password": self.password }))
    }
}

/// Timeouts of network operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// TCP connect + TLS handshake + greeting + login.
    pub connect: Duration,
    /// Upper bound of any single IMAP operation on an open connection.
    pub operation: Duration,
    /// Each SMTP command reply.
    pub smtp_command: Duration,
    /// The final reply after the message data.
    pub smtp_data: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(30),
            operation: Duration::from_secs(300),
            smtp_command: Duration::from_secs(120),
            smtp_data: Duration::from_secs(600),
        }
    }
}

/// Reconnect backoff of the IDLE connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(60),
        }
    }
}

/// Code-level options. Never derived from user input.
#[derive(Clone)]
pub struct RuntimeOptions {
    pub resolver: Arc<dyn Resolver>,
    pub timeouts: Timeouts,
    /// IDLE is ended and `Quiet` returned after this long (RFC 2177 asks
    /// clients to re-issue IDLE at least every 29 minutes). Default 25 minutes.
    pub idle_keepalive: Duration,
    pub reconnect_backoff: Backoff,
    /// Messages re-polled for flag changes per folder and pass when the
    /// server lacks CONDSTORE. Default 500.
    pub flag_poll_limit: usize,
    /// Treat the provider as saving SMTP submissions to Sent by itself even
    /// when its preset does not say so (no Sent copy is appended). Code-level
    /// only; no verified preset sets this today.
    pub assume_automatic_sent_copy: bool,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            resolver: Arc::new(SystemResolver),
            timeouts: Timeouts::default(),
            idle_keepalive: Duration::from_mins(25),
            reconnect_backoff: Backoff::default(),
            flag_poll_limit: 500,
            assume_automatic_sent_copy: false,
        }
    }
}

impl fmt::Debug for RuntimeOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeOptions")
            .field("timeouts", &self.timeouts)
            .field("idle_keepalive", &self.idle_keepalive)
            .field("reconnect_backoff", &self.reconnect_backoff)
            .field("flag_poll_limit", &self.flag_poll_limit)
            .field(
                "assume_automatic_sent_copy",
                &self.assume_automatic_sent_copy,
            )
            .finish_non_exhaustive()
    }
}
