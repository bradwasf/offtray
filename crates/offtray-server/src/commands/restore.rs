//! `offtray-server restore --from PATH`: restore a backup directory or an
//! encrypted backup archive into a data directory.
//!
//! Order of work, so nothing is changed until the backup has proven itself:
//!
//! 1. Find the target installation and its keys (or, on a fresh machine,
//!    the key directory / Keychain service given on the command line).
//! 2. Take the instance lock of the target (no running server).
//! 3. Into a private staging directory next to the target: copy a backup
//!    directory while checking every file against the authenticated
//!    manifest, or decrypt and unpack an archive and then check it.
//! 4. Preview: when, by which build, schema version against this build,
//!    row counts and sizes.
//! 5. Open the staged copy with this build: migrations run there, then an
//!    integrity check. A dry run stops here and removes the staging copy.
//! 6. Refuse a target that holds data unless `--replace`; with it, move the
//!    old data directory aside (never deleted), then move the staged files
//!    into place (renames on one file system) with modes 0700/0600.
//!    Just before that, on the staged copy: every session is revoked, every
//!    unused setup or pairing code deleted and every push subscription
//!    removed, so a restore never brings back a sign-in that was revoked
//!    after the backup was taken. The owner signs in again with a passkey,
//!    a recovery code or a code from `setup-code`.
//!
//! Provider credentials are never in a backup: the summary says so.

use std::fs;
use std::io::BufReader;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use offtray_contracts::provider::{Clock, SystemClock};
use offtray_security::crypto::key_file::{
    KeyFileError, SealedKeyKind, dearmor_private_key, open_private_key, sealed_public_key,
};
use offtray_security::crypto::recipient_stream::{
    RecipientStreamReader, StreamHeader, recipient_fingerprint,
};
use offtray_security::crypto::xwing::XWingPrivateKey;
use offtray_security::keys::{BLOB_KEY_FILE, DATABASE_KEY_FILE, KeyMaterial, SERVER_SECRET_FILE};
use offtray_security::redact::SecurityEvent;
use offtray_storage::backup::{
    self, BackupManifest, CopyReport, SnapshotInfo, copy_verified, read_manifest, snapshot_info,
    unpack, verify_in_place,
};
use offtray_storage::repos::auth::CodePurpose;
use offtray_storage::{Key256, MAIN_DB_FILE, SCHEMA_VERSION};

use super::backup::backup_failure;
use super::backup_key::{fingerprint_text, read_passphrase, read_small_text};
use super::{Failure, blocking, config_path, load_keys, lock, open_store, show};
use crate::cli::Locate;
use crate::config::{
    self, AccessConfig, BackupConfig, CONFIG_FILE, Config, DEFAULT_PORT, KeySource, KeysConfig,
    ListenConfig, ServerConfig,
};
use crate::console::say;
use crate::meta;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreArgs {
    pub locate: Locate,
    pub from: PathBuf,
    /// Fresh machine: the directory holding the restored key files.
    pub key_dir: Option<PathBuf>,
    /// Fresh machine (macOS): the Keychain service holding the keys.
    pub keychain_service: Option<String>,
    /// Encrypted archives: the sealed recipient private key.
    pub private_key: Option<PathBuf>,
    pub passphrase_fd: Option<u32>,
    pub dry_run: bool,
    pub replace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Directory,
    Archive,
}

/// The installation a restore writes into.
struct Target {
    config: Config,
    config_file: PathBuf,
    /// False on a fresh machine: the configuration is written at the end.
    existing: bool,
}

struct Staged {
    manifest: BackupManifest,
    copy: CopyReport,
    info: SnapshotInfo,
    encrypted_to: Option<String>,
}

fn has_data(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name();
            name != CONFIG_FILE && name != lock::LOCK_FILE
        })
    })
}

fn usable(p: &Path, flag: &str) -> Result<PathBuf, Failure> {
    config::absolute(p).map_err(|_| Failure::new(format!("The {flag} path is not usable.")))
}

fn resolve_target(args: &RestoreArgs) -> Result<Target, Failure> {
    let config_file = config_path(&args.locate)?;
    if config_file.exists() {
        if args.key_dir.is_some() || args.keychain_service.is_some() {
            return Err(Failure::new(format!(
                "{} already names its keys; --key-dir and --keychain-service are only for a new machine.",
                show(&config_file)
            )));
        }
        let config = Config::load(&config_file).map_err(|e| Failure::new(e.to_string()))?;
        return Ok(Target {
            config,
            config_file,
            existing: true,
        });
    }
    if args.locate.config.is_some() {
        return Err(Failure::new(format!(
            "No configuration at {}. On a new machine, pass --data-dir instead of --config.",
            show(&config_file)
        )));
    }
    let data_dir = config_file
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| Failure::new("The data directory is not usable."))?;
    let keys = match (&args.key_dir, &args.keychain_service) {
        (Some(_), Some(_)) => {
            return Err(Failure::new(
                "Use either --key-dir or --keychain-service, not both.",
            ));
        }
        (Some(dir), None) => KeysConfig {
            source: KeySource::Files,
            key_dir: Some(usable(dir, "--key-dir")?),
            keychain_service: None,
        },
        (None, Some(service)) => KeysConfig {
            source: KeySource::Keychain,
            key_dir: None,
            keychain_service: Some(service.clone()),
        },
        (None, None) => {
            return Err(Failure::new(format!(
                "There is no installation at {} yet. To restore onto a new machine, say where\n\
                 the keys the backup was made with are: --key-dir DIR (the key files you backed\n\
                 up: {DATABASE_KEY_FILE}, {BLOB_KEY_FILE}, {SERVER_SECRET_FILE}) or, on macOS,\n\
                 --keychain-service NAME. Without those keys the backup cannot be read.",
                show(&data_dir)
            )));
        }
    };
    let config = Config {
        data_dir,
        keys,
        listen: ListenConfig {
            address: SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_PORT)),
            allow_non_loopback: false,
            tls_cert: None,
            tls_key: None,
        },
        access: AccessConfig::default(),
        server: ServerConfig {
            demo: false,
            log: Some("normal".to_owned()),
            web_root: None,
        },
        backup: BackupConfig::default(),
    };
    config
        .check()
        .map_err(|e| Failure::new(format!("{e}. Nothing was changed.")))?;
    Ok(Target {
        config,
        config_file,
        existing: false,
    })
}

fn db_key(keys: &KeyMaterial) -> Result<Key256, Failure> {
    Key256::from_bytes(keys.database_key.expose()).map_err(|_| Failure::new("bad key"))
}

fn new_staging(data_dir: &Path, dry_run: bool) -> Result<PathBuf, Failure> {
    let parent = match data_dir.parent() {
        Some(p) if p.is_dir() => p.to_path_buf(),
        Some(p) if !dry_run => {
            fs::create_dir_all(p)
                .map_err(|e| Failure::new(format!("Could not create {}: {e}.", show(p))))?;
            p.to_path_buf()
        }
        _ => std::env::temp_dir(),
    };
    let name = data_dir
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let rnd = offtray_security::tokens::random_id()
        .map_err(|_| Failure::new("The random number generator failed."))?;
    Ok(parent.join(format!(".{name}.restore-{rnd}")))
}

async fn stage_directory(from: PathBuf, staging: PathBuf, key: Key256) -> Result<Staged, Failure> {
    blocking(move || -> Result<Staged, Failure> {
        let manifest = read_manifest(&from, &key).map_err(|e| backup_failure(&e))?;
        let copy = copy_verified(&from, &staging, &manifest).map_err(|e| backup_failure(&e))?;
        let info =
            snapshot_info(&staging.join(MAIN_DB_FILE), &key).map_err(|e| backup_failure(&e))?;
        Ok(Staged {
            manifest,
            copy,
            info,
            encrypted_to: None,
        })
    })
    .await?
}

async fn stage_archive(
    from: PathBuf,
    staging: PathBuf,
    key: Key256,
    private_key: &Path,
    passphrase_fd: Option<u32>,
) -> Result<Staged, Failure> {
    let text = read_small_text(private_key, "private key")?;
    let sealed = dearmor_private_key(SealedKeyKind::BackupRecipient, &text).map_err(|_| {
        Failure::new(format!(
            "{} is not a backup recipient private key.",
            show(private_key)
        ))
    })?;
    let public = sealed_public_key(SealedKeyKind::BackupRecipient, &sealed).map_err(|_| {
        Failure::new(format!(
            "{} is not a backup recipient private key.",
            show(private_key)
        ))
    })?;
    let mut input = BufReader::with_capacity(
        256 * 1024,
        fs::File::open(&from)
            .map_err(|e| Failure::new(format!("Cannot read {}: {e}.", show(&from))))?,
    );
    let header = StreamHeader::read_from(&mut input).map_err(|e| {
        Failure::new(format!(
            "{} is not an encrypted Offtray backup ({e}).",
            show(&from)
        ))
    })?;
    if header.fingerprint() != recipient_fingerprint(&public) {
        return Err(Failure::new(format!(
            "This backup was encrypted to a different recipient key; the key in {} has fingerprint {}.",
            show(private_key),
            fingerprint_text(&public)
        )));
    }
    let fingerprint = fingerprint_text(&public);
    let pass = read_passphrase(
        passphrase_fd,
        "Passphrase of the backup recipient private key: ",
        false,
    )
    .await?;
    blocking(move || -> Result<Staged, Failure> {
        let private = open_private_key(SealedKeyKind::BackupRecipient, &sealed, pass.expose())
            .map_err(|e| match e {
                KeyFileError::Decrypt => {
                    Failure::new("Wrong passphrase (or the private key file was modified).")
                }
                other => Failure::new(format!("The private key cannot be used: {other}.")),
            })?;
        let xkey = XWingPrivateKey::from_expanded(private.expose())
            .map_err(|_| Failure::new("The private key cannot be used."))?;
        let mut reader = RecipientStreamReader::new(input, &header, &xkey)
            .map_err(|_| Failure::new("The backup could not be decrypted with this key."))?;
        unpack(&mut reader, &staging).map_err(|e| match e {
            offtray_storage::BackupError::Io(io) => Failure::new(format!(
                "The encrypted backup is damaged, truncated or was modified ({io})."
            )),
            other => backup_failure(&other),
        })?;
        let manifest = read_manifest(&staging, &key).map_err(|e| backup_failure(&e))?;
        let copy = verify_in_place(&staging, &manifest).map_err(|e| backup_failure(&e))?;
        let info =
            snapshot_info(&staging.join(MAIN_DB_FILE), &key).map_err(|e| backup_failure(&e))?;
        Ok(Staged {
            manifest,
            copy,
            info,
            encrypted_to: Some(fingerprint),
        })
    })
    .await?
}

fn schema_line(info: &SnapshotInfo) -> String {
    match info.schema_version.cmp(&SCHEMA_VERSION) {
        std::cmp::Ordering::Equal => format!(
            "{} (this build: {SCHEMA_VERSION}, compatible)",
            info.schema_version
        ),
        std::cmp::Ordering::Less => format!(
            "{} (this build: {SCHEMA_VERSION}; the migrations upgrade it, checked on the staged copy)",
            info.schema_version
        ),
        std::cmp::Ordering::Greater => format!(
            "{} (this build: {SCHEMA_VERSION}; made by a NEWER version)",
            info.schema_version
        ),
    }
}

fn preview(from: &Path, s: &Staged) -> String {
    let i = &s.info;
    format!(
        "Backup {}:\n  \
         Taken:          {} by {}\n  \
         Encryption:     {}\n  \
         Schema:         {}\n  \
         Contents:       {} account(s), {} message(s), {} draft(s), {} attachment/message file(s) ({} bytes of content)\n  \
         Verified:       {} file(s), {} bytes, every size and SHA-512 matches the authenticated manifest{}",
        show(from),
        s.manifest.created_at,
        s.manifest.producer,
        s.encrypted_to.as_ref().map_or_else(
            || "the installation keys (SQLCipher database, sealed blob files)".to_owned(),
            |fp| format!("recipient key {fp} (X-Wing), then the installation keys")
        ),
        schema_line(i),
        i.accounts,
        i.messages,
        i.drafts,
        i.blobs,
        i.blob_bytes,
        s.copy.files,
        s.copy.bytes,
        if s.copy.ignored > 0 {
            format!("; {} unlisted file(s) ignored", s.copy.ignored)
        } else {
            String::new()
        }
    )
}

/// Opens the staged copy with this build (migrations run there) and runs
/// an integrity check.
async fn prove_opens(config: &Config, staging: &Path, keys: &KeyMaterial) -> Result<i64, Failure> {
    let mut copy = config.clone();
    copy.data_dir = staging.to_path_buf();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let store = open_store(&copy, keys, clock).await?;
    let version = store.info().schema_version;
    let check = store.integrity_check().await;
    let _ = store.close().await;
    match check {
        Ok(p) if p.is_empty() => Ok(version),
        Ok(p) => Err(Failure::new(format!(
            "The restored database failed its integrity check ({} problem(s)).",
            p.len()
        ))),
        Err(e) => Err(Failure::new(format!(
            "The restored database could not be checked ({}).",
            e.code()
        ))),
    }
}

/// What [`revoke_access`] did, and what it cannot undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Revoked {
    sessions: u64,
    codes: u64,
    push_subscriptions: u64,
    enrolled: bool,
    passkeys: u64,
    recovery_codes: u64,
}

/// Signs every device out of the staged copy before it goes into place:
/// revokes every session (the trigger removes their push subscriptions;
/// any left over are removed too), deletes every unused setup and pairing
/// code and records the revocation as a security event. Passkeys and
/// recovery codes stay: they are how the owner signs in again, and the
/// summary says to review them.
async fn revoke_access(
    config: &Config,
    staging: &Path,
    keys: &KeyMaterial,
) -> Result<Revoked, Failure> {
    let mut copy = config.clone();
    copy.data_dir = staging.to_path_buf();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let store = open_store(&copy, keys, clock).await?;
    let result = store
        .transaction(|tx| {
            let push_subscriptions = tx.push_subscriptions().count()?;
            // The trigger removes the subscriptions of each revoked session;
            // the explicit delete covers any that are not bound to one.
            let sessions = tx.sessions().revoke_all(None)?;
            tx.push_subscriptions().delete_all()?;
            let codes = tx.one_time_codes().delete_purpose(CodePurpose::Pairing)?
                + tx.one_time_codes()
                    .delete_purpose(CodePurpose::OwnerSetup)?;
            let event = SecurityEvent::SessionsRevokedAll {
                kept: None,
                count: sessions,
            };
            let detail = match event.detail() {
                serde_json::Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            tx.security_events()
                .append(event.kind(), None, None, &detail)?;
            Ok::<_, offtray_storage::StorageError>(Revoked {
                sessions,
                codes,
                push_subscriptions,
                enrolled: tx.owner().enrolled()?,
                passkeys: tx.passkeys().count()?,
                recovery_codes: tx.recovery_codes().status()?.remaining,
            })
        })
        .await;
    let closed = store.close().await;
    let revoked = result.map_err(|e| {
        Failure::new(format!(
            "Could not sign out the sessions of the restored copy ({}). Nothing was changed.",
            e.code()
        ))
    })?;
    closed.map_err(|e| {
        Failure::new(format!(
            "Could not close the restored copy ({}). Nothing was changed.",
            e.code()
        ))
    })?;
    Ok(revoked)
}

fn access_note(r: &Revoked, bin: &str, locate_flag: &str) -> String {
    let signed_out = format!(
        "Every device was signed out: {} session(s) revoked, {} unused setup/pairing\n     \
         code(s) and {} push subscription(s) removed.",
        r.sessions, r.codes, r.push_subscriptions
    );
    if !r.enrolled {
        return format!(
            "{signed_out} Nobody had enrolled when the backup was\n     \
             taken: `{bin} run{locate_flag}` prints a new owner setup code."
        );
    }
    format!(
        "{signed_out}\n     \
         Sign in again with a passkey, a recovery code, or a pairing code from\n     \
         `{bin} setup-code{locate_flag}` (run on this machine).\n     \
         WARNING: passkeys ({}) and recovery codes ({} unused) are those that existed\n     \
         when the backup was taken: a passkey removed since then works again, and a\n     \
         recovery code used since then is valid again. Once signed in, review the\n     \
         passkeys (Settings > Devices & security) and generate new recovery codes.",
        r.passkeys, r.recovery_codes
    )
}

fn timestamp_label() -> String {
    super::scheduled::label(SystemClock.now())
}

/// Moves the old data aside (if any) and the staged files into place.
/// Returns where the old data went.
fn swap_in(
    data_dir: &Path,
    staging: &Path,
    occupied: bool,
) -> Result<(Option<PathBuf>, Option<lock::InstanceLock>), Failure> {
    let io = |what: &str, p: &Path, e: std::io::Error| {
        Failure::new(format!("Could not {what} {}: {e}.", show(p)))
    };
    let mut aside = None;
    if occupied {
        let name = data_dir
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let to = data_dir.with_file_name(format!("{name}.before-restore-{}", timestamp_label()));
        if to.exists() {
            return Err(Failure::new(format!(
                "{} already exists; try again in a second.",
                show(&to)
            )));
        }
        fs::rename(data_dir, &to).map_err(|e| io("move aside", data_dir, e))?;
        aside = Some(to);
    }
    config::ensure_private_dir(data_dir).map_err(|e| io("create", data_dir, e))?;
    let new_lock = if occupied {
        Some(lock::acquire(data_dir)?)
    } else {
        None
    };
    // The configuration and this machine's provider credentials stay with
    // the installation (neither is ever in a backup).
    if let Some(old) = &aside {
        for name in [CONFIG_FILE, config::SECRET_STORE_FILE] {
            let from = old.join(name);
            if from.exists() {
                let bytes = fs::read(&from).map_err(|e| io("read", &from, e))?;
                config::write_new_private(&data_dir.join(name), &bytes)
                    .map_err(|e| io("write", &data_dir.join(name), e))?;
            }
        }
    }
    let entries = fs::read_dir(staging).map_err(|e| io("read", staging, e))?;
    for e in entries {
        let e = e.map_err(|e| io("read", staging, e))?;
        let dst = data_dir.join(e.file_name());
        if dst.exists() {
            return Err(Failure::new(format!(
                "{} exists; the restore stopped. The verified copy is in {}.",
                show(&dst),
                show(staging)
            )));
        }
        fs::rename(e.path(), &dst).map_err(|err| io("move into place", &e.path(), err))?;
    }
    fs::remove_dir(staging).map_err(|e| io("remove", staging, e))?;
    backup::tighten_tree(data_dir).map_err(|e| io("set permissions in", data_dir, e))?;
    if let Ok(d) = fs::File::open(data_dir) {
        let _ = d.sync_all();
    }
    Ok((aside, new_lock))
}

#[allow(clippy::too_many_lines)] // one linear sequence of checks and steps
pub async fn restore(args: RestoreArgs) -> Result<(), Failure> {
    let from = usable(&args.from, "--from")?;
    let meta = fs::metadata(&from)
        .map_err(|e| Failure::new(format!("Cannot read {}: {e}.", show(&from))))?;
    let source = if meta.is_dir() {
        Source::Directory
    } else {
        Source::Archive
    };
    let private_key = match (source, &args.private_key) {
        (Source::Archive, None) => {
            return Err(Failure::new(
                "This is an encrypted backup file: pass --private-key FILE (the backup recipient private key).",
            ));
        }
        (Source::Directory, Some(_)) => {
            return Err(Failure::new(
                "--private-key is for encrypted backup files; this is a backup directory.",
            ));
        }
        (_, k) => k
            .as_deref()
            .map(|p| usable(p, "--private-key"))
            .transpose()?,
    };
    let target = resolve_target(&args)?;
    let data_dir = target.config.data_dir.clone();
    if from.starts_with(&data_dir) || data_dir.starts_with(&from) {
        return Err(Failure::new(
            "The backup must be outside the data directory it is restored into.",
        ));
    }
    if !target.existing
        && let Some(dir) = &target.config.keys.key_dir
        && !dir.join(SERVER_SECRET_FILE).exists()
    {
        say(&format!(
            "warning: {} is missing: a new server secret will be created, and passkeys\n\
             registered before the backup will not work (sign in with a recovery code).",
            show(&dir.join(SERVER_SECRET_FILE))
        ));
    }
    let cfg = target.config.clone();
    let keys = blocking(move || load_keys(&cfg)).await??;
    let key = db_key(&keys)?;

    let _lock = if data_dir.is_dir() {
        Some(lock::acquire(&data_dir)?)
    } else {
        None
    };
    let occupied = has_data(&data_dir);

    let staging = new_staging(&data_dir, args.dry_run)?;
    let staged = match source {
        Source::Directory => stage_directory(from.clone(), staging.clone(), key).await,
        Source::Archive => match &private_key {
            Some(pk) => {
                stage_archive(from.clone(), staging.clone(), key, pk, args.passphrase_fd).await
            }
            None => Err(Failure::new("internal error")),
        },
    };
    let staged = match staged {
        Ok(s) => s,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    say(&preview(&from, &staged));
    if staged.info.schema_version > SCHEMA_VERSION {
        let _ = fs::remove_dir_all(&staging);
        return Err(Failure::new(format!(
            "This backup was made by a newer version of {} (schema {}); this build supports up to {SCHEMA_VERSION}. Upgrade first. Nothing was changed.",
            meta::BINARY,
            staged.info.schema_version
        )));
    }
    if staged.info.schema_version != staged.manifest.schema_version {
        let _ = fs::remove_dir_all(&staging);
        return Err(Failure::new(
            "The backup's database does not match its manifest. Nothing was changed.",
        ));
    }
    let opened = prove_opens(&target.config, &staging, &keys).await;
    let version = match opened {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    say(&format!(
        "  Opens:          with this build (schema {version} after migrations), integrity check passed"
    ));

    if args.dry_run {
        let _ = fs::remove_dir_all(&staging);
        say(&format!(
            "\nDry run: the backup verified and opens with this build. Nothing was changed{}.",
            if occupied {
                format!(
                    " (restoring into {} would need --replace: it holds data)",
                    show(&data_dir)
                )
            } else {
                String::new()
            }
        ));
        return Ok(());
    }
    if occupied && !args.replace {
        let _ = fs::remove_dir_all(&staging);
        return Err(Failure::new(format!(
            "{} already holds data. Nothing was changed.\n\
             To restore anyway, stop the server and add --replace: the current data directory\n\
             is then moved aside (renamed, not deleted) and the backup takes its place.",
            show(&data_dir)
        )));
    }
    let revoked = match revoke_access(&target.config, &staging, &keys).await {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    let (dd, st) = (data_dir.clone(), staging.clone());
    let swapped = blocking(move || swap_in(&dd, &st, occupied)).await?;
    let (aside, _new_lock) = match swapped {
        Ok(v) => v,
        Err(e) => {
            return Err(Failure::new(format!(
                "{} Check {} and {}.",
                e.0,
                show(&data_dir),
                show(&staging)
            )));
        }
    };
    if !target.existing {
        config::write_new_private(
            &target.config_file,
            target.config.to_commented_toml().as_bytes(),
        )
        .map_err(|e| {
            Failure::new(format!(
                "The data was restored, but {} could not be written: {e}.",
                show(&target.config_file)
            ))
        })?;
    }

    let credentials = match target.config.keys.source {
        KeySource::Files if data_dir.join(config::SECRET_STORE_FILE).exists() => format!(
            "Provider credentials are never part of a backup. This installation's {} was\n     \
             kept, so accounts it already had credentials for keep them.",
            config::SECRET_STORE_FILE
        ),
        KeySource::Files => {
            "Provider credentials are never part of a backup, and there were none here to keep."
                .to_owned()
        }
        KeySource::Keychain => format!(
            "Provider credentials are never part of a backup. Those still in this Mac's\n\
             Keychain (service {}.secrets) are used where they match.",
            target.config.keychain_service()
        ),
    };
    let locate_flag = if args.locate.data_dir.is_some() || !target.existing {
        format!(" --data-dir {}", show(&data_dir))
    } else {
        String::new()
    };
    say(&format!(
        "\nRestored into {} (0700, files 0600).{}{}\n\n\
         Next:\n  \
         1. {credentials}\n     \
            Re-authorise every account without them (Settings > Mail accounts shows \"The\n     \
            provider asked to sign in again\"). There is no in-place re-authorisation yet:\n     \
            remove the account and add it again (this drops its local drafts, pins and\n     \
            snoozes). Mail then syncs again from the providers.\n  \
         2. {access}\n  \
         3. App-local data (drafts, pins, snoozes) is as it was when the backup was taken.\n  \
         4. Check and start it:  {bin} doctor{locate_flag}  then  {bin} run{locate_flag}",
        show(&data_dir),
        aside.as_ref().map_or_else(String::new, |a| format!(
            "\nThe previous data directory was moved to {} (delete it once the restore is checked).",
            show(a)
        )),
        if target.existing {
            String::new()
        } else {
            format!("\nConfiguration written to {}.", show(&target.config_file))
        },
        access = access_note(&revoked, meta::BINARY, &locate_flag),
        bin = meta::BINARY,
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_label_is_compact_utc() {
        let t = timestamp_label();
        assert_eq!(t.len(), 16);
        assert_eq!(&t[8..9], "T");
        assert!(t.ends_with('Z'));
    }

    #[test]
    fn data_means_more_than_the_configuration() {
        let dir = std::env::temp_dir().join(format!(
            "offtray-restore-test-{}",
            offtray_security::tokens::random_id().unwrap_or_default()
        ));
        assert!(!has_data(&dir));
        let _ = fs::create_dir(&dir);
        let _ = fs::write(dir.join(CONFIG_FILE), b"");
        let _ = fs::write(dir.join(lock::LOCK_FILE), b"");
        assert!(!has_data(&dir));
        let _ = fs::write(dir.join(MAIN_DB_FILE), b"");
        assert!(has_data(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
