//! Typed Gmail API calls. Every call goes to the Gmail origin with the
//! account's bearer token (the only place a bearer token is attached),
//! through the quota pacer and the in-flight bound, retries once after a
//! 401 with a refreshed token, and maps failures to `ProviderError`.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hyper::Method;
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{CancellationToken, Clock, ProviderError};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tracing::debug;

use crate::config::Timeouts;
use crate::endpoints::{API_PREFIX, GoogleEndpoints};
use crate::errors::{NotFoundAs, api_error};
use crate::http::{HttpClient, HttpFailure, HttpRequest, HttpResponse, MAX_JSON_BODY};
use crate::message::GmailMessage;
use crate::pacer::Pacer;
use crate::tokens::TokenManager;

/// Quota units per method (Gmail API usage limits page, see README).
pub(crate) mod cost {
    pub const PROFILE: u32 = 1;
    pub const LABELS_LIST: u32 = 1;
    pub const MESSAGES_LIST: u32 = 5;
    pub const MESSAGES_GET: u32 = 20;
    pub const MESSAGES_GET_RAW: u32 = 60;
    pub const MODIFY: u32 = 5;
    pub const BATCH_MODIFY: u32 = 50;
    pub const SEND: u32 = 100;
    pub const HISTORY: u32 = 2;
    pub const DRAFTS_CREATE: u32 = 10;
    pub const DRAFTS_UPDATE: u32 = 15;
    pub const DRAFTS_DELETE: u32 = 10;
    pub const DRAFTS_LIST: u32 = 5;
    pub const SEND_AS_LIST: u32 = 1;
}

/// Headers requested with `format=metadata`.
/// The last five are the topic signals of ADR 0025 (`SIGNAL_HEADERS`).
pub(crate) const METADATA_HEADERS: [&str; 15] = [
    "Message-ID",
    "In-Reply-To",
    "References",
    "Subject",
    "Date",
    "From",
    "To",
    "Cc",
    "Bcc",
    "Reply-To",
    "List-Id",
    "List-Unsubscribe",
    "List-Post",
    "Precedence",
    "Auto-Submitted",
];

/// Largest raw message accepted from `format=raw` (base64url in JSON).
const MAX_RAW_BODY: usize = 96 * 1024 * 1024;

/// True for ids that may be placed in a URL path: Gmail message, thread,
/// draft and label ids are short `[A-Za-z0-9_-]` strings.
pub(crate) fn is_gmail_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Profile {
    pub email_address: String,
    #[serde(default)]
    pub history_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LabelJson {
    pub id: String,
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

#[derive(Deserialize)]
struct LabelsList {
    #[serde(default)]
    labels: Vec<LabelJson>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageRef {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessagesList {
    #[serde(default)]
    pub messages: Vec<MessageRef>,
    #[serde(default)]
    pub next_page_token: Option<String>,
    #[serde(default)]
    pub result_size_estimate: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct HistoryMessage {
    pub message: MessageRef,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryLabels {
    pub message: MessageRef,
    #[serde(default)]
    pub label_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryRecord {
    pub id: String,
    #[serde(default)]
    pub messages_added: Vec<HistoryMessage>,
    #[serde(default)]
    pub messages_deleted: Vec<HistoryMessage>,
    #[serde(default)]
    pub labels_added: Vec<HistoryLabels>,
    #[serde(default)]
    pub labels_removed: Vec<HistoryLabels>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryList {
    #[serde(default)]
    pub history: Vec<HistoryRecord>,
    #[serde(default)]
    pub next_page_token: Option<String>,
    #[serde(default)]
    pub history_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendAsJson {
    pub send_as_email: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub is_primary: Option<bool>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub verification_status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendAsList {
    #[serde(default)]
    send_as: Vec<SendAsJson>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Draft {
    pub id: String,
    #[serde(default)]
    pub message: Option<MessageRef>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftsList {
    #[serde(default)]
    pub drafts: Vec<Draft>,
    #[serde(default)]
    pub next_page_token: Option<String>,
}

/// `messages.get` formats used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Minimal,
    Metadata,
    Raw,
}

/// Failure of a call that may have reached Gmail (only `messages.send`
/// cares about the difference).
#[derive(Debug)]
pub(crate) enum CallError {
    /// Nothing was processed, or a definite error response came back.
    Failed(ProviderError),
    /// The request was sent and no response arrived: outcome unknown.
    MaybeApplied(ProviderError),
}

impl CallError {
    pub(crate) fn into_provider(self) -> ProviderError {
        match self {
            Self::Failed(e) | Self::MaybeApplied(e) => e,
        }
    }
}

impl From<ProviderError> for CallError {
    fn from(e: ProviderError) -> Self {
        Self::Failed(e)
    }
}

struct Call {
    op: &'static str,
    method: Method,
    path: String,
    query: Vec<(&'static str, String)>,
    body: Option<Value>,
    cost: u32,
    /// Safe to repeat after a transport failure on a reused connection.
    idempotent: bool,
    max_body: usize,
    timeout: Duration,
    fresh: bool,
    /// Once dispatched, the exchange is not cancelled (`messages.send`:
    /// cancelling after the body may have reached Gmail would hide a send).
    detached: bool,
    not_found: NotFoundAs,
}

impl Call {
    fn get(op: &'static str, path: String, cost: u32, timeout: Duration) -> Self {
        Self {
            op,
            method: Method::GET,
            path,
            query: Vec::new(),
            body: None,
            cost,
            idempotent: true,
            max_body: MAX_JSON_BODY,
            timeout,
            fresh: false,
            detached: false,
            not_found: NotFoundAs::NotFound,
        }
    }

    fn post(op: &'static str, path: String, body: Value, cost: u32, timeout: Duration) -> Self {
        Self {
            method: Method::POST,
            body: Some(body),
            idempotent: false,
            ..Self::get(op, path, cost, timeout)
        }
    }

    fn target(&self) -> String {
        let mut target = format!("{API_PREFIX}{}", self.path);
        if !self.query.is_empty() {
            let q = form_urlencoded::Serializer::new(String::new())
                .extend_pairs(self.query.iter().map(|(k, v)| (*k, v.as_str())))
                .finish();
            target.push('?');
            target.push_str(&q);
        }
        target
    }
}

fn unreadable() -> ProviderError {
    ProviderError::transient("Gmail sent an unreadable response.").with_diagnostic("json")
}

/// Gmail API of one account.
pub(crate) struct Api {
    http: Arc<HttpClient>,
    endpoints: Arc<GoogleEndpoints>,
    tokens: Arc<TokenManager>,
    pacer: Pacer,
    timeouts: Timeouts,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("pacer", &self.pacer)
            .finish_non_exhaustive()
    }
}

impl Api {
    pub(crate) fn new(
        http: Arc<HttpClient>,
        endpoints: Arc<GoogleEndpoints>,
        tokens: Arc<TokenManager>,
        pacer: Pacer,
        timeouts: Timeouts,
    ) -> Self {
        Self {
            http,
            endpoints,
            tokens,
            pacer,
            timeouts,
        }
    }

    pub(crate) fn tokens(&self) -> &TokenManager {
        &self.tokens
    }

    async fn call(&self, c: &Call, cancel: &CancellationToken) -> Result<HttpResponse, CallError> {
        let target = c.target();
        let body = match &c.body {
            Some(v) => Bytes::from(v.to_string()),
            None => Bytes::new(),
        };
        let mut auth_retry = true;
        let mut transport_retry = c.idempotent;
        let mut fresh = c.fresh;
        let detached = CancellationToken::new();
        let exchange_cancel = if c.detached { &detached } else { cancel };
        loop {
            let bearer = self.tokens.bearer(cancel).await?;
            let permit = self.pacer.acquire(c.cost, cancel).await?;
            let started = std::time::Instant::now();
            let result = self
                .http
                .execute(
                    HttpRequest {
                        method: c.method.clone(),
                        origin: &self.endpoints.gmail,
                        target: target.clone(),
                        content_type: c.body.as_ref().map(|_| "application/json"),
                        body: body.clone(),
                        bearer: Some(&bearer.token),
                        timeout: c.timeout,
                        max_body: c.max_body,
                        fresh,
                    },
                    exchange_cancel,
                )
                .await;
            drop(permit);
            let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let response = match result {
                Ok(r) => r,
                Err(HttpFailure::Cancelled) => return Err(ProviderError::cancelled().into()),
                Err(HttpFailure::Connect(e)) => {
                    debug!(
                        op = c.op,
                        ms,
                        diagnostic = e.diagnostic.as_deref().unwrap_or(""),
                        "gmail request failed before sending"
                    );
                    return Err(e.into());
                }
                Err(HttpFailure::AfterSend { error, reused }) => {
                    debug!(
                        op = c.op,
                        ms,
                        reused,
                        diagnostic = error.diagnostic.as_deref().unwrap_or(""),
                        "gmail request failed after sending"
                    );
                    if transport_retry && reused {
                        transport_retry = false;
                        fresh = true;
                        continue;
                    }
                    return Err(if c.idempotent {
                        CallError::Failed(error)
                    } else {
                        CallError::MaybeApplied(error)
                    });
                }
            };
            debug!(op = c.op, status = response.status, ms, "gmail request");
            match response.status {
                200..=299 => return Ok(response),
                401 if auth_retry => {
                    auth_retry = false;
                    self.tokens
                        .refresh_after_unauthorized(bearer.generation, cancel)
                        .await?;
                }
                status => {
                    let e = api_error(
                        status,
                        &response.headers,
                        &response.body,
                        c.not_found,
                        self.tokens.clock().now(),
                    );
                    if e.category == ErrorCategory::RateLimited
                        && let Some(d) = e.retry_after
                    {
                        self.pacer.hold(d);
                    }
                    // A server error after a non-idempotent request may hide
                    // a request that was carried out.
                    if status >= 500 && !c.idempotent {
                        return Err(CallError::MaybeApplied(e));
                    }
                    return Err(CallError::Failed(e));
                }
            }
        }
    }

    async fn json<T: DeserializeOwned>(
        &self,
        c: &Call,
        cancel: &CancellationToken,
    ) -> Result<T, ProviderError> {
        let response = self
            .call(c, cancel)
            .await
            .map_err(CallError::into_provider)?;
        serde_json::from_slice(&response.body).map_err(|_| unreadable())
    }

    /// `Ok(None)` for a 404.
    async fn optional<T: DeserializeOwned>(
        &self,
        c: &Call,
        cancel: &CancellationToken,
    ) -> Result<Option<T>, ProviderError> {
        match self.json(c, cancel).await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.category == ErrorCategory::NotFound && !e.is_cancelled() => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn profile(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Profile, ProviderError> {
        self.json(
            &Call::get(
                "profile",
                "/profile".to_owned(),
                cost::PROFILE,
                self.timeouts.request,
            ),
            cancel,
        )
        .await
    }

    pub(crate) async fn labels(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<LabelJson>, ProviderError> {
        let list: LabelsList = self
            .json(
                &Call::get(
                    "labels_list",
                    "/labels".to_owned(),
                    cost::LABELS_LIST,
                    self.timeouts.request,
                ),
                cancel,
            )
            .await?;
        Ok(list.labels)
    }

    pub(crate) async fn list_messages(
        &self,
        q: Option<String>,
        page_token: Option<&str>,
        max: usize,
        include_spam_trash: bool,
        cancel: &CancellationToken,
    ) -> Result<MessagesList, ProviderError> {
        let mut c = Call::get(
            "messages_list",
            "/messages".to_owned(),
            cost::MESSAGES_LIST,
            self.timeouts.request,
        );
        c.query.push(("maxResults", max.clamp(1, 500).to_string()));
        if include_spam_trash {
            c.query.push(("includeSpamTrash", "true".to_owned()));
        }
        if let Some(q) = q {
            c.query.push(("q", q));
        }
        if let Some(t) = page_token {
            c.query.push(("pageToken", t.to_owned()));
        }
        self.json(&c, cancel).await
    }

    /// `messages.get`; `Ok(None)` when the message does not exist.
    pub(crate) async fn get_message(
        &self,
        id: &str,
        format: Format,
        cancel: &CancellationToken,
    ) -> Result<Option<GmailMessage>, ProviderError> {
        if !is_gmail_id(id) {
            return Ok(None);
        }
        let (name, cost, timeout, max_body) = match format {
            Format::Minimal => (
                "minimal",
                cost::MESSAGES_GET,
                self.timeouts.request,
                MAX_JSON_BODY,
            ),
            Format::Metadata => (
                "metadata",
                cost::MESSAGES_GET,
                self.timeouts.request,
                MAX_JSON_BODY,
            ),
            Format::Raw => (
                "raw",
                cost::MESSAGES_GET_RAW,
                self.timeouts.fetch_raw,
                MAX_RAW_BODY,
            ),
        };
        let mut c = Call::get("messages_get", format!("/messages/{id}"), cost, timeout);
        c.max_body = max_body;
        c.query.push(("format", name.to_owned()));
        if format == Format::Metadata {
            for h in METADATA_HEADERS {
                c.query.push(("metadataHeaders", h.to_owned()));
            }
        }
        self.optional(&c, cancel).await
    }

    /// `messages.get` for many ids at once (bounded by the in-flight limit),
    /// results in input order.
    pub(crate) async fn get_many(
        self: &Arc<Self>,
        ids: &[String],
        format: Format,
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<GmailMessage>>, ProviderError> {
        let mut out: Vec<Option<GmailMessage>> = vec![None; ids.len()];
        for (chunk_index, chunk) in ids.chunks(64).enumerate() {
            let mut set = JoinSet::new();
            for (i, id) in chunk.iter().enumerate() {
                let api = Arc::clone(self);
                let id = id.clone();
                let cancel = cancel.clone();
                set.spawn(async move { (i, api.get_message(&id, format, &cancel).await) });
            }
            while let Some(joined) = set.join_next().await {
                let (i, result) = joined.map_err(|_| {
                    ProviderError::transient("A Gmail request task failed.").with_diagnostic("task")
                })?;
                // The first error ends the whole call; the set aborts the rest.
                let message = result?;
                if let Some(slot) = out.get_mut(chunk_index * 64 + i) {
                    *slot = message;
                }
            }
        }
        Ok(out)
    }

    /// `messages.modify`; `Ok(false)` when the message does not exist.
    pub(crate) async fn modify(
        &self,
        id: &str,
        add: &[String],
        remove: &[String],
        cancel: &CancellationToken,
    ) -> Result<bool, ProviderError> {
        if !is_gmail_id(id) {
            return Ok(false);
        }
        let mut c = Call::post(
            "messages_modify",
            format!("/messages/{id}/modify"),
            json!({ "addLabelIds": add, "removeLabelIds": remove }),
            cost::MODIFY,
            self.timeouts.request,
        );
        // Label changes are idempotent.
        c.idempotent = true;
        Ok(self.optional::<Value>(&c, cancel).await?.is_some())
    }

    /// `messages.batchModify` (at most 1000 ids).
    pub(crate) async fn batch_modify(
        &self,
        ids: &[String],
        add: &[String],
        remove: &[String],
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        let mut c = Call::post(
            "messages_batch_modify",
            "/messages/batchModify".to_owned(),
            json!({ "ids": ids, "addLabelIds": add, "removeLabelIds": remove }),
            cost::BATCH_MODIFY,
            self.timeouts.request,
        );
        c.idempotent = true;
        self.call(&c, cancel)
            .await
            .map_err(CallError::into_provider)?;
        Ok(())
    }

    /// `history.list` after `start`; a 404 is `invalid_cursor`.
    pub(crate) async fn history(
        &self,
        start: u64,
        page_token: Option<&str>,
        max: usize,
        cancel: &CancellationToken,
    ) -> Result<HistoryList, ProviderError> {
        let mut c = Call::get(
            "history_list",
            "/history".to_owned(),
            cost::HISTORY,
            self.timeouts.request,
        );
        c.not_found = NotFoundAs::InvalidCursor;
        c.query.push(("startHistoryId", start.to_string()));
        c.query.push(("maxResults", max.clamp(1, 500).to_string()));
        for t in [
            "messageAdded",
            "messageDeleted",
            "labelAdded",
            "labelRemoved",
        ] {
            c.query.push(("historyTypes", t.to_owned()));
        }
        if let Some(t) = page_token {
            c.query.push(("pageToken", t.to_owned()));
        }
        self.json(&c, cancel).await
    }

    pub(crate) async fn send_as(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<SendAsJson>, ProviderError> {
        let list: SendAsList = self
            .json(
                &Call::get(
                    "send_as_list",
                    "/settings/sendAs".to_owned(),
                    cost::SEND_AS_LIST,
                    self.timeouts.request,
                ),
                cancel,
            )
            .await?;
        Ok(list.send_as)
    }

    fn message_body(raw: &[u8], thread_id: Option<&str>) -> Value {
        use base64::Engine as _;
        let mut message =
            json!({ "raw": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw) });
        if let (Some(t), Some(obj)) = (thread_id, message.as_object_mut()) {
            obj.insert("threadId".to_owned(), Value::String(t.to_owned()));
        }
        message
    }

    pub(crate) async fn create_draft(
        &self,
        raw: &[u8],
        thread_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Draft, ProviderError> {
        let c = Call::post(
            "drafts_create",
            "/drafts".to_owned(),
            json!({ "message": Self::message_body(raw, thread_id) }),
            cost::DRAFTS_CREATE,
            self.timeouts.send,
        );
        self.json(&c, cancel).await
    }

    /// `drafts.update`; `Ok(None)` when the draft does not exist.
    pub(crate) async fn update_draft(
        &self,
        draft_id: &str,
        raw: &[u8],
        thread_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<Draft>, ProviderError> {
        if !is_gmail_id(draft_id) {
            return Ok(None);
        }
        let mut c = Call::post(
            "drafts_update",
            format!("/drafts/{draft_id}"),
            json!({ "id": draft_id, "message": Self::message_body(raw, thread_id) }),
            cost::DRAFTS_UPDATE,
            self.timeouts.send,
        );
        c.method = Method::PUT;
        self.optional(&c, cancel).await
    }

    /// `drafts.delete`; `Ok(false)` when the draft does not exist.
    pub(crate) async fn delete_draft(
        &self,
        draft_id: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, ProviderError> {
        if !is_gmail_id(draft_id) {
            return Ok(false);
        }
        let mut c = Call::get(
            "drafts_delete",
            format!("/drafts/{draft_id}"),
            cost::DRAFTS_DELETE,
            self.timeouts.request,
        );
        c.method = Method::DELETE;
        match self.call(&c, cancel).await {
            Ok(_) => Ok(true),
            Err(CallError::Failed(e))
                if e.category == ErrorCategory::NotFound && !e.is_cancelled() =>
            {
                Ok(false)
            }
            Err(e) => Err(e.into_provider()),
        }
    }

    pub(crate) async fn list_drafts(
        &self,
        page_token: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<DraftsList, ProviderError> {
        let mut c = Call::get(
            "drafts_list",
            "/drafts".to_owned(),
            cost::DRAFTS_LIST,
            self.timeouts.request,
        );
        c.query.push(("maxResults", "500".to_owned()));
        if let Some(t) = page_token {
            c.query.push(("pageToken", t.to_owned()));
        }
        self.json(&c, cancel).await
    }

    /// `messages.send` on a fresh connection, never retried after the body
    /// was sent.
    pub(crate) async fn send(
        &self,
        raw: &[u8],
        thread_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(), CallError> {
        let mut c = Call::post(
            "messages_send",
            "/messages/send".to_owned(),
            Self::message_body(raw, thread_id),
            cost::SEND,
            self.timeouts.send,
        );
        c.fresh = true;
        c.detached = true;
        self.call(&c, cancel).await.map(|_| ())
    }
}

/// `users.getProfile` with an explicit access token (OAuth completion and
/// account setup, before an account exists).
pub(crate) async fn profile_with_token(
    http: &HttpClient,
    endpoints: &GoogleEndpoints,
    access_token: &str,
    timeout: Duration,
    cancel: &CancellationToken,
    clock: &dyn Clock,
) -> Result<Profile, ProviderError> {
    let response = http
        .execute(
            HttpRequest {
                method: Method::GET,
                origin: &endpoints.gmail,
                target: format!("{API_PREFIX}/profile"),
                content_type: None,
                body: Bytes::new(),
                bearer: Some(access_token),
                timeout,
                max_body: 64 * 1024,
                fresh: false,
            },
            cancel,
        )
        .await
        .map_err(HttpFailure::into_provider)?;
    if !(200..=299).contains(&response.status) {
        return Err(api_error(
            response.status,
            &response.headers,
            &response.body,
            NotFoundAs::NotFound,
            clock.now(),
        ));
    }
    serde_json::from_slice(&response.body).map_err(|_| unreadable())
}
