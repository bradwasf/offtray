//! `offtray-server doctor`: a redacted health report of an installation.
//! It prints paths, modes and outcomes, never key material or secrets.

use std::path::Path;
use std::sync::Arc;

use offtray_contracts::provider::{Clock, SystemClock};

use super::{Failure, blocking, load_config, load_keys, open_store, secret_store, show};
use crate::cli::Locate;
use crate::config::{self, KeySource};
use crate::console::say;

#[derive(Debug, Default)]
struct Report {
    lines: Vec<String>,
    problems: usize,
    warnings: usize,
}

impl Report {
    fn ok(&mut self, what: impl Into<String>) {
        self.lines.push(format!("  ok    {}", what.into()));
    }
    fn warn(&mut self, what: impl Into<String>) {
        self.warnings += 1;
        self.lines.push(format!("  warn  {}", what.into()));
    }
    fn fail(&mut self, what: impl Into<String>) {
        self.problems += 1;
        self.lines.push(format!("  FAIL  {}", what.into()));
    }
}

/// No permission bits for group or others.
#[allow(clippy::verbose_bit_mask)] // the mask reads as the permission it is
const fn owner_only(mode: u32) -> bool {
    mode & 0o077 == 0
}

fn check_mode(r: &mut Report, path: &Path, want: u32, label: &str) {
    match config::mode(path) {
        Ok(m) if owner_only(m) && m & want == want => {
            r.ok(format!("{label} {} is {m:04o}", show(path)));
        }
        Ok(m) => r.fail(format!(
            "{label} {} is {m:04o}; it must be {want:04o} (chmod {want:o} {})",
            show(path),
            show(path)
        )),
        Err(_) => r.fail(format!("{label} {} is missing", show(path))),
    }
}

/// Checks a backup directory without changing it: the database is copied to
/// a private temporary directory before it is opened.
async fn check_backup(
    r: &mut Report,
    dir: &Path,
    config: &config::Config,
    keys: &offtray_security::keys::KeyMaterial,
) {
    check_mode(r, dir, 0o700, "backup directory");
    let db = dir.join(offtray_storage::MAIN_DB_FILE);
    match offtray_storage::has_plaintext_sqlite_header(&db) {
        Ok(true) => {
            r.fail("the backup database is NOT encrypted");
            return;
        }
        Ok(false) => r.ok("the backup database has no plaintext header"),
        Err(_) => {
            r.fail(format!(
                "{} is not a backup (no {})",
                show(dir),
                offtray_storage::MAIN_DB_FILE
            ));
            return;
        }
    }
    match offtray_storage::Key256::from_bytes(keys.database_key.expose()) {
        Ok(key) => {
            let d = dir.to_path_buf();
            let checked = super::blocking(move || {
                offtray_storage::backup::read_manifest(&d, &key)
                    .and_then(|m| offtray_storage::backup::check_in_place(&d, &m, false))
            })
            .await;
            match checked {
                Ok(Ok(c)) => r.ok(format!(
                    "the backup manifest verifies with this installation's keys; {} file(s), {} bytes match it",
                    c.files, c.bytes
                )),
                Ok(Err(e)) => r.fail(format!("backup: {e}")),
                Err(e) => r.fail(format!("backup: {}", e.0)),
            }
        }
        Err(_) => r.fail("backup: the database key is unusable"),
    }
    let scratch = match tempfile_dir() {
        Ok(d) => d,
        Err(e) => {
            r.fail(format!(
                "backup: no temporary directory to check it in ({e})"
            ));
            return;
        }
    };
    if let Err(e) = std::fs::copy(&db, scratch.join(offtray_storage::MAIN_DB_FILE)) {
        r.fail(format!("backup: the database cannot be read ({e})"));
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    let mut copy = config.clone();
    copy.data_dir.clone_from(&scratch);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    match open_store(&copy, keys, clock).await {
        Err(e) => r.fail(format!("backup database: {}", e.0)),
        Ok(store) => {
            r.ok("the backup opens with this installation's keys");
            match store.integrity_check().await {
                Ok(p) if p.is_empty() => r.ok("backup integrity check passed"),
                Ok(p) => r.fail(format!(
                    "backup integrity check reported {} problem(s)",
                    p.len()
                )),
                Err(e) => r.fail(format!("backup integrity check failed ({})", e.code())),
            }
            match store.read(|rx| rx.blobs().usage(None)).await {
                Ok(u) => {
                    let files = count_files(&dir.join("blobs"));
                    if files >= u.count {
                        r.ok(format!(
                            "{} attachment file(s) present for {} registered",
                            files, u.count
                        ));
                    } else {
                        r.fail(format!(
                            "{} attachment file(s) present but {} registered",
                            files, u.count
                        ));
                    }
                }
                Err(e) => r.fail(format!(
                    "backup: attachments cannot be listed ({})",
                    e.code()
                )),
            }
            let _ = store.close().await;
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    r.warn(
        "a backup holds neither the keys nor the provider credentials: keep those backed up separately",
    );
}

fn count_files(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => count_files(&e.path()),
            Ok(t) if t.is_file() => 1,
            _ => 0,
        })
        .sum()
}

/// A new private (0700) directory under the system temporary directory.
fn tempfile_dir() -> std::io::Result<std::path::PathBuf> {
    let name = format!(
        "offtray-doctor-{}",
        offtray_security::tokens::random_id().map_err(|_| std::io::Error::other("random"))?
    );
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

#[allow(clippy::too_many_lines)] // one linear checklist
pub async fn doctor(locate: Locate, backup: Option<std::path::PathBuf>) -> Result<(), Failure> {
    let mut r = Report::default();
    let (config, path) = load_config(&locate)?;
    r.ok(format!("configuration {} parses", show(&path)));
    check_mode(&mut r, &path, 0o600, "configuration");
    check_mode(&mut r, &config.data_dir, 0o700, "data directory");

    match config.keys.source {
        KeySource::Files => {
            if let Some(dir) = &config.keys.key_dir {
                check_mode(&mut r, dir, 0o700, "key directory");
                for name in [
                    offtray_security::keys::DATABASE_KEY_FILE,
                    offtray_security::keys::BLOB_KEY_FILE,
                    offtray_security::keys::SERVER_SECRET_FILE,
                    config::SECRET_STORE_KEY_FILE,
                ] {
                    check_mode(&mut r, &dir.join(name), 0o600, "key file");
                }
            }
        }
        KeySource::Keychain => r.ok(format!(
            "keys are kept in the login keychain (service {})",
            config.keychain_service()
        )),
    }

    let db = config.data_dir.join(offtray_storage::MAIN_DB_FILE);
    match offtray_storage::has_plaintext_sqlite_header(&db) {
        Ok(true) => r.fail("the database file is NOT encrypted (plaintext SQLite header)"),
        Ok(false) => r.ok("the database file has no plaintext header"),
        Err(_) => r.warn("the database file does not exist yet (it is created at first run)"),
    }

    let cfg = config.clone();
    match blocking(move || load_keys(&cfg)).await? {
        Err(e) => r.fail(format!("keys: {}", e.0)),
        Ok(keys) => {
            r.ok("the keys are available");
            if let Some(dir) = &backup {
                check_backup(&mut r, dir, &config, &keys).await;
            }
            let clock: Arc<dyn Clock> = Arc::new(SystemClock);
            match open_store(&config, &keys, clock).await {
                Err(e) => r.fail(format!("database: {}", e.0)),
                Ok(store) => {
                    let info = store.info().clone();
                    if info.encrypted {
                        r.ok(format!(
                            "database opens and is encrypted ({}, {}, {} HMAC, schema {})",
                            info.encryption.cipher_version,
                            info.encryption.provider,
                            info.encryption.hmac_algorithm,
                            info.schema_version
                        ));
                    } else {
                        r.fail("database is not encrypted");
                    }
                    match store.integrity_check().await {
                        Ok(problems) if problems.is_empty() => {
                            r.ok("database integrity check passed");
                        }
                        Ok(problems) => r.fail(format!(
                            "database integrity check reported {} problem(s)",
                            problems.len()
                        )),
                        Err(e) => r.fail(format!("database integrity check failed ({})", e.code())),
                    }
                    match store.read(|rx| rx.owner().enrolled()).await {
                        Ok(true) => r.ok("an owner is enrolled"),
                        Ok(false) => r.warn(
                            "nobody owns this server yet: run it and enter the setup code it prints",
                        ),
                        Err(_) => r.fail("could not read the owner state"),
                    }
                    let _ = store.close().await;
                }
            }
        }
    }
    let wrapping_key_missing = config.keys.source == KeySource::Files
        && config
            .keys
            .key_dir
            .as_ref()
            .is_none_or(|d| !d.join(config::SECRET_STORE_KEY_FILE).exists());
    if !wrapping_key_missing {
        match secret_store(&config).await {
            Ok(_) => r.ok("the secret store for account credentials opens"),
            Err(e) => r.fail(format!("secret store: {}", e.0)),
        }
    }

    let addr = config.listen.address;
    if addr.ip().is_loopback() {
        r.ok(format!("listens on loopback ({addr})"));
    } else if config.listen.allow_non_loopback {
        r.warn(format!(
            "listens on {addr}, reachable from other machines; prefer loopback behind an HTTPS proxy"
        ));
    } else {
        r.fail(format!(
            "listen address {addr} is not loopback and allow_non_loopback is false"
        ));
    }
    if let (Some(cert), Some(key)) = (&config.listen.tls_cert, &config.listen.tls_key) {
        let chain = std::fs::read_to_string(cert).ok();
        let key_pem = std::fs::read_to_string(key)
            .ok()
            .map(zeroize::Zeroizing::new);
        match (chain, key_pem) {
            (Some(c), Some(k)) => match offtray_tls::server_config(&c, &k, &[b"http/1.1"]) {
                Ok(_) => r.ok("the TLS certificate and key load (TLS 1.3)"),
                Err(e) => r.fail(format!("TLS: {e}")),
            },
            _ => r.fail("TLS: the certificate or key file cannot be read"),
        }
        check_mode(&mut r, key, 0o400, "TLS private key");
    }
    if config.access.origins.is_empty() {
        r.ok(
            "no remote origins in the configuration (loopback only, or set in Settings > Hosting)",
        );
    } else {
        match offtray_security::host_config::validate_host_config(
            &config.access.origins,
            config.access.relying_party_id.as_deref(),
        ) {
            Ok(v) => r.ok(format!(
                "{} origin(s) in the configuration are valid",
                v.origins().len()
            )),
            Err(e) => r.fail(format!("access.origins: {e}")),
        }
    }

    say(&format!(
        "offtray-server doctor\n\n{}\n\n{} problem(s), {} warning(s).",
        r.lines.join("\n"),
        r.problems,
        r.warnings
    ));
    if r.problems > 0 {
        Err(Failure::new("doctor found problems (see above)."))
    } else {
        Ok(())
    }
}
