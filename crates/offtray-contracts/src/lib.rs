//! Offtray's HTTP contract and provider adapter traits, in Rust.
//!
//! # The mirror rule
//!
//! `packages/contracts` (TypeScript, Zod) is the **source of truth** for the
//! HTTP contract. This crate is a hand-written mirror of it, **proven
//! compatible by tests**: every golden example in
//! `packages/contracts/examples.json` (produced and validated by the Zod
//! schemas) must deserialize into the Rust type and re-serialize to the same
//! JSON, Rust-serialized values must validate against the JSON Schemas in
//! `packages/contracts/openapi.json`, and [`routes::ROUTES`] must equal the
//! operations of that document. Change the TypeScript first, regenerate
//! (`pnpm --filter @offtray/contracts openapi`), then follow here until the
//! tests pass. Never invent fields on the Rust side.
//!
//! # Wire conventions
//!
//! - Field names are camelCase; enum strings and tags are exactly those of
//!   the Zod schemas.
//! - Zod `.nullable()` is `Option<T>` that is always serialized (`null`) and
//!   whose key is required on input; `.optional()` is `Option<T>` that is
//!   omitted when `None` and rejects `null` on input; `.default(x)` fills `x`
//!   on input and is always serialized. See [`wire`].
//! - Every wire type rejects unknown fields.
//! - Identifiers ([`ids`]) and timestamps ([`Instant`]) are validated while
//!   deserializing. All other bounds (lengths, sizes, ranges, cross-field
//!   rules) are checked by [`Validate::validate`], which the server must call
//!   on every request value; see [`validate`].
//!
//! # Modules
//!
//! - [`ids`]: identifier newtypes, [`Cursor`], [`Instant`].
//! - [`errors`]: [`ApiError`], [`ApiErrorCode`] (with its HTTP status), [`ErrorCategory`].
//! - [`capabilities`], [`domain`], [`api`], [`events`], [`search`], [`push`]: wire types.
//! - [`ai`]: the optional local AI features.
//! - [`folders`]: app-only folders and routing rules (ADR 0025).
//! - [`routes`]: the route table and header/cookie constants.
//! - [`provider`]: the provider adapter and factory traits.
//! - [`validate`]: the [`Validate`] trait and [`parse_json`].

/// Implements [`Validate`] with no checks for types without bounds.
macro_rules! no_bounds {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl $crate::validate::Validate for $ty {
                fn validate_into(&self, _: &mut $crate::validate::Validator) {}
            }
        )+
    };
}
pub(crate) use no_bounds;

pub mod ai;
pub mod api;
pub mod capabilities;
pub mod domain;
pub mod errors;
pub mod events;
pub mod folders;
pub mod ids;
pub mod microsoft;
pub mod provider;
pub mod push;
pub mod routes;
pub mod search;
pub mod validate;
pub mod wire;

pub use errors::{ApiError, ApiErrorBody, ApiErrorCode, ErrorCategory, ErrorDetail};
pub use ids::{
    AccountId, AttachmentId, ConversationId, Cursor, DraftId, FolderId, FolderRuleId, IdentityId,
    Instant, InstantError, InvalidId, MailboxId, MessageId, OperationId, OutboxId, SessionId,
};
pub use routes::{
    API_PREFIX, CSRF_HEADER, Method, ROUTES, Route, RouteAuth, RouteName, SESSION_COOKIE,
    SESSION_COOKIE_SECURE,
};
pub use validate::{Validate, ValidationErrors, Validator, parse_json};
