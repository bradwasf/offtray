//! Offtray's encrypted local store: the SQLCipher database (WAL, page HMAC,
//! raw 256-bit key), forward-only migrations, typed repositories, the FTS5
//! search index and an AES-256-GCM chunked blob store under a separate key.
//!
//! ```no_run
//! # async fn demo() -> Result<(), offtray_storage::StorageError> {
//! use offtray_storage::{OpenOptions, Store, StoreKeys};
//! let store = Store::open(OpenOptions::new("/path/to/data", StoreKeys::generate()?)).await?;
//! let status = store.storage_status(); // ServerStatus.storage
//! let counts = store.view_counts().await?;
//! store
//!     .transaction(|tx| {
//!         // synchronous repository calls, one atomic transaction
//!         tx.preferences().get()
//!     })
//!     .await?;
//! # Ok(()) }
//! ```
//!
//! See the crate README for the concurrency model, the encryption details
//! and the on-disk formats.

// "SQLCipher", "SQLite", "AWS-LC" and friends are names, not code.
#![allow(clippy::doc_markdown)]

// On Apple platforms SQLCipher uses CommonCrypto (Security.framework); no
// OpenSSL may be linked into the macOS build.
#[cfg(all(feature = "vendored-openssl", target_vendor = "apple"))]
compile_error!(
    "offtray-storage: the `vendored-openssl` feature is for static Linux builds only; \
     Apple targets use CommonCrypto"
);

mod adapter_state;
pub mod backup;
mod blobs;
mod db;
mod error;
mod keys;
mod migrations;
pub mod repos;
mod schema;
mod store;
mod tx;
mod util;

pub use adapter_state::StoreAdapterState;
pub use backup::{BackupError, BackupManifest, SnapshotInfo};
pub use blobs::{BlobId, BlobInfo, BlobKind, SEGMENT_BYTES};
pub use db::{EncryptionInfo, has_plaintext_sqlite_header};
pub use error::{Result, StorageError};
pub use keys::{Key256, StoreKeys};
pub use migrations::{MIGRATIONS, Migration, MigrationReport, SCHEMA_VERSION};
pub use repos::{Placement, Scope, placement_for_roles};
pub use store::{
    BackupReport, BlobReader, BlobWriter, CheckpointMode, CheckpointResult, DiskUsage, OpenOptions,
    SealedBlob, StorageInfo, Store, SweepReport,
};
pub use tx::{Rx, Tx};

/// File name of the main database inside the data directory.
pub const MAIN_DB_FILE: &str = db::MAIN_DB_FILE;
