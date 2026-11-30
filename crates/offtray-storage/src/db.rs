//! Opening SQLCipher connections and verifying that encryption is really in
//! effect.
//!
//! Cipher configuration: SQLCipher 4 defaults, which are verified at open
//! rather than assumed: AES-256-CBC per page, HMAC-SHA512 per page, 4096-byte
//! pages, a random 16-byte salt per file, no plaintext header. The key is
//! passed as `PRAGMA key = "x'<64 hex>'"`, so the 32 random bytes are used as
//! the raw key and the PBKDF2 passphrase KDF is bypassed.

use std::fs::{self, File, OpenOptions as FsOpenOptions};
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::error::{Result, StorageError};
use crate::keys::Key256;

pub(crate) const MAIN_DB_FILE: &str = "mail.db";
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Encryption actually in effect, verified after open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionInfo {
    /// SQLCipher version, e.g. `4.20.0 community`.
    pub cipher_version: String,
    /// Crypto provider SQLCipher was built with (`commoncrypto` on Apple
    /// platforms, `openssl` elsewhere).
    pub provider: String,
    pub provider_version: String,
    /// Per-page authentication, always `HMAC_SHA512`.
    pub hmac_algorithm: String,
    pub page_size: u32,
}

/// Whether a connection is the single writer or a pooled reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Writer,
    Reader,
}

/// Create `dir` with mode 0700, or tighten an existing one.
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::metadata(dir)?;
    if !meta.is_dir() {
        return Err(StorageError::Validation(
            "data directory is not a directory",
        ));
    }
    if meta.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// First 16 bytes of a file, or `None` if it does not exist.
pub(crate) fn read_header(path: &Path) -> Result<Option<Vec<u8>>> {
    match File::open(path) {
        Ok(f) => {
            let mut buf = Vec::with_capacity(16);
            f.take(16).read_to_end(&mut buf)?;
            Ok(Some(buf))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// True when the file starts with the plaintext SQLite magic.
pub fn has_plaintext_sqlite_header(path: &Path) -> Result<bool> {
    Ok(read_header(path)?.is_some_and(|h| h.as_slice() == SQLITE_MAGIC))
}

/// Refuse a plaintext file; create the file 0600 if missing (SQLite then
/// gives `-wal`/`-shm` the same mode), or tighten modes of existing files.
pub(crate) fn prepare_db_file(path: &Path) -> Result<()> {
    if has_plaintext_sqlite_header(path)? {
        return Err(StorageError::PlaintextDatabase);
    }
    match FsOpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(f) => f.sync_all()?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        Err(e) => return Err(e.into()),
    }
    for suffix in ["-wal", "-shm"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        let p = Path::new(&p);
        if p.exists() {
            fs::set_permissions(p, fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

fn open_flags() -> OpenFlags {
    // No SQLITE_OPEN_CREATE (the file is pre-created 0600), no URI parsing.
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
}

fn is_not_a_database(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::NotADatabase)
}

/// Open and key one connection, then apply the connection settings.
pub(crate) fn open_connection(
    path: &Path,
    key: &Key256,
    role: Role,
    busy_timeout: Duration,
    cache_kib: u32,
) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, open_flags()).map_err(StorageError::from)?;
    {
        let literal = key.sqlcipher_literal();
        conn.pragma_update(None, "key", literal.as_str())
            .map_err(StorageError::Sqlite)?;
    }
    // The first read decrypts page 1: a wrong key fails here.
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(_) => {}
        Err(e) if is_not_a_database(&e) => return Err(StorageError::WrongKey),
        Err(e) => return Err(e.into()),
    }
    conn.busy_timeout(busy_timeout)?;
    if role == Role::Writer {
        let mode: String =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StorageError::EncryptionNotActive(
                "database could not enter WAL mode",
            ));
        }
    }
    // FULL: every commit is fsynced (WAL). fullfsync: on Apple platforms use
    // F_FULLFSYNC so the commit reaches stable storage, not just the drive
    // cache. A committed `sending` outbox state must survive power loss.
    conn.execute_batch(
        "PRAGMA synchronous = FULL;
         PRAGMA fullfsync = ON;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA secure_delete = ON;
         PRAGMA trusted_schema = OFF;
         PRAGMA cell_size_check = ON;
         PRAGMA journal_size_limit = 33554432;",
    )?;
    // Negative cache_size is in KiB; an integer from code, not input.
    conn.pragma_update(None, "cache_size", -i64::from(cache_kib))?;
    match role {
        Role::Writer => conn.set_prepared_statement_cache_capacity(128),
        Role::Reader => {
            conn.execute_batch("PRAGMA query_only = ON;")?;
            conn.set_prepared_statement_cache_capacity(64);
        }
    }
    Ok(conn)
}

fn pragma_text(conn: &Connection, name: &str) -> Result<String> {
    let mut out = None;
    conn.pragma_query(None, name, |row| {
        if out.is_none() {
            out = Some(row.get::<_, String>(0)?);
        }
        Ok(())
    })?;
    Ok(out.unwrap_or_default())
}

/// Verify on the writer connection (after the first write and a checkpoint)
/// that the file really is encrypted.
pub(crate) fn verify_encryption(conn: &Connection, path: &Path) -> Result<EncryptionInfo> {
    let cipher_version = pragma_text(conn, "cipher_version")?;
    if cipher_version.is_empty() {
        return Err(StorageError::EncryptionNotActive(
            "SQLCipher is not compiled in",
        ));
    }
    if pragma_text(conn, "cipher_use_hmac")? != "1" {
        return Err(StorageError::EncryptionNotActive("page HMAC is disabled"));
    }
    let hmac_algorithm = pragma_text(conn, "cipher_hmac_algorithm")?;
    if hmac_algorithm != "HMAC_SHA512" {
        return Err(StorageError::EncryptionNotActive(
            "unexpected page HMAC algorithm",
        ));
    }
    if pragma_text(conn, "cipher_plaintext_header_size")? != "0" {
        return Err(StorageError::EncryptionNotActive(
            "plaintext header configured",
        ));
    }
    let page_size: u32 = pragma_text(conn, "cipher_page_size")?.parse().unwrap_or(0);
    if page_size != 4096 {
        return Err(StorageError::EncryptionNotActive(
            "unexpected cipher page size",
        ));
    }
    let provider = pragma_text(conn, "cipher_provider")?;
    if provider.is_empty() {
        return Err(StorageError::EncryptionNotActive("no crypto provider"));
    }
    let provider_version = pragma_text(conn, "cipher_provider_version")?;

    let header = read_header(path)?.unwrap_or_default();
    if header.len() < 16 {
        return Err(StorageError::EncryptionNotActive("database file is empty"));
    }
    if header.as_slice() == SQLITE_MAGIC {
        return Err(StorageError::EncryptionNotActive(
            "database file is plaintext",
        ));
    }
    // An unkeyed connection must not be able to read the schema.
    let probe = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    match probe.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(_) => {
            return Err(StorageError::EncryptionNotActive(
                "file is readable without the key",
            ));
        }
        Err(e) if is_not_a_database(&e) => {}
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseCorrupt) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(EncryptionInfo {
        cipher_version,
        provider,
        provider_version,
        hmac_algorithm,
        page_size,
    })
}

/// Tighten the mode of every file SQLite created beside `path`.
pub(crate) fn tighten_sidecars(path: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        let p = Path::new(&p);
        if let Ok(meta) = fs::metadata(p)
            && meta.permissions().mode() & 0o777 != 0o600
        {
            fs::set_permissions(p, fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}
