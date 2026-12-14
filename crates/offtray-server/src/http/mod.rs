//! The HTTP surface: exactly the routes of `offtray_contracts::ROUTES`
//! under `/api/v1`, `GET /healthz`, and the web UI.
//!
//! Request pipeline (every request, every listener):
//!
//! 1. [`outer`] (all paths): request id, origin-form request targets only
//!    (an absolute-form `GET http://other.example/ HTTP/1.1` is refused, so
//!    no authority can disagree with the `Host` that is checked), `Host`
//!    allowlist (DNS-rebinding defence), forwarded headers ignored,
//!    security headers on the response, a request log line with the route
//!    template only.
//! 2. [`dispatch`] (every API route): `Origin`/`Sec-Fetch-Site`, rate
//!    limits, session cookie, CSRF, body size and content type, then the
//!    handler under a timeout.
//!
//! There is no CORS: no route answers `OPTIONS`, and no response carries
//! `Access-Control-Allow-*` headers.

pub mod ai;
pub mod attachments;
pub mod dispatch;
pub mod error;
pub mod events;
pub mod handlers;
pub mod headers;
pub mod request;
pub mod server;
pub mod static_files;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{MethodFilter, MethodRouter, on};
use http::{HeaderValue, StatusCode, header};
use offtray_contracts::api::{Health, HealthStatus};
use offtray_contracts::routes::{HEALTH_PATH, Method, ROUTES, RouteName};
use offtray_security::guards::{HeaderInput, HostMatch};
use serde::Serialize;

use self::error::ApiFailure;
use self::headers::ResponseClass;
use crate::state::AppState;

pub type SharedState = Arc<AppState>;

/// The request id, in request extensions.
#[derive(Debug, Clone)]
pub struct RequestId(pub Arc<str>);

/// The socket peer, in request extensions.
#[derive(Debug, Clone, Copy)]
pub struct Peer {
    pub addr: SocketAddr,
    pub tls: bool,
}

/// Which table route answered, in response extensions (logs, tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteTag(pub RouteName);

/// The route template for a response that is not a table route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtherTag(pub &'static str);

/// Serializes `value` as a JSON response.
pub fn json_response<T: Serialize>(status: StatusCode, value: &T) -> Response {
    let (status, body) = if let Ok(bytes) = serde_json::to_vec(value) {
        (status, Body::from(bytes))
    } else {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Body::from(
                r#"{"error":{"code":"internal","message":"Something went wrong on the server.","requestId":""}}"#,
            ),
        )
    };
    let mut r = Response::new(body);
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    r
}

/// `204 No Content`.
pub fn no_content() -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = StatusCode::NO_CONTENT;
    r
}

const fn method_filter(m: Method) -> MethodFilter {
    match m {
        Method::Get => MethodFilter::GET,
        Method::Post => MethodFilter::POST,
        Method::Put => MethodFilter::PUT,
        Method::Patch => MethodFilter::PATCH,
        Method::Delete => MethodFilter::DELETE,
    }
}

/// Every `(method, path)` the router registers, from the same table it is
/// built from (tests compare this with `ROUTES` and probe the router).
pub fn registered() -> Vec<(Method, String)> {
    let mut out: Vec<(Method, String)> = ROUTES.iter().map(|r| (r.method, r.full_path())).collect();
    out.push((Method::Get, HEALTH_PATH.to_owned()));
    out
}

async fn no_route(State(_): State<SharedState>, req: Request) -> Response {
    let rid = request_id(&req);
    let mut r = ApiFailure::no_route().respond(&rid);
    r.extensions_mut().insert(OtherTag("api_unmatched"));
    r
}

fn request_id(req: &Request) -> Arc<str> {
    req.extensions()
        .get::<RequestId>()
        .map_or_else(|| Arc::from(""), |r| Arc::clone(&r.0))
}

async fn healthz(State(state): State<SharedState>, req: Request) -> Response {
    let rid = request_id(&req);
    let key = client_key(&state, &req);
    let mut r = match dispatch::public_limit(&state, &key) {
        Ok(()) => json_response(
            StatusCode::OK,
            &Health {
                status: HealthStatus::Ok,
            },
        ),
        Err(f) => f.respond(&rid),
    };
    r.extensions_mut().insert(OtherTag("/healthz"));
    r
}

/// The network a client address stands for in every per-client limit
/// (security review F-12): an IPv4 address as it is (IPv4-mapped IPv6
/// addresses are normalised to IPv4 first), an IPv6 address by its /64,
/// since one host can claim any number of addresses within its /64.
pub fn client_network(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => std::net::IpAddr::V4(v4),
        std::net::IpAddr::V6(v6) => {
            let bits = u128::from(v6) & !((1u128 << 64) - 1);
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(bits))
        }
    }
}

/// The text form of a client network (`192.0.2.7`, `2001:db8:1:2::/64`).
pub fn network_key(ip: std::net::IpAddr) -> String {
    match client_network(ip) {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => format!("{v6}/64"),
    }
}

/// The key of the client in every per-client limit (rate limits, the
/// anonymous budget): the network of the socket peer, or, for a request
/// from a configured trusted proxy, of the forwarded client address (used
/// for limits only, never for authentication or the guards).
pub fn client_key(state: &AppState, req: &Request) -> String {
    let Some(peer) = req.extensions().get::<Peer>() else {
        return "unknown".to_owned();
    };
    let lines = |name: &str| -> Vec<&str> {
        req.headers()
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect()
    };
    let (ff, fp, fh) = (
        lines("x-forwarded-for"),
        lines("x-forwarded-proto"),
        lines("x-forwarded-host"),
    );
    let decision = offtray_security::guards::decide_forwarded(
        peer.addr.ip(),
        &offtray_security::guards::ForwardedHeaders {
            forwarded_for: &ff,
            forwarded_proto: &fp,
            forwarded_host: &fh,
        },
        &state.trusted_proxies,
    );
    network_key(decision.client_address)
}

/// Builds the router: the route table, `/healthz`, JSON 404s under `/api`,
/// and the web UI as the fallback.
pub fn router(state: SharedState) -> Router {
    let mut by_path: BTreeMap<String, MethodRouter<SharedState>> = BTreeMap::new();
    for route in ROUTES {
        let name = route.name;
        let handler = move |State(state): State<SharedState>, req: Request| {
            dispatch::dispatch(state, name, req)
        };
        let entry = by_path
            .remove(&route.full_path())
            .unwrap_or_else(|| MethodRouter::new().fallback(no_route));
        by_path.insert(
            route.full_path(),
            entry.on(method_filter(route.method), handler),
        );
    }
    let mut app = Router::new();
    for (path, method_router) in by_path {
        app = app.route(&path, method_router);
    }
    app = app
        .route(
            HEALTH_PATH,
            on(MethodFilter::GET, healthz).fallback(no_route),
        )
        .route("/api", axum::routing::any(no_route))
        .route("/api/", axum::routing::any(no_route))
        .route("/api/{*rest}", axum::routing::any(no_route))
        .fallback(static_files::serve)
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            outer,
        ));
    app.with_state(state)
}

fn header_input(req: &Request, name: header::HeaderName) -> HeaderInput<'_> {
    HeaderInput::from_values(req.headers().get_all(name).iter().map(|v| v.to_str().ok()))
}

fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/") || path == HEALTH_PATH
}

/// Outermost middleware. See the module docs.
async fn outer(State(state): State<SharedState>, mut req: Request, next: Next) -> Response {
    let started = std::time::Instant::now();
    let rid: Arc<str> = Arc::from(
        offtray_security::tokens::random_id()
            .unwrap_or_else(|_| "0".to_owned())
            .as_str(),
    );
    let method = req.method().clone();
    let class = if is_api_path(req.uri().path()) {
        ResponseClass::Api
    } else {
        ResponseClass::Static
    };

    // The listener speaks HTTP/1.1 only, where an origin-form target
    // (`/path?query`) has neither scheme nor authority. Absolute-form and
    // authority-form targets are refused: RFC 9112 gives their authority
    // precedence over `Host`, which is what the guard below checks.
    let origin_form = req.uri().scheme().is_none() && req.uri().authority().is_none();
    let host = state
        .host()
        .policy
        .check_host(header_input(&req, header::HOST));
    let mut response = match host {
        _ if !origin_form => {
            tracing::warn!(target: "offtray_server::guard", reason = "absolute_target", rid = %rid, "request target rejected");
            let mut r = ApiFailure::new(
                offtray_contracts::ApiErrorCode::ValidationFailed,
                "The request target must be a path, not a full address.",
            )
            .respond(&rid);
            r.extensions_mut().insert(OtherTag("target_rejected"));
            r
        }
        Ok(matched) => {
            req.extensions_mut().insert(RequestId(Arc::clone(&rid)));
            req.extensions_mut().insert(matched);
            next.run(req).await
        }
        Err(reason) => {
            tracing::warn!(target: "offtray_server::guard", reason = reason.as_str(), rid = %rid, "host rejected");
            let mut r = ApiFailure::new(
                offtray_contracts::ApiErrorCode::Forbidden,
                "This server does not answer to that host name.",
            )
            .respond(&rid);
            r.extensions_mut().insert(OtherTag("host_rejected"));
            r
        }
    };
    let https = matches!(host, Ok(HostMatch::Registered));
    headers::apply(response.headers_mut(), class, https);

    let route: &str = if let Some(RouteTag(name)) = response.extensions().get::<RouteTag>() {
        name.route().path
    } else if let Some(OtherTag(t)) = response.extensions().get::<OtherTag>() {
        t
    } else {
        "unmatched"
    };
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        target: "offtray_server::http",
        method = %method,
        route,
        status = response.status().as_u16(),
        ms,
        rid = %rid,
        "request"
    );
    response
}

/// Default timeout of an API request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Security review F-12: addresses within one IPv6 /64 are one client;
    /// IPv4-mapped addresses are the IPv4 address; IPv4 is not grouped.
    #[test]
    fn clients_are_keyed_by_network() {
        let k = |s: &str| network_key(s.parse().unwrap());
        assert_eq!(k("2001:db8:1:2::1"), k("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_eq!(k("2001:db8:1:2::1"), "2001:db8:1:2::/64");
        assert_ne!(k("2001:db8:1:2::1"), k("2001:db8:1:3::1"));
        assert_eq!(k("::ffff:192.0.2.7"), "192.0.2.7");
        assert_ne!(k("192.0.2.7"), k("192.0.2.8"));
        assert_eq!(k("::1"), "::/64");
    }
}
