//! The guard pipeline every API route goes through, in one place, so that
//! no route can skip a check. The handler is chosen by route name at the
//! end ([`super::handlers::handle`]).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequestParts, RawPathParams, Request};
use axum::response::Response;
use bytes::Bytes;
use http::header;
use http::request::Parts;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::routes::{RouteAuth, RouteName};
use offtray_security::SecretString;
use offtray_security::cookies::read_session_cookie;
use offtray_security::guards::{HeaderInput, HostMatch, OriginRule};
use offtray_security::rate_limit::{PublicAuthRoute, RateDecision, retry_after_secs};
use offtray_security::sessions::{SessionRecord, SessionValidation};

use super::error::ApiFailure;
use super::request::{self, BodyKind};
use super::{RequestId, RouteTag, SharedState};
use crate::state::{AppState, Expensive};

/// An authenticated session on this request.
#[derive(Debug)]
pub struct SessionCtx {
    pub record: SessionRecord,
    /// The presented bearer token (from the cookie). Never logged.
    pub token: SecretString,
}

/// Everything a handler receives.
#[derive(Debug)]
pub struct Ctx {
    pub state: SharedState,
    pub route: RouteName,
    pub parts: Parts,
    pub params: Vec<(String, String)>,
    pub body: Bytes,
    pub session: Option<SessionCtx>,
    pub host_match: HostMatch,
    pub rid: Arc<str>,
    pub client: String,
}

impl Ctx {
    /// The session of a `Session` route (always present there).
    pub fn session(&self) -> Result<&SessionCtx, ApiFailure> {
        self.session
            .as_ref()
            .ok_or_else(ApiFailure::unauthenticated)
    }

    /// Whether the request reached the server through a registered HTTPS
    /// origin (cookies are then `Secure` with the `__Host-` prefix).
    pub fn secure(&self) -> bool {
        self.host_match.secure()
    }
}

const KIB: usize = 1024;
const MIB: usize = 1024 * 1024;
/// Largest draft attachment upload.
pub const MAX_UPLOAD_BYTES: usize = 25 * MIB;

/// How each route reads its body.
pub const fn body_kind(name: RouteName) -> BodyKind {
    use RouteName as R;
    match name {
        R::DesktopExchange
        | R::Enroll
        | R::RecoverySignIn
        | R::UpdateAccount
        | R::StartOAuth
        | R::SendDraft
        | R::ResolveOutboxItem
        | R::UpdateAiSettings
        | R::RunAiTask
        | R::CreateFolder
        | R::UpdateFolder
        | R::CreateFolderRule => BodyKind::Json(4 * KIB),
        R::PasskeyRegisterVerify | R::PasskeyLoginVerify => BodyKind::Json(64 * KIB),
        R::UpdateHostConfig
        | R::UpdatePreferences
        | R::CreatePushSubscription
        | R::UpdatePushPreferences => BodyKind::Json(16 * KIB),
        R::TestAccount | R::CreateAccount => BodyKind::Json(160 * KIB),
        R::PerformAction => BodyKind::Json(128 * KIB),
        // Body text up to 2 000 000 and HTML up to 4 000 000 UTF-16 units,
        // JSON-escaped.
        R::CreateDraft | R::UpdateDraft => BodyKind::Json(24 * MIB),
        R::AddDraftAttachment => BodyKind::Raw(MAX_UPLOAD_BYTES),
        _ => BodyKind::None,
    }
}

/// Total time to receive a request body, from the end of the headers
/// (security review F-03: a slow body cannot hold a connection). Public
/// routes (bodies of at most 64 KiB) get 5 s, so a slow anonymous request
/// gives its budget slot back quickly (F-11); uploads, which only signed-in
/// sessions can make, get longer.
const fn body_deadline(kind: BodyKind, public: bool) -> Duration {
    if public {
        return Duration::from_secs(5);
    }
    match kind {
        BodyKind::Raw(_) => Duration::from_secs(120),
        BodyKind::Json(n) if n > 1024 * 1024 => Duration::from_secs(60),
        BodyKind::Json(_) | BodyKind::None => Duration::from_secs(15),
    }
}

/// How long a route may take.
const fn timeout(name: RouteName) -> Option<Duration> {
    use RouteName as R;
    match name {
        R::Events => None,
        R::TestAccount | R::CreateAccount => Some(Duration::from_secs(90)),
        // Local inference: up to 120 s for the running task, plus a short
        // wait in the AI queue.
        R::RunAiTask => Some(Duration::from_secs(180)),
        R::AddDraftAttachment | R::GetAttachment | R::GetMessageBody | R::GetMessageSource => {
            Some(Duration::from_secs(120))
        }
        _ => Some(super::REQUEST_TIMEOUT),
    }
}

const fn public_auth_route(name: RouteName) -> Option<PublicAuthRoute> {
    match name {
        RouteName::Enroll => Some(PublicAuthRoute::Enroll),
        RouteName::PasskeyLoginOptions => Some(PublicAuthRoute::PasskeyLoginOptions),
        RouteName::PasskeyLoginVerify => Some(PublicAuthRoute::PasskeyLoginVerify),
        RouteName::RecoverySignIn => Some(PublicAuthRoute::Recovery),
        RouteName::DesktopExchange => Some(PublicAuthRoute::BootstrapExchange),
        _ => None,
    }
}

const fn expensive(name: RouteName) -> Option<Expensive> {
    match name {
        RouteName::Search => Some(Expensive::Search),
        RouteName::TestAccount => Some(Expensive::AccountTest),
        RouteName::CreateAccount => Some(Expensive::AccountCreate),
        RouteName::StartOAuth => Some(Expensive::OAuthStart),
        RouteName::PerformAction | RouteName::UndoAction => Some(Expensive::Actions),
        RouteName::AddDraftAttachment => Some(Expensive::Upload),
        RouteName::CreatePairingCode => Some(Expensive::PairingCode),
        _ => None,
    }
}

fn refused(decision: &RateDecision, what: &'static str) -> ApiFailure {
    tracing::warn!(target: "offtray_server::guard", limiter = what, "rate limited");
    ApiFailure::rate_limited(retry_after_secs(decision))
}

/// The limit of public routes without a preset (`/meta`, `/healthz`, the
/// OAuth callback).
pub fn public_limit(state: &AppState, client: &str) -> Result<(), ApiFailure> {
    let mine = state.limits.public_client.take(client);
    if !mine.allowed {
        return Err(refused(&mine, "public_client"));
    }
    let all = state.limits.public_global.take("*");
    if !all.allowed {
        return Err(refused(&all, "public_global"));
    }
    Ok(())
}

fn header_input<'a>(parts: &'a Parts, name: &str) -> HeaderInput<'a> {
    HeaderInput::from_values(parts.headers.get_all(name).iter().map(|v| v.to_str().ok()))
}

/// Entry point of every table route.
pub async fn dispatch(state: SharedState, name: RouteName, req: Request) -> Response {
    let rid = req
        .extensions()
        .get::<RequestId>()
        .map_or_else(|| Arc::from(""), |r| Arc::clone(&r.0));
    let mut response = match guarded(state, name, req, Arc::clone(&rid)).await {
        Ok(r) => r,
        Err(f) => f.respond(&rid),
    };
    response.extensions_mut().insert(RouteTag(name));
    response
}

#[allow(clippy::too_many_lines)] // every guard in one place, in order
async fn guarded(
    state: SharedState,
    name: RouteName,
    req: Request,
    rid: Arc<str>,
) -> Result<Response, ApiFailure> {
    let route = name.route();
    let client = super::client_key(&state, &req);
    let (mut parts, body) = req.into_parts();
    let host_match = parts
        .extensions
        .get::<HostMatch>()
        .copied()
        .unwrap_or(HostMatch::Loopback);

    // Origin / Sec-Fetch-Site. The OAuth callback is a top-level
    // navigation from the provider (cross-site by design) and is
    // authenticated by its single-use state instead.
    if route.auth != RouteAuth::OauthCallback {
        let rule = OriginRule::for_request(parts.method.as_str(), name == RouteName::Events);
        let policy = state.host().policy;
        if let Err(reason) = policy.check_origin(
            rule,
            header_input(&parts, header::ORIGIN.as_str()),
            header_input(&parts, "sec-fetch-site"),
        ) {
            tracing::warn!(target: "offtray_server::guard", reason = reason.as_str(), "origin rejected");
            return Err(ApiFailure::new(
                ApiErrorCode::OriginRejected,
                "The request did not come from this server's own page.",
            ));
        }
    }

    // Rate limits on every unauthenticated route.
    match route.auth {
        RouteAuth::Public | RouteAuth::Bootstrap => {
            if let Some(preset) = public_auth_route(name) {
                let d = state.limits.auth.check(preset, &client);
                if !d.allowed {
                    return Err(refused(&d, "auth"));
                }
            } else {
                public_limit(&state, &client)?;
            }
        }
        RouteAuth::OauthCallback => public_limit(&state, &client)?,
        RouteAuth::Session => {}
    }

    // Session: the cookie AND the session token header (security review
    // F-02: the cookie alone never authenticates, on any session route,
    // GET included). Either missing or wrong is `401 unauthenticated`.
    let session = if route.auth == RouteAuth::Session {
        let s = authenticate(&state, &parts, host_match).await?;
        let presented = {
            let mut values = parts.headers.get_all(offtray_contracts::CSRF_HEADER).iter();
            match (values.next(), values.next()) {
                (Some(v), None) => v.to_str().ok(),
                _ => None,
            }
        };
        if !state.auth.sessions.verify_csrf(&s.record, presented) {
            tracing::warn!(target: "offtray_server::guard", "session token header rejected");
            return Err(ApiFailure::unauthenticated());
        }
        if let Some(conn) = parts.extensions.get::<super::server::ConnAuth>() {
            conn.mark();
        }
        Some(s)
    } else {
        None
    };

    if let (Some(kind), Some(s)) = (expensive(name), &session)
        && let Some(limiter) = state.limits.expensive.get(&kind)
    {
        let d = limiter.take(s.record.id.as_str());
        if !d.allowed {
            return Err(refused(&d, kind.as_str()));
        }
    }

    // Path parameters (percent-decoded by the router).
    let params = match RawPathParams::from_request_parts(&mut parts, &()).await {
        Ok(p) => p
            .iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        Err(_) if route.path_params().next().is_none() => Vec::new(),
        Err(_) => {
            let first = route.path_params().next().unwrap_or("");
            return Err(ApiFailure::invalid(first, "is not a valid identifier"));
        }
    };

    let kind = body_kind(name);
    let public = route.auth != RouteAuth::Session;
    let body = tokio::time::timeout(
        body_deadline(kind, public),
        request::read_body(&parts, body, kind),
    )
    .await
    .map_err(|_| {
        tracing::warn!(target: "offtray_server::http", "request body too slow");
        ApiFailure::invalid("", "the request body arrived too slowly")
    })??;

    // The anonymous in-flight budget (F-03, F-11, F-12) is taken only once
    // the body has arrived: a slow body never holds a slot, and a slot is
    // held only while a handler runs. Per client network under a global
    // ceiling with a reserve for networks holding none (`AnonymousBudget`).
    //
    // Only then does the request mark its connection busy, until it is
    // answered (bounded by the handler timeout): connection admission evicts
    // such a connection only after idle ones (F-12). A body still arriving
    // never counts as busy, so slow-body connections are evicted first
    // (review N-1).
    let (_anonymous, _active) = if public {
        let Some(slot) = state.anonymous.try_admit(&client) else {
            tracing::warn!(target: "offtray_server::guard", "anonymous request budget exhausted");
            return Err(ApiFailure::rate_limited(1));
        };
        let active = parts
            .extensions
            .get::<super::server::ConnAuth>()
            .map(super::server::ConnAuth::anonymous_request);
        (Some(slot), active)
    } else {
        (None, None)
    };

    let ctx = Ctx {
        state,
        route: name,
        parts,
        params,
        body,
        session,
        host_match,
        rid,
        client,
    };
    match timeout(name) {
        None => super::handlers::handle(ctx).await,
        Some(limit) => {
            if let Ok(r) = tokio::time::timeout(limit, super::handlers::handle(ctx)).await {
                r
            } else {
                tracing::warn!(target: "offtray_server::http", "request timed out");
                Err(ApiFailure::unavailable(
                    "The server took too long to answer. Try again.",
                ))
            }
        }
    }
}

/// Reads and validates the session cookie (expiry, idle timeout and
/// revocation are enforced by `SessionManager::validate` on every request).
async fn authenticate(
    state: &AppState,
    parts: &Parts,
    host_match: HostMatch,
) -> Result<SessionCtx, ApiFailure> {
    let lines = request::header_lines(&parts.headers, header::COOKIE.as_str());
    let Some(token) = read_session_cookie(&lines, host_match.secure()) else {
        return Err(ApiFailure::unauthenticated());
    };
    match state.auth.sessions.validate(token.expose()).await? {
        SessionValidation::Valid(record) => Ok(SessionCtx { record, token }),
        SessionValidation::Rejected(reason) => {
            tracing::info!(target: "offtray_server::auth", reason = reason.as_str(), "session rejected");
            Err(ApiFailure::unauthenticated())
        }
    }
}
