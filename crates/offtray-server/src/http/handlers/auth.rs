//! Authentication, setup, devices, passkeys, recovery and host
//! configuration.
//!
//! Every sign-in creates a brand-new session token; a token presented by
//! the client is never adopted (session fixation). A valid session the
//! client presented when signing in again is revoked.

use std::time::Duration;

use axum::response::Response;
use offtray_contracts::api::{
    DesktopExchangeRequest, DeviceKind, EnrollRequest, ItemList, PasskeyLoginVerify, PasskeyPath,
    PasskeyRegisterVerify, Product, RecoverySignIn, ServerAuthMethods, ServerMeta, ServerMode,
    SessionPath, SetupState, UpdateHostConfig,
};
use offtray_contracts::errors::ErrorDetail;
use offtray_contracts::{ApiErrorCode, ValidationErrors};
use offtray_security::bootstrap::BootstrapResult;
use offtray_security::codes::CodePurpose as SecurityPurpose;
use offtray_security::cookies::{
    build_cleared_session_cookie, build_session_cookie, read_session_cookie,
};
use offtray_security::guards::HostMatch;
use offtray_security::host_config::{ValidatedHostConfig, validate_host_config};
use offtray_security::passkeys::PasskeyError;
use offtray_security::redact::{SecurityEvent, SignInMethod};
use offtray_security::sessions::SessionValidation;
use offtray_storage::StorageError;

use super::{HandlerResult, ok, set_cookie};
use crate::auth::IssuedSession;
use crate::http::dispatch::Ctx;
use crate::http::error::ApiFailure;
use crate::http::{json_response, no_content, request};
use crate::meta;

/* ----------------------------------------------------------------- helpers */

fn code_error(e: &crate::auth::codes::CodeError) -> ApiFailure {
    let crate::auth::codes::CodeError::Code(inner) = e;
    match inner {
        offtray_security::codes::CodeError::Store(_) => {
            tracing::error!("one-time code store failed");
        }
        offtray_security::codes::CodeError::Random(_) => {
            tracing::error!("random number generator failed");
        }
    }
    ApiFailure::internal()
}

fn passkey_failure(e: &PasskeyError) -> ApiFailure {
    match e {
        PasskeyError::NotAvailable => not_available(),
        PasskeyError::DuplicateCredential => ApiFailure::new(
            ApiErrorCode::Conflict,
            "This passkey is already registered.",
        ),
        e if e.is_client_error() => ApiFailure::invalid("credential", "could not be verified"),
        _ => {
            tracing::error!(reason = e.reason(), "passkey operation failed");
            ApiFailure::internal()
        }
    }
}

fn not_available() -> ApiFailure {
    ApiFailure::new(
        ApiErrorCode::PreconditionFailed,
        "Passkeys are not available on this address. Open the server through its registered HTTPS address.",
    )
}

/// Refused before a code is spent: names the session layer would reject.
fn check_device_name(name: &str) -> Result<(), ApiFailure> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(ApiFailure::invalid(
            "deviceName",
            "must contain 1-64 visible characters",
        ));
    }
    Ok(())
}

fn wrong_code(message: &'static str) -> ApiFailure {
    ApiFailure::new(ApiErrorCode::Unauthenticated, message)
}

/// Requires a session that may make sensitive changes (see
/// `crate::auth::SENSITIVE_WINDOW`).
fn require_fresh(ctx: &Ctx) -> Result<(), ApiFailure> {
    let s = ctx.session()?;
    if ctx.state.auth.is_fresh(&s.record) {
        Ok(())
    } else {
        Err(needs_recent_sign_in())
    }
}

/// The `forbidden` answer of a sensitive change from a session that did
/// not sign in recently.
pub(crate) fn needs_recent_sign_in() -> ApiFailure {
    ApiFailure::new(
        ApiErrorCode::Forbidden,
        "For your security, this needs a recent sign-in. Sign out and sign in again on this device, then try again.",
    )
}

/// The passkey-capable host configuration for this request, or 412.
fn passkey_host(ctx: &Ctx) -> Result<ValidatedHostConfig, ApiFailure> {
    let host = ctx.state.host();
    if ctx.host_match == HostMatch::Registered && host.config.passkeys_available() {
        Ok(host.config)
    } else {
        Err(not_available())
    }
}

/// Responds with `SessionInfo` and the session cookie; revokes a valid
/// session the client presented (signing in again replaces it).
async fn signed_in(ctx: &Ctx, issued: IssuedSession, method: SignInMethod) -> HandlerResult {
    let state = &ctx.state;
    let lines = request::header_lines(&ctx.parts.headers, http::header::COOKIE.as_str());
    if let Some(old) = read_session_cookie(&lines, ctx.secure())
        && let Ok(SessionValidation::Valid(previous)) =
            state.auth.sessions.validate(old.expose()).await
        && previous.id != issued.record.id
        && state
            .auth
            .sessions
            .revoke(&previous.id)
            .await
            .unwrap_or(false)
    {
        state.session_ended(&previous.id);
        state
            .auth
            .record(SecurityEvent::SessionRevoked {
                session_id: previous.id.clone(),
            })
            .await;
    }
    state
        .auth
        .record(SecurityEvent::SessionCreated {
            session_id: issued.record.id.clone(),
            method,
        })
        .await;
    respond_with_session(ctx, &issued)
}

fn respond_with_session(ctx: &Ctx, issued: &IssuedSession) -> HandlerResult {
    let state = &ctx.state;
    let info = state
        .auth
        .session_info(&issued.record, &issued.csrf_token, state.mode, state.demo);
    let max_age = issued
        .record
        .expires_at
        .duration_since(state.auth.now())
        .unwrap_or(Duration::ZERO);
    let cookie = build_session_cookie(issued.token.expose(), ctx.secure(), Some(max_age))
        .map_err(|_| ApiFailure::internal())?;
    let mut response = json_response(http::StatusCode::OK, &info);
    set_cookie(&mut response, cookie.expose())?;
    Ok(response)
}

fn cleared(ctx: &Ctx, mut response: Response) -> HandlerResult {
    set_cookie(&mut response, &build_cleared_session_cookie(ctx.secure()))?;
    Ok(response)
}

async fn owner_enrolled(ctx: &Ctx) -> Result<bool, ApiFailure> {
    Ok(ctx.state.store.read(|rx| rx.owner().enrolled()).await?)
}

/* ------------------------------------------------------------------ routes */

pub async fn desktop_exchange(ctx: Ctx) -> HandlerResult {
    let state = &ctx.state;
    let Some(bootstrap) = &state.bootstrap else {
        return Err(wrong_code(
            "The desktop exchange is only available when the desktop app runs this server.",
        ));
    };
    let req: DesktopExchangeRequest = request::json(&ctx.body)?;
    check_device_name(&req.device_name)?;
    match bootstrap.verify(&req.bootstrap_secret) {
        BootstrapResult::Ok => {
            state.auth.record(SecurityEvent::BootstrapExchanged).await;
            let issued = state
                .auth
                .create_session(DeviceKind::Desktop, &req.device_name)
                .await?;
            // Desktop sessions come only from bootstrap exchanges, one per
            // server start (the secret is single use), and the app opens a
            // new window for each: earlier ones belong to dead app
            // instances. Revoke them (security review I-9).
            for old in state.auth.sessions.list().await? {
                if old.kind == DeviceKind::Desktop
                    && old.id != issued.record.id
                    && state.auth.sessions.revoke(&old.id).await.unwrap_or(false)
                {
                    state.session_ended(&old.id);
                    state
                        .auth
                        .record(SecurityEvent::SessionRevoked {
                            session_id: old.id.clone(),
                        })
                        .await;
                }
            }
            signed_in(&ctx, issued, SignInMethod::Bootstrap).await
        }
        BootstrapResult::Invalid => {
            state.auth.record(SecurityEvent::BootstrapFailed).await;
            Err(wrong_code("The bootstrap secret is not valid."))
        }
        BootstrapResult::Consumed => Err(wrong_code("The bootstrap secret was already used.")),
    }
}

pub fn get_session(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    let csrf = ctx.state.auth.sessions.csrf_token_for(&s.record);
    ok(&ctx
        .state
        .auth
        .session_info(&s.record, &csrf, ctx.state.mode, ctx.state.demo))
}

pub async fn get_meta(ctx: &Ctx) -> HandlerResult {
    let state = &ctx.state;
    let enrolled = owner_enrolled(ctx).await?;
    let host = state.host();
    let passkeys_available =
        ctx.host_match == HostMatch::Registered && host.config.passkeys_available();
    let passkeys = passkeys_available
        && state
            .auth
            .passkeys
            .usable(&host.config)
            .await
            .unwrap_or(false);
    let recovery_code = state
        .auth
        .recovery
        .status()
        .await
        .is_ok_and(|s| s.remaining > 0);
    ok(&ServerMeta {
        product: Product::Offtray,
        api_version: meta::API_VERSION.to_owned(),
        server_version: meta::SERVER_VERSION.to_owned(),
        mode: state.mode,
        setup: if enrolled {
            SetupState::Ready
        } else {
            SetupState::NeedsOwner
        },
        auth: ServerAuthMethods {
            passkeys,
            passkeys_available,
            enrollment_code: true,
            recovery_code,
        },
    })
}

pub async fn enroll(ctx: Ctx) -> HandlerResult {
    let state = &ctx.state;
    let req: EnrollRequest = request::json(&ctx.body)?;
    check_device_name(&req.device_name)?;
    let enrolled = owner_enrolled(&ctx).await?;
    if enrolled && crate::auth::codes::CodeService::looks_like_setup_code(&req.code) {
        return Err(ApiFailure::new(
            ApiErrorCode::Conflict,
            "This server already has an owner. Sign in instead.",
        ));
    }
    let purpose = if enrolled {
        SecurityPurpose::Pairing
    } else {
        SecurityPurpose::OwnerSetup
    };
    let outcome = state
        .auth
        .codes
        .redeem(&req.code, purpose)
        .await
        .map_err(|e| code_error(&e))?;
    match outcome {
        Ok(redeemed) => {
            // A pairing code passes on its minter's sign-in time (F-01).
            let issued = state
                .auth
                .create_session_authenticated_at(
                    DeviceKind::Browser,
                    &req.device_name,
                    redeemed.authenticated_at,
                )
                .await?;
            let method = match purpose {
                SecurityPurpose::OwnerSetup => {
                    tracing::info!(target: "offtray_server::auth", "owner enrolled with the setup code");
                    SignInMethod::OwnerSetupCode
                }
                SecurityPurpose::Pairing => SignInMethod::PairingCode,
            };
            // The console's code file (F-07) has served its purpose.
            state.forget_setup_code_file();
            signed_in(&ctx, issued, method).await
        }
        Err(reason) => {
            state
                .auth
                .record(SecurityEvent::EnrollmentFailed {
                    reason: reason.as_str(),
                })
                .await;
            Err(wrong_code(match purpose {
                SecurityPurpose::OwnerSetup => {
                    "That setup code is not valid. Copy it again from the server console."
                }
                SecurityPurpose::Pairing => {
                    "That pairing code is not valid. It may be mistyped, used or expired."
                }
            }))
        }
    }
}

pub async fn create_pairing_code(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    // A pairing code signs a new device in: it needs a recent sign-in (F-01).
    require_fresh(ctx)?;
    let issued = ctx
        .state
        .auth
        .codes
        .mint_pairing(Some((&s.record.id, s.record.authenticated_at)))
        .await
        .map_err(|e| code_error(&e))?;
    ctx.state
        .auth
        .record(SecurityEvent::PairingCodeIssued {
            by: s.record.id.clone(),
        })
        .await;
    ok(&issued.to_pairing_code())
}

pub async fn cancel_pairing_codes(ctx: &Ctx) -> HandlerResult {
    ctx.state
        .auth
        .codes
        .cancel_pairing()
        .await
        .map_err(|e| code_error(&e))?;
    Ok(no_content())
}

pub async fn passkey_register_options(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    let config = passkey_host(ctx)?;
    // A passkey is a new way in: it needs a recent sign-in (F-01).
    require_fresh(ctx)?;
    let challenge = ctx
        .state
        .auth
        .passkeys
        .start_registration(&config, &s.record.id)
        .await
        .map_err(|e| passkey_failure(&e))?;
    ok(&challenge)
}

pub async fn passkey_register_verify(ctx: Ctx) -> HandlerResult {
    let state = &ctx.state;
    let s = ctx.session()?;
    let req: PasskeyRegisterVerify = request::json(&ctx.body)?;
    let config = passkey_host(&ctx)?;
    require_fresh(&ctx)?;
    let created = state
        .auth
        .passkeys
        .finish_registration(&config, &s.record.id, &req)
        .await
        .map_err(|e| passkey_failure(&e))?;
    state
        .auth
        .record(SecurityEvent::PasskeyRegistered {
            passkey_id: created.id.clone(),
        })
        .await;
    // Privilege change: rotate the session (new token, id and session
    // token; the sign-in time is kept, so this never renews freshness). The
    // new session token is returned here: it is issued nowhere else.
    let Some(rotated) = state.auth.rotate_session(s.token.expose()).await? else {
        return Err(ApiFailure::unauthenticated());
    };
    let info =
        state
            .auth
            .session_info(&rotated.record, &rotated.csrf_token, state.mode, state.demo);
    let mut response = json_response(
        http::StatusCode::OK,
        &offtray_contracts::api::PasskeyRegistration {
            passkey: created.to_contract(),
            session: info,
        },
    );
    {
        state
            .auth
            .record(SecurityEvent::SessionRotated {
                old: s.record.id.clone(),
                new: rotated.record.id.clone(),
            })
            .await;
        state.session_ended(&s.record.id);
        let max_age = rotated
            .record
            .expires_at
            .duration_since(state.auth.now())
            .unwrap_or(Duration::ZERO);
        let cookie = build_session_cookie(rotated.token.expose(), ctx.secure(), Some(max_age))
            .map_err(|_| ApiFailure::internal())?;
        set_cookie(&mut response, cookie.expose())?;
    }
    Ok(response)
}

pub fn passkey_login_options(ctx: &Ctx) -> HandlerResult {
    let config = passkey_host(ctx)?;
    let challenge = ctx
        .state
        .auth
        .passkeys
        .start_authentication(&config)
        .map_err(|e| passkey_failure(&e))?;
    ok(&challenge)
}

pub async fn passkey_login_verify(ctx: Ctx) -> HandlerResult {
    let state = &ctx.state;
    let req: PasskeyLoginVerify = request::json(&ctx.body)?;
    check_device_name(&req.device_name)?;
    let config = passkey_host(&ctx)?;
    match state
        .auth
        .passkeys
        .finish_authentication(&config, &req)
        .await
    {
        Ok(_) => {
            let issued = state
                .auth
                .create_session(DeviceKind::Browser, &req.device_name)
                .await?;
            signed_in(&ctx, issued, SignInMethod::Passkey).await
        }
        Err(e) => {
            state
                .auth
                .record(SecurityEvent::PasskeySignInFailed { reason: e.reason() })
                .await;
            match e {
                PasskeyError::NotAvailable => Err(not_available()),
                e if e.is_client_error() => Err(wrong_code("That passkey could not be verified.")),
                e => {
                    tracing::error!(reason = e.reason(), "passkey sign-in failed on the server");
                    Err(ApiFailure::internal())
                }
            }
        }
    }
}

pub async fn list_passkeys(ctx: &Ctx) -> HandlerResult {
    let list = ctx
        .state
        .auth
        .passkeys
        .list()
        .await
        .map_err(|e| passkey_failure(&e))?;
    ok(&ItemList::new(list))
}

/// Refuses to delete the last passkey when that would leave the owner
/// without a way back in: no unused recovery code and no other sign-in path
/// (a desktop-host server can always sign its app in again).
pub async fn delete_passkey(ctx: &Ctx) -> HandlerResult {
    let state = &ctx.state;
    let path: PasskeyPath = request::path(&ctx.params)?;
    require_fresh(ctx)?;
    let all = state
        .auth
        .passkeys
        .list()
        .await
        .map_err(|e| passkey_failure(&e))?;
    if !all.iter().any(|p| p.id == path.passkey_id) {
        return Err(ApiFailure::not_found());
    }
    if all.len() == 1 && state.mode == ServerMode::Headless {
        let remaining = state.auth.recovery.status().await?.remaining;
        if remaining == 0 {
            return Err(ApiFailure::new(
                ApiErrorCode::Conflict,
                "This is your last passkey and you have no recovery codes. Generate recovery codes first.",
            ));
        }
    }
    if !state
        .auth
        .passkeys
        .delete(&path.passkey_id)
        .await
        .map_err(|e| passkey_failure(&e))?
    {
        return Err(ApiFailure::not_found());
    }
    state
        .auth
        .record(SecurityEvent::PasskeyRemoved {
            passkey_id: path.passkey_id,
        })
        .await;
    Ok(no_content())
}

pub async fn get_recovery_status(ctx: &Ctx) -> HandlerResult {
    ok(&ctx.state.auth.recovery.status().await?)
}

pub async fn regenerate_recovery_codes(ctx: &Ctx) -> HandlerResult {
    require_fresh(ctx)?;
    let generated = ctx.state.auth.recovery.generate().await?;
    ctx.state
        .auth
        .record(SecurityEvent::RecoveryCodesGenerated)
        .await;
    ok(&generated.to_contract())
}

pub async fn recovery_sign_in(ctx: Ctx) -> HandlerResult {
    let state = &ctx.state;
    let req: RecoverySignIn = request::json(&ctx.body)?;
    check_device_name(&req.device_name)?;
    if state.auth.recovery.redeem(&req.code).await? {
        state.auth.record(SecurityEvent::RecoveryCodeUsed).await;
        let issued = state
            .auth
            .create_session(DeviceKind::Browser, &req.device_name)
            .await?;
        signed_in(&ctx, issued, SignInMethod::RecoveryCode).await
    } else {
        state.auth.record(SecurityEvent::RecoverySignInFailed).await;
        Err(wrong_code(
            "That recovery code is not valid. It may be mistyped or already used.",
        ))
    }
}

pub fn get_host_config(ctx: &Ctx) -> HandlerResult {
    ok(&ctx
        .state
        .host()
        .config
        .to_contract(ctx.state.listen.clone()))
}

/// The registered origin this request came through, if any.
fn current_origin(ctx: &Ctx, config: &ValidatedHostConfig) -> Option<String> {
    let host = ctx
        .parts
        .headers
        .get(http::header::HOST)?
        .to_str()
        .ok()?
        .to_ascii_lowercase();
    config
        .origins()
        .iter()
        .find(|o| o.host_header_values().contains(&host))
        .map(|o| o.as_str().to_owned())
}

pub async fn update_host_config(ctx: &Ctx) -> HandlerResult {
    let state = &ctx.state;
    require_fresh(ctx)?;
    let req: UpdateHostConfig = request::json(&ctx.body)?;
    let validated =
        validate_host_config(&req.origins, req.relying_party_id.as_deref()).map_err(|e| {
            ApiFailure::validation(validation_from(vec![ErrorDetail {
                path: e.field().replace('/', "."),
                message: e.to_string(),
            }]))
        })?;
    let current = state.host().config;
    if let Some(mine) = current_origin(ctx, &current)
        && !validated.origins().iter().any(|o| o.as_str() == mine)
    {
        return Err(ApiFailure::new(
            ApiErrorCode::Conflict,
            "You are connected through an origin this change would remove. Keep it, or make the change from another address.",
        ));
    }
    let old_rp = current.relying_party_id().map(str::to_owned);
    let new_rp = validated.relying_party_id().map(str::to_owned);
    let removed = if offtray_security::host_config::rp_id_change_invalidates_passkeys(
        old_rp.as_deref(),
        new_rp.as_deref(),
    ) {
        state
            .auth
            .passkeys
            .delete_invalidated_by(new_rp.as_deref())
            .await
            .map_err(|e| passkey_failure(&e))?
    } else {
        0
    };
    let stored = UpdateHostConfig {
        origins: validated
            .origins()
            .iter()
            .map(|o| o.as_str().to_owned())
            .collect(),
        relying_party_id: new_rp,
    };
    state
        .store
        .transaction(move |tx| tx.host_config().set(&stored))
        .await
        .map_err(|e: StorageError| ApiFailure::from(e))?;
    state
        .set_host_config(validated.clone())
        .map_err(|_| ApiFailure::internal())?;
    state
        .auth
        .record(SecurityEvent::HostConfigChanged {
            passkeys_invalidated: removed,
        })
        .await;
    if removed > 0 {
        tracing::warn!(
            target: "offtray_server::auth",
            passkeys_removed = removed,
            "the relying-party ID changed: passkeys registered under the old one were deleted"
        );
    } else {
        tracing::info!(target: "offtray_server::auth", "host configuration changed");
    }
    ok(&validated.to_contract(state.listen.clone()))
}

fn validation_from(details: Vec<ErrorDetail>) -> ValidationErrors {
    let mut it = details.into_iter();
    match it.next() {
        Some(d) => ValidationErrors::single(d.path, d.message),
        None => ValidationErrors::single("", "is invalid"),
    }
}

pub async fn logout(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    if ctx.state.auth.sessions.revoke(&s.record.id).await? {
        ctx.state
            .auth
            .record(SecurityEvent::SessionRevoked {
                session_id: s.record.id.clone(),
            })
            .await;
    }
    ctx.state.session_ended(&s.record.id);
    cleared(ctx, no_content())
}

pub async fn list_devices(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    let list = ctx
        .state
        .auth
        .sessions
        .list_devices(Some(&s.record.id))
        .await?;
    ok(&ItemList::new(list))
}

pub async fn revoke_device(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    let path: SessionPath = request::path(&ctx.params)?;
    let live = ctx.state.auth.sessions.list().await?;
    if !live.iter().any(|r| r.id == path.session_id) {
        return Err(ApiFailure::not_found());
    }
    if !ctx.state.auth.sessions.revoke(&path.session_id).await? {
        return Err(ApiFailure::not_found());
    }
    ctx.state
        .auth
        .record(SecurityEvent::SessionRevoked {
            session_id: path.session_id.clone(),
        })
        .await;
    ctx.state.session_ended(&path.session_id);
    if path.session_id == s.record.id {
        cleared(ctx, no_content())
    } else {
        Ok(no_content())
    }
}
