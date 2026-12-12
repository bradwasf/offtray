//! Route handlers, one per table route. They run after every guard of
//! [`super::dispatch`]; they validate their inputs with the contract types.

mod auth;
mod folders;
mod mail;
mod push;

pub(crate) use auth::needs_recent_sign_in;

use axum::response::Response;
use http::{HeaderValue, StatusCode, header};
use offtray_contracts::routes::RouteName;
use serde::Serialize;

use super::dispatch::Ctx;
use super::error::ApiFailure;

pub type HandlerResult = Result<Response, ApiFailure>;

/// `200` with a JSON body.
pub fn ok<T: Serialize>(value: &T) -> HandlerResult {
    Ok(super::json_response(StatusCode::OK, value))
}

/// Adds a `Set-Cookie` header (marked sensitive so it is never logged).
pub fn set_cookie(response: &mut Response, cookie: &str) -> Result<(), ApiFailure> {
    let mut value = HeaderValue::from_str(cookie).map_err(|_| ApiFailure::internal())?;
    value.set_sensitive(true);
    response.headers_mut().append(header::SET_COOKIE, value);
    Ok(())
}

/// Dispatches to the handler of `ctx.route`.
pub async fn handle(ctx: Ctx) -> HandlerResult {
    use RouteName as R;
    match ctx.route {
        // auth
        R::DesktopExchange => auth::desktop_exchange(ctx).await,
        R::GetSession => auth::get_session(&ctx),
        R::GetMeta => auth::get_meta(&ctx).await,
        R::Enroll => auth::enroll(ctx).await,
        R::CreatePairingCode => auth::create_pairing_code(&ctx).await,
        R::CancelPairingCodes => auth::cancel_pairing_codes(&ctx).await,
        R::PasskeyRegisterOptions => auth::passkey_register_options(&ctx).await,
        R::PasskeyRegisterVerify => auth::passkey_register_verify(ctx).await,
        R::PasskeyLoginOptions => auth::passkey_login_options(&ctx),
        R::PasskeyLoginVerify => auth::passkey_login_verify(ctx).await,
        R::ListPasskeys => auth::list_passkeys(&ctx).await,
        R::DeletePasskey => auth::delete_passkey(&ctx).await,
        R::GetRecoveryStatus => auth::get_recovery_status(&ctx).await,
        R::RegenerateRecoveryCodes => auth::regenerate_recovery_codes(&ctx).await,
        R::RecoverySignIn => auth::recovery_sign_in(ctx).await,
        R::GetHostConfig => auth::get_host_config(&ctx),
        R::UpdateHostConfig => auth::update_host_config(&ctx).await,
        R::Logout => auth::logout(&ctx).await,
        R::ListDevices => auth::list_devices(&ctx).await,
        R::RevokeDevice => auth::revoke_device(&ctx).await,
        // status and settings
        R::GetStatus => mail::get_status(&ctx).await,
        R::GetPreferences => mail::get_preferences(&ctx).await,
        R::UpdatePreferences => mail::update_preferences(&ctx).await,
        // providers and accounts
        R::GetProviderCatalog => ok(&ctx.state.engine.provider_catalog()),
        R::ListAccounts => mail::list_accounts(&ctx).await,
        R::TestAccount => mail::test_account(&ctx).await,
        R::CreateAccount => mail::create_account(&ctx).await,
        R::UpdateAccount => mail::update_account(&ctx).await,
        R::DeleteAccount => mail::delete_account(&ctx).await,
        R::SyncAccount => mail::sync_account(&ctx).await,
        R::ReauthorizeAccount => mail::reauthorize_account(&ctx).await,
        R::ListMailboxes => mail::list_mailboxes(&ctx).await,
        // provider authorization
        R::GetOAuthRedirect => mail::get_oauth_redirect(&ctx),
        R::StartOAuth => mail::start_oauth(&ctx).await,
        R::GetOAuthAuthorization => mail::get_oauth_authorization(&ctx).await,
        R::OauthCallback => mail::oauth_callback(&ctx).await,
        // reading
        R::ListConversations => mail::list_conversations(&ctx).await,
        R::GetViewCounts => mail::get_view_counts(&ctx).await,
        R::GetConversation => mail::get_conversation(&ctx).await,
        R::GetMessageBody => mail::get_message_body(&ctx).await,
        R::GetMessageHeaders => mail::get_message_headers(&ctx).await,
        R::GetAttachment => super::attachments::get_attachment(&ctx).await,
        R::GetMessageSource => super::attachments::get_message_source(&ctx).await,
        R::Search => mail::search(&ctx).await,
        // triage
        R::PerformAction => mail::perform_action(&ctx).await,
        R::UndoAction => mail::undo_action(&ctx).await,
        // composing
        R::ListDrafts => mail::list_drafts(&ctx).await,
        R::CreateDraft => mail::create_draft(&ctx).await,
        R::GetDraft => mail::get_draft(&ctx).await,
        R::UpdateDraft => mail::update_draft(&ctx).await,
        R::DeleteDraft => mail::delete_draft(&ctx).await,
        R::AddDraftAttachment => super::attachments::add_draft_attachment(&ctx).await,
        R::RemoveDraftAttachment => mail::remove_draft_attachment(&ctx).await,
        R::SuggestRecipients => mail::suggest_recipients(&ctx).await,
        R::SendDraft => mail::send_draft(&ctx).await,
        R::ListOutbox => mail::list_outbox(&ctx).await,
        R::CancelOutboxItem => mail::cancel_outbox_item(&ctx).await,
        R::ResolveOutboxItem => mail::resolve_outbox_item(&ctx).await,
        // app-only folders (ADR 0025)
        R::ListFolders => folders::list_folders(&ctx).await,
        R::CreateFolder => folders::create_folder(&ctx).await,
        R::UpdateFolder => folders::update_folder(&ctx).await,
        R::DeleteFolder => folders::delete_folder(&ctx).await,
        R::CreateFolderRule => folders::create_folder_rule(&ctx).await,
        R::DeleteFolderRule => folders::delete_folder_rule(&ctx).await,
        // local AI
        R::GetAiSettings => super::ai::get_ai_settings(&ctx).await,
        R::UpdateAiSettings => super::ai::update_ai_settings(&ctx).await,
        R::ListAiModels => super::ai::list_ai_models(&ctx).await,
        R::RunAiTask => super::ai::run_ai_task(&ctx).await,
        R::CancelAiTask => super::ai::cancel_ai_task(&ctx),
        // web push
        R::GetPushState => push::get_push_state(&ctx).await,
        R::EnablePush => push::enable_push(&ctx).await,
        R::CreatePushSubscription => push::create_push_subscription(&ctx).await,
        R::DeletePushSubscription => push::delete_push_subscription(&ctx).await,
        R::TestPush => push::test_push(&ctx).await,
        R::UpdatePushPreferences => push::update_push_preferences(&ctx).await,
        // events
        R::Events => super::events::events(&ctx),
    }
}
