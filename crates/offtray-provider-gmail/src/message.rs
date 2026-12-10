//! Gmail message resources and their conversion to `ProviderMessage`.

use std::collections::BTreeSet;

use mail_parser::MessageParser;
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::{ProviderMessage, ProviderMessageFlags, ProviderMessageHeaders};
use serde::Deserialize;

/// Flag labels: `UNREAD` and `STARRED` are flags, not mailboxes.
pub(crate) const UNREAD: &str = "UNREAD";
pub(crate) const STARRED: &str = "STARRED";
pub(crate) const DRAFT: &str = "DRAFT";

const MAX_ADDRESSES: usize = 100;
const MAX_REFERENCES: usize = 100;
const MAX_ID: usize = 998;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Header {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Part {
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub headers: Vec<Header>,
    #[serde(default)]
    pub parts: Vec<Part>,
}

/// A `users.messages` resource (`minimal`, `metadata` or `raw`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GmailMessage {
    pub id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub label_ids: Vec<String>,
    #[serde(default)]
    pub snippet: Option<String>,
    #[serde(default)]
    pub internal_date: Option<String>,
    #[serde(default)]
    pub size_estimate: Option<u64>,
    #[serde(default)]
    pub payload: Option<Part>,
    #[serde(default)]
    pub raw: Option<String>,
}

/// Flags derived from labels. Gmail has no "answered" state.
pub(crate) fn flags_of(labels: &[String]) -> ProviderMessageFlags {
    let has = |l: &str| labels.iter().any(|x| x == l);
    ProviderMessageFlags {
        seen: !has(UNREAD),
        flagged: has(STARRED),
        answered: false,
        draft: has(DRAFT),
    }
}

fn clean(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(16 * 1024)
        .collect()
}

/// `<...>` tokens, as they appear.
pub(crate) fn msg_ids(value: &str) -> Vec<String> {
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

fn first_field<'a>(headers: &'a [Header], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

/// The parsed headers of a metadata response. Values are untrusted.
pub(crate) fn headers_of(headers: &[Header]) -> ProviderMessageHeaders {
    // One header block for the MIME parser: decoding of encoded words,
    // address lists and dates.
    let mut block = String::new();
    for h in headers.iter().take(200) {
        if h.name.bytes().all(|b| b.is_ascii_graphic() && b != b':') && !h.name.is_empty() {
            block.push_str(&h.name);
            block.push_str(": ");
            block.push_str(&clean(&h.value));
            block.push_str("\r\n");
        }
    }
    block.push_str("\r\n");
    let parsed = MessageParser::new().parse_headers(block.as_bytes());
    let addresses = |list: Option<mail_parser::AddressList<'_>>| -> Vec<EmailAddress> {
        list.map_or_else(Vec::new, |l| {
            l.mailboxes()
                .filter_map(|m| {
                    let address = m.address()?.trim().to_owned();
                    if address.is_empty()
                        || address.len() > 320
                        || address.chars().any(char::is_control)
                    {
                        return None;
                    }
                    let name = m
                        .name()
                        .map(|n| n.trim().chars().take(998).collect::<String>())
                        .filter(|n| !n.is_empty());
                    Some(EmailAddress { name, address })
                })
                .take(MAX_ADDRESSES)
                .collect()
        })
    };
    let message_id = first_field(headers, "message-id")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty() && v.len() <= MAX_ID && !v.chars().any(char::is_control));
    let in_reply_to =
        first_field(headers, "in-reply-to").and_then(|v| msg_ids(v).into_iter().next());
    let references = first_field(headers, "references").map_or_else(Vec::new, msg_ids);
    let (subject, date, from, to, cc, bcc, reply_to) = match &parsed {
        Some(m) => (
            m.subject()
                .map_or_default(|s| s.trim().chars().take(10_000).collect()),
            m.date()
                .and_then(|d| d.to_timestamp().checked_mul(1000))
                .and_then(|ms| Instant::from_millis(ms).ok()),
            addresses(m.from()),
            addresses(m.to()),
            addresses(m.cc()),
            addresses(m.bcc()),
            addresses(m.reply_to()),
        ),
        None => (
            String::new(),
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    };
    let mut out = ProviderMessageHeaders {
        message_id,
        in_reply_to,
        references,
        subject,
        date,
        from,
        to,
        cc,
        bcc,
        reply_to,
        ..ProviderMessageHeaders::default()
    };
    // Topic signals (ADR 0025). Bounded and untrusted; first occurrence wins.
    for h in headers.iter().take(200) {
        out.apply_signal(&h.name, &h.value);
    }
    out
}

/// Decodes the HTML entities Gmail uses in snippets.
pub(crate) fn decode_snippet(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) if !c.is_control() => {
                out.push(c);
                rest = &after[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out.chars().take(1024).collect()
}

fn has_attachment(part: &Part, depth: u8) -> bool {
    part.filename.as_deref().is_some_and(|f| !f.is_empty())
        || (depth < 16 && part.parts.iter().any(|p| has_attachment(p, depth + 1)))
}

/// Converts a `metadata` resource. `listed` is the set of label ids reported
/// as mailboxes; other labels (flag labels, hidden system labels) are not
/// reported as membership.
pub(crate) fn to_provider(m: &GmailMessage, listed: &BTreeSet<String>) -> ProviderMessage {
    let headers = m
        .payload
        .as_ref()
        .map_or_else(ProviderMessageHeaders::default, |p| headers_of(&p.headers));
    let received_at = m
        .internal_date
        .as_deref()
        .and_then(|d| d.trim().parse::<i64>().ok())
        .and_then(|ms| Instant::from_millis(ms).ok())
        .or(headers.date)
        .unwrap_or(Instant::UNIX_EPOCH);
    let mut mailbox_keys: Vec<String> = m
        .label_ids
        .iter()
        .filter(|l| listed.contains(*l))
        .cloned()
        .collect();
    mailbox_keys.sort();
    mailbox_keys.dedup();
    ProviderMessage {
        key: m.id.clone(),
        thread_key: m.thread_id.clone().filter(|t| crate::api::is_gmail_id(t)),
        mailbox_keys,
        flags: flags_of(&m.label_ids),
        received_at,
        size_bytes: m.size_estimate.unwrap_or(0),
        headers,
        snippet: m
            .snippet
            .as_deref()
            .map(decode_snippet)
            .filter(|s| !s.is_empty()),
        has_attachments: m
            .payload
            .as_ref()
            .and_then(|p| has_attachment(p, 0).then_some(true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(name: &str, value: &str) -> Header {
        Header {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    #[test]
    fn decodes_headers_keeping_message_id_brackets() {
        let headers = headers_of(&[
            h("Message-Id", "<abc@example.test>"),
            h("In-Reply-To", "<p@example.test>"),
            h("References", "<r1@example.test> <p@example.test>"),
            h("Subject", "=?utf-8?B?SMOpbGxv?="),
            h("From", "\"Ann\" <ann@example.test>"),
            h("To", "bob@example.test, \"C, D\" <cd@example.test>"),
            h("Date", "Thu, 15 Jan 2026 12:00:00 +0000"),
        ]);
        assert_eq!(headers.message_id.as_deref(), Some("<abc@example.test>"));
        assert_eq!(headers.in_reply_to.as_deref(), Some("<p@example.test>"));
        assert_eq!(headers.references.len(), 2);
        assert_eq!(headers.subject, "H\u{e9}llo");
        assert_eq!(headers.from[0].address, "ann@example.test");
        assert_eq!(headers.to.len(), 2);
        assert_eq!(
            headers.date.map(Instant::as_millis),
            Some(1_768_478_400_000)
        );
    }

    #[test]
    fn snippet_entities() {
        assert_eq!(
            decode_snippet("It&#39;s &lt;b&gt; &amp; &bogus; &#x41;"),
            "It's <b> & &bogus; A"
        );
    }

    #[test]
    fn flags_from_labels() {
        let f = flags_of(&[
            "UNREAD".to_owned(),
            "STARRED".to_owned(),
            "DRAFT".to_owned(),
        ]);
        assert!(!f.seen && f.flagged && f.draft && !f.answered);
        assert!(flags_of(&[]).seen);
    }
}
