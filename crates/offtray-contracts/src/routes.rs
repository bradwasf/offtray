//! The complete v1 HTTP surface (the `routes` table of `api.ts`).
//!
//! The server registers exactly these routes (and `GET /healthz`, outside the
//! prefix); a test proves this table equals the operations of the exported
//! `openapi.json` (names, methods, paths and auth). Paths are relative to
//! [`API_PREFIX`] and use `{name}` placeholders, the syntax of both `OpenAPI` and
//! Axum 0.8 (`api.ts` writes `:name`).

use std::fmt;

/// Prefix of every API route.
pub const API_PREFIX: &str = "/api/v1";
/// Request header carrying the CSRF token on every non-GET session route.
pub const CSRF_HEADER: &str = "x-csrf-token";
/// Session cookie name on loopback HTTP.
pub const SESSION_COOKIE: &str = "offtray_session";
/// Session cookie name on HTTPS origins (`__Host-` prefix).
pub const SESSION_COOKIE_SECURE: &str = "__Host-offtray_session";
/// Unauthenticated liveness endpoint, outside [`API_PREFIX`].
pub const HEALTH_PATH: &str = "/healthz";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    /// Upper-case HTTP method name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a route is authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteAuth {
    /// No session; strictly rate limited, Host and Origin still checked.
    Public,
    /// Desktop sidecar bootstrap exchange only.
    Bootstrap,
    /// Sessionless browser redirect authenticated by its single-use `state`.
    OauthCallback,
    /// Valid session; non-GET also needs the CSRF header.
    Session,
}

impl RouteAuth {
    /// The wire string used in `api.ts` and in `x-auth` of `openapi.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Bootstrap => "bootstrap",
            Self::OauthCallback => "oauth_callback",
            Self::Session => "session",
        }
    }
}

impl fmt::Display for RouteAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One route of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Route {
    pub name: RouteName,
    pub method: Method,
    /// Path below [`API_PREFIX`], with `{name}` placeholders.
    pub path: &'static str,
    pub auth: RouteAuth,
}

impl Route {
    /// Path including [`API_PREFIX`].
    pub fn full_path(&self) -> String {
        format!("{API_PREFIX}{}", self.path)
    }

    /// Names of the path placeholders, in order.
    pub fn path_params(&self) -> impl Iterator<Item = &'static str> {
        self.path
            .split('/')
            .filter_map(|seg| seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
    }

    /// True when the request must carry the session token header
    /// (`X-CSRF-Token`): every session route, GET and the event stream
    /// included. The cookie alone never authenticates.
    pub fn requires_csrf(&self) -> bool {
        matches!(self.auth, RouteAuth::Session)
    }
}

macro_rules! route_table {
    ($($variant:ident => $name:literal, $method:ident, $path:literal, $auth:ident;)*) => {
        /// Name of a route: the `operationId` in `openapi.json`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum RouteName {
            $($variant,)*
        }

        impl RouteName {
            /// The route name as written in `api.ts`.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// This route's entry in [`ROUTES`].
            pub const fn route(self) -> &'static Route {
                &ROUTES[self as usize]
            }
        }

        /// Every route, in the order of `api.ts`. `ROUTES[n].name as usize == n`.
        pub static ROUTES: &[Route] = &[
            $(Route {
                name: RouteName::$variant,
                method: Method::$method,
                path: $path,
                auth: RouteAuth::$auth,
            },)*
        ];
    };
}

route_table! {
    // auth
    DesktopExchange => "desktopExchange", Post, "/auth/desktop/exchange", Bootstrap;
    GetSession => "getSession", Get, "/auth/session", Session;
    GetMeta => "getMeta", Get, "/meta", Public;
    Enroll => "enroll", Post, "/auth/enroll", Public;
    CreatePairingCode => "createPairingCode", Post, "/auth/pairing-codes", Session;
    CancelPairingCodes => "cancelPairingCodes", Delete, "/auth/pairing-codes", Session;
    PasskeyRegisterOptions => "passkeyRegisterOptions", Post, "/auth/passkeys/register/options", Session;
    PasskeyRegisterVerify => "passkeyRegisterVerify", Post, "/auth/passkeys/register/verify", Session;
    PasskeyLoginOptions => "passkeyLoginOptions", Post, "/auth/passkeys/login/options", Public;
    PasskeyLoginVerify => "passkeyLoginVerify", Post, "/auth/passkeys/login/verify", Public;
    ListPasskeys => "listPasskeys", Get, "/auth/passkeys", Session;
    DeletePasskey => "deletePasskey", Delete, "/auth/passkeys/{passkeyId}", Session;
    GetRecoveryStatus => "getRecoveryStatus", Get, "/auth/recovery-codes", Session;
    RegenerateRecoveryCodes => "regenerateRecoveryCodes", Post, "/auth/recovery-codes", Session;
    RecoverySignIn => "recoverySignIn", Post, "/auth/recovery", Public;
    GetHostConfig => "getHostConfig", Get, "/host", Session;
    UpdateHostConfig => "updateHostConfig", Put, "/host", Session;
    Logout => "logout", Post, "/auth/logout", Session;
    ListDevices => "listDevices", Get, "/auth/devices", Session;
    RevokeDevice => "revokeDevice", Delete, "/auth/devices/{sessionId}", Session;
    // status and settings
    GetStatus => "getStatus", Get, "/status", Session;
    GetPreferences => "getPreferences", Get, "/preferences", Session;
    UpdatePreferences => "updatePreferences", Patch, "/preferences", Session;
    // providers and accounts
    GetProviderCatalog => "getProviderCatalog", Get, "/providers", Session;
    ListAccounts => "listAccounts", Get, "/accounts", Session;
    TestAccount => "testAccount", Post, "/accounts/test", Session;
    CreateAccount => "createAccount", Post, "/accounts", Session;
    UpdateAccount => "updateAccount", Patch, "/accounts/{accountId}", Session;
    DeleteAccount => "deleteAccount", Delete, "/accounts/{accountId}", Session;
    SyncAccount => "syncAccount", Post, "/accounts/{accountId}/sync", Session;
    ReauthorizeAccount => "reauthorizeAccount", Post, "/accounts/{accountId}/reauthorize", Session;
    ListMailboxes => "listMailboxes", Get, "/mailboxes", Session;
    // provider authorization
    GetOAuthRedirect => "getOAuthRedirect", Get, "/oauth/redirect-uri", Session;
    StartOAuth => "startOAuth", Post, "/oauth/authorizations", Session;
    GetOAuthAuthorization => "getOAuthAuthorization", Get, "/oauth/authorizations/{authorizationId}", Session;
    OauthCallback => "oauthCallback", Get, "/oauth/callback", OauthCallback;
    // reading
    ListConversations => "listConversations", Get, "/conversations", Session;
    GetViewCounts => "getViewCounts", Get, "/conversations/counts", Session;
    GetConversation => "getConversation", Get, "/conversations/{conversationId}", Session;
    GetMessageBody => "getMessageBody", Get, "/messages/{messageId}/body", Session;
    GetMessageHeaders => "getMessageHeaders", Get, "/messages/{messageId}/headers", Session;
    GetAttachment => "getAttachment", Get, "/messages/{messageId}/attachments/{attachmentId}", Session;
    GetMessageSource => "getMessageSource", Get, "/messages/{messageId}/source", Session;
    Search => "search", Get, "/search", Session;
    // triage
    PerformAction => "performAction", Post, "/actions", Session;
    UndoAction => "undoAction", Post, "/actions/{operationId}/undo", Session;
    // composing
    ListDrafts => "listDrafts", Get, "/drafts", Session;
    CreateDraft => "createDraft", Post, "/drafts", Session;
    GetDraft => "getDraft", Get, "/drafts/{draftId}", Session;
    UpdateDraft => "updateDraft", Put, "/drafts/{draftId}", Session;
    DeleteDraft => "deleteDraft", Delete, "/drafts/{draftId}", Session;
    AddDraftAttachment => "addDraftAttachment", Post, "/drafts/{draftId}/attachments", Session;
    RemoveDraftAttachment => "removeDraftAttachment", Delete, "/drafts/{draftId}/attachments/{attachmentId}", Session;
    SuggestRecipients => "suggestRecipients", Get, "/recipients", Session;
    SendDraft => "sendDraft", Post, "/drafts/{draftId}/send", Session;
    ListOutbox => "listOutbox", Get, "/outbox", Session;
    CancelOutboxItem => "cancelOutboxItem", Post, "/outbox/{outboxId}/cancel", Session;
    ResolveOutboxItem => "resolveOutboxItem", Post, "/outbox/{outboxId}/resolve", Session;
    // app-only folders and routing rules (ADR 0025)
    ListFolders => "listFolders", Get, "/folders", Session;
    CreateFolder => "createFolder", Post, "/folders", Session;
    UpdateFolder => "updateFolder", Patch, "/folders/{folderId}", Session;
    DeleteFolder => "deleteFolder", Delete, "/folders/{folderId}", Session;
    CreateFolderRule => "createFolderRule", Post, "/folders/{folderId}/rules", Session;
    DeleteFolderRule => "deleteFolderRule", Delete, "/folders/{folderId}/rules/{ruleId}", Session;
    // local AI
    GetAiSettings => "getAiSettings", Get, "/ai/settings", Session;
    UpdateAiSettings => "updateAiSettings", Put, "/ai/settings", Session;
    ListAiModels => "listAiModels", Get, "/ai/models", Session;
    RunAiTask => "runAiTask", Post, "/ai/tasks", Session;
    CancelAiTask => "cancelAiTask", Post, "/ai/tasks/{taskId}/cancel", Session;
    // push notifications
    GetPushState => "getPushState", Get, "/push", Session;
    EnablePush => "enablePush", Post, "/push/key", Session;
    CreatePushSubscription => "createPushSubscription", Post, "/push/subscriptions", Session;
    DeletePushSubscription => "deletePushSubscription", Delete, "/push/subscriptions/{subscriptionId}", Session;
    TestPush => "testPush", Post, "/push/test", Session;
    UpdatePushPreferences => "updatePushPreferences", Patch, "/push/preferences", Session;
    // events
    Events => "events", Get, "/events", Session;
}

impl fmt::Display for RouteName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Look a route up by its `api.ts` name.
pub fn route(name: &str) -> Option<&'static Route> {
    ROUTES.iter().find(|r| r.name.as_str() == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_indexed_by_name() {
        for (i, r) in ROUTES.iter().enumerate() {
            assert_eq!(r.name as usize, i);
            assert_eq!(r.name.route(), r);
            assert_eq!(route(r.name.as_str()), Some(r));
        }
    }

    #[test]
    fn helpers() {
        let r = RouteName::RemoveDraftAttachment.route();
        assert_eq!(
            r.path_params().collect::<Vec<_>>(),
            ["draftId", "attachmentId"]
        );
        assert_eq!(
            r.full_path(),
            "/api/v1/drafts/{draftId}/attachments/{attachmentId}"
        );
        assert!(r.requires_csrf());
        assert!(RouteName::GetSession.route().requires_csrf());
        assert!(RouteName::Events.route().requires_csrf());
        assert!(!RouteName::Enroll.route().requires_csrf());
    }
}
