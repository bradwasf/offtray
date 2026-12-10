//! Provider-side message metadata, the way a mail server derives it for its
//! API (Gmail's `payload.headers` and `snippet`, IMAP `ENVELOPE` and
//! `BODYSTRUCTURE`) from mail it stores.
//!
//! This is deliberately small: the mock needs headers, a snippet and an
//! attachment hint for messages that tests deliver, send or save as drafts.
//! The engine never relies on it; its authoritative parser is
//! `offtray-mail`. It never panics, bounds its work (header size, MIME depth
//! and part count) and treats every input as hostile.

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::ProviderMessageHeaders;

use crate::util::{format_rfc5322, parse_rfc5322_date};

const MAX_HEADER_BYTES: usize = 256 * 1024;
const MAX_DEPTH: usize = 12;
const MAX_PARTS: usize = 256;
const SNIPPET_CHARS: usize = 160;

/// Lenient base64 (padding optional), as mail encoders vary.
pub(crate) const LENIENT_B64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Metadata a provider reports for a stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedMeta {
    pub headers: ProviderMessageHeaders,
    pub snippet: Option<String>,
    pub has_attachments: bool,
}

/// Header block (without the separating blank line) and the body offset.
fn split_entity(raw: &[u8]) -> (&[u8], usize) {
    let limit = raw.len().min(MAX_HEADER_BYTES);
    let mut i = 0;
    while i < limit {
        if raw[i] == b'\n' {
            let next = raw.get(i + 1).copied();
            if next == Some(b'\n') {
                return (&raw[..i], i + 2);
            }
            if next == Some(b'\r') && raw.get(i + 2).copied() == Some(b'\n') {
                return (&raw[..i], i + 3);
            }
        }
        i += 1;
    }
    if raw.first() == Some(&b'\n') {
        return (&[], 1);
    }
    if raw.starts_with(b"\r\n") {
        return (&[], 2);
    }
    (&raw[..limit], raw.len())
}

/// UTF-8 when valid, Latin-1 otherwise (headers are bytes on the wire).
fn bytes_to_string(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Unfolded headers in order: (lower-case name, value).
fn headers_of(block: &[u8]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in block.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(bytes_to_string(line).trim());
            }
            continue;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let name = bytes_to_string(&line[..colon]).trim().to_ascii_lowercase();
        if name.is_empty() || name.contains(' ') {
            continue;
        }
        let value = bytes_to_string(&line[colon + 1..]).trim().to_owned();
        out.push((name, value));
    }
    out
}

fn first<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// Records the topic signal headers (ADR 0025) of a raw message's
/// top-level header block in `out`.
pub(crate) fn apply_signals(raw: &[u8], out: &mut ProviderMessageHeaders) {
    let (block, _) = split_entity(raw);
    for (name, value) in headers_of(block).iter().take(500) {
        out.apply_signal(name, value);
    }
}

/// True when the message's top-level header block has a header `name`.
pub(crate) fn has_header(raw: &[u8], name: &str) -> bool {
    let (block, _) = split_entity(raw);
    let lower = name.to_ascii_lowercase();
    headers_of(block).iter().any(|(n, _)| *n == lower)
}

/// Byte range of the value of the first top-level header `name` (after the
/// colon, before the line ending), and the line ending used. Only unfolded
/// (single-line) headers are reported.
pub(crate) fn header_line_range(raw: &[u8], name: &str) -> Option<(usize, usize)> {
    let (block, _) = split_entity(raw);
    let mut start = 0;
    let lower = name.as_bytes();
    while start < block.len() {
        let end = block[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(block.len(), |p| start + p);
        let line = &block[start..end];
        let content_end = if line.ends_with(b"\r") { end - 1 } else { end };
        if line.len() > lower.len()
            && line[..lower.len()].eq_ignore_ascii_case(lower)
            && line.get(lower.len()) == Some(&b':')
        {
            // A folded value continues on the next line: not supported for rewriting.
            let next = block.get(end + 1).copied();
            if matches!(next, Some(b' ' | b'\t')) {
                return None;
            }
            return Some((start, content_end));
        }
        start = end + 1;
    }
    None
}

/* -------------------------------------------------------- encoded words */

fn decode_charset(bytes: &[u8], charset: &str) -> String {
    let cs = charset.to_ascii_lowercase();
    let cs = cs.split('*').next().unwrap_or("");
    if matches!(
        cs,
        "iso-8859-1" | "latin1" | "iso8859-1" | "windows-1252" | "cp1252"
    ) {
        bytes.iter().map(|&b| char::from(b)).collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_q(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' => out.push(b' '),
            b'=' => {
                if let (Some(h), Some(l)) = (
                    b.get(i + 1).copied().and_then(hex_val),
                    b.get(i + 2).copied().and_then(hex_val),
                ) {
                    out.push(h * 16 + l);
                    i += 3;
                    continue;
                }
                out.push(b'=');
            }
            other => out.push(other),
        }
        i += 1;
    }
    out
}

/// Decodes one `=?charset?enc?text?=` word, or `None` if it is not one.
fn decode_word(word: &str) -> Option<String> {
    let inner = word.strip_prefix("=?")?.strip_suffix("?=")?;
    let mut parts = inner.splitn(3, '?');
    let charset = parts.next()?;
    let encoding = parts.next()?;
    let text = parts.next()?;
    let bytes = match encoding {
        "B" | "b" => LENIENT_B64.decode(text.trim()).ok()?,
        "Q" | "q" => decode_q(text),
        _ => return None,
    };
    Some(decode_charset(&bytes, charset))
}

/// Decodes RFC 2047 encoded words in an unstructured header value. Whitespace
/// between two adjacent encoded words is dropped, as the RFC requires.
pub(crate) fn decode_encoded_words(value: &str) -> String {
    if !value.contains("=?") {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut pending_space = String::new();
    let mut last_was_word = false;
    let mut rest = value;
    while !rest.is_empty() {
        let ws_len = rest.len() - rest.trim_start().len();
        if ws_len > 0 {
            pending_space.push_str(&rest[..ws_len]);
            rest = &rest[ws_len..];
            continue;
        }
        let token_len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let token = &rest[..token_len];
        rest = &rest[token_len..];
        if let Some(decoded) = decode_word(token) {
            if !last_was_word {
                out.push_str(&pending_space);
            }
            out.push_str(&decoded);
            last_was_word = true;
        } else {
            out.push_str(&pending_space);
            out.push_str(token);
            last_was_word = false;
        }
        pending_space.clear();
    }
    out.push_str(&pending_space);
    out
}

/* ------------------------------------------------------------ addresses */

fn strip_comments(s: &str) -> (String, Option<String>) {
    let mut out = String::with_capacity(s.len());
    let mut comment = String::new();
    let mut depth = 0u32;
    let mut in_quote = false;
    let mut escaped = false;
    for c in s.chars() {
        if escaped {
            if depth > 0 {
                comment.push(c);
            } else {
                out.push(c);
            }
            escaped = false;
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                if depth == 0 {
                    out.push(c);
                }
            }
            '"' if depth == 0 => {
                in_quote = !in_quote;
                out.push(c);
            }
            '(' if !in_quote => {
                if depth > 0 {
                    comment.push(c);
                }
                depth += 1;
            }
            ')' if !in_quote && depth > 0 => {
                depth -= 1;
                if depth > 0 {
                    comment.push(c);
                }
            }
            _ if depth > 0 => comment.push(c),
            _ => out.push(c),
        }
    }
    let comment = comment.trim();
    (out, (!comment.is_empty()).then(|| comment.to_owned()))
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    let t = t
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(t);
    let mut out = String::with_capacity(t.len());
    let mut escaped = false;
    for c in t.chars() {
        if escaped {
            out.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c != '"' {
            out.push(c);
        }
    }
    out
}

fn parse_mailbox(s: &str) -> Option<EmailAddress> {
    let (text, comment) = strip_comments(s);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // Find a top-level '<' outside quotes.
    let mut in_quote = false;
    let mut lt = None;
    for (i, c) in text.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            '<' if !in_quote => {
                lt = Some(i);
                break;
            }
            _ => {}
        }
    }
    if let Some(lt) = lt {
        let after = &text[lt + 1..];
        let address = after.split('>').next().unwrap_or("").trim().to_owned();
        let name = decode_encoded_words(unquote(&text[..lt]).trim());
        let name = name.trim();
        if address.is_empty() {
            return None;
        }
        return Some(EmailAddress {
            name: (!name.is_empty()).then(|| name.to_owned()),
            address,
        });
    }
    let address: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let address = unquote(&address);
    if address.is_empty() {
        return None;
    }
    Some(EmailAddress {
        name: comment.map(|c| decode_encoded_words(&c)),
        address,
    })
}

/// Parses an address list, flattening groups (`Team: a@x, b@y;`).
pub(crate) fn parse_address_list(value: &str) -> Vec<EmailAddress> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut in_angle = false;
    let mut depth = 0u32;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                current.push(c);
            }
            '"' if depth == 0 => {
                in_quote = !in_quote;
                current.push(c);
            }
            '(' if !in_quote => {
                depth += 1;
                current.push(c);
            }
            ')' if !in_quote && depth > 0 => {
                depth -= 1;
                current.push(c);
            }
            '<' if !in_quote && depth == 0 => {
                in_angle = true;
                current.push(c);
            }
            '>' if !in_quote && depth == 0 => {
                in_angle = false;
                current.push(c);
            }
            ':' if !in_quote && !in_angle && depth == 0 => {
                // Group display name: discard it.
                current.clear();
            }
            ',' | ';' if !in_quote && !in_angle && depth == 0 => {
                out.extend(parse_mailbox(&current));
                current.clear();
            }
            _ => current.push(c),
        }
        if out.len() >= 10_000 {
            return out;
        }
    }
    out.extend(parse_mailbox(&current));
    out
}

/// Every `<...>` token, angle brackets kept.
pub(crate) fn parse_msg_ids(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let tail = &rest[start..];
        let Some(end) = tail.find('>') else { break };
        let id = &tail[..=end];
        if id.len() > 2 {
            out.push(id.chars().filter(|c| !c.is_whitespace()).collect());
        }
        rest = &tail[end + 1..];
    }
    out
}

/* ------------------------------------------------------------------ MIME */

struct ContentType {
    mime: String,
    params: Vec<(String, String)>,
}

impl ContentType {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn parse_params(value: &str) -> ContentType {
    let mut parts = value.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let mut params = Vec::new();
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            params.push((k.trim().to_ascii_lowercase(), unquote(v)));
        }
    }
    ContentType { mime, params }
}

fn decode_qp(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] == b'=' {
            match (body.get(i + 1).copied(), body.get(i + 2).copied()) {
                (Some(b'\r'), Some(b'\n')) => {
                    i += 3;
                    continue;
                }
                (Some(b'\n'), _) => {
                    i += 2;
                    continue;
                }
                (Some(h), Some(l)) => {
                    if let (Some(h), Some(l)) = (hex_val(h), hex_val(l)) {
                        out.push(h * 16 + l);
                        i += 3;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(body[i]);
        i += 1;
    }
    out
}

fn decode_body(body: &[u8], cte: &str) -> Vec<u8> {
    match cte.to_ascii_lowercase().as_str() {
        "base64" => {
            let compact: Vec<u8> = body
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            LENIENT_B64.decode(compact).unwrap_or_default()
        }
        "quoted-printable" => decode_qp(body),
        _ => body.to_vec(),
    }
}

/// Byte ranges of the parts of a multipart body.
fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delimiter = format!("--{boundary}");
    let mut parts = Vec::new();
    let mut part_start: Option<usize> = None;
    let mut pos = 0;
    while pos < body.len() && parts.len() < MAX_PARTS {
        let end = body[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(body.len(), |p| pos + p);
        let line = &body[pos..end];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(delimiter.as_bytes()) {
            let tail = &line[delimiter.len()..];
            let closing = tail.starts_with(b"--");
            if let Some(start) = part_start.take() {
                // The line break before the delimiter belongs to the delimiter.
                let mut stop = pos;
                if stop > start && body[stop - 1] == b'\n' {
                    stop -= 1;
                    if stop > start && body[stop - 1] == b'\r' {
                        stop -= 1;
                    }
                }
                parts.push(&body[start..stop]);
            }
            if closing {
                return parts;
            }
            part_start = Some((end + 1).min(body.len()));
        }
        pos = end + 1;
    }
    if let Some(start) = part_start {
        parts.push(&body[start..]);
    }
    parts
}

#[derive(Default)]
struct Walk {
    text: Option<String>,
    attachments: bool,
    parts: usize,
}

fn walk(entity: &[u8], depth: usize, acc: &mut Walk) {
    acc.parts += 1;
    if depth > MAX_DEPTH || acc.parts > MAX_PARTS {
        return;
    }
    let (block, body_at) = split_entity(entity);
    let headers = headers_of(block);
    let ct = parse_params(first(&headers, "content-type").unwrap_or("text/plain"));
    let disposition = parse_params(first(&headers, "content-disposition").unwrap_or(""));
    let body = entity.get(body_at..).unwrap_or(&[]);
    if ct.mime.starts_with("multipart/") {
        if let Some(boundary) = ct.param("boundary") {
            for part in split_multipart(body, boundary) {
                walk(part, depth + 1, acc);
            }
        }
        return;
    }
    let is_attachment = disposition.mime == "attachment"
        || disposition.param("filename").is_some()
        || (ct.param("name").is_some() && !ct.mime.starts_with("text/"));
    if is_attachment {
        acc.attachments = true;
        return;
    }
    if acc.text.is_none() && (ct.mime == "text/plain" || ct.mime.is_empty()) {
        let cte = first(&headers, "content-transfer-encoding").unwrap_or("7bit");
        let decoded = decode_body(body, cte.trim());
        let charset = ct.param("charset").unwrap_or("utf-8");
        acc.text = Some(decode_charset(&decoded, charset));
    }
}

/// Plain-text preview: whitespace collapsed, at most 160 characters.
pub(crate) fn make_snippet(text: &str) -> Option<String> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= SNIPPET_CHARS {
        return Some(collapsed);
    }
    let cut: String = collapsed.chars().take(SNIPPET_CHARS - 1).collect();
    Some(format!("{}\u{2026}", cut.trim_end()))
}

/// Headers, snippet and attachment hint of a raw RFC 5322 message.
pub(crate) fn parse_metadata(raw: &[u8]) -> ParsedMeta {
    let (block, _) = split_entity(raw);
    let headers = headers_of(block);
    let addresses = |name: &str| first(&headers, name).map_or_default(parse_address_list);
    let message_id = first(&headers, "message-id").and_then(|v| {
        parse_msg_ids(v)
            .into_iter()
            .next()
            .or_else(|| (!v.trim().is_empty()).then(|| v.trim().to_owned()))
    });
    let date = first(&headers, "date")
        .and_then(parse_rfc5322_date)
        .and_then(|ms| Instant::from_millis(ms).ok());
    let mut acc = Walk::default();
    walk(raw, 0, &mut acc);
    let mut meta = ParsedMeta {
        headers: ProviderMessageHeaders {
            message_id,
            in_reply_to: first(&headers, "in-reply-to")
                .and_then(|v| parse_msg_ids(v).into_iter().next()),
            references: first(&headers, "references").map_or_default(parse_msg_ids),
            subject: decode_encoded_words(first(&headers, "subject").unwrap_or("")),
            date,
            from: addresses("from"),
            to: addresses("to"),
            cc: addresses("cc"),
            bcc: addresses("bcc"),
            reply_to: addresses("reply-to"),
            ..ProviderMessageHeaders::default()
        },
        snippet: acc.text.as_deref().and_then(make_snippet),
        has_attachments: acc.attachments,
    };
    for (name, value) in headers.iter().take(500) {
        meta.headers.apply_signal(name, value);
    }
    meta
}

/* -------------------------------------------------------------- compose */

/// A single-part `text/plain` message.
#[derive(Debug, Clone)]
pub(crate) struct SimpleMessage<'a> {
    pub message_id: &'a str,
    pub date_ms: i64,
    pub zone_minutes: i32,
    pub from: &'a EmailAddress,
    pub to: &'a [EmailAddress],
    pub subject: &'a str,
    pub text: &'a str,
    pub in_reply_to: Option<&'a str>,
    pub references: &'a [String],
}

fn encode_word(s: &str) -> String {
    if s.is_ascii() {
        s.to_owned()
    } else {
        format!(
            "=?utf-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
        )
    }
}

fn format_address(a: &EmailAddress) -> String {
    match a.name.as_deref() {
        Some(name) if !name.is_empty() => {
            if !name.is_ascii() {
                format!("{} <{}>", encode_word(name), a.address)
            } else if name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " !#$%&'*+-/=?^_`{|}~".contains(c))
            {
                format!("{name} <{}>", a.address)
            } else {
                let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\" <{}>", a.address)
            }
        }
        _ => a.address.clone(),
    }
}

/// Complete RFC 5322 bytes with CRLF line endings.
pub(crate) fn compose(m: &SimpleMessage<'_>) -> Vec<u8> {
    let mut out = String::with_capacity(512 + m.text.len());
    out.push_str("From: ");
    out.push_str(&format_address(m.from));
    out.push_str("\r\nTo: ");
    out.push_str(
        &m.to
            .iter()
            .map(format_address)
            .collect::<Vec<_>>()
            .join(", "),
    );
    out.push_str("\r\nSubject: ");
    out.push_str(&encode_word(m.subject));
    out.push_str("\r\nDate: ");
    out.push_str(&format_rfc5322(m.date_ms, m.zone_minutes));
    out.push_str("\r\nMessage-ID: ");
    out.push_str(m.message_id);
    if let Some(parent) = m.in_reply_to {
        out.push_str("\r\nIn-Reply-To: ");
        out.push_str(parent);
    }
    if !m.references.is_empty() {
        out.push_str("\r\nReferences: ");
        out.push_str(&m.references.join(" "));
    }
    out.push_str("\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n");
    out.push_str(if m.text.is_ascii() {
        "Content-Transfer-Encoding: 7bit\r\n\r\n"
    } else {
        "Content-Transfer-Encoding: 8bit\r\n\r\n"
    });
    for line in m.text.lines() {
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_headers_snippet_and_attachments() {
        let raw = b"From: \"Doe, Jane\" <jane@example.com>\r\nTo: Team: a@example.org, B <b@example.org>;, c@example.net (Cee)\r\nSubject: =?utf-8?B?SGVsbG8=?= =?utf-8?Q?_w=C3=B6rld?=\r\n folded\r\nMessage-ID: <x@example.com>\r\nReferences: <a@x.example>\r\n <b@x.example>\r\nDate: Tue, 10 Nov 2026 12:58:56 +0100\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nHi =\r\nthere\r\n--b1\r\nContent-Type: application/pdf; name=a.pdf\r\nContent-Disposition: attachment; filename=a.pdf\r\n\r\nxx\r\n--b1--\r\n";
        let m = parse_metadata(raw);
        assert_eq!(m.headers.from[0].name.as_deref(), Some("Doe, Jane"));
        assert_eq!(m.headers.to.len(), 3);
        assert_eq!(m.headers.to[2].name.as_deref(), Some("Cee"));
        assert_eq!(m.headers.subject, "Hello wörld folded");
        assert_eq!(m.headers.message_id.as_deref(), Some("<x@example.com>"));
        assert_eq!(m.headers.references.len(), 2);
        assert_eq!(m.headers.date.unwrap().as_millis(), 1_794_311_936_000);
        assert_eq!(m.snippet.as_deref(), Some("Hi there"));
        assert!(m.has_attachments);
    }

    #[test]
    fn topic_signals_come_from_the_top_level_headers_only() {
        let raw = b"From: news@lists.example.org\r\nList-Id: Weekly\r\n <weekly.example.org>\r\nList-Post: <mailto:p@lists.example.org>\r\nPrecedence: bulk\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\nAuto-Submitted: auto-generated\r\nList-Unsubscribe: <mailto:x@example.org>\r\n\r\nbody\r\n--b--\r\n";
        let m = parse_metadata(raw);
        assert_eq!(
            m.headers.list_id.as_deref(),
            Some("Weekly <weekly.example.org>")
        );
        assert!(m.headers.list_post);
        assert_eq!(m.headers.precedence.as_deref(), Some("bulk"));
        // Fields inside a body part are not the message's headers.
        assert_eq!(m.headers.auto_submitted, None);
        assert!(!m.headers.list_unsubscribe);
    }

    #[test]
    fn compose_round_trips() {
        let from = EmailAddress {
            name: Some("Zoë".into()),
            address: "zoe@example.com".into(),
        };
        let to = [EmailAddress {
            name: None,
            address: "a@example.org".into(),
        }];
        let raw = compose(&SimpleMessage {
            message_id: "<id@example.com>",
            date_ms: 1_794_311_936_000,
            zone_minutes: 0,
            from: &from,
            to: &to,
            subject: "Grüße",
            text: "Line one\nLine two",
            in_reply_to: Some("<p@example.com>"),
            references: &["<p@example.com>".to_owned()],
        });
        let m = parse_metadata(&raw);
        assert_eq!(m.headers.subject, "Grüße");
        assert_eq!(m.headers.from[0].name.as_deref(), Some("Zoë"));
        assert_eq!(m.headers.in_reply_to.as_deref(), Some("<p@example.com>"));
        assert_eq!(m.snippet.as_deref(), Some("Line one Line two"));
        assert!(header_line_range(&raw, "Date").is_some());
        assert!(!has_header(&raw, "Bcc"));
    }

    #[test]
    fn never_panics_on_garbage() {
        for raw in [
            &b""[..],
            b"\r\n",
            b"\n\n",
            b":::\r\n\r\n",
            b"Content-Type: multipart/mixed; boundary=\r\n\r\n--\r\n",
            b"Subject: =?x?Q?=?=\r\nFrom: <\r\n",
            &[0xff, 0xfe, b'\n', b'\n'],
        ] {
            let _ = parse_metadata(raw);
        }
    }
}
