//! Transport behaviour: throttling and `Retry-After`, the in-flight bound,
//! error mapping, timeouts, cancellation, where the bearer token goes,
//! redirects, TLS.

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
use offtray_contracts::provider::{CancellationToken, ChangeWait, ProviderAdapter};
use offtray_provider_graph::MicrosoftEndpoints;
use offtray_provider_graph::endpoints::TestOrigin;
use offtray_testkit_graph::{
    CertKind, FakeGraph, FakeOptions, Fault, FaultAction, FaultMatch, KxGroups, Route, TlsOptions,
};

const T0: i64 = 1_768_478_400_000;

#[tokio::test]
async fn throttling_is_rate_limited_and_retry_after_is_honoured() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::throttled(Some("1")),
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
    assert_eq!(
        e.diagnostic.as_deref(),
        Some("http:429:ApplicationThrottled")
    );
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    let log: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.route == Route::FoldersDelta)
        .collect();
    let gap = log[log.len() - 1].at.duration_since(log[log.len() - 2].at);
    assert!(gap >= Duration::from_millis(950), "waited only {gap:?}");
    // 503 with Retry-After is throttling too; without it, transient.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::unavailable(Some("0")),
        )
        .once(),
    );
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::unavailable(None),
        )
        .once(),
    );
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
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
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::throttled(Some("3600")),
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
async fn requests_in_flight_stay_within_outlooks_limit_of_four() {
    let fake = common::fake_with(FakeOptions {
        concurrency_limit: Some(4),
        ..FakeOptions::plain(common::OWNER)
    })
    .await;
    let mut ids = Vec::new();
    for i in 0..16 {
        ids.push(common::deliver(&fake, &format!("m{i}"), "inbox", T0 + i));
    }
    let a = common::connected(&fake).await;
    fake.inject(Fault::new(
        FaultMatch::route(Route::MessageValue),
        FaultAction::Delay(Duration::from_millis(40)),
    ));
    fake.reset_max_in_flight();
    let inbox = fake.well_known_id("inbox").unwrap();
    let mut tasks = Vec::new();
    for id in ids {
        let adapter = Arc::clone(&a.adapter);
        let key = format!("{inbox}~{id}");
        tasks.push(tokio::spawn(async move {
            adapter.fetch_raw(&key, &CancellationToken::new()).await
        }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    let max = fake.max_in_flight();
    assert!((2..=4).contains(&max), "max in flight {max}");
}

#[tokio::test]
async fn pacing_slows_bursts() {
    let fake = common::fake().await;
    let mut runtime = common::runtime(&fake);
    // 120 requests a minute = 2 per second, bucket of 2.
    runtime.quota = offtray_provider_graph::QuotaOptions {
        requests_per_minute: 120,
        burst: 2,
    };
    let a = common::account_with(&fake, runtime, None);
    let started = Instant::now();
    // connect: /me plus well-known lookups plus the listing (> 6 requests).
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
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
    let graph = |status: u16, code: &str| FaultAction::GraphError {
        status,
        code: code.to_owned(),
        message: "synthetic".to_owned(),
        retry_after: None,
    };
    let cases: Vec<(FaultAction, ErrorCategory, &str)> = vec![
        (
            graph(400, "BadRequest"),
            ErrorCategory::Permanent,
            "http:400:BadRequest",
        ),
        (
            graph(403, "ErrorAccessDenied"),
            ErrorCategory::Auth,
            "http:403:ErrorAccessDenied",
        ),
        (
            graph(404, "MailboxNotEnabledForRESTAPI"),
            ErrorCategory::Permanent,
            "http:404:MailboxNotEnabledForRESTAPI",
        ),
        (
            graph(404, "ErrorItemNotFound"),
            ErrorCategory::NotFound,
            "http:404:ErrorItemNotFound",
        ),
        (
            FaultAction::server_error(500),
            ErrorCategory::Transient,
            "http:500:InternalServerError",
        ),
        (
            FaultAction::server_error(504),
            ErrorCategory::Transient,
            "http:504:InternalServerError",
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
        fake.inject(Fault::new(FaultMatch::route(Route::FoldersDelta), action.clone()).once());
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
            FaultMatch::route(Route::FoldersDelta),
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
            .filter(|r| r.route == Route::FoldersDelta)
            .count(),
        2
    );
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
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
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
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
    let stall = fake.inject(Fault::new(
        FaultMatch::route(Route::FoldersDelta),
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
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn the_bearer_token_goes_only_to_graph_and_redirects_are_not_followed() {
    let graph = common::fake().await;
    let login = common::fake().await;
    let elsewhere = common::fake().await;
    let endpoints = MicrosoftEndpoints::for_tests(
        TestOrigin::plain(login.addr()).unwrap(),
        TestOrigin::plain(graph.addr()).unwrap(),
        None,
    );
    let runtime = common::runtime(&graph).with_endpoints(endpoints);
    let tokens = login.issue_tokens(common::CLIENT_ID);
    // An expired access token forces a refresh at the login host.
    let creds = common::credentials(&tokens, -1_000);
    let a = common::account_with(&graph, runtime, Some(creds));
    // The Graph fake does not know tokens minted by the login fake: 401,
    // one more refresh, 401 => auth. What matters is where requests went.
    let e = a
        .adapter
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    let login_log = login.requests();
    assert_ne!(login_log.len(), 0);
    assert!(login_log.iter().all(|r| !r.bearer_present));
    assert!(login_log.iter().all(|r| r.route == Route::Token));
    let graph_log = graph.requests();
    assert!(
        graph_log
            .iter()
            .all(|r| r.bearer_present && r.route.is_api())
    );

    let b = common::connected(&graph).await;
    let location = format!("http://{}/v1.0/me/mailFolders/delta", elsewhere.addr());
    graph.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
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
    graph.inject(
        Fault::new(
            FaultMatch::route(Route::Token),
            FaultAction::Redirect {
                location: format!("http://{}/common/oauth2/v2.0/token", elsewhere.addr()),
            },
        )
        .once(),
    );
    graph.expire_access_tokens();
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
    let m = MicrosoftEndpoints::microsoft();
    assert!(m.is_microsoft());
    let dbg = format!("{m:?}");
    assert!(dbg.contains("https://login.microsoftonline.com:443"));
    assert!(dbg.contains("https://graph.microsoft.com:443"));
    assert!(TestOrigin::plain("192.0.2.1:80".parse().unwrap()).is_err());
    assert!(TestOrigin::plain("127.0.0.1:80".parse().unwrap()).is_ok());
}

async fn tls_fake(cert: CertKind, groups: KxGroups) -> FakeGraph {
    common::fake_with(FakeOptions {
        tls: Some(TlsOptions {
            host: "graph.fake.test".to_owned(),
            cert,
            groups,
        }),
        ..FakeOptions::plain(common::OWNER)
    })
    .await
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
        assert!(fake.requests().is_empty(), "{cert:?}: a request was sent");
    }
    let plain = common::fake().await;
    let runtime = common::runtime(&plain).with_endpoints(MicrosoftEndpoints::tls_fake(
        "graph.fake.test",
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
        ChangeWait::Unsupported
    );
}
