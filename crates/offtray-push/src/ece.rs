//! Message encryption for Web Push: the `aes128gcm` content coding of
//! RFC 8188 keyed as RFC 8291 describes.
//!
//! Wire format of an encrypted push message body (one record, RFC 8291
//! section 4):
//!
//! ```text
//! +-----------+--------+-----------+---------------------+---------------------------+
//! | salt (16) | rs (4) | idlen (1) | keyid = as_public   | AES-128-GCM(CEK, NONCE,   |
//! |           | BE u32 |   = 65    | (65, uncompressed   |   plaintext || 0x02 ||    |
//! |           |        |           |  P-256 point)       |   0x00 padding) || tag(16)|
//! +-----------+--------+-----------+---------------------+---------------------------+
//! ```
//!
//! Key schedule (all HKDF with SHA-256, every primitive from AWS-LC):
//!
//! ```text
//! ecdh_secret = ECDH(as_private, ua_public)              # fresh as_private per message
//! PRK_key     = HKDF-Extract(salt = auth_secret, IKM = ecdh_secret)
//! key_info    = "WebPush: info" || 0x00 || ua_public || as_public
//! IKM         = HKDF-Expand(PRK_key, key_info, 32)
//! PRK         = HKDF-Extract(salt, IKM)                  # salt: 16 random octets per message
//! CEK         = HKDF-Expand(PRK, "Content-Encoding: aes128gcm" || 0x00, 16)
//! NONCE       = HKDF-Expand(PRK, "Content-Encoding: nonce" || 0x00, 12)
//! ```
//!
//! Offtray pads every plaintext to [`PADDED_PLAINTEXT_LEN`] octets so the
//! push service sees the same body size for every message (RFC 8188
//! section 4.8): the size cannot tell a test from a new-mail notice or one
//! unread count from another.
//!
//! [`decrypt`] implements the receiving side (any number of records, any
//! `keyid`) for the RFC 8188 examples and for tests that check what a push
//! service would forward to a browser.

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ECDH_P256, PrivateKey, UnparsedPublicKey};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use zeroize::Zeroizing;

/// Length of an uncompressed P-256 point.
pub const P256_POINT_LEN: usize = 65;
/// Length of the subscription's authentication secret.
pub const AUTH_SECRET_LEN: usize = 16;
/// Length of the per-message salt.
pub const SALT_LEN: usize = 16;
/// Record size written in the header (RFC 8291 example value).
pub const RECORD_SIZE: u32 = 4096;
/// Every push plaintext is padded to this many octets (delimiter and zero
/// padding included) before encryption.
pub const PADDED_PLAINTEXT_LEN: usize = 128;
/// Largest plaintext [`encrypt`] accepts.
pub const MAX_PLAINTEXT_LEN: usize = PADDED_PLAINTEXT_LEN - 1;
/// Size of an encrypted push body: header (86) + padded plaintext + tag.
pub const ENCRYPTED_LEN: usize = SALT_LEN + 4 + 1 + P256_POINT_LEN + PADDED_PLAINTEXT_LEN + TAG_LEN;
const TAG_LEN: usize = 16;
const HEADER_LEN_MIN: usize = SALT_LEN + 4 + 1;

/// Why a message could not be encrypted or decrypted. Carries no key or
/// message material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EceError {
    #[error("the subscription public key is not an uncompressed P-256 point")]
    InvalidPublicKey,
    #[error("the authentication secret must be 16 octets")]
    InvalidAuthSecret,
    #[error("the plaintext is too long")]
    PlaintextTooLong,
    #[error("the encrypted body is malformed")]
    Malformed,
    #[error("the encrypted body could not be authenticated")]
    Decrypt,
    #[error("the cryptographic library failed")]
    Crypto,
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf<const N: usize>(salt: &[u8], ikm: &[u8], info: &[&[u8]]) -> Result<[u8; N], EceError> {
    let prk = Salt::new(HKDF_SHA256, salt).extract(ikm);
    let mut out = [0u8; N];
    prk.expand(info, Len(N))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| EceError::Crypto)?;
    Ok(out)
}

/// Content-encryption key and nonce of RFC 8188 section 2.2/2.3.
pub(crate) struct ContentKeys {
    pub cek: Zeroizing<[u8; 16]>,
    pub nonce: [u8; 12],
}

/// CEK and NONCE from the input keying material and the salt (RFC 8188).
pub(crate) fn content_keys(ikm: &[u8], salt: &[u8]) -> Result<ContentKeys, EceError> {
    let cek = Zeroizing::new(hkdf::<16>(salt, ikm, &[b"Content-Encoding: aes128gcm\0"])?);
    let nonce = hkdf::<12>(salt, ikm, &[b"Content-Encoding: nonce\0"])?;
    Ok(ContentKeys { cek, nonce })
}

/// The RFC 8291 input keying material from the ECDH secret.
pub(crate) fn webpush_ikm(
    ecdh_secret: &[u8],
    auth_secret: &[u8],
    ua_public: &[u8],
    as_public: &[u8],
) -> Result<Zeroizing<[u8; 32]>, EceError> {
    let ikm = hkdf::<32>(
        auth_secret,
        ecdh_secret,
        &[b"WebPush: info\0", ua_public, as_public],
    )?;
    Ok(Zeroizing::new(ikm))
}

fn ecdh(private: &PrivateKey, peer_public: &[u8]) -> Result<Zeroizing<Vec<u8>>, EceError> {
    agreement::agree(
        private,
        UnparsedPublicKey::new(&ECDH_P256, peer_public),
        EceError::InvalidPublicKey,
        |secret| Ok(Zeroizing::new(secret.to_vec())),
    )
}

fn nonce_for(base: &[u8; 12], seq: u64) -> Nonce {
    let mut n = *base;
    for (i, b) in seq.to_be_bytes().iter().enumerate() {
        n[4 + i] ^= b;
    }
    Nonce::assume_unique_for_key(n)
}

fn check_keys(ua_public: &[u8], auth_secret: &[u8]) -> Result<(), EceError> {
    if ua_public.len() != P256_POINT_LEN || ua_public.first() != Some(&0x04) {
        return Err(EceError::InvalidPublicKey);
    }
    if auth_secret.len() != AUTH_SECRET_LEN {
        return Err(EceError::InvalidAuthSecret);
    }
    Ok(())
}

/// Encrypts `plaintext` for the subscription (`ua_public`, `auth_secret`)
/// with a fresh sender key and salt, padded to [`PADDED_PLAINTEXT_LEN`].
pub fn encrypt(
    ua_public: &[u8],
    auth_secret: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, EceError> {
    check_keys(ua_public, auth_secret)?;
    let as_private = PrivateKey::generate(&ECDH_P256).map_err(|_| EceError::Crypto)?;
    let mut salt = [0u8; SALT_LEN];
    aws_lc_rs::rand::fill(&mut salt).map_err(|_| EceError::Crypto)?;
    encrypt_with(
        &as_private,
        &salt,
        ua_public,
        auth_secret,
        plaintext,
        PADDED_PLAINTEXT_LEN,
    )
}

/// [`encrypt`] with a given sender key, salt and padded length (the RFC
/// test vector uses no padding: `padded_len = plaintext.len() + 1`).
pub(crate) fn encrypt_with(
    as_private: &PrivateKey,
    salt: &[u8; SALT_LEN],
    ua_public: &[u8],
    auth_secret: &[u8],
    plaintext: &[u8],
    padded_len: usize,
) -> Result<Vec<u8>, EceError> {
    check_keys(ua_public, auth_secret)?;
    if plaintext.len() >= padded_len || padded_len + TAG_LEN > RECORD_SIZE as usize {
        return Err(EceError::PlaintextTooLong);
    }
    let as_public = as_private
        .compute_public_key()
        .map_err(|_| EceError::Crypto)?;
    let as_public = as_public.as_ref();
    if as_public.len() != P256_POINT_LEN {
        return Err(EceError::Crypto);
    }
    let secret = ecdh(as_private, ua_public)?;
    let ikm = webpush_ikm(&secret, auth_secret, ua_public, as_public)?;
    let keys = content_keys(ikm.as_ref(), salt)?;

    let mut body = Vec::with_capacity(HEADER_LEN_MIN + P256_POINT_LEN + padded_len + TAG_LEN);
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(65); // idlen: the length of as_public
    body.extend_from_slice(as_public);

    let mut record = Zeroizing::new(Vec::with_capacity(padded_len + TAG_LEN));
    record.extend_from_slice(plaintext);
    record.push(0x02);
    record.resize(padded_len, 0);
    let key = LessSafeKey::new(
        UnboundKey::new(&AES_128_GCM, keys.cek.as_ref()).map_err(|_| EceError::Crypto)?,
    );
    key.seal_in_place_append_tag(nonce_for(&keys.nonce, 0), Aad::empty(), &mut *record)
        .map_err(|_| EceError::Crypto)?;
    body.extend_from_slice(&record);
    Ok(body)
}

/// A parsed RFC 8188 header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header<'a> {
    pub salt: &'a [u8],
    pub record_size: u32,
    pub key_id: &'a [u8],
}

/// Splits an `aes128gcm` body into its header and the records.
pub fn parse_header(body: &[u8]) -> Result<(Header<'_>, &[u8]), EceError> {
    if body.len() < HEADER_LEN_MIN {
        return Err(EceError::Malformed);
    }
    let (salt, rest) = body.split_at(SALT_LEN);
    let rs = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
    let idlen = usize::from(rest[4]);
    let rest = &rest[5..];
    if rest.len() < idlen || rs < 18 {
        return Err(EceError::Malformed);
    }
    let (key_id, records) = rest.split_at(idlen);
    Ok((
        Header {
            salt,
            record_size: rs,
            key_id,
        },
        records,
    ))
}

/// Decrypts an `aes128gcm` body with the input keying material (RFC 8188
/// section 2): every record, padding removed, delimiters checked.
pub fn decrypt(ikm: &[u8], body: &[u8]) -> Result<Vec<u8>, EceError> {
    let (header, records) = parse_header(body)?;
    let keys = content_keys(ikm, header.salt)?;
    let key = LessSafeKey::new(
        UnboundKey::new(&AES_128_GCM, keys.cek.as_ref()).map_err(|_| EceError::Crypto)?,
    );
    let rs = header.record_size as usize;
    if records.is_empty() {
        return Err(EceError::Malformed);
    }
    let chunks: Vec<&[u8]> = records.chunks(rs).collect();
    let mut out = Vec::new();
    for (seq, chunk) in chunks.iter().enumerate() {
        let last = seq + 1 == chunks.len();
        if chunk.len() <= TAG_LEN {
            return Err(EceError::Malformed);
        }
        let mut buf = Zeroizing::new(chunk.to_vec());
        let plain = key
            .open_in_place(nonce_for(&keys.nonce, seq as u64), Aad::empty(), &mut buf)
            .map_err(|_| EceError::Decrypt)?;
        let Some(delim) = plain.iter().rposition(|&b| b != 0) else {
            return Err(EceError::Malformed);
        };
        match (plain[delim], last) {
            (0x02, true) | (0x01, false) => out.extend_from_slice(&plain[..delim]),
            _ => return Err(EceError::Malformed),
        }
    }
    Ok(out)
}

/// The receiving side of RFC 8291: decrypts a push message body with the
/// subscription's private key (`ua_private`, 32 octets), public key and
/// authentication secret. What a browser does; used by tests and fakes.
pub fn decrypt_push(
    ua_private: &[u8],
    ua_public: &[u8],
    auth_secret: &[u8],
    body: &[u8],
) -> Result<Vec<u8>, EceError> {
    check_keys(ua_public, auth_secret)?;
    let (header, _) = parse_header(body)?;
    if header.key_id.len() != P256_POINT_LEN {
        return Err(EceError::Malformed);
    }
    let private = PrivateKey::from_private_key(&ECDH_P256, ua_private)
        .map_err(|_| EceError::InvalidPublicKey)?;
    let secret = ecdh(&private, header.key_id)?;
    let ikm = webpush_ikm(&secret, auth_secret, ua_public, header.key_id)?;
    decrypt(ikm.as_ref(), body)
}

/// Whether `bytes` is an uncompressed point on P-256 (the `p256dh` key of a
/// subscription). Checked by attempting a key agreement with a throwaway
/// key, which makes AWS-LC parse and validate the point.
pub fn is_valid_p256_point(bytes: &[u8]) -> bool {
    if bytes.len() != P256_POINT_LEN || bytes.first() != Some(&0x04) {
        return false;
    }
    let Ok(throwaway) = PrivateKey::generate(&ECDH_P256) else {
        return false;
    };
    ecdh(&throwaway, bytes).is_ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::b64;

    fn private_bytes(k: &PrivateKey) -> Vec<u8> {
        use aws_lc_rs::encoding::{AsBigEndian, EcPrivateKeyBin};
        let b: EcPrivateKeyBin<'static> = k.as_be_bytes().unwrap();
        b.as_ref().to_vec()
    }

    fn d(s: &str) -> Vec<u8> {
        b64::decode(&s.replace([' ', '\n'], "")).unwrap()
    }

    // RFC 8291, section 5 and Appendix A.
    const AS_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const AS_PUBLIC: &str =
        "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8";
    const UA_PRIVATE: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
    const UA_PUBLIC: &str =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const PLAINTEXT: &[u8] = b"When I grow up, I want to be a watermelon";
    const BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml\
                        mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT\
                        pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

    #[test]
    fn rfc8291_intermediate_values() {
        let as_private = PrivateKey::from_private_key(&ECDH_P256, &d(AS_PRIVATE)).unwrap();
        assert_eq!(
            as_private.compute_public_key().unwrap().as_ref(),
            d(AS_PUBLIC).as_slice()
        );
        let secret = ecdh(&as_private, &d(UA_PUBLIC)).unwrap();
        assert_eq!(*secret, d("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"));
        // PRK_key = HKDF-Extract(auth, ecdh) = HMAC-SHA-256(auth, ecdh).
        let tag = aws_lc_rs::hmac::sign(
            &aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &d(AUTH)),
            &secret,
        );
        assert_eq!(
            tag.as_ref(),
            d("Snr3JMxaHVDXHWJn5wdC52WjpCtd2EIEGBykDcZW32k").as_slice()
        );
        let ikm = webpush_ikm(&secret, &d(AUTH), &d(UA_PUBLIC), &d(AS_PUBLIC)).unwrap();
        assert_eq!(
            ikm.as_slice(),
            d("S4lYMb_L0FxCeq0WhDx813KgSYqU26kOyzWUdsXYyrg").as_slice()
        );
        let prk = aws_lc_rs::hmac::sign(
            &aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &d(SALT)),
            ikm.as_ref(),
        );
        assert_eq!(
            prk.as_ref(),
            d("09_eUZGrsvxChDCGRCdkLiDXrReGOEVeSCdCcPBSJSc").as_slice()
        );
        let keys = content_keys(ikm.as_ref(), &d(SALT)).unwrap();
        assert_eq!(keys.cek.as_slice(), d("oIhVW04MRdy2XN9CiKLxTg").as_slice());
        assert_eq!(keys.nonce.as_slice(), d("4h_95klXJ5E_qnoN").as_slice());
    }

    #[test]
    fn rfc8291_example_encrypts_exactly() {
        let as_private = PrivateKey::from_private_key(&ECDH_P256, &d(AS_PRIVATE)).unwrap();
        let salt: [u8; 16] = d(SALT).try_into().unwrap();
        let body = encrypt_with(
            &as_private,
            &salt,
            &d(UA_PUBLIC),
            &d(AUTH),
            PLAINTEXT,
            PLAINTEXT.len() + 1,
        )
        .unwrap();
        assert_eq!(body, d(BODY));
        // 86 header + 42 record + 16 tag. (The example's `Content-Length:
        // 145` line is one more than its own 144-octet body.)
        assert_eq!(body.len(), 144);
        // Header: salt, rs = 4096, idlen = 65, as_public (86 octets).
        assert_eq!(
            &body[..86],
            d(
                "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml\
               mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8"
            )
            .as_slice()
        );
        assert_eq!(
            &body[86..],
            d("8pfeW0KbunFT06SuDKoJH9Ql87S1QUrdirN6GcG7sFz1y1sqLgVi1VhjVkHsUoEsbI_0LpXMuGvnzQ")
                .as_slice()
        );
    }

    #[test]
    fn rfc8291_example_decrypts() {
        let plain = decrypt_push(&d(UA_PRIVATE), &d(UA_PUBLIC), &d(AUTH), &d(BODY)).unwrap();
        assert_eq!(plain, PLAINTEXT);
    }

    #[test]
    fn rfc8188_single_record_example() {
        // RFC 8188 section 3.1: "I am the walrus", rs 4096, empty keyid.
        let body = d("I1BsxtFttlv3u_Oo94xnmwAAEAAA-NAVub2qFgBEuQKRapoZu-IxkIva3MEB1PD-ly8Thjg");
        let ikm = d("yqdlZ-tYemfogSmv7Ws5PQ");
        let (header, _) = parse_header(&body).unwrap();
        assert_eq!(header.record_size, 4096);
        assert_eq!(header.key_id, b"");
        let keys = content_keys(&ikm, header.salt).unwrap();
        assert_eq!(keys.cek.as_slice(), d("_wniytB-ofscZDh4tbSjHw").as_slice());
        assert_eq!(keys.nonce.as_slice(), d("Bcs8gkIRKLI8GeI8").as_slice());
        assert_eq!(decrypt(&ikm, &body).unwrap(), b"I am the walrus");
    }

    #[test]
    fn rfc8188_multiple_records_example() {
        // RFC 8188 section 3.2: rs 25, keyid "a1", one padding octet in record one.
        let body = d(
            "uNCkWiNYzKTnBN9ji3-qWAAAABkCYTHOG8chz_gnvgOqdGYovxyjuqRyJFjEDyoF\
                      1Fvkj6hQPdPHI51OEUKEpgz3SsLWIqS_uA",
        );
        let (header, _) = parse_header(&body).unwrap();
        assert_eq!(header.record_size, 25);
        assert_eq!(header.key_id, b"a1");
        let plain = decrypt(&d("BO3ZVPxUlnLORbVGMpbT1Q"), &body).unwrap();
        assert_eq!(plain, b"I am the walrus");
    }

    #[test]
    fn round_trip_with_fixed_padding() {
        let ua = PrivateKey::generate(&ECDH_P256).unwrap();
        let ua_public = ua.compute_public_key().unwrap().as_ref().to_vec();
        let ua_private = private_bytes(&ua);
        let auth = [9u8; 16];
        let a = encrypt(&ua_public, &auth, br#"{"v":1,"kind":"test"}"#).unwrap();
        let b = encrypt(
            &ua_public,
            &auth,
            br#"{"v":1,"kind":"new_mail","count":12345}"#,
        )
        .unwrap();
        assert_eq!(a.len(), ENCRYPTED_LEN);
        assert_eq!(b.len(), ENCRYPTED_LEN, "every message has the same size");
        assert_ne!(a[..16], b[..16], "fresh salt per message");
        assert_ne!(a[21..86], b[21..86], "fresh sender key per message");
        let plain = decrypt_push(&ua_private, &ua_public, &auth, &a).unwrap();
        assert_eq!(plain, br#"{"v":1,"kind":"test"}"#);
        // Tampering is detected.
        let mut bad = b.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(
            decrypt_push(&ua_private, &ua_public, &auth, &bad),
            Err(EceError::Decrypt)
        );
        // The wrong authentication secret does not decrypt.
        assert_eq!(
            decrypt_push(&ua_private, &ua_public, &[1u8; 16], &b),
            Err(EceError::Decrypt)
        );
    }

    #[test]
    fn rejects_bad_inputs() {
        let ua = PrivateKey::generate(&ECDH_P256).unwrap();
        let ua_public = ua.compute_public_key().unwrap().as_ref().to_vec();
        assert_eq!(
            encrypt(&ua_public[..64], &[0; 16], b"x"),
            Err(EceError::InvalidPublicKey)
        );
        assert_eq!(
            encrypt(&ua_public, &[0; 15], b"x"),
            Err(EceError::InvalidAuthSecret)
        );
        assert_eq!(
            encrypt(&ua_public, &[0; 16], &[b'x'; MAX_PLAINTEXT_LEN + 1]),
            Err(EceError::PlaintextTooLong)
        );
        assert!(encrypt(&ua_public, &[0; 16], &[b'x'; MAX_PLAINTEXT_LEN]).is_ok());
        // A point not on the curve.
        let mut off_curve = ua_public.clone();
        off_curve[64] ^= 1;
        assert!(!is_valid_p256_point(&off_curve));
        assert_eq!(
            encrypt(&off_curve, &[0; 16], b"x"),
            Err(EceError::InvalidPublicKey)
        );
        assert!(is_valid_p256_point(&ua_public));
        assert!(!is_valid_p256_point(&[0x04; 65]));
        assert_eq!(parse_header(&[0; 10]), Err(EceError::Malformed));
    }
}
