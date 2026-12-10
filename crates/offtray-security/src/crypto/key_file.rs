//! Private keys sealed with a passphrase: Argon2id (RFC 9106) then
//! AES-256-GCM (the [`super::aead`] frame), the "password-based KDF, then
//! AEAD" pattern of age's scrypt recipient and of OpenSSH's key files. The
//! public key travels in clear and is authenticated, so a tool can tell
//! which key a file holds without the passphrase.
//!
//! ```text
//! offset  size  field
//! 0       4     magic "OTSK"
//! 4       1     format version = 1
//! 5       1     kind: 1 = X-Wing backup recipient key, 2 = Ed25519 + ML-DSA-65 release signing key
//! 6       2     reserved, zero
//! 8       4     Argon2id memory in KiB (big-endian)
//! 12      4     Argon2id passes (big-endian)
//! 16      4     Argon2id lanes (big-endian)
//! 20      16    Argon2id salt (random)
//! 36      2     public key length n (big-endian)
//! 38      n     public key
//! 38+n    ...   AEAD frame (0x01 || nonce(12) || ciphertext || tag(16)) of the private key
//!
//! AEAD key = Argon2id(NFC(passphrase), salt, memory, passes, lanes, 32 bytes), version 0x13
//! AEAD AAD = bytes 0 .. 38+n (everything before the frame)
//! ```
//!
//! Opening checks the Argon2id parameters against the enforced bounds
//! (refusing weak and absurd values) and, after decryption, that the private
//! key yields the stored public key. A wrong passphrase and any modified
//! byte both fail as [`KeyFileError::Decrypt`]. The sealed bytes are stored
//! armoured (see [`super::armor`]).

use super::aead::{aead_open, aead_seal};
use super::hybrid_sig::hybrid_signing_public_key_from_private;
use super::kdf::{ARGON2_SALT_BYTES, Argon2idParams, KdfError, derive_key_from_passphrase};
use super::xwing::xwing_public_key_from_private;
use super::{CryptoError, armor};
use crate::secret::SecretBytes;
use crate::tokens::fill_random;

const MAGIC: &[u8; 4] = b"OTSK";
const VERSION: u8 = 1;
const FIXED: usize = 38;

/// What a sealed key file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealedKeyKind {
    /// An X-Wing expanded private key (see [`super::xwing`]).
    BackupRecipient,
    /// A hybrid Ed25519 + ML-DSA-65 signing key (see [`super::hybrid_sig`]).
    ReleaseSigning,
}

impl SealedKeyKind {
    const fn code(self) -> u8 {
        match self {
            Self::BackupRecipient => 1,
            Self::ReleaseSigning => 2,
        }
    }

    /// The armour label of the sealed private key.
    pub const fn private_label(self) -> &'static str {
        match self {
            Self::BackupRecipient => armor::labels::BACKUP_RECIPIENT_PRIVATE_KEY,
            Self::ReleaseSigning => armor::labels::RELEASE_SIGNING_PRIVATE_KEY,
        }
    }

    /// The armour label of the public key.
    pub const fn public_label(self) -> &'static str {
        match self {
            Self::BackupRecipient => armor::labels::BACKUP_RECIPIENT_PUBLIC_KEY,
            Self::ReleaseSigning => armor::labels::RELEASE_SIGNING_PUBLIC_KEY,
        }
    }

    fn public_of(self, private_key: &[u8]) -> Result<Vec<u8>, CryptoError> {
        match self {
            Self::BackupRecipient => xwing_public_key_from_private(private_key),
            Self::ReleaseSigning => hybrid_signing_public_key_from_private(private_key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyFileError {
    #[error("the file is not a sealed key of the expected kind")]
    Format,
    /// Wrong passphrase, or the file was modified.
    #[error("wrong passphrase, or the key file was modified")]
    Decrypt,
    #[error(transparent)]
    Kdf(#[from] KdfError),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
}

struct Parsed<'a> {
    params: Argon2idParams,
    salt: &'a [u8],
    public: &'a [u8],
    aad: &'a [u8],
    frame: &'a [u8],
}

fn be32(b: &[u8]) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[..4]);
    u32::from_be_bytes(a)
}

fn parse(kind: SealedKeyKind, sealed: &[u8]) -> Result<Parsed<'_>, KeyFileError> {
    if sealed.len() < FIXED
        || &sealed[..4] != MAGIC
        || sealed[4] != VERSION
        || sealed[5] != kind.code()
        || sealed[6] != 0
        || sealed[7] != 0
    {
        return Err(KeyFileError::Format);
    }
    let n = usize::from(u16::from_be_bytes([sealed[36], sealed[37]]));
    if sealed.len() < FIXED + n {
        return Err(KeyFileError::Format);
    }
    Ok(Parsed {
        params: Argon2idParams {
            memory_kib: be32(&sealed[8..12]),
            passes: be32(&sealed[12..16]),
            parallelism: be32(&sealed[16..20]),
            output_len: 32,
        },
        salt: &sealed[20..36],
        public: &sealed[FIXED..FIXED + n],
        aad: &sealed[..FIXED + n],
        frame: &sealed[FIXED + n..],
    })
}

/// Seals `private_key` (whose public key is `public_key`) under `passphrase`.
pub fn seal_private_key(
    kind: SealedKeyKind,
    public_key: &[u8],
    private_key: &[u8],
    passphrase: &str,
    params: &Argon2idParams,
) -> Result<Vec<u8>, KeyFileError> {
    if kind.public_of(private_key)? != public_key {
        return Err(KeyFileError::Format);
    }
    let n = u16::try_from(public_key.len()).map_err(|_| KeyFileError::Format)?;
    let mut salt = [0u8; ARGON2_SALT_BYTES];
    fill_random(&mut salt).map_err(|_| CryptoError::Random)?;
    let mut out = Vec::with_capacity(FIXED + public_key.len() + private_key.len() + 64);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&[VERSION, kind.code(), 0, 0]);
    out.extend_from_slice(&params.memory_kib.to_be_bytes());
    out.extend_from_slice(&params.passes.to_be_bytes());
    out.extend_from_slice(&params.parallelism.to_be_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(public_key);
    let key = derive_key_from_passphrase(
        passphrase,
        &salt,
        &Argon2idParams {
            output_len: 32,
            ..*params
        },
    )?;
    let frame = aead_seal(key.expose(), private_key, &out)?;
    out.extend_from_slice(&frame);
    Ok(out)
}

/// The public key stored in a sealed key (no passphrase needed).
pub fn sealed_public_key(kind: SealedKeyKind, sealed: &[u8]) -> Result<Vec<u8>, KeyFileError> {
    Ok(parse(kind, sealed)?.public.to_vec())
}

/// Opens a sealed key. Argon2id runs here: call it off the async runtime.
pub fn open_private_key(
    kind: SealedKeyKind,
    sealed: &[u8],
    passphrase: &str,
) -> Result<SecretBytes, KeyFileError> {
    let p = parse(kind, sealed)?;
    let key = derive_key_from_passphrase(passphrase, p.salt, &p.params)?;
    let private = aead_open(key.expose(), p.frame, p.aad).map_err(|_| KeyFileError::Decrypt)?;
    match kind.public_of(private.expose()) {
        Ok(public) if public == p.public => Ok(private),
        _ => Err(KeyFileError::Format),
    }
}

/// [`seal_private_key`], armoured.
pub fn seal_private_key_armored(
    kind: SealedKeyKind,
    public_key: &[u8],
    private_key: &[u8],
    passphrase: &str,
    params: &Argon2idParams,
) -> Result<String, KeyFileError> {
    let sealed = seal_private_key(kind, public_key, private_key, passphrase, params)?;
    Ok(armor::armor(kind.private_label(), &sealed))
}

/// Reads the sealed bytes out of an armoured private key file.
pub fn dearmor_private_key(kind: SealedKeyKind, text: &str) -> Result<Vec<u8>, KeyFileError> {
    armor::dearmor(kind.private_label(), text).map_err(|_| KeyFileError::Format)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::crypto::hybrid_sig::HybridSigningKeyPair;
    use crate::crypto::xwing::XWingKeyPair;

    /// Fast parameters at the enforced minimum (tests only).
    const FAST: Argon2idParams = Argon2idParams {
        memory_kib: Argon2idParams::MIN_MEMORY_KIB,
        passes: Argon2idParams::MIN_PASSES,
        parallelism: 1,
        output_len: 32,
    };

    #[test]
    fn seals_and_opens_both_kinds() {
        let kp = XWingKeyPair::generate().unwrap();
        let sealed = seal_private_key(
            SealedKeyKind::BackupRecipient,
            &kp.public_key,
            kp.private_key.expose(),
            "correct horse battery",
            &FAST,
        )
        .unwrap();
        assert_eq!(
            sealed_public_key(SealedKeyKind::BackupRecipient, &sealed).unwrap(),
            kp.public_key
        );
        let opened = open_private_key(
            SealedKeyKind::BackupRecipient,
            &sealed,
            "correct horse battery",
        )
        .unwrap();
        assert_eq!(opened.expose(), kp.private_key.expose());
        assert_eq!(
            open_private_key(SealedKeyKind::BackupRecipient, &sealed, "wrong horse").unwrap_err(),
            KeyFileError::Decrypt
        );
        assert_eq!(
            open_private_key(
                SealedKeyKind::ReleaseSigning,
                &sealed,
                "correct horse battery"
            )
            .unwrap_err(),
            KeyFileError::Format
        );

        let sk = HybridSigningKeyPair::generate().unwrap();
        let text = seal_private_key_armored(
            SealedKeyKind::ReleaseSigning,
            &sk.public_key,
            sk.private_key.expose(),
            "another passphrase",
            &FAST,
        )
        .unwrap();
        let raw = dearmor_private_key(SealedKeyKind::ReleaseSigning, &text).unwrap();
        let opened =
            open_private_key(SealedKeyKind::ReleaseSigning, &raw, "another passphrase").unwrap();
        assert_eq!(opened.expose(), sk.private_key.expose());
    }

    #[test]
    fn every_modified_byte_is_refused() {
        let kp = XWingKeyPair::generate().unwrap();
        let sealed = seal_private_key(
            SealedKeyKind::BackupRecipient,
            &kp.public_key,
            kp.private_key.expose(),
            "pass phrase",
            &FAST,
        )
        .unwrap();
        // Header bytes, the salt, the clear public key and the frame.
        for i in [0, 5, 7, 21, 40, 600, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[i] ^= 0x01;
            assert!(
                open_private_key(SealedKeyKind::BackupRecipient, &bad, "pass phrase").is_err(),
                "byte {i}"
            );
        }
        // Weak parameters are refused before any work.
        let mut weak = sealed.clone();
        weak[8..12].copy_from_slice(&8u32.to_be_bytes());
        assert!(matches!(
            open_private_key(SealedKeyKind::BackupRecipient, &weak, "pass phrase"),
            Err(KeyFileError::Kdf(KdfError::WeakParameters))
        ));
        assert!(
            open_private_key(
                SealedKeyKind::BackupRecipient,
                &sealed[..100],
                "pass phrase"
            )
            .is_err()
        );
    }

    #[test]
    fn mismatched_public_key_is_refused_when_sealing() {
        let a = XWingKeyPair::generate().unwrap();
        let b = XWingKeyPair::generate().unwrap();
        assert!(
            seal_private_key(
                SealedKeyKind::BackupRecipient,
                &b.public_key,
                a.private_key.expose(),
                "x",
                &FAST
            )
            .is_err()
        );
    }
}
