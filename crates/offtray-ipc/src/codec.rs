//! NDJSON framing and message decoding.
//!
//! One message per line, UTF-8 JSON, `\n` terminated (a trailing `\r` is
//! tolerated). Lines longer than [`MAX_LINE_BYTES`] are dropped without
//! buffering them, so a misbehaving peer can neither exhaust memory nor
//! desynchronise the framing. A well-formed message whose `type` is not known
//! to this version decodes to [`Decoded::Unknown`] so both sides can ignore
//! and count it instead of treating it as an error.

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::types::{ServerToShell, ShellToServer, WebToShell};

/// Hard cap on one line, excluding the terminator. The largest valid message
/// is a `secret.set` (or `secret.result`) carrying a 65 536-unit value, which
/// JSON-escapes to at most ~384 KiB.
pub const MAX_LINE_BYTES: usize = 512 * 1024;

/// Longest unknown `type` name kept for counting/logging.
pub const MAX_UNKNOWN_TYPE_LEN: usize = 64;

/// A message family with a closed set of `type` tags.
pub trait ProtocolMessage: Serialize + DeserializeOwned {
    /// The `type` values this version understands.
    const KNOWN_TYPES: &'static [&'static str];
}

impl ProtocolMessage for ShellToServer {
    const KNOWN_TYPES: &'static [&'static str] = &["init", "secret.result", "shutdown"];
}

impl ProtocolMessage for ServerToShell {
    const KNOWN_TYPES: &'static [&'static str] = &[
        "ready",
        "fatal",
        "secret.get",
        "secret.set",
        "secret.delete",
        "activity",
        "badge",
        "notify",
    ];
}

impl ProtocolMessage for WebToShell {
    const KNOWN_TYPES: &'static [&'static str] = &[
        "open_external",
        "ui_ready",
        "show_host_settings",
        "remote_images",
    ];
}

/// Result of decoding one well-formed line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded<T> {
    /// A known, fully validated message.
    Message(T),
    /// A JSON object with a string `type` this version does not know.
    Unknown(UnknownType),
}

/// The (sanitised, bounded) name of an unknown message type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownType(String);

impl UnknownType {
    fn from_raw(raw: &str) -> Self {
        let cleaned = raw
            .chars()
            .take(MAX_UNKNOWN_TYPE_LEN)
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/') {
                    c
                } else {
                    '?'
                }
            })
            .collect();
        Self(cleaned)
    }

    /// Printable ASCII, at most [`MAX_UNKNOWN_TYPE_LEN`] characters.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a line could not be decoded. Deliberately carries no message content:
/// lines can contain secrets and these errors are logged and counted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("line exceeds {MAX_LINE_BYTES} bytes")]
    Oversized,
    #[error("stream ended in the middle of a line")]
    Truncated,
    #[error("line is not valid UTF-8")]
    NotUtf8,
    #[error("line is not valid JSON")]
    NotJson,
    #[error("message is not a JSON object")]
    NotAnObject,
    #[error("message has no string `type`")]
    MissingType,
    #[error("`{message_type}` message has a missing or invalid field")]
    Invalid { message_type: &'static str },
}

impl DecodeError {
    /// Stable short name for counters.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Oversized => "oversized",
            Self::Truncated => "truncated",
            Self::NotUtf8 => "not_utf8",
            Self::NotJson => "not_json",
            Self::NotAnObject => "not_an_object",
            Self::MissingType => "missing_type",
            Self::Invalid { .. } => "invalid",
        }
    }
}

/// Decodes one line (without or with its `\n`/`\r\n` terminator).
pub fn decode_line<T: ProtocolMessage>(line: &[u8]) -> Result<Decoded<T>, DecodeError> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.len() > MAX_LINE_BYTES {
        return Err(DecodeError::Oversized);
    }
    let text = std::str::from_utf8(line).map_err(|_| DecodeError::NotUtf8)?;
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| DecodeError::NotJson)?;
    let serde_json::Value::Object(map) = &value else {
        return Err(DecodeError::NotAnObject);
    };
    let Some(serde_json::Value::String(type_name)) = map.get("type") else {
        return Err(DecodeError::MissingType);
    };
    let Some(known) = T::KNOWN_TYPES.iter().find(|k| **k == type_name.as_str()) else {
        return Ok(Decoded::Unknown(UnknownType::from_raw(type_name)));
    };
    serde_json::from_value::<T>(value)
        .map(Decoded::Message)
        .map_err(|_| DecodeError::Invalid {
            message_type: known,
        })
}

/// The `id` of a line that is a JSON object with a safe-integer `id`, even
/// when the rest of the message is invalid. Lets the shell answer an invalid
/// `secret.*` request with `ok: false` instead of leaving it unanswered.
pub fn request_id_of(line: &[u8]) -> Option<crate::types::RequestId> {
    #[derive(serde::Deserialize)]
    struct IdOnly {
        id: crate::types::RequestId,
    }
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    serde_json::from_slice::<IdOnly>(line).ok().map(|v| v.id)
}

/// Error while encoding a message.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("message could not be serialized")]
    Serialize,
    #[error("encoded message exceeds {MAX_LINE_BYTES} bytes")]
    Oversized,
}

/// Encodes one message as a single line including the trailing `\n`. JSON
/// escaping guarantees the payload itself never contains a raw newline.
pub fn encode_line<T: Serialize>(message: &T) -> Result<Vec<u8>, EncodeError> {
    let mut out = serde_json::to_vec(message).map_err(|_| EncodeError::Serialize)?;
    if out.len() > MAX_LINE_BYTES {
        zeroize::Zeroize::zeroize(&mut out);
        return Err(EncodeError::Oversized);
    }
    out.push(b'\n');
    Ok(out)
}

/// One framing result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A complete, non-empty line without its terminator.
    Line(Vec<u8>),
    /// A line exceeded the cap and was dropped (reported once per line).
    Oversized,
    /// The stream ended in the middle of a line; the partial line is dropped.
    TruncatedAtEof,
}

/// Incremental line splitter with a hard cap. Feed it bytes as they arrive.
#[derive(Debug)]
pub struct LineFramer {
    max_line: usize,
    buffer: Vec<u8>,
    discarding: bool,
}

impl Default for LineFramer {
    fn default() -> Self {
        Self::new(MAX_LINE_BYTES)
    }
}

impl LineFramer {
    /// `max_line` is clamped to at least 1.
    pub fn new(max_line: usize) -> Self {
        Self {
            max_line: max_line.max(1),
            buffer: Vec::new(),
            discarding: false,
        }
    }

    /// Feeds bytes and appends completed frames to `out`.
    pub fn push(&mut self, mut data: &[u8], out: &mut Vec<Frame>) {
        while !data.is_empty() {
            if let Some(pos) = data.iter().position(|b| *b == b'\n') {
                let chunk = &data[..pos];
                data = &data[pos + 1..];
                if self.discarding {
                    self.discarding = false;
                    self.clear();
                    continue;
                }
                // A trailing `\r` does not count towards the cap.
                let effective = chunk.strip_suffix(b"\r").unwrap_or(chunk);
                let cr_in_buffer = effective.is_empty() && self.buffer.last() == Some(&b'\r');
                let len = self.buffer.len() + effective.len() - usize::from(cr_in_buffer);
                if len > self.max_line {
                    self.clear();
                    out.push(Frame::Oversized);
                    continue;
                }
                self.buffer.extend_from_slice(chunk);
                if self.buffer.last() == Some(&b'\r') {
                    self.buffer.pop();
                }
                if !self.buffer.is_empty() {
                    out.push(Frame::Line(std::mem::take(&mut self.buffer)));
                }
                self.buffer.clear();
            } else {
                if !self.discarding {
                    // Allow one extra byte for a `\r` that may precede the newline.
                    if self.buffer.len() + data.len() > self.max_line + 1 {
                        self.clear();
                        self.discarding = true;
                        out.push(Frame::Oversized);
                    } else {
                        self.buffer.extend_from_slice(data);
                    }
                }
                data = &[];
            }
        }
    }

    /// Call at end of stream.
    pub fn finish(&mut self, out: &mut Vec<Frame>) {
        let partial = !self.discarding && !self.buffer.is_empty() && self.buffer != b"\r";
        self.clear();
        self.discarding = false;
        if partial {
            out.push(Frame::TruncatedAtEof);
        }
    }

    fn clear(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.buffer);
        self.buffer = Vec::new();
    }
}
