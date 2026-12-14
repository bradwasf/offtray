//! Bring-your-own-client OAuth 2.0 for Gmail: authorization-code flow with
//! PKCE (S256), a 256-bit random `state`, offline access, the single
//! `gmail.modify` scope, and a host-supplied redirect URI that is either a
//! loopback `http://127.0.0.1:<port>/...` (or `http://[::1]:<port>/...`)
//! URL for a "Desktop app" client or an `https://` URL registered with a
//! "Web application" client. Nothing is brokered by the project.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use hyper::Method;
use offtray_contracts::provider::{
    CancellationToken, Clock, OAuthBegin, OAuthBeginRequest, OAuthCompletion, ProviderError,
    ProviderOAuthFlow, SecretJson,
};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use url::{Host, Url};

use crate::api::profile_with_token;
use crate::config::{
    GMAIL_MODIFY_SCOPE, GmailAuthorization, GmailCredentials, REQUESTED_SCOPES, has_control,
    valid_client_id, valid_token,
};
use crate::endpoints::{AUTH_PATH, GoogleEndpoints, REVOKE_PATH};
use crate::errors::oauth_error;
use crate::http::{HttpClient, HttpRequest};
use crate::tokens::{TokenGrant, token_request};

/// Pending flows older than this are refused by `complete`.
const PENDING_TTL_MS: i64 = 30 * 60 * 1000;

fn bad_request(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::permanent(message).with_diagnostic(format!("oauth:{diagnostic}"))
}

/// Which kind of Google OAuth client the redirect URI implies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// `http://127.0.0.1:<port>/...` or `http://[::1]:<port>/...`: a "Desktop app" client.
    Loopback,
    /// `https://<host>/...`: a "Web application" client with this redirect registered.
    Https,
}

/// Checks a redirect URI against Google's rules for the two client types
/// the adapter supports. Everything else (other schemes, `localhost`, plain
/// HTTP to a non-loopback host, user info, fragments, IP literals over
/// HTTPS, missing loopback port) is refused.
pub fn check_redirect_uri(uri: &str) -> Result<RedirectKind, ProviderError> {
    let refuse = |why: &str| {
        bad_request(
            "The redirect URI must be http://127.0.0.1:<port>/... (Desktop app client) or an https:// URL registered with a Web application client.",
            &format!("redirect:{why}"),
        )
    };
    if uri.len() > 2048 || has_control(uri) || uri.contains(char::is_whitespace) {
        return Err(refuse("characters"));
    }
    let url = Url::parse(uri).map_err(|_| refuse("parse"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("userinfo"));
    }
    if url.fragment().is_some() || uri.contains('#') {
        return Err(refuse("fragment"));
    }
    // Checked on the raw text: the URL parser removes dot segments.
    let raw_path = uri.split(['?', '#']).next().unwrap_or_default();
    if raw_path
        .split('/')
        .skip(3)
        .any(|s| s == ".." || s == "." || s.to_ascii_lowercase().contains("%2e"))
    {
        return Err(refuse("path"));
    }
    match (url.scheme(), url.host()) {
        ("http", Some(Host::Ipv4(ip))) if ip.is_loopback() && ip.octets() == [127, 0, 0, 1] => {}
        ("http", Some(Host::Ipv6(ip))) if ip.is_loopback() => {}
        ("http", _) => return Err(refuse("http-not-loopback")),
        ("https", Some(Host::Domain(d)))
            if d.contains('.') && !d.eq_ignore_ascii_case("localhost") =>
        {
            return Ok(RedirectKind::Https);
        }
        ("https", _) => return Err(refuse("https-host")),
        _ => return Err(refuse("scheme")),
    }
    // Loopback: the port must be explicit (the host's listener).
    let explicit_port = uri
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?']).next().unwrap_or_default())
        .is_some_and(|authority| {
            authority
                .rsplit_once(':')
                .is_some_and(|(_, p)| !p.is_empty() && !p.ends_with(']'))
        });
    if url.port().is_none() || !explicit_port {
        return Err(refuse("loopback-port"));
    }
    Ok(RedirectKind::Loopback)
}

/// 32 random bytes from AWS-LC, base64url (43 characters).
fn random_token() -> Result<String, ProviderError> {
    let mut bytes = [0u8; 32];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| {
        ProviderError::permanent("Secure randomness is unavailable.").with_diagnostic("oauth:rand")
    })?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The S256 PKCE challenge: `BASE64URL(SHA256(ASCII(verifier)))` (RFC 7636).
pub fn pkce_challenge(verifier: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.as_ref())
}

/// What `begin` keeps for `complete` (host memory only).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pending {
    version: u8,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    redirect_uri: String,
    code_verifier: String,
    created_at: i64,
}

/// The `ProviderOAuthFlow` for Gmail.
pub struct GmailOAuthFlow {
    http: Arc<HttpClient>,
    endpoints: Arc<GoogleEndpoints>,
    clock: Arc<dyn Clock>,
    timeout: Duration,
}

impl std::fmt::Debug for GmailOAuthFlow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GmailOAuthFlow").finish_non_exhaustive()
    }
}

impl GmailOAuthFlow {
    pub(crate) fn new(
        http: Arc<HttpClient>,
        endpoints: Arc<GoogleEndpoints>,
        clock: Arc<dyn Clock>,
        timeout: Duration,
    ) -> Self {
        Self {
            http,
            endpoints,
            clock,
            timeout,
        }
    }
}

#[async_trait]
impl ProviderOAuthFlow for GmailOAuthFlow {
    fn begin(&self, request: &OAuthBeginRequest) -> Result<OAuthBegin, ProviderError> {
        if !valid_client_id(&request.client_id) {
            return Err(bad_request(
                "The OAuth client ID is not valid. Copy it from the Google Cloud console.",
                "client-id",
            ));
        }
        if request
            .client_secret
            .as_deref()
            .is_some_and(|s| !valid_token(s, 256))
        {
            return Err(bad_request(
                "The OAuth client secret is not valid. Copy it from the Google Cloud console.",
                "client-secret",
            ));
        }
        let kind = check_redirect_uri(&request.redirect_uri)?;
        let state = random_token()?;
        let verifier = random_token()?;
        let challenge = pkce_challenge(&verifier);
        let scope = REQUESTED_SCOPES.join(" ");
        let mut params: Vec<(&str, &str)> = vec![
            ("client_id", request.client_id.as_str()),
            ("redirect_uri", request.redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", scope.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("access_type", "offline"),
        ];
        // Desktop (loopback) clients always get a refresh token. A web client
        // gets one only on the first consent unless consent is prompted again.
        if kind == RedirectKind::Https {
            params.push(("prompt", "consent"));
        }
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params)
            .finish();
        let authorization_url =
            format!("{}{AUTH_PATH}?{query}", self.endpoints.accounts.base_url());
        let pending = Pending {
            version: 1,
            client_id: request.client_id.clone(),
            client_secret: request.client_secret.clone(),
            redirect_uri: request.redirect_uri.clone(),
            code_verifier: verifier,
            created_at: self.clock.now().as_millis(),
        };
        Ok(OAuthBegin {
            authorization_url,
            state,
            pending: SecretJson::new(serde_json::to_value(&pending).unwrap_or_default()),
        })
    }

    async fn complete(
        &self,
        pending: &SecretJson,
        code: &str,
        cancel: &CancellationToken,
    ) -> Result<OAuthCompletion, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let pending: Pending = serde_json::from_value(pending.expose().clone()).map_err(|_| {
            bad_request("The sign-in attempt is not valid. Start again.", "pending")
        })?;
        if pending.version != 1 || !valid_client_id(&pending.client_id) {
            return Err(bad_request(
                "The sign-in attempt is not valid. Start again.",
                "pending",
            ));
        }
        let age_ms = self
            .clock
            .now()
            .as_millis()
            .saturating_sub(pending.created_at);
        if age_ms > PENDING_TTL_MS {
            return Err(bad_request(
                "The sign-in attempt expired. Start again.",
                "pending-expired",
            ));
        }
        if !valid_token(code, 4096) {
            return Err(bad_request(
                "The authorization code is not valid. Start again.",
                "code",
            ));
        }
        let grant = self.redeem(&pending, code, cancel).await?;
        let scopes = grant.scopes.clone().unwrap_or_default();
        if !scopes.iter().any(|s| s == GMAIL_MODIFY_SCOPE) {
            self.revoke_quietly(&grant.access_token).await;
            return Err(bad_request(
                "Gmail access was not granted. Sign in again and allow Offtray to read, organize and send your mail (the Gmail checkbox on Google's consent screen).",
                "scope-missing",
            ));
        }
        let Some(refresh_token) = grant.refresh_token.clone() else {
            self.revoke_quietly(&grant.access_token).await;
            return Err(bad_request(
                "Google did not return a refresh token. Remove the app's access in your Google Account (Security, Third-party apps with account access) and sign in again.",
                "no-refresh-token",
            ));
        };
        let profile = profile_with_token(
            &self.http,
            &self.endpoints,
            &grant.access_token,
            self.timeout,
            cancel,
            self.clock.as_ref(),
        )
        .await?;
        let email = profile.email_address.trim().to_owned();
        if email.len() < 3 || email.len() > 320 || !email.contains('@') || has_control(&email) {
            return Err(
                ProviderError::transient("Gmail sent an unreadable response.")
                    .with_diagnostic("profile:address"),
            );
        }
        let now = self.clock.now().as_millis();
        let expires = i64::try_from(grant.expires_in)
            .unwrap_or(3600)
            .saturating_mul(1000);
        let authorization = GmailAuthorization {
            version: GmailAuthorization::VERSION,
            credentials: GmailCredentials {
                version: GmailCredentials::VERSION,
                client_id: pending.client_id,
                client_secret: pending.client_secret,
                refresh_token,
                access_token: Some(grant.access_token),
                access_token_expires_at: Some(now.saturating_add(expires)),
                scopes,
            },
            email_address: email.clone(),
        };
        info!(op = "oauth_exchange", "authorization completed");
        Ok(OAuthCompletion {
            authorization: authorization.to_secret(),
            email_address: email,
        })
    }
}

impl GmailOAuthFlow {
    /// Exchanges the authorization code at the token endpoint.
    async fn redeem(
        &self,
        pending: &Pending,
        code: &str,
        cancel: &CancellationToken,
    ) -> Result<TokenGrant, ProviderError> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", pending.code_verifier.as_str()),
            ("client_id", pending.client_id.as_str()),
            ("redirect_uri", pending.redirect_uri.as_str()),
        ];
        if let Some(secret) = pending.client_secret.as_deref() {
            form.push(("client_secret", secret));
        }
        token_request(
            &self.http,
            &self.endpoints,
            &form,
            self.timeout,
            cancel,
            self.clock.as_ref(),
        )
        .await
        .inspect_err(|e| {
            warn!(op = "oauth_exchange", category = ?e.category, diagnostic = e.diagnostic.as_deref().unwrap_or(""), "code exchange failed");
        })
    }

    async fn revoke_quietly(&self, token: &str) {
        let cancel = CancellationToken::new();
        if let Err(e) = revoke_token(
            &self.http,
            &self.endpoints,
            token,
            self.timeout,
            &cancel,
            self.clock.as_ref(),
        )
        .await
        {
            warn!(op = "oauth_revoke", category = ?e.category, "revoking an unusable grant failed");
        }
    }
}

/// Revokes a token (refresh or access) at Google.
pub(crate) async fn revoke_token(
    http: &HttpClient,
    endpoints: &GoogleEndpoints,
    token: &str,
    timeout: Duration,
    cancel: &CancellationToken,
    clock: &dyn Clock,
) -> Result<(), ProviderError> {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("token", token)
        .finish();
    let response = http
        .execute(
            HttpRequest {
                method: Method::POST,
                origin: &endpoints.oauth2,
                target: REVOKE_PATH.to_owned(),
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
    match response.status {
        // 400: already invalid, nothing left to revoke.
        200..=299 | 400 => Ok(()),
        s => Err(oauth_error(
            s,
            &response.headers,
            &response.body,
            clock.now(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uris() {
        for ok in [
            "http://127.0.0.1:8765/api/v1/oauth/callback",
            "http://127.0.0.1:1/",
            "http://[::1]:9000/cb",
        ] {
            assert_eq!(
                check_redirect_uri(ok).ok(),
                Some(RedirectKind::Loopback),
                "{ok}"
            );
        }
        assert_eq!(
            check_redirect_uri("https://mail.example.test/api/v1/oauth/callback").ok(),
            Some(RedirectKind::Https)
        );
        for bad in [
            "http://localhost:8765/cb",
            "http://127.0.0.1/cb",
            "http://127.0.0.2:8765/cb",
            "http://192.0.2.1:8765/cb",
            "http://mail.example.test/cb",
            "https://192.0.2.1/cb",
            "https://localhost/cb",
            "https://user:pw@mail.example.test/cb",
            "https://mail.example.test/cb#frag",
            "https://mail.example.test/a/../cb",
            "ftp://mail.example.test/cb",
            "com.example.app:/cb",
            "javascript:alert(1)",
            "",
            "http://127.0.0.1:8765/c b",
        ] {
            assert!(check_redirect_uri(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pkce_matches_rfc7636() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
