//! WebAuthn relying party against a software authenticator.
#![cfg(feature = "passkeys")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/authenticator.rs"]
mod authenticator;
mod support;

use std::sync::Arc;
use std::time::Duration;

use authenticator::{Alg, SoftAuthenticator, tamper_response_field};
use offtray_contracts::api::{PasskeyLoginVerify, PasskeyRegisterVerify};
use offtray_contracts::{SessionId, Validate};
use offtray_security::clock::ManualClock;
use offtray_security::host_config::{ValidatedHostConfig, validate_host_config};
use offtray_security::passkeys::{
    MemoryPasskeyStore, PasskeyConfig, PasskeyError, PasskeyManager, PasskeyRecord, PasskeyStore,
    StoredCredential,
};
use offtray_security::tokens::b64url;
use serde_json::{Map, Value};

const ORIGIN: &str = "https://mail.example.com";
const OTHER_ORIGIN: &str = "https://example.com:8443";
const RP_ID: &str = "example.com";
const USER_HANDLE: [u8; 16] = [7; 16];

/// Edits a credential JSON object (negative tests).
type Mutation = Box<dyn Fn(&mut Map<String, Value>)>;

struct Rp {
    clock: Arc<ManualClock>,
    store: Arc<MemoryPasskeyStore>,
    manager: PasskeyManager,
    host: ValidatedHostConfig,
    session: SessionId,
}

fn rp() -> Rp {
    let (clock, dyn_clock) = support::clock();
    let store = Arc::new(MemoryPasskeyStore::new());
    let host = validate_host_config(&[ORIGIN.into(), OTHER_ORIGIN.into()], Some(RP_ID)).unwrap();
    Rp {
        manager: PasskeyManager::new(store.clone(), PasskeyConfig::new(USER_HANDLE), dyn_clock),
        clock,
        store,
        host,
        session: SessionId::new("session-owner-1").unwrap(),
    }
}

fn reg(challenge_id: &str, credential: Map<String, Value>) -> PasskeyRegisterVerify {
    let r = PasskeyRegisterVerify {
        challenge_id: challenge_id.to_owned(),
        name: "Synthetic laptop".into(),
        credential,
    };
    r.validate().unwrap();
    r
}

fn login(challenge_id: &str, credential: Map<String, Value>) -> PasskeyLoginVerify {
    let r = PasskeyLoginVerify {
        challenge_id: challenge_id.to_owned(),
        device_name: "Synthetic phone".into(),
        credential,
    };
    r.validate().unwrap();
    r
}

impl Rp {
    async fn register(&self, auth: &mut SoftAuthenticator) -> Result<PasskeyRecord, PasskeyError> {
        self.register_at(auth, ORIGIN).await
    }

    async fn register_at(
        &self,
        auth: &mut SoftAuthenticator,
        origin: &str,
    ) -> Result<PasskeyRecord, PasskeyError> {
        let ch = self
            .manager
            .start_registration(&self.host, &self.session)
            .await
            .unwrap();
        let cred = auth.create(&ch.options, origin);
        self.manager
            .finish_registration(&self.host, &self.session, &reg(&ch.challenge_id, cred))
            .await
    }

    async fn sign_in(&self, auth: &mut SoftAuthenticator) -> Result<PasskeyRecord, PasskeyError> {
        let ch = self.manager.start_authentication(&self.host).unwrap();
        let cred = auth.get(&ch.options, ORIGIN);
        self.manager
            .finish_authentication(&self.host, &login(&ch.challenge_id, cred))
            .await
    }
}

#[tokio::test]
async fn registration_and_sign_in_happy_path_es256() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    let record = rp.register(&mut auth).await.unwrap();
    assert_eq!(record.credential_id, auth.credential_id);
    assert_eq!(record.credential.rp_id, RP_ID);
    assert_eq!(record.credential.user_handle, b64url(&USER_HANDLE));
    assert_eq!(record.credential.transports, ["hybrid", "internal"]);
    assert_eq!(record.credential.backup_eligible, Some(true));
    assert_eq!(record.name, "Synthetic laptop");
    record.to_contract().validate().unwrap();
    assert!(rp.manager.usable(&rp.host).await.unwrap());

    rp.clock.advance(Duration::from_secs(10));
    let used = rp.sign_in(&mut auth).await.unwrap();
    assert_eq!(used.id, record.id);
    assert_eq!(used.credential.counter, 1);
    assert_eq!(
        used.last_used_at,
        Some(offtray_security::clock::Clock::now(&*rp.clock))
    );
    let stored = rp
        .store
        .find_by_credential_id(&auth.credential_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.credential.counter, 1);
    // Again: the counter keeps increasing.
    rp.sign_in(&mut auth).await.unwrap();
    let listed = rp.manager.list().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, record.id);
    assert!(rp.manager.delete(&record.id).await.unwrap());
    assert!(!rp.manager.usable(&rp.host).await.unwrap());
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::UnknownCredential)
    ));
}

#[tokio::test]
async fn registration_and_sign_in_happy_path_on_the_second_origin() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    rp.register_at(&mut auth, OTHER_ORIGIN).await.unwrap();
    let ch = rp.manager.start_authentication(&rp.host).unwrap();
    let cred = auth.get(&ch.options, OTHER_ORIGIN);
    rp.manager
        .finish_authentication(&rp.host, &login(&ch.challenge_id, cred))
        .await
        .unwrap();
}

#[tokio::test]
async fn options_are_standard_json_with_required_user_verification() {
    let rp = rp();
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    ch.validate().unwrap();
    let o = &ch.options;
    assert_eq!(o["rp"]["id"], RP_ID);
    assert_eq!(o["user"]["id"], b64url(&USER_HANDLE));
    assert_eq!(
        o["challenge"].as_str().unwrap().len(),
        43,
        "256-bit challenge"
    );
    assert_eq!(o["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(o["authenticatorSelection"]["requireResidentKey"], true);
    assert_eq!(o["authenticatorSelection"]["userVerification"], "required");
    assert_eq!(o["attestation"], "none");
    assert_eq!(o["timeout"], 120_000);
    let algs: Vec<i64> = o["pubKeyCredParams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["alg"].as_i64().unwrap())
        .collect();
    // webauthn-rs offers ES256, ES384 and RS256 (not EdDSA).
    assert!(algs.contains(&-7) && algs.contains(&-257) && !algs.contains(&-8));

    let a = rp.manager.start_authentication(&rp.host).unwrap();
    let b = rp.manager.start_authentication(&rp.host).unwrap();
    assert_eq!(a.options["rpId"], RP_ID);
    assert_eq!(a.options["userVerification"], "required");
    assert!(a.options.get("allowCredentials").is_none(), "usernameless");
    assert_ne!(a.options["challenge"], b.options["challenge"]);
    assert_ne!(a.challenge_id, b.challenge_id);
}

#[tokio::test]
async fn passkeys_need_an_https_origin_and_an_rp_id() {
    let rp = rp();
    for host in [
        ValidatedHostConfig::loopback_only(),
        validate_host_config(&[ORIGIN.into()], None).unwrap(),
    ] {
        assert!(matches!(
            rp.manager.start_authentication(&host),
            Err(PasskeyError::NotAvailable)
        ));
        assert!(matches!(
            rp.manager.start_registration(&host, &rp.session).await,
            Err(PasskeyError::NotAvailable)
        ));
        assert!(!rp.manager.usable(&host).await.unwrap());
    }
}

#[tokio::test]
async fn wrong_origin_is_refused() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    for origin in [
        "https://evil.example.com",
        "http://mail.example.com",
        "https://mail.example.com:443",
        "http://127.0.0.1:48123",
    ] {
        assert!(
            matches!(
                rp.register_at(&mut auth, origin).await,
                Err(PasskeyError::OriginMismatch)
            ),
            "{origin}"
        );
    }
    rp.register(&mut auth).await.unwrap();
    let ch = rp.manager.start_authentication(&rp.host).unwrap();
    let cred = auth.get(&ch.options, "https://evil.example.com");
    assert!(matches!(
        rp.manager
            .finish_authentication(&rp.host, &login(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::OriginMismatch)
    ));
}

#[tokio::test]
async fn wrong_rp_id_is_refused() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    auth.rp_id_override = Some("evil.example".into());
    assert!(matches!(
        rp.register(&mut auth).await,
        Err(PasskeyError::Verification("rp_id_mismatch"))
    ));
    auth.rp_id_override = None;
    rp.register(&mut auth).await.unwrap();
    auth.rp_id_override = Some("mail.example.com".into());
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::Verification("rp_id_mismatch"))
    ));
}

#[tokio::test]
async fn challenges_are_single_use() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    let cred = auth.create(&ch.options, ORIGIN);
    rp.manager
        .finish_registration(&rp.host, &rp.session, &reg(&ch.challenge_id, cred.clone()))
        .await
        .unwrap();
    assert!(matches!(
        rp.manager
            .finish_registration(&rp.host, &rp.session, &reg(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::UnknownChallenge)
    ));

    let ch = rp.manager.start_authentication(&rp.host).unwrap();
    let assertion = auth.get(&ch.options, ORIGIN);
    rp.manager
        .finish_authentication(&rp.host, &login(&ch.challenge_id, assertion.clone()))
        .await
        .unwrap();
    // Replay under the same challenge id.
    assert!(matches!(
        rp.manager
            .finish_authentication(&rp.host, &login(&ch.challenge_id, assertion.clone()))
            .await,
        Err(PasskeyError::UnknownChallenge)
    ));
    // Replay under a fresh challenge: the signed challenge does not match.
    let fresh = rp.manager.start_authentication(&rp.host).unwrap();
    assert!(matches!(
        rp.manager
            .finish_authentication(&rp.host, &login(&fresh.challenge_id, assertion))
            .await,
        Err(PasskeyError::Verification("challenge_mismatch"))
    ));
    // A failed attempt also consumes the challenge.
    assert!(matches!(
        rp.manager
            .finish_authentication(
                &rp.host,
                &login(&fresh.challenge_id, auth.get(&fresh.options, ORIGIN))
            )
            .await,
        Err(PasskeyError::UnknownChallenge)
    ));
}

#[tokio::test]
async fn expired_challenges_are_refused() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    let cred = auth.create(&ch.options, ORIGIN);
    rp.clock.advance(Duration::from_secs(120));
    assert!(matches!(
        rp.manager
            .finish_registration(&rp.host, &rp.session, &reg(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::ChallengeExpired)
    ));
    rp.register(&mut auth).await.unwrap();
    let ch = rp.manager.start_authentication(&rp.host).unwrap();
    let cred = auth.get(&ch.options, ORIGIN);
    rp.clock.advance(Duration::from_secs(121));
    assert!(matches!(
        rp.manager
            .finish_authentication(&rp.host, &login(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::ChallengeExpired)
    ));
}

#[tokio::test]
async fn user_verification_is_required() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    auth.uv = false;
    assert!(matches!(
        rp.register(&mut auth).await,
        Err(PasskeyError::UserVerificationRequired)
    ));
    auth.uv = true;
    rp.register(&mut auth).await.unwrap();
    auth.uv = false;
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::UserVerificationRequired)
    ));
}

#[tokio::test]
async fn tampered_signature_or_authenticator_data_is_refused() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    rp.register(&mut auth).await.unwrap();
    for (field, byte) in [
        ("signature", None),
        ("authenticatorData", Some(36)),
        ("clientDataJSON", Some(2)),
    ] {
        let ch = rp.manager.start_authentication(&rp.host).unwrap();
        let mut cred = auth.get(&ch.options, ORIGIN);
        tamper_response_field(&mut cred, field, byte);
        let r = rp
            .manager
            .finish_authentication(&rp.host, &login(&ch.challenge_id, cred))
            .await;
        assert!(r.is_err(), "{field}");
        if field != "clientDataJSON" {
            assert!(
                matches!(r, Err(PasskeyError::InvalidSignature)),
                "{field}: {r:?}"
            );
        }
    }
    let mut second = SoftAuthenticator::new(Alg::Es256);
    rp.register(&mut second).await.unwrap();
    let ch = rp.manager.start_authentication(&rp.host).unwrap();
    let mut cred = second.get(&ch.options, ORIGIN);
    let sig_len = {
        let resp = cred["response"]["signature"].as_str().unwrap();
        offtray_security::tokens::b64url_decode(resp).unwrap().len()
    };
    tamper_response_field(&mut cred, "signature", Some(sig_len - 1));
    assert!(matches!(
        rp.manager
            .finish_authentication(&rp.host, &login(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::InvalidSignature)
    ));
    // Tampered attestation object at registration.
    let mut fresh = SoftAuthenticator::new(Alg::Es256);
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    let mut cred = fresh.create(&ch.options, ORIGIN);
    tamper_response_field(&mut cred, "attestationObject", Some(40));
    assert!(
        rp.manager
            .finish_registration(&rp.host, &rp.session, &reg(&ch.challenge_id, cred))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unknown_credentials_are_refused() {
    let rp = rp();
    let mut registered = SoftAuthenticator::new(Alg::Es256);
    rp.register(&mut registered).await.unwrap();
    let mut stranger = SoftAuthenticator::new(Alg::Es256);
    stranger.user_handle = Some(USER_HANDLE.to_vec());
    assert!(matches!(
        rp.sign_in(&mut stranger).await,
        Err(PasskeyError::UnknownCredential)
    ));
    // A stranger presenting a registered credential id cannot sign for it.
    stranger.credential_id = registered.credential_id.clone();
    assert!(matches!(
        rp.sign_in(&mut stranger).await,
        Err(PasskeyError::InvalidSignature)
    ));
}

#[tokio::test]
async fn counter_regression_is_refused_and_zero_counters_are_allowed() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    auth.counter = 10;
    rp.register(&mut auth).await.unwrap();
    rp.sign_in(&mut auth).await.unwrap(); // 11
    auth.counter = 5; // a clone with an older counter
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::CounterRegression)
    ));
    auth.counter = 10; // 11 again: not an increase
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::CounterRegression)
    ));
    rp.sign_in(&mut auth).await.unwrap(); // 12

    let mut synced = SoftAuthenticator::new(Alg::Es256);
    synced.counter_step = 0;
    rp.register(&mut synced).await.unwrap();
    rp.sign_in(&mut synced).await.unwrap();
    rp.sign_in(&mut synced).await.unwrap();
}

#[tokio::test]
async fn credential_ids_are_unique() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    rp.register(&mut auth).await.unwrap();
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    let excluded = ch.options["excludeCredentials"].as_array().unwrap();
    assert_eq!(excluded[0]["id"], auth.credential_id_b64());
    let cred = auth.create(&ch.options, ORIGIN);
    assert!(matches!(
        rp.manager
            .finish_registration(&rp.host, &rp.session, &reg(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::DuplicateCredential)
    ));
    assert_eq!(rp.manager.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn ceremonies_are_bound_to_their_kind_and_session() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    let cred = auth.create(&ch.options, ORIGIN);
    let other = SessionId::new("session-other").unwrap();
    assert!(matches!(
        rp.manager
            .finish_registration(&rp.host, &other, &reg(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::WrongCeremony)
    ));
    let login_ch = rp.manager.start_authentication(&rp.host).unwrap();
    let mut fresh = SoftAuthenticator::new(Alg::Es256);
    let opts = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap()
        .options;
    let cred = fresh.create(&opts, ORIGIN);
    assert!(matches!(
        rp.manager
            .finish_registration(&rp.host, &rp.session, &reg(&login_ch.challenge_id, cred))
            .await,
        Err(PasskeyError::WrongCeremony)
    ));
}

#[tokio::test]
async fn user_handle_must_match_and_be_present() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    rp.register(&mut auth).await.unwrap();
    auth.user_handle = Some(vec![8; 32]);
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::Verification("user_handle_mismatch"))
    ));
    auth.user_handle = None;
    assert!(matches!(
        rp.sign_in(&mut auth).await,
        Err(PasskeyError::Verification("user_handle_mismatch"))
    ));
}

#[tokio::test]
async fn cross_origin_iframes_and_malformed_json_are_refused() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    auth.cross_origin = true;
    assert!(matches!(
        rp.register(&mut auth).await,
        Err(PasskeyError::Verification("client_data"))
    ));
    auth.cross_origin = false;
    rp.register(&mut auth).await.unwrap();

    let cases: Vec<(&str, Mutation)> = vec![
        (
            "type",
            Box::new(|c| {
                c.insert("type".into(), "password".into());
            }),
        ),
        (
            "rawId",
            Box::new(|c| {
                c.insert("rawId".into(), "AAAA".into());
            }),
        ),
        (
            "id",
            Box::new(|c| {
                c.insert("id".into(), "not base64url!".into());
            }),
        ),
        (
            "response",
            Box::new(|c| {
                c.remove("response");
            }),
        ),
        (
            "clientDataJSON",
            Box::new(|c| {
                c["response"]
                    .as_object_mut()
                    .unwrap()
                    .remove("clientDataJSON");
            }),
        ),
        (
            "signature",
            Box::new(|c| {
                c["response"]["signature"] = Value::from(42);
            }),
        ),
    ];
    for (what, mutate) in cases {
        let ch = rp.manager.start_authentication(&rp.host).unwrap();
        let mut cred = auth.get(&ch.options, ORIGIN);
        mutate(&mut cred);
        let r = rp
            .manager
            .finish_authentication(&rp.host, &login(&ch.challenge_id, cred))
            .await;
        assert!(
            matches!(r, Err(PasskeyError::MalformedCredential(_))),
            "{what}: {r:?}"
        );
    }
}

#[tokio::test]
async fn changing_the_rp_id_invalidates_passkeys() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    rp.register(&mut auth).await.unwrap();
    assert_eq!(
        rp.manager.count_invalidated_by(Some(RP_ID)).await.unwrap(),
        0
    );
    assert_eq!(
        rp.manager
            .count_invalidated_by(Some("mail.example.com"))
            .await
            .unwrap(),
        1
    );
    assert_eq!(rp.manager.count_invalidated_by(None).await.unwrap(), 1);

    // A ceremony started under the old RP ID cannot finish under the new one.
    let ch = rp.manager.start_authentication(&rp.host).unwrap();
    let cred = auth.get(&ch.options, ORIGIN);
    let new_host = validate_host_config(&[ORIGIN.into()], Some("mail.example.com")).unwrap();
    assert!(matches!(
        rp.manager
            .finish_authentication(&new_host, &login(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::RelyingPartyChanged)
    ));
    // Under the new RP ID the old passkey is unknown, and it can be removed.
    let ch = rp.manager.start_authentication(&new_host).unwrap();
    let cred = auth.get(&ch.options, ORIGIN);
    assert!(matches!(
        rp.manager
            .finish_authentication(&new_host, &login(&ch.challenge_id, cred))
            .await,
        Err(PasskeyError::UnknownCredential)
    ));
    assert!(!rp.manager.usable(&new_host).await.unwrap());
    assert_eq!(
        rp.manager
            .delete_invalidated_by(Some("mail.example.com"))
            .await
            .unwrap(),
        1
    );
    assert_eq!(rp.manager.list().await.unwrap().len(), 0);
}

#[tokio::test]
async fn pending_ceremonies_are_bounded() {
    let rp = rp();
    for _ in 0..1000 {
        rp.manager.start_authentication(&rp.host).unwrap();
    }
    assert!(rp.manager.challenges().len() <= 64);
    rp.clock.advance(Duration::from_secs(300));
    rp.manager.start_authentication(&rp.host).unwrap();
    assert_eq!(
        rp.manager.challenges().len(),
        1,
        "expired ceremonies are evicted"
    );
}

#[tokio::test]
async fn eddsa_is_not_offered_and_refused() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::EdDsa);
    let ch = rp
        .manager
        .start_registration(&rp.host, &rp.session)
        .await
        .unwrap();
    assert!(!auth.offered(&ch.options));
    let cred = auth.create(&ch.options, ORIGIN);
    let r = rp
        .manager
        .finish_registration(&rp.host, &rp.session, &reg(&ch.challenge_id, cred))
        .await;
    assert!(
        matches!(r, Err(PasskeyError::Verification("unsupported_algorithm"))),
        "{r:?}"
    );
}

#[tokio::test]
async fn stored_credential_round_trips_and_redacts() {
    let rp = rp();
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    let record = rp.register(&mut auth).await.unwrap();
    let c = record.credential;
    assert_eq!(c.v, 2);
    assert!(c.passkey.is_object(), "webauthn-rs Passkey JSON");
    let bytes = c.to_bytes();
    assert_eq!(StoredCredential::from_bytes(&bytes), Some(c.clone()));
    let mut v1 = c.clone();
    v1.v = 1;
    assert_eq!(StoredCredential::from_bytes(&v1.to_bytes()), None);
    let dump = format!("{c:?}");
    assert!(!dump.contains("passkey"), "{dump}");
    // A credential that went through the storage blob still verifies.
    let reloaded = StoredCredential::from_bytes(&bytes).unwrap();
    assert_eq!(reloaded.counter, 0);
    rp.sign_in(&mut auth).await.unwrap();
}
