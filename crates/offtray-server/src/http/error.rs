//! Uniform API error responses.
//!
//! Every non-2xx API response is an `ApiError` body with the request id.
//! Messages are fixed, display-safe strings: they never echo request values,
//! storage details or provider output.

use std::borrow::Cow;

use axum::response::{IntoResponse, Response};
use http::{HeaderValue, StatusCode, header};
use offtray_contracts::errors::ErrorDetail;
use offtray_contracts::{ApiError, ApiErrorCode, ValidationErrors};
use offtray_engine::EngineError;
use offtray_storage::StorageError;

/// A failed request, before it becomes a response.
#[derive(Debug, Clone)]
pub struct ApiFailure {
    pub code: ApiErrorCode,
    pub message: Cow<'static, str>,
    pub details: Option<Vec<ErrorDetail>>,
    pub retry_after_seconds: Option<u64>,
}

impl ApiFailure {
    pub fn new(code: ApiErrorCode, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
            retry_after_seconds: None,
        }
    }

    pub fn not_found() -> Self {
        Self::new(ApiErrorCode::NotFound, "Not found.")
    }

    pub fn no_route() -> Self {
        Self::new(ApiErrorCode::NotFound, "There is no such API route.")
    }

    pub fn unauthenticated() -> Self {
        Self::new(ApiErrorCode::Unauthenticated, "Sign in to continue.")
    }

    pub fn internal() -> Self {
        Self::new(
            ApiErrorCode::Internal,
            "Something went wrong on the server. Nothing was shown or changed.",
        )
    }

    pub fn unavailable(message: &'static str) -> Self {
        Self::new(ApiErrorCode::Unavailable, message)
    }

    pub fn payload_too_large() -> Self {
        Self::new(ApiErrorCode::PayloadTooLarge, "The request is too large.")
    }

    pub fn rate_limited(retry_after_seconds: u64) -> Self {
        let mut f = Self::new(
            ApiErrorCode::RateLimited,
            "Too many requests. Wait a moment and try again.",
        );
        f.retry_after_seconds = Some(retry_after_seconds.max(1));
        f
    }

    /// `validation_failed` with field-level details (never the values).
    pub fn validation(errors: ValidationErrors) -> Self {
        let mut f = Self::new(ApiErrorCode::ValidationFailed, "The request is invalid.");
        f.details = Some(errors.into_details());
        f
    }

    /// `validation_failed` with one detail.
    pub fn invalid(path: impl Into<String>, message: &'static str) -> Self {
        Self::validation(ValidationErrors::single(path, message))
    }

    /// The response for this failure.
    pub fn respond(self, request_id: &str) -> Response {
        let status = StatusCode::from_u16(self.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut body = ApiError::new(self.code, self.message, request_id);
        body.error.details = self.details;
        body.error.retry_after_seconds = self.retry_after_seconds;
        let mut response = super::json_response(status, &body);
        if let Some(secs) = self.retry_after_seconds
            && let Ok(v) = HeaderValue::from_str(&secs.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, v);
        }
        response
    }
}

impl From<ValidationErrors> for ApiFailure {
    fn from(errors: ValidationErrors) -> Self {
        Self::validation(errors)
    }
}

impl From<EngineError> for ApiFailure {
    /// Engine messages are display-safe by contract. A draft conflict
    /// carries only the code and message; the client refetches the draft.
    fn from(e: EngineError) -> Self {
        if e.code == ApiErrorCode::Internal {
            tracing::warn!(category = "engine", "engine reported an internal error");
            return Self::internal();
        }
        Self {
            code: e.code,
            message: Cow::Owned(e.message),
            details: None,
            retry_after_seconds: e.retry_after_seconds.map(|s| s.max(1)),
        }
    }
}

impl From<StorageError> for ApiFailure {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::NotFound(_) => Self::not_found(),
            StorageError::InvalidCursor => Self::invalid("cursor", "is not a valid cursor"),
            StorageError::Validation(_) => {
                Self::new(ApiErrorCode::ValidationFailed, "The request is invalid.")
            }
            StorageError::IdempotencyConflict => Self::new(
                ApiErrorCode::Conflict,
                "This operation id was already used for a different request.",
            ),
            // A taken folder name, a duplicate rule, a limit reached (ADR 0025).
            StorageError::Conflict(message) => Self::new(ApiErrorCode::Conflict, message),
            StorageError::Closed => Self::unavailable("The server is shutting down."),
            other => {
                tracing::error!(storage = other.code(), "storage operation failed");
                Self::internal()
            }
        }
    }
}

impl From<offtray_security::sessions::SessionError> for ApiFailure {
    fn from(e: offtray_security::sessions::SessionError) -> Self {
        use offtray_security::sessions::SessionError;
        if matches!(e, SessionError::InvalidDeviceName) {
            Self::invalid("deviceName", "must contain 1-64 visible characters")
        } else {
            tracing::error!(category = "sessions", "session store failed");
            Self::internal()
        }
    }
}

impl From<offtray_security::recovery::RecoveryError> for ApiFailure {
    fn from(_: offtray_security::recovery::RecoveryError) -> Self {
        tracing::error!(category = "recovery", "recovery code store failed");
        Self::internal()
    }
}

/// Lets handlers use `?` on anything that converts into a failure while
/// keeping the request id at the edge (see `dispatch`).
impl IntoResponse for ApiFailure {
    fn into_response(self) -> Response {
        self.respond("")
    }
}
