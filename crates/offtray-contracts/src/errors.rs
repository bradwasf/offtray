//! API error body and the shared retry classification (`errors.ts`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::validate::{Validate, Validator};

/// Stable machine-readable API error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    Unauthenticated,
    Forbidden,
    NotFound,
    ValidationFailed,
    Conflict,
    PreconditionFailed,
    RateLimited,
    OriginRejected,
    CsrfFailed,
    PayloadTooLarge,
    Unsupported,
    ProviderError,
    Unavailable,
    Internal,
}

impl ApiErrorCode {
    pub const ALL: [Self; 14] = [
        Self::Unauthenticated,
        Self::Forbidden,
        Self::NotFound,
        Self::ValidationFailed,
        Self::Conflict,
        Self::PreconditionFailed,
        Self::RateLimited,
        Self::OriginRejected,
        Self::CsrfFailed,
        Self::PayloadTooLarge,
        Self::Unsupported,
        Self::ProviderError,
        Self::Unavailable,
        Self::Internal,
    ];

    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::ValidationFailed => "validation_failed",
            Self::Conflict => "conflict",
            Self::PreconditionFailed => "precondition_failed",
            Self::RateLimited => "rate_limited",
            Self::OriginRejected => "origin_rejected",
            Self::CsrfFailed => "csrf_failed",
            Self::PayloadTooLarge => "payload_too_large",
            Self::Unsupported => "unsupported",
            Self::ProviderError => "provider_error",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }

    /// The HTTP status the server sends with this code. This mapping is part
    /// of the contract:
    ///
    /// | code                  | status |
    /// | --------------------- | ------ |
    /// | `validation_failed`   | 400    |
    /// | `unauthenticated`     | 401    |
    /// | `forbidden`, `origin_rejected`, `csrf_failed` | 403 |
    /// | `not_found`           | 404    |
    /// | `conflict`            | 409 (e.g. draft revision mismatch) |
    /// | `precondition_failed` | 412    |
    /// | `payload_too_large`   | 413    |
    /// | `unsupported`         | 422: the request is well formed but the account or provider cannot perform it (a missing capability); 400 is reserved for malformed input |
    /// | `rate_limited`        | 429 (with `Retry-After` when `retryAfterSeconds` is set) |
    /// | `internal`            | 500    |
    /// | `provider_error`      | 502    |
    /// | `unavailable`         | 503    |
    pub const fn http_status(self) -> u16 {
        match self {
            Self::ValidationFailed => 400,
            Self::Unauthenticated => 401,
            Self::Forbidden | Self::OriginRejected | Self::CsrfFailed => 403,
            Self::NotFound => 404,
            Self::Conflict => 409,
            Self::PreconditionFailed => 412,
            Self::PayloadTooLarge => 413,
            Self::Unsupported => 422,
            Self::RateLimited => 429,
            Self::Internal => 500,
            Self::ProviderError => 502,
            Self::Unavailable => 503,
        }
    }
}

impl fmt::Display for ApiErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One field-level validation issue (or other structured, non-sensitive detail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorDetail {
    pub path: String,
    pub message: String,
}

/// The `error` member of [`ApiError`]. Messages are safe to display and never
/// contain mail content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiErrorBody {
    pub code: ApiErrorCode,
    pub message: String,
    pub request_id: String,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub details: Option<Vec<ErrorDetail>>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_after_seconds: Option<u64>,
}

/// Body of every non-2xx JSON response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiError {
    pub error: ApiErrorBody,
}

impl ApiError {
    pub fn new(
        code: ApiErrorCode,
        message: impl Into<String>,
        request_id: impl Into<String>,
    ) -> Self {
        Self {
            error: ApiErrorBody {
                code,
                message: message.into(),
                request_id: request_id.into(),
                details: None,
                retry_after_seconds: None,
            },
        }
    }

    /// A `validation_failed` error carrying field-level details.
    pub fn validation(
        errors: crate::validate::ValidationErrors,
        request_id: impl Into<String>,
    ) -> Self {
        let mut out = Self::new(
            ApiErrorCode::ValidationFailed,
            "The request is invalid.",
            request_id,
        );
        out.error.details = Some(errors.into_details());
        out
    }

    /// HTTP status for this error (see [`ApiErrorCode::http_status`]).
    pub const fn http_status(&self) -> u16 {
        self.error.code.http_status()
    }
}

impl Validate for ApiError {
    fn validate_into(&self, v: &mut Validator) {
        v.at("error", |v| {
            if let Some(secs) = self.error.retry_after_seconds {
                v.uint("retryAfterSeconds", secs, 0, u64::MAX);
            }
        });
    }
}

impl Validate for ErrorDetail {
    fn validate_into(&self, _: &mut Validator) {}
}

/// Retry classification shared by provider adapters and the sync/mutation engine.
///
/// - `auth`: credentials expired or revoked; stop and ask the owner to reauthorize.
/// - `transient`: network or server hiccup; retry with jittered exponential backoff.
/// - `rate_limited`: provider quota; honour the retry-after delay.
/// - `invalid_cursor`: incremental state is stale; run a safe full reconciliation.
/// - `conflict` / `not_found`: the provider state moved; reconcile, do not blindly retry.
/// - `unsupported`: the provider lacks the capability; never substitute a destructive fallback.
/// - `tls`: certificate or negotiation failure; never downgrade or retry in plaintext.
/// - `ambiguous`: the provider may or may not have applied the operation (e.g. SMTP timeout after DATA).
/// - `permanent`: will not succeed on retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Auth,
    Transient,
    RateLimited,
    InvalidCursor,
    Conflict,
    NotFound,
    Unsupported,
    Tls,
    Ambiguous,
    Permanent,
}

impl ErrorCategory {
    pub const ALL: [Self; 10] = [
        Self::Auth,
        Self::Transient,
        Self::RateLimited,
        Self::InvalidCursor,
        Self::Conflict,
        Self::NotFound,
        Self::Unsupported,
        Self::Tls,
        Self::Ambiguous,
        Self::Permanent,
    ];

    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Transient => "transient",
            Self::RateLimited => "rate_limited",
            Self::InvalidCursor => "invalid_cursor",
            Self::Conflict => "conflict",
            Self::NotFound => "not_found",
            Self::Unsupported => "unsupported",
            Self::Tls => "tls",
            Self::Ambiguous => "ambiguous",
            Self::Permanent => "permanent",
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

crate::no_bounds!(ApiErrorCode, ErrorCategory);
