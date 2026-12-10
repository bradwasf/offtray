//! The storage error type. Messages never contain mail content, keys or
//! paths of user data; they name the failing entity or invariant only.

use rusqlite::ErrorCode;

/// Every error returned by this crate.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorageError {
    /// The database key does not decrypt the file (or the file is not a
    /// database at all). The file is left untouched. IPC: `database_key_rejected`.
    #[error("the database could not be decrypted with this key")]
    WrongKey,
    /// An existing database file is plaintext SQLite. It is never opened.
    /// IPC: `database_key_rejected`.
    #[error("refusing to open a plaintext database")]
    PlaintextDatabase,
    /// Post-open verification found that encryption is not actually in effect.
    #[error("database encryption verification failed: {0}")]
    EncryptionNotActive(&'static str),
    /// The database was written by a newer build. IPC: `migration_failed`.
    #[error("database schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },
    /// A migration failed and was rolled back. IPC: `migration_failed`.
    #[error("migration {version} failed and was rolled back")]
    Migration {
        version: i64,
        #[source]
        source: Box<StorageError>,
    },
    /// The entity does not exist, or exists in a different account than the
    /// scope asked for.
    #[error("{0} not found")]
    NotFound(&'static str),
    /// Input violates a storage invariant (cross-account link, malformed value).
    #[error("invalid input: {0}")]
    Validation(&'static str),
    /// A state machine transition that is not allowed from the current state.
    #[error("invalid state: {0}")]
    InvalidState(&'static str),
    #[error("invalid pagination cursor")]
    InvalidCursor,
    /// The change conflicts with stored state (a taken name, a duplicate,
    /// a limit reached). The message is a display-safe sentence.
    #[error("{0}")]
    Conflict(&'static str),
    /// The same operation id was reused with a different request.
    #[error("operation id was already used for a different request")]
    IdempotencyConflict,
    /// A blob failed authentication (modified, truncated, reordered or
    /// swapped chunks), or its header is malformed.
    #[error("blob content failed its integrity check")]
    BlobIntegrity,
    /// A bounded read was asked for a blob larger than the bound.
    #[error("blob is larger than the allowed {limit} bytes")]
    BlobTooLarge { size: u64, limit: u64 },
    /// SQLite reported corruption: with SQLCipher this is what a failed page
    /// HMAC looks like.
    #[error("database corruption detected (page authentication failed)")]
    Corrupt(#[source] rusqlite::Error),
    #[error("database error")]
    Sqlite(#[source] rusqlite::Error),
    #[error("i/o error")]
    Io(#[from] std::io::Error),
    #[error("cryptographic operation failed")]
    Crypto,
    /// A blocking storage task panicked or was aborted.
    #[error("storage task failed")]
    Task,
    #[error("the store is closed")]
    Closed,
}

impl StorageError {
    /// Stable machine-readable code (for logs and IPC mapping).
    pub const fn code(&self) -> &'static str {
        match self {
            Self::WrongKey => "database_key_rejected",
            Self::PlaintextDatabase => "plaintext_database",
            Self::EncryptionNotActive(_) => "encryption_not_active",
            Self::SchemaTooNew { .. } => "schema_too_new",
            Self::Migration { .. } => "migration_failed",
            Self::NotFound(_) => "not_found",
            Self::Validation(_) => "validation_failed",
            Self::InvalidState(_) => "invalid_state",
            Self::InvalidCursor => "invalid_cursor",
            Self::Conflict(_) => "conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::BlobIntegrity => "blob_integrity",
            Self::BlobTooLarge { .. } => "blob_too_large",
            Self::Corrupt(_) => "corrupt",
            Self::Sqlite(_) => "sqlite",
            Self::Io(_) => "io",
            Self::Crypto => "crypto",
            Self::Task => "task_failed",
            Self::Closed => "closed",
        }
    }

    /// True for errors the desktop IPC reports as `database_key_rejected`.
    pub const fn is_key_rejected(&self) -> bool {
        matches!(self, Self::WrongKey | Self::PlaintextDatabase)
    }

    /// True for errors the desktop IPC reports as `migration_failed`.
    pub const fn is_migration_failure(&self) -> bool {
        matches!(self, Self::Migration { .. } | Self::SchemaTooNew { .. })
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Corrupt(e),
            _ => Self::Sqlite(e),
        }
    }
}

impl From<aws_lc_rs::error::Unspecified> for StorageError {
    fn from(_: aws_lc_rs::error::Unspecified) -> Self {
        Self::Crypto
    }
}

pub type Result<T, E = StorageError> = std::result::Result<T, E>;
