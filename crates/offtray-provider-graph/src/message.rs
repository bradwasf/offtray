//! Message keys and the mapping of Graph message JSON to `ProviderMessage`.
//!
//! The folders model reports every folder copy as its own message, so a
//! key is `<folder id>~<immutable message id>`: a move changes the key (new
//! folder) while Graph keeps the id, and a copy has a new id. Graph ids
//! never contain `~`.

use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::{ProviderMessage, ProviderMessageFlags, ProviderMessageHeaders};

use crate::api::{MessageJson, RecipientJson, is_graph_id};

const SEPARATOR: char = '~';

/// The key of message `id` in folder `folder`.
pub(crate) fn message_key(folder: &str, id: &str) -> String {
    format!("{folder}{SEPARATOR}{id}")
}

/// `(folder id, message id)` of a key, when well formed.
pub(crate) fn parse_key(key: &str) -> Option<(&str, &str)> {
    let (folder, id) = key.split_once(SEPARATOR)?;
    (is_graph_id(folder) && is_graph_id(id)).then_some((folder, id))
}

fn clip(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

fn address(r: &RecipientJson) -> Option<EmailAddress> {
    let e = r.email_address.as_ref()?;
    let address = e.address.as_deref()?.trim();
    if address.is_empty() || address.len() > 320 || address.chars().any(char::is_control) {
        return None;
    }
    Some(EmailAddress {
        name: e
            .name
            .as_deref()
            .map(|n| clip(n, 998))
            .filter(|n| !n.trim().is_empty()),
        address: address.to_owned(),
    })
}

fn addresses(list: Option<&Vec<RecipientJson>>) -> Vec<EmailAddress> {
    list.map_or_default(|l| l.iter().take(1000).filter_map(address).collect())
}

/// `receivedDateTime` as an instant.
pub(crate) fn received(m: &MessageJson) -> Option<Instant> {
    Instant::parse(m.received_date_time.as_deref()?).ok()
}

/// The `ProviderMessage` of `m` in folder `folder`; `None` when Graph sent
/// an unusable item (bad id or time).
pub(crate) fn to_provider(folder: &str, m: &MessageJson) -> Option<ProviderMessage> {
    if !is_graph_id(&m.id) || !is_graph_id(folder) {
        return None;
    }
    let received_at = received(m)?;
    Some(ProviderMessage {
        key: message_key(folder, &m.id),
        thread_key: m
            .conversation_id
            .as_deref()
            .filter(|c| is_graph_id(c))
            .map(str::to_owned),
        mailbox_keys: vec![folder.to_owned()],
        flags: ProviderMessageFlags {
            seen: m.is_read.unwrap_or(false),
            flagged: m.flag.as_ref().is_some_and(crate::api::FlagJson::flagged),
            // Graph exposes no "answered" state for messages.
            answered: false,
            draft: m.is_draft.unwrap_or(false),
        },
        received_at,
        // Graph does not report a message's size without extended properties.
        size_bytes: 0,
        headers: ProviderMessageHeaders {
            message_id: m
                .internet_message_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty() && id.len() <= 998 && !id.contains(char::is_control))
                .map(str::to_owned),
            // Read from the MIME body when it is fetched.
            in_reply_to: None,
            references: Vec::new(),
            subject: m.subject.as_deref().map_or_default(|s| clip(s, 4096)),
            date: None,
            from: m.from.as_ref().and_then(address).into_iter().collect(),
            to: addresses(m.to_recipients.as_ref()),
            cc: addresses(m.cc_recipients.as_ref()),
            bcc: addresses(m.bcc_recipients.as_ref()),
            reply_to: addresses(m.reply_to.as_ref()),
            // Graph exposes only `unsubscribeEnabled`: no List-Id, List-Post,
            // Precedence or Auto-Submitted (ADR 0025).
            list_unsubscribe: m.unsubscribe_enabled.unwrap_or(false),
            ..ProviderMessageHeaders::default()
        },
        snippet: m
            .body_preview
            .as_deref()
            .map(|p| clip(p.trim(), 255))
            .filter(|p| !p.is_empty()),
        has_attachments: m.has_attachments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        let k = message_key("AQMk=", "AAMk+x/y=");
        assert_eq!(parse_key(&k), Some(("AQMk=", "AAMk+x/y=")));
        assert_eq!(parse_key("no-separator"), None);
        assert_eq!(parse_key("a~b~c"), None);
        assert_eq!(parse_key("~b"), None);
    }

    #[test]
    fn maps_a_message() {
        let json = serde_json::json!({
            "id": "AAMkMsg=",
            "internetMessageId": "<m1@example.com>",
            "subject": "Hello\u{0007}",
            "from": { "emailAddress": { "name": "Rowan", "address": "rowan@example.com" } },
            "toRecipients": [{ "emailAddress": { "address": "owner@example.com" } }, { "emailAddress": {} }],
            "receivedDateTime": "2026-01-15T12:00:00Z",
            "isRead": true,
            "isDraft": false,
            "flag": { "flagStatus": "flagged" },
            "conversationId": "AAQkConv=",
            "bodyPreview": " Hi ",
            "hasAttachments": false
        });
        let m: MessageJson = serde_json::from_value(json).unwrap_or_default();
        let p = to_provider("AQMk=", &m);
        let p = p.as_ref();
        assert_eq!(p.map(|p| p.key.as_str()), Some("AQMk=~AAMkMsg="));
        assert_eq!(p.map(|p| p.flags.seen), Some(true));
        assert_eq!(p.map(|p| p.flags.flagged), Some(true));
        assert_eq!(p.map(|p| p.headers.subject.as_str()), Some("Hello"));
        assert_eq!(p.map(|p| p.headers.to.len()), Some(1));
        assert_eq!(p.and_then(|p| p.snippet.as_deref()), Some("Hi"));
        assert_eq!(
            p.map(|p| p.received_at.as_millis()),
            Some(1_768_478_400_000)
        );
    }
}
