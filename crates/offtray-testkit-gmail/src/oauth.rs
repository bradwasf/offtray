//! The fake's OAuth 2.0 state: registered clients, authorization codes with
//! their PKCE challenge, access and refresh tokens, revocation. Token values
//! are obviously fake (`fake-access-...`, `fake-refresh-...`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

/// The scope the fake grants unless told otherwise.
pub const DEFAULT_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

/// How the token endpoint behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBehaviour {
    /// Lifetime of issued access tokens.
    pub access_ttl: Duration,
    /// Do not return a refresh token on the code exchange.
    pub omit_refresh_token: bool,
    /// Grant this scope string instead of the requested one.
    pub granted_scope: Option<String>,
    /// Issue a new refresh token on every refresh (rotation).
    pub rotate_refresh_token: bool,
    /// `token_type` of responses.
    pub token_type: String,
}

impl Default for TokenBehaviour {
    fn default() -> Self {
        Self {
            access_ttl: Duration::from_secs(3600),
            omit_refresh_token: false,
            granted_scope: None,
            rotate_refresh_token: false,
            token_type: "Bearer".to_owned(),
        }
    }
}

/// Result of a simulated consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    pub code: String,
    pub state: String,
    pub redirect_uri: String,
}

/// Tokens issued directly by the control API (no consent flow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub scope: String,
}

#[derive(Debug, Clone)]
struct CodeGrant {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scope: String,
}

#[derive(Debug, Clone)]
struct AccessToken {
    expires_at: Instant,
    revoked: bool,
    refresh: Option<String>,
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
    clients: HashMap<String, Option<String>>,
    codes: HashMap<String, CodeGrant>,
    access: HashMap<String, AccessToken>,
    refresh: HashMap<String, RefreshGrant>,
    pub behaviour: TokenBehaviour,
    counter: u64,
    pub refresh_requests: u64,
}

fn error(status: u16, error: &str, description: &str) -> TokenResponse {
    (
        status,
        json!({ "error": error, "error_description": description }),
    )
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

impl OAuthState {
    pub fn register_client(&mut self, client_id: &str, secret: Option<&str>) {
        self.clients
            .insert(client_id.to_owned(), secret.map(str::to_owned));
    }

    fn next(&mut self, kind: &str) -> String {
        self.counter += 1;
        format!("fake-{kind}-{:08}", self.counter)
    }

    fn issue_access(&mut self, refresh: Option<String>) -> String {
        let token = self.next("access");
        self.access.insert(
            token.clone(),
            AccessToken {
                expires_at: Instant::now() + self.behaviour.access_ttl,
                revoked: false,
                refresh,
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
                scope: DEFAULT_SCOPE.to_owned(),
                revoked: false,
            },
        );
        let access = self.issue_access(Some(refresh.clone()));
        TokenPair {
            access_token: access,
            refresh_token: refresh,
            expires_in: self.behaviour.access_ttl.as_secs(),
            scope: DEFAULT_SCOPE.to_owned(),
        }
    }

    /// Simulates the user approving the authorization URL in a browser.
    pub fn consent(&mut self, authorization_url: &str) -> Result<Consent, String> {
        let (path, query) = authorization_url
            .split_once('?')
            .ok_or("authorization URL has no query")?;
        if !path.ends_with("/o/oauth2/v2/auth") {
            return Err("not the authorization endpoint".to_owned());
        }
        let params: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let get = |k: &str| params.get(k).cloned().ok_or(format!("missing {k}"));
        let client_id = get("client_id")?;
        if !self.clients.contains_key(&client_id) {
            return Err("unknown client".to_owned());
        }
        if get("response_type")? != "code" {
            return Err("response_type must be code".to_owned());
        }
        if get("code_challenge_method")? != "S256" {
            return Err("code_challenge_method must be S256".to_owned());
        }
        let challenge = get("code_challenge")?;
        if challenge.len() != 43 {
            return Err("bad code_challenge".to_owned());
        }
        let redirect_uri = get("redirect_uri")?;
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
            },
        );
        Ok(Consent {
            code,
            state,
            redirect_uri,
        })
    }

    fn client_ok(&self, form: &HashMap<String, String>) -> Result<String, TokenResponse> {
        let client_id = form.get("client_id").cloned().unwrap_or_default();
        match self.clients.get(&client_id) {
            None => Err(error(
                401,
                "invalid_client",
                "The OAuth client was not found.",
            )),
            Some(Some(secret)) if form.get("client_secret") != Some(secret) => {
                Err(error(401, "invalid_client", "Unauthorized"))
            }
            Some(_) => Ok(client_id),
        }
    }

    /// Handles a `POST /token` form.
    pub fn token(&mut self, form: &HashMap<String, String>) -> TokenResponse {
        let client_id = match self.client_ok(form) {
            Ok(c) => c,
            Err(e) => return e,
        };
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => self.exchange(&client_id, form),
            Some("refresh_token") => self.refresh_grant(&client_id, form),
            _ => error(400, "unsupported_grant_type", "Invalid grant_type."),
        }
    }

    fn exchange(&mut self, client_id: &str, form: &HashMap<String, String>) -> TokenResponse {
        let code = form.get("code").cloned().unwrap_or_default();
        let Some(grant) = self.codes.remove(&code) else {
            return error(400, "invalid_grant", "Malformed auth code.");
        };
        if grant.client_id != client_id {
            return error(400, "invalid_grant", "Unauthorized client for this code.");
        }
        if form.get("redirect_uri") != Some(&grant.redirect_uri) {
            return error(400, "redirect_uri_mismatch", "Bad Request");
        }
        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
        if !valid_verifier(&verifier) || s256(&verifier) != grant.challenge {
            return error(400, "invalid_grant", "Invalid code verifier.");
        }
        let scope = self.behaviour.granted_scope.clone().unwrap_or(grant.scope);
        let refresh = (!self.behaviour.omit_refresh_token).then(|| {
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
        let access = self.issue_access(refresh.clone());
        let mut body = json!({
            "access_token": access,
            "expires_in": self.behaviour.access_ttl.as_secs(),
            "scope": scope,
            "token_type": self.behaviour.token_type,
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
            return error(400, "invalid_grant", "Bad Request");
        };
        if grant.revoked {
            return error(400, "invalid_grant", "Token has been expired or revoked.");
        }
        if grant.client_id != client_id {
            return error(400, "unauthorized_client", "Unauthorized");
        }
        let current = if self.behaviour.rotate_refresh_token {
            if let Some(old) = self.refresh.get_mut(&token) {
                old.revoked = true;
            }
            let r = self.next("refresh");
            self.refresh.insert(r.clone(), grant.clone());
            Some(r)
        } else {
            None
        };
        let access = self.issue_access(Some(current.clone().unwrap_or(token)));
        let mut body = json!({
            "access_token": access,
            "expires_in": self.behaviour.access_ttl.as_secs(),
            "scope": grant.scope,
            "token_type": self.behaviour.token_type,
        });
        if let (Some(r), Some(obj)) = (current, body.as_object_mut()) {
            obj.insert("refresh_token".to_owned(), Value::String(r));
        }
        (200, body)
    }

    /// Handles a `POST /revoke` form (access or refresh token).
    pub fn revoke(&mut self, form: &HashMap<String, String>) -> TokenResponse {
        let token = form.get("token").cloned().unwrap_or_default();
        let refresh = if let Some(a) = self.access.get_mut(&token) {
            a.revoked = true;
            a.refresh.clone()
        } else if self.refresh.contains_key(&token) {
            Some(token)
        } else {
            return error(400, "invalid_token", "Bad Request");
        };
        if let Some(r) = refresh {
            self.revoke_refresh(&r);
        }
        (200, json!({}))
    }

    fn revoke_refresh(&mut self, refresh: &str) {
        if let Some(g) = self.refresh.get_mut(refresh) {
            g.revoked = true;
        }
        for a in self.access.values_mut() {
            if a.refresh.as_deref() == Some(refresh) {
                a.revoked = true;
            }
        }
    }

    /// True when `token` is a live access token.
    pub fn bearer_valid(&self, token: &str) -> bool {
        self.access
            .get(token)
            .is_some_and(|a| !a.revoked && a.expires_at > Instant::now())
    }

    /// Every issued token stops working (the user removed the app's access).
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
        // RFC 7636, Appendix B.
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
