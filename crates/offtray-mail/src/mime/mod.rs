//! MIME parsing on top of `mail-parser`, with limits, typed errors and
//! normalization of every hostile header.

use std::borrow::Cow;
use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

use mail_parser::{
    AddressList, HeaderForm, HeaderName, Message, MessageParser, MessagePart, PartFlags, PartKind,
    PartRole,
};
use offtray_contracts::Instant;
use offtray_contracts::domain::{AttachmentPreview, EmailAddress};

use crate::text::{
    clean_display_text, has_control, is_control, replace_nul, truncate_bytes, truncate_chars,
};

pub mod classify;
pub mod filename;
pub mod message_id;
mod provider;
pub mod text;

pub use classify::{
    InertImageType, classify_attachment, declared_inert_image_type, normalize_mime_type,
    sniff_inert_image_type,
};
pub use filename::{
    DEFAULT_FILENAME_MAX_BYTES, fallback_filename, sanitize_filename, sanitize_filename_with,
};
pub use message_id::{
    MAX_MESSAGE_ID_LENGTH, bound_references, normalize_message_id, parse_message_id_list,
    parse_message_id_list_bounded,
};
pub use provider::{
    ProviderMessageEnvelope, extract_provider_headers, extract_provider_message,
    provider_headers_from_parsed,
};
pub use text::{HtmlToTextOptions, html_to_text, make_snippet};

/// Limits applied by [`parse_message`]. Exceeding a structural limit is a
/// [`MailParseError`]; body, attachment and address limits truncate and set
/// the matching [`Truncation`] flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MimeLimits {
    /// Raw message size in bytes ([`MailParseError::TooLarge`]).
    pub max_raw_bytes: usize,
    /// Nested multipart and `message/rfc822` containers below the root
    /// message ([`MailParseError::NestingTooDeep`]).
    pub max_nesting_depth: usize,
    /// MIME parts including those of nested messages
    /// ([`MailParseError::TooManyParts`]).
    pub max_parts: usize,
    /// Header bytes across all parts ([`MailParseError::HeadersTooLarge`]);
    /// also caps `raw_headers`.
    pub max_header_bytes: usize,
    /// Levels of base64/quoted-printable encoded `message/rfc822` parts that
    /// are decoded and parsed; deeper ones stay opaque attachments.
    pub max_encoded_nesting: usize,
    /// Attachments returned; more are dropped (`truncated.attachments`).
    pub max_attachments: usize,
    /// Plain-text body length in characters (`truncated.text`).
    pub max_text_chars: usize,
    /// Original HTML body length in characters (`truncated.html`).
    pub max_html_chars: usize,
    /// Addresses kept per address field (`truncated.addresses`).
    pub max_addresses_per_field: usize,
    /// References kept: the root plus the most recent ancestors.
    pub max_references: usize,
    /// Wall-clock budget, checked between parsing phases
    /// ([`MailParseError::TimeBudgetExceeded`]).
    pub time_budget: Duration,
}

impl Default for MimeLimits {
    fn default() -> Self {
        Self {
            max_raw_bytes: 64 * 1024 * 1024,
            max_nesting_depth: 32,
            max_parts: 1_000,
            max_header_bytes: 1024 * 1024,
            max_encoded_nesting: 3,
            max_attachments: 250,
            max_text_chars: 2_000_000,
            max_html_chars: 4_000_000,
            max_addresses_per_field: 1_000,
            max_references: 100,
            time_budget: Duration::from_secs(15),
        }
    }
}

/// Why a message could not be parsed. The messages are safe to log: they
/// never contain message content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum MailParseError {
    #[error("raw message exceeds the size limit")]
    TooLarge,
    #[error("MIME nesting exceeds the limit")]
    NestingTooDeep,
    #[error("MIME part count exceeds the limit")]
    TooManyParts,
    #[error("header size exceeds the limit")]
    HeadersTooLarge,
    #[error("message parsing exceeded its time budget")]
    TimeBudgetExceeded,
    #[error("message could not be parsed")]
    Malformed,
}

impl MailParseError {
    /// Stable machine-readable code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::NestingTooDeep => "nesting_too_deep",
            Self::TooManyParts => "too_many_parts",
            Self::HeadersTooLarge => "headers_too_large",
            Self::TimeBudgetExceeded => "time_budget_exceeded",
            Self::Malformed => "malformed",
        }
    }
}

/// Decoded, normalized header values of the root message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedHeaders {
    /// Every From mailbox (several From fields are all kept: the UI must not
    /// silently pick the friendlier one).
    pub from: Vec<EmailAddress>,
    pub sender: Option<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
    /// Decoded subject, controls replaced by spaces, whitespace collapsed, at
    /// most 2,000 characters. Empty when absent.
    pub subject: String,
    /// `Date` when it parses to a plausible instant (years 1900-3000).
    pub date: Option<Instant>,
    /// First valid Message-ID, `<left@right>`.
    pub message_id: Option<String>,
    /// True when several Message-ID fields with different values were present.
    pub message_id_conflict: bool,
    pub in_reply_to: Option<String>,
    /// Valid msg-ids, de-duplicated, without the own id, bounded to the root
    /// plus the most recent ancestors.
    pub references: Vec<String>,
    /// Delivered-To values, one per hop, in header order.
    pub delivered_to: Vec<String>,
    pub x_original_to: Vec<String>,
    pub envelope_to: Vec<String>,
}

/// One attachment (or inline part) of the root message.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedAttachment<'a> {
    /// `p<id>`: the parser's part number. Stable for the same raw bytes and
    /// library version; persist the content rather than re-deriving it with
    /// another parser version.
    pub part_ref: String,
    /// Safe display and download name.
    pub filename: String,
    /// Decoded name as sent (RFC 2047/2231 decoded), at most 1,024
    /// characters. Untrusted; never use it as a path.
    pub original_filename: Option<String>,
    /// Normalized declared media type (`application/octet-stream` when invalid).
    pub mime_type: String,
    pub size_bytes: u64,
    /// Content-ID without angle brackets, when syntactically sane.
    pub content_id: Option<String>,
    /// `Content-Disposition: inline`, or a `cid:` target in `multipart/related`.
    pub inline: bool,
    pub preview: AttachmentPreview,
    /// Transfer-decoded bytes. Borrowed from the raw message when the part
    /// needed no decoding.
    pub content: Cow<'a, [u8]>,
}

impl fmt::Debug for ParsedAttachment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedAttachment")
            .field("part_ref", &self.part_ref)
            .field("mime_type", &self.mime_type)
            .field("size_bytes", &self.size_bytes)
            .field("inline", &self.inline)
            .field("preview", &self.preview)
            .finish_non_exhaustive()
    }
}

/// Which limits cut content.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Truncation {
    pub text: bool,
    pub html: bool,
    pub attachments: bool,
    pub raw_headers: bool,
    pub addresses: bool,
}

/// A parsed message. `html` is the ORIGINAL, unsanitized HTML: never render
/// it without [`crate::sanitize::sanitize_email_html`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMessage<'a> {
    pub headers: ParsedHeaders,
    /// Top-level header block as text (lossy UTF-8, NUL replaced), for the
    /// "raw headers" view. Untrusted; display escaped.
    pub raw_headers: String,
    /// Best plain-text body: the text parts, or text derived from the HTML.
    pub text: Option<String>,
    /// True when `text` was derived from the HTML body.
    pub text_from_html: bool,
    /// Original, unsanitized HTML body.
    pub html: Option<String>,
    pub attachments: Vec<ParsedAttachment<'a>>,
    pub size_bytes: usize,
    pub truncated: Truncation,
}

const DEFAULT_LIMITS: MimeLimits = MimeLimits {
    max_raw_bytes: 64 * 1024 * 1024,
    max_nesting_depth: 32,
    max_parts: 1_000,
    max_header_bytes: 1024 * 1024,
    max_encoded_nesting: 3,
    max_attachments: 250,
    max_text_chars: 2_000_000,
    max_html_chars: 4_000_000,
    max_addresses_per_field: 1_000,
    max_references: 100,
    time_budget: Duration::from_secs(15),
};

fn build_parser(limits: &MimeLimits) -> MessageParser {
    MessageParser::new()
        // Message-IDs keep their angle brackets: normalized by us.
        .header(HeaderName::MessageId, HeaderForm::Raw)
        .header(HeaderName::InReplyTo, HeaderForm::Raw)
        .header(HeaderName::References, HeaderForm::Raw)
        .header(HeaderName::DeliveredTo, HeaderForm::Addresses)
        .header("X-Original-To", HeaderForm::Addresses)
        .header("Envelope-To", HeaderForm::Addresses)
        // The root message is a container too.
        .max_depth(limits.max_nesting_depth.saturating_add(1).max(2))
        .max_parts(limits.max_parts.max(1))
        .max_encoded_nesting(limits.max_encoded_nesting)
}

/// Built once; used whenever the structural limits are the defaults.
static DEFAULT_PARSER: LazyLock<MessageParser> = LazyLock::new(|| build_parser(&DEFAULT_LIMITS));

fn parser_for(limits: &MimeLimits) -> Cow<'static, MessageParser> {
    if limits.max_nesting_depth == DEFAULT_LIMITS.max_nesting_depth
        && limits.max_parts == DEFAULT_LIMITS.max_parts
        && limits.max_encoded_nesting == DEFAULT_LIMITS.max_encoded_nesting
    {
        Cow::Borrowed(&*DEFAULT_PARSER)
    } else {
        Cow::Owned(build_parser(limits))
    }
}

/// Parses a raw RFC 5322 message with the default monotonic clock for the
/// time budget. See [`parse_message_with_clock`].
pub fn parse_message<'a>(
    raw: &'a [u8],
    limits: &MimeLimits,
) -> Result<ParsedMessage<'a>, MailParseError> {
    let started = std::time::Instant::now();
    let mut elapsed = move || started.elapsed();
    parse_message_with_clock(raw, limits, &mut elapsed)
}

/// Parses a raw RFC 5322 message. Fails only with a [`MailParseError`]: raw
/// size, nesting depth, part count and header size limits, an exceeded time
/// budget, or input that is not a message at all. Body, attachment and
/// address limits truncate and set the matching flag. `elapsed` reports the
/// time spent so far; it is read between phases (the parser itself has no
/// cancellation hook, its work is bounded by the structural limits).
pub fn parse_message_with_clock<'a>(
    raw: &'a [u8],
    limits: &MimeLimits,
    elapsed: &mut dyn FnMut() -> Duration,
) -> Result<ParsedMessage<'a>, MailParseError> {
    if raw.len() > limits.max_raw_bytes {
        return Err(MailParseError::TooLarge);
    }
    let parser = parser_for(limits);
    let message = parser.parse(raw).ok_or(MailParseError::Malformed)?;
    check_structure(&message, limits)?;
    check_budget(elapsed, limits)?;

    let mut truncated = Truncation::default();
    let headers = headers_of(&message, limits, &mut truncated);
    let (raw_headers, headers_cut) = raw_header_text(&message, limits.max_header_bytes);
    truncated.raw_headers = headers_cut;

    let (html, html_cut) = body_of(&message, true, limits.max_html_chars);
    truncated.html = html_cut;
    let (mut text, text_cut) = body_of(&message, false, limits.max_text_chars);
    truncated.text = text_cut;
    let mut text_from_html = false;
    check_budget(elapsed, limits)?;
    if text.as_deref().is_none_or(|t| t.trim().is_empty())
        && let Some(html) = html.as_deref()
    {
        // Bounded: the HTML parser caps attributes per tag, nesting and
        // elements before it builds anything (see `crate::html`).
        let derived = html_to_text(
            html,
            HtmlToTextOptions {
                max_chars: limits.max_text_chars,
                ..HtmlToTextOptions::default()
            },
        );
        text = Some(derived);
        text_from_html = true;
    }
    let text = text.map(|t| replace_nul(normalize_newlines(t)));
    check_budget(elapsed, limits)?;

    let (attachments, attachments_cut) = attachments_of(raw, &message, limits.max_attachments);
    truncated.attachments = attachments_cut;
    check_budget(elapsed, limits)?;

    Ok(ParsedMessage {
        headers,
        raw_headers,
        text,
        text_from_html,
        html,
        attachments,
        size_bytes: raw.len(),
        truncated,
    })
}

fn check_budget(
    elapsed: &mut dyn FnMut() -> Duration,
    limits: &MimeLimits,
) -> Result<(), MailParseError> {
    if elapsed() > limits.time_budget {
        Err(MailParseError::TimeBudgetExceeded)
    } else {
        Ok(())
    }
}

fn check_structure(message: &Message<'_>, limits: &MimeLimits) -> Result<(), MailParseError> {
    let mut header_bytes = 0usize;
    let mut limit_reached = false;
    for part in message.parts() {
        header_bytes = header_bytes.saturating_add(part.raw_headers().len());
        if part.flags().contains(PartFlags::LIMIT_REACHED) {
            limit_reached = true;
        }
    }
    if limit_reached {
        return Err(if message.parts().len() >= limits.max_parts.max(1) {
            MailParseError::TooManyParts
        } else {
            MailParseError::NestingTooDeep
        });
    }
    if header_bytes > limits.max_header_bytes {
        return Err(MailParseError::HeadersTooLarge);
    }
    Ok(())
}

/// CRLF and lone CR become LF.
fn normalize_newlines(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/* -------------------------------------------------------------- headers */

fn clean_address(address: &str) -> Option<String> {
    let cleaned: String = address
        .chars()
        .filter(|&c| !is_control(c) && !c.is_whitespace())
        .collect();
    (!cleaned.is_empty() && cleaned.chars().count() <= 320).then_some(cleaned)
}

/// Mailboxes of every list (groups flattened), entries without an address
/// dropped, at most `max`.
fn collect_addresses<'m>(
    lists: impl Iterator<Item = AddressList<'m>>,
    max: usize,
    truncated: &mut bool,
) -> Vec<EmailAddress> {
    let mut out = Vec::new();
    for list in lists {
        for mailbox in list.mailboxes() {
            let Some(address) = mailbox.address().and_then(clean_address) else {
                continue;
            };
            if out.len() >= max {
                *truncated = true;
                return out;
            }
            let name = mailbox
                .name()
                .map(|n| clean_display_text(n, 998))
                .filter(|n| !n.is_empty());
            out.push(EmailAddress { name, address });
        }
    }
    out
}

fn raw_values<'m>(message: &'m Message<'_>, name: HeaderName<'static>) -> Vec<Cow<'m, str>> {
    message
        .headers()
        .all(name)
        .map(|h| String::from_utf8_lossy(h.raw_value()))
        .collect()
}

/// Subject cleanup: controls become spaces, whitespace collapses, at most
/// 2,000 characters.
pub(crate) fn clean_subject(subject: &str) -> String {
    clean_display_text(truncate_chars(subject, 20_000), 2_000)
}

/// Years accepted from a Date header (mail-parser's validity range).
fn plausible_date(date: &mail_parser::DateTime) -> Option<Instant> {
    if !date.is_valid() {
        return None;
    }
    let millis = date.to_timestamp().checked_mul(1000)?;
    Instant::from_millis(millis).ok()
}

pub(crate) fn headers_of(
    message: &Message<'_>,
    limits: &MimeLimits,
    truncation: &mut Truncation,
) -> ParsedHeaders {
    let max = limits.max_addresses_per_field;
    let mut cut = false;
    let headers = message.headers();
    let from = collect_addresses(message.all_from(), max, &mut cut);
    let sender = collect_addresses(
        headers
            .all(HeaderName::Sender)
            .filter_map(|h| h.value().as_address()),
        1,
        &mut false,
    )
    .into_iter()
    .next();
    let to = collect_addresses(message.all_to(), max, &mut cut);
    let cc = collect_addresses(message.all_cc(), max, &mut cut);
    let bcc = collect_addresses(message.all_bcc(), max, &mut cut);
    let reply_to = collect_addresses(
        headers
            .all(HeaderName::ReplyTo)
            .filter_map(|h| h.value().as_address()),
        max,
        &mut cut,
    );
    let plain = |name: HeaderName<'static>, cut: &mut bool| -> Vec<String> {
        collect_addresses(
            headers.all(name).filter_map(|h| h.value().as_address()),
            max,
            cut,
        )
        .into_iter()
        .map(|a| a.address)
        .collect()
    };
    let delivered_to = plain(HeaderName::DeliveredTo, &mut cut);
    let x_original_to = plain(HeaderName::from("X-Original-To"), &mut cut);
    let envelope_to = plain(HeaderName::from("Envelope-To"), &mut cut);
    truncation.addresses = cut;

    let ids: Vec<String> = raw_values(message, HeaderName::MessageId)
        .iter()
        .filter_map(|v| normalize_message_id(v))
        .collect();
    let message_id = ids.first().cloned();
    let message_id_conflict = ids.iter().any(|id| Some(id) != message_id.as_ref());
    let references_raw = raw_values(message, HeaderName::References).join(" ");
    let references: Vec<String> = parse_message_id_list(&references_raw)
        .into_iter()
        .filter(|id| Some(id) != message_id.as_ref())
        .collect();
    let references = bound_references(&references, limits.max_references);
    let in_reply_to = raw_values(message, HeaderName::InReplyTo)
        .first()
        .and_then(|v| {
            parse_message_id_list(v)
                .into_iter()
                .find(|id| Some(id) != message_id.as_ref())
        });

    let subject = clean_subject(message.subject().unwrap_or(""));
    let date = message.date().as_ref().and_then(plausible_date);

    ParsedHeaders {
        from,
        sender,
        to,
        cc,
        bcc,
        reply_to,
        subject,
        date,
        message_id,
        message_id_conflict,
        in_reply_to,
        references,
        delivered_to,
        x_original_to,
        envelope_to,
    }
}

fn raw_header_text(message: &Message<'_>, max_bytes: usize) -> (String, bool) {
    let block = message.root_part().raw_headers();
    let cut = block.len() > max_bytes;
    let block = &block[..block.len().min(max_bytes)];
    let text = String::from_utf8_lossy(block);
    let text = text.trim_end_matches(['\r', '\n']);
    let text = if cut {
        // Do not end inside a multi-byte sequence turned into U+FFFD.
        truncate_bytes(text, max_bytes)
    } else {
        text
    };
    (replace_nul(text.to_owned()), cut)
}

/* --------------------------------------------------------------- bodies */

/// The parts of `kind` in the matching body list, joined with a newline,
/// at most `max_chars` characters.
fn body_of(message: &Message<'_>, html: bool, max_chars: usize) -> (Option<String>, bool) {
    let parts: Vec<MessagePart<'_>> = if html {
        message
            .html_body()
            .filter(|p| matches!(p.kind(), PartKind::Html))
            .collect()
    } else {
        message
            .text_body()
            .filter(|p| matches!(p.kind(), PartKind::Text))
            .collect()
    };
    if parts.is_empty() {
        return (None, false);
    }
    let mut out = String::new();
    let mut chars = 0usize;
    let mut cut = false;
    for part in parts {
        if chars >= max_chars {
            cut = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
            chars += 1;
        }
        let remaining = max_chars.saturating_sub(chars);
        let Some(text) = part.text_prefix(remaining.saturating_add(1)) else {
            continue;
        };
        let count = text.chars().count();
        if count > remaining {
            out.push_str(truncate_chars(&text, remaining));
            chars = max_chars;
            cut = true;
        } else {
            out.push_str(&text);
            chars += count;
        }
    }
    if chars > max_chars {
        out = truncate_chars(&out, max_chars).to_owned();
        cut = true;
    }
    (Some(out), cut)
}

/* ----------------------------------------------------------- attachments */

fn is_body_part(part: &MessagePart<'_>) -> bool {
    matches!(
        part.role(),
        PartRole::TextBody | PartRole::HtmlBody | PartRole::CopiedBody
    ) && matches!(part.kind(), PartKind::Text | PartKind::Html)
}

fn normalize_content_id(value: &str) -> Option<String> {
    let inner = value.trim();
    let inner = inner.strip_prefix('<').unwrap_or(inner);
    let inner = inner.strip_suffix('>').unwrap_or(inner).trim();
    let ok = !inner.is_empty()
        && inner.chars().count() <= 998
        && !inner.contains(|c: char| c.is_whitespace() || c == '<' || c == '>')
        && !has_control(inner);
    ok.then(|| inner.to_owned())
}

fn declared_type(part: &MessagePart<'_>) -> String {
    let declared = part.content_type().map(|ct| match ct.subtype() {
        Some(sub) => format!("{}/{}", ct.ctype(), sub),
        None => ct.ctype().to_owned(),
    });
    match declared.as_deref().and_then(normalize_mime_type) {
        Some(essence) => essence,
        None => match part.kind() {
            PartKind::Text if part.content_type().is_none() => "text/plain".to_owned(),
            PartKind::Message(_) => "message/rfc822".to_owned(),
            _ => "application/octet-stream".to_owned(),
        },
    }
}

/// Reborrows `bytes` from `raw` when they are a slice of it.
fn borrow_from_raw<'a>(raw: &'a [u8], bytes: Cow<'_, [u8]>) -> Cow<'a, [u8]> {
    if let Cow::Borrowed(slice) = &bytes {
        let base = raw.as_ptr().addr();
        let start = slice.as_ptr().addr();
        if start >= base
            && let Some(candidate) = raw.get(start - base..start - base + slice.len())
            && candidate.as_ptr() == slice.as_ptr()
        {
            return Cow::Borrowed(candidate);
        }
    }
    Cow::Owned(bytes.into_owned())
}

fn attachments_of<'a>(
    raw: &'a [u8],
    message: &Message<'_>,
    max: usize,
) -> (Vec<ParsedAttachment<'a>>, bool) {
    let mut out = Vec::new();
    let mut cut = false;
    for part in message.root().parts() {
        if matches!(part.kind(), PartKind::Multipart) || is_body_part(&part) {
            continue;
        }
        if out.len() >= max {
            cut = true;
            break;
        }
        let mime_type = declared_type(&part);
        let original_filename = part
            .attachment_name()
            .filter(|n| !n.is_empty())
            .map(|n| truncate_chars(n, 1024).to_owned());
        let filename = sanitize_filename_with(
            original_filename.as_deref(),
            &fallback_filename(&mime_type),
            DEFAULT_FILENAME_MAX_BYTES,
        );
        let content = borrow_from_raw(raw, part.decoded());
        let preview = classify_attachment(&mime_type, &content);
        out.push(ParsedAttachment {
            part_ref: format!("p{}", part.id()),
            filename,
            original_filename,
            mime_type,
            size_bytes: u64::try_from(content.len()).unwrap_or(u64::MAX),
            content_id: part.content_id().and_then(normalize_content_id),
            inline: part.is_inline(),
            preview,
            content,
        });
    }
    (out, cut)
}
