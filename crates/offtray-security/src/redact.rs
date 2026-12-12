//! Log redaction and the security event vocabulary.
//!
//! - [`SENSITIVE_HEADERS`]: request/response headers whose values are never
//!   logged (compare case-insensitively).
//! - [`SENSITIVE_KEYS`] / [`is_sensitive_key`]: field names whose values are
//!   never logged (compared case-insensitively, ignoring `-` and `_`).
//! - [`redact_json`]: a deep copy with sensitive values replaced and
//!   `Bearer`/`Basic` credentials inside strings scrubbed.
//! - [`SecurityEvent`]: what the audit trail records (the storage crate's
//!   `security_events` table: `type`, optional session id, detail JSON).

use offtray_contracts::{AccountId, SessionId};
use serde_json::{Map, Value};

pub const REDACTED: &str = "[REDACTED]";

/// Headers whose values must never be logged.
pub const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-csrf-token",
];

/// Field names whose values must never be logged (normalised: lower case,
/// no `-` or `_`).
pub const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "proxyauthorization",
    "cookie",
    "setcookie",
    "xcsrftoken",
    "csrftoken",
    "password",
    "passphrase",
    "secret",
    "clientsecret",
    "token",
    "accesstoken",
    "refreshtoken",
    "idtoken",
    "sessiontoken",
    "bootstrapsecret",
    "databasekey",
    "blobkey",
    "serversecret",
    "apikey",
    "authorizationcode",
    "oauthcode",
    "code",
    "privatekey",
    "credential",
    "credentials",
    "recoverycode",
    "recoverycodes",
    "codes",
    "pairingcode",
    "setupcode",
    "signature",
];

fn normalize_key(k: &str) -> String {
    k.chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn is_sensitive_key(key: &str) -> bool {
    let n = normalize_key(key);
    SENSITIVE_KEYS.contains(&n.as_str())
}

pub fn is_sensitive_header(name: &str) -> bool {
    SENSITIVE_HEADERS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(name))
}

/// The value to log for a header: [`REDACTED`] for sensitive headers.
pub fn redact_header_value<'a>(name: &str, value: &'a str) -> &'a str {
    if is_sensitive_header(name) {
        REDACTED
    } else {
        value
    }
}

/// Replaces `Bearer <token>` and `Basic <credentials>` (any case) in `s`.
pub fn scrub_credentials(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let hit = ["bearer", "basic"].iter().find_map(|w| {
            let at_word =
                lower[i..].starts_with(w) && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
            let after = i + w.len();
            let has_space = bytes.get(after).is_some_and(u8::is_ascii_whitespace);
            (at_word && has_space).then_some(w.len())
        });
        if let Some(word_len) = hit {
            let mut j = i + word_len;
            while j < s.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < s.len()
                && (bytes[j].is_ascii_alphanumeric() || b"._~+/=-".contains(&bytes[j]))
            {
                j += 1;
            }
            if j > start {
                out.push_str(&s[i..i + word_len]);
                out.push(' ');
                out.push_str(REDACTED);
                i = j;
                continue;
            }
        }
        let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// A deep copy of `value` with the values of sensitive keys replaced by
/// [`REDACTED`] and credentials inside strings scrubbed. Depth is capped at
/// `max_depth` (deeper values become `"[Truncated]"`).
pub fn redact_json(value: &Value, max_depth: usize) -> Value {
    match value {
        Value::String(s) => Value::String(scrub_credentials(s)),
        Value::Array(_) | Value::Object(_) if max_depth == 0 => Value::String("[Truncated]".into()),
        Value::Array(a) => Value::Array(a.iter().map(|v| redact_json(v, max_depth - 1)).collect()),
        Value::Object(o) => {
            let mut out = Map::with_capacity(o.len());
            for (k, v) in o {
                let v = if is_sensitive_key(k) {
                    Value::String(REDACTED.into())
                } else {
                    redact_json(v, max_depth - 1)
                };
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Security-relevant events for the audit trail. Payloads never contain
/// secrets, codes, tokens, cookies or addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurityEvent {
    SessionCreated {
        session_id: SessionId,
        method: SignInMethod,
    },
    SessionRotated {
        old: SessionId,
        new: SessionId,
    },
    SessionRevoked {
        session_id: SessionId,
    },
    SessionsRevokedAll {
        kept: Option<SessionId>,
        count: u64,
    },
    SessionExpired {
        session_id: SessionId,
    },
    BootstrapExchanged,
    BootstrapFailed,
    BootstrapLocked,
    OwnerSetupCodeIssued,
    PairingCodeIssued {
        by: SessionId,
    },
    EnrollmentFailed {
        reason: &'static str,
    },
    EnrollmentLockedOut,
    PasskeyRegistered {
        passkey_id: String,
    },
    PasskeyRemoved {
        passkey_id: String,
    },
    PasskeySignInFailed {
        reason: &'static str,
    },
    PasskeyCounterRegression {
        passkey_id: String,
    },
    RecoveryCodesGenerated,
    RecoveryCodeUsed,
    RecoverySignInFailed,
    HostConfigChanged {
        passkeys_invalidated: u64,
    },
    HostRejected {
        reason: &'static str,
    },
    OriginRejected {
        reason: &'static str,
    },
    CsrfFailed,
    RateLimited {
        route: &'static str,
    },
    SecretStoreRefused {
        reason: &'static str,
    },
    DatabaseKeyRejected,
    AccountAdded {
        account_id: AccountId,
    },
    AccountRemoved {
        account_id: AccountId,
    },
    /// An existing account was given new credentials (re-authorised).
    AccountReauthorized {
        account_id: AccountId,
    },
    BackupCreated,
}

/// How a session came to exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInMethod {
    Bootstrap,
    OwnerSetupCode,
    PairingCode,
    Passkey,
    RecoveryCode,
}

impl SignInMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::OwnerSetupCode => "owner_setup_code",
            Self::PairingCode => "pairing_code",
            Self::Passkey => "passkey",
            Self::RecoveryCode => "recovery_code",
        }
    }
}

impl SecurityEvent {
    /// The `type` column.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::SessionCreated { .. } => "session_created",
            Self::SessionRotated { .. } => "session_rotated",
            Self::SessionRevoked { .. } => "session_revoked",
            Self::SessionsRevokedAll { .. } => "sessions_revoked_all",
            Self::SessionExpired { .. } => "session_expired",
            Self::BootstrapExchanged => "bootstrap_exchanged",
            Self::BootstrapFailed => "bootstrap_failed",
            Self::BootstrapLocked => "bootstrap_locked",
            Self::OwnerSetupCodeIssued => "owner_setup_code_issued",
            Self::PairingCodeIssued { .. } => "pairing_code_issued",
            Self::EnrollmentFailed { .. } => "enrollment_failed",
            Self::EnrollmentLockedOut => "enrollment_locked_out",
            Self::PasskeyRegistered { .. } => "passkey_registered",
            Self::PasskeyRemoved { .. } => "passkey_removed",
            Self::PasskeySignInFailed { .. } => "passkey_sign_in_failed",
            Self::PasskeyCounterRegression { .. } => "passkey_counter_regression",
            Self::RecoveryCodesGenerated => "recovery_codes_generated",
            Self::RecoveryCodeUsed => "recovery_code_used",
            Self::RecoverySignInFailed => "recovery_sign_in_failed",
            Self::HostConfigChanged { .. } => "host_config_changed",
            Self::HostRejected { .. } => "host_rejected",
            Self::OriginRejected { .. } => "origin_rejected",
            Self::CsrfFailed => "csrf_failed",
            Self::RateLimited { .. } => "rate_limited",
            Self::SecretStoreRefused { .. } => "secret_store_refused",
            Self::DatabaseKeyRejected => "database_key_rejected",
            Self::AccountAdded { .. } => "account_added",
            Self::AccountRemoved { .. } => "account_removed",
            Self::AccountReauthorized { .. } => "account_reauthorized",
            Self::BackupCreated => "backup_created",
        }
    }

    /// The session the event is about, for the `session_id` column.
    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            Self::SessionCreated { session_id, .. }
            | Self::SessionRevoked { session_id }
            | Self::SessionExpired { session_id } => Some(session_id),
            Self::SessionRotated { new, .. } => Some(new),
            Self::PairingCodeIssued { by } => Some(by),
            Self::SessionsRevokedAll { kept, .. } => kept.as_ref(),
            _ => None,
        }
    }

    /// The account the event is about, for the `account_id` column.
    pub fn account_id(&self) -> Option<&AccountId> {
        match self {
            Self::AccountAdded { account_id }
            | Self::AccountRemoved { account_id }
            | Self::AccountReauthorized { account_id } => Some(account_id),
            _ => None,
        }
    }

    /// The `detail_json` column (`{}` when there is nothing to add).
    pub fn detail(&self) -> Value {
        let mut m = Map::new();
        match self {
            Self::SessionCreated { method, .. } => {
                m.insert("method".into(), method.as_str().into());
            }
            Self::SessionRotated { old, .. } => {
                m.insert("previousSessionId".into(), old.as_str().into());
            }
            Self::SessionsRevokedAll { count, .. } => {
                m.insert("count".into(), (*count).into());
            }
            Self::EnrollmentFailed { reason }
            | Self::PasskeySignInFailed { reason }
            | Self::HostRejected { reason }
            | Self::OriginRejected { reason }
            | Self::SecretStoreRefused { reason } => {
                m.insert("reason".into(), (*reason).into());
            }
            Self::RateLimited { route } => {
                m.insert("route".into(), (*route).into());
            }
            Self::PasskeyRegistered { passkey_id }
            | Self::PasskeyRemoved { passkey_id }
            | Self::PasskeyCounterRegression { passkey_id } => {
                m.insert("passkeyId".into(), passkey_id.as_str().into());
            }
            Self::HostConfigChanged {
                passkeys_invalidated,
            } => {
                m.insert("passkeysInvalidated".into(), (*passkeys_invalidated).into());
            }
            _ => {}
        }
        Value::Object(m)
    }
}
