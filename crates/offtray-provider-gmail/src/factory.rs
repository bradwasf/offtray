//! `GmailProviderFactory`: the preset, OAuth, account setup and adapters.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::api::{CreateAccountRequest, ReauthorizeAccountRequest};
use offtray_contracts::capabilities::{AuthMethod, ProviderKind, ProviderPreset, SupportStatus};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, ProviderAccountSetup, ProviderAdapter, ProviderError,
    ProviderFactory, ProviderOAuthFlow, ProviderSetupContext, SecretJson, SystemClock,
};
use offtray_contracts::validate::Validate;

use crate::adapter::GmailAdapter;
use crate::api::profile_with_token;
use crate::config::{
    GmailAuthorization, GmailConfig, GmailCredentials, RuntimeOptions, has_control,
};
use crate::http::HttpClient;
use crate::oauth::GmailOAuthFlow;
use crate::tokens::token_request;

/// Id of the single preset.
pub const GMAIL_PRESET_ID: &str = "gmail";

/// The Gmail / Google Workspace preset.
pub fn gmail_preset() -> ProviderPreset {
    ProviderPreset {
        id: GMAIL_PRESET_ID.to_owned(),
        name: "Gmail / Google Workspace".to_owned(),
        provider: ProviderKind::Gmail,
        status: SupportStatus::FixtureTested,
        domains: vec!["gmail.com".to_owned(), "googlemail.com".to_owned()],
        imap: None,
        smtp: None,
        auth_methods: vec![AuthMethod::Oauth2],
        help_url: Some("https://developers.google.com/identity/protocols/oauth2/native-app".to_owned()),
        notes: vec![
            "Bring your own Google OAuth client: create a \"Desktop app\" OAuth client in your own Google Cloud project with the Gmail API enabled, then paste its client ID and secret. Nothing is brokered by the project.".to_owned(),
            "Offtray asks only for the gmail.modify scope: read, organize, draft and send. It cannot permanently delete mail.".to_owned(),
            "While the consent screen's publishing status is Testing, Google expires the authorization after 7 days; sign in again, or use a Personal-mode or In-production app.".to_owned(),
            "Google Workspace administrators can block or restrict apps that use Gmail scopes; ask the administrator to trust your OAuth client if sign-in is refused.".to_owned(),
        ],
        automatic_sent_copy: true,
    }
}

fn invalid(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::permanent(message).with_diagnostic(format!("setup:{diagnostic}"))
}

/// Creates Gmail accounts and adapters.
#[derive(Debug)]
pub struct GmailProviderFactory {
    runtime: RuntimeOptions,
    http: Arc<HttpClient>,
    oauth: GmailOAuthFlow,
    clock: Arc<dyn offtray_contracts::provider::Clock>,
}

impl Default for GmailProviderFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl GmailProviderFactory {
    pub fn new() -> Self {
        Self::with_runtime(RuntimeOptions::default())
    }

    /// With code-level options (composition root and tests only).
    pub fn with_runtime(runtime: RuntimeOptions) -> Self {
        Self::with_runtime_and_clock(runtime, Arc::new(SystemClock))
    }

    /// With options and the clock used for OAuth flows.
    pub fn with_runtime_and_clock(
        runtime: RuntimeOptions,
        clock: Arc<dyn offtray_contracts::provider::Clock>,
    ) -> Self {
        let endpoints = Arc::new(runtime.endpoints.clone());
        let http = Arc::new(HttpClient::new(
            endpoints.extra_ca_pem.clone(),
            runtime.timeouts.connect,
            runtime.max_idle_connections,
        ));
        let oauth = GmailOAuthFlow::new(
            Arc::clone(&http),
            endpoints,
            Arc::clone(&clock),
            runtime.timeouts.request,
        );
        Self {
            runtime,
            http,
            oauth,
            clock,
        }
    }

    pub fn runtime(&self) -> &RuntimeOptions {
        &self.runtime
    }

    /// The concrete adapter (same validation as `create_adapter`).
    pub fn build_adapter(&self, ctx: &AdapterContext) -> Result<GmailAdapter, ProviderError> {
        let config = GmailConfig::from_json(&ctx.config)?;
        let credentials = GmailCredentials::from_secret(&ctx.credentials)?;
        Ok(GmailAdapter::new(
            ctx,
            config,
            credentials,
            self.runtime.clone(),
        ))
    }

    /// Revokes stored credentials at Google (account removal).
    pub async fn revoke(
        &self,
        credentials: &SecretJson,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        let creds = GmailCredentials::from_secret(credentials)?;
        crate::oauth::revoke_token(
            &self.http,
            &self.runtime.endpoints,
            &creds.refresh_token,
            self.runtime.timeouts.request,
            cancel,
            self.clock.as_ref(),
        )
        .await
    }

    /// A usable access token for `setup`, refreshing when the one from the
    /// authorization has expired.
    async fn setup_token(
        &self,
        creds: &mut GmailCredentials,
        ctx: &ProviderSetupContext,
    ) -> Result<String, ProviderError> {
        let now = ctx.clock.now().as_millis();
        if let (Some(t), Some(at)) = (&creds.access_token, creds.access_token_expires_at)
            && at > now + 60_000
        {
            return Ok(t.clone());
        }
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", creds.refresh_token.as_str()),
            ("client_id", creds.client_id.as_str()),
        ];
        if let Some(s) = creds.client_secret.as_deref() {
            form.push(("client_secret", s));
        }
        let grant = token_request(
            &self.http,
            &self.runtime.endpoints,
            &form,
            self.runtime.timeouts.request,
            &ctx.cancel,
            ctx.clock.as_ref(),
        )
        .await?;
        creds.access_token = Some(grant.access_token.clone());
        let ttl = i64::try_from(grant.expires_in)
            .unwrap_or(3600)
            .saturating_mul(1000);
        creds.access_token_expires_at = Some(now.saturating_add(ttl));
        if let Some(r) = grant.refresh_token {
            creds.refresh_token = r;
        }
        if let Some(s) = grant.scopes {
            creds.scopes = s;
        }
        Ok(grant.access_token)
    }
}

#[async_trait]
impl ProviderFactory for GmailProviderFactory {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gmail
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        vec![gmail_preset()]
    }

    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        if ctx.cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let CreateAccountRequest::Gmail(request) = request else {
            return Err(invalid(
                "This request is not for a Gmail account.",
                "provider",
            ));
        };
        if request.validate().is_err() {
            return Err(invalid("The account settings are invalid.", "validation"));
        }
        let Some(authorization) = ctx.authorization.as_ref() else {
            return Err(invalid(
                "Complete the Google sign-in first.",
                "authorization-missing",
            ));
        };
        let authorization = GmailAuthorization::from_secret(authorization)?;
        let mut creds = authorization.credentials.clone();
        let token = self.setup_token(&mut creds, ctx).await?;
        let profile = profile_with_token(
            &self.http,
            &self.runtime.endpoints,
            &token,
            self.runtime.timeouts.request,
            &ctx.cancel,
            ctx.clock.as_ref(),
        )
        .await?;
        if !profile
            .email_address
            .trim()
            .eq_ignore_ascii_case(&authorization.email_address)
        {
            return Err(ProviderError::auth(
                "The Google authorization does not match the account that signed in. Sign in again.",
            )
            .with_diagnostic("setup:address-mismatch"));
        }
        let email = authorization.email_address.clone();
        let display_name = request
            .display_name
            .clone()
            .filter(|n| !n.trim().is_empty() && !has_control(n))
            .unwrap_or_else(|| email.clone());
        let config = GmailConfig {
            version: GmailConfig::VERSION,
            email_address: email.clone(),
            display_name: display_name.clone(),
        };
        Ok(ProviderAccountSetup {
            config: config.to_json(),
            credentials: creds.to_secret(),
            display_name,
            email_address: email,
            preset_id: Some(GMAIL_PRESET_ID.to_owned()),
        })
    }

    /// Checks a new Gmail grant as `setup` does (token and profile), then
    /// binds it to the account: the authorized address must be the
    /// account's own, or nothing changes (category `conflict`).
    async fn reauthorize(
        &self,
        config: &serde_json::Value,
        request: &ReauthorizeAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        let ReauthorizeAccountRequest::Gmail(request) = request else {
            return Err(invalid(
                "This request is not for a Gmail account.",
                "provider",
            ));
        };
        let current = GmailConfig::from_json(config)?;
        let create = CreateAccountRequest::Gmail(offtray_contracts::api::GmailAccountRequest {
            authorization_id: request.authorization_id.clone(),
            display_name: None,
        });
        let mut setup = self.setup(&create, ctx).await?;
        let mut renewed = GmailConfig::from_json(&setup.config)?;
        if !renewed
            .email_address
            .trim()
            .eq_ignore_ascii_case(current.email_address.trim())
        {
            return Err(ProviderError::conflict(
                "You signed in to a different Gmail account than this one. Sign in with the account's own address and try again.",
            )
            .with_diagnostic("reauthorize:identity"));
        }
        // The account keeps its own address spelling and name.
        renewed.email_address = current.email_address;
        renewed.display_name = current.display_name;
        setup.email_address.clone_from(&renewed.email_address);
        setup.display_name.clone_from(&renewed.display_name);
        setup.config = renewed.to_json();
        Ok(setup)
    }

    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        Ok(Arc::new(self.build_adapter(&ctx)?))
    }

    fn oauth(&self) -> Option<&dyn ProviderOAuthFlow> {
        Some(&self.oauth)
    }

    async fn revoke(
        &self,
        credentials: &SecretJson,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        GmailProviderFactory::revoke(self, credentials, cancel).await
    }
}
