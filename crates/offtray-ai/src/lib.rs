//! Optional local AI for Offtray: thread summaries, action items, label
//! suggestions and reply drafts from a model the owner runs on the same
//! machine (an Ollama-compatible server on loopback).
//!
//! # Security model
//!
//! Mail is hostile, and a language model cannot be relied on to tell data
//! from instructions. So this crate assumes the model **will** be talked
//! into anything by the mail it reads, and makes that harmless:
//!
//! - **No capabilities.** The model is asked for one JSON object and gets
//!   no tools. Nothing here can send, move, delete, label, mark, snooze,
//!   fetch a URL or read a file: the crate does not depend on the engine or
//!   storage, and its only I/O is the request to the configured endpoint.
//!   Results are suggestions the owner applies with ordinary actions.
//! - **Loopback only** ([`endpoint`]): checked on save, before every
//!   connection and on the connected socket. No redirects, no resolver.
//! - **Mail as data** ([`prompt`]): fixed system rules, mail between
//!   nonce-bearing markers, hidden characters removed, sizes bounded.
//! - **Strict output** ([`output`]): exact JSON shapes, bounded lengths,
//!   labels and folders only from the allowed set, tool calls refused, plain
//!   text only.
//! - **Bounded** ([`service`]): one inference at a time, a small queue,
//!   timeouts, cancellation, response size caps, short `keep_alive`.
//! - **Private**: nothing is persisted, and prompts, outputs and mail are
//!   never logged.
//!
//! # Public API
//!
//! - [`AiService`]: `check_settings`, `list_models`, `run`, `cancel`.
//! - [`OllamaClient`] (the real [`Backend`]) and [`MockBackend`].
//! - [`LoopbackEndpoint`], [`ConversationInput`], [`MailMessage`],
//!   [`LabelChoice`], [`FolderChoice`], [`Choices`], [`body_text`], [`sanitized_body_text`],
//!   [`AiError`].

pub mod client;
pub mod endpoint;
pub mod error;
#[cfg(feature = "test-server")]
pub mod fake;
pub mod mock;
pub mod output;
pub mod prompt;
pub mod service;
pub mod text;

pub use client::{
    Backend, ChatReply, ChatRequest, ClientConfig, OllamaClient, is_valid_model_name,
};
pub use endpoint::{EndpointError, LoopbackEndpoint};
pub use error::AiError;
pub use mock::{MockBackend, MockReply};
pub use prompt::{
    Choices, ConversationInput, FolderChoice, LabelChoice, MailMessage, PromptLimits, body_text,
    sanitized_body_text,
};
pub use service::{AiService, DEFAULT_QUEUE, NonceSource, TaskInput};
