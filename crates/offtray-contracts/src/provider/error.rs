use std::fmt;
use std::time::Duration;

use crate::errors::ErrorCategory;

/// Failure of a provider operation.
///
/// `category` drives the engine's retry policy (see [`ErrorCategory`]).
/// `message` is display-safe (shown to the owner); `diagnostic` is a short,
/// redacted, log-safe detail such as an HTTP status or IMAP response code.
/// Neither ever contains mail content, addresses, filenames or credentials.
/// There is deliberately no `source` chain: wrapped library errors routinely
/// quote protocol responses, and those must not reach logs.
///
/// **Cancellation** is reported with [`ProviderError::cancelled`], which sets
/// a dedicated marker. The engine must test [`ProviderError::is_cancelled`]
/// before looking at the category: a cancelled call is neither a failure nor
/// a reason to back off. Its category is `transient` so that code which only
/// looks at categories still treats it as safe to retry.
#[derive(Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub category: ErrorCategory,
    /// Display-safe description.
    pub message: String,
    /// Provider-requested delay before retrying, when known.
    pub retry_after: Option<Duration>,
    /// Short redacted diagnostic (status code, protocol response code). Never content.
    pub diagnostic: Option<String>,
    cancelled: bool,
}

impl fmt::Debug for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("ProviderError");
        s.field("category", &self.category)
            .field("message", &self.message);
        if let Some(d) = &self.retry_after {
            s.field("retry_after", d);
        }
        if let Some(d) = &self.diagnostic {
            s.field("diagnostic", d);
        }
        if self.cancelled {
            s.field("cancelled", &true);
        }
        s.finish()
    }
}

macro_rules! category_constructors {
    ($($(#[$meta:meta])* $fn_name:ident => $category:ident;)*) => {
        $(
            $(#[$meta])*
            pub fn $fn_name(message: impl Into<String>) -> Self {
                Self::new(ErrorCategory::$category, message)
            }
        )*
    };
}

impl ProviderError {
    pub fn new(category: ErrorCategory, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
            retry_after: None,
            diagnostic: None,
            cancelled: false,
        }
    }

    category_constructors! {
        /// Credentials expired or revoked; the owner must reauthorize.
        auth => Auth;
        /// Network or server hiccup; retried with backoff.
        transient => Transient;
        /// Incremental state is stale; the engine restarts with no cursor and reconciles.
        invalid_cursor => InvalidCursor;
        /// Provider state moved; reconcile.
        conflict => Conflict;
        /// The object is gone; reconcile.
        not_found => NotFound;
        /// Missing capability. Never substitute a destructive fallback.
        unsupported => Unsupported;
        /// Certificate or negotiation failure. Never downgrade.
        tls => Tls;
        /// The provider may or may not have applied the operation.
        ambiguous => Ambiguous;
        /// Will not succeed on retry.
        permanent => Permanent;
    }

    /// Provider quota reached; honour `retry_after` when known.
    pub fn rate_limited(message: impl Into<String>, retry_after: Option<Duration>) -> Self {
        let mut e = Self::new(ErrorCategory::RateLimited, message);
        e.retry_after = retry_after;
        e
    }

    /// The call was cancelled through its `CancellationToken`.
    pub fn cancelled() -> Self {
        let mut e = Self::new(ErrorCategory::Transient, "The operation was cancelled.");
        e.cancelled = true;
        e
    }

    /// A call made before `connect()` succeeded (category `transient`).
    pub fn not_connected() -> Self {
        Self::transient("The provider connection is not established.")
    }

    #[must_use]
    pub fn with_retry_after(mut self, retry_after: Duration) -> Self {
        self.retry_after = Some(retry_after);
        self
    }

    #[must_use]
    pub fn with_diagnostic(mut self, diagnostic: impl Into<String>) -> Self {
        self.diagnostic = Some(diagnostic.into());
        self
    }

    /// True when this error reports cancellation, not a failure.
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}
