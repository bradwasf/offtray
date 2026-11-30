//! A software WebAuthn authenticator + browser for tests. It produces what a
//! platform authenticator and the browser's `PublicKeyCredential.toJSON()`
//! would: COSE keys, authenticator data, "none" attestation objects,
//! clientDataJSON and assertion signatures, built with AWS-LC and ciborium.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair};
use ciborium::value::Value as Cbor;
use offtray_security::tokens::{b64url, b64url_decode, fill_random};
use serde_json::{Map, Value, json};

pub const FLAG_UP: u8 = 1 << 0;
pub const FLAG_UV: u8 = 1 << 2;
pub const FLAG_BE: u8 = 1 << 3;
pub const FLAG_BS: u8 = 1 << 4;
pub const FLAG_AT: u8 = 1 << 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alg {
    Es256,
    EdDsa,
}

enum Key {
    Ec(EcdsaKeyPair),
    Ed(Ed25519KeyPair),
}

pub struct SoftAuthenticator {
    key: Key,
    pub alg: Alg,
    pub credential_id: Vec<u8>,
    pub counter: u32,
    /// Added to the counter before every assertion (0: always zero, like
    /// many synced passkeys).
    pub counter_step: u32,
    pub user_handle: Option<Vec<u8>>,
    /// Set the UV flag.
    pub uv: bool,
    pub backup_eligible: bool,
    /// Sign for this RP ID instead of the one in the options.
    pub rp_id_override: Option<String>,
    /// clientDataJSON.crossOrigin.
    pub cross_origin: bool,
}

impl std::fmt::Debug for SoftAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoftAuthenticator")
            .field("alg", &self.alg)
            .finish_non_exhaustive()
    }
}

fn cbor_bytes(v: &Cbor) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(v, &mut out).unwrap();
    out
}

fn int(i: i64) -> Cbor {
    Cbor::Integer(i.into())
}

impl SoftAuthenticator {
    pub fn new(alg: Alg) -> Self {
        let key = match alg {
            Alg::Es256 => Key::Ec(EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap()),
            Alg::EdDsa => Key::Ed(Ed25519KeyPair::generate().unwrap()),
        };
        let mut credential_id = vec![0u8; 32];
        fill_random(&mut credential_id).unwrap();
        Self {
            key,
            alg,
            credential_id,
            counter: 0,
            counter_step: 1,
            user_handle: None,
            uv: true,
            backup_eligible: true,
            rp_id_override: None,
            cross_origin: false,
        }
    }

    pub fn credential_id_b64(&self) -> String {
        b64url(&self.credential_id)
    }

    fn cose_key(&self) -> Vec<u8> {
        match &self.key {
            Key::Ec(k) => {
                let p = k.public_key().as_ref();
                assert_eq!(p.len(), 65);
                cbor_bytes(&Cbor::Map(vec![
                    (int(1), int(2)),
                    (int(3), int(-7)),
                    (int(-1), int(1)),
                    (int(-2), Cbor::Bytes(p[1..33].to_vec())),
                    (int(-3), Cbor::Bytes(p[33..].to_vec())),
                ]))
            }
            Key::Ed(k) => cbor_bytes(&Cbor::Map(vec![
                (int(1), int(1)),
                (int(3), int(-8)),
                (int(-1), int(6)),
                (int(-2), Cbor::Bytes(k.public_key().as_ref().to_vec())),
            ])),
        }
    }

    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        match &self.key {
            Key::Ec(k) => k.sign(&SystemRandom::new(), msg).unwrap().as_ref().to_vec(),
            Key::Ed(k) => k.sign(msg).as_ref().to_vec(),
        }
    }

    fn auth_data(&self, rp_id: &str, attested: bool) -> Vec<u8> {
        let rp = self.rp_id_override.as_deref().unwrap_or(rp_id);
        let mut d = digest(&SHA256, rp.as_bytes()).as_ref().to_vec();
        let mut flags = FLAG_UP;
        if self.uv {
            flags |= FLAG_UV;
        }
        if self.backup_eligible {
            flags |= FLAG_BE | FLAG_BS;
        }
        if attested {
            flags |= FLAG_AT;
        }
        d.push(flags);
        d.extend_from_slice(&self.counter.to_be_bytes());
        if attested {
            d.extend_from_slice(&[0u8; 16]);
            d.extend_from_slice(
                &u16::try_from(self.credential_id.len())
                    .unwrap()
                    .to_be_bytes(),
            );
            d.extend_from_slice(&self.credential_id);
            d.extend_from_slice(&self.cose_key());
        }
        d
    }

    fn client_data(&self, kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "type": kind,
            "challenge": challenge,
            "origin": origin,
            "crossOrigin": self.cross_origin,
        }))
        .unwrap()
    }

    /// Whether the options offer this authenticator's algorithm (a real
    /// authenticator would refuse otherwise; tests may force it anyway).
    pub fn offered(&self, options: &Map<String, Value>) -> bool {
        let alg = match self.alg {
            Alg::Es256 => -7,
            Alg::EdDsa => -8,
        };
        options["pubKeyCredParams"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["alg"] == alg)
    }

    /// `navigator.credentials.create()` followed by `toJSON()`.
    pub fn create(&mut self, options: &Map<String, Value>, origin: &str) -> Map<String, Value> {
        let rp_id = options["rp"]["id"].as_str().unwrap().to_owned();
        let challenge = options["challenge"].as_str().unwrap();
        let alg = match self.alg {
            Alg::Es256 => -7,
            Alg::EdDsa => -8,
        };
        self.user_handle = Some(b64url_decode(options["user"]["id"].as_str().unwrap()).unwrap());
        let cdj = self.client_data("webauthn.create", challenge, origin);
        let auth_data = self.auth_data(&rp_id, true);
        let att = cbor_bytes(&Cbor::Map(vec![
            (Cbor::Text("fmt".into()), Cbor::Text("none".into())),
            (Cbor::Text("attStmt".into()), Cbor::Map(vec![])),
            (
                Cbor::Text("authData".into()),
                Cbor::Bytes(auth_data.clone()),
            ),
        ]));
        let id = self.credential_id_b64();
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "authenticatorAttachment": "platform",
            "response": {
                "clientDataJSON": b64url(&cdj),
                "attestationObject": b64url(&att),
                "authenticatorData": b64url(&auth_data),
                "transports": ["hybrid", "internal"],
                "publicKeyAlgorithm": alg,
            },
            "clientExtensionResults": {},
        })
        .as_object()
        .unwrap()
        .clone()
    }

    /// `navigator.credentials.get()` followed by `toJSON()`.
    pub fn get(&mut self, options: &Map<String, Value>, origin: &str) -> Map<String, Value> {
        let rp_id = options["rpId"].as_str().unwrap().to_owned();
        let challenge = options["challenge"].as_str().unwrap();
        self.counter = self.counter.wrapping_add(self.counter_step);
        let cdj = self.client_data("webauthn.get", challenge, origin);
        let auth_data = self.auth_data(&rp_id, false);
        let mut msg = auth_data.clone();
        msg.extend_from_slice(digest(&SHA256, &cdj).as_ref());
        let sig = self.sign(&msg);
        let id = self.credential_id_b64();
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "authenticatorAttachment": "platform",
            "response": {
                "clientDataJSON": b64url(&cdj),
                "authenticatorData": b64url(&auth_data),
                "signature": b64url(&sig),
                "userHandle": self.user_handle.as_deref().map(b64url),
            },
            "clientExtensionResults": {},
        })
        .as_object()
        .unwrap()
        .clone()
    }
}

/// Flips one bit in the middle of a base64url field of `credential.response`.
pub fn tamper_response_field(
    credential: &mut Map<String, Value>,
    field: &str,
    byte: Option<usize>,
) {
    let resp = credential
        .get_mut("response")
        .unwrap()
        .as_object_mut()
        .unwrap();
    let mut raw = b64url_decode(resp[field].as_str().unwrap()).unwrap();
    let i = byte.unwrap_or(raw.len() / 2);
    raw[i] ^= 0x01;
    resp.insert(field.into(), Value::String(b64url(&raw)));
}
