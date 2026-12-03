//! Microsoft Graph provider adapter for Offtray (Outlook.com, Hotmail, Live
//! and Microsoft 365), with bring-your-own public-client OAuth.
//!
//! - [`GraphProviderFactory`]: the Outlook.com / Microsoft 365 preset, the
//!   OAuth flow ([`GraphOAuthFlow`]: authorization code with PKCE, no client
//!   secret), account setup and adapter creation.
//! - [`GraphAdapter`]: `ProviderAdapter` with per-folder delta sync, folder
//!   moves (trash is a move to Deleted Items, never a permanent delete),
//!   MIME drafts and `sendMail`.
//!
//! Only Microsoft's fixed endpoints are contacted (see [`endpoints`]); TLS
//! goes through `offtray-tls`; the bearer token is sent only to the Graph
//! host; redirects are never followed; `@odata.nextLink` and
//! `@odata.deltaLink` are followed only after their origin was checked.

mod adapter;
mod api;
pub mod config;
mod cursor;
pub mod endpoints;
mod errors;
mod factory;
mod folders;
mod http;
mod message;
mod mutations;
pub mod oauth;
mod pacer;
mod send;
mod sync;
mod tokens;

pub use adapter::{GraphAdapter, graph_capabilities};
pub use config::{
    DEFAULT_TENANT, GraphAuthorization, GraphConfig, GraphCredentials, MAIL_READ_WRITE_SCOPE,
    MAIL_SEND_SCOPE, OFFLINE_ACCESS_SCOPE, QuotaOptions, REQUESTED_SCOPES, RuntimeOptions,
    Timeouts, USER_READ_SCOPE,
};
pub use endpoints::MicrosoftEndpoints;
pub use factory::{GraphProviderFactory, MICROSOFT_PRESET_ID, microsoft_preset};
pub use oauth::{
    GraphOAuthFlow, RedirectKind, check_redirect_uri, pkce_challenge, registered_redirect_uri,
};
