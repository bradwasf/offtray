//! One-time codes (owner setup, pairing), recovery codes and enrolment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::Validate;
use offtray_contracts::api::{DeviceKind, EnrollRequest, RecoverySignIn};
use offtray_security::codes::{
    BITS_PER_CHAR, CODE_ALPHABET, CodeFormat, CodeHash, CodeManager, CodePolicy, CodePurpose,
    CodeRedemption, CodeRejection, CodeStore, MemoryCodeStore, generate_code, normalize_code,
};
use offtray_security::enrollment::{EnrollOutcome, enroll_with_code, sign_in_with_recovery_code};
use offtray_security::recovery::{
    MemoryRecoveryStore, RECOVERY_CODE_COUNT, RECOVERY_CODE_FORMAT, RecoveryCodeManager,
};
use offtray_security::sessions::{MemorySessionStore, SessionConfig, SessionManager};

struct Setup {
    clock: Arc<offtray_security::clock::ManualClock>,
    store: Arc<MemoryCodeStore>,
    codes: CodeManager,
    sessions: SessionManager,
    recovery: RecoveryCodeManager,
}

fn setup() -> Setup {
    let (clock, dyn_clock) = support::clock();
    let store = Arc::new(MemoryCodeStore::new());
    Setup {
        codes: CodeManager::new(store.clone(), dyn_clock.clone()),
        sessions: SessionManager::new(
            Arc::new(MemorySessionStore::new()),
            SessionConfig::default(),
            dyn_clock.clone(),
        )
        .unwrap(),
        recovery: RecoveryCodeManager::new(Arc::new(MemoryRecoveryStore::new()), dyn_clock),
        store,
        clock,
    }
}

fn redeemed(r: &CodeRedemption) -> bool {
    matches!(r, CodeRedemption::Redeemed(_))
}

fn rejected(r: &CodeRedemption) -> Option<CodeRejection> {
    match r {
        CodeRedemption::Rejected(x) => Some(*x),
        CodeRedemption::Redeemed(_) => None,
    }
}

#[test]
fn formats_and_documented_entropy() {
    // 32 symbols, 5 bits each: log2(32) = 5.
    assert_eq!(CODE_ALPHABET.len(), 1 << BITS_PER_CHAR);
    assert_eq!(CodePolicy::PAIRING.format.chars(), 12);
    assert_eq!(CodePolicy::PAIRING.format.entropy_bits(), 60);
    assert_eq!(CodePolicy::PAIRING.ttl, Duration::from_secs(600));
    assert_eq!(CodePolicy::OWNER_SETUP.format.entropy_bits(), 100);
    assert_eq!(RECOVERY_CODE_FORMAT.entropy_bits(), 140);
    assert!(
        RECOVERY_CODE_FORMAT.entropy_bits() >= 128,
        "fast hash needs >= 128 bits"
    );
}

#[test]
fn generated_codes_are_grouped_and_use_only_the_alphabet() {
    let f = CodeFormat {
        groups: 3,
        group_len: 4,
    };
    let mut counts = [0usize; 32];
    for _ in 0..2000 {
        let c = generate_code(f).unwrap();
        let s = c.expose();
        assert_eq!(s.len(), 14);
        let groups: Vec<&str> = s.split('-').collect();
        assert_eq!(groups.len(), 3);
        assert!(groups.iter().all(|g| g.len() == 4));
        for b in s.bytes().filter(|b| *b != b'-') {
            let i = CODE_ALPHABET.iter().position(|a| *a == b).unwrap();
            counts[i] += 1;
        }
    }
    // Uniformity smoke test: 24000 symbols, 750 expected per symbol.
    assert!(counts.iter().all(|c| (500..1000).contains(c)), "{counts:?}");
}

#[test]
fn normalisation_of_user_input() {
    let n = |s: &str| normalize_code(s).map(|c| c.expose().to_owned());
    assert_eq!(n("K7QF-2M9X-TD4P").as_deref(), Some("K7QF2M9XTD4P"));
    assert_eq!(n(" k7qf 2m9x\ttd4p ").as_deref(), Some("K7QF2M9XTD4P"));
    assert_eq!(n("k7qf--2m9x-td4p").as_deref(), Some("K7QF2M9XTD4P"));
    // Crockford look-alikes.
    assert_eq!(n("O0-Il-1L").as_deref(), Some("001111"));
    for bad in [
        "",
        "---",
        "K7QF_2M9X",
        "K7QF.2M9X",
        "UUUU",
        "K7QF\u{2011}2M9X",
        "К7QF",
        "K7QF\n2M9X",
    ] {
        assert_eq!(n(bad), None, "{bad:?}");
    }
    assert_eq!(n(&"A".repeat(300)), None);
    // Hashing is over the canonical form.
    assert!(
        CodeHash::of_code("K7QF2M9XTD4P").ct_eq(&CodeHash::of_code(&n("k7qf-2m9x-td4p").unwrap()))
    );
}

#[tokio::test]
async fn pairing_code_is_single_use_and_stored_as_a_hash() {
    let s = setup();
    let creator = s.sessions.create(DeviceKind::Desktop, "Mac").await.unwrap();
    let issued = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    let code = issued.code.expose().to_owned();
    assert_eq!(code.len(), 14);
    assert!(!format!("{issued:?}").contains(&code));
    assert!(!format!("{:?}", issued.to_pairing_code()).contains(&code));
    assert_eq!(issued.to_pairing_code().code, code);
    assert_eq!(
        issued.record.expires_at.as_millis() - issued.record.created_at.as_millis(),
        600_000
    );
    assert_eq!(issued.record.created_by.as_ref(), Some(&creator.record.id));

    // Typed lower case with spaces instead of dashes.
    let typed = code.to_lowercase().replace('-', " ");
    let r = s
        .codes
        .redeem(&typed, &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert!(redeemed(&r));
    // Replay.
    let r = s
        .codes
        .redeem(&code, &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(rejected(&r), Some(CodeRejection::Invalid));
    assert!(s.store.is_empty());
}

#[tokio::test]
async fn pairing_code_expires() {
    let s = setup();
    let creator = s.sessions.create(DeviceKind::Desktop, "Mac").await.unwrap();
    let issued = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    s.clock.advance(Duration::from_secs(600));
    let r = s
        .codes
        .redeem(issued.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(rejected(&r), Some(CodeRejection::Expired));
    let r = s
        .codes
        .redeem(issued.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(
        rejected(&r),
        Some(CodeRejection::Invalid),
        "consumed even when expired"
    );
}

/// Security review F-06: wrong guesses (well-formed or not) never burn the
/// code, so nobody can deny the owner a pairing code by guessing.
#[tokio::test]
async fn wrong_guesses_never_burn_a_pairing_code() {
    let s = setup();
    let creator = s.sessions.create(DeviceKind::Desktop, "Mac").await.unwrap();
    let issued = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    for i in 0..200 {
        let r = s
            .codes
            .redeem("AAAA-AAAA-AAAA", &[CodePurpose::Pairing])
            .await
            .unwrap();
        assert_eq!(rejected(&r), Some(CodeRejection::Invalid), "attempt {i}");
    }
    let r = s
        .codes
        .redeem("not a code!", &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(rejected(&r), Some(CodeRejection::Malformed));
    let r = s
        .codes
        .redeem(issued.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert!(redeemed(&r), "the right code still works");
}

#[tokio::test]
async fn cancelling_deletes_pairing_codes_only() {
    let s = setup();
    let setup_code = s.codes.mint_owner_setup().await.unwrap();
    let pairing = s.codes.mint_pairing(None).await.unwrap();
    assert_eq!(s.codes.cancel(CodePurpose::Pairing).await.unwrap(), 1);
    let r = s
        .codes
        .redeem(pairing.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(rejected(&r), Some(CodeRejection::Invalid));
    let r = s
        .codes
        .redeem(setup_code.code.expose(), &[CodePurpose::OwnerSetup])
        .await
        .unwrap();
    assert!(redeemed(&r));
}

#[tokio::test]
async fn wrong_attempts_below_the_limit_do_not_block_the_right_code() {
    let s = setup();
    let creator = s.sessions.create(DeviceKind::Desktop, "Mac").await.unwrap();
    let issued = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    for _ in 0..4 {
        s.codes
            .redeem("AAAA-AAAA-AAAA", &[CodePurpose::Pairing])
            .await
            .unwrap();
    }
    let r = s
        .codes
        .redeem(issued.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert!(redeemed(&r));
}

#[tokio::test]
async fn minting_replaces_the_previous_code_of_the_same_purpose() {
    let s = setup();
    let creator = s.sessions.create(DeviceKind::Desktop, "Mac").await.unwrap();
    let first = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    let second = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    let r = s
        .codes
        .redeem(first.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(rejected(&r), Some(CodeRejection::Invalid));
    let r = s
        .codes
        .redeem(second.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert!(redeemed(&r));
}

#[tokio::test]
async fn purposes_are_separate() {
    let s = setup();
    let setup_code = s.codes.mint_owner_setup().await.unwrap();
    assert_eq!(
        setup_code.code.expose().len(),
        24,
        "5 groups of 4 plus dashes"
    );
    let creator = s.sessions.create(DeviceKind::Desktop, "Mac").await.unwrap();
    let pairing = s
        .codes
        .mint_pairing(Some((&creator.record.id, creator.record.authenticated_at)))
        .await
        .unwrap();
    // A pairing code is not a setup code and vice versa.
    let r = s
        .codes
        .redeem(pairing.code.expose(), &[CodePurpose::OwnerSetup])
        .await
        .unwrap();
    assert_eq!(
        rejected(&r),
        Some(CodeRejection::Malformed),
        "wrong length for setup codes"
    );
    let r = s
        .codes
        .redeem(setup_code.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert_eq!(rejected(&r), Some(CodeRejection::Malformed));
    // Both still work for their own purpose.
    let r = s
        .codes
        .redeem(setup_code.code.expose(), &[CodePurpose::OwnerSetup])
        .await
        .unwrap();
    assert!(
        matches!(r, CodeRedemption::Redeemed(ref rec) if rec.purpose == CodePurpose::OwnerSetup)
    );
    let r = s
        .codes
        .redeem(pairing.code.expose(), &[CodePurpose::Pairing])
        .await
        .unwrap();
    assert!(redeemed(&r));
}

#[tokio::test]
async fn owner_setup_code_remint_invalidates_the_old_one_and_guesses_do_not_burn() {
    let s = setup();
    let first = s.codes.mint_owner_setup().await.unwrap();
    let remint = s.codes.mint_owner_setup().await.unwrap();
    let r = s
        .codes
        .redeem(first.code.expose(), &[CodePurpose::OwnerSetup])
        .await
        .unwrap();
    assert_eq!(
        rejected(&r),
        Some(CodeRejection::Invalid),
        "reminting invalidates the old code"
    );
    for _ in 0..50 {
        let r = s
            .codes
            .redeem("AAAA-AAAA-AAAA-AAAA-AAAA", &[CodePurpose::OwnerSetup])
            .await
            .unwrap();
        assert_eq!(rejected(&r), Some(CodeRejection::Invalid));
    }
    let r = s
        .codes
        .redeem(remint.code.expose(), &[CodePurpose::OwnerSetup])
        .await
        .unwrap();
    assert!(redeemed(&r));
}

#[tokio::test]
async fn store_never_holds_the_code() {
    let s = setup();
    let issued = s.codes.mint_owner_setup().await.unwrap();
    let canonical = normalize_code(issued.code.expose()).unwrap();
    let rec = s
        .store
        .take(
            &CodeHash::of_code(canonical.expose()),
            &[CodePurpose::OwnerSetup],
        )
        .await
        .unwrap()
        .unwrap();
    let dump = format!("{rec:?}");
    assert!(!dump.contains(canonical.expose()));
    assert!(!dump.contains(issued.code.expose()));
}

#[tokio::test]
async fn enrolment_yields_a_session_of_the_requested_kind() {
    let s = setup();
    let setup_code = s.codes.mint_owner_setup().await.unwrap();
    let req = EnrollRequest {
        code: setup_code.code.expose().to_owned(),
        device_name: "Laptop".into(),
    };
    req.validate().unwrap();
    let out = enroll_with_code(
        &s.codes,
        &s.sessions,
        &req,
        &[CodePurpose::OwnerSetup],
        DeviceKind::Browser,
    )
    .await
    .unwrap();
    let EnrollOutcome::Enrolled { session, purpose } = out else {
        panic!("not enrolled");
    };
    assert_eq!(purpose, CodePurpose::OwnerSetup);
    assert_eq!(session.record.kind, DeviceKind::Browser);
    assert!(
        s.sessions
            .validate(session.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    // Replay of the same code.
    let out = enroll_with_code(
        &s.codes,
        &s.sessions,
        &req,
        &[CodePurpose::OwnerSetup],
        DeviceKind::Browser,
    )
    .await
    .unwrap();
    assert!(matches!(
        out,
        EnrollOutcome::Rejected(CodeRejection::Invalid)
    ));

    // A pairing code minted by that session enrols a desktop client.
    let pairing = s
        .codes
        .mint_pairing(Some((&session.record.id, session.record.authenticated_at)))
        .await
        .unwrap();
    let req = EnrollRequest {
        code: pairing.code.expose().to_owned(),
        device_name: "Other Mac".into(),
    };
    let out = enroll_with_code(
        &s.codes,
        &s.sessions,
        &req,
        &[CodePurpose::Pairing],
        DeviceKind::Desktop,
    )
    .await
    .unwrap();
    assert!(
        matches!(out, EnrollOutcome::Enrolled { ref session, .. } if session.record.kind == DeviceKind::Desktop)
    );
}

/// Security review F-01: a session signed in with a pairing code inherits the
/// minting session's sign-in time; it never becomes fresher than its minter.
#[tokio::test]
async fn pairing_never_launders_freshness() {
    let s = setup();
    let minter = s.sessions.create(DeviceKind::Browser, "Old").await.unwrap();
    s.clock.advance(Duration::from_mins(50));
    let pairing = s
        .codes
        .mint_pairing(Some((&minter.record.id, minter.record.authenticated_at)))
        .await
        .unwrap();
    let req = EnrollRequest {
        code: pairing.code.expose().to_owned(),
        device_name: "New".into(),
    };
    let EnrollOutcome::Enrolled { session, .. } = enroll_with_code(
        &s.codes,
        &s.sessions,
        &req,
        &[CodePurpose::Pairing],
        DeviceKind::Browser,
    )
    .await
    .unwrap() else {
        panic!("not enrolled");
    };
    assert_eq!(
        session.record.authenticated_at,
        minter.record.authenticated_at
    );
    assert!(session.record.created_at > minter.record.created_at);
    let window = Duration::from_hours(1);
    assert!(s.sessions.authenticated_within(&session.record, window));
    s.clock.advance(Duration::from_mins(11));
    assert!(!s.sessions.authenticated_within(&session.record, window));
    // Rotation keeps the sign-in time too.
    let rotated = s
        .sessions
        .rotate(session.token.expose())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rotated.record.authenticated_at,
        minter.record.authenticated_at
    );
}

/* -------------------------------------------------------- recovery codes */

#[tokio::test]
async fn recovery_codes_are_shown_once_single_use_and_counted() {
    let s = setup();
    let status = s.recovery.status().await.unwrap();
    assert_eq!(status.remaining, 0);
    assert_eq!(status.generated_at, None);

    let generated = s.recovery.generate().await.unwrap();
    assert_eq!(generated.codes.len(), RECOVERY_CODE_COUNT);
    let unique: std::collections::HashSet<&str> = generated
        .codes
        .iter()
        .map(offtray_security::SecretString::expose)
        .collect();
    assert_eq!(unique.len(), RECOVERY_CODE_COUNT);
    for c in &generated.codes {
        assert_eq!(c.len(), RECOVERY_CODE_FORMAT.display_len());
        assert_eq!(c.expose().split('-').count(), 7);
    }
    assert!(!format!("{generated:?}").contains(generated.codes[0].expose()));
    assert!(!format!("{:?}", generated.to_contract()).contains(generated.codes[0].expose()));
    let status = s.recovery.status().await.unwrap();
    assert_eq!(status.remaining, 10);
    assert_eq!(status.generated_at, Some(generated.generated_at));

    let first = generated.codes[0].expose();
    assert!(s.recovery.redeem(&first.to_lowercase()).await.unwrap());
    assert!(!s.recovery.redeem(first).await.unwrap(), "single use");
    assert_eq!(s.recovery.status().await.unwrap().remaining, 9);
    assert!(
        !s.recovery
            .redeem("AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA")
            .await
            .unwrap()
    );
    assert!(!s.recovery.redeem("short").await.unwrap());
    assert!(
        !s.recovery
            .redeem(&generated.codes[1].expose()[..20])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn regenerating_invalidates_the_previous_generation() {
    let s = setup();
    let old = s.recovery.generate().await.unwrap();
    s.clock.advance(Duration::from_secs(5));
    let new = s.recovery.generate().await.unwrap();
    assert!(new.generated_at > old.generated_at);
    for c in &old.codes {
        assert!(!s.recovery.redeem(c.expose()).await.unwrap());
    }
    assert!(s.recovery.redeem(new.codes[3].expose()).await.unwrap());
    let status = s.recovery.status().await.unwrap();
    assert_eq!(status.remaining, 9);
    assert_eq!(status.generated_at, Some(new.generated_at));
}

#[tokio::test]
async fn recovery_sign_in_creates_a_session() {
    let s = setup();
    let generated = s.recovery.generate().await.unwrap();
    let req = RecoverySignIn {
        code: generated.codes[0].expose().to_owned(),
        device_name: "Phone".into(),
    };
    req.validate().unwrap();
    let session = sign_in_with_recovery_code(&s.recovery, &s.sessions, &req, DeviceKind::Browser)
        .await
        .unwrap()
        .unwrap();
    assert!(
        s.sessions
            .validate(session.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    let again = sign_in_with_recovery_code(&s.recovery, &s.sessions, &req, DeviceKind::Browser)
        .await
        .unwrap();
    assert!(again.is_none());
}
