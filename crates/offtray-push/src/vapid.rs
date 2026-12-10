//! Voluntary Application Server Identification (RFC 8292): an ES256 JWT
//! signed with the server's P-256 key, sent as
//! `Authorization: vapid t=<JWT>, k=<public key>`.
//!
//! - Header: `{"typ":"JWT","alg":"ES256"}`.
//! - Claims: `aud` (the push resource's origin, `https://host`), `exp`
//!   ([`JWT_LIFETIME`] from now, at most 24 hours by RFC 8292 section 2) and
//!   `sub`, always [`VAPID_SUBJECT`]: a `mailto:` URI at a reserved
//!   (`.invalid`) domain, so the owner's address never reaches a push
//!   service. RFC 8292 makes `sub` optional contact information; some push
//!   services insist on its presence, which is why it is sent at all.
//! - Signature: ECDSA P-256 with SHA-256, the fixed 64-octet `r || s` form
//!   JWS requires (RFC 7518 section 3.4), from AWS-LC.
//!
//! The private key is generated locally (AWS-LC's CSPRNG) and leaves this
//! module only as [`VapidKey::to_secret`], which the server puts in its
//! secret store; the public key is the browser's `applicationServerKey`.

use std::fmt;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    self, ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::b64;

/// The `sub` claim of every token: contact information that identifies no
/// one (RFC 2606 reserves `.invalid`).
pub const VAPID_SUBJECT: &str = "mailto:push@offtray.invalid";
/// How long a token is valid.
pub const JWT_LIFETIME: Duration = Duration::from_hours(12);
/// Prefix of the secret-store form of the key (versioned).
const SECRET_PREFIX: &str = "vapid-p256-pkcs8.v1:";

/// Why a key could not be made, read or used. Carries no key material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VapidError {
    #[error("the stored VAPID key is not in the expected format")]
    Format,
    #[error("the stored VAPID key was rejected")]
    Rejected,
    #[error("the token is malformed")]
    Malformed,
    #[error("the token signature does not verify")]
    Signature,
    #[error("the cryptographic library failed")]
    Crypto,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
struct JwtHeader<'a> {
    typ: &'a str,
    alg: &'a str,
}

/// The claims of a VAPID token.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VapidClaims {
    pub aud: String,
    pub exp: u64,
    pub sub: String,
}

/// The server's VAPID key pair.
pub struct VapidKey {
    pair: EcdsaKeyPair,
    pkcs8: Zeroizing<Vec<u8>>,
    public: String,
}

impl fmt::Debug for VapidKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VapidKey")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

impl VapidKey {
    /// A fresh key pair.
    pub fn generate() -> Result<Self, VapidError> {
        let doc =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| VapidError::Crypto)?;
        Self::from_pkcs8(Zeroizing::new(doc.as_ref().to_vec()))
    }

    fn from_pkcs8(pkcs8: Zeroizing<Vec<u8>>) -> Result<Self, VapidError> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8)
            .map_err(|_| VapidError::Rejected)?;
        let public = b64::encode(pair.public_key().as_ref());
        Ok(Self {
            pair,
            pkcs8,
            public,
        })
    }

    /// Reads the form written by [`Self::to_secret`].
    pub fn from_secret(stored: &str) -> Result<Self, VapidError> {
        let encoded = stored
            .strip_prefix(SECRET_PREFIX)
            .ok_or(VapidError::Format)?;
        let bytes = b64::decode(encoded).ok_or(VapidError::Format)?;
        Self::from_pkcs8(Zeroizing::new(bytes))
    }

    /// The secret-store form: a version prefix and the PKCS#8 document in
    /// base64url.
    pub fn to_secret(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{SECRET_PREFIX}{}", b64::encode(&self.pkcs8)))
    }

    /// The public key (uncompressed P-256 point, base64url): the browser's
    /// `applicationServerKey` and the `k` parameter of the header.
    pub fn public_key(&self) -> &str {
        &self.public
    }

    /// A signed token for `audience` (`https://host` of the push resource).
    pub fn token(&self, audience: &str, expires_at_unix: u64) -> Result<String, VapidError> {
        let header = serde_json::to_vec(&JwtHeader {
            typ: "JWT",
            alg: "ES256",
        })
        .map_err(|_| VapidError::Crypto)?;
        let claims = serde_json::to_vec(&VapidClaims {
            aud: audience.to_owned(),
            exp: expires_at_unix,
            sub: VAPID_SUBJECT.to_owned(),
        })
        .map_err(|_| VapidError::Crypto)?;
        let signing_input = format!("{}.{}", b64::encode(&header), b64::encode(&claims));
        let sig = self
            .pair
            .sign(&SystemRandom::new(), signing_input.as_bytes())
            .map_err(|_| VapidError::Crypto)?;
        Ok(format!("{signing_input}.{}", b64::encode(sig.as_ref())))
    }

    /// The `Authorization` header value (RFC 8292 section 3).
    pub fn authorization(
        &self,
        audience: &str,
        expires_at_unix: u64,
    ) -> Result<String, VapidError> {
        Ok(format!(
            "vapid t={}, k={}",
            self.token(audience, expires_at_unix)?,
            self.public
        ))
    }
}

/// Verifies a token against a public key (uncompressed point) and returns
/// its claims: what a push service does. Used by tests and fakes.
pub fn verify_token(token: &str, public_key: &[u8]) -> Result<VapidClaims, VapidError> {
    let mut parts = token.split('.');
    let (Some(h), Some(c), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(VapidError::Malformed);
    };
    let header: serde_json::Value =
        serde_json::from_slice(&b64::decode(h).ok_or(VapidError::Malformed)?)
            .map_err(|_| VapidError::Malformed)?;
    if header.get("alg").and_then(|v| v.as_str()) != Some("ES256") {
        return Err(VapidError::Malformed);
    }
    let sig = b64::decode(s).ok_or(VapidError::Malformed)?;
    signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public_key)
        .verify(format!("{h}.{c}").as_bytes(), &sig)
        .map_err(|_| VapidError::Signature)?;
    serde_json::from_slice(&b64::decode(c).ok_or(VapidError::Malformed)?)
        .map_err(|_| VapidError::Malformed)
}

/// Splits an `Authorization: vapid t=..., k=...` value into token and key.
pub fn parse_authorization(value: &str) -> Option<(&str, &str)> {
    let rest = value.strip_prefix("vapid ")?;
    let mut t = None;
    let mut k = None;
    for part in rest.split(',') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("t=") {
            t = Some(v);
        } else if let Some(v) = part.strip_prefix("k=") {
            k = Some(v);
        }
    }
    Some((t?, k?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn token_verifies_and_carries_the_placeholder_subject() {
        let key = VapidKey::generate().unwrap();
        let public = b64::decode(key.public_key()).unwrap();
        assert_eq!(public.len(), 65);
        assert_eq!(public[0], 0x04);
        let auth = key
            .authorization("https://fcm.googleapis.com", 1_767_000_000)
            .unwrap();
        let (t, k) = parse_authorization(&auth).unwrap();
        assert_eq!(k, key.public_key());
        let claims = verify_token(t, &public).unwrap();
        assert_eq!(
            claims,
            VapidClaims {
                aud: "https://fcm.googleapis.com".to_owned(),
                exp: 1_767_000_000,
                sub: VAPID_SUBJECT.to_owned(),
            }
        );
        let header: serde_json::Value =
            serde_json::from_slice(&b64::decode(t.split('.').next().unwrap()).unwrap()).unwrap();
        assert_eq!(header, serde_json::json!({"typ": "JWT", "alg": "ES256"}));
        // The fixed-size JWS signature, not DER.
        assert_eq!(
            b64::decode(t.rsplit('.').next().unwrap()).unwrap().len(),
            64
        );
        assert!(VAPID_SUBJECT.ends_with(".invalid"));
    }

    #[test]
    fn secret_form_round_trips_and_is_checked() {
        let key = VapidKey::generate().unwrap();
        let stored = key.to_secret();
        let again = VapidKey::from_secret(&stored).unwrap();
        assert_eq!(again.public_key(), key.public_key());
        assert!(!format!("{key:?}").contains(&stored[SECRET_PREFIX.len()..]));
        assert_eq!(
            VapidKey::from_secret("something else").unwrap_err(),
            VapidError::Format
        );
        assert_eq!(
            VapidKey::from_secret(&format!("{SECRET_PREFIX}AAAA")).unwrap_err(),
            VapidError::Rejected
        );
    }

    #[test]
    fn tampering_and_other_keys_fail() {
        let key = VapidKey::generate().unwrap();
        let other = VapidKey::generate().unwrap();
        let t = key.token("https://web.push.apple.com", 1).unwrap();
        assert_eq!(
            verify_token(&t, &b64::decode(other.public_key()).unwrap()),
            Err(VapidError::Signature)
        );
        let mut parts: Vec<&str> = t.split('.').collect();
        let forged = b64::encode(br#"{"aud":"https://evil.example","exp":1,"sub":"x"}"#);
        parts[1] = &forged;
        assert_eq!(
            verify_token(&parts.join("."), &b64::decode(key.public_key()).unwrap()),
            Err(VapidError::Signature)
        );
        assert_eq!(verify_token("a.b", &[]), Err(VapidError::Malformed));
    }
}
