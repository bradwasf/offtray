//! AEAD, hybrid KEM, hybrid signatures and Argon2id (port of the legacy
//! `crypto.test.ts`, plus known-answer and cross-implementation checks).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use aws_lc_rs::agreement::{self, PrivateKey, UnparsedPublicKey, X25519};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair};
use offtray_security::crypto::aead::{AEAD_OVERHEAD, aead_open, aead_seal};
use offtray_security::crypto::hybrid_kem::{
    HYBRID_KEM_CIPHERTEXT_BYTES, HYBRID_KEM_PRIVATE_KEY_BYTES, HYBRID_KEM_PUBLIC_KEY_BYTES,
    HybridKemKeyPair, hybrid_decapsulate, hybrid_encapsulate, hybrid_kem_public_key_from_private,
    open_from_recipient, seal_to_recipient,
};
use offtray_security::crypto::hybrid_sig::{
    HYBRID_SIG_PRIVATE_KEY_BYTES, HYBRID_SIG_PUBLIC_KEY_BYTES, HYBRID_SIGNATURE_BYTES,
    HybridSigningKeyPair, hybrid_sign, hybrid_signing_public_key_from_private, hybrid_verify,
};
use offtray_security::crypto::kdf::{
    ARGON2_ALGORITHM, ARGON2_VERSION, Argon2idParams, KdfError, derive_key_from_passphrase,
    derive_key_from_passphrase_async, generate_kdf_salt,
};
use offtray_security::crypto::{CryptoError, hkdf_sha512};
use offtray_security::tokens::fill_random;
use support::{flip, hex, unhex};

fn key() -> [u8; 32] {
    let mut k = [0u8; 32];
    fill_random(&mut k).unwrap();
    k
}

/* -------------------------------------------------------------------- AEAD */

const PT: &[u8] = b"synthetic plaintext for tests";
const AAD: &[u8] = b"context-a";

#[test]
fn aead_round_trips_with_a_fresh_nonce_each_time() {
    let k = key();
    let a = aead_seal(&k, PT, AAD).unwrap();
    let b = aead_seal(&k, PT, AAD).unwrap();
    assert_eq!(a[0], 1);
    assert_ne!(a[1..13], b[1..13], "nonces differ");
    assert_ne!(a, b);
    assert_eq!(a.len(), AEAD_OVERHEAD + PT.len());
    assert_eq!(aead_open(&k, &a, AAD).unwrap().expose(), PT);
    assert_eq!(
        aead_open(&k, &aead_seal(&k, b"", b"").unwrap(), b"")
            .unwrap()
            .expose(),
        b""
    );
    assert!(!a.windows(PT.len()).any(|w| w == PT), "plaintext visible");
}

#[test]
fn aead_rejects_tampering_anywhere_in_the_frame() {
    let k = key();
    let frame = aead_seal(&k, PT, AAD).unwrap();
    for i in 0..frame.len() {
        assert_eq!(
            aead_open(&k, &flip(&frame, i), AAD).unwrap_err(),
            CryptoError::Decrypt,
            "byte {i}"
        );
    }
    let mut v2 = frame.clone();
    v2[0] = 2;
    assert_eq!(
        aead_open(&k, &v2, AAD).unwrap_err(),
        CryptoError::Decrypt,
        "unknown version"
    );
    for len in [0, 1, 12, 28, frame.len() - 1] {
        assert_eq!(
            aead_open(&k, &frame[..len], AAD).unwrap_err(),
            CryptoError::Decrypt,
            "len {len}"
        );
    }
    let mut extended = frame.clone();
    extended.push(0);
    assert!(aead_open(&k, &extended, AAD).is_err());
}

#[test]
fn aead_rejects_wrong_key_wrong_aad_and_missing_aad() {
    let k = key();
    let frame = aead_seal(&k, PT, AAD).unwrap();
    assert!(aead_open(&key(), &frame, AAD).is_err());
    assert!(aead_open(&k, &frame, b"context-b").is_err());
    assert!(aead_open(&k, &frame, b"").is_err());
}

#[test]
fn aead_rejects_a_transplanted_nonce() {
    let k = key();
    let a = aead_seal(&k, PT, AAD).unwrap();
    let b = aead_seal(&k, PT, AAD).unwrap();
    let mut spliced = a[..13].to_vec();
    spliced.extend_from_slice(&b[13..]);
    assert!(aead_open(&k, &spliced, AAD).is_err());
}

#[test]
fn aead_refuses_bad_key_sizes() {
    assert_eq!(
        aead_seal(&[0; 16], PT, AAD).unwrap_err(),
        CryptoError::KeyLength(32)
    );
    assert_eq!(
        aead_open(&[0; 33], &[0; 40], AAD).unwrap_err(),
        CryptoError::KeyLength(32)
    );
}

/* ------------------------------------------------------------- primitives */

/// RFC 7748 section 6.1 through the same AWS-LC API the KEM uses.
#[test]
fn x25519_known_answer() {
    let alice = PrivateKey::from_private_key(
        &X25519,
        &unhex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"),
    )
    .unwrap();
    assert_eq!(
        hex(alice.compute_public_key().unwrap().as_ref()),
        "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
    );
    let bob_pub = unhex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let shared = agreement::agree(&alice, UnparsedPublicKey::new(&X25519, &bob_pub), (), |s| {
        Ok(hex(s))
    })
    .unwrap();
    assert_eq!(
        shared,
        "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
    );
}

/// RFC 8032 section 7.1, test 1, and the Ed25519 half of a hybrid key.
#[test]
fn ed25519_known_answer() {
    let seed = unhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
    let kp = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    assert_eq!(
        hex(kp.public_key().as_ref()),
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
    );
    assert_eq!(
        hex(kp.sign(b"").as_ref()),
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
    );
    let mut sk = vec![1u8];
    sk.extend_from_slice(&seed);
    sk.extend_from_slice(&[7u8; 32]);
    let pk = hybrid_signing_public_key_from_private(&sk).unwrap();
    assert_eq!(
        hex(&pk[1..33]),
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
    );
}

/* --------------------------------------------------------------- hybrid KEM */

#[test]
fn hybrid_kem_has_the_documented_sizes_and_round_trips() {
    let kp = HybridKemKeyPair::generate().unwrap();
    assert_eq!(kp.public_key.len(), HYBRID_KEM_PUBLIC_KEY_BYTES);
    assert_eq!(HYBRID_KEM_PUBLIC_KEY_BYTES, 1217);
    assert_eq!(kp.private_key.len(), HYBRID_KEM_PRIVATE_KEY_BYTES);
    assert_eq!(HYBRID_KEM_PRIVATE_KEY_BYTES, 2433);
    assert_eq!(
        hybrid_kem_public_key_from_private(kp.private_key.expose()).unwrap(),
        kp.public_key
    );
    let (ss, ct) = hybrid_encapsulate(&kp.public_key).unwrap();
    assert_eq!(ct.len(), HYBRID_KEM_CIPHERTEXT_BYTES);
    assert_eq!(HYBRID_KEM_CIPHERTEXT_BYTES, 1121);
    let ss2 = hybrid_decapsulate(kp.private_key.expose(), &ct).unwrap();
    assert_eq!(ss.expose(), ss2.expose());
    let (ss3, _) = hybrid_encapsulate(&kp.public_key).unwrap();
    assert_ne!(ss.expose(), ss3.expose());
    assert!(!format!("{kp:?} {ss:?}").contains(&hex(&ss.expose()[..8])));
}

/// FIPS 203: the expanded decapsulation key embeds `ek` and `H(ek)`.
#[test]
fn hybrid_kem_private_key_embeds_the_fips_203_structure() {
    let kp = HybridKemKeyPair::generate().unwrap();
    let dk = &kp.private_key.expose()[1..2401];
    assert_eq!(
        &dk[1152..2336],
        &kp.public_key[1..1185],
        "dk_PKE || ek || H(ek) || z"
    );
    let h = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA3_256, &kp.public_key[1..1185]);
    assert_eq!(&dk[2336..2368], h.as_ref());
    // Tampering with the embedded ek or H(ek) is detected on load.
    for i in [1 + 1152, 1 + 2000, 1 + 2340] {
        let bad = flip(kp.private_key.expose(), i);
        assert!(
            matches!(
                hybrid_kem_public_key_from_private(&bad),
                Err(CryptoError::Format(_))
            ),
            "byte {i}"
        );
    }
}

#[test]
fn hybrid_kem_tampering_either_half_changes_or_breaks_the_secret() {
    let kp = HybridKemKeyPair::generate().unwrap();
    let (ss, ct) = hybrid_encapsulate(&kp.public_key).unwrap();
    // ML-KEM half: implicit rejection yields a different secret.
    for i in [1, 5, 500, 1088] {
        let other = hybrid_decapsulate(kp.private_key.expose(), &flip(&ct, i)).unwrap();
        assert_ne!(other.expose(), ss.expose(), "ML-KEM byte {i}");
    }
    // X25519 half: a different secret (or an error for a low-order point).
    for i in [1089, 1092, 1120] {
        match hybrid_decapsulate(kp.private_key.expose(), &flip(&ct, i)) {
            Ok(other) => assert_ne!(other.expose(), ss.expose(), "X25519 byte {i}"),
            Err(e) => assert_eq!(e, CryptoError::Format("X25519 share")),
        }
    }
}

#[test]
fn hybrid_kem_other_recipient_derives_a_different_secret() {
    let kp = HybridKemKeyPair::generate().unwrap();
    let other = HybridKemKeyPair::generate().unwrap();
    let (ss, ct) = hybrid_encapsulate(&kp.public_key).unwrap();
    assert_ne!(
        hybrid_decapsulate(other.private_key.expose(), &ct)
            .unwrap()
            .expose(),
        ss.expose()
    );
}

#[test]
fn hybrid_kem_rejects_malformed_keys_and_ciphertexts() {
    let kp = HybridKemKeyPair::generate().unwrap();
    assert!(hybrid_encapsulate(&kp.public_key[1..]).is_err());
    assert!(hybrid_encapsulate(&flip(&kp.public_key, 0)).is_err());
    assert!(hybrid_encapsulate(&[]).is_err());
    let (_, ct) = hybrid_encapsulate(&kp.public_key).unwrap();
    assert!(hybrid_decapsulate(kp.private_key.expose(), &ct[..100]).is_err());
    assert!(hybrid_decapsulate(kp.private_key.expose(), &flip(&ct, 0)).is_err());
    assert!(hybrid_decapsulate(&kp.private_key.expose()[1..], &ct).is_err());
    // All-zero X25519 share (low-order point) is refused, RFC 7748 6.1.
    let mut zero = ct.clone();
    zero[1089..].fill(0);
    assert!(hybrid_decapsulate(kp.private_key.expose(), &zero).is_err());
    // An all-zero X25519 recipient key is refused at encapsulation.
    let mut zero_pk = kp.public_key.clone();
    zero_pk[1185..].fill(0);
    assert!(hybrid_encapsulate(&zero_pk).is_err());
}

#[test]
fn sealed_envelopes_round_trip_and_fail_closed_on_every_component() {
    let kp = HybridKemKeyPair::generate().unwrap();
    let msg = b"synthetic backup manifest";
    let aad = b"backup-v1";
    let env = seal_to_recipient(&kp.public_key, msg, aad).unwrap();
    assert_eq!(
        env.len(),
        1 + HYBRID_KEM_CIPHERTEXT_BYTES + AEAD_OVERHEAD + msg.len()
    );
    assert_eq!(
        open_from_recipient(kp.private_key.expose(), &env, aad)
            .unwrap()
            .expose(),
        msg
    );
    assert!(!env.windows(msg.len()).any(|w| w == msg));

    let open = |e: &[u8], a: &[u8]| open_from_recipient(kp.private_key.expose(), e, a);
    assert_eq!(
        open(&env, b"backup-v2").unwrap_err(),
        CryptoError::Decrypt,
        "wrong AAD"
    );
    assert_eq!(
        open(&env, b"").unwrap_err(),
        CryptoError::Decrypt,
        "missing AAD"
    );
    let components = [
        ("envelope version", 0),
        ("ML-KEM ciphertext", 1 + 10),
        ("ML-KEM ciphertext end", 1 + 1087),
        ("KEM ciphertext version", 1),
        ("X25519 share", 1 + 1 + 1088 + 5),
        ("AEAD version", 1 + 1121),
        ("AEAD nonce", 1 + 1121 + 3),
        ("AEAD body", 1 + 1121 + 13 + 2),
        ("AEAD tag", env.len() - 3),
    ];
    for (what, i) in components {
        assert_eq!(
            open(&flip(&env, i), aad).unwrap_err(),
            CryptoError::Decrypt,
            "{what}"
        );
    }
    assert_eq!(
        open(&env[..env.len() - 1], aad).unwrap_err(),
        CryptoError::Decrypt,
        "truncated"
    );
    assert_eq!(
        open(&env[..1 + 1121 + 28], aad).unwrap_err(),
        CryptoError::Decrypt,
        "short"
    );
    let other = HybridKemKeyPair::generate().unwrap();
    assert_eq!(
        open_from_recipient(other.private_key.expose(), &env, aad).unwrap_err(),
        CryptoError::Decrypt
    );
    assert!(matches!(
        open_from_recipient(&kp.private_key.expose()[..10], &env, aad),
        Err(CryptoError::Format(_))
    ));
}

/* --------------------------------------------------------- hybrid signatures */

const MSG: &[u8] = b"synthetic update manifest v1";
const CTX: &[u8] = b"update-manifest";

#[test]
fn hybrid_signatures_verify_with_the_documented_sizes() {
    let kp = HybridSigningKeyPair::generate().unwrap();
    assert_eq!(kp.public_key.len(), HYBRID_SIG_PUBLIC_KEY_BYTES);
    assert_eq!(HYBRID_SIG_PUBLIC_KEY_BYTES, 1985);
    assert_eq!(kp.private_key.len(), HYBRID_SIG_PRIVATE_KEY_BYTES);
    assert_eq!(HYBRID_SIG_PRIVATE_KEY_BYTES, 65);
    let sig = hybrid_sign(kp.private_key.expose(), MSG, CTX).unwrap();
    assert_eq!(sig.len(), HYBRID_SIGNATURE_BYTES);
    assert_eq!(HYBRID_SIGNATURE_BYTES, 3374);
    assert_eq!(
        hybrid_signing_public_key_from_private(kp.private_key.expose()).unwrap(),
        kp.public_key
    );
    assert!(hybrid_verify(&kp.public_key, MSG, &sig, CTX));
}

#[test]
fn hybrid_signature_fails_if_either_half_is_tampered() {
    let kp = HybridSigningKeyPair::generate().unwrap();
    let sig = hybrid_sign(kp.private_key.expose(), MSG, CTX).unwrap();
    for i in [1, 10, 64] {
        assert!(
            !hybrid_verify(&kp.public_key, MSG, &flip(&sig, i), CTX),
            "Ed25519 byte {i}"
        );
    }
    for i in [65, 65 + 100, 3000, sig.len() - 1] {
        assert!(
            !hybrid_verify(&kp.public_key, MSG, &flip(&sig, i), CTX),
            "ML-DSA byte {i}"
        );
    }
    for i in [1, 20, 33, 500, kp.public_key.len() - 1] {
        assert!(
            !hybrid_verify(&flip(&kp.public_key, i), MSG, &sig, CTX),
            "public key byte {i}"
        );
    }
}

#[test]
fn hybrid_signature_fails_if_either_half_comes_from_another_key() {
    let kp = HybridSigningKeyPair::generate().unwrap();
    let other = HybridSigningKeyPair::generate().unwrap();
    let sig = hybrid_sign(kp.private_key.expose(), MSG, CTX).unwrap();
    let other_sig = hybrid_sign(other.private_key.expose(), MSG, CTX).unwrap();
    let mut ed_swapped = sig[..1].to_vec();
    ed_swapped.extend_from_slice(&other_sig[1..65]);
    ed_swapped.extend_from_slice(&sig[65..]);
    let mut ml_swapped = sig[..65].to_vec();
    ml_swapped.extend_from_slice(&other_sig[65..]);
    assert!(!hybrid_verify(&kp.public_key, MSG, &ed_swapped, CTX));
    assert!(!hybrid_verify(&kp.public_key, MSG, &ml_swapped, CTX));
    // Mixed public key halves fail too.
    let mut mixed_pk = kp.public_key[..33].to_vec();
    mixed_pk.extend_from_slice(&other.public_key[33..]);
    assert!(!hybrid_verify(&mixed_pk, MSG, &sig, CTX));
}

#[test]
fn hybrid_signature_fails_for_other_message_context_key_version_or_length() {
    let kp = HybridSigningKeyPair::generate().unwrap();
    let sig = hybrid_sign(kp.private_key.expose(), MSG, CTX).unwrap();
    assert!(!hybrid_verify(&kp.public_key, b"other", &sig, CTX));
    assert!(!hybrid_verify(
        &kp.public_key,
        MSG,
        &sig,
        b"backup-manifest"
    ));
    assert!(!hybrid_verify(&kp.public_key, MSG, &sig, b""));
    assert!(!hybrid_verify(
        &HybridSigningKeyPair::generate().unwrap().public_key,
        MSG,
        &sig,
        CTX
    ));
    assert!(!hybrid_verify(&kp.public_key, MSG, &flip(&sig, 0), CTX));
    assert!(!hybrid_verify(
        &kp.public_key,
        MSG,
        &sig[..sig.len() - 1],
        CTX
    ));
    assert!(!hybrid_verify(&kp.public_key[1..], MSG, &sig, CTX));
    assert!(!hybrid_verify(&flip(&kp.public_key, 0), MSG, &sig, CTX));
    assert!(!hybrid_verify(&kp.public_key, MSG, &sig, &[0u8; 256]));
    assert!(hybrid_sign(kp.private_key.expose(), MSG, &[0u8; 256]).is_err());
    assert!(hybrid_sign(&kp.private_key.expose()[1..], MSG, CTX).is_err());
}

#[test]
fn neither_half_is_a_plain_signature_over_the_message() {
    let mut sk = vec![1u8];
    sk.extend_from_slice(&[9u8; 64]);
    let pk = hybrid_signing_public_key_from_private(&sk).unwrap();
    let sig = hybrid_sign(&sk, MSG, CTX).unwrap();
    let ed = aws_lc_rs::signature::UnparsedPublicKey::new(&ED25519, &pk[1..33]);
    assert!(ed.verify(MSG, &sig[1..65]).is_err(), "domain separation");
    let ml =
        aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ML_DSA_65, &pk[33..]);
    assert!(ml.verify(MSG, &sig[65..]).is_err(), "domain separation");
}

/// Cross-check of AWS-LC's ML-DSA-65 against `RustCrypto`'s independent
/// FIPS 204 implementation: same key from the same seed, and each verifies
/// the other's signatures over the hybrid message.
#[test]
fn ml_dsa_65_cross_checks_with_an_independent_implementation() {
    use ml_dsa::signature::Keypair as _;
    use ml_dsa::{B32, MlDsa65, Signature, SigningKey};

    let ed_seed = [3u8; 32];
    let ml_seed = [0x5au8; 32];
    let mut sk = vec![1u8];
    sk.extend_from_slice(&ed_seed);
    sk.extend_from_slice(&ml_seed);
    let pk = hybrid_signing_public_key_from_private(&sk).unwrap();

    let rc = SigningKey::<MlDsa65>::from_seed(&B32::from(ml_seed));
    let rc_vk = rc.verifying_key();
    assert_eq!(
        rc_vk.encode().as_slice(),
        &pk[33..],
        "same public key from the same seed"
    );

    let mut m = b"offtray-hybrid-sig-v1/Ed25519+ML-DSA-65\0".to_vec();
    m.push(u8::try_from(CTX.len()).unwrap());
    m.extend_from_slice(CTX);
    m.extend_from_slice(MSG);

    let sig = hybrid_sign(&sk, MSG, CTX).unwrap();
    let aws_ml = Signature::<MlDsa65>::try_from(&sig[65..]).unwrap();
    assert!(
        rc_vk.verify_with_context(&m, b"", &aws_ml),
        "RustCrypto verifies AWS-LC"
    );

    let rc_sig = rc.expanded_key().sign_deterministic(&m, b"").unwrap();
    let mut hybrid = sig[..65].to_vec();
    hybrid.extend_from_slice(rc_sig.encode().as_slice());
    assert!(
        hybrid_verify(&pk, MSG, &hybrid, CTX),
        "AWS-LC verifies RustCrypto"
    );
}

/* ------------------------------------------------------------------ HKDF */

#[test]
fn hkdf_sha512_is_deterministic_and_separates_inputs() {
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];
    let mut c = [0u8; 32];
    hkdf_sha512(b"salt", b"ikm", &[b"info"], &mut a).unwrap();
    hkdf_sha512(b"salt", b"ikm", &[b"info"], &mut b).unwrap();
    hkdf_sha512(b"salt", b"ikm", &[b"inf0"], &mut c).unwrap();
    assert_eq!(a, b);
    assert_ne!(a, c);
    let mut too_long = vec![0u8; 255 * 64 + 1];
    assert!(hkdf_sha512(b"s", b"i", &[], &mut too_long).is_err());
}

/* ---------------------------------------------------------------- Argon2id */

fn fast_params() -> Argon2idParams {
    Argon2idParams {
        memory_kib: Argon2idParams::MIN_MEMORY_KIB,
        passes: 2,
        parallelism: 1,
        output_len: 32,
    }
}

#[test]
fn argon2id_defaults_are_rfc_9106_second_recommendation() {
    assert_eq!(
        Argon2idParams::default(),
        Argon2idParams {
            memory_kib: 65_536,
            passes: 3,
            parallelism: 4,
            output_len: 32
        }
    );
    let json = serde_json::to_string(&Argon2idParams::default()).unwrap();
    assert_eq!(
        json,
        r#"{"memoryKib":65536,"passes":3,"parallelism":4,"outputLen":32}"#
    );
}

/// RFC 9106 section 5.3 (Argon2id test vector) with the algorithm and
/// version constants this crate uses.
#[test]
fn argon2id_known_answer() {
    let params = argon2::ParamsBuilder::new()
        .m_cost(32)
        .t_cost(3)
        .p_cost(4)
        .output_len(32)
        .data(argon2::AssociatedData::new(&[4u8; 12]).unwrap())
        .build()
        .unwrap();
    let argon =
        argon2::Argon2::new_with_secret(&[3u8; 8], ARGON2_ALGORITHM, ARGON2_VERSION, params)
            .unwrap();
    let mut out = [0u8; 32];
    argon
        .hash_password_into(&[1u8; 32], &[2u8; 16], &mut out)
        .unwrap();
    assert_eq!(
        hex(&out),
        "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"
    );
}

#[test]
#[allow(clippy::many_single_char_names)]
fn argon2id_derives_deterministically_with_the_given_parameters() {
    let salt = generate_kdf_salt().unwrap();
    let p = fast_params();
    let a = derive_key_from_passphrase("correct horse battery staple", &salt, &p).unwrap();
    let b = derive_key_from_passphrase("correct horse battery staple", &salt, &p).unwrap();
    let c = derive_key_from_passphrase("correct horse battery stapl", &salt, &p).unwrap();
    let d = derive_key_from_passphrase(
        "correct horse battery staple",
        &generate_kdf_salt().unwrap(),
        &p,
    )
    .unwrap();
    assert_eq!(a.len(), 32);
    assert_eq!(a.expose(), b.expose());
    assert_ne!(a.expose(), c.expose());
    assert_ne!(a.expose(), d.expose());
    let p3 = Argon2idParams { passes: 3, ..p };
    assert_ne!(
        a.expose(),
        derive_key_from_passphrase("correct horse battery staple", &salt, &p3)
            .unwrap()
            .expose()
    );
}

#[test]
fn argon2id_normalises_unicode_and_refuses_weak_or_absurd_parameters() {
    let salt = generate_kdf_salt().unwrap();
    let p = fast_params();
    let composed = derive_key_from_passphrase("caf\u{e9}", &salt, &p).unwrap();
    let decomposed = derive_key_from_passphrase("cafe\u{301}", &salt, &p).unwrap();
    assert_eq!(composed.expose(), decomposed.expose());
    let weak = [
        Argon2idParams {
            memory_kib: 1024,
            ..p
        },
        Argon2idParams { passes: 1, ..p },
        Argon2idParams {
            parallelism: 0,
            ..p
        },
        Argon2idParams {
            output_len: 16,
            ..p
        },
    ];
    for w in weak {
        assert_eq!(
            derive_key_from_passphrase("x", &salt, &w).unwrap_err(),
            KdfError::WeakParameters,
            "{w:?}"
        );
    }
    let absurd = [
        Argon2idParams {
            memory_kib: 4 * 1024 * 1024,
            ..p
        },
        Argon2idParams { passes: 1000, ..p },
        Argon2idParams {
            parallelism: 64,
            ..p
        },
        Argon2idParams {
            output_len: 65,
            ..p
        },
    ];
    for x in absurd {
        assert_eq!(
            derive_key_from_passphrase("x", &salt, &x).unwrap_err(),
            KdfError::ExcessiveParameters,
            "{x:?}"
        );
    }
    assert_eq!(
        derive_key_from_passphrase("x", &[0u8; 8], &p).unwrap_err(),
        KdfError::ShortSalt
    );
    assert_eq!(
        derive_key_from_passphrase("", &salt, &p).unwrap_err(),
        KdfError::EmptyPassphrase
    );
}

#[tokio::test]
async fn argon2id_runs_on_the_blocking_pool() {
    let salt = generate_kdf_salt().unwrap();
    let sync = derive_key_from_passphrase("synthetic passphrase", &salt, &fast_params()).unwrap();
    let async_key = derive_key_from_passphrase_async(
        "synthetic passphrase".into(),
        salt.to_vec(),
        fast_params(),
    )
    .await
    .unwrap();
    assert_eq!(sync.expose(), async_key.expose());
}
