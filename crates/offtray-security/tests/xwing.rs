//! X-Wing known-answer tests against the draft's own test vectors
//! (draft-connolly-cfrg-xwing-kem-10, Appendix C), plus an end-to-end
//! recipient-stream check with a key built from a vector.
//!
//! AWS-LC cannot expand the draft's 32-byte seed (no SHAKE256, no seeded
//! ML-KEM key generation in aws-lc-rs), so the test expands it with the
//! independent `RustCrypto` `shake` and `ml-kem` crates (dev-dependencies
//! only) into the expanded key format Offtray stores, then checks that
//! Offtray's AWS-LC implementation derives the vector's public key and
//! decapsulates the vector's ciphertext to the vector's shared secret.
//! Encapsulation is randomized in AWS-LC; its X25519 half is checked with
//! the vector's `eseed`, and its output is checked by round trip.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// The expanded ML-KEM key encoding is deprecated in `ml-kem` (it prefers
// seeds) but is exactly the FIPS 203 encoding AWS-LC loads.
#![allow(deprecated)]

use std::io::{Read, Write};

use aws_lc_rs::agreement::{PrivateKey, X25519};
use ml_kem::{DecapsulationKey768, ExpandedKeyEncoding as _, Seed};
use offtray_security::crypto::recipient_stream::{
    RecipientStreamReader, RecipientStreamWriter, StreamHeader,
};
use offtray_security::crypto::xwing::{
    XWING_CIPHERTEXT_BYTES, XWING_EXPANDED_PRIVATE_KEY_BYTES, XWING_LABEL, XWING_PUBLIC_KEY_BYTES,
    XWingPrivateKey, xwing_decapsulate, xwing_encapsulate, xwing_public_key_from_private,
};
use shake::{ExtendableOutput as _, Shake256, Update as _, XofReader as _};

const VECTORS: &str = include_str!("data/xwing-draft-10.txt");

struct Vector {
    seed: Vec<u8>,
    sk: Vec<u8>,
    pk: Vec<u8>,
    eseed: Vec<u8>,
    ct: Vec<u8>,
    ss: Vec<u8>,
}

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2));
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn vectors() -> Vec<Vector> {
    let mut out = Vec::new();
    for block in VECTORS.split("\n\n") {
        let mut fields = std::collections::HashMap::new();
        for line in block
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let (k, v) = line.split_once(' ').unwrap();
            fields.insert(k.to_owned(), unhex(v));
        }
        if fields.is_empty() {
            continue;
        }
        let mut take = |k: &str| fields.remove(k).unwrap();
        out.push(Vector {
            seed: take("seed"),
            sk: take("sk"),
            pk: take("pk"),
            eseed: take("eseed"),
            ct: take("ct"),
            ss: take("ss"),
        });
    }
    out
}

/// `expandDecapsulationKey(sk)` of the draft, in Offtray's expanded format
/// (`sk_M (2400) || sk_X (32)`).
fn expand(sk: &[u8]) -> Vec<u8> {
    let mut h = Shake256::default();
    h.update(sk);
    let mut expanded = [0u8; 96];
    h.finalize_xof().read(&mut expanded);
    let seed = Seed::try_from(&expanded[..64]).unwrap();
    let dk = DecapsulationKey768::from_seed(seed);
    let mut out = dk.to_expanded_bytes().to_vec();
    assert_eq!(out.len(), 2400);
    out.extend_from_slice(&expanded[64..96]);
    out
}

#[test]
fn the_draft_vectors_are_complete() {
    let v = vectors();
    assert_eq!(v.len(), 3);
    for t in &v {
        assert_eq!(t.seed, t.sk);
        assert_eq!(t.sk.len(), 32);
        assert_eq!(t.pk.len(), XWING_PUBLIC_KEY_BYTES);
        assert_eq!(t.eseed.len(), 64);
        assert_eq!(t.ct.len(), XWING_CIPHERTEXT_BYTES);
        assert_eq!(t.ss.len(), 32);
    }
    assert_eq!(&XWING_LABEL, b"\\./\x2f^\\");
}

#[test]
fn derives_the_vector_public_keys() {
    for t in vectors() {
        let expanded = expand(&t.sk);
        assert_eq!(expanded.len(), XWING_EXPANDED_PRIVATE_KEY_BYTES);
        assert_eq!(xwing_public_key_from_private(&expanded).unwrap(), t.pk);
    }
}

#[test]
fn decapsulates_the_vector_ciphertexts() {
    for t in vectors() {
        let ss = xwing_decapsulate(&expand(&t.sk), &t.ct).unwrap();
        assert_eq!(ss.expose(), &t.ss[..]);
    }
}

#[test]
fn the_x25519_half_of_encapsulation_matches_the_vectors() {
    for t in vectors() {
        let ek_x = PrivateKey::from_private_key(&X25519, &t.eseed[32..64]).unwrap();
        let ct_x = ek_x.compute_public_key().unwrap();
        assert_eq!(ct_x.as_ref(), &t.ct[1088..]);
    }
}

#[test]
fn encapsulating_to_a_vector_key_round_trips() {
    for t in vectors() {
        let (ss, ct) = xwing_encapsulate(&t.pk).unwrap();
        assert_ne!(ct, t.ct, "AWS-LC encapsulation is randomized");
        let back = xwing_decapsulate(&expand(&t.sk), &ct).unwrap();
        assert_eq!(ss.expose(), back.expose());
    }
}

#[test]
fn a_recipient_stream_to_a_vector_key_opens_with_it() {
    let t = &vectors()[0];
    let mut w = RecipientStreamWriter::new(Vec::new(), &t.pk).unwrap();
    w.write_all(b"synthetic backup bytes").unwrap();
    let stream = w.finish().unwrap();
    let key = XWingPrivateKey::from_expanded(&expand(&t.sk)).unwrap();
    let mut input = &stream[..];
    let header = StreamHeader::read_from(&mut input).unwrap();
    let mut r = RecipientStreamReader::new(input, &header, &key).unwrap();
    let mut out = Vec::new();
    r.read_to_end(&mut out).unwrap();
    assert_eq!(out, b"synthetic backup bytes");
}
