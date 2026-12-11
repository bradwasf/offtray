//! `ProviderFactory` for IMAP/SMTP accounts and the connection test.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::api::{
    AccountTestResult, AccountTestStep, AccountTestStepName, CreateAccountRequest,
    ImapSmtpAccountRequest, ImapSmtpSettings, PasswordAuth, ReauthorizeAccountRequest,
};
use offtray_contracts::capabilities::{ProviderKind, ProviderPreset, TlsInfo};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, ProviderAccountSetup, ProviderAdapter, ProviderError,
    ProviderFactory, ProviderSetupContext,
};
use offtray_contracts::validate::Validate;

use crate::adapter::{ImapSmtpAdapter, map_capabilities};
use crate::config::{ImapSmtpConfig, ImapSmtpCredentials, RuntimeOptions, has_control};
use crate::endpoint::{EndpointRole, ValidatedEndpoint};
use crate::imap::{ConnectFailure, Connector, ImapSession, Stage};
use crate::presets::{CUSTOM_PRESET_ID, UsernameForm, is_public_preset, preset_by_id, presets};

/// An authenticated IMAP session and, when the request carried a derived
/// user name, which form of the address the server accepted.
struct SignedIn {
    session: ImapSession,
    form: Option<UsernameForm>,
}

/// Checks the user names of a request: no control characters, and a fallback
/// only as the full-address form of a name-part `username` (and, at setup,
/// equal to the account's address). Returns the fallback to try.
fn checked_usernames<'a>(
    auth: &'a PasswordAuth,
    email_address: Option<&str>,
) -> Result<Option<&'a str>, ProviderError> {
    let names = [
        Some(&auth.username),
        auth.smtp_username.as_ref(),
        auth.imap_username_fallback.as_ref(),
    ];
    if names.into_iter().flatten().any(|n| has_control(n)) || has_control(&auth.password) {
        return Err(invalid(
            "The user name or password contains invalid characters.",
            "credentials",
        ));
    }
    let Some(fallback) = auth.imap_username_fallback.as_deref() else {
        return Ok(None);
    };
    let fits = !auth.username.contains('@')
        && UsernameForm::LocalPart.of(fallback).as_deref() == Some(auth.username.as_str())
        && UsernameForm::EmailAddress.of(fallback).as_deref() == Some(fallback)
        && email_address.is_none_or(|a| a == fallback);
    if fits {
        Ok(Some(fallback))
    } else {
        Err(invalid(
            "The alternative user name must be the full address whose name part is the user name.",
            "username-fallback",
        ))
    }
}

/// Signs in to IMAP as `connector.username`. Only when that is refused as a
/// credential problem (category `auth`) and the request carried a derived
/// `fallback`, signs in ONCE more as the fallback, on a fresh connection.
/// Never more than two attempts: providers lock accounts after repeated
/// failures.
#[allow(
    clippy::result_large_err,
    reason = "rare setup failure carrying its TLS details"
)]
async fn sign_in_imap(
    connector: &Connector,
    endpoint: &ValidatedEndpoint,
    fallback: Option<&str>,
    cancel: &CancellationToken,
) -> Result<SignedIn, ConnectFailure> {
    let derived = fallback.map(|_| UsernameForm::LocalPart);
    let first = connector.open_imap_at(endpoint, cancel).await;
    let failure = match (first, fallback) {
        (Ok(session), _) => {
            return Ok(SignedIn {
                session,
                form: derived,
            });
        }
        (Err(f), Some(fallback))
            if f.stage == Stage::Auth && f.error.category == ErrorCategory::Auth =>
        {
            fallback
        }
        (Err(f), _) => return Err(f),
    };
    match connector.open_imap_as(endpoint, failure, cancel).await {
        Ok(session) => Ok(SignedIn {
            session,
            form: Some(UsernameForm::EmailAddress),
        }),
        Err(f) if f.stage == Stage::Auth && f.error.category == ErrorCategory::Auth => {
            Err(ConnectFailure {
                stage: Stage::Auth,
                error: ProviderError::auth(
                    "The server rejected the password with both the name part of the address and the full address as the user name.",
                )
                .with_diagnostic("imap:auth:both-forms"),
                tls: f.tls,
            })
        }
        Err(f) => Err(f),
    }
}

fn ok(name: AccountTestStepName, tls: Option<TlsInfo>) -> AccountTestStep {
    AccountTestStep {
        name,
        ok: true,
        error_category: None,
        message: None,
        tls,
    }
}

fn fail(name: AccountTestStepName, e: &ProviderError, tls: Option<TlsInfo>) -> AccountTestStep {
    AccountTestStep {
        name,
        ok: false,
        error_category: Some(e.category),
        message: Some(e.message.clone()),
        tls,
    }
}

/// Display-safe note for the `imap_auth` test step (never the address).
fn form_message(form: Option<UsernameForm>) -> Option<String> {
    form.map(|f| {
        match f {
            UsernameForm::LocalPart => {
                "Signed in with the name part of your email address as the user name."
            }
            UsernameForm::EmailAddress => {
                "Signed in with your full email address as the user name (the name part alone was not accepted)."
            }
        }
        .to_owned()
    })
}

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
            settings.auth.smtp_username.clone(),
            settings.auth.password.clone(),
            Arc::clone(&self.runtime.resolver),
            self.runtime.timeouts,
        )
    }

    /// Step-by-step connection test that never sends mail.
    ///
    /// A derived IMAP user name with `imapUsernameFallback` gets the one
    /// fallback of [`sign_in_imap`]; the `imap_auth` step then says which form
    /// worked. Call `test_connection` for validated input: this method assumes
    /// the fallback was checked and ignores an unusable one.
    pub async fn run_test(
        &self,
        settings: &ImapSmtpSettings,
        preset_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> AccountTestResult {
        let fallback = checked_usernames(&settings.auth, None).ok().flatten();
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

        match sign_in_imap(&connector, &imap_ep, fallback, cancel).await {
            Ok(SignedIn { mut session, form }) => {
                let tls = session.tls.clone();
                steps.push(ok(AccountTestStepName::ImapConnect, tls.clone()));
                steps.push(AccountTestStep {
                    message: form_message(form),
                    ..ok(AccountTestStepName::ImapAuth, tls.clone())
                });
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
                    .authenticate(connector.smtp_login(), &connector.password)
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
        let fallback =
            checked_usernames(&settings.auth, Some(&request.email_address))?.map(str::to_owned);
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
        let imap_ep = connector.resolve(EndpointRole::Imap).await?;
        connector.resolve(EndpointRole::Smtp).await?;
        let SignedIn { session, form } =
            sign_in_imap(&connector, &imap_ep, fallback.as_deref(), cancel)
                .await
                .map_err(|f| f.error)?;
        session.logout().await;
        let smtp = connector.open_smtp(cancel).await.map_err(|f| f.error)?;
        smtp.quit().await;

        // The IMAP name that worked; SMTP keeps its own (or the requested
        // `username`), stored separately only when it differs.
        let username = match (form, fallback) {
            (Some(UsernameForm::EmailAddress), Some(full)) => full,
            _ => settings.auth.username.clone(),
        };
        let smtp_login = connector.smtp_login().to_owned();
        let config = ImapSmtpConfig {
            version: ImapSmtpConfig::VERSION,
            imap: settings.imap.clone(),
            smtp: settings.smtp.clone(),
            smtp_username: (smtp_login != username).then_some(smtp_login),
            imap_username_form: form,
            username,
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

    /// Signs in to IMAP and SMTP with the new password exactly as `setup`
    /// does, with the account's own address, IMAP user name, servers and
    /// trust settings (none of which the request can change), so the result
    /// is the same mailbox. Only the password and, when given, the SMTP user
    /// name change.
    async fn reauthorize(
        &self,
        config: &serde_json::Value,
        request: &ReauthorizeAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        let ReauthorizeAccountRequest::ImapSmtp(request) = request else {
            return Err(invalid(
                "This request is not for an IMAP/SMTP account.",
                "provider",
            ));
        };
        if request.validate().is_err() {
            return Err(invalid("The new credentials are invalid.", "validation"));
        }
        let current = ImapSmtpConfig::from_json(config)?;
        let display_name = if current.display_name.trim().is_empty() {
            current.email_address.clone()
        } else {
            current.display_name.chars().take(128).collect()
        };
        let create = CreateAccountRequest::ImapSmtp(ImapSmtpAccountRequest {
            preset_id: current.preset_id.clone(),
            display_name,
            email_address: current.email_address.clone(),
            settings: ImapSmtpSettings {
                imap: current.imap.clone(),
                smtp: current.smtp.clone(),
                auth: PasswordAuth {
                    auth_type: offtray_contracts::api::PasswordAuthType::Password,
                    username: current.username.clone(),
                    smtp_username: request
                        .smtp_username
                        .clone()
                        .or_else(|| current.smtp_username.clone()),
                    // The stored user name already is the form that worked.
                    imap_username_fallback: None,
                    password: request.password.clone(),
                },
                allow_private_network: current.allow_private_network,
                extra_ca_pem: current.extra_ca_pem.clone(),
            },
        });
        let mut setup = self.setup(&create, ctx).await?;
        let mut renewed = ImapSmtpConfig::from_json(&setup.config)?;
        if !renewed
            .email_address
            .eq_ignore_ascii_case(&current.email_address)
            || renewed.username != current.username
        {
            return Err(
                ProviderError::conflict("These credentials are for another mailbox.")
                    .with_diagnostic("reauthorize:identity"),
            );
        }
        // Keep what the original setup learned about the user name.
        renewed.imap_username_form = current.imap_username_form;
        renewed.display_name = current.display_name;
        setup.config = serde_json::to_value(&renewed)
            .map_err(|_| ProviderError::permanent("The account settings could not be stored."))?;
        Ok(setup)
    }

    async fn test_connection(
        &self,
        settings: &ImapSmtpSettings,
        cancel: &CancellationToken,
    ) -> Result<AccountTestResult, ProviderError> {
        if settings.validate().is_err() {
            return Err(invalid("The account settings are invalid.", "validation"));
        }
        checked_usernames(&settings.auth, None)?;
        Ok(self.run_test(settings, None, cancel).await)
    }
}
