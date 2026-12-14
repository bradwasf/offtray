//! Access tokens: refreshed before they expire and after a 401, one refresh
//! at a time (single flight), rotated tokens persisted through the
//! `CredentialSink`, and a latch after `invalid_grant` so a dead
//! authorization never causes a request loop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hyper::Method;
use offtray_contracts::provider::{CancellationToken, Clock, CredentialSink, ProviderError};
use serde::Deserialize;
use tracing::{debug, warn};

use crate::config::{GMAIL_MODIFY_SCOPE, GmailCredentials, valid_token};
use crate::endpoints::{GoogleEndpoints, TOKEN_PATH};
use crate::errors::oauth_error;
use crate::http::{HttpClient, HttpRequest};

/// A successful token-endpoint response.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TokenGrant {
    pub access_token: String,
    pub expires_in: u64,
    pub refresh_token: Option<String>,
    /// Granted scopes, when reported.
    pub scopes: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct TokenJson {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
}

fn bad_response() -> ProviderError {
    ProviderError::transient("Google sent an unreadable sign-in response.")
        .with_diagnostic("oauth:response")
}

/// POSTs a form to the token endpoint (never with a bearer token).
pub(crate) async fn token_request(
    http: &HttpClient,
    endpoints: &GoogleEndpoints,
    form: &[(&str, &str)],
    timeout: Duration,
    cancel: &CancellationToken,
    clock: &dyn Clock,
) -> Result<TokenGrant, ProviderError> {
    let body: String = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form.iter())
        .finish();
    let response = http
        .execute(
            HttpRequest {
                method: Method::POST,
                origin: &endpoints.oauth2,
                target: TOKEN_PATH.to_owned(),
                content_type: Some("application/x-www-form-urlencoded"),
                body: Bytes::from(body),
                bearer: None,
                timeout,
                max_body: 64 * 1024,
                fresh: false,
            },
            cancel,
        )
        .await
        .map_err(crate::http::HttpFailure::into_provider)?;
    if response.status != 200 {
        return Err(oauth_error(
            response.status,
            &response.headers,
            &response.body,
            clock.now(),
        ));
    }
    let json: TokenJson = serde_json::from_slice(&response.body).map_err(|_| bad_response())?;
    if !valid_token(&json.access_token, 4096)
        || json
            .refresh_token
            .as_deref()
            .is_some_and(|r| !valid_token(r, 2048))
        || json
            .token_type
            .as_deref()
            .is_some_and(|t| !t.eq_ignore_ascii_case("bearer"))
    {
        return Err(bad_response());
    }
    Ok(TokenGrant {
        access_token: json.access_token,
        expires_in: json.expires_in.unwrap_or(3600).clamp(1, 86_400),
        refresh_token: json.refresh_token,
        scopes: json
            .scope
            .map(|s| s.split_whitespace().map(str::to_owned).collect()),
    })
}

struct State {
    creds: GmailCredentials,
    /// Incremented on every refresh; a 401 refreshes only if the token that
    /// failed is still the current one.
    generation: u64,
    /// The last refresh could not be persisted; retried on the next call.
    unsaved: bool,
}

/// Access-token source of one account.
pub(crate) struct TokenManager {
    http: Arc<HttpClient>,
    endpoints: Arc<GoogleEndpoints>,
    clock: Arc<dyn Clock>,
    sink: Arc<dyn CredentialSink>,
    state: tokio::sync::Mutex<State>,
    dead: AtomicBool,
    margin: Duration,
    timeout: Duration,
}

impl std::fmt::Debug for TokenManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenManager")
            .field("dead", &self.dead.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// A usable access token and the generation it belongs to.
#[derive(Clone)]
pub(crate) struct Bearer {
    pub token: String,
    pub generation: u64,
}

fn dead_error() -> ProviderError {
    ProviderError::auth(
        "Google rejected the stored authorization (revoked, expired or replaced). Sign in to Google again.",
    )
    .with_diagnostic("oauth:invalid_grant:latched")
}

impl TokenManager {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        http: Arc<HttpClient>,
        endpoints: Arc<GoogleEndpoints>,
        clock: Arc<dyn Clock>,
        sink: Arc<dyn CredentialSink>,
        creds: GmailCredentials,
        margin: Duration,
        timeout: Duration,
    ) -> Self {
        Self {
            http,
            endpoints,
            clock,
            sink,
            state: tokio::sync::Mutex::new(State {
                creds,
                generation: 0,
                unsaved: false,
            }),
            dead: AtomicBool::new(false),
            margin,
            timeout,
        }
    }

    async fn lock(
        &self,
        cancel: &CancellationToken,
    ) -> Result<tokio::sync::MutexGuard<'_, State>, ProviderError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ProviderError::cancelled()),
            g = self.state.lock() => Ok(g),
        }
    }

    fn fresh(&self, state: &State) -> bool {
        let now = self.clock.now().as_millis();
        let margin = i64::try_from(self.margin.as_millis()).unwrap_or(i64::MAX);
        state.creds.access_token.is_some()
            && state
                .creds
                .access_token_expires_at
                .is_some_and(|at| at.saturating_sub(margin) > now)
    }

    /// The current access token, refreshed first when it is missing or about
    /// to expire.
    /// The injected clock.
    pub(crate) fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    pub(crate) async fn bearer(&self, cancel: &CancellationToken) -> Result<Bearer, ProviderError> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(dead_error());
        }
        let mut state = self.lock(cancel).await?;
        if !self.fresh(&state) {
            self.refresh(&mut state, cancel).await?;
        } else if state.unsaved {
            self.persist(&mut state).await;
        }
        let token = state.creds.access_token.clone().ok_or_else(dead_error)?;
        Ok(Bearer {
            token,
            generation: state.generation,
        })
    }

    /// After a 401 with the token of `generation`: refresh unless another
    /// caller already did.
    pub(crate) async fn refresh_after_unauthorized(
        &self,
        generation: u64,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(dead_error());
        }
        let mut state = self.lock(cancel).await?;
        if state.generation == generation {
            self.refresh(&mut state, cancel).await?;
        }
        Ok(())
    }

    async fn refresh(
        &self,
        state: &mut State,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        let creds = &state.creds;
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", creds.refresh_token.as_str()),
            ("client_id", creds.client_id.as_str()),
        ];
        if let Some(secret) = creds.client_secret.as_deref() {
            form.push(("client_secret", secret));
        }
        let started = std::time::Instant::now();
        let grant = match token_request(
            &self.http,
            &self.endpoints,
            &form,
            self.timeout,
            cancel,
            self.clock.as_ref(),
        )
        .await
        {
            Ok(g) => g,
            Err(e) => {
                let latch = e.category == offtray_contracts::ErrorCategory::Auth
                    || e.diagnostic
                        .as_deref()
                        .is_some_and(|d| d.contains("admin_policy_enforced"));
                if latch && !e.is_cancelled() {
                    self.dead.store(true, Ordering::SeqCst);
                }
                warn!(
                    op = "token_refresh",
                    category = ?e.category,
                    diagnostic = e.diagnostic.as_deref().unwrap_or(""),
                    "access token refresh failed"
                );
                return Err(e);
            }
        };
        if let Some(scopes) = &grant.scopes
            && !scopes.iter().any(|s| s == GMAIL_MODIFY_SCOPE)
        {
            self.dead.store(true, Ordering::SeqCst);
            return Err(ProviderError::auth(
                "The authorization no longer includes Gmail access. Sign in to Google again and allow access to Gmail.",
            )
            .with_diagnostic("oauth:scope-missing"));
        }
        let now = self.clock.now().as_millis();
        let ttl = i64::try_from(grant.expires_in)
            .unwrap_or(3600)
            .saturating_mul(1000);
        state.creds.access_token = Some(grant.access_token);
        state.creds.access_token_expires_at = Some(now.saturating_add(ttl));
        let rotated = grant.refresh_token.is_some();
        if let Some(r) = grant.refresh_token {
            state.creds.refresh_token = r;
        }
        if let Some(s) = grant.scopes {
            state.creds.scopes = s;
        }
        state.generation += 1;
        state.unsaved = true;
        debug!(
            op = "token_refresh",
            rotated,
            ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "access token refreshed"
        );
        self.persist(state).await;
        Ok(())
    }

    async fn persist(&self, state: &mut State) {
        match self.sink.save(state.creds.to_secret()).await {
            Ok(()) => state.unsaved = false,
            Err(e) => warn!(
                op = "credentials_save",
                category = ?e.category,
                "refreshed credentials could not be stored; retrying on the next request"
            ),
        }
    }

    /// The refresh token and client identity (for revocation).
    pub(crate) async fn credentials(&self) -> GmailCredentials {
        self.state.lock().await.creds.clone()
    }
}
