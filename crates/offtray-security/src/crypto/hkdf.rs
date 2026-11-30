//! HKDF-SHA-512 (RFC 5869) from AWS-LC.

use aws_lc_rs::hkdf::{HKDF_SHA512, KeyType, Salt};

use super::CryptoError;

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// Fills `out` (at most 255 * 64 bytes) with
/// `HKDF-Expand(HKDF-Extract(salt, ikm), info, out.len())` using SHA-512.
/// `info` parts are concatenated as given.
pub fn hkdf_sha512(
    salt: &[u8],
    ikm: &[u8],
    info: &[&[u8]],
    out: &mut [u8],
) -> Result<(), CryptoError> {
    let prk = Salt::new(HKDF_SHA512, salt).extract(ikm);
    prk.expand(info, Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .map_err(|_| CryptoError::Internal)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use aws_lc_rs::hmac;

    use super::*;

    /// Cross-check against the RFC 5869 definition computed with HMAC-SHA-512
    /// directly: PRK = HMAC(salt, IKM); T(1) = HMAC(PRK, info || 0x01);
    /// T(2) = HMAC(PRK, T(1) || info || 0x02).
    #[test]
    fn matches_rfc5869_definition() {
        let salt = b"synthetic salt";
        let ikm = b"synthetic input keying material";
        let info: &[&[u8]] = &[b"part-a", b"part-b"];
        let mut out = [0u8; 100];
        hkdf_sha512(salt, ikm, info, &mut out).unwrap();

        let prk = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA512, salt), ikm);
        let prk_key = hmac::Key::new(hmac::HMAC_SHA512, prk.as_ref());
        let mut t1 = hmac::Context::with_key(&prk_key);
        t1.update(b"part-apart-b\x01");
        let t1 = t1.sign();
        let mut t2 = hmac::Context::with_key(&prk_key);
        t2.update(t1.as_ref());
        t2.update(b"part-apart-b\x02");
        let t2 = t2.sign();
        assert_eq!(&out[..64], t1.as_ref());
        assert_eq!(&out[64..], &t2.as_ref()[..36]);
    }
}
