//! `ProviderFactory` for IMAP/SMTP accounts and the connection test.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::api::{
    AccountTestResult, AccountTestStep, AccountTestStepName, CreateAccountRequest, ImapSmtpSettings,
};
use offtray_contracts::capabilities::{ProviderKind, ProviderPreset, TlsInfo};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, ProviderAccountSetup, ProviderAdapter, ProviderError,
    ProviderFactory, ProviderSetupContext,
};
use offtray_contracts::validate::Validate;

use crate::adapter::{ImapSmtpAdapter, map_capabilities};
use crate::config::{ImapSmtpConfig, ImapSmtpCredentials, RuntimeOptions, has_control};
use crate::endpoint::EndpointRole;
use crate::imap::{ConnectFailure, Connector, Stage};
use crate::presets::{CUSTOM_PRESET_ID, is_public_preset, preset_by_id, presets};

/// Creates IMAP/SMTP accounts and adapters.
#[derive(Debug, Clone, Default)]
pub struct ImapSmtpProviderFactory {
    runtime: RuntimeOptions,
}

impl ImapSmtpProviderFactory {
    pub fn new() -> Self {
        Self::default()
    }

    /// With code-level options (injected resolver, timeouts; tests and the
    /// composition root only).
    pub fn with_runtime(runtime: RuntimeOptions) -> Self {
        Self { runtime }
    }

    pub fn runtime(&self) -> &RuntimeOptions {
        &self.runtime
    }

    /// Builds the concrete adapter (same validation as `create_adapter`).
    pub fn build_adapter(&self, ctx: &AdapterContext) -> Result<ImapSmtpAdapter, ProviderError> {
        let config = ImapSmtpConfig::from_json(&ctx.config)?;
        let credentials = ImapSmtpCredentials::from_secret(&ctx.credentials)?;
        let automatic = config
            .preset_id
            .as_deref()
            .and_then(preset_by_id)
            .is_some_and(|p| p.automatic_sent_copy)
            || self.runtime.assume_automatic_sent_copy;
        // A public preset never gets the private-network exception or extra CAs.
        let mut config = config;
        if is_public_preset(config.preset_id.as_deref())
            && let Some(preset) = config.preset_id.as_deref().and_then(preset_by_id)
        {
            config.allow_private_network = false;
            config.extra_ca_pem = None;
            if let (Some(imap), Some(smtp)) = (preset.imap, preset.smtp) {
                config.imap = imap;
                config.smtp = smtp;
            }
        }
        Ok(ImapSmtpAdapter::new(
            ctx.account_alias.clone(),
            config,
            credentials.password,
            automatic,
            self.runtime.clone(),
        ))
    }

    fn connector(
        &self,
        settings: &ImapSmtpSettings,
        allow_private_network: bool,
        extra_ca_pem: Option<String>,
    ) -> Connector {
        Connector::new(
            settings.imap.clone(),
            settings.smtp.clone(),
            allow_private_network,
            extra_ca_pem,
            settings.auth.username.clone(),
            settings.auth.password.clone(),
            Arc::clone(&self.runtime.resolver),
            self.runtime.timeouts,
        )
    }

    /// Step-by-step connection test that never sends mail.
    pub async fn run_test(
        &self,
        settings: &ImapSmtpSettings,
        preset_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> AccountTestResult {
        let automatic = preset_id
            .and_then(preset_by_id)
            .is_some_and(|p| p.automatic_sent_copy);
        let public = is_public_preset(preset_id);
        let connector = self.connector(
            settings,
            settings.allow_private_network && !public,
            settings.extra_ca_pem.clone().filter(|_| !public),
        );
        let mut steps = Vec::new();
        let ok = |name, tls: Option<TlsInfo>| AccountTestStep {
            name,
            ok: true,
            error_category: None,
            message: None,
            tls,
        };
        let fail = |name, e: &ProviderError, tls: Option<TlsInfo>| AccountTestStep {
            name,
            ok: false,
            error_category: Some(e.category),
            message: Some(e.message.clone()),
            tls,
        };
        let mut capabilities = None;

        let (imap_ep, smtp_ep) = match (
            connector.resolve(EndpointRole::Imap).await,
            connector.resolve(EndpointRole::Smtp).await,
        ) {
            (Ok(i), Ok(s)) => {
                steps.push(ok(AccountTestStepName::Resolve, None));
                (i, s)
            }
            (Err(e), _) | (_, Err(e)) => {
                steps.push(fail(AccountTestStepName::Resolve, &e, None));
                return AccountTestResult {
                    ok: false,
                    steps,
                    capabilities,
                };
            }
        };

        match connector.open_imap_at(&imap_ep, cancel).await {
            Ok(mut session) => {
                let tls = session.tls.clone();
                steps.push(ok(AccountTestStepName::ImapConnect, tls.clone()));
                steps.push(ok(AccountTestStepName::ImapAuth, tls.clone()));
                match crate::adapter::guarded(
                    cancel,
                    self.runtime.timeouts.operation,
                    session.list(),
                )
                .await
                {
                    Ok(entries) => {
                        let list = crate::mailboxes::build(&entries, session.caps.special_use);
                        capabilities = Some(map_capabilities(session.caps, &list, automatic));
                        steps.push(ok(AccountTestStepName::ImapCapabilities, tls));
                    }
                    Err(e) => steps.push(fail(
                        AccountTestStepName::ImapCapabilities,
                        &e.into_provider(),
                        tls,
                    )),
                }
                session.logout().await;
            }
            Err(ConnectFailure {
                stage: Stage::Auth,
                error,
                tls,
            }) => {
                steps.push(ok(AccountTestStepName::ImapConnect, tls.clone()));
                steps.push(fail(AccountTestStepName::ImapAuth, &error, tls));
            }
            Err(f) => steps.push(fail(AccountTestStepName::ImapConnect, &f.error, f.tls)),
        }

        // SMTP: connect + TLS + EHLO, then AUTH, then QUIT. No MAIL FROM.
        match connector.open_smtp_at(&smtp_ep).await {
            Ok(mut session) => {
                let tls = session.tls.clone();
                steps.push(ok(AccountTestStepName::SmtpConnect, tls.clone()));
                match session
                    .authenticate(&connector.username, &connector.password)
                    .await
                {
                    Ok(()) => steps.push(ok(AccountTestStepName::SmtpAuth, tls)),
                    Err(f) => steps.push(fail(AccountTestStepName::SmtpAuth, &f.error, tls)),
                }
                session.quit().await;
            }
            Err(f) => steps.push(fail(AccountTestStepName::SmtpConnect, &f.error, f.tls)),
        }
        AccountTestResult {
            ok: steps.iter().all(|s| s.ok),
            steps,
            capabilities,
        }
    }
}

fn invalid(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::permanent(message).with_diagnostic(format!("setup:{diagnostic}"))
}

#[async_trait]
impl ProviderFactory for ImapSmtpProviderFactory {
    fn kind(&self) -> ProviderKind {
        ProviderKind::ImapSmtp
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        presets()
    }

    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        let CreateAccountRequest::ImapSmtp(request) = request else {
            return Err(invalid(
                "This request is not for an IMAP/SMTP account.",
                "provider",
            ));
        };
        if request.validate().is_err() {
            return Err(invalid("The account settings are invalid.", "validation"));
        }
        let mut settings = request.settings.clone();
        if has_control(&settings.auth.username) || has_control(&settings.auth.password) {
            return Err(invalid(
                "The user name or password contains invalid characters.",
                "credentials",
            ));
        }
        let preset_id = request.preset_id.clone();
        match preset_id.as_deref() {
            Some(id) if id != CUSTOM_PRESET_ID => {
                let Some(preset) = preset_by_id(id) else {
                    return Err(invalid("The selected provider is unknown.", "preset"));
                };
                if settings.allow_private_network || settings.extra_ca_pem.is_some() {
                    return Err(invalid(
                        "Private-network access and custom certificates are only available for custom servers.",
                        "preset-overrides",
                    ));
                }
                // A public preset forces its own servers.
                let (Some(imap), Some(smtp)) = (preset.imap, preset.smtp) else {
                    return Err(invalid(
                        "The selected provider has no server settings.",
                        "preset",
                    ));
                };
                settings.imap = imap;
                settings.smtp = smtp;
            }
            _ => {
                if settings.imap.host.trim().is_empty() || settings.smtp.host.trim().is_empty() {
                    return Err(invalid("Enter the IMAP and SMTP servers.", "endpoints"));
                }
                if let Some(pem) = settings.extra_ca_pem.as_deref() {
                    if pem.trim().is_empty() {
                        settings.extra_ca_pem = None;
                    } else if offtray_tls::parse_ca_pem(pem).is_err() {
                        return Err(invalid(
                            "The supplied CA certificate is not a valid PEM certificate.",
                            "extra-ca",
                        ));
                    }
                }
            }
        }
        let connector = self.connector(
            &settings,
            settings.allow_private_network,
            settings.extra_ca_pem.clone(),
        );
        let cancel = &ctx.cancel;
        // Endpoint policy first, for both servers, before any connection.
        connector.resolve(EndpointRole::Imap).await?;
        connector.resolve(EndpointRole::Smtp).await?;
        let session = connector.open_imap(cancel).await.map_err(|f| f.error)?;
        session.logout().await;
        let smtp = connector.open_smtp(cancel).await.map_err(|f| f.error)?;
        smtp.quit().await;

        let config = ImapSmtpConfig {
            version: ImapSmtpConfig::VERSION,
            imap: settings.imap.clone(),
            smtp: settings.smtp.clone(),
            username: settings.auth.username.clone(),
            email_address: request.email_address.clone(),
            display_name: request.display_name.clone(),
            preset_id: preset_id.clone(),
            allow_private_network: settings.allow_private_network,
            extra_ca_pem: settings.extra_ca_pem.clone(),
        };
        let config = serde_json::to_value(&config)
            .map_err(|_| ProviderError::permanent("The account settings could not be stored."))?;
        Ok(ProviderAccountSetup {
            config,
            credentials: ImapSmtpCredentials {
                password: settings.auth.password.clone(),
            }
            .to_secret(),
            display_name: request.display_name.clone(),
            email_address: request.email_address.clone(),
            preset_id,
        })
    }

    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        Ok(Arc::new(self.build_adapter(&ctx)?))
    }

    async fn test_connection(
        &self,
        settings: &ImapSmtpSettings,
        cancel: &CancellationToken,
    ) -> Result<AccountTestResult, ProviderError> {
        if settings.validate().is_err() {
            return Err(invalid("The account settings are invalid.", "validation"));
        }
        Ok(self.run_test(settings, None, cancel).await)
    }
}
