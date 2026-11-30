//! Rust side of the desktop app <-> `offtray-server` stdio protocol.
//!
//! The source of truth is `packages/contracts/src/desktop-ipc.ts`; this crate
//! mirrors it exactly (same `type` tags, camelCase fields, same bounds, string
//! lengths counted in UTF-16 code units like zod) and adds one field the
//! contract does not have yet: `init.blobKey` (see the README).
//!
//! Transport: newline-delimited JSON over the server's stdin (shell ->
//! server) and stdout (server -> shell). stderr carries logs only. Secrets
//! travel only over this pipe, never in argv or the environment. When stdin
//! reaches EOF the server shuts down.
//!
//! - [`types`]: the messages and validated value types.
//! - [`codec`]: [`LineFramer`], [`decode_line`], [`encode_line`].
//! - `io` (feature `tokio`): [`NdjsonReader`] / [`NdjsonWriter`].

pub mod codec;
#[cfg(feature = "tokio")]
pub mod io;
pub mod types;

pub use codec::{
    DecodeError, Decoded, EncodeError, Frame, LineFramer, MAX_LINE_BYTES, ProtocolMessage,
    UnknownType, decode_line, encode_line, request_id_of,
};
#[cfg(feature = "tokio")]
pub use io::{NdjsonReader, NdjsonWriter, WriteError};
pub use types::*;
