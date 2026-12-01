//! Gmail API provider adapter for Offtray, with bring-your-own-client OAuth.
//!
//! - [`GmailProviderFactory`]: the Gmail / Google Workspace preset, the OAuth
//!   flow ([`GmailOAuthFlow`]), account setup and adapter creation.
//! - [`GmailAdapter`]: `ProviderAdapter` with history-based pull sync,
//!   label mutations, server drafts and `messages.send`.
//!
//! Only Google's fixed endpoints are contacted (see [`endpoints`]); TLS goes
//! through `offtray-tls`; the bearer token is sent only to the Gmail API
//! host; redirects are never followed. The only scope requested is
//! `gmail.modify`, so the adapter cannot permanently delete mail.

mod adapter;
mod api;
pub mod config;
mod cursor;
pub mod endpoints;
mod errors;
mod factory;
mod http;
mod labels;
mod message;
mod mutations;
pub mod oauth;
mod pacer;
mod send;
mod sync;
mod tokens;

pub use adapter::{GmailAdapter, gmail_capabilities};
pub use config::{
    FULL_MAIL_SCOPE, GMAIL_MODIFY_SCOPE, GmailAuthorization, GmailConfig, GmailCredentials,
    QuotaOptions, REQUESTED_SCOPES, RuntimeOptions, Timeouts,
};
pub use endpoints::GoogleEndpoints;
pub use factory::{GMAIL_PRESET_ID, GmailProviderFactory, gmail_preset};
pub use oauth::{GmailOAuthFlow, RedirectKind, check_redirect_uri, pkce_challenge};
