//! Injectable faults and the request log.

use std::time::{Duration, Instant};

use serde_json::Value;

/// The endpoint a request addressed (for faults and the request log).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// `POST /{tenant}/oauth2/v2.0/token`.
    Token,
    /// `GET /v1.0/me`.
    Me,
    /// `GET /v1.0/me/mailFolders/{id or well-known name}`.
    FolderGet,
    /// `GET /v1.0/me/mailFolders/delta`.
    FoldersDelta,
    /// `GET /v1.0/me/mailFolders/{id}/messages/delta`.
    MessagesDelta,
    /// `GET /v1.0/me/messages/{id}`.
    MessageGet,
    /// `GET /v1.0/me/messages/{id}/$value`.
    MessageValue,
    /// `PATCH /v1.0/me/messages/{id}`.
    MessagePatch,
    /// `POST /v1.0/me/messages/{id}/move`.
    MessageMove,
    /// `POST /v1.0/me/messages/{id}/copy`.
    MessageCopy,
    /// `POST /v1.0/me/messages` (a draft from MIME).
    MessageCreate,
    /// `DELETE /v1.0/me/messages/{id}`: allowed, recorded with whether the
    /// target was a draft.
    MessageDelete,
    /// `POST /v1.0/me/messages/{id}/permanentDelete`: refused and recorded.
    MessagePermanentDelete,
    /// `POST /v1.0/me/sendMail`.
    SendMail,
    Unknown,
}

impl Route {
    /// True for the Graph (bearer-protected) routes.
    pub const fn is_api(self) -> bool {
        !matches!(self, Self::Token | Self::Unknown)
    }
}

/// Which requests a fault applies to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultMatch {
    /// `None` matches every route.
    pub route: Option<Route>,
}

impl FaultMatch {
    pub fn route(route: Route) -> Self {
        Self { route: Some(route) }
    }

    pub fn any() -> Self {
        Self::default()
    }
}

/// What the fake does instead of (or before) answering normally.
#[derive(Debug, Clone, PartialEq)]
pub enum FaultAction {
    /// A Graph-style error body: `{"error": {"code", "message", "innerError"}}`.
    GraphError {
        status: u16,
        code: String,
        message: String,
        /// `Retry-After` header value, verbatim.
        retry_after: Option<String>,
    },
    /// Any status with this JSON body (token endpoint errors, odd bodies).
    Json {
        status: u16,
        body: Value,
        retry_after: Option<String>,
    },
    /// Answer normally after this delay.
    Delay(Duration),
    /// Hang until the fault is released (or removed), then answer normally.
    Stall,
    /// Read the whole request body, optionally apply the request, then close
    /// the connection without a response.
    DropAfterBody { process: bool },
    /// `200 OK` with a body that is not JSON.
    MalformedJson,
    /// `302 Found` with this `Location`.
    Redirect { location: String },
}

impl FaultAction {
    /// `429 Too Many Requests` (`ApplicationThrottled`) with `Retry-After`.
    pub fn throttled(retry_after: Option<&str>) -> Self {
        Self::GraphError {
            status: 429,
            code: "ApplicationThrottled".to_owned(),
            message: "Application is over its MailboxConcurrency limit.".to_owned(),
            retry_after: retry_after.map(str::to_owned),
        }
    }

    /// `503 Service Unavailable` with an optional `Retry-After`.
    pub fn unavailable(retry_after: Option<&str>) -> Self {
        Self::GraphError {
            status: 503,
            code: "ServiceUnavailable".to_owned(),
            message: "Service unavailable.".to_owned(),
            retry_after: retry_after.map(str::to_owned),
        }
    }

    /// Any 5xx without `Retry-After`.
    pub fn server_error(status: u16) -> Self {
        Self::GraphError {
            status,
            code: "InternalServerError".to_owned(),
            message: "Internal server error.".to_owned(),
            retry_after: None,
        }
    }

    /// A token-endpoint error in the Microsoft identity platform format.
    pub fn oauth_error(status: u16, error: &str, aadsts: u32) -> Self {
        Self::Json {
            status,
            body: crate::oauth::error_body(error, aadsts),
            retry_after: None,
        }
    }
}

/// One injected fault.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub matcher: FaultMatch,
    pub action: FaultAction,
    /// How many matching requests it affects; `None` until removed.
    pub times: Option<u32>,
    /// Matching requests to let through before the fault applies.
    pub after: u32,
}

impl Fault {
    pub fn new(matcher: FaultMatch, action: FaultAction) -> Self {
        Self {
            matcher,
            action,
            times: None,
            after: 0,
        }
    }

    /// Lets `n` matching requests through first.
    #[must_use]
    pub const fn after(mut self, n: u32) -> Self {
        self.after = n;
        self
    }

    #[must_use]
    pub const fn times(mut self, n: u32) -> Self {
        self.times = Some(n);
        self
    }

    #[must_use]
    pub const fn once(self) -> Self {
        self.times(1)
    }
}

/// Handle of an injected fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FaultId(pub u64);

/// One request the fake received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRecord {
    pub method: String,
    pub route: Route,
    /// Path without the query.
    pub path: String,
    /// Raw query string (test data only).
    pub query: String,
    pub bearer_present: bool,
    /// The `Host` header as sent.
    pub host: Option<String>,
    /// Every `Prefer` header value, joined with `, `.
    pub prefer: String,
    pub content_type: Option<String>,
    pub at: Instant,
}

impl RequestRecord {
    /// Value of a query parameter.
    pub fn param(&self, name: &str) -> Option<String> {
        form_urlencoded::parse(self.query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }

    /// True when the request asked for immutable ids.
    pub fn wants_immutable_ids(&self) -> bool {
        self.prefer.contains("IdType=\"ImmutableId\"")
    }
}
