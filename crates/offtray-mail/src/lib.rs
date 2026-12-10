//! Offtray's mail semantics: the pure, storage-free, I/O-free core of mail
//! handling.
//!
//! Every message, header, link, image and attachment handled here is hostile
//! input (see "Mail content is hostile" in `docs/architecture/ARCHITECTURE.md`).
//! Nothing in this crate performs I/O, reads the clock or draws randomness:
//! time and randomness are injected.
//!
//! # Modules
//!
//! - [`mime`] parses messages ([`mime::parse_message`]) and handles
//!   filenames, attachment classification, Message-IDs, HTML-to-text and
//!   snippets.
//! - [`sanitize`] makes mail HTML safe for the reader frame
//!   ([`sanitize::sanitize_email_html`]), sanitizes the owner's rich text
//!   ([`sanitize::sanitize_compose_html`]) and quotes for replies
//!   ([`sanitize::quote_for_reply`]).
//! - [`threading`] assigns conversations from headers.
//! - [`search`] parses search queries.
//! - [`time`] computes snooze presets, custom times, missed wakes and the
//!   scheduled-send policy.
//! - [`compose`] validates addresses, builds MIME messages
//!   ([`compose::build_mime_message`]) and reply drafts
//!   ([`compose::build_reply_draft`]) and computes compose warnings.
//! - [`retry`] decides retry delays.
//! - [`folders`] detects a message's topic from its headers and normalizes
//!   routing-rule values for app-only folders (ADR 0025).
//!
//! Error messages never contain mail content, addresses, subjects or
//! filenames.

pub mod compose;
pub mod folders;
mod html;
pub mod mime;
pub mod retry;
pub mod sanitize;
pub mod search;
pub mod text;
pub mod threading;
pub mod time;

pub use html::quote::{QUOTE_ATTR, is_attribution_line, strip_quoted_text};
