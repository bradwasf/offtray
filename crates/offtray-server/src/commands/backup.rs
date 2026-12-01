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
            say(&format!(
                "Backup written to {} (encrypted): {} files, {} bytes, {} attachment blobs.\nIt opens only with this installation's keys: keep a copy of the keys apart from the backup.",
                show(&out),
                r.files.len(),
                r.bytes,
                r.blob_count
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
