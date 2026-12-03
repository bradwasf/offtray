//! `offtray-server backup-key`: create a backup recipient key pair, and the
//! helpers the backup and restore commands share for recipient keys and
//! passphrases.
//!
//! The private key is an X-Wing key (hybrid ML-KEM-768 + X25519, see
//! `offtray_security::crypto::xwing`) sealed with a passphrase (Argon2id +
//! AES-256-GCM, `offtray_security::crypto::key_file`). It is never printed;
//! the passphrase never comes from argv or the environment.

use std::path::{Path, PathBuf};

use offtray_security::SecretString;
use offtray_security::crypto::armor::{self, labels};
use offtray_security::crypto::kdf::Argon2idParams;
use offtray_security::crypto::key_file::{SealedKeyKind, seal_private_key_armored};
use offtray_security::crypto::recipient_stream::recipient_fingerprint;
use offtray_security::crypto::xwing::{XWING_PUBLIC_KEY_BYTES, XWingKeyPair};
use offtray_security::passphrase;

use super::{Failure, blocking, show};
use crate::console::say;
use crate::meta;

/// Shortest passphrase accepted for a new key (characters).
pub const MIN_PASSPHRASE_CHARS: usize = 12;

/// The first 16 bytes of the recipient fingerprint, as four groups of hex.
pub fn fingerprint_text(public_key: &[u8]) -> String {
    use std::fmt::Write as _;
    let fp = recipient_fingerprint(public_key);
    let mut s = String::new();
    for (i, chunk) in fp[..16].chunks(4).enumerate() {
        if i > 0 {
            s.push(' ');
        }
        for b in chunk {
            let _ = write!(s, "{b:02x}");
        }
    }
    s
}

/// Reads a file of at most 64 KiB as text.
pub fn read_small_text(path: &Path, what: &str) -> Result<String, Failure> {
    let bytes = std::fs::metadata(path)
        .ok()
        .filter(|m| m.len() <= armor::MAX_ARMORED_BYTES as u64)
        .and_then(|_| std::fs::read(path).ok())
        .ok_or_else(|| Failure::new(format!("The {what} {} cannot be read.", show(path))))?;
    String::from_utf8(bytes)
        .map_err(|_| Failure::new(format!("The {what} {} is not a text file.", show(path))))
}

/// Loads a backup recipient public key file.
pub fn read_recipient_public_key(path: &Path) -> Result<Vec<u8>, Failure> {
    let text = read_small_text(path, "recipient key")?;
    let key = armor::dearmor(labels::BACKUP_RECIPIENT_PUBLIC_KEY, &text)
        .ok()
        .filter(|k| k.len() == XWING_PUBLIC_KEY_BYTES)
        .ok_or_else(|| {
            Failure::new(format!(
                "{} is not a backup recipient public key (create one with `{} backup-key`).",
                show(path),
                meta::BINARY
            ))
        })?;
    // Refuse a key the KEM would refuse, now rather than mid-backup.
    offtray_security::crypto::xwing::xwing_encapsulate(&key).map_err(|_| {
        Failure::new(format!(
            "{} does not hold a valid recipient key.",
            show(path)
        ))
    })?;
    Ok(key)
}

/// A passphrase from `--passphrase-fd N`, or from the terminal (asked
/// twice when `confirm`).
pub async fn read_passphrase(
    fd: Option<u32>,
    prompt: &'static str,
    confirm: bool,
) -> Result<SecretString, Failure> {
    blocking(move || -> Result<SecretString, Failure> {
        if let Some(fd) = fd {
            return passphrase::read_passphrase_from_fd(fd).map_err(|e| {
                Failure::new(format!(
                    "Could not read the passphrase from descriptor {fd}: {e}."
                ))
            });
        }
        let first = passphrase::prompt_passphrase(prompt)
            .map_err(|e| Failure::new(format!("Could not read the passphrase: {e}.")))?;
        if confirm {
            let again = passphrase::prompt_passphrase("Repeat the passphrase: ")
                .map_err(|e| Failure::new(format!("Could not read the passphrase: {e}.")))?;
            if again.expose() != first.expose() {
                return Err(Failure::new(
                    "The passphrases do not match. Nothing was written.",
                ));
            }
        }
        Ok(first)
    })
    .await?
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupKeyArgs {
    pub private_out: PathBuf,
    pub public_out: PathBuf,
    pub passphrase_fd: Option<u32>,
}

fn new_file(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

pub async fn backup_key(args: BackupKeyArgs) -> Result<(), Failure> {
    let private_out = crate::config::absolute(&args.private_out)
        .map_err(|_| Failure::new("The --private-out path is not usable."))?;
    let public_out = crate::config::absolute(&args.public_out)
        .map_err(|_| Failure::new("The --public-out path is not usable."))?;
    for p in [&private_out, &public_out] {
        if p.exists() {
            return Err(Failure::new(format!(
                "{} already exists. Nothing was written.",
                show(p)
            )));
        }
    }
    if private_out == public_out {
        return Err(Failure::new(
            "Use two different files. Nothing was written.",
        ));
    }
    let pass = read_passphrase(
        args.passphrase_fd,
        "Passphrase for the new backup recipient private key: ",
        true,
    )
    .await?;
    if pass.expose().chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(Failure::new(format!(
            "Use a passphrase of at least {MIN_PASSPHRASE_CHARS} characters. Nothing was written."
        )));
    }
    let (sealed, public) = blocking(move || -> Result<(String, Vec<u8>), Failure> {
        let kp = XWingKeyPair::generate()
            .map_err(|_| Failure::new("The key could not be generated."))?;
        let sealed = seal_private_key_armored(
            SealedKeyKind::BackupRecipient,
            &kp.public_key,
            kp.private_key.expose(),
            pass.expose(),
            &Argon2idParams::DEFAULT,
        )
        .map_err(|e| Failure::new(format!("The key could not be sealed: {e}.")))?;
        Ok((sealed, kp.public_key))
    })
    .await??;
    new_file(&private_out, sealed.as_bytes(), 0o600)
        .map_err(|e| Failure::new(format!("Could not write {}: {e}.", show(&private_out))))?;
    let public_text = armor::armor(labels::BACKUP_RECIPIENT_PUBLIC_KEY, &public);
    if let Err(e) = new_file(&public_out, public_text.as_bytes(), 0o644) {
        let _ = std::fs::remove_file(&private_out);
        return Err(Failure::new(format!(
            "Could not write {}: {e}. Nothing was kept.",
            show(&public_out)
        )));
    }
    say(&format!(
        "Backup recipient key created (X-Wing: hybrid ML-KEM-768 + X25519).\n\n  \
         Public key:   {} (give this to `backup --recipient`)\n  \
         Private key:  {} (0600, sealed with your passphrase)\n  \
         Fingerprint:  {}\n\n\
         Move the private key OFF this server (for example to an offline drive), and keep\n\
         the passphrase somewhere else. Restoring an encrypted backup needs both. Losing\n\
         either makes those backups unreadable; whoever has both can read them (with the\n\
         installation keys).",
        show(&public_out),
        show(&private_out),
        fingerprint_text(&public)
    ));
    Ok(())
}
