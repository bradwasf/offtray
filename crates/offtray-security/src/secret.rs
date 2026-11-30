//! Containers for secret values: redacted in `Debug`, wiped on drop.
//!
//! None of these types implement `Display`, `Serialize` or `PartialEq`:
//! reaching the value needs an explicit `expose*()` call, and comparing two
//! secrets goes through [`crate::tokens::constant_time_eq`].

use std::fmt;

use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::tokens::{RandomError, fill_random};

/// A secret string (token, code, CSRF token, credential). Wiped on drop.
#[derive(Clone, Default)]
pub struct SecretString(String);

impl SecretString {
    /// Wraps `value`. The caller's original allocation is moved, not copied.
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The secret. Never log or format it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Length in bytes (not secret).
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Unwraps the value. The returned `String` is no longer wiped on drop.
    pub fn into_unprotected(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(<redacted>)")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for SecretString {}

/// Secret bytes (plaintext, private keys, derived keys). Wiped on drop.
#[derive(Clone, Default)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    pub fn new(value: Vec<u8>) -> Self {
        Self(value)
    }

    /// The secret. Never log or format it.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Unwraps the value. The returned `Vec` is no longer wiped on drop.
    pub fn into_unprotected(mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

impl From<Vec<u8>> for SecretBytes {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBytes(<{} bytes redacted>)", self.0.len())
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for SecretBytes {}

/// A 256-bit symmetric key. Wiped on drop.
#[derive(Clone)]
pub struct Key32([u8; 32]);

impl Key32 {
    pub const LEN: usize = 32;

    /// A fresh key from the operating system's CSPRNG (through AWS-LC).
    pub fn generate() -> Result<Self, RandomError> {
        let mut key = Self([0; 32]);
        fill_random(&mut key.0)?;
        Ok(key)
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// `None` unless `bytes` is exactly 32 bytes long.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let array: [u8; 32] = bytes.try_into().ok()?;
        Some(Self(array))
    }

    /// The key. Never log or format it.
    pub const fn expose(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Key32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key32(<redacted>)")
    }
}

impl Drop for Key32 {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for Key32 {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_value() {
        let s = SecretString::from("synthetic-canary-value");
        let b = SecretBytes::from(b"synthetic-canary-value".to_vec());
        let k = Key32::from_bytes([0x41; 32]);
        for text in [format!("{s:?}"), format!("{b:?}"), format!("{k:?}")] {
            assert!(!text.contains("canary"), "{text}");
            assert!(!text.contains("AAAA"), "{text}");
            assert!(!text.contains("65, 65"), "{text}");
        }
    }

    #[test]
    fn key_from_slice_requires_32_bytes() {
        assert!(Key32::from_slice(&[0; 31]).is_none());
        assert!(Key32::from_slice(&[0; 33]).is_none());
        assert!(Key32::from_slice(&[0; 32]).is_some());
        let a = Key32::generate().map(|k| *k.expose());
        let b = Key32::generate().map(|k| *k.expose());
        assert!(matches!((a, b), (Ok(a), Ok(b)) if a != b));
    }
}
