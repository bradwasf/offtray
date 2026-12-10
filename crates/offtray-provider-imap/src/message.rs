//! Conversion of FETCH results to `ProviderMessage`. Everything from the
//! server is untrusted: values are type-checked and length-bounded here.

use imap_proto::{
    Address, AttributeValue, BodyStructure, ContentDisposition, MessageSection, SectionPath,
};
use mail_parser::MessageParser;
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::{
    ProviderMessage, ProviderMessageFlags, ProviderMessageHeaders, SIGNAL_HEADERS,
};

use crate::keys::message_key;

const MAX_REFERENCES: usize = 100;
const MAX_ID: usize = 998;
const MAX_ADDRESSES: usize = 500;

pub fn flags_of(names: &[String]) -> ProviderMessageFlags {
    let has = |n: &str| names.iter().any(|f| f.eq_ignore_ascii_case(n));
    ProviderMessageFlags {
        seen: has("\\Seen"),
        flagged: has("\\Flagged"),
        answered: has("\\Answered"),
        draft: has("\\Draft"),
    }
}

fn clamp_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Header values may be raw 8-bit, RFC 2047 encoded or folded; decode them
/// with the MIME parser by wrapping them in a one-field header block.
fn decode_unstructured(raw: &[u8], max: usize) -> String {
    let cleaned: Vec<u8> = raw
        .iter()
        .map(|b| {
            if matches!(b, b'\r' | b'\n' | 0) {
                b' '
            } else {
                *b
            }
        })
        .take(16 * 1024)
        .collect();
    let mut block = Vec::with_capacity(cleaned.len() + 16);
    block.extend_from_slice(b"Subject: ");
    block.extend_from_slice(&cleaned);
    block.extend_from_slice(b"\r\n\r\n");
    let decoded = MessageParser::new()
        .parse_headers(&block)
        .and_then(|m| m.subject().map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(&cleaned).into_owned());
    clamp_chars(decoded.trim(), max)
}

fn parse_date(raw: &[u8]) -> Option<Instant> {
    let text = String::from_utf8_lossy(raw);
    let date = mail_parser::DateTime::parse_rfc822(text.trim())?;
    let ms = date.to_timestamp().checked_mul(1000)?;
    Instant::from_millis(ms).ok()
}

fn addresses(list: Option<&Vec<Address<'_>>>) -> Vec<EmailAddress> {
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_ADDRESSES)
        .filter_map(|a| {
            // Group start/end markers have no host.
            let mailbox = a.mailbox.as_ref()?;
            let host = a.host.as_ref()?;
            let address = format!(
                "{}@{}",
                String::from_utf8_lossy(mailbox),
                String::from_utf8_lossy(host)
            );
            if address.len() > 320 || address.chars().any(char::is_control) {
                return None;
            }
            let name = a
                .name
                .as_ref()
                .map(|n| decode_unstructured(n, 998))
                .filter(|n| !n.is_empty());
            Some(EmailAddress { name, address })
        })
        .collect()
}

/// `<...>` message-id tokens, as they appear.
fn msg_ids(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let after = &rest[start..];
        let Some(end) = after.find('>') else { break };
        let token = &after[..=end];
        if token.len() > 2
            && token.len() <= MAX_ID
            && !token[1..token.len() - 1].contains(['<', ' ', '\t', '\r', '\n'])
        {
            out.push(token.to_owned());
            if out.len() >= MAX_REFERENCES {
                break;
            }
        }
        rest = &after[end + 1..];
    }
    out
}

/// One field of a `BODY.PEEK[HEADER.FIELDS (...)]` result, unfolded.
fn header_field(headers: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(headers);
    let mut value: Option<String> = None;
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        if let Some(v) = value.as_mut() {
            if line.starts_with([' ', '\t']) {
                v.push(' ');
                v.push_str(line.trim());
                continue;
            }
            break;
        }
        if let Some((field, rest)) = line.split_once(':')
            && field.trim().eq_ignore_ascii_case(name)
        {
            value = Some(rest.trim().to_owned());
        }
    }
    value
}

fn disposition_is_attachment(d: Option<&ContentDisposition<'_>>) -> bool {
    d.is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment"))
}

fn has_param(
    params: Option<&Vec<(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)>>,
    key: &str,
) -> bool {
    params.is_some_and(|p| {
        p.iter()
            .any(|(k, v)| k.eq_ignore_ascii_case(key) && !v.is_empty())
    })
}

/// Attachment hint from BODYSTRUCTURE (the parsed body is authoritative).
fn has_attachment(node: &BodyStructure<'_>, depth: u8) -> bool {
    if depth > 20 {
        return false;
    }
    match node {
        BodyStructure::Multipart { common, bodies, .. } => {
            disposition_is_attachment(common.disposition.as_ref())
                || bodies.iter().any(|b| has_attachment(b, depth + 1))
        }
        BodyStructure::Basic { common, .. }
        | BodyStructure::Text { common, .. }
        | BodyStructure::Message { common, .. } => {
            if disposition_is_attachment(common.disposition.as_ref()) {
                return true;
            }
            let ty = common.ty.ty.to_ascii_lowercase();
            let named = has_param(common.ty.params.as_ref(), "name")
                || common
                    .disposition
                    .as_ref()
                    .is_some_and(|d| has_param(d.params.as_ref(), "filename"));
            ty != "text" && ty != "multipart" && named
        }
    }
}

/// `INTERNALDATE` (`17-Jul-1996 02:44:25 -0700`) as epoch milliseconds.
#[allow(clippy::many_single_char_names)]
pub fn parse_internal_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut parts = text.split_whitespace();
    let (date, time, zone) = (parts.next()?, parts.next()?, parts.next()?);
    let mut d = date.split('-');
    let day: i64 = d.next()?.trim().parse().ok()?;
    let month = d.next()?.to_ascii_lowercase();
    let month = i64::try_from(MONTHS.iter().position(|m| *m == month)? + 1).ok()?;
    let year: i64 = d.next()?.parse().ok()?;
    let mut t = time.split(':');
    let (h, mi, sec): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let z: i64 = zone.get(1..)?.parse().ok()?;
    let offset = sign * ((z / 100) * 3600 + (z % 100) * 60);
    if !(1..=31).contains(&day) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days * 86_400 + h * 3600 + mi * 60 + sec - offset).checked_mul(1000)
}

/// Converts the attributes of one metadata FETCH response. `None` unless
/// the response carries the UID and the ENVELOPE (unsolicited flag updates
/// are not metadata).
pub fn from_attributes(
    path: &str,
    mailbox_key: &str,
    uid_validity: u32,
    attrs: &[AttributeValue<'_>],
) -> Option<(u32, ProviderMessage)> {
    let mut uid = None;
    let mut flags = Vec::new();
    let mut env = None;
    let mut internal = None;
    let mut size = 0u64;
    let mut structure = None;
    let mut header_block: &[u8] = &[];
    for a in attrs {
        match a {
            AttributeValue::Uid(u) => uid = Some(*u),
            AttributeValue::Flags(f) => flags = f.iter().map(ToString::to_string).collect(),
            AttributeValue::Envelope(e) => env = Some(&**e),
            AttributeValue::InternalDate(d) => internal = parse_internal_date(d),
            AttributeValue::Rfc822Size(s) => size = u64::from(*s),
            AttributeValue::BodyStructure(b) => structure = Some(b),
            AttributeValue::BodySection {
                section: Some(SectionPath::Full(MessageSection::Header)),
                data: Some(data),
                ..
            } => header_block = data,
            _ => {}
        }
    }
    let uid = uid?;
    let env = env?;
    let date = env.date.as_deref().and_then(parse_date);
    let references =
        header_field(header_block, "references").map_or_else(Vec::new, |r| msg_ids(&r));
    let in_reply_to = env
        .in_reply_to
        .as_deref()
        .map(|v| msg_ids(&String::from_utf8_lossy(v)))
        .and_then(|v| v.into_iter().next())
        .or_else(|| {
            header_field(header_block, "in-reply-to").and_then(|v| msg_ids(&v).into_iter().next())
        });
    let message_id = env
        .message_id
        .as_deref()
        .map(|v| String::from_utf8_lossy(v).trim().to_owned())
        .filter(|v| !v.is_empty() && v.len() <= MAX_ID && !v.chars().any(char::is_control));
    let received_at = internal
        .and_then(|ms| Instant::from_millis(ms).ok())
        .or(date)
        .unwrap_or(Instant::UNIX_EPOCH);
    let mut headers = ProviderMessageHeaders {
        message_id,
        in_reply_to,
        references,
        subject: env
            .subject
            .as_deref()
            .map_or_else(String::new, |s| decode_unstructured(s, 10_000)),
        date,
        from: addresses(env.from.as_ref()),
        to: addresses(env.to.as_ref()),
        cc: addresses(env.cc.as_ref()),
        bcc: addresses(env.bcc.as_ref()),
        reply_to: addresses(env.reply_to.as_ref()),
        ..ProviderMessageHeaders::default()
    };
    // Topic signals (ADR 0025), fetched with the other header fields.
    for name in SIGNAL_HEADERS {
        if let Some(value) = header_field(header_block, name) {
            headers.apply_signal(name, &value);
        }
    }
    Some((
        uid,
        ProviderMessage {
            key: message_key(path, uid_validity, uid),
            thread_key: None,
            mailbox_keys: vec![mailbox_key.to_owned()],
            flags: flags_of(&flags),
            received_at,
            size_bytes: size,
            headers,
            snippet: None,
            has_attachments: structure.map(|b| has_attachment(b, 0)),
        },
    ))
}

/// The Message-ID header of a raw message (first 64 KiB of headers).
pub fn message_id_of(raw: &[u8]) -> Option<String> {
    let head = &raw[..raw.len().min(64 * 1024)];
    let end = head
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .or_else(|| head.windows(2).position(|w| w == b"\n\n"))
        .unwrap_or(head.len());
    header_field(&head[..end], "message-id").and_then(|v| msg_ids(&v).into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_encoded_words_and_ids() {
        assert_eq!(
            decode_unstructured(b"=?UTF-8?B?w4lxdWlwZQ==?=", 100),
            "Équipe"
        );
        assert_eq!(decode_unstructured(b"plain", 100), "plain");
        assert_eq!(
            msg_ids("<a@example.test> junk <b@example.test>"),
            vec!["<a@example.test>", "<b@example.test>"]
        );
        let raw = b"Subject: x\r\nMessage-ID:\r\n <m1@example.test>\r\n\r\nbody";
        assert_eq!(message_id_of(raw).as_deref(), Some("<m1@example.test>"));
        assert!(parse_date(b"Mon, 01 Jun 2026 00:00:00 +0000").is_some());
        assert_eq!(
            parse_internal_date("01-Jun-2026 00:00:00 +0000"),
            Some(1_780_272_000_000)
        );
        assert_eq!(
            parse_internal_date(" 1-Jun-2026 02:00:00 +0200"),
            Some(1_780_272_000_000)
        );
        assert_eq!(
            parse_internal_date("17-Jul-1996 02:44:25 -0700"),
            Some(837_596_665_000)
        );
        assert_eq!(parse_internal_date("garbage"), None);
    }
}
