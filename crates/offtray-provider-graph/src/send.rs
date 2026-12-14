//! The identity, drafts (`POST /me/messages` with MIME) and sending
//! (`POST /me/sendMail` with MIME; Graph saves the copy in Sent Items).
//!
//! Drafts are removed only with `DELETE /me/messages/{id}` after Graph
//! confirmed the item is a draft (`isDraft`); `DELETE` moves an item to
//! Recoverable Items and is never used for anything but drafts.

use std::collections::BTreeSet;

use mail_parser::MessageParser;
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, OutcomeError, ProviderError, ProviderIdentity, SaveDraftRequest, SavedDraft,
    SendOutcome, SendRequest, SendStatus, SentCopy,
};
use tracing::{info, warn};

use crate::adapter::Inner;
use crate::api::{CallError, STATE_SELECT, is_graph_id};
use crate::message::{message_key, parse_key};

/// Largest message submitted: Graph accepts requests of up to 4 MB, and a
/// MIME request carries the message base64-encoded (4/3 of its size).
pub(crate) const MAX_MESSAGE_BYTES: usize = 3_000_000;
/// Exchange Online's default recipient limit per message.
pub(crate) const MAX_RECIPIENTS: usize = 500;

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

/// The mailbox's own address, the only identity: Offtray does not request
/// the permissions needed to send as other addresses.
pub(crate) fn identities(inner: &Inner) -> Vec<ProviderIdentity> {
    vec![ProviderIdentity {
        key: inner.config.email_address.to_ascii_lowercase(),
        name: inner.config.display_name.clone(),
        address: inner.config.email_address.clone(),
        is_default: true,
        provider_confirmed: true,
    }]
}

fn too_large() -> ProviderError {
    ProviderError::permanent(
        "The message is larger than Microsoft Graph accepts for a MIME message (about 3 MB).",
    )
    .with_diagnostic("send:size")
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
    let wk = inner.well_known(cancel).await?;
    let created = inner.api.create_draft(&request.raw, cancel).await?;
    let folder = wk
        .drafts
        .clone()
        .or_else(|| created.parent_folder_id.clone())
        .filter(|f| is_graph_id(f));
    let (Some(folder), true) = (folder, is_graph_id(&created.id)) else {
        return Err(
            ProviderError::transient("Microsoft Graph sent an unreadable response.")
                .with_diagnostic("draft:id"),
        );
    };
    let key = message_key(&folder, &created.id);
    if let Some(old) = request.replace_key.as_deref()
        && old != key
        && let Err(e) = delete_draft(inner, old, cancel).await
    {
        // The new draft exists; failing now would make the engine save it
        // again. The old draft stays visible in Drafts.
        warn!(op = "save_draft", category = ?e.category, "the replaced draft could not be removed");
    }
    Ok(SavedDraft { key })
}

/// Removes a draft. Unknown keys and drafts already gone are a no-op; an
/// item that is not a draft is never removed.
pub(crate) async fn delete_draft(
    inner: &Inner,
    key: &str,
    cancel: &CancellationToken,
) -> Result<(), ProviderError> {
    let Some((_, id)) = parse_key(key) else {
        return Ok(());
    };
    let Some(current) = inner.api.get_message(id, STATE_SELECT, cancel).await? else {
        return Ok(());
    };
    if current.is_draft != Some(true) {
        return Err(ProviderError::permanent(
            "This message is not a draft, so it was not removed.",
        )
        .with_diagnostic("draft:not-a-draft"));
    }
    // Delete only the version that was checked: if the draft is sent or
    // edited elsewhere in between, Graph refuses (412 -> conflict) and the
    // item stays where the owner can see it. Without a usable etag the
    // delete could not be made conditional, so the draft is kept.
    let Some(etag) = current.etag.as_deref().filter(|e| is_etag(e)) else {
        warn!(op = "delete_draft", "no usable etag on the draft; kept");
        return Err(ProviderError::conflict(
            "The draft's version could not be confirmed, so it was not removed.",
        )
        .with_diagnostic("draft:no-etag"));
    };
    inner.api.delete_message(id, Some(etag), cancel).await?;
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
/// Graph (which delivers to the To, Cc and Bcc fields of a MIME message)
/// reaches them. Graph does not show Bcc to recipients.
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

/// Checks a send request; the message to submit, or the rejection.
fn prepare(inner: &Inner, request: &SendRequest) -> Result<Vec<u8>, SendOutcome> {
    let identity = identities(inner)
        .into_iter()
        .find(|i| i.key.eq_ignore_ascii_case(&request.identity_key))
        .ok_or_else(|| {
            rejected(
                ErrorCategory::Permanent,
                "This sender address is not available for this Microsoft account.",
            )
        })?;
    if !request
        .envelope
        .from
        .eq_ignore_ascii_case(&identity.address)
    {
        return Err(rejected(
            ErrorCategory::Permanent,
            "The envelope sender does not match the selected identity.",
        ));
    }
    if request.raw.is_empty() {
        return Err(rejected(ErrorCategory::Permanent, "The message is empty."));
    }
    let parsed = MessageParser::new()
        .parse_headers(&request.raw)
        .ok_or_else(|| rejected(ErrorCategory::Permanent, "The message could not be read."))?;
    let from_ok = parsed
        .from()
        .and_then(|f| f.first())
        .and_then(|m| m.address())
        .is_some_and(|a| a.eq_ignore_ascii_case(&identity.address));
    if !from_ok {
        return Err(rejected(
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
        return Err(rejected(
            ErrorCategory::Permanent,
            "The message has no recipients.",
        ));
    }
    if envelope.len() > MAX_RECIPIENTS {
        return Err(rejected(
            ErrorCategory::Permanent,
            "Microsoft accepts at most 500 recipients per message.",
        ));
    }
    if !envelope.iter().all(|a| valid_address(a)) {
        return Err(rejected(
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
    // Graph delivers to the header recipients; refuse any the envelope does not name.
    if in_headers.iter().any(|a| !envelope.contains(a)) {
        return Err(rejected(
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
    let raw = with_bcc(&request.raw, &extra);
    if raw.len() > MAX_MESSAGE_BYTES {
        return Err(rejected(ErrorCategory::Permanent, &too_large().message));
    }
    Ok(raw)
}

pub(crate) async fn send(
    inner: &Inner,
    request: SendRequest,
    cancel: &CancellationToken,
) -> Result<SendOutcome, ProviderError> {
    let raw = match prepare(inner, &request) {
        Ok(raw) => raw,
        Err(outcome) => return Ok(outcome),
    };
    if cancel.is_cancelled() {
        return Err(ProviderError::cancelled());
    }
    match inner.api.send_mail(&raw, cancel).await {
        Ok(()) => {
            info!(op = "send", outcome = "accepted", "message submitted");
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
                // Had Graph accepted it, Graph saved the Sent Items copy.
                sent_copy: SentCopy::Provider,
                rejected_recipients: Vec::new(),
                error: Some(OutcomeError {
                    category: ErrorCategory::Ambiguous,
                    message: "Microsoft may or may not have sent the message. Check Sent Items before sending again.".to_owned(),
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

/// One entity tag (RFC 9110 §8.8.3: an optional `W/`, then an opaque tag of
/// `etagc` characters between double quotes), bounded: it goes into
/// `If-Match` verbatim. `*` or a list would make the delete unconditional
/// or match other versions (§13.1.1), so anything else is refused and the
/// draft is kept.
fn is_etag(e: &str) -> bool {
    if e.len() > 256 {
        return false;
    }
    let tag = e.strip_prefix("W/").unwrap_or(e);
    let Some(opaque) = tag.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
        return false;
    };
    // etagc = %x21 / %x23-7E (obs-text is not accepted).
    opaque
        .bytes()
        .all(|b| b == 0x21 || (0x23..=0x7e).contains(&b))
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
        assert_eq!(with_bcc(b"x", &[]), b"x".to_vec());
    }

    /// Review follow-up: only a single entity tag may become `If-Match`.
    #[test]
    fn only_a_single_entity_tag_is_an_etag() {
        assert!(is_etag("\"CQAAABYAAAA\""));
        assert!(is_etag("W/\"CQAAABYAAAA+/=\""));
        assert!(is_etag("\"\""));
        for bad in [
            "",
            "*",
            "W/*",
            "\"a\", *",
            "\"a\", \"b\"",
            "\"a\",\"b\"",
            "CQAAABYAAAA",
            "W/CQAAABYAAAA",
            "\"",
            "\"a",
            "a\"",
            "w/\"a\"",
            " \"a\"",
            "\"a\" ",
            "\"a b\"",
            "\"a\u{e9}\"",
            "\"a\r\nX: y\"",
        ] {
            assert!(!is_etag(bad), "{bad:?} accepted");
        }
        let long = format!("\"{}\"", "a".repeat(254));
        assert!(is_etag(&long));
        assert!(!is_etag(&format!("\"{}\"", "a".repeat(255))));
    }

    #[test]
    fn addresses() {
        assert!(valid_address("a.b+c@example.test"));
        assert!(!valid_address("a@b@c"));
        assert!(!valid_address("a@example.test\r\nBcc: z@example.test"));
    }
}
