//! Proof of compatibility with `packages/contracts`:
//! every golden example from `examples.json` deserializes into its Rust type,
//! passes `validate()`, re-serializes to exactly its canonical JSON, and that
//! serialization validates against the component schema in `openapi.json`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::similar_names
)]

mod common;

use std::collections::BTreeSet;
use std::fmt::Debug;

use offtray_contracts::ai::*;
use offtray_contracts::api::*;
use offtray_contracts::capabilities::*;
use offtray_contracts::domain::*;
use offtray_contracts::errors::*;
use offtray_contracts::events::*;
use offtray_contracts::folders::*;
use offtray_contracts::ids::*;
use offtray_contracts::push::*;
use offtray_contracts::validate::Validate;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use common::{assert_schema_valid, component_names, component_pointer, examples_of};

/// Round-trips every example of `component` through `T`.
fn round_trip<T>(component: &str)
where
    T: DeserializeOwned + Serialize + Validate + PartialEq + Debug,
{
    let pointer = component_pointer(component);
    for (name, value, canonical) in examples_of(component) {
        let ctx = format!("{component}/{name}");
        let parsed: T = serde_json::from_value(value.clone())
            .unwrap_or_else(|e| panic!("{ctx}: does not deserialize: {e}\n{value}"));
        if let Err(errors) = parsed.validate() {
            panic!("{ctx}: fails validate(): {errors}");
        }
        let out = serde_json::to_value(&parsed).unwrap();
        assert_eq!(out, canonical, "{ctx}: re-serialization differs");
        assert_schema_valid(&pointer, &out, &ctx);
        // The canonical form is itself a fixed point.
        let again: T = serde_json::from_value(canonical.clone())
            .unwrap_or_else(|e| panic!("{ctx}: canonical does not deserialize: {e}"));
        assert_eq!(
            again, parsed,
            "{ctx}: canonical parses to a different value"
        );
    }
}

/// The single list mapping every component of `openapi.json` to its Rust type.
macro_rules! components {
    ($($name:literal => $ty:ty,)*) => {
        const MAPPED: &[&str] = &[$($name,)*];

        #[test]
        fn golden_examples_round_trip() {
            $(round_trip::<$ty>($name);)*
        }
    };
}

components! {
    // ids
    "AccountId" => AccountId,
    "IdentityId" => IdentityId,
    "MailboxId" => MailboxId,
    "ConversationId" => ConversationId,
    "MessageId" => MessageId,
    "AttachmentId" => AttachmentId,
    "DraftId" => DraftId,
    "OutboxId" => OutboxId,
    "OperationId" => OperationId,
    "SessionId" => SessionId,
    "Instant" => Instant,
    "Cursor" => Cursor,
    // errors
    "ApiErrorCode" => ApiErrorCode,
    "ApiError" => ApiError,
    "ErrorCategory" => ErrorCategory,
    // capabilities
    "ProviderKind" => ProviderKind,
    "ProviderCapabilities" => ProviderCapabilities,
    "SupportStatus" => SupportStatus,
    "TransportSecurity" => TransportSecurity,
    "ServerEndpoint" => ServerEndpoint,
    "AuthMethod" => AuthMethod,
    "ProviderPreset" => ProviderPreset,
    "TlsInfo" => TlsInfo,
    // domain
    "EmailAddress" => EmailAddress,
    "SyncPhase" => SyncPhase,
    "SyncState" => SyncState,
    "Identity" => Identity,
    "Account" => Account,
    "MailboxRole" => MailboxRole,
    "Mailbox" => Mailbox,
    "Priority" => Priority,
    "ConversationSummary" => ConversationSummary,
    "AttachmentMeta" => AttachmentMeta,
    "BodyState" => BodyState,
    "MessageSummary" => MessageSummary,
    "ConversationDetail" => ConversationDetail,
    "MessageBody" => MessageBody,
    "DraftKind" => DraftKind,
    "DraftAttachment" => DraftAttachment,
    "DraftContent" => DraftContent,
    "Draft" => Draft,
    "OutboxStatus" => OutboxStatus,
    "OutboxItem" => OutboxItem,
    "OutboxAction" => OutboxAction,
    "Preferences" => Preferences,
    // api
    "ServerMode" => ServerMode,
    "SessionInfo" => SessionInfo,
    "DesktopExchangeRequest" => DesktopExchangeRequest,
    "DeviceSession" => DeviceSession,
    "ServerMeta" => ServerMeta,
    "EnrollRequest" => EnrollRequest,
    "PairingCode" => PairingCode,
    "Passkey" => Passkey,
    "PasskeyRegistration" => PasskeyRegistration,
    "PasskeyChallenge" => PasskeyChallenge,
    "PasskeyRegisterVerify" => PasskeyRegisterVerify,
    "PasskeyLoginVerify" => PasskeyLoginVerify,
    "RecoveryStatus" => RecoveryStatus,
    "RecoveryCodes" => RecoveryCodes,
    "RecoverySignIn" => RecoverySignIn,
    "HostConfig" => HostConfig,
    "UpdateHostConfig" => UpdateHostConfig,
    "Health" => Health,
    "ServerStatus" => ServerStatus,
    "PasswordAuth" => PasswordAuth,
    "ImapSmtpSettings" => ImapSmtpSettings,
    "CreateAccountRequest" => CreateAccountRequest,
    "ReauthorizeAccountRequest" => ReauthorizeAccountRequest,
    "AccountTestResult" => AccountTestResult,
    "ProviderCatalog" => ProviderCatalog,
    "ViewId" => ViewId,
    "ConversationListQuery" => ConversationListQuery,
    "ConversationPage" => ConversationPage,
    "ViewCounts" => ViewCounts,
    "MessageBodyQuery" => MessageBodyQuery,
    "RawHeaders" => RawHeaders,
    "ActionType" => ActionType,
    "ActionRequest" => ActionRequest,
    "ActionResult" => ActionResult,
    "CreateDraftRequest" => CreateDraftRequest,
    "UpdateDraftRequest" => UpdateDraftRequest,
    "DraftList" => DraftList,
    "SendDraftRequest" => SendDraftRequest,
    "OutboxList" => OutboxList,
    "ResolveOutboxRequest" => ResolveOutboxRequest,
    "SearchQuery" => SearchQuery,
    "SearchPage" => SearchPage,
    "RecipientSuggestQuery" => RecipientSuggestQuery,
    "RecipientSuggestions" => RecipientSuggestions,
    "StartOAuthRequest" => StartOAuthRequest,
    "OAuthRedirect" => OAuthRedirect,
    "OAuthAuthorization" => OAuthAuthorization,
    // microsoft
    "MicrosoftTenant" => offtray_contracts::microsoft::MicrosoftTenant,
    // The tagged variant of CreateAccountRequest.
    "MicrosoftAccountRequest" => CreateAccountRequest,
    // events
    "ServerEvent" => ServerEvent,
    // ai
    "AiSettings" => AiSettings,
    "AiModel" => AiModel,
    "AiModelList" => AiModelList,
    "AiTask" => AiTask,
    "AiTaskRequest" => AiTaskRequest,
    "AiActionItem" => AiActionItem,
    "AiLabelSuggestion" => AiLabelSuggestion,
    "AiTaskResult" => AiTaskResult,
    "AiFolderSuggestion" => AiFolderSuggestion,
    // app-only folders
    "FolderId" => FolderId,
    "FolderRuleId" => FolderRuleId,
    "Topic" => Topic,
    "FolderName" => FolderName,
    "FolderRuleKind" => FolderRuleKind,
    "FolderRule" => FolderRule,
    "Folder" => Folder,
    "FolderList" => FolderList,
    "CreateFolderRequest" => CreateFolderRequest,
    "UpdateFolderRequest" => UpdateFolderRequest,
    "CreateFolderRuleRequest" => CreateFolderRuleRequest,
    "CreateFolderRuleResult" => CreateFolderRuleResult,
    // inline route schemas (synthesized names)
    "ListPasskeysResponse" => PasskeyList,
    "ListDevicesResponse" => DeviceList,
    "UpdatePreferencesBody" => PreferencesPatch,
    // push notifications
    "PushSubscriptionId" => PushSubscriptionId,
    "PushServiceName" => PushServiceName,
    "PushQuietHours" => PushQuietHours,
    "PushPreferences" => PushPreferences,
    "PushSubscribeRequest" => PushSubscribeRequest,
    "PushDevice" => PushDevice,
    "PushState" => PushState,
    "PushKey" => PushKey,
    "PushTestOutcome" => PushTestOutcome,
    "PushTestResult" => PushTestResult,
    "UpdatePushPreferencesBody" => PushPreferencesPatch,
    "ListAccountsResponse" => AccountList,
    "UpdateAccountBody" => UpdateAccountRequest,
    "ListMailboxesQuery" => AccountFilterQuery,
    "ListMailboxesResponse" => MailboxList,
    "OauthCallbackQuery" => OAuthCallbackQuery,
    "GetAttachmentQuery" => AttachmentQuery,
    "ListDraftsQuery" => AccountFilterQuery,
}

#[test]
fn every_component_is_mapped_to_a_rust_type() {
    let in_openapi: BTreeSet<String> = component_names().into_iter().collect();
    let mapped: BTreeSet<String> = MAPPED.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(MAPPED.len(), mapped.len(), "a component is mapped twice");
    let missing: Vec<_> = in_openapi.difference(&mapped).collect();
    let extra: Vec<_> = mapped.difference(&in_openapi).collect();
    assert!(
        missing.is_empty(),
        "components without a Rust type: {missing:?}"
    );
    assert!(
        extra.is_empty(),
        "Rust mappings for unknown components: {extra:?}"
    );
}

#[test]
fn default_preferences_equal_the_typescript_defaults() {
    let defaults = examples_of("Preferences")
        .into_iter()
        .find(|(name, ..)| name == "defaults")
        .map(|(_, value, _)| value)
        .expect("the defaults example is DEFAULT_PREFERENCES");
    assert_eq!(
        serde_json::to_value(default_preferences()).unwrap(),
        defaults
    );
    assert_eq!(Preferences::default(), default_preferences());
}

#[test]
fn default_ai_settings_equal_the_typescript_defaults() {
    let defaults = examples_of("AiSettings")
        .into_iter()
        .find(|(name, ..)| name == "default off")
        .map(|(_, value, _)| value)
        .expect("the default example is DEFAULT_AI_SETTINGS");
    assert_eq!(
        serde_json::to_value(AiSettings::default()).unwrap(),
        defaults
    );
}

#[test]
fn every_example_is_used() {
    let examples = common::examples()["schemas"].as_object().unwrap();
    for name in examples.keys() {
        assert!(
            MAPPED.contains(&name.as_str()),
            "examples for unmapped component {name}"
        );
    }
    let _: Value = Value::Null;
}
