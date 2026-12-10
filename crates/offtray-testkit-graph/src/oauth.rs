//! The fake's Microsoft identity platform: registered public clients,
//! authorization codes bound to their PKCE challenge, tenant and redirect
//! URI, access and refresh tokens (refresh tokens rotate on every use, as
//! Microsoft's do), and errors in the platform's format
//! (`error`, `error_description` starting `AADSTS<code>:`, `error_codes`).
//! Token values are obviously fake (`fake-ms-access-...`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

/// Prefix of Microsoft Graph scopes.
pub const GRAPH_RESOURCE: &str = "https://graph.microsoft.com/";

/// The scopes the fake grants by default (what the adapter requests, minus
/// `offline_access`, which the platform never echoes).
pub const DEFAULT_GRANTED: &str = "https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send https://graph.microsoft.com/User.Read";

/// How the token endpoint behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBehaviour {
    /// Lifetime of issued access tokens.
    pub access_ttl: Duration,
    /// Grant this scope string instead of the requested one.
    pub granted_scope: Option<String>,
    /// Issue a new refresh token on every refresh (Microsoft does).
    pub rotate_refresh_token: bool,
    /// `token_type` of responses.
    pub token_type: String,
    /// Refuse the code exchange as for a redirect URI registered under the
    /// "Web" platform (`AADSTS7000218`: a confidential client is expected).
    pub web_platform_redirect: bool,
}

impl Default for TokenBehaviour {
    fn default() -> Self {
        Self {
            access_ttl: Duration::from_secs(3600),
            granted_scope: None,
            rotate_refresh_token: true,
            token_type: "Bearer".to_owned(),
            web_platform_redirect: false,
        }
    }
}

/// Result of a simulated consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    pub code: String,
    pub state: String,
    pub redirect_uri: String,
    /// The tenant segment of the authorization URL.
    pub tenant: String,
    /// The `prompt` parameter, when present.
    pub prompt: Option<String>,
    /// The `response_mode` parameter, when present.
    pub response_mode: Option<String>,
}

/// Tokens issued directly by the control API (no consent flow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub scope: String,
}

#[derive(Debug, Clone, Default)]
struct Client {
    /// Registered redirect URIs; empty accepts any.
    redirect_uris: Vec<String>,
}

#[derive(Debug, Clone)]
struct CodeGrant {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scope: String,
    tenant: String,
}

#[derive(Debug, Clone)]
struct AccessToken {
    expires_at: Instant,
    revoked: bool,
}

#[derive(Debug, Clone)]
struct RefreshGrant {
    client_id: String,
    scope: String,
    revoked: bool,
}

/// Outcome of a token-endpoint request: HTTP status and JSON body.
pub type TokenResponse = (u16, Value);

/// The OAuth side of the fake.
#[derive(Debug, Default)]
pub struct OAuthState {
    clients: HashMap<String, Client>,
    codes: HashMap<String, CodeGrant>,
    access: HashMap<String, AccessToken>,
    refresh: HashMap<String, RefreshGrant>,
    pub behaviour: TokenBehaviour,
    counter: u64,
    pub refresh_requests: u64,
    /// Tenant segments of every token request, in order.
    pub token_tenants: Vec<String>,
    /// `scope` parameters of every token request, in order.
    pub token_scopes: Vec<Option<String>>,
}

/// A Microsoft identity platform error body.
pub fn error_body(error: &str, aadsts: u32) -> Value {
    json!({
        "error": error,
        "error_description": format!("AADSTS{aadsts}: Synthetic error from the fake identity platform."),
        "error_codes": [aadsts],
        "timestamp": "2026-01-01 00:00:00Z",
        "trace_id": "00000000-0000-4000-8000-000000000001",
        "correlation_id": "00000000-0000-4000-8000-000000000002",
    })
}

fn error(status: u16, error: &str, aadsts: u32) -> TokenResponse {
    (status, error_body(error, aadsts))
}

/// `BASE64URL(SHA256(verifier))`, the S256 code challenge.
pub fn s256(verifier: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.as_ref())
}

fn valid_verifier(v: &str) -> bool {
    (43..=128).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Loopback redirect URIs match whatever their port (Microsoft ignores the
/// port of `http://127.0.0.1` redirect URIs).
fn redirect_matches(registered: &str, requested: &str) -> bool {
    let strip = |u: &str| -> String {
        u.strip_prefix("http://127.0.0.1:").map_or_else(
            || u.to_owned(),
            |rest| {
                let path = rest.find('/').map_or("", |i| &rest[i..]);
                format!("http://127.0.0.1{path}")
            },
        )
    };
    strip(registered) == strip(requested)
}

/// The resource scopes of a request, without `offline_access` and the
/// `OpenID` Connect scopes, in the long form the platform reports.
fn granted_from(requested: &str) -> String {
    requested
        .split_whitespace()
        .filter(|s| !matches!(*s, "offline_access" | "openid" | "profile" | "email"))
        .map(|s| {
            if s.starts_with(GRAPH_RESOURCE) {
                s.to_owned()
            } else {
                format!("{GRAPH_RESOURCE}{s}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl OAuthState {
    /// Registers a public client that accepts any redirect URI.
    pub fn register_client(&mut self, client_id: &str) {
        self.clients.entry(client_id.to_owned()).or_default();
    }

    /// Restricts a client to registered redirect URIs.
    pub fn register_redirect(&mut self, client_id: &str, uri: &str) {
        self.clients
            .entry(client_id.to_owned())
            .or_default()
            .redirect_uris
            .push(uri.to_owned());
    }

    fn next(&mut self, kind: &str) -> String {
        self.counter += 1;
        format!("fake-ms-{kind}-{:08}", self.counter)
    }

    fn issue_access(&mut self) -> String {
        let token = self.next("access");
        self.access.insert(
            token.clone(),
            AccessToken {
                expires_at: Instant::now() + self.behaviour.access_ttl,
                revoked: false,
            },
        );
        token
    }

    /// Issues a token pair for a registered client without a consent flow.
    pub fn issue_tokens(&mut self, client_id: &str) -> TokenPair {
        let refresh = self.next("refresh");
        self.refresh.insert(
            refresh.clone(),
            RefreshGrant {
                client_id: client_id.to_owned(),
                scope: DEFAULT_GRANTED.to_owned(),
                revoked: false,
            },
        );
        let access = self.issue_access();
        TokenPair {
            access_token: access,
            refresh_token: refresh,
            expires_in: self.behaviour.access_ttl.as_secs(),
            scope: DEFAULT_GRANTED.to_owned(),
        }
    }

    /// Simulates the owner approving the authorization URL in a browser.
    pub fn consent(&mut self, authorization_url: &str) -> Result<Consent, String> {
        let (path, query) = authorization_url
            .split_once('?')
            .ok_or("authorization URL has no query")?;
        let path = path
            .split_once("://")
            .and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..]))
            .ok_or("authorization URL has no path")?;
        let tenant = path
            .strip_prefix('/')
            .and_then(|p| p.strip_suffix("/oauth2/v2.0/authorize"))
            .filter(|t| !t.is_empty() && !t.contains('/'))
            .ok_or("not the v2.0 authorization endpoint")?
            .to_owned();
        let params: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let get = |k: &str| params.get(k).cloned().ok_or(format!("missing {k}"));
        let client_id = get("client_id")?;
        let Some(client) = self.clients.get(&client_id) else {
            return Err("AADSTS700016: application not found in the directory".to_owned());
        };
        if get("response_type")? != "code" {
            return Err("response_type must be code".to_owned());
        }
        if get("code_challenge_method")? != "S256" {
            return Err("code_challenge_method must be S256".to_owned());
        }
        if params.contains_key("client_secret") {
            return Err("a client secret must never appear in the authorization URL".to_owned());
        }
        let challenge = get("code_challenge")?;
        if challenge.len() != 43 {
            return Err("bad code_challenge".to_owned());
        }
        let redirect_uri = get("redirect_uri")?;
        if !client.redirect_uris.is_empty()
            && !client
                .redirect_uris
                .iter()
                .any(|r| redirect_matches(r, &redirect_uri))
        {
            return Err("AADSTS50011: the redirect URI does not match".to_owned());
        }
        let scope = get("scope")?;
        let state = get("state")?;
        let code = self.next("code");
        self.codes.insert(
            code.clone(),
            CodeGrant {
                client_id,
                redirect_uri: redirect_uri.clone(),
                challenge,
                scope,
                tenant: tenant.clone(),
            },
        );
        Ok(Consent {
            code,
            state,
            redirect_uri,
            tenant,
            prompt: params.get("prompt").cloned(),
            response_mode: params.get("response_mode").cloned(),
        })
    }

    /// Handles a `POST /{tenant}/oauth2/v2.0/token` form.
    pub fn token(&mut self, tenant: &str, form: &HashMap<String, String>) -> TokenResponse {
        self.token_tenants.push(tenant.to_owned());
        self.token_scopes.push(form.get("scope").cloned());
        let client_id = form.get("client_id").cloned().unwrap_or_default();
        if !self.clients.contains_key(&client_id) {
            return error(400, "unauthorized_client", 700_016);
        }
        if form.contains_key("client_secret") || form.contains_key("client_assertion") {
            // A public client must not present a secret.
            return error(401, "invalid_client", 700_025);
        }
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => self.exchange(tenant, &client_id, form),
            Some("refresh_token") => self.refresh_grant(&client_id, form),
            _ => error(400, "unsupported_grant_type", 70_003),
        }
    }

    fn exchange(
        &mut self,
        tenant: &str,
        client_id: &str,
        form: &HashMap<String, String>,
    ) -> TokenResponse {
        if self.behaviour.web_platform_redirect {
            return error(401, "invalid_client", 7_000_218);
        }
        let code = form.get("code").cloned().unwrap_or_default();
        let Some(grant) = self.codes.remove(&code) else {
            return error(400, "invalid_grant", 70_000);
        };
        if grant.client_id != client_id || grant.tenant != tenant {
            return error(400, "invalid_grant", 70_000);
        }
        if form.get("redirect_uri") != Some(&grant.redirect_uri) {
            return error(400, "invalid_grant", 50_148);
        }
        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
        if !valid_verifier(&verifier) || s256(&verifier) != grant.challenge {
            return error(400, "invalid_grant", 501_481);
        }
        let scope = self
            .behaviour
            .granted_scope
            .clone()
            .unwrap_or_else(|| granted_from(&grant.scope));
        // Only offline_access yields a refresh token.
        let offline = grant
            .scope
            .split_whitespace()
            .any(|s| s == "offline_access");
        let refresh = offline.then(|| {
            let r = self.next("refresh");
            self.refresh.insert(
                r.clone(),
                RefreshGrant {
                    client_id: client_id.to_owned(),
                    scope: scope.clone(),
                    revoked: false,
                },
            );
            r
        });
        let access = self.issue_access();
        let mut body = json!({
            "token_type": self.behaviour.token_type,
            "scope": scope,
            "expires_in": self.behaviour.access_ttl.as_secs(),
            "ext_expires_in": self.behaviour.access_ttl.as_secs(),
            "access_token": access,
        });
        if let (Some(r), Some(obj)) = (refresh, body.as_object_mut()) {
            obj.insert("refresh_token".to_owned(), Value::String(r));
        }
        (200, body)
    }

    fn refresh_grant(&mut self, client_id: &str, form: &HashMap<String, String>) -> TokenResponse {
        self.refresh_requests += 1;
        let token = form.get("refresh_token").cloned().unwrap_or_default();
        let Some(grant) = self.refresh.get(&token).cloned() else {
            return error(400, "invalid_grant", 9_002_313);
        };
        if grant.revoked {
            return error(400, "invalid_grant", 50_173);
        }
        if grant.client_id != client_id {
            return error(400, "invalid_grant", 70_000);
        }
        let current = if self.behaviour.rotate_refresh_token {
            let r = self.next("refresh");
            self.refresh.insert(r.clone(), grant.clone());
            Some(r)
        } else {
            None
        };
        let access = self.issue_access();
        let mut body = json!({
            "token_type": self.behaviour.token_type,
            "scope": self.behaviour.granted_scope.clone().unwrap_or(grant.scope),
            "expires_in": self.behaviour.access_ttl.as_secs(),
            "ext_expires_in": self.behaviour.access_ttl.as_secs(),
            "access_token": access,
        });
        if let (Some(r), Some(obj)) = (current, body.as_object_mut()) {
            obj.insert("refresh_token".to_owned(), Value::String(r));
        }
        (200, body)
    }

    /// True when `token` is a live access token.
    pub fn bearer_valid(&self, token: &str) -> bool {
        self.access
            .get(token)
            .is_some_and(|a| !a.revoked && a.expires_at > Instant::now())
    }

    /// Every issued token stops working (the owner removed the app's consent).
    pub fn revoke_all(&mut self) {
        for g in self.refresh.values_mut() {
            g.revoked = true;
        }
        for a in self.access.values_mut() {
            a.revoked = true;
        }
    }

    /// Access tokens expire now; refresh tokens keep working.
    pub fn expire_access_tokens(&mut self) {
        let now = Instant::now();
        for a in self.access.values_mut() {
            a.expires_at = now;
        }
    }

    /// True when the refresh token exists and is not revoked.
    pub fn refresh_token_live(&self, token: &str) -> bool {
        self.refresh.get(token).is_some_and(|g| !g.revoked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_rfc7636_vector() {
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn loopback_ports_are_ignored() {
        assert!(redirect_matches(
            "http://127.0.0.1/api/v1/oauth/callback",
            "http://127.0.0.1:47011/api/v1/oauth/callback"
        ));
        assert!(!redirect_matches(
            "http://127.0.0.1/api/v1/oauth/callback",
            "http://127.0.0.1:47011/other"
        ));
        assert!(redirect_matches(
            "https://mail.example.test/api/v1/oauth/callback",
            "https://mail.example.test/api/v1/oauth/callback"
        ));
    }

    #[test]
    fn granted_scopes_use_the_long_form() {
        assert_eq!(
            granted_from("offline_access Mail.Send https://graph.microsoft.com/User.Read"),
            "https://graph.microsoft.com/Mail.Send https://graph.microsoft.com/User.Read"
        );
    }
}
