//! Offtray's sync and mutation engine.
//!
//! [`api::MailEngine`] is the boundary the HTTP server codes against. Plain
//! reads (conversation lists, mailboxes, counts, drafts, preferences, device
//! sessions) go straight to `offtray-storage`; everything that involves
//! providers, parsing, queues or schedulers goes through the engine.

pub mod api;

pub use api::{AttachmentContent, DraftAttachmentUpload, EngineError, EngineStatus, MailEngine};
