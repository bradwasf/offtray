//! Transport behaviour: rate limiting, the in-flight bound, error mapping,
//! timeouts, cancellation, where the bearer token goes, redirects, TLS.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{CancellationToken, ProviderAdapter};
use offtray_provider_gmail::GoogleEndpoints;
use offtray_provider_gmail::endpoints::TestOrigin;
use offtray_testkit_gmail::{
    CertKind, FakeGmail, FakeOptions, Fault, FaultAction, FaultMatch, KxGroups, Route, TlsOptions,
};

const BASE: i64 = 1_767_225_600_000;

#[tokio::test]
async fn retry_after_is_reported_and_honoured() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::too_many_requests(Some("1")),
        )
        .once(),
    );
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    assert_eq!(e.retry_after, Some(Duration::from_secs(1)));
    let failed_at = Instant::now();
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    let log = fake.requests();
    let labels: Vec<_> = log
        .iter()
        .filter(|r| r.route == Route::LabelsList)
        .collect();
    let gap = labels[labels.len() - 1]
        .at
        .duration_since(labels[labels.len() - 2].at);
    assert!(
        gap >= Duration::from_millis(950),
        "the next request waited only {gap:?}"
    );
    assert!(failed_at.elapsed() >= Duration::from_millis(900));

    // 403 usage-limit reasons are rate limits too, with an HTTP-date Retry-After.
    let date = httpdate_in(Duration::from_secs(1));
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::forbidden("userRateLimitExceeded", Some(&date)),
        )
        .once(),
    );
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    assert!(e.retry_after.is_some_and(|d| d <= Duration::from_secs(2)));
}

fn httpdate_in(d: Duration) -> String {
    // IMF-fixdate (RFC 9110), formatted by hand.
    let t = std::time::SystemTime::now() + d;
    let secs = t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 1;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (y, m, dd) = civil(i64::try_from(days).unwrap());
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][usize::try_from(days % 7).unwrap()];
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][usize::try_from(m - 1).unwrap()];
    format!(
        "{wd}, {dd:02} {mon} {y} {:02}:{:02}:{:02} GMT",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[tokio::test]
async fn a_long_hold_fails_fast_without_a_request() {
    let fake = common::fake().await;
    let mut runtime = common::runtime(&fake);
    runtime.max_rate_limit_wait = Duration::from_secs(2);
    let a = common::account_with(&fake, runtime, None);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::too_many_requests(Some("3600")),
        )
        .once(),
    );
    assert!(
        a.adapter
            .list_mailboxes(&CancellationToken::new())
            .await
            .is_err()
    );
    let n = fake.requests().len();
    let started = Instant::now();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    // A one-hour `Retry-After` is held for the 15-minute cap.
    assert!(e.retry_after.is_some_and(|d| d > Duration::from_mins(14)));
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(fake.requests().len(), n, "no request while the hold lasts");
}

#[tokio::test]
async fn requests_in_flight_stay_within_the_bound() {
    let fake = common::fake().await;
    for i in 0..40 {
        common::deliver(&fake, &format!("m{i}"), &["INBOX"], BASE + i);
    }
    let mut runtime = common::runtime(&fake);
    runtime.max_concurrency = 3;
    let a = common::account_with(&fake, runtime, None);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    fake.inject(Fault::new(
        FaultMatch::get_format("metadata"),
        FaultAction::Delay(Duration::from_millis(40)),
    ));
    fake.reset_max_in_flight();
    let batches = common::pull_all(&*a.adapter, None, 100).await;
    assert_eq!(
        batches
            .iter()
            .flat_map(|b| &b.changes)
            .filter(|c| matches!(
                c,
                offtray_contracts::provider::SyncChange::MessageUpsert { .. }
            ))
            .count(),
        40
    );
    let max = fake.max_in_flight();
    assert!((2..=3).contains(&max), "max in flight {max}");
}

#[tokio::test]
async fn quota_pacing_slows_bursts() {
    let fake = common::fake().await;
    for i in 0..3 {
        common::deliver(&fake, &format!("m{i}"), &["INBOX"], BASE + i);
    }
    let mut runtime = common::runtime(&fake);
    // 600 units a minute = 10 per second, bucket of 40: three 20-unit gets
    // (plus list and labels) need several seconds of refill.
    runtime.quota = offtray_provider_gmail::QuotaOptions {
        units_per_minute: 600,
        burst_units: 40,
    };
    let a = common::account_with(&fake, runtime, None);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    let started = Instant::now();
    let _ = common::pull(&*a.adapter, None, 50).await.unwrap();
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn error_mapping_table() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let google = |status: u16, reason: &str| FaultAction::GoogleError {
        status,
        reason: reason.to_owned(),
        message: "synthetic".to_owned(),
        retry_after: None,
    };
    let cases: Vec<(FaultAction, ErrorCategory, &str)> = vec![
        (
            google(400, "badRequest"),
            ErrorCategory::Permanent,
            "http:400:badRequest",
        ),
        (
            google(403, "domainPolicy"),
            ErrorCategory::Permanent,
            "http:403:domainPolicy",
        ),
        (
            google(403, "insufficientPermissions"),
            ErrorCategory::Auth,
            "http:403:insufficientPermissions",
        ),
        (
            google(403, "accessNotConfigured"),
            ErrorCategory::Permanent,
            "http:403:accessNotConfigured",
        ),
        (
            google(403, "dailyLimitExceeded"),
            ErrorCategory::RateLimited,
            "http:403:dailyLimitExceeded",
        ),
        (
            google(404, "notFound"),
            ErrorCategory::NotFound,
            "http:404:notFound",
        ),
        (
            google(409, "aborted"),
            ErrorCategory::Conflict,
            "http:409:aborted",
        ),
        (
            FaultAction::server_error(500),
            ErrorCategory::Transient,
            "http:500:backendError",
        ),
        (
            FaultAction::server_error(503),
            ErrorCategory::Transient,
            "http:503:backendError",
        ),
        (
            FaultAction::too_many_requests(None),
            ErrorCategory::RateLimited,
            "http:429:rateLimitExceeded",
        ),
        (FaultAction::MalformedJson, ErrorCategory::Transient, "json"),
        (
            FaultAction::Redirect {
                location: "http://127.0.0.1:9/".to_owned(),
            },
            ErrorCategory::Permanent,
            "http:302",
        ),
    ];
    for (action, category, diagnostic) in cases {
        fake.inject(Fault::new(FaultMatch::route(Route::LabelsList), action.clone()).once());
        let e = a
            .adapter
            .list_mailboxes(&CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.category, category, "{action:?}");
        assert_eq!(e.diagnostic.as_deref(), Some(diagnostic), "{action:?}");
        assert!(
            !e.message.contains("synthetic"),
            "provider text leaked into the message"
        );
    }
}

#[tokio::test]
async fn dropped_connections_timeouts_and_cancellation() {
    let fake = common::fake().await;
    let mut runtime = common::runtime(&fake);
    runtime.timeouts.request = Duration::from_millis(400);
    let a = common::account_with(&fake, runtime, None);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    // A read dropped once on a reused connection is retried on a new one.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::DropAfterBody { process: false },
        )
        .once(),
    );
    fake.clear_requests();
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        fake.requests()
            .iter()
            .filter(|r| r.route == Route::LabelsList)
            .count(),
        2
    );
    // Dropped twice: transient.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::DropAfterBody { process: false },
        )
        .times(2),
    );
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    // Slow beyond the timeout: transient.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::Delay(Duration::from_secs(3)),
        )
        .once(),
    );
    let started = Instant::now();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    assert_eq!(e.diagnostic.as_deref(), Some("http:timeout"));
    assert!(started.elapsed() < Duration::from_secs(2));
    // Cancelling a stalled call returns promptly with the cancellation marker.
    let stall = fake.inject(Fault::new(
        FaultMatch::route(Route::LabelsList),
        FaultAction::Stall,
    ));
    let cancel = CancellationToken::new();
    let adapter = Arc::clone(&a.adapter);
    let token = cancel.clone();
    let pending = tokio::spawn(async move { adapter.list_mailboxes(&token).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    cancel.cancel();
    let e = pending.await.unwrap().unwrap_err();
    assert!(e.is_cancelled());
    assert!(started.elapsed() < Duration::from_millis(500));
    fake.remove_fault(stall);
    // The adapter still works afterwards.
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn the_bearer_token_goes_only_to_the_api_host_and_redirects_are_not_followed() {
    let api = common::fake().await;
    let oauth = common::fake().await;
    let elsewhere = common::fake().await;
    // Token and revocation endpoints on one fake, the Gmail API on another.
    let endpoints = GoogleEndpoints::for_tests(
        TestOrigin::plain(oauth.addr()).unwrap(),
        TestOrigin::plain(oauth.addr()).unwrap(),
        TestOrigin::plain(api.addr()).unwrap(),
        None,
    );
    let mut runtime = common::runtime(&api);
    runtime = runtime.with_endpoints(endpoints);
    let tokens = oauth.issue_tokens(common::CLIENT_ID);
    // An already expired access token forces a refresh at the OAuth host.
    let creds = common::credentials(&tokens, -1_000);
    let a = common::account_with(&api, runtime, Some(creds));
    // The API fake does not know tokens minted by the OAuth fake, so the
    // profile call is refused (401, one more refresh, 401 => auth). What
    // matters here is where each request went and what it carried.
    let e = a
        .adapter
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    let oauth_log = oauth.requests();
    assert_ne!(oauth_log.len(), 0);
    assert!(
        oauth_log.iter().all(|r| !r.bearer_present),
        "a bearer reached the OAuth host"
    );
    assert!(
        oauth_log
            .iter()
            .all(|r| matches!(r.route, Route::Token | Route::Revoke))
    );
    let api_log = api.requests();
    assert!(api_log.iter().all(|r| r.bearer_present && r.route.is_api()));
    assert!(
        api_log
            .iter()
            .all(|r| r.host.as_deref() == Some(api.addr().to_string().as_str()))
    );

    // A crafted redirect towards another host is refused, and the other
    // host never sees a request (let alone the token).
    let b = common::connected(&api).await;
    let location = format!("http://{}/gmail/v1/users/me/labels", elsewhere.addr());
    api.inject(
        Fault::new(
            FaultMatch::route(Route::LabelsList),
            FaultAction::Redirect { location },
        )
        .once(),
    );
    let e = b
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);
    assert_eq!(elsewhere.requests().len(), 0);
    // Same for a redirect on the token endpoint.
    api.inject(
        Fault::new(
            FaultMatch::route(Route::Token),
            FaultAction::Redirect {
                location: format!("http://{}/token", elsewhere.addr()),
            },
        )
        .once(),
    );
    api.expire_access_tokens();
    let e = b
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);
    assert_eq!(elsewhere.requests().len(), 0);
}

#[test]
fn production_endpoints_are_fixed_and_plain_http_is_loopback_only() {
    let g = GoogleEndpoints::google();
    assert!(g.is_google());
    let dbg = format!("{g:?}");
    assert!(dbg.contains("https://accounts.google.com:443"));
    assert!(dbg.contains("https://oauth2.googleapis.com:443"));
    assert!(dbg.contains("https://gmail.googleapis.com:443"));
    assert!(TestOrigin::plain("192.0.2.1:80".parse().unwrap()).is_err());
    assert!(TestOrigin::plain("127.0.0.1:80".parse().unwrap()).is_ok());
}

async fn tls_fake(cert: CertKind, groups: KxGroups) -> FakeGmail {
    let f = FakeGmail::start(FakeOptions {
        email: common::OWNER.to_owned(),
        tls: Some(TlsOptions {
            host: "gmail.fake.test".to_owned(),
            cert,
            groups,
        }),
    })
    .await
    .unwrap();
    f.register_client(common::CLIENT_ID, Some(common::CLIENT_SECRET));
    f
}

#[tokio::test]
async fn tls_reports_the_hybrid_group() {
    let fake = tls_fake(CertKind::Valid, KxGroups::Policy).await;
    let a = common::account(&fake);
    assert!(a.adapter.tls_info().is_none());
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    let info = a.adapter.tls_info().unwrap();
    assert_eq!(info.protocol, "TLSv1.3");
    assert_eq!(info.key_exchange_group.as_deref(), Some("X25519MLKEM768"));
    assert!(info.post_quantum);
    assert!(info.cipher.starts_with("TLS_"));
    assert!(fake.requests().iter().all(|r| r.host.as_deref() == Some(&*format!("gmail.fake.test:{}", fake.addr().port()))));

    let classical = tls_fake(CertKind::Valid, KxGroups::ClassicalX25519).await;
    let a = common::account(&classical);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    let info = a.adapter.tls_info().unwrap();
    assert_eq!(info.key_exchange_group.as_deref(), Some("X25519"));
    assert!(!info.post_quantum);
}

#[tokio::test]
async fn tls_failures_fail_closed_before_any_request() {
    for (cert, diagnostic) in [
        (CertKind::Expired, "tls:cert-expired"),
        (CertKind::WrongHost, "tls:cert-name-mismatch"),
        (CertKind::UntrustedCa, "tls:cert-unknown-issuer"),
        (CertKind::SelfSigned, "tls:cert-unknown-issuer"),
    ] {
        let fake = tls_fake(cert, KxGroups::Policy).await;
        let a = common::account(&fake);
        let e = a
            .adapter
            .connect(&CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.category, ErrorCategory::Tls, "{cert:?}");
        assert_eq!(e.diagnostic.as_deref(), Some(diagnostic), "{cert:?}");
        assert!(
            fake.requests().is_empty(),
            "{cert:?}: a request (and token) was sent"
        );
        assert!(a.adapter.tls_info().is_none());
    }
    // A TLS client against a plain-HTTP server: no downgrade.
    let plain = common::fake().await;
    let mut runtime = common::runtime(&plain);
    runtime = runtime.with_endpoints(GoogleEndpoints::tls_fake(
        "gmail.fake.test",
        plain.addr(),
        None,
    ));
    let a = common::account_with(&plain, runtime, None);
    let e = a
        .adapter
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        matches!(e.category, ErrorCategory::Tls | ErrorCategory::Transient),
        "{e:?}"
    );
    assert_eq!(plain.requests().len(), 0);
}

#[tokio::test]
async fn calls_before_connect_and_after_disconnect_are_transient() {
    let fake = common::fake().await;
    let a = common::account(&fake);
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    assert_eq!(fake.requests().len(), 0);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    a.adapter.disconnect(&CancellationToken::new()).await;
    assert_eq!(
        a.adapter
            .list_mailboxes(&CancellationToken::new())
            .await
            .unwrap_err()
            .category,
        ErrorCategory::Transient
    );
    assert_eq!(
        a.adapter
            .wait_for_changes(&CancellationToken::new())
            .await
            .unwrap(),
        offtray_contracts::provider::ChangeWait::Unsupported
    );
}
