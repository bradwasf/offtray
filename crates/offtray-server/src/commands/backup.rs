//! `offtray-server backup --out DIR`.

use std::path::PathBuf;
use std::sync::Arc;

use offtray_contracts::provider::{Clock, SystemClock};
use offtray_security::redact::SecurityEvent;

use super::{Failure, blocking, load_config, load_keys, open_store, show};
use crate::auth::Auth;
use crate::cli::Locate;
use crate::console::say;

pub async fn backup(locate: Locate, out: PathBuf) -> Result<(), Failure> {
    let out =
        crate::config::absolute(&out).map_err(|_| Failure::new("The --out path is not usable."))?;
    let (config, _) = load_config(&locate)?;
    if out.starts_with(&config.data_dir) {
        return Err(Failure::new(
            "The backup directory must be outside the data directory.",
        ));
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let cfg = config.clone();
    let keys = blocking(move || load_keys(&cfg)).await??;
    let store = open_store(&config, &keys, Arc::clone(&clock)).await?;
    let report = store.backup(&out).await;
    let result = match report {
        Ok(r) => {
            if let Ok(auth) = Auth::new(store.clone(), clock, crate::startup::user_handle(&keys)) {
                auth.record(SecurityEvent::BackupCreated).await;
            }
            say(&backup_summary(
                &show(&out),
                r.files.len(),
                r.bytes,
                r.blob_count,
                &config,
            ));
            Ok(())
        }
        Err(e) => Err(Failure::new(format!(
            "The backup failed ({}). The directory must be new or empty.",
            e.code()
        ))),
    };
    let _ = store.close().await;
    result
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the backup holds and, as clearly, what it does not.
fn backup_summary(
    out: &str,
    files: usize,
    bytes: u64,
    blobs: u64,
    config: &crate::config::Config,
) -> String {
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
    format!(
        "Backup written to {out} (encrypted): {}, {}, {}.\n\n\
         Included: the mail database (mail, drafts, settings, sign-in records) and the\n\
         encrypted attachment and message files it references.\n\
         NOT included, back these up separately:\n\
         - the keys (database, blob, server secret and secret-store keys): the backup\n\
           opens only with them, and keeping them apart from the data is what protects it;\n\
         - {secrets}: without them, accounts need their passwords or OAuth sign-in again.\n\
         Check a backup with `{} doctor --backup {out}`.",
        plural(files, "file", "files"),
        plural(
            usize::try_from(bytes).unwrap_or(usize::MAX),
            "byte",
            "bytes"
        ),
        plural(
            usize::try_from(blobs).unwrap_or(usize::MAX),
            "attachment blob",
            "attachment blobs"
        ),
        crate::meta::BINARY
    )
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
