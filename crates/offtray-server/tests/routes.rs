//! The router registers exactly `ROUTES` plus `GET /healthz`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;

use axum::body::Body;
use common::TestServer;
use common::routes::sample;
use offtray_contracts::routes::{HEALTH_PATH, Method, ROUTES};
use offtray_server::http::{OtherTag, RouteTag};
use tower::ServiceExt as _;

const METHODS: [Method; 5] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
];

#[tokio::test]
async fn registered_set_equals_the_table() {
    let registered: BTreeSet<(String, String)> = offtray_server::http::registered()
        .into_iter()
        .map(|(m, p)| (m.as_str().to_owned(), p))
        .collect();
    let mut expected: BTreeSet<(String, String)> = ROUTES
        .iter()
        .map(|r| (r.method.as_str().to_owned(), r.full_path()))
        .collect();
    expected.insert(("GET".into(), HEALTH_PATH.into()));
    assert_eq!(registered, expected);
    assert_eq!(registered.len(), ROUTES.len() + 1);
}

/// Probes the live router: every table route reaches its own handler, and
/// no other method on any table path (and no other `/api` path) does.
#[tokio::test]
async fn router_answers_exactly_the_table() {
    let server = TestServer::start().await;
    let router = offtray_server::http::router(server.state.clone());
    let host = format!("127.0.0.1:{}", server.port);
    let probe = |method: &str, path: &str| {
        http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", &host)
            .body(Body::empty())
            .unwrap()
    };
    for route in ROUTES {
        let s = sample(route, &server.seed);
        let r = router
            .clone()
            .oneshot(probe(route.method.as_str(), &s.path))
            .await
            .unwrap();
        assert_eq!(
            r.extensions().get::<RouteTag>(),
            Some(&RouteTag(route.name)),
            "{} {}",
            route.method,
            s.path
        );
        for other in METHODS {
            let path = s.path.split('?').next().unwrap();
            let same_path_other_route = ROUTES.iter().any(|x| {
                x.method == other && sample(x, &server.seed).path.split('?').next() == Some(path)
            });
            if same_path_other_route {
                continue;
            }
            let r = router
                .clone()
                .oneshot(probe(other.as_str(), path))
                .await
                .unwrap();
            assert_eq!(r.extensions().get::<RouteTag>(), None, "{other} {path}");
            assert_eq!(r.status(), 404, "{other} {path}");
        }
        let r = router
            .clone()
            .oneshot(probe("OPTIONS", &s.path))
            .await
            .unwrap();
        assert_eq!(r.extensions().get::<RouteTag>(), None);
        assert!(
            r.headers()
                .keys()
                .all(|k| !k.as_str().starts_with("access-control-"))
        );
    }
    for path in [
        "/api",
        "/api/",
        "/api/v1",
        "/api/v1/",
        "/api/v2/meta",
        "/api/v1/nope",
        "/api/v1/meta/extra",
        "/api/v1/conversations/a/b/c",
    ] {
        let r = router.clone().oneshot(probe("GET", path)).await.unwrap();
        assert_eq!(r.status(), 404, "{path}");
        assert_eq!(r.extensions().get::<RouteTag>(), None, "{path}");
        assert_eq!(
            r.extensions().get::<OtherTag>(),
            Some(&OtherTag("api_unmatched")),
            "{path}"
        );
        assert_eq!(
            r.headers().get("content-type").unwrap(),
            "application/json",
            "{path}"
        );
    }
    server.stop().await;
}
