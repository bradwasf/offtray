//! Bring-your-own public-client OAuth 2.0 for Microsoft accounts: the
//! authorization-code flow with PKCE (S256) against the Microsoft identity
//! platform v2.0 endpoints of the chosen tenant, a 256-bit random `state`,
//! `response_mode=query`, the scopes `offline_access Mail.ReadWrite
//! Mail.Send User.Read`, no client secret, and a host-supplied redirect URI
//! that is either a loopback `http://127.0.0.1:<port>/...` URL (Microsoft
//! ignores the port of loopback redirect URIs) or an `https://` URL, both
//! registered under the app's "Mobile and desktop applications" platform.
//! The owner's password is only ever typed into Microsoft's own page in the
//! browser; nothing is brokered by the project.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use offtray_contracts::provider::{
    CancellationToken, Clock, OAuthBegin, OAuthBeginRequest, OAuthCompletion, ProviderError,
    ProviderOAuthFlow, SecretJson,
};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use url::{Host, Url};

use crate::api::profile_with_token;
use crate::config::{
    GraphAuthorization, GraphCredentials, REQUESTED_SCOPES, has_control, has_mail_scopes,
    normalize_tenant, valid_client_id, valid_token,
};
use crate::endpoints::{MicrosoftEndpoints, authorize_path};
use crate::http::HttpClient;
use crate::tokens::{apply_grant, scope_param, token_request};

/// Pending flows older than this are refused by `complete`.
const PENDING_TTL_MS: i64 = 30 * 60 * 1000;

fn bad_request(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::permanent(message).with_diagnostic(format!("oauth:{diagnostic}"))
}

/// Which kind of redirect URI the host supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// `http://127.0.0.1:<port>/...`: registered as `http://127.0.0.1/...`.
    Loopback,
    /// `https://<host>/...`.
    Https,
}

/// Checks a redirect URI against what the Microsoft identity platform
/// accepts for a public client. Refused: other schemes, `localhost`, IPv6
/// loopback (unsupported by Microsoft), plain HTTP to anything but
/// `127.0.0.1`, user info, fragments, dot segments, IP literals over HTTPS
/// and a loopback URI without an explicit port.
pub fn check_redirect_uri(uri: &str) -> Result<RedirectKind, ProviderError> {
    let refuse = |why: &str| {
        bad_request(
            "The redirect URI must be http://127.0.0.1:<port>/... or an https:// URL registered under \"Mobile and desktop applications\".",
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
        ("http", Some(Host::Ipv4(ip))) if ip.octets() == [127, 0, 0, 1] => {}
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
                .is_some_and(|(_, p)| !p.is_empty())
        });
    if url.port().is_none() || !explicit_port {
        return Err(refuse("loopback-port"));
    }
    Ok(RedirectKind::Loopback)
}

/// The redirect URI to register for a loopback redirect: the same URI
/// without the port (Microsoft ignores loopback ports when matching).
pub fn registered_redirect_uri(uri: &str) -> String {
    match Url::parse(uri) {
        Ok(mut url) if url.scheme() == "http" => {
            let _ = url.set_port(None);
            url.to_string()
        }
        _ => uri.to_owned(),
    }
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
    tenant: String,
    redirect_uri: String,
    code_verifier: String,
    created_at: i64,
}

/// The `ProviderOAuthFlow` for Microsoft accounts.
pub struct GraphOAuthFlow {
    http: Arc<HttpClient>,
    endpoints: Arc<MicrosoftEndpoints>,
    clock: Arc<dyn Clock>,
    timeout: Duration,
}

impl std::fmt::Debug for GraphOAuthFlow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphOAuthFlow").finish_non_exhaustive()
    }
}

impl GraphOAuthFlow {
    pub(crate) fn new(
        http: Arc<HttpClient>,
        endpoints: Arc<MicrosoftEndpoints>,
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
impl ProviderOAuthFlow for GraphOAuthFlow {
    fn begin(&self, request: &OAuthBeginRequest) -> Result<OAuthBegin, ProviderError> {
        if !valid_client_id(&request.client_id) {
            return Err(bad_request(
                "The Application (client) ID is not valid. Copy it from the app's Overview page in the Microsoft Entra admin center.",
                "client-id",
            ));
        }
        if request.client_secret.is_some() {
            return Err(bad_request(
                "Microsoft accounts use a public client without a secret. Leave the client secret empty.",
                "client-secret",
            ));
        }
        let Some(tenant) = normalize_tenant(request.tenant.as_deref()) else {
            return Err(bad_request(
                "The tenant must be common, consumers, organizations, a tenant ID or a tenant domain.",
                "tenant",
            ));
        };
        check_redirect_uri(&request.redirect_uri)?;
        let state = random_token()?;
        let verifier = random_token()?;
        let challenge = pkce_challenge(&verifier);
        let scope = REQUESTED_SCOPES.join(" ");
        let params: [(&str, &str); 9] = [
            ("client_id", request.client_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", request.redirect_uri.as_str()),
            ("response_mode", "query"),
            ("scope", scope.as_str()),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            // Lets the owner pick the right account when several are signed in.
            ("prompt", "select_account"),
        ];
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params)
            .finish();
        let authorization_url = format!(
            "{}{}?{query}",
            self.endpoints.login.base_url(),
            authorize_path(&tenant)
        );
        let pending = Pending {
            version: 1,
            client_id: request.client_id.clone(),
            tenant,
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
        let invalid = || bad_request("The sign-in attempt is not valid. Start again.", "pending");
        let pending: Pending =
            serde_json::from_value(pending.expose().clone()).map_err(|_| invalid())?;
        if pending.version != 1
            || !valid_client_id(&pending.client_id)
            || normalize_tenant(Some(&pending.tenant)).as_deref() != Some(pending.tenant.as_str())
        {
            return Err(invalid());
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
        if !valid_token(code, 8192) {
            return Err(bad_request(
                "The authorization code is not valid. Start again.",
                "code",
            ));
        }
        let scope = scope_param();
        let form = [
            ("client_id", pending.client_id.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", pending.redirect_uri.as_str()),
            ("code_verifier", pending.code_verifier.as_str()),
            ("scope", scope.as_str()),
        ];
        let grant = token_request(
            &self.http,
            &self.endpoints,
            &pending.tenant,
            &form,
            self.timeout,
            cancel,
            self.clock.as_ref(),
        )
        .await
        .inspect_err(|e| {
            warn!(op = "oauth_exchange", category = ?e.category, diagnostic = e.diagnostic.as_deref().unwrap_or(""), "code exchange failed");
        })?;
        let scopes = grant.scopes.clone().unwrap_or_default();
        if !has_mail_scopes(&scopes) {
            return Err(bad_request(
                "Mail access was not granted. Sign in again and accept the permissions to read, organize and send your mail.",
                "scope-missing",
            ));
        }
        let Some(refresh_token) = grant.refresh_token.clone() else {
            return Err(bad_request(
                "Microsoft did not return a refresh token, so Offtray could not keep the account in sync. Sign in again and accept all requested permissions.",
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
        let email = profile.address().ok_or_else(|| {
            ProviderError::permanent(
                "Microsoft did not report a mailbox address for this account. Sign in with an account that has a mailbox.",
            )
            .with_diagnostic("profile:address")
        })?;
        let mut credentials = GraphCredentials {
            version: GraphCredentials::VERSION,
            client_id: pending.client_id,
            tenant: pending.tenant,
            refresh_token,
            access_token: None,
            access_token_expires_at: None,
            scopes: Vec::new(),
        };
        apply_grant(&mut credentials, grant, self.clock.now().as_millis());
        let authorization = GraphAuthorization {
            version: GraphAuthorization::VERSION,
            credentials,
            email_address: email.clone(),
            display_name: profile.display_name(),
        };
        info!(op = "oauth_exchange", "authorization completed");
        Ok(OAuthCompletion {
            authorization: authorization.to_secret(),
            email_address: email,
        })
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
            "http://[::1]:9000/cb",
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
            "ms-appx-web://microsoft.aad.brokerplugin/x",
            "",
            "http://127.0.0.1:8765/c b",
        ] {
            assert!(check_redirect_uri(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn registered_uri_drops_the_loopback_port() {
        assert_eq!(
            registered_redirect_uri("http://127.0.0.1:47011/api/v1/oauth/callback"),
            "http://127.0.0.1/api/v1/oauth/callback"
        );
        assert_eq!(
            registered_redirect_uri("https://mail.example.test/api/v1/oauth/callback"),
            "https://mail.example.test/api/v1/oauth/callback"
        );
    }

    #[test]
    fn pkce_matches_rfc7636() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
