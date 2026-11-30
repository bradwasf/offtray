//! Key material. Two independent random 256-bit keys: one for SQLCipher, one
//! for the blob store. Neither is ever derived from the other, logged, or
//! written beside the data it protects.

use std::fmt;

use zeroize::Zeroizing;

use crate::error::{Result, StorageError};

/// A 256-bit secret key, zeroized on drop, redacted in `Debug`.
#[derive(Clone)]
pub struct Key256(Zeroizing<[u8; 32]>);

impl Key256 {
    /// Wrap exactly 32 bytes. Refuses all-zero keys (a sign of an
    /// uninitialised buffer, never a random key).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| StorageError::Validation("key must be exactly 32 bytes"))?;
        if arr.iter().all(|b| *b == 0) {
            return Err(StorageError::Validation("key must be random"));
        }
        Ok(Self(Zeroizing::new(arr)))
    }

    /// A fresh key from the system CSPRNG (AWS-LC).
    pub fn generate() -> Result<Self> {
        let mut k = Zeroizing::new([0u8; 32]);
        aws_lc_rs::rand::fill(&mut k[..])?;
        Ok(Self(k))
    }

    pub(crate) fn expose(&self) -> &[u8; 32] {
        &self.0
    }

    /// The SQLCipher raw-key literal `x'<64 hex>'`. Only hex digits generated
    /// here ever reach the PRAGMA, never input text.
    pub(crate) fn sqlcipher_literal(&self) -> Zeroizing<String> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = Zeroizing::new(String::with_capacity(67));
        s.push_str("x'");
        for b in self.0.iter() {
            s.push(char::from(HEX[usize::from(b >> 4)]));
            s.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
        s.push('\'');
        s
    }
}

impl fmt::Debug for Key256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key256(<redacted>)")
    }
}

impl PartialEq for Key256 {
    /// Constant-time comparison.
    fn eq(&self, other: &Self) -> bool {
        aws_lc_rs::constant_time::verify_slices_are_equal(&self.0[..], &other.0[..]).is_ok()
    }
}

/// The two keys a store needs.
#[derive(Clone, Debug)]
pub struct StoreKeys {
    /// SQLCipher key for the database, its WAL and the FTS index.
    pub database: Key256,
    /// Blob store key (raw messages, attachments).
    pub blobs: Key256,
}

impl StoreKeys {
    /// Refuses identical keys: the keys are separated by purpose.
    pub fn new(database: Key256, blobs: Key256) -> Result<Self> {
        if database == blobs {
            return Err(StorageError::Validation(
                "database and blob keys must be independent",
            ));
        }
        Ok(Self { database, blobs })
    }

    /// Two fresh random keys (tests, `init`).
    pub fn generate() -> Result<Self> {
        Self::new(Key256::generate()?, Key256::generate()?)
    }
}
