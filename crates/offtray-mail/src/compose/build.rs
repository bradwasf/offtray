//! Builds outgoing RFC 5322 messages with `mail-builder`. Content is only
//! ever taken from memory.

use std::borrow::Cow;

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::message_id::MessageId as MessageIdHeader;
use mail_builder::headers::text::Text;
use mail_builder::mime::{BodyPart, MimePart};
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::Envelope;

use super::ComposeError;
use super::address::{
    AddressIssueCode, RecipientLimits, RecipientValidation, check_address, normalize_domain,
    validate_recipients,
};
use crate::mime::{
    HtmlToTextOptions, html_to_text, normalize_message_id, normalize_mime_type, sanitize_filename,
};
use crate::sanitize::sanitize_compose_html;

/// The sending identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingIdentity {
    pub name: Option<String>,
    pub address: String,
}

/// One attachment or inline part.
#[derive(Clone, Copy)]
pub struct OutgoingAttachment<'a> {
    pub filename: &'a str,
    pub mime_type: &'a str,
    pub content: &'a [u8],
    /// Content-ID (without brackets) of an inline part referenced from the HTML.
    pub content_id: Option<&'a str>,
    pub inline: bool,
}

impl std::fmt::Debug for OutgoingAttachment<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingAttachment")
            .field("mime_type", &self.mime_type)
            .field("len", &self.content.len())
            .field("inline", &self.inline)
            .finish_non_exhaustive()
    }
}

/// Where the Message-ID comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageIdChoice {
    /// An explicit `<left@right>` (drafts keep theirs across saves).
    Explicit(String),
    /// `<unique@identity-domain>`: `unique` comes from the caller's RNG (at
    /// least 16 random bytes, hex or base32), so this crate stays pure.
    Generate { unique: String },
}

/// Which copy is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildPurpose {
    /// Handed to the provider: the Bcc header is never written; the envelope
    /// still lists the Bcc recipients.
    Transmit,
    /// The Drafts/Sent copy kept for the owner: Bcc is written so the owner
    /// can see whom they blind-copied.
    Archive,
}

/// Limits of [`build_mime_message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildLimits {
    pub recipients: RecipientLimits,
    /// Generated message size in bytes. Default 25 MiB.
    pub max_message_bytes: usize,
    /// Default 998.
    pub max_subject_chars: usize,
    /// Default 100.
    pub max_attachments: usize,
}

impl Default for BuildLimits {
    fn default() -> Self {
        Self {
            recipients: RecipientLimits::default(),
            max_message_bytes: 25 * 1024 * 1024,
            max_subject_chars: 998,
            max_attachments: 100,
        }
    }
}

/// Everything a message is built from.
#[derive(Debug, Clone)]
pub struct BuildMimeInput<'a> {
    pub identity: &'a OutgoingIdentity,
    pub to: &'a [EmailAddress],
    pub cc: &'a [EmailAddress],
    pub bcc: &'a [EmailAddress],
    pub subject: &'a str,
    /// Plain body; derived from the HTML when `None`.
    pub text: Option<&'a str>,
    /// Rich body; passes [`sanitize_compose_html`] before use.
    pub html: Option<&'a str>,
    pub attachments: &'a [OutgoingAttachment<'a>],
    pub in_reply_to: Option<&'a str>,
    pub references: &'a [String],
    pub message_id: MessageIdChoice,
    pub date: Instant,
    pub purpose: BuildPurpose,
    pub limits: BuildLimits,
}

/// A built message.
#[derive(Clone, PartialEq, Eq)]
pub struct BuiltMessage {
    /// CRLF line endings.
    pub raw: Vec<u8>,
    /// `<left@right>`.
    pub message_id: String,
    /// From and every To, Cc and Bcc address (de-duplicated).
    pub envelope: Envelope,
}

impl std::fmt::Debug for BuiltMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltMessage")
            .field("raw", &format_args!("<{} bytes>", self.raw.len()))
            .field("envelope", &self.envelope)
            .finish_non_exhaustive()
    }
}

fn check_header_value(value: &str, field: &str) -> Result<(), ComposeError> {
    let bad = value
        .chars()
        .any(|c| matches!(c, '\0'..='\u{8}' | '\u{a}'..='\u{1f}' | '\u{7f}'));
    if bad {
        Err(ComposeError::HeaderInjection {
            field: field.to_owned(),
        })
    } else {
        Ok(())
    }
}

fn message_id_or_err(value: &str, field: &str) -> Result<String, ComposeError> {
    check_header_value(value, field)?;
    normalize_message_id(value).ok_or_else(|| ComposeError::InvalidMessageId {
        field: field.to_owned(),
    })
}

fn bare_id(id: &str) -> String {
    id.trim_start_matches('<').trim_end_matches('>').to_owned()
}

/// FNV-1a, 64 bit: a non-cryptographic hash for deterministic MIME
/// boundaries (uniqueness, not secrecy).
fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn is_cid_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.@".contains(c)
}

fn mailbox(a: &EmailAddress) -> Address<'static> {
    Address::new_address(a.name.clone(), a.address.clone())
}

fn address_list(list: &[EmailAddress]) -> Address<'static> {
    Address::new_list(list.iter().map(mailbox).collect())
}

/// Builds a complete message. Guarantees: no Bcc header in a
/// [`BuildPurpose::Transmit`] build while the envelope includes the Bcc
/// recipients; no `X-Mailer`, `User-Agent` or other client fingerprint; CRLF
/// line endings; RFC 2047 encoded headers and RFC 2231 filenames for
/// non-ASCII values; `multipart/alternative` when HTML is present (the HTML
/// passes the compose sanitizer), `multipart/related` for inline parts with
/// a Content-ID, `multipart/mixed` for attachments; deterministic output for
/// an explicit Message-ID and date (boundaries derive from them).
pub fn build_mime_message(input: &BuildMimeInput<'_>) -> Result<BuiltMessage, ComposeError> {
    let limits = input.limits;
    let (from_address, domain) = checked_identity(input.identity)?;
    let recipients = checked_recipients(input)?;

    check_header_value(input.subject, "subject")?;
    if input.subject.chars().count() > limits.max_subject_chars {
        return Err(ComposeError::TooLarge {
            field: Some("subject".to_owned()),
        });
    }
    let in_reply_to = input
        .in_reply_to
        .map(|v| message_id_or_err(v, "inReplyTo"))
        .transpose()?;
    let references = input
        .references
        .iter()
        .enumerate()
        .map(|(i, r)| message_id_or_err(r, &format!("references[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let message_id = match &input.message_id {
        MessageIdChoice::Explicit(id) => message_id_or_err(id, "messageId")?,
        MessageIdChoice::Generate { unique } => {
            message_id_or_err(&format!("<{unique}@{domain}>"), "messageId")?
        }
    };

    let html = input
        .html
        .map(sanitize_compose_html)
        .filter(|h| !h.is_empty());
    let text = match (input.text, &html) {
        (Some(t), _) => t.replace('\0', ""),
        (None, Some(h)) => html_to_text(h, HtmlToTextOptions::default()),
        (None, None) => String::new(),
    };
    if input.attachments.len() > limits.max_attachments {
        return Err(ComposeError::TooLarge {
            field: Some("attachments".to_owned()),
        });
    }
    let seed = fnv1a(format!("{message_id}\n{}", input.date).as_bytes());
    let body = mime_body(text, html, input.attachments, seed)?;

    let from = Address::new_address(
        input
            .identity
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        from_address.clone(),
    );
    let mut builder = MessageBuilder::new()
        .from(from)
        .date(input.date.as_millis().div_euclid(1000))
        .message_id(MessageIdHeader::new(bare_id(&message_id)))
        .subject(Text::new(input.subject.to_owned()));
    if !recipients.to.is_empty() {
        builder = builder.to(address_list(&recipients.to));
    }
    if !recipients.cc.is_empty() {
        builder = builder.cc(address_list(&recipients.cc));
    }
    if input.purpose == BuildPurpose::Archive && !recipients.bcc.is_empty() {
        builder = builder.bcc(address_list(&recipients.bcc));
    }
    if let Some(id) = &in_reply_to {
        builder = builder.in_reply_to(MessageIdHeader::new(bare_id(id)));
    }
    if !references.is_empty() {
        builder = builder.references(MessageIdHeader::new_list(
            references.iter().map(|r| bare_id(r)),
        ));
    }
    let raw = builder
        .body(body)
        .write_to_vec()
        .map_err(|_| ComposeError::BuildFailed)?;
    if raw.len() > limits.max_message_bytes {
        return Err(ComposeError::TooLarge { field: None });
    }

    let envelope_to = recipients
        .to
        .iter()
        .chain(&recipients.cc)
        .chain(&recipients.bcc)
        .map(|a| a.address.clone())
        .collect();
    Ok(BuiltMessage {
        raw,
        message_id,
        envelope: Envelope {
            from: from_address,
            to: envelope_to,
        },
    })
}

/// The trimmed From address and its punycoded domain.
fn checked_identity(identity: &OutgoingIdentity) -> Result<(String, String), ComposeError> {
    let as_address = EmailAddress {
        name: identity.name.clone(),
        address: identity.address.clone(),
    };
    match check_address(&as_address) {
        Ok(()) => {}
        Err(AddressIssueCode::HeaderInjection) => {
            return Err(ComposeError::HeaderInjection {
                field: "from".to_owned(),
            });
        }
        Err(_) => return Err(ComposeError::InvalidIdentity),
    }
    let from_address = identity.address.trim().to_owned();
    let domain = from_address
        .rsplit_once('@')
        .and_then(|(_, d)| normalize_domain(d))
        .ok_or(ComposeError::InvalidIdentity)?;
    Ok((from_address, domain))
}

fn checked_recipients(input: &BuildMimeInput<'_>) -> Result<RecipientValidation, ComposeError> {
    let recipients = validate_recipients(input.to, input.cc, input.bcc, input.limits.recipients);
    if let Some(issue) = recipients.issues.first() {
        let field = format!("{}[{}]", issue.field.as_str(), issue.index);
        return Err(if issue.code == AddressIssueCode::HeaderInjection {
            ComposeError::HeaderInjection { field }
        } else {
            ComposeError::InvalidAddress { field }
        });
    }
    if recipients.too_many {
        return Err(ComposeError::TooManyRecipients);
    }
    if input.purpose == BuildPurpose::Transmit && recipients.total == 0 {
        return Err(ComposeError::NoRecipients);
    }
    Ok(recipients)
}

/// text (+ HTML alternative) (+ related inline parts) (+ mixed attachments),
/// with boundaries derived from `seed`.
fn mime_body(
    text: String,
    html: Option<String>,
    attachments: &[OutgoingAttachment<'_>],
    seed: u64,
) -> Result<MimePart<'static>, ComposeError> {
    let boundary = |n: u32| format!("=_{seed:016x}{n:x}");
    let mut inline_parts = Vec::new();
    let mut attachment_parts = Vec::new();
    for (i, att) in attachments.iter().enumerate() {
        let content_id = att.content_id.map(|cid| {
            cid.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned()
        });
        if let Some(cid) = &content_id
            && (cid.is_empty() || cid.len() > 250 || !cid.chars().all(is_cid_char))
        {
            return Err(ComposeError::InvalidAttachment {
                field: format!("attachments[{i}]"),
            });
        }
        let mime_type = normalize_mime_type(att.mime_type)
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let disposition = if att.inline { "inline" } else { "attachment" };
        let mut part = MimePart::new(
            ContentType::new(mime_type),
            BodyPart::Binary(Cow::Owned(att.content.to_vec())),
        )
        .header(
            "Content-Disposition",
            ContentType::new(disposition)
                .attribute("filename", sanitize_filename(Some(att.filename))),
        );
        let related = att.inline && content_id.is_some() && html.is_some();
        if let Some(cid) = content_id {
            part = part.cid(cid);
        }
        if related {
            inline_parts.push(part);
        } else {
            attachment_parts.push(part);
        }
    }

    let text_part = MimePart::new(
        ContentType::new("text/plain").attribute("charset", "utf-8"),
        text,
    );
    let mut body = match html {
        Some(html) => MimePart::new(
            ContentType::new("multipart/alternative").attribute("boundary", boundary(1)),
            vec![
                text_part,
                MimePart::new(
                    ContentType::new("text/html").attribute("charset", "utf-8"),
                    html,
                ),
            ],
        ),
        None => text_part,
    };
    if !inline_parts.is_empty() {
        let mut parts = vec![body];
        parts.extend(inline_parts);
        body = MimePart::new(
            ContentType::new("multipart/related").attribute("boundary", boundary(2)),
            parts,
        );
    }
    if !attachment_parts.is_empty() {
        let mut parts = vec![body];
        parts.extend(attachment_parts);
        body = MimePart::new(
            ContentType::new("multipart/mixed").attribute("boundary", boundary(3)),
            parts,
        );
    }
    Ok(body)
}
