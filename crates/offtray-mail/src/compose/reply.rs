//! Prefills reply, reply-all and forward drafts from a parsed message.

use std::collections::HashSet;

use offtray_contracts::IdentityId;
use offtray_contracts::domain::{DraftKind, EmailAddress};

use super::subject::{forward_subject, reply_subject};
use crate::mime::{ParsedHeaders, ParsedMessage, bound_references};
use crate::sanitize::{QuoteKind, QuoteSource, QuotedContent, quote_for_reply};

/// Which draft to prefill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplyKind {
    Reply,
    ReplyAll,
    Forward,
}

impl ReplyKind {
    /// The contract's draft kind.
    pub const fn draft_kind(self) -> DraftKind {
        match self {
            Self::Reply => DraftKind::Reply,
            Self::ReplyAll => DraftKind::ReplyAll,
            Self::Forward => DraftKind::Forward,
        }
    }
}

/// An attachment of the source, by reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyAttachmentRef {
    pub part_ref: String,
    pub inline: bool,
}

/// The parts of a received message a reply needs.
#[derive(Debug, Clone, Copy)]
pub struct ReplySource<'a> {
    pub headers: &'a ParsedHeaders,
    pub text: Option<&'a str>,
    /// Original (unsanitized) HTML; quoted through the sanitizers.
    pub html: Option<&'a str>,
    pub attachments: &'a [ReplyAttachmentRef],
}

/// Collects what [`ReplySource`] borrows from a [`ParsedMessage`].
pub fn reply_attachment_refs(parsed: &ParsedMessage<'_>) -> Vec<ReplyAttachmentRef> {
    parsed
        .attachments
        .iter()
        .map(|a| ReplyAttachmentRef {
            part_ref: a.part_ref.clone(),
            inline: a.inline,
        })
        .collect()
}

impl<'a> ReplySource<'a> {
    /// A source from a parsed message and its attachment references (see
    /// [`reply_attachment_refs`]).
    pub fn from_parsed(
        parsed: &'a ParsedMessage<'_>,
        attachments: &'a [ReplyAttachmentRef],
    ) -> Self {
        Self {
            headers: &parsed.headers,
            text: parsed.text.as_deref().filter(|_| !parsed.text_from_html),
            html: parsed.html.as_deref(),
            attachments,
        }
    }
}

/// One of the account's sending identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyIdentity {
    pub id: IdentityId,
    pub address: String,
    pub name: Option<String>,
    pub is_default: bool,
}

/// Options of [`build_reply_draft`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyOptions {
    /// IANA timezone of the quote attribution. Default `UTC`.
    pub timezone: String,
    /// References kept (root plus most recent). Default 50.
    pub max_references: usize,
    /// Body characters quoted. Default 500,000.
    pub max_quoted_chars: usize,
}

impl Default for ReplyOptions {
    fn default() -> Self {
        Self {
            timezone: "UTC".to_owned(),
            max_references: 50,
            max_quoted_chars: 500_000,
        }
    }
}

/// A prefilled draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyDraft {
    pub kind: ReplyKind,
    /// The identity to send from; `None` when the account has none.
    pub identity_id: Option<IdentityId>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub subject: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub quoted: QuotedContent,
    /// For forwards: non-inline attachments of the source to carry over.
    pub forward_attachments: Vec<String>,
}

fn key(address: &str) -> String {
    address.trim().to_lowercase()
}

fn dedupe(list: &[EmailAddress], exclude: &mut HashSet<String>) -> Vec<EmailAddress> {
    let mut out = Vec::new();
    for a in list {
        let k = key(&a.address);
        if k.is_empty() || !exclude.insert(k) {
            continue;
        }
        out.push(EmailAddress {
            name: a.name.clone(),
            address: a.address.trim().to_owned(),
        });
    }
    out
}

/// The identity to reply from: the first of Delivered-To, X-Original-To,
/// Envelope-To, To and Cc that is one of the account's identities, else the
/// default identity, else the first one.
pub fn choose_reply_identity<'i>(
    headers: &ParsedHeaders,
    identities: &'i [ReplyIdentity],
) -> Option<&'i ReplyIdentity> {
    let candidates = headers
        .delivered_to
        .iter()
        .chain(&headers.x_original_to)
        .chain(&headers.envelope_to)
        .chain(headers.to.iter().map(|a| &a.address))
        .chain(headers.cc.iter().map(|a| &a.address));
    for candidate in candidates {
        let wanted = key(candidate);
        if let Some(found) = identities.iter().find(|i| key(&i.address) == wanted) {
            return Some(found);
        }
    }
    identities
        .iter()
        .find(|i| i.is_default)
        .or_else(|| identities.first())
}

/// Builds the prefilled draft for a reply, reply-all or forward.
/// - Reply goes to Reply-To when present, else From. Replying to a message
///   the owner sent goes to that message's original recipients.
/// - Reply-all adds the original To and Cc, never includes any of the
///   owner's own addresses, and de-duplicates (To wins over Cc).
/// - Subjects get `Re:`/`Fwd:` without stacking localized prefixes.
/// - In-Reply-To/References follow RFC 5322 for replies. Forwards carry no
///   thread headers, so ids of mail the new recipients never saw are not
///   leaked.
/// - Quotes are safe HTML (no images or remote references) and plain text.
pub fn build_reply_draft(
    source: &ReplySource<'_>,
    kind: ReplyKind,
    identities: &[ReplyIdentity],
    options: &ReplyOptions,
) -> ReplyDraft {
    let h = source.headers;
    let identity = choose_reply_identity(h, identities);
    let own: HashSet<String> = identities.iter().map(|i| key(&i.address)).collect();
    let from_owner = h.from.iter().any(|a| own.contains(&key(&a.address)));

    let mut to = Vec::new();
    let mut cc = Vec::new();
    if kind != ReplyKind::Forward {
        let primary: &[EmailAddress] = if from_owner {
            &h.to
        } else if !h.reply_to.is_empty() {
            &h.reply_to
        } else {
            &h.from
        };
        let sender_or_primary: &[EmailAddress] = if h.from.is_empty() { primary } else { &h.from };
        if kind == ReplyKind::Reply {
            let mut exclude = if from_owner {
                own.clone()
            } else {
                HashSet::new()
            };
            to = dedupe(primary, &mut exclude);
            if to.is_empty() {
                to = dedupe(sender_or_primary, &mut HashSet::new());
            }
        } else {
            let mut exclude = own.clone();
            let to_source: Vec<EmailAddress> = if from_owner {
                h.to.clone()
            } else {
                primary.iter().chain(&h.to).cloned().collect()
            };
            to = dedupe(&to_source, &mut exclude);
            cc = dedupe(&h.cc, &mut exclude);
            if to.is_empty() && cc.is_empty() {
                // A note to self: reply to the sender even though it is the owner.
                to = dedupe(sender_or_primary, &mut HashSet::new());
            } else if to.is_empty() {
                to = std::mem::take(&mut cc);
            }
        }
    }

    let max_refs = options.max_references.max(1);
    let (in_reply_to, references) = match (kind, &h.message_id) {
        (ReplyKind::Forward, _) => (None, Vec::new()),
        (_, Some(id)) => {
            let mut chain: Vec<String> =
                h.references.iter().filter(|r| *r != id).cloned().collect();
            chain.push(id.clone());
            (Some(id.clone()), bound_references(&chain, max_refs))
        }
        (_, None) => (None, bound_references(&h.references, max_refs)),
    };

    let quoted = quote_for_reply(
        &QuoteSource {
            from: h.from.first(),
            date: h.date,
            subject: &h.subject,
            to: &h.to,
            cc: &h.cc,
            text: source.text,
            html: source.html,
        },
        if kind == ReplyKind::Forward {
            QuoteKind::Forward
        } else {
            QuoteKind::Reply
        },
        &options.timezone,
        options.max_quoted_chars,
    );

    ReplyDraft {
        kind,
        identity_id: identity.map(|i| i.id.clone()),
        to,
        cc,
        bcc: Vec::new(),
        subject: if kind == ReplyKind::Forward {
            forward_subject(&h.subject)
        } else {
            reply_subject(&h.subject)
        },
        in_reply_to,
        references,
        quoted,
        forward_attachments: if kind == ReplyKind::Forward {
            source
                .attachments
                .iter()
                .filter(|a| !a.inline)
                .map(|a| a.part_ref.clone())
                .collect()
        } else {
            Vec::new()
        },
    }
}
