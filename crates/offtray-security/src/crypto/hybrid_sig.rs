//! Hybrid signatures: Ed25519 (RFC 8032) AND ML-DSA-65 (FIPS 204), both
//! must verify.
//!
//! ```text
//! public key  (1985) = 0x01 || Ed25519 public key (32) || ML-DSA-65 public key (1952)
//! private key   (65) = 0x01 || Ed25519 seed (32)       || ML-DSA-65 seed xi (32, FIPS 204 KeyGen)
//! signature   (3374) = 0x01 || Ed25519 signature (64)  || ML-DSA-65 signature (3309)
//! signed message M'  = "offtray-hybrid-sig-v1/Ed25519+ML-DSA-65" || 0x00
//!                      || len(context) (1 byte) || context || message
//! ```
//!
//! Both algorithms sign the same `M'` (pure Ed25519; pure ML-DSA with an
//! empty FIPS 204 context string). [`hybrid_verify`] returns true only if the
//! encoding is exact and BOTH signatures verify; it never errors on bad
//! input. The domain prefix keeps either half from being reused as a plain
//! signature over `message`, and `context` separates uses (e.g.
//! `"update-manifest"`, `"backup-manifest"`). This is the AND-composition of
//! the composite-signature drafts (draft-ietf-lamps-pq-composite-sigs), with
//! a project-specific domain separator instead of their OID prefix.

use aws_lc_rs::signature::{
    ED25519, Ed25519KeyPair, KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair, UnparsedPublicKey,
};
use zeroize::Zeroizing;

use super::CryptoError;
use crate::secret::SecretBytes;
use crate::tokens::fill_random;

const V1: u8 = 0x01;
const ED_PK: usize = 32;
const ED_SEED: usize = 32;
const ED_SIG: usize = 64;
const MLDSA_PK: usize = 1952;
const MLDSA_SEED: usize = 32;
const MLDSA_SIG: usize = 3309;

pub const HYBRID_SIG_PUBLIC_KEY_BYTES: usize = 1 + ED_PK + MLDSA_PK;
pub const HYBRID_SIG_PRIVATE_KEY_BYTES: usize = 1 + ED_SEED + MLDSA_SEED;
pub const HYBRID_SIGNATURE_BYTES: usize = 1 + ED_SIG + MLDSA_SIG;
/// Longest `context` (bytes).
pub const MAX_CONTEXT_BYTES: usize = 255;

const SIG_LABEL: &[u8] = b"offtray-hybrid-sig-v1/Ed25519+ML-DSA-65";

/// A hybrid signing key pair in the documented encodings.
#[derive(Debug, Clone)]
pub struct HybridSigningKeyPair {
    pub public_key: Vec<u8>,
    pub private_key: SecretBytes,
}

impl HybridSigningKeyPair {
    pub fn generate() -> Result<Self, CryptoError> {
        let mut private_key = Zeroizing::new(vec![0u8; HYBRID_SIG_PRIVATE_KEY_BYTES]);
        private_key[0] = V1;
        fill_random(&mut private_key[1..])?;
        let public_key = hybrid_signing_public_key_from_private(&private_key)?;
        Ok(Self {
            public_key,
            private_key: SecretBytes::new(private_key.to_vec()),
        })
    }
}

struct Keys {
    ed: Ed25519KeyPair,
    ml: PqdsaKeyPair,
}

fn parse_private(private_key: &[u8]) -> Result<Keys, CryptoError> {
    const E: CryptoError = CryptoError::Format("hybrid signing key");
    if private_key.len() != HYBRID_SIG_PRIVATE_KEY_BYTES || private_key[0] != V1 {
        return Err(E);
    }
    let ed = Ed25519KeyPair::from_seed_unchecked(&private_key[1..=ED_SEED]).map_err(|_| E)?;
    let ml =
        PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, &private_key[1 + ED_SEED..]).map_err(|_| E)?;
    Ok(Keys { ed, ml })
}

fn signed_message(message: &[u8], context: &[u8]) -> Option<Vec<u8>> {
    let len = u8::try_from(context.len()).ok()?;
    let mut m = Vec::with_capacity(SIG_LABEL.len() + 2 + context.len() + message.len());
    m.extend_from_slice(SIG_LABEL);
    m.push(0);
    m.push(len);
    m.extend_from_slice(context);
    m.extend_from_slice(message);
    Some(m)
}

/// The encoded public key of an encoded private key.
pub fn hybrid_signing_public_key_from_private(private_key: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let keys = parse_private(private_key)?;
    let mut pk = Vec::with_capacity(HYBRID_SIG_PUBLIC_KEY_BYTES);
    pk.push(V1);
    pk.extend_from_slice(keys.ed.public_key().as_ref());
    pk.extend_from_slice(keys.ml.public_key().as_ref());
    if pk.len() != HYBRID_SIG_PUBLIC_KEY_BYTES {
        return Err(CryptoError::Internal);
    }
    Ok(pk)
}

/// Signs `message` under `context` (at most 255 bytes) with both algorithms.
pub fn hybrid_sign(
    private_key: &[u8],
    message: &[u8],
    context: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let keys = parse_private(private_key)?;
    let m = signed_message(message, context).ok_or(CryptoError::Format("signature context"))?;
    let ed_sig = keys.ed.sign(&m);
    let mut ml_sig = vec![0u8; MLDSA_SIG];
    let n = keys
        .ml
        .sign(&m, &mut ml_sig)
        .map_err(|_| CryptoError::Internal)?;
    if n != MLDSA_SIG || ed_sig.as_ref().len() != ED_SIG {
        return Err(CryptoError::Internal);
    }
    let mut sig = Vec::with_capacity(HYBRID_SIGNATURE_BYTES);
    sig.push(V1);
    sig.extend_from_slice(ed_sig.as_ref());
    sig.extend_from_slice(&ml_sig);
    Ok(sig)
}

/// True only if every encoding is exact and BOTH signatures verify.
pub fn hybrid_verify(public_key: &[u8], message: &[u8], signature: &[u8], context: &[u8]) -> bool {
    if public_key.len() != HYBRID_SIG_PUBLIC_KEY_BYTES || public_key[0] != V1 {
        return false;
    }
    if signature.len() != HYBRID_SIGNATURE_BYTES || signature[0] != V1 {
        return false;
    }
    let Some(m) = signed_message(message, context) else {
        return false;
    };
    let ed_ok = UnparsedPublicKey::new(&ED25519, &public_key[1..=ED_PK])
        .verify(&m, &signature[1..=ED_SIG])
        .is_ok();
    let ml_ok = UnparsedPublicKey::new(&ML_DSA_65, &public_key[1 + ED_PK..])
        .verify(&m, &signature[1 + ED_SIG..])
        .is_ok();
    ed_ok & ml_ok
}
