//! Random tokens, constant-time comparison and token hashing.
//!
//! Randomness is AWS-LC's CSPRNG (`aws_lc_rs::rand`), seeded from the
//! operating system. Token hashes are SHA-384; MACs are HMAC-SHA-512.

use std::fmt;

use aws_lc_rs::{constant_time, digest, hmac, rand};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::secret::SecretString;

/// Bytes in a bearer token: 256 bits.
pub const TOKEN_BYTES: usize = 32;
/// Characters of a [`TOKEN_BYTES`] token in base64url without padding.
pub const TOKEN_CHARS: usize = 43;

/// The CSPRNG failed. Nothing sensible can continue; callers surface a
/// generic internal error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the random number generator failed")]
pub struct RandomError;

/// Fills `buf` from the CSPRNG.
pub fn fill_random(buf: &mut [u8]) -> Result<(), RandomError> {
    rand::fill(buf).map_err(|_| RandomError)
}

/// base64url without padding.
pub fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes base64url without padding; `None` for anything else.
pub fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// A 256-bit random bearer token, base64url without padding (43 characters).
pub fn random_token() -> Result<SecretString, RandomError> {
    random_token_with(TOKEN_BYTES)
}

/// A random token of `bytes` bytes (16-1024), base64url without padding.
pub fn random_token_with(bytes: usize) -> Result<SecretString, RandomError> {
    let n = bytes.clamp(16, 1024);
    let mut buf = zeroize::Zeroizing::new(vec![0u8; n]);
    fill_random(&mut buf)?;
    Ok(SecretString::new(b64url(&buf)))
}

/// A random, non-secret identifier: 128 bits, base64url (22 characters).
/// Matches the contract's opaque id pattern (`[A-Za-z0-9_-]{1,64}`).
pub fn random_id() -> Result<String, RandomError> {
    let mut buf = [0u8; 16];
    fill_random(&mut buf)?;
    Ok(b64url(&buf))
}

/// True for a base64url string of `min_len..=max_len` characters. A cheap
/// filter applied before hashing or looking anything up.
pub fn is_well_formed_token(value: &str, min_len: usize, max_len: usize) -> bool {
    (min_len..=max_len).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Constant-time equality. Both inputs are hashed to SHA-384 first and the
/// digests compared with AWS-LC's constant-time comparison, so neither the
/// content nor the length of the expected value leaks through timing.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = sha384(a);
    let hb = sha384(b);
    constant_time::verify_slices_are_equal(&ha, &hb).is_ok() && a.len() == b.len()
}

/// SHA-384.
pub fn sha384(data: &[u8]) -> [u8; 48] {
    let d = digest::digest(&digest::SHA384, data);
    let mut out = [0u8; 48];
    out.copy_from_slice(d.as_ref());
    out
}

/// SHA-384 over several parts, each prefixed with its length (u32 BE), after
/// a domain-separation label.
pub(crate) fn sha384_labelled(label: &str, parts: &[&[u8]]) -> [u8; 48] {
    let mut ctx = digest::Context::new(&digest::SHA384);
    ctx.update(label.as_bytes());
    ctx.update(&[0]);
    for p in parts {
        ctx.update(&len_prefix(p.len()));
        ctx.update(p);
    }
    let mut out = [0u8; 48];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

fn len_prefix(len: usize) -> [u8; 4] {
    u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes()
}

/// SHA-384 of a bearer token: the only form of a session token that is ever
/// stored. 48 bytes; [`TokenHash::to_base64url`] gives 64 characters.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TokenHash([u8; 48]);

impl TokenHash {
    pub const fn from_bytes(bytes: [u8; 48]) -> Self {
        Self(bytes)
    }

    /// `None` unless `bytes` is exactly 48 bytes.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        Some(Self(bytes.try_into().ok()?))
    }

    pub const fn as_bytes(&self) -> &[u8; 48] {
        &self.0
    }

    pub fn to_base64url(&self) -> String {
        b64url(&self.0)
    }

    /// Constant-time comparison.
    pub fn ct_eq(&self, other: &Self) -> bool {
        constant_time::verify_slices_are_equal(&self.0, &other.0).is_ok()
    }
}

impl fmt::Debug for TokenHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not secret, but there is no reason to print it in full.
        let s = self.to_base64url();
        write!(f, "TokenHash({}…)", s.get(..8).unwrap_or(""))
    }
}

/// SHA-384 of a token (no label: identical to the legacy `hashToken`).
pub fn hash_token(token: &str) -> TokenHash {
    TokenHash(sha384(token.as_bytes()))
}

/// HMAC-SHA-512 over length-prefixed parts (u32 BE length before each), so
/// `("ab","c")` and `("a","bc")` never collide.
pub fn hmac_sha512(key: &[u8], parts: &[&[u8]]) -> [u8; 64] {
    let key = hmac::Key::new(hmac::HMAC_SHA512, key);
    let mut ctx = hmac::Context::with_key(&key);
    for p in parts {
        ctx.update(&len_prefix(p.len()));
        ctx.update(p);
    }
    let mut out = [0u8; 64];
    out.copy_from_slice(ctx.sign().as_ref());
    out
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        bytes.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    #[test]
    fn random_token_is_256_bit_base64url_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            let t = random_token().map(SecretString::into_unprotected);
            let Ok(t) = t else { panic!("rng") };
            assert_eq!(t.len(), TOKEN_CHARS);
            assert!(is_well_formed_token(&t, 43, 43));
            assert!(seen.insert(t));
        }
        let small = random_token_with(1).map(|t| t.len());
        assert_eq!(small, Ok(22), "clamped to 16 bytes");
    }

    #[test]
    fn constant_time_eq_is_exact() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn sha384_known_answer() {
        // FIPS 180-4 example "abc".
        assert_eq!(
            hex(&sha384(b"abc")),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded163\
             1a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        let t = "synthetic-token";
        assert_eq!(hash_token(t).to_base64url().len(), 64);
        assert!(!hash_token(t).to_base64url().contains(t));
    }

    #[test]
    fn hmac_sha512_known_answer() {
        // RFC 4231 test case 2, computed through the same AWS-LC API.
        let key = hmac::Key::new(hmac::HMAC_SHA512, b"Jefe");
        let tag = hmac::sign(&key, b"what do ya want for nothing?");
        assert_eq!(
            hex(tag.as_ref()),
            "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea250554\
             9758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"
        );
        // Length prefixing separates part boundaries.
        assert_ne!(
            hmac_sha512(b"k", &[b"ab", b"c"]),
            hmac_sha512(b"k", &[b"a", b"bc"])
        );
    }
}
