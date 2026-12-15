//! `offtray-server backup --out PATH [--recipient PUBLIC_KEY_FILE]`.
//!
//! Without a recipient, PATH is a new or empty directory that receives the
//! snapshot, its blob files and the authenticated manifest (see
//! `offtray_storage::backup`). With one, PATH is a new file: the same backup
//! packed into one archive and encrypted to the recipient key as a chunked
//! AEAD stream (`offtray_security::crypto::recipient_stream`). The snapshot
//! is staged in a private directory next to PATH and removed afterwards.

use std::fs;
use std::io::{BufWriter, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use offtray_contracts::provider::{Clock, SystemClock};
use offtray_security::crypto::recipient_stream::RecipientStreamWriter;
use offtray_security::redact::SecurityEvent;
use offtray_storage::backup::BackupManifest;
use offtray_storage::{BackupError, Store};

use super::backup_key::{fingerprint_text, read_recipient_public_key};
use super::{Failure, blocking, load_config, load_keys, open_store, show};
use crate::auth::Auth;
use crate::cli::Locate;
use crate::console::say;

/// What a finished backup holds.
#[derive(Debug, Clone)]
pub struct Written {
    pub path: PathBuf,
    pub manifest: BackupManifest,
    /// Bytes written at `path` (the archive, or the data files).
    pub bytes: u64,
    pub encrypted_to: Option<String>,
}

/// A name that is not in use yet, next to `path`.
fn sibling(path: &Path, tag: &str) -> Result<PathBuf, Failure> {
    let parent = path
        .parent()
        .ok_or_else(|| Failure::new("The output path has no parent directory."))?;
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let rnd = offtray_security::tokens::random_id()
        .map_err(|_| Failure::new("The random number generator failed."))?;
    Ok(parent.join(format!(".{name}.{tag}-{rnd}")))
}

fn fsync_dir(dir: &Path) {
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Publish scheduled directories only after the snapshot and both manifest
/// files are durable. A crash leaves a hidden sibling that the scheduler
/// ignores. Recipient archives already use a temporary file and hard link.
pub(super) async fn write_scheduled_backup(
    store: &Store,
    out: &Path,
    recipient: Option<Vec<u8>>,
) -> Result<Written, Failure> {
    if recipient.is_some() {
        return write_backup(store, out, recipient).await;
    }
    let staging = sibling(out, "staging")?;
    let result = write_backup(store, &staging, None).await;
    let destination = out.to_owned();
    blocking(move || {
        let published = result.and_then(|mut written| {
            if destination.try_exists().unwrap_or(true) {
                return Err(Failure::new("Scheduled backup destination already exists."));
            }
            fs::rename(&staging, &destination)
                .map_err(|_| Failure::new("Could not publish the scheduled backup."))?;
            if let Some(parent) = destination.parent() {
                fsync_dir(parent);
            }
            written.path = destination;
            Ok(written)
        });
        if published.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        published
    })
    .await?
}

/// Writes a backup of `store` to `out` (see the module documentation).
/// Used by the `backup` command and by scheduled backups.
pub async fn write_backup(
    store: &Store,
    out: &Path,
    recipient: Option<Vec<u8>>,
) -> Result<Written, Failure> {
    let Some(recipient) = recipient else {
        let report = store.backup(out).await.map_err(|e| {
            Failure::new(format!(
                "The backup failed ({}). The directory must be new or empty.",
                e.code()
            ))
        })?;
        return Ok(Written {
            path: out.to_path_buf(),
            manifest: report.manifest,
            bytes: report.bytes,
            encrypted_to: None,
        });
    };
    if out.exists() {
        return Err(Failure::new(format!(
            "{} already exists. An encrypted backup is written to a new file.",
            show(out)
        )));
    }
    let staging = sibling(out, "staging")?;
    let partial = sibling(out, "partial")?;
    let report = match store.backup(&staging).await {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(Failure::new(format!("The backup failed ({}).", e.code())));
        }
    };
    let fingerprint = fingerprint_text(&recipient);
    let (st, pa, dst, manifest) = (
        staging.clone(),
        partial.clone(),
        out.to_path_buf(),
        report.manifest.clone(),
    );
    let packed = blocking(move || -> Result<u64, Failure> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&pa)
            .map_err(|e| Failure::new(format!("Could not create {}: {e}.", show(&pa))))?;
        let mut w =
            RecipientStreamWriter::new(BufWriter::with_capacity(256 * 1024, file), &recipient)
                .map_err(|_| Failure::new("The backup could not be encrypted."))?;
        offtray_storage::backup::pack(&st, &manifest, &mut w)
            .map_err(|e| Failure::new(format!("The backup could not be packed: {e}.")))?;
        let mut buffered = w
            .finish()
            .map_err(|e| Failure::new(format!("The backup could not be written: {e}.")))?;
        buffered
            .flush()
            .map_err(|e| Failure::new(format!("The backup could not be written: {e}.")))?;
        let file = buffered
            .into_inner()
            .map_err(|_| Failure::new("The backup could not be written."))?;
        file.sync_all()
            .map_err(|e| Failure::new(format!("The backup could not be written: {e}.")))?;
        let size = file.metadata().map_or(0, |m| m.len());
        drop(file);
        // A hard link never replaces an existing file (unlike rename).
        fs::hard_link(&pa, &dst)
            .map_err(|e| Failure::new(format!("Could not create {}: {e}.", show(&dst))))?;
        let _ = fs::remove_file(&pa);
        if let Some(parent) = dst.parent() {
            fsync_dir(parent);
        }
        Ok(size)
    })
    .await
    .and_then(|r| r);
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_file(&partial);
    let bytes = packed?;
    Ok(Written {
        path: out.to_path_buf(),
        manifest: report.manifest,
        bytes,
        encrypted_to: Some(fingerprint),
    })
}

pub async fn backup(
    locate: Locate,
    out: PathBuf,
    recipient: Option<PathBuf>,
) -> Result<(), Failure> {
    let out =
        crate::config::absolute(&out).map_err(|_| Failure::new("The --out path is not usable."))?;
    let (config, _) = load_config(&locate)?;
    if out.starts_with(&config.data_dir) {
        return Err(Failure::new(
            "The backup must be written outside the data directory.",
        ));
    }
    let recipient = match recipient {
        Some(p) => {
            let p = crate::config::absolute(&p)
                .map_err(|_| Failure::new("The --recipient path is not usable."))?;
            Some(blocking(move || read_recipient_public_key(&p)).await??)
        }
        None => None,
    };
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let cfg = config.clone();
    let keys = blocking(move || load_keys(&cfg)).await??;
    let store = open_store(&config, &keys, Arc::clone(&clock)).await?;
    let result = write_backup(&store, &out, recipient).await;
    if result.is_ok()
        && let Ok(auth) = Auth::new(store.clone(), clock, crate::startup::user_handle(&keys))
    {
        auth.record(SecurityEvent::BackupCreated).await;
    }
    let _ = store.close().await;
    let written = result?;
    say(&backup_summary(&written, &config));
    Ok(())
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the backup holds and, as clearly, what it does not.
fn backup_summary(w: &Written, config: &crate::config::Config) -> String {
    let secrets = match config.keys.source {
        crate::config::KeySource::Files => format!(
            "the provider credentials ({} in the data directory, encrypted with {} from the key directory)",
            crate::config::SECRET_STORE_FILE,
            crate::config::SECRET_STORE_KEY_FILE
        ),
        crate::config::KeySource::Keychain => {
            "the provider credentials (kept in the macOS Keychain)".to_owned()
        }
    };
    let blobs = plural(
        w.manifest.blob_count() as u64,
        "attachment blob",
        "attachment blobs",
    );
    let head = match &w.encrypted_to {
        None => format!(
            "Backup written to {} (encrypted with the installation keys): {}, {}, {}, schema {}.",
            show(&w.path),
            plural(w.manifest.files.len() as u64, "file", "files"),
            plural(w.bytes, "byte", "bytes"),
            blobs,
            w.manifest.schema_version
        ),
        Some(fp) => format!(
            "Encrypted backup written to {}: {}, {} inside, schema {}.\n\
             Encrypted to the recipient key {fp} (X-Wing: hybrid ML-KEM-768 + X25519),\n\
             inside the installation-key encryption. Restoring needs that private key and\n\
             its passphrase AND the installation keys.",
            show(&w.path),
            plural(w.bytes, "byte", "bytes"),
            blobs,
            w.manifest.schema_version
        ),
    };
    let check = match &w.encrypted_to {
        None => format!(
            "Check it with `{} restore --from {} --dry-run`.",
            crate::meta::BINARY,
            show(&w.path)
        ),
        Some(_) => format!(
            "Check it (where the private key is) with `{} restore --from {} --private-key FILE --dry-run`.",
            crate::meta::BINARY,
            show(&w.path)
        ),
    };
    format!(
        "{head}\n\n\
         Included: the mail database (mail, drafts, settings, sign-in records), the\n\
         encrypted attachment and message files it references, and a manifest that\n\
         authenticates every file.\n\
         NOT included, back these up separately:\n\
         - the keys (database, blob, server secret and secret-store keys): the backup\n\
           opens only with them, and keeping them apart from the data is what protects it;\n\
         - {secrets}: after a restore, accounts need their passwords or OAuth sign-in again.\n\
         {check}"
    )
}

/// Maps a storage-level backup error for the operator.
pub fn backup_failure(e: &BackupError) -> Failure {
    Failure::new(format!("{e}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_pluralised() {
        assert_eq!(plural(1, "file", "files"), "1 file");
        assert_eq!(plural(2, "file", "files"), "2 files");
        assert_eq!(plural(0, "file", "files"), "0 files");
    }
}
