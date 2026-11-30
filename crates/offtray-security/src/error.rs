//! The error type shared by every persistence trait of this crate.

/// Failure of a store implementation ([`crate::sessions::SessionStore`],
/// [`crate::codes::CodeStore`], [`crate::recovery::RecoveryStore`],
/// `PasskeyStore`). The message never contains stored values.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A uniqueness constraint was violated (duplicate id, token hash,
    /// code hash or credential id).
    #[error("record already exists")]
    Conflict,
    /// The backend failed (I/O, database, poisoned lock). The source is kept
    /// for diagnostics; it must not contain secret values.
    #[error("storage backend failed")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl StoreError {
    /// Wraps any backend error.
    pub fn backend(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Backend(Box::new(e))
    }

    /// A poisoned in-memory lock (a panic happened while it was held).
    pub(crate) fn poisoned() -> Self {
        Self::Backend("in-memory store lock poisoned".into())
    }
}
