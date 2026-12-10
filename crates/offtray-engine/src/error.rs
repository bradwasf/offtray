//! Mapping of storage, provider and secret-store failures onto display-safe
//! [`EngineError`]s. Messages never carry mail content or provider output
//! beyond the provider's own display-safe message.

use offtray_contracts::ApiErrorCode;
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::ProviderError;
use offtray_contracts::validate::ValidationErrors;
use offtray_storage::StorageError;

use crate::api::EngineError;

pub(crate) type Result<T, E = EngineError> = std::result::Result<T, E>;

impl From<StorageError> for EngineError {
    fn from(e: StorageError) -> Self {
        storage_error(&e)
    }
}

pub(crate) fn storage_error(e: &StorageError) -> EngineError {
    let code = match e {
        StorageError::NotFound(_) => ApiErrorCode::NotFound,
        StorageError::Validation(_) | StorageError::InvalidCursor => ApiErrorCode::ValidationFailed,
        StorageError::IdempotencyConflict
        | StorageError::InvalidState(_)
        | StorageError::Conflict(_) => ApiErrorCode::Conflict,
        StorageError::BlobTooLarge { .. } => ApiErrorCode::PayloadTooLarge,
        StorageError::Closed => ApiErrorCode::Unavailable,
        _ => ApiErrorCode::Internal,
    };
    let message = match code {
        ApiErrorCode::Internal => {
            tracing::warn!(event = "storage_error", code = e.code(), "storage failure");
            "The local store failed.".to_owned()
        }
        ApiErrorCode::Unavailable => "The server is shutting down.".to_owned(),
        // Storage messages name entities and invariants only (no content).
        _ => capitalize(&e.to_string()),
    };
    EngineError::new(code, message)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => {
            let mut out: String = f.to_uppercase().collect();
            out.push_str(c.as_str());
            if !out.ends_with('.') {
                out.push('.');
            }
            out
        }
        None => String::new(),
    }
}

/// A provider failure reported to the API caller.
pub(crate) fn provider_error(e: &ProviderError) -> EngineError {
    if e.is_cancelled() {
        return EngineError::new(ApiErrorCode::Unavailable, "The operation was cancelled.");
    }
    let code = match e.category {
        ErrorCategory::RateLimited => ApiErrorCode::RateLimited,
        ErrorCategory::Unsupported => ApiErrorCode::Unsupported,
        ErrorCategory::NotFound => ApiErrorCode::NotFound,
        ErrorCategory::Conflict => ApiErrorCode::Conflict,
        _ => ApiErrorCode::ProviderError,
    };
    let mut out = EngineError::new(code, redact(&e.message));
    if e.category == ErrorCategory::RateLimited {
        out.retry_after_seconds = Some(e.retry_after.map_or(60, |d| d.as_secs().max(1)));
    }
    out
}

/// Provider messages are display-safe by contract; this is defence in depth
/// (credentials scrubbed, length capped) before they are stored or shown.
pub(crate) fn redact(message: &str) -> String {
    let scrubbed = offtray_security::redact::scrub_credentials(message);
    let mut out: String = scrubbed
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    if out.trim().is_empty() {
        "The provider reported an error.".clone_into(&mut out);
    }
    out
}

pub(crate) fn validation(errors: &ValidationErrors) -> EngineError {
    let detail = errors
        .clone()
        .into_details()
        .into_iter()
        .map(|d| d.path)
        .filter(|p| !p.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join(", ");
    if detail.is_empty() {
        EngineError::new(ApiErrorCode::ValidationFailed, "The request is invalid.")
    } else {
        EngineError::new(
            ApiErrorCode::ValidationFailed,
            format!("The request is invalid ({detail})."),
        )
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::new(ApiErrorCode::ValidationFailed, message)
}

pub(crate) fn not_found(what: &str) -> EngineError {
    EngineError::new(ApiErrorCode::NotFound, format!("{what} not found."))
}

pub(crate) fn conflict(message: impl Into<String>) -> EngineError {
    EngineError::new(ApiErrorCode::Conflict, message)
}

pub(crate) fn unsupported(message: impl Into<String>) -> EngineError {
    EngineError::new(ApiErrorCode::Unsupported, message)
}

pub(crate) fn unavailable(message: impl Into<String>) -> EngineError {
    EngineError::new(ApiErrorCode::Unavailable, message)
}

pub(crate) fn internal(message: impl Into<String>) -> EngineError {
    EngineError::new(ApiErrorCode::Internal, message)
}
