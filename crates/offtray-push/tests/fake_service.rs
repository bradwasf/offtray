//! The real transport against a local HTTPS fake push service: what goes
//! over the wire decrypts to exactly the payload contract, carries a valid
//! VAPID token, and every status is reported as the push service gave it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use offtray_push::testing::{Answer, FakePushService, Subscriber};
use offtray_push::{
    Delivery, PushEndpoint, PushPayload, SubscriptionKeys, TransportError, VAPID_SUBJECT, VapidKey,
    build_request, classify, ece,
};
use tokio_util::sync::CancellationToken;

const HOSTS: &[&str] = &["fcm.googleapis.com", "web.push.apple.com"];

struct Setup {
    fake: FakePushService,
    sub: Subscriber,
    keys: SubscriptionKeys,
    vapid: VapidKey,
}

async fn setup() -> Setup {
    let fake = FakePushService::start(HOSTS).await.unwrap();
    let sub = Subscriber::generate();
    let keys = SubscriptionKeys::parse(&sub.p256dh(), &sub.auth()).unwrap();
    Setup {
        fake,
        sub,
        keys,
        vapid: VapidKey::generate().unwrap(),
    }
}

#[tokio::test]
async fn delivers_an_encrypted_payload_with_vapid_and_headers() {
    let s = setup().await;
    let transport = s.fake.transport();
    let endpoint = PushEndpoint::parse("https://web.push.apple.com/QGuQyavXut-synthetic").unwrap();
    let req = build_request(
        &endpoint,
        &s.keys,
        &s.vapid,
        PushPayload::NewMail { count: Some(2) },
        1_767_000_000,
    )
    .unwrap();
    let r = offtray_push::PushTransport::send(&*transport, req, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(classify(r.status, r.retry_after), Delivery::Delivered);

    let got = s.fake.received();
    assert_eq!(got.len(), 1);
    let m = &got[0];
    assert_eq!(m.path, "/QGuQyavXut-synthetic");
    assert_eq!(m.header("content-encoding"), Some("aes128gcm"));
    assert_eq!(m.header("ttl"), Some("43200"));
    assert_eq!(m.header("urgency"), Some("normal"));
    assert_eq!(m.header("topic"), Some("mail"));
    assert_eq!(m.body.len(), ece::ENCRYPTED_LEN);
    assert_eq!(
        s.sub.decrypt(&m.body).unwrap(),
        br#"{"v":1,"kind":"new_mail","count":2}"#
    );
    let (claims, k) = m.vapid().expect("valid VAPID token");
    assert_eq!(k, s.vapid.public_key());
    assert_eq!(claims.aud, "https://web.push.apple.com");
    assert_eq!(claims.sub, VAPID_SUBJECT);
    assert_eq!(claims.exp, 1_767_000_000 + 12 * 3600);
}

#[tokio::test]
async fn reports_gone_throttled_and_server_errors() {
    let s = setup().await;
    let transport = s.fake.transport();
    let endpoint = PushEndpoint::parse("https://fcm.googleapis.com/fcm/send/synthetic").unwrap();
    s.fake.script(&[
        Answer::status(410),
        Answer::status(404),
        Answer {
            status: 429,
            retry_after: Some(120),
        },
        Answer::status(503),
        Answer::status(413),
        Answer::status(302),
    ]);
    let mut seen = Vec::new();
    for _ in 0..6 {
        let req = build_request(&endpoint, &s.keys, &s.vapid, PushPayload::Test, 0).unwrap();
        let r = offtray_push::PushTransport::send(&*transport, req, &CancellationToken::new())
            .await
            .unwrap();
        seen.push(classify(r.status, r.retry_after));
    }
    assert_eq!(
        seen,
        [
            Delivery::Gone,
            Delivery::Gone,
            Delivery::TooManyRequests(Some(Duration::from_secs(120))),
            Delivery::Retry(503),
            Delivery::TooLarge,
            Delivery::Rejected(302),
        ]
    );
    // The test payload, without a topic.
    let last = s.fake.received().pop().unwrap();
    assert_eq!(last.header("topic"), None);
    assert_eq!(last.header("ttl"), Some("300"));
    assert_eq!(
        s.sub.decrypt(&last.body).unwrap(),
        br#"{"v":1,"kind":"test"}"#
    );
}

#[tokio::test]
async fn a_hanging_service_is_abandoned_on_cancel() {
    let s = setup().await;
    s.fake.set_default(None);
    let transport = s.fake.transport();
    let endpoint = PushEndpoint::parse("https://fcm.googleapis.com/fcm/send/synthetic").unwrap();
    let req = build_request(&endpoint, &s.keys, &s.vapid, PushPayload::Test, 0).unwrap();
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        c2.cancel();
    });
    let r = offtray_push::PushTransport::send(&*transport, req, &cancel).await;
    assert_eq!(r, Err(TransportError::Cancelled));
}

#[tokio::test]
async fn a_certificate_for_another_host_is_refused() {
    // The fake's certificate names only `fcm.googleapis.com`; an Apple
    // endpoint resolved to it must fail TLS verification.
    let fake = FakePushService::start(&["fcm.googleapis.com"])
        .await
        .unwrap();
    let sub = Subscriber::generate();
    let keys = SubscriptionKeys::parse(&sub.p256dh(), &sub.auth()).unwrap();
    let endpoint = PushEndpoint::parse("https://web.push.apple.com/x").unwrap();
    let req = build_request(
        &endpoint,
        &keys,
        &VapidKey::generate().unwrap(),
        PushPayload::Test,
        0,
    )
    .unwrap();
    let r =
        offtray_push::PushTransport::send(&*fake.transport(), req, &CancellationToken::new()).await;
    assert_eq!(r, Err(TransportError::Tls));
    assert!(fake.received().is_empty());
}
