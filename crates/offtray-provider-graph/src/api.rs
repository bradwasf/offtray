//! Typed Microsoft Graph calls. Every call goes to the Graph origin with
//! the account's bearer token (the only place a bearer token is attached)
//! and `Prefer: IdType="ImmutableId"` (ids that survive moves), through the
//! pacer and the in-flight bound; it retries once after a 401 with a
//! refreshed token and maps failures to `ProviderError`. `@odata.nextLink`
//! and `@odata.deltaLink` values are opaque, but are followed only after
//! [`Api::checked_link`] confirmed they point at the configured Graph
//! origin and at the expected delta resource.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use hyper::Method;
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{CancellationToken, Clock, ProviderError};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tracing::debug;
use url::{Position, Url};

use crate::config::{Timeouts, has_control};
use crate::endpoints::{API_PREFIX, GRAPH_VERSION, MicrosoftEndpoints, Origin};
use crate::errors::{CallKind, api_error};
use crate::http::{HttpClient, HttpFailure, HttpRequest, HttpResponse, MAX_JSON_BODY};
use crate::pacer::Pacer;
use crate::tokens::TokenManager;

/// The `Prefer` value sent with every Graph request.
pub(crate) const IMMUTABLE_IDS: &str = "IdType=\"ImmutableId\"";

/// Largest raw message accepted from `$value`.
const MAX_RAW_BODY: usize = 150 * 1024 * 1024;
/// Largest `@odata.nextLink` / `deltaLink` followed or stored.
pub(crate) const MAX_LINK_LEN: usize = 8 * 1024;

/// Properties requested for messages in delta queries and reads.
pub(crate) const MESSAGE_SELECT: &str = "id,internetMessageId,subject,from,toRecipients,ccRecipients,bccRecipients,replyTo,receivedDateTime,isRead,isDraft,flag,conversationId,bodyPreview,hasAttachments,parentFolderId,unsubscribeEnabled";
/// Properties needed to plan a mutation.
pub(crate) const STATE_SELECT: &str = "id,parentFolderId,isRead,isDraft,flag";

/// True for ids that may be placed in a URL path. Graph ids are base64-like
/// strings (`A-Z a-z 0-9 - _ = + /`).
pub(crate) fn is_graph_id(id: &str) -> bool {
    (1..=512).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=' | b'+' | b'/'))
}

/// Percent-encodes an id for a path segment.
pub(crate) fn encode_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 8);
    for b in id.bytes() {
        match b {
            b'+' => out.push_str("%2B"),
            b'/' => out.push_str("%2F"),
            b'=' => out.push_str("%3D"),
            _ => out.push(char::from(b)),
        }
    }
    out
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct EmailAddressJson {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecipientJson {
    #[serde(default)]
    pub email_address: Option<EmailAddressJson>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FlagJson {
    #[serde(default)]
    pub flag_status: Option<String>,
}

impl FlagJson {
    pub(crate) fn flagged(&self) -> bool {
        self.flag_status.as_deref() == Some("flagged")
    }
}

/// A message as Graph reports it (only the selected properties).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageJson {
    pub id: String,
    #[serde(default)]
    pub internet_message_id: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub from: Option<RecipientJson>,
    #[serde(default)]
    pub to_recipients: Option<Vec<RecipientJson>>,
    #[serde(default)]
    pub cc_recipients: Option<Vec<RecipientJson>>,
    #[serde(default)]
    pub bcc_recipients: Option<Vec<RecipientJson>>,
    #[serde(default)]
    pub reply_to: Option<Vec<RecipientJson>>,
    #[serde(default)]
    pub received_date_time: Option<String>,
    #[serde(default)]
    pub is_read: Option<bool>,
    #[serde(default)]
    pub is_draft: Option<bool>,
    /// `@odata.etag`: changes whenever the item changes (edited, sent).
    #[serde(default, rename = "@odata.etag")]
    pub etag: Option<String>,
    #[serde(default)]
    pub flag: Option<FlagJson>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub body_preview: Option<String>,
    #[serde(default)]
    pub has_attachments: Option<bool>,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    /// True when the message carries a usable `List-Unsubscribe` header.
    /// The only list signal Graph exposes (ADR 0025).
    #[serde(default)]
    pub unsubscribe_enabled: Option<bool>,
}

/// A mail folder as Graph reports it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderJson {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub is_hidden: Option<bool>,
}

/// `GET /me`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Me {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub mail: Option<String>,
    #[serde(default)]
    pub user_principal_name: Option<String>,
}

impl Me {
    /// The mailbox address: `mail`, else a `userPrincipalName` that is an
    /// address (not a guest `#EXT#` name).
    pub(crate) fn address(&self) -> Option<String> {
        let ok = |a: &str| {
            crate::config::valid_address(a)
                && !a.contains("#EXT#")
                && !a.contains(char::is_whitespace)
        };
        self.mail
            .as_deref()
            .map(str::trim)
            .filter(|a| ok(a))
            .or_else(|| {
                self.user_principal_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|a| ok(a))
            })
            .map(str::to_owned)
    }

    pub(crate) fn display_name(&self) -> String {
        self.display_name
            .as_deref()
            .map_or_default(|n| n.chars().filter(|c| !c.is_control()).take(256).collect())
    }
}

/// One page of a delta query; items stay raw so `@removed` can be seen.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct DeltaPage {
    #[serde(default)]
    pub value: Vec<Value>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink", default)]
    pub delta_link: Option<String>,
}

/// Which delta resource a link must address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkKind {
    Folders,
    Messages,
}

/// Failure of a call that may have reached Graph (only `sendMail` cares
/// about the difference).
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

enum Body {
    None,
    Json(Value),
    /// Base64 MIME (`Content-Type: text/plain`).
    Mime(Bytes),
}

struct Call {
    op: &'static str,
    method: Method,
    /// Origin-form target (`/v1.0/...?...`).
    target: String,
    body: Body,
    /// Safe to repeat after a transport failure on a reused connection.
    idempotent: bool,
    max_body: usize,
    timeout: Duration,
    fresh: bool,
    /// Once dispatched, the exchange is not cancelled (`sendMail`:
    /// cancelling after the body may have reached Graph would hide a send).
    detached: bool,
    kind: CallKind,
    page_size: Option<usize>,
    /// `If-Match` precondition (an `@odata.etag` read just before).
    if_match: Option<String>,
}

impl Call {
    fn get(op: &'static str, path: &str, timeout: Duration) -> Self {
        Self {
            op,
            method: Method::GET,
            target: format!("{API_PREFIX}{path}"),
            body: Body::None,
            idempotent: true,
            max_body: MAX_JSON_BODY,
            timeout,
            fresh: false,
            detached: false,
            kind: CallKind::Normal,
            page_size: None,
            if_match: None,
        }
    }

    fn with_query(mut self, pairs: &[(&str, &str)]) -> Self {
        let q = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs.iter())
            .finish();
        self.target.push('?');
        self.target.push_str(&q);
        self
    }
}

fn unreadable() -> ProviderError {
    ProviderError::transient("Microsoft Graph sent an unreadable response.").with_diagnostic("json")
}

/// Checks a link against `origin` and returns its origin-form target.
pub(crate) fn link_target(origin: &Origin, link: &str, kind: LinkKind) -> Option<String> {
    if link.len() > MAX_LINK_LEN || has_control(link) || link.contains(char::is_whitespace) {
        return None;
    }
    let url = Url::parse(link).ok()?;
    let same_origin = url.scheme() == origin.scheme()
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(&origin.host))
        && url.port_or_known_default() == Some(origin.port)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    if !same_origin {
        return None;
    }
    // Exact segments, compared on the raw (still percent-encoded) path so an
    // encoded `/` or `.` cannot hide a traversal; the folder id, decoded,
    // must be a plain Graph id.
    let segs: Vec<&str> = url.path().strip_prefix('/')?.split('/').collect();
    let lit = |s: &str, want: &str| s.eq_ignore_ascii_case(want);
    let head_ok = segs.len() >= 3
        && lit(segs[0], GRAPH_VERSION.trim_start_matches('/'))
        && lit(segs[1], "me");
    let path_ok = head_ok
        && match kind {
            LinkKind::Folders => {
                segs.len() == 4 && lit(segs[2], "mailfolders") && lit(segs[3], "delta")
            }
            LinkKind::Messages => match segs.len() {
                // /v1.0/me/mailfolders('<id>')/messages/delta
                5 => {
                    lit(segs[3], "messages")
                        && lit(segs[4], "delta")
                        && segs[2]
                            .get(..13)
                            .is_some_and(|p| p.eq_ignore_ascii_case("mailfolders('"))
                        && segs[2].ends_with("')")
                        && segs[2].len() > 15
                        && folder_id_ok(&segs[2][13..segs[2].len() - 2])
                }
                // /v1.0/me/mailfolders/<id>/messages/delta
                6 => {
                    lit(segs[2], "mailfolders")
                        && folder_id_ok(segs[3])
                        && lit(segs[4], "messages")
                        && lit(segs[5], "delta")
                }
                _ => false,
            },
        };
    // Exactly one paging token, and only parameters Graph itself puts in
    // delta links (no `$expand` or anything else smuggled in).
    let mut tokens = 0;
    let mut query_ok = true;
    for (name, _) in url.query_pairs() {
        match name.as_ref() {
            "$skiptoken" | "$deltatoken" => tokens += 1,
            "$select" | "$top" | "$filter" | "$orderby" | "changeType" => {}
            _ => query_ok = false,
        }
    }
    (path_ok && query_ok && tokens == 1)
        .then(|| url[Position::BeforePath..Position::AfterQuery].to_owned())
}

/// A folder id taken from a link path segment: percent-decoded, it must be
/// a plain Graph id (so no `.`, `\\`, quotes or controls).
fn folder_id_ok(raw: &str) -> bool {
    let mut out = Vec::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: u8| (c as char).to_digit(16);
            let (Some(h), Some(l)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            ) else {
                return false;
            };
            out.push(u8::try_from(h * 16 + l).unwrap_or(0));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    std::str::from_utf8(&out).is_ok_and(is_graph_id)
}

/// Graph API of one account.
pub(crate) struct Api {
    http: Arc<HttpClient>,
    endpoints: Arc<MicrosoftEndpoints>,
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
        endpoints: Arc<MicrosoftEndpoints>,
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

    /// The origin-form target of a Graph link, when it may be followed.
    pub(crate) fn checked_link(&self, link: &str, kind: LinkKind) -> Option<String> {
        link_target(&self.endpoints.graph, link, kind)
    }

    #[allow(clippy::too_many_lines)] // the retry rules read best in one place
    async fn call(&self, c: &Call, cancel: &CancellationToken) -> Result<HttpResponse, CallError> {
        let (content_type, body) = match &c.body {
            Body::None => (None, Bytes::new()),
            Body::Json(v) => (Some("application/json"), Bytes::from(v.to_string())),
            Body::Mime(raw) => (Some("text/plain"), Bytes::from(STANDARD.encode(raw))),
        };
        let mut headers = vec![("prefer", IMMUTABLE_IDS.to_owned())];
        if let Some(n) = c.page_size {
            headers.push(("prefer", format!("odata.maxpagesize={n}")));
        }
        if let Some(etag) = &c.if_match {
            headers.push(("if-match", etag.clone()));
        }
        let mut auth_retry = true;
        let mut transport_retry = c.idempotent;
        let mut fresh = c.fresh;
        let detached = CancellationToken::new();
        let exchange_cancel = if c.detached { &detached } else { cancel };
        loop {
            let bearer = self.tokens.bearer(cancel).await?;
            let permit = self.pacer.acquire(1, cancel).await?;
            let started = std::time::Instant::now();
            let result = self
                .http
                .execute(
                    HttpRequest {
                        method: c.method.clone(),
                        origin: &self.endpoints.graph,
                        target: c.target.clone(),
                        content_type,
                        headers: headers.clone(),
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
                        "graph request failed before sending"
                    );
                    return Err(e.into());
                }
                Err(HttpFailure::AfterSend { error, reused }) => {
                    debug!(
                        op = c.op,
                        ms,
                        reused,
                        diagnostic = error.diagnostic.as_deref().unwrap_or(""),
                        "graph request failed after sending"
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
            debug!(op = c.op, status = response.status, ms, "graph request");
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
                        c.kind,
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

    pub(crate) async fn me(&self, cancel: &CancellationToken) -> Result<Me, ProviderError> {
        let c = Call::get("me", "", self.timeouts.request)
            .with_query(&[("$select", "displayName,mail,userPrincipalName")]);
        self.json(&c, cancel).await
    }

    /// A folder by well-known name (`inbox`, `archive`, ...); `None` when
    /// the mailbox has no such folder.
    pub(crate) async fn well_known(
        &self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<FolderJson>, ProviderError> {
        let c = Call::get(
            "folder_get",
            &format!("/mailFolders/{name}"),
            self.timeouts.request,
        )
        .with_query(&[("$select", "id,displayName,parentFolderId")]);
        self.optional(&c, cancel).await
    }

    /// One page of `mailFolders/delta`: the first page when `target` is
    /// `None`, else a checked `@odata.nextLink` target.
    pub(crate) async fn folders_page(
        &self,
        target: Option<String>,
        page_size: usize,
        cancel: &CancellationToken,
    ) -> Result<DeltaPage, ProviderError> {
        let mut c = Call::get("folders_delta", "/mailFolders/delta", self.timeouts.request);
        if let Some(t) = target {
            c.target = t;
        }
        c.page_size = Some(page_size);
        self.json(&c, cancel).await
    }

    /// One page of a folder's message delta: the first request of a round
    /// when `target` is `None` (with `$select` and the optional
    /// `receivedDateTime ge` filter), else a checked link target.
    pub(crate) async fn messages_page(
        &self,
        folder_id: &str,
        target: Option<String>,
        filter_ge: Option<&str>,
        page_size: usize,
        cancel: &CancellationToken,
    ) -> Result<DeltaPage, ProviderError> {
        let mut c = if let Some(t) = target {
            Call {
                target: t,
                ..Call::get("messages_delta", "", self.timeouts.request)
            }
        } else {
            let base = Call::get(
                "messages_delta",
                &format!("/mailFolders/{}/messages/delta", encode_id(folder_id)),
                self.timeouts.request,
            );
            match filter_ge {
                Some(at) => base.with_query(&[
                    ("$select", MESSAGE_SELECT),
                    ("$filter", &format!("receivedDateTime ge {at}")),
                ]),
                None => base.with_query(&[("$select", MESSAGE_SELECT)]),
            }
        };
        c.kind = crate::errors::CallKind::Delta;
        c.page_size = Some(page_size);
        self.json(&c, cancel).await
    }

    /// `GET /me/messages/{id}`; `Ok(None)` when it does not exist.
    pub(crate) async fn get_message(
        &self,
        id: &str,
        select: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<MessageJson>, ProviderError> {
        if !is_graph_id(id) {
            return Ok(None);
        }
        let c = Call::get(
            "message_get",
            &format!("/messages/{}", encode_id(id)),
            self.timeouts.request,
        )
        .with_query(&[("$select", select)]);
        self.optional(&c, cancel).await
    }

    /// `GET /me/messages/{id}/$value` (the MIME message); `Ok(None)` when it
    /// does not exist.
    pub(crate) async fn raw(
        &self,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Bytes>, ProviderError> {
        if !is_graph_id(id) {
            return Ok(None);
        }
        let mut c = Call::get(
            "message_value",
            &format!("/messages/{}/$value", encode_id(id)),
            self.timeouts.fetch_raw,
        );
        c.max_body = MAX_RAW_BODY;
        match self.call(&c, cancel).await {
            Ok(r) => Ok(Some(r.body)),
            Err(CallError::Failed(e))
                if e.category == ErrorCategory::NotFound && !e.is_cancelled() =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into_provider()),
        }
    }

    /// `PATCH /me/messages/{id}`; `Ok(false)` when it does not exist.
    pub(crate) async fn patch(
        &self,
        id: &str,
        body: Value,
        cancel: &CancellationToken,
    ) -> Result<bool, ProviderError> {
        if !is_graph_id(id) {
            return Ok(false);
        }
        let c = Call {
            method: Method::PATCH,
            body: Body::Json(body),
            ..Call::get(
                "message_patch",
                &format!("/messages/{}", encode_id(id)),
                self.timeouts.request,
            )
        };
        Ok(self.optional::<Value>(&c, cancel).await?.is_some())
    }

    /// `POST /me/messages/{id}/move` or `/copy`; the resulting message, or
    /// `Ok(None)` when the source does not exist.
    pub(crate) async fn move_or_copy(
        &self,
        id: &str,
        destination: &str,
        copy: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<MessageJson>, ProviderError> {
        if !is_graph_id(id) {
            return Ok(None);
        }
        let (op, action) = if copy {
            ("message_copy", "copy")
        } else {
            ("message_move", "move")
        };
        let c = Call {
            method: Method::POST,
            body: Body::Json(json!({ "destinationId": destination })),
            // Moving to the same folder again is harmless (immutable ids);
            // a repeated copy would duplicate the message.
            idempotent: !copy,
            ..Call::get(
                op,
                &format!("/messages/{}/{action}", encode_id(id)),
                self.timeouts.request,
            )
        };
        self.optional(&c, cancel).await
    }

    /// `POST /me/messages` with a MIME body: a new draft in Drafts.
    pub(crate) async fn create_draft(
        &self,
        raw: &[u8],
        cancel: &CancellationToken,
    ) -> Result<MessageJson, ProviderError> {
        let c = Call {
            method: Method::POST,
            body: Body::Mime(Bytes::copy_from_slice(raw)),
            idempotent: false,
            ..Call::get("draft_create", "/messages", self.timeouts.send)
        };
        self.json(&c, cancel).await
    }

    /// `DELETE /me/messages/{id}` (moves the item to Recoverable Items; it
    /// is never `permanentDelete`). Used only for drafts, with `If-Match`
    /// set to the etag read when the item was confirmed to be a draft, so an
    /// item that changed in between (sent from another client) is not
    /// removed: Graph answers 412, reported as a conflict. `Ok(false)` when
    /// it does not exist.
    pub(crate) async fn delete_message(
        &self,
        id: &str,
        if_match: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<bool, ProviderError> {
        if !is_graph_id(id) {
            return Ok(false);
        }
        let c = Call {
            method: Method::DELETE,
            if_match: if_match.map(str::to_owned),
            ..Call::get(
                "draft_delete",
                &format!("/messages/{}", encode_id(id)),
                self.timeouts.request,
            )
        };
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

    /// `POST /me/sendMail` with a MIME body (Graph saves the Sent copy) on
    /// a fresh connection, never retried after the body was sent.
    pub(crate) async fn send_mail(
        &self,
        raw: &[u8],
        cancel: &CancellationToken,
    ) -> Result<(), CallError> {
        let c = Call {
            method: Method::POST,
            body: Body::Mime(Bytes::copy_from_slice(raw)),
            idempotent: false,
            fresh: true,
            detached: true,
            ..Call::get("send_mail", "/sendMail", self.timeouts.send)
        };
        self.call(&c, cancel).await.map(|_| ())
    }
}

/// `GET /me` with an explicit access token (OAuth completion and account
/// setup, before an account exists).
pub(crate) async fn profile_with_token(
    http: &HttpClient,
    endpoints: &MicrosoftEndpoints,
    access_token: &str,
    timeout: Duration,
    cancel: &CancellationToken,
    clock: &dyn Clock,
) -> Result<Me, ProviderError> {
    let response = http
        .execute(
            HttpRequest {
                method: Method::GET,
                origin: &endpoints.graph,
                target: format!("{API_PREFIX}?$select=displayName,mail,userPrincipalName"),
                content_type: None,
                headers: vec![("prefer", IMMUTABLE_IDS.to_owned())],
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
            CallKind::Normal,
            clock.now(),
        ));
    }
    serde_json::from_slice(&response.body).map_err(|_| unreadable())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> Origin {
        MicrosoftEndpoints::microsoft().graph
    }

    #[test]
    fn links_must_stay_on_the_graph_origin() {
        let o = graph();
        let ok = "https://graph.microsoft.com/v1.0/me/mailfolders('AQMkAD=')/messages/delta?$skiptoken=abc";
        assert_eq!(
            link_target(&o, ok, LinkKind::Messages).as_deref(),
            Some("/v1.0/me/mailfolders('AQMkAD=')/messages/delta?$skiptoken=abc")
        );
        assert!(
            link_target(
                &o,
                "https://graph.microsoft.com/v1.0/me/mailFolders/delta?$deltatoken=x",
                LinkKind::Folders
            )
            .is_some()
        );
        // The path form, an id with base64 characters (one percent-encoded),
        // and the parameters Graph may carry along.
        assert!(
            link_target(
                &o,
                "https://graph.microsoft.com/v1.0/me/mailFolders/AQMk%2BAD%3D/messages/delta?$select=id&$deltatoken=x",
                LinkKind::Messages
            )
            .is_some()
        );
        for bad in [
            "http://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com.evil.example/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x",
            "https://evil.example/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com:8443/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x",
            // User info before the host (split so it does not read as an address).
            concat!(
                "https://user",
                "@graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x"
            ),
            "https://graph.microsoft.com/v1.0/me/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x#f",
            "https://graph.microsoft.com/v1.0/users/x/mailfolders('a')/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x y",
            "/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x",
            // Review G-02: encoded traversal, look-alike segments, extra or
            // look-alike query parameters, two tokens.
            "https://graph.microsoft.com/v1.0/me/mailfolders/..%2F..%2Fusers%2Fv/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders('..%2Fx')/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailFoldersX/y/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders/a/b/messages/delta?$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?foo=1&notskiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?$expand=x&$skiptoken=x",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/delta?$skiptoken=x&$deltatoken=y",
            "https://graph.microsoft.com/v1.0/me/mailfolders('a')/messages/deltaX?$skiptoken=x",
        ] {
            assert!(link_target(&o, bad, LinkKind::Messages).is_none(), "{bad}");
        }
    }

    #[test]
    fn ids_and_encoding() {
        assert!(is_graph_id("AAMkAGI2T+G9/AAA="));
        assert!(!is_graph_id("a~b"));
        assert!(!is_graph_id("../x"));
        assert!(!is_graph_id(""));
        assert_eq!(encode_id("a+b/c="), "a%2Bb%2Fc%3D");
    }

    #[test]
    fn profile_address() {
        let me = Me {
            display_name: None,
            mail: None,
            user_principal_name: Some("owner@outlook.example".to_owned()),
        };
        assert_eq!(me.address().as_deref(), Some("owner@outlook.example"));
        let guest = Me {
            display_name: None,
            mail: None,
            user_principal_name: Some("owner_example.com#EXT#@tenant.example".to_owned()),
        };
        assert_eq!(guest.address(), None);
    }
}
