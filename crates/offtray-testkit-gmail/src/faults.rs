//! Injectable faults and the request log.

use std::time::{Duration, Instant};

use serde_json::Value;

/// The endpoint a request addressed (for faults and the request log).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    Token,
    Revoke,
    Profile,
    LabelsList,
    LabelsGet,
    MessagesList,
    MessagesGet,
    MessagesSend,
    MessagesModify,
    MessagesBatchModify,
    MessagesTrash,
    MessagesUntrash,
    /// `messages.delete`: refused by the fake (the permanent-delete scope is never granted).
    MessagesDelete,
    /// `messages.batchDelete`: refused like `MessagesDelete`.
    MessagesBatchDelete,
    HistoryList,
    DraftsList,
    DraftsCreate,
    DraftsGet,
    DraftsUpdate,
    DraftsDelete,
    SendAsList,
    Unknown,
}

impl Route {
    /// True for the permanent-delete endpoints.
    pub const fn is_delete(self) -> bool {
        matches!(self, Self::MessagesDelete | Self::MessagesBatchDelete)
    }

    /// True for the Gmail API (bearer-protected) routes.
    pub const fn is_api(self) -> bool {
        !matches!(self, Self::Token | Self::Revoke | Self::Unknown)
    }
}

/// Which requests a fault applies to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultMatch {
    /// `None` matches every route.
    pub route: Option<Route>,
    /// For `messages.get`: only this `format` (`raw`, `metadata`, `minimal`).
    pub format: Option<String>,
}

impl FaultMatch {
    pub fn route(route: Route) -> Self {
        Self {
            route: Some(route),
            format: None,
        }
    }

    pub fn get_format(format: &str) -> Self {
        Self {
            route: Some(Route::MessagesGet),
            format: Some(format.to_owned()),
        }
    }

    pub fn any() -> Self {
        Self::default()
    }
}

/// What the fake does instead of (or before) answering normally.
#[derive(Debug, Clone, PartialEq)]
pub enum FaultAction {
    /// A Google-style error body: `{"error": {"code", "message", "errors": [{"reason", ...}], "status"}}`.
    GoogleError {
        status: u16,
        reason: String,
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
    /// `429 Too Many Requests` (`rateLimitExceeded`) with `Retry-After`.
    pub fn too_many_requests(retry_after: Option<&str>) -> Self {
        Self::GoogleError {
            status: 429,
            reason: "rateLimitExceeded".to_owned(),
            message: "Too many concurrent requests for user.".to_owned(),
            retry_after: retry_after.map(str::to_owned),
        }
    }

    /// `403` with a usage-limit reason (`userRateLimitExceeded`, `rateLimitExceeded`, `dailyLimitExceeded`).
    pub fn forbidden(reason: &str, retry_after: Option<&str>) -> Self {
        Self::GoogleError {
            status: 403,
            reason: reason.to_owned(),
            message: format!("Forbidden: {reason}"),
            retry_after: retry_after.map(str::to_owned),
        }
    }

    /// A 5xx `backendError`.
    pub fn server_error(status: u16) -> Self {
        Self::GoogleError {
            status,
            reason: "backendError".to_owned(),
            message: "Backend Error".to_owned(),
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
    pub at: Instant,
}

impl RequestRecord {
    /// Value of a query parameter.
    pub fn param(&self, name: &str) -> Option<String> {
        form_urlencoded::parse(self.query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }
}
