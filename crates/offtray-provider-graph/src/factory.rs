//! `GraphProviderFactory`: the preset, OAuth, account setup and adapters.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::api::{CreateAccountRequest, ReauthorizeAccountRequest};
use offtray_contracts::capabilities::{AuthMethod, ProviderKind, ProviderPreset, SupportStatus};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, ProviderAccountSetup, ProviderAdapter, ProviderError,
    ProviderFactory, ProviderOAuthFlow, ProviderSetupContext, SecretJson, SystemClock,
};
use offtray_contracts::validate::Validate;
use tracing::info;

use crate::adapter::GraphAdapter;
use crate::api::profile_with_token;
use crate::config::{
    GraphAuthorization, GraphConfig, GraphCredentials, RuntimeOptions, has_control,
};
use crate::http::HttpClient;
use crate::oauth::GraphOAuthFlow;
use crate::tokens::{apply_grant, refresh_grant};

/// Id of the single preset.
pub const MICROSOFT_PRESET_ID: &str = "microsoft";

/// The Outlook.com / Microsoft 365 preset.
pub fn microsoft_preset() -> ProviderPreset {
    ProviderPreset {
        id: MICROSOFT_PRESET_ID.to_owned(),
        name: "Outlook.com / Microsoft 365".to_owned(),
        provider: ProviderKind::MicrosoftGraph,
        status: SupportStatus::FixtureTested,
        domains: vec![
            "outlook.com".to_owned(),
            "hotmail.com".to_owned(),
            "live.com".to_owned(),
            "msn.com".to_owned(),
        ],
        imap: None,
        smtp: None,
        auth_methods: vec![AuthMethod::Oauth2],
        help_url: Some(
            "https://learn.microsoft.com/entra/identity-platform/quickstart-register-app".to_owned(),
        ),
        notes: vec![
            "Bring your own app registration: register an app in the Microsoft Entra admin center as a public client (\"Mobile and desktop applications\" platform), add Offtray's redirect URI, then paste its Application (client) ID. No client secret is used and nothing is brokered by the project.".to_owned(),
            "Offtray asks for Mail.ReadWrite, Mail.Send, User.Read and offline_access: read, organize, draft and send mail, and read the mailbox address. Trash is a move to Deleted Items; Offtray never deletes mail permanently.".to_owned(),
            "Offtray never asks for your Microsoft password: you sign in on Microsoft's own page in your browser.".to_owned(),
            "Work or school accounts: an administrator may have to approve the app (admin consent) before you can sign in.".to_owned(),
            "To revoke access, remove the app's permissions at account.live.com/consent/Manage (personal accounts) or myapps.microsoft.com (work or school accounts).".to_owned(),
        ],
        automatic_sent_copy: true,
    }
}

fn invalid(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::permanent(message).with_diagnostic(format!("setup:{diagnostic}"))
}

/// Creates Microsoft accounts and adapters.
#[derive(Debug)]
pub struct GraphProviderFactory {
    runtime: RuntimeOptions,
    http: Arc<HttpClient>,
    oauth: GraphOAuthFlow,
}

impl Default for GraphProviderFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl GraphProviderFactory {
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
        let oauth = GraphOAuthFlow::new(
            Arc::clone(&http),
            endpoints,
            clock,
            runtime.timeouts.request,
        );
        Self {
            runtime,
            http,
            oauth,
        }
    }

    pub fn runtime(&self) -> &RuntimeOptions {
        &self.runtime
    }

    /// The concrete adapter (same validation as `create_adapter`).
    pub fn build_adapter(&self, ctx: &AdapterContext) -> Result<GraphAdapter, ProviderError> {
        let config = GraphConfig::from_json(&ctx.config)?;
        let credentials = GraphCredentials::from_secret(&ctx.credentials)?;
        if !credentials.tenant.eq_ignore_ascii_case(&config.tenant) {
            return Err(ProviderError::auth(
                "The stored Microsoft authorization is unusable. Sign in to Microsoft again.",
            )
            .with_diagnostic("credentials:tenant-mismatch"));
        }
        Ok(GraphAdapter::new(
            ctx,
            config,
            credentials,
            self.runtime.clone(),
        ))
    }

    /// A usable access token for `setup`, refreshing when the one from the
    /// authorization has expired.
    async fn setup_token(
        &self,
        creds: &mut GraphCredentials,
        ctx: &ProviderSetupContext,
    ) -> Result<String, ProviderError> {
        let now = ctx.clock.now().as_millis();
        if let (Some(t), Some(at)) = (&creds.access_token, creds.access_token_expires_at)
            && at > now + 60_000
        {
            return Ok(t.clone());
        }
        let grant = refresh_grant(
            &self.http,
            &self.runtime.endpoints,
            creds,
            self.runtime.timeouts.request,
            &ctx.cancel,
            ctx.clock.as_ref(),
        )
        .await?;
        let token = grant.access_token.clone();
        apply_grant(creds, grant, now);
        Ok(token)
    }
}

#[async_trait]
impl ProviderFactory for GraphProviderFactory {
    fn kind(&self) -> ProviderKind {
        ProviderKind::MicrosoftGraph
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        vec![microsoft_preset()]
    }

    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        if ctx.cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let CreateAccountRequest::MicrosoftGraph(request) = request else {
            return Err(invalid(
                "This request is not for a Microsoft account.",
                "provider",
            ));
        };
        if request.validate().is_err() {
            return Err(invalid("The account settings are invalid.", "validation"));
        }
        let Some(authorization) = ctx.authorization.as_ref() else {
            return Err(invalid(
                "Complete the Microsoft sign-in first.",
                "authorization-missing",
            ));
        };
        let authorization = GraphAuthorization::from_secret(authorization)?;
        let mut creds = authorization.credentials.clone();
        let token = self.setup_token(&mut creds, ctx).await?;
        let me = profile_with_token(
            &self.http,
            &self.runtime.endpoints,
            &token,
            self.runtime.timeouts.request,
            &ctx.cancel,
            ctx.clock.as_ref(),
        )
        .await?;
        let matches = me
            .address()
            .is_some_and(|a| a.eq_ignore_ascii_case(&authorization.email_address));
        if !matches {
            return Err(ProviderError::auth(
                "The Microsoft authorization does not match the account that signed in. Sign in again.",
            )
            .with_diagnostic("setup:address-mismatch"));
        }
        let email = authorization.email_address.clone();
        let display_name = request
            .display_name
            .clone()
            .filter(|n| !n.trim().is_empty() && !has_control(n))
            .or_else(|| Some(authorization.display_name.clone()).filter(|n| !n.trim().is_empty()))
            .unwrap_or_else(|| email.clone());
        let config = GraphConfig {
            version: GraphConfig::VERSION,
            email_address: email.clone(),
            display_name: display_name.clone(),
            tenant: creds.tenant.clone(),
        };
        Ok(ProviderAccountSetup {
            config: config.to_json(),
            credentials: creds.to_secret(),
            display_name,
            email_address: email,
            preset_id: Some(MICROSOFT_PRESET_ID.to_owned()),
        })
    }

    /// Checks a new Microsoft grant as `setup` does (token and profile), then
    /// binds it to the account: the authorized address must be the
    /// account's own, or nothing changes (category `conflict`).
    async fn reauthorize(
        &self,
        config: &serde_json::Value,
        request: &ReauthorizeAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        let ReauthorizeAccountRequest::MicrosoftGraph(request) = request else {
            return Err(invalid(
                "This request is not for a Microsoft account.",
                "provider",
            ));
        };
        let current = GraphConfig::from_json(config)?;
        let create = CreateAccountRequest::MicrosoftGraph(
            offtray_contracts::microsoft::MicrosoftAccountRequest {
                authorization_id: request.authorization_id.clone(),
                display_name: None,
            },
        );
        let mut setup = self.setup(&create, ctx).await?;
        let mut renewed = GraphConfig::from_json(&setup.config)?;
        if !renewed
            .email_address
            .trim()
            .eq_ignore_ascii_case(current.email_address.trim())
        {
            return Err(ProviderError::conflict(
                "You signed in to a different Microsoft account than this one. Sign in with the account's own address and try again.",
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

    /// Microsoft's identity platform has no endpoint that revokes a public
    /// client's refresh token, so nothing is sent: the server deletes the
    /// stored tokens, and the owner removes the app's consent in their
    /// Microsoft account (see the preset notes and the provider docs).
    async fn revoke(
        &self,
        credentials: &SecretJson,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let _ = credentials;
        info!(
            op = "revoke",
            "microsoft has no token revocation endpoint; stored tokens are deleted locally"
        );
        Ok(())
    }
}
