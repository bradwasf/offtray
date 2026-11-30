//! Contract `ProviderMessage` values built from raw messages, for adapters
//! (that fetch raw source) and tests.

use offtray_contracts::Instant;
use offtray_contracts::provider::{ProviderMessage, ProviderMessageFlags, ProviderMessageHeaders};

use super::{
    MailParseError, MimeLimits, ParsedHeaders, ParsedMessage, Truncation, headers_of, make_snippet,
    parse_message, parser_for,
};

/// Provider metadata that is not in the raw message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMessageEnvelope {
    pub key: String,
    pub thread_key: Option<String>,
    pub mailbox_keys: Vec<String>,
    pub flags: ProviderMessageFlags,
    /// Provider receive time (INTERNALDATE).
    pub received_at: Instant,
    /// Provider-reported size; the raw length when `None`.
    pub size_bytes: Option<u64>,
}

fn to_contract(h: &ParsedHeaders) -> ProviderMessageHeaders {
    ProviderMessageHeaders {
        message_id: h.message_id.clone(),
        in_reply_to: h.in_reply_to.clone(),
        references: h.references.clone(),
        subject: h.subject.clone(),
        date: h.date,
        from: h.from.clone(),
        to: h.to.clone(),
        cc: h.cc.clone(),
        bcc: h.bcc.clone(),
        reply_to: h.reply_to.clone(),
    }
}

/// The header part of a `ProviderMessage` from an already parsed message.
/// Message-IDs keep their angle brackets.
pub fn provider_headers_from_parsed(parsed: &ParsedMessage<'_>) -> ProviderMessageHeaders {
    to_contract(&parsed.headers)
}

/// The header part of a `ProviderMessage` straight from raw bytes. Only the
/// root header block is parsed (no MIME structure), so this is cheap.
pub fn extract_provider_headers(
    raw: &[u8],
    limits: &MimeLimits,
) -> Result<ProviderMessageHeaders, MailParseError> {
    if raw.len() > limits.max_raw_bytes {
        return Err(MailParseError::TooLarge);
    }
    let parser = parser_for(limits);
    let message = parser.parse_headers(raw).ok_or(MailParseError::Malformed)?;
    if message.root_part().raw_headers().len() > limits.max_header_bytes {
        return Err(MailParseError::HeadersTooLarge);
    }
    let mut truncation = Truncation::default();
    Ok(to_contract(&headers_of(&message, limits, &mut truncation)))
}

/// Builds a `ProviderMessage` from raw RFC 5322 bytes plus provider
/// metadata. The snippet is derived from the parsed body (at most 200
/// grapheme clusters); `has_attachments` counts non-inline attachments.
pub fn extract_provider_message(
    raw: &[u8],
    envelope: ProviderMessageEnvelope,
    limits: &MimeLimits,
) -> Result<ProviderMessage, MailParseError> {
    let parsed = parse_message(raw, limits)?;
    Ok(ProviderMessage {
        key: envelope.key,
        thread_key: envelope.thread_key,
        mailbox_keys: envelope.mailbox_keys,
        flags: envelope.flags,
        received_at: envelope.received_at,
        size_bytes: envelope
            .size_bytes
            .unwrap_or_else(|| u64::try_from(raw.len()).unwrap_or(u64::MAX)),
        headers: provider_headers_from_parsed(&parsed),
        snippet: Some(make_snippet(
            parsed.text.as_deref(),
            parsed.html.as_deref(),
            200,
        )),
        has_attachments: Some(parsed.attachments.iter().any(|a| !a.inline)),
    })
}
