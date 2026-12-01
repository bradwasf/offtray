//! Identities (`settings.sendAs`), drafts (`drafts.*`) and sending
//! (`messages.send`).

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use mail_parser::MessageParser;
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, OutcomeError, ProviderError, ProviderIdentity, SaveDraftRequest, SavedDraft,
    SendOutcome, SendRequest, SendStatus, SentCopy,
};
use tracing::{info, warn};

use crate::adapter::Inner;
use crate::api::{CallError, Format, is_gmail_id};

/// Largest message the adapter submits (raw bytes; Gmail's attachment limit
/// is 25 MB, and the JSON request carries the message base64url-encoded).
pub(crate) const MAX_MESSAGE_BYTES: usize = 25 * 1024 * 1024;
/// Gmail API recipient limit per message.
pub(crate) const MAX_RECIPIENTS: usize = 500;
/// Pages of `drafts.list` searched to map a message id to a draft id.
const MAX_DRAFT_PAGES: usize = 10;

const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// base64url with or without padding.
pub(crate) fn decode_base64url(text: &str) -> Option<Vec<u8>> {
    LENIENT.decode(text.trim()).ok()
}

fn valid_address(a: &str) -> bool {
    (3..=320).contains(&a.len())
        && a.matches('@').count() == 1
        && !a.starts_with('@')
        && !a.ends_with('@')
        && a.chars().all(|c| {
            c.is_ascii_graphic()
                && !matches!(
                    c,
                    ',' | '<' | '>' | '"' | ';' | ':' | '(' | ')' | '[' | ']' | '\\'
                )
        })
}

/// Identities from `settings.sendAs`: key = lowercased address; confirmed
/// for the primary address and for aliases with `verificationStatus:
/// accepted`.
pub(crate) async fn identities(
    inner: &Inner,
    cancel: &CancellationToken,
) -> Result<Vec<ProviderIdentity>, ProviderError> {
    let list = inner.api.send_as(cancel).await?;
    let mut out: Vec<ProviderIdentity> = Vec::new();
    let mut keys = BTreeSet::new();
    let mut default_set = false;
    for s in &list {
        let address = s.send_as_email.trim();
        if !valid_address(address) {
            continue;
        }
        let key = address.to_ascii_lowercase();
        if !keys.insert(key.clone()) {
            continue;
        }
        let primary = s.is_primary == Some(true);
        let is_default = s.is_default == Some(true) && !default_set;
        default_set |= is_default;
        out.push(ProviderIdentity {
            key,
            name: s
                .display_name
                .as_deref()
                .map_or_default(|n| n.chars().filter(|c| !c.is_control()).take(256).collect()),
            address: address.to_owned(),
            is_default,
            provider_confirmed: primary || s.verification_status.as_deref() == Some("accepted"),
        });
    }
    if out.is_empty() {
        // Gmail always lists the primary address; fall back to the account.
        out.push(ProviderIdentity {
            key: inner.config.email_address.to_ascii_lowercase(),
            name: inner.config.display_name.clone(),
            address: inner.config.email_address.clone(),
            is_default: true,
            provider_confirmed: true,
        });
    } else if !default_set {
        let primary = list
            .iter()
            .position(|s| s.is_primary == Some(true))
            .and_then(|p| {
                let k = list.get(p)?.send_as_email.trim().to_ascii_lowercase();
                out.iter().position(|i| i.key == k)
            })
            .unwrap_or(0);
        if let Some(i) = out.get_mut(primary) {
            i.is_default = true;
        }
    }
    Ok(out)
}

/// Thread of the message this one replies to, when Gmail's threading rules
/// are met: the referenced message is found by its Message-ID and its
/// subject matches (after removing reply/forward markers). Lookup failures
/// mean "no thread id"; only cancellation is an error.
async fn thread_for(
    inner: &Inner,
    raw: &[u8],
    cancel: &CancellationToken,
) -> Result<Option<String>, ProviderError> {
    let Some(parsed) = MessageParser::new().parse_headers(raw) else {
        return Ok(None);
    };
    let Some(subject) = parsed
        .subject()
        .map(|s| mail_parser::thread_name(s).trim().to_lowercase())
    else {
        return Ok(None);
    };
    let raw_header =
        |name: &str| crate::message::msg_ids(&raw_header_value(raw, name).unwrap_or_default());
    let mut candidates: Vec<String> = raw_header("in-reply-to").into_iter().take(1).collect();
    candidates.extend(raw_header("references").into_iter().rev());
    let mut tried = BTreeSet::new();
    for c in candidates {
        if tried.len() >= 3 || !tried.insert(c.clone()) {
            continue;
        }
        let id = c.trim_start_matches('<').trim_end_matches('>');
        if id.is_empty()
            || id.len() > 255
            || !id
                .chars()
                .all(|ch| ch.is_ascii_graphic() && !matches!(ch, '"' | '(' | ')' | '{' | '}'))
        {
            continue;
        }
        let found = match inner
            .api
            .list_messages(Some(format!("rfc822msgid:{id}")), None, 5, true, cancel)
            .await
        {
            Ok(l) => l,
            Err(e) if e.is_cancelled() => return Err(e),
            Err(_) => return Ok(None),
        };
        for m in found.messages.iter().take(2) {
            let message = match inner.api.get_message(&m.id, Format::Metadata, cancel).await {
                Ok(Some(msg)) => msg,
                Ok(None) => continue,
                Err(e) if e.is_cancelled() => return Err(e),
                Err(_) => return Ok(None),
            };
            let headers = message
                .payload
                .as_ref()
                .map_or_default(|p| crate::message::headers_of(&p.headers));
            if mail_parser::thread_name(&headers.subject)
                .trim()
                .to_lowercase()
                == subject
            {
                return Ok(message.thread_id.filter(|t| is_gmail_id(t)));
            }
        }
    }
    Ok(None)
}

/// Unfolded value of the first `name` field of the header block of `raw`.
fn raw_header_value(raw: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let end = text
        .find("\r\n\r\n")
        .or_else(|| text.find("\n\n"))
        .unwrap_or(text.len());
    let mut value: Option<String> = None;
    for line in text[..end].split('\n') {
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

/// The draft whose message has id `message_id`.
async fn draft_of_message(
    inner: &Inner,
    message_id: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, ProviderError> {
    let mut page: Option<String> = None;
    for _ in 0..MAX_DRAFT_PAGES {
        let list = inner.api.list_drafts(page.as_deref(), cancel).await?;
        if let Some(d) = list
            .drafts
            .iter()
            .find(|d| d.message.as_ref().is_some_and(|m| m.id == message_id))
        {
            return Ok(Some(d.id.clone()));
        }
        match list.next_page_token {
            Some(t) if !t.is_empty() => page = Some(t),
            _ => break,
        }
    }
    Ok(None)
}

fn too_large() -> ProviderError {
    ProviderError::permanent("The message is too large for Gmail.").with_diagnostic("send:size")
}

pub(crate) async fn save_draft(
    inner: &Inner,
    request: SaveDraftRequest,
    cancel: &CancellationToken,
) -> Result<SavedDraft, ProviderError> {
    if request.raw.is_empty() {
        return Err(ProviderError::permanent("The draft is empty.").with_diagnostic("draft:empty"));
    }
    if request.raw.len() > MAX_MESSAGE_BYTES {
        return Err(too_large());
    }
    let thread = thread_for(inner, &request.raw, cancel).await?;
    if let Some(key) = request.replace_key.as_deref().filter(|k| is_gmail_id(k)) {
        if let Some(d) = inner
            .api
            .update_draft(key, &request.raw, thread.as_deref(), cancel)
            .await?
        {
            return Ok(SavedDraft { key: d.id });
        }
        // The key may be the draft's message id (drafts made elsewhere are
        // known to the engine by their message).
        if let Some(draft_id) = draft_of_message(inner, key, cancel).await?
            && let Some(d) = inner
                .api
                .update_draft(&draft_id, &request.raw, thread.as_deref(), cancel)
                .await?
        {
            return Ok(SavedDraft { key: d.id });
        }
    }
    let d = inner
        .api
        .create_draft(&request.raw, thread.as_deref(), cancel)
        .await?;
    if !is_gmail_id(&d.id) {
        return Err(
            ProviderError::transient("Gmail sent an unreadable response.")
                .with_diagnostic("draft:id"),
        );
    }
    Ok(SavedDraft { key: d.id })
}

/// Removes a draft by draft id or by its message id. Unknown keys are a
/// no-op. Only `drafts.delete` is used, which removes nothing but a draft.
pub(crate) async fn delete_draft(
    inner: &Inner,
    key: &str,
    cancel: &CancellationToken,
) -> Result<(), ProviderError> {
    if !is_gmail_id(key) {
        return Ok(());
    }
    if inner.api.delete_draft(key, cancel).await? {
        return Ok(());
    }
    if let Some(draft_id) = draft_of_message(inner, key, cancel).await? {
        inner.api.delete_draft(&draft_id, cancel).await?;
    }
    Ok(())
}

fn rejected(category: ErrorCategory, message: &str) -> SendOutcome {
    SendOutcome {
        status: SendStatus::Rejected,
        sent_copy: SentCopy::None,
        rejected_recipients: Vec::new(),
        error: Some(OutcomeError {
            category,
            message: message.to_owned(),
        }),
    }
}

/// Adds a `Bcc:` field for envelope recipients that no header names, so
/// Gmail (which delivers to the To, Cc and Bcc fields) reaches them. Gmail
/// does not show Bcc to recipients.
fn with_bcc(raw: &[u8], extra: &[String]) -> Vec<u8> {
    if extra.is_empty() {
        return raw.to_vec();
    }
    let crlf = raw.windows(2).any(|w| w == b"\r\n");
    let mut out = Vec::with_capacity(raw.len() + 64);
    out.extend_from_slice(b"Bcc: ");
    out.extend_from_slice(extra.join(", ").as_bytes());
    out.extend_from_slice(if crlf { b"\r\n" } else { b"\n" });
    out.extend_from_slice(raw);
    out
}

#[allow(clippy::too_many_lines)] // the checks read best in order
pub(crate) async fn send(
    inner: &Inner,
    request: SendRequest,
    cancel: &CancellationToken,
) -> Result<SendOutcome, ProviderError> {
    let identities = identities(inner, cancel).await?;
    let Some(identity) = identities
        .iter()
        .find(|i| i.key.eq_ignore_ascii_case(&request.identity_key))
    else {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "This sender address is not available for this Gmail account.",
        ));
    };
    if !identity.provider_confirmed {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "Gmail has not confirmed this sender address. Verify it in Gmail's settings first.",
        ));
    }
    if !request
        .envelope
        .from
        .eq_ignore_ascii_case(&identity.address)
    {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "The envelope sender does not match the selected identity.",
        ));
    }
    if request.raw.is_empty() {
        return Ok(rejected(ErrorCategory::Permanent, "The message is empty."));
    }
    if request.raw.len() > MAX_MESSAGE_BYTES {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "The message is too large for Gmail.",
        ));
    }
    let Some(parsed) = MessageParser::new().parse_headers(&request.raw) else {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "The message could not be read.",
        ));
    };
    let from_ok = parsed
        .from()
        .and_then(|f| f.first())
        .and_then(|m| m.address())
        .is_some_and(|a| a.eq_ignore_ascii_case(&identity.address));
    if !from_ok {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "The From address does not match the selected identity.",
        ));
    }
    let envelope: Vec<String> = request
        .envelope
        .to
        .iter()
        .map(|a| a.trim().to_ascii_lowercase())
        .collect();
    if envelope.is_empty() {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "The message has no recipients.",
        ));
    }
    if envelope.len() > MAX_RECIPIENTS {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "Gmail accepts at most 500 recipients per message.",
        ));
    }
    if !envelope.iter().all(|a| valid_address(a)) {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "A recipient address is not valid.",
        ));
    }
    let mut in_headers = BTreeSet::new();
    for list in [parsed.to(), parsed.cc(), parsed.bcc()]
        .into_iter()
        .flatten()
    {
        for m in list.mailboxes() {
            if let Some(a) = m.address() {
                in_headers.insert(a.trim().to_ascii_lowercase());
            }
        }
    }
    // Gmail delivers to the header recipients; refuse any the envelope does not name.
    if in_headers.iter().any(|a| !envelope.contains(a)) {
        return Ok(rejected(
            ErrorCategory::Permanent,
            "The message names recipients that are not in the envelope.",
        ));
    }
    let mut extra: Vec<String> = Vec::new();
    for a in &envelope {
        if !in_headers.contains(a) && !extra.contains(a) {
            extra.push(a.clone());
        }
    }
    let thread = thread_for(inner, &request.raw, cancel).await?;
    let raw = with_bcc(&request.raw, &extra);
    if cancel.is_cancelled() {
        return Err(ProviderError::cancelled());
    }
    match inner.api.send(&raw, thread.as_deref(), cancel).await {
        Ok(()) => {
            info!(
                op = "send",
                outcome = "accepted",
                threaded = thread.is_some(),
                "message submitted"
            );
            if let Some(draft) = request.draft_key.as_deref()
                && let Err(e) = delete_draft(inner, draft, cancel).await
            {
                warn!(op = "send", category = ?e.category, "the sent draft could not be removed");
            }
            Ok(SendOutcome {
                status: SendStatus::Accepted,
                sent_copy: SentCopy::Provider,
                rejected_recipients: Vec::new(),
                error: None,
            })
        }
        Err(CallError::MaybeApplied(e)) => {
            warn!(
                op = "send",
                outcome = "unknown",
                diagnostic = e.diagnostic.as_deref().unwrap_or(""),
                "submission outcome unknown"
            );
            Ok(SendOutcome {
                status: SendStatus::Unknown,
                // Had Gmail accepted it, Gmail saved the Sent copy itself.
                sent_copy: SentCopy::Provider,
                rejected_recipients: Vec::new(),
                error: Some(OutcomeError {
                    category: ErrorCategory::Ambiguous,
                    message: "Gmail may or may not have sent the message. Check the Sent folder before sending again.".to_owned(),
                }),
            })
        }
        Err(CallError::Failed(e)) => {
            if e.is_cancelled()
                || matches!(
                    e.category,
                    ErrorCategory::Auth
                        | ErrorCategory::RateLimited
                        | ErrorCategory::Transient
                        | ErrorCategory::Tls
                )
            {
                // Nothing was sent (no connection, or a definite refusal
                // that a retry may overcome).
                return Err(e);
            }
            warn!(op = "send", outcome = "rejected", category = ?e.category, diagnostic = e.diagnostic.as_deref().unwrap_or(""), "submission refused");
            Ok(rejected(e.category, &e.message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcc_is_prepended_in_the_message_line_style() {
        let out = with_bcc(
            b"From: a@example.test\r\n\r\nx",
            &["b@example.test".to_owned()],
        );
        assert!(out.starts_with(b"Bcc: b@example.test\r\nFrom:"));
        let out = with_bcc(
            b"From: a@example.test\n\nx",
            &["b@example.test".to_owned(), "c@example.test".to_owned()],
        );
        assert!(out.starts_with(b"Bcc: b@example.test, c@example.test\nFrom:"));
    }

    #[test]
    fn addresses_and_base64() {
        assert!(valid_address("a.b+c@example.test"));
        assert!(!valid_address("a@b@c"));
        assert!(!valid_address("x <a@example.test>"));
        assert!(!valid_address("a@example.test\r\nBcc: z@example.test"));
        assert_eq!(decode_base64url("aGk"), Some(b"hi".to_vec()));
        assert_eq!(decode_base64url("aGk="), Some(b"hi".to_vec()));
    }

    #[test]
    fn raw_header_unfolds() {
        let raw = b"Subject: a\r\nReferences: <a@x>\r\n <b@x>\r\nTo: z@x\r\n\r\nbody";
        assert_eq!(
            raw_header_value(raw, "references").as_deref(),
            Some("<a@x> <b@x>")
        );
    }
}
