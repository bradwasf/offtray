//! Address parsing and validation for outgoing mail. Parsing uses
//! `mail-parser`'s address-list grammar; validation is deliberately stricter
//! than RFC 5322 because what we emit must be unambiguous to every receiving
//! system.

use std::collections::HashSet;
use std::sync::LazyLock;

use mail_parser::HeaderForm;
use offtray_contracts::domain::EmailAddress;
use regex::Regex;

use crate::text::{
    collapse_whitespace, has_control, has_header_injection, is_bidi_control, is_control,
};

/// The address field a problem was found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressField {
    From,
    To,
    Cc,
    Bcc,
    ReplyTo,
}

impl AddressField {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::To => "to",
            Self::Cc => "cc",
            Self::Bcc => "bcc",
            Self::ReplyTo => "replyTo",
        }
    }
}

/// Why an address was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressIssueCode {
    /// CR, LF or NUL in the name or address.
    HeaderInjection,
    InvalidAddress,
    /// SMTPUTF8 is not assumed.
    NonAsciiLocalPart,
    TooLong,
    InvalidName,
}

/// One rejected recipient, by position (never by value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AddressIssue {
    pub field: AddressField,
    pub index: usize,
    pub code: AddressIssueCode,
}

/// A display name contains an email address different from the real one (a
/// classic spoofing trick in pasted contacts). Non-blocking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AddressWarning {
    pub field: AddressField,
    pub index: usize,
}

static LOCAL_PART: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+)*$").ok()
});
static ADDRESS_IN_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"[^\s<>()"'@,;:]+@[^\s<>()"'@,;:]+\.[^\s<>()"'@,;:]+"#).ok());

fn valid_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Lowercased ASCII (punycode) form of a domain, or `None`: at least two
/// labels, LDH labels, an alphabetic or `xn--` top-level label, no address
/// literals.
pub fn normalize_domain(domain: &str) -> Option<String> {
    if domain.is_empty() || domain.len() > 253 || domain.starts_with('[') {
        return None;
    }
    let ascii = idna::domain_to_ascii(domain).ok()?.to_ascii_lowercase();
    if ascii.is_empty() || ascii.len() > 253 {
        return None;
    }
    let labels: Vec<&str> = ascii.split('.').collect();
    if labels.len() < 2 || !labels.iter().all(|l| valid_label(l)) {
        return None;
    }
    let tld = labels.last()?;
    let tld_ok = ((2..=63).contains(&tld.len()) && tld.bytes().all(|b| b.is_ascii_lowercase()))
        || tld
            .strip_prefix("xn--")
            .is_some_and(|rest| (1..=59).contains(&rest.len()));
    tld_ok.then_some(ascii)
}

/// Validates one address.
pub fn check_address(address: &EmailAddress) -> Result<(), AddressIssueCode> {
    let name = address.name.as_deref().unwrap_or("");
    if has_header_injection(&address.address) || has_header_injection(name) {
        return Err(AddressIssueCode::HeaderInjection);
    }
    if has_control(&address.address) {
        return Err(AddressIssueCode::InvalidAddress);
    }
    if has_control(name) {
        return Err(AddressIssueCode::InvalidName);
    }
    if name.chars().count() > 256 {
        return Err(AddressIssueCode::TooLong);
    }
    let value = address.address.trim();
    if value.is_empty() {
        return Err(AddressIssueCode::InvalidAddress);
    }
    if value.chars().count() > 320 {
        return Err(AddressIssueCode::TooLong);
    }
    let at = value.rfind('@').ok_or(AddressIssueCode::InvalidAddress)?;
    if at == 0 || at == value.len() - 1 {
        return Err(AddressIssueCode::InvalidAddress);
    }
    let (local, domain) = (&value[..at], &value[at + 1..]);
    if local.chars().count() > 64 {
        return Err(AddressIssueCode::TooLong);
    }
    if !local.is_ascii() {
        return Err(AddressIssueCode::NonAsciiLocalPart);
    }
    if !LOCAL_PART.as_ref().is_some_and(|re| re.is_match(local))
        || normalize_domain(domain).is_none()
    {
        return Err(AddressIssueCode::InvalidAddress);
    }
    Ok(())
}

/// Display-name cleanup for outgoing headers: no controls, no bidi
/// overrides, single spaces; `None` when nothing is left.
pub fn clean_outgoing_name(name: Option<&str>) -> Option<String> {
    let name = name?;
    let replaced: String = name
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .map(|c| if is_control(c) { ' ' } else { c })
        .collect();
    let cleaned = collapse_whitespace(&replaced);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn name_contains_other_address(address: &EmailAddress) -> bool {
    let Some(name) = &address.name else {
        return false;
    };
    let real = address.address.trim().to_lowercase();
    ADDRESS_IN_NAME.as_ref().is_some_and(|re| {
        re.find_iter(name)
            .any(|m| m.as_str().to_lowercase() != real)
    })
}

/// Recipient limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecipientLimits {
    /// Total recipients across To, Cc and Bcc. Default 300.
    pub max_recipients: usize,
    /// Per field (matches the API schema). Default 500.
    pub max_per_field: usize,
}

impl Default for RecipientLimits {
    fn default() -> Self {
        Self {
            max_recipients: 300,
            max_per_field: 500,
        }
    }
}

/// Result of [`validate_recipients`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipientValidation {
    /// True without issues and within the limits.
    pub ok: bool,
    /// De-duplicated (case-insensitive), cleaned recipients. To wins over Cc
    /// over Bcc.
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub total: usize,
    pub issues: Vec<AddressIssue>,
    pub warnings: Vec<AddressWarning>,
    pub too_many: bool,
}

/// Validates and de-duplicates outgoing recipients. Rejects CR/LF/NUL in any
/// name or address (header injection), other control characters, invalid or
/// overlong addresses, non-ASCII local parts and counts over the limits.
pub fn validate_recipients(
    to: &[EmailAddress],
    cc: &[EmailAddress],
    bcc: &[EmailAddress],
    limits: RecipientLimits,
) -> RecipientValidation {
    let mut out = RecipientValidation::default();
    let mut seen = HashSet::new();
    for (field, list) in [
        (AddressField::To, to),
        (AddressField::Cc, cc),
        (AddressField::Bcc, bcc),
    ] {
        if list.len() > limits.max_per_field {
            out.too_many = true;
        }
        for (index, address) in list.iter().take(limits.max_per_field).enumerate() {
            if let Err(code) = check_address(address) {
                out.issues.push(AddressIssue { field, index, code });
                continue;
            }
            if name_contains_other_address(address) {
                out.warnings.push(AddressWarning { field, index });
            }
            let value = address.address.trim().to_owned();
            if !seen.insert(value.to_lowercase()) {
                continue;
            }
            let cleaned = EmailAddress {
                name: clean_outgoing_name(address.name.as_deref()),
                address: value,
            };
            match field {
                AddressField::To => out.to.push(cleaned),
                AddressField::Cc => out.cc.push(cleaned),
                _ => out.bcc.push(cleaned),
            }
        }
    }
    out.total = out.to.len() + out.cc.len() + out.bcc.len();
    if out.total > limits.max_recipients {
        out.too_many = true;
    }
    out.ok = out.issues.is_empty() && !out.too_many;
    out
}

/// Replaces `;` separators outside quotes, comments and angle brackets with
/// commas (people type `a@x; b@y`).
fn normalize_separators(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    let mut comment = 0usize;
    let mut angle = false;
    let mut escaped = false;
    for c in text.chars() {
        if escaped {
            escaped = false;
            out.push(c);
            continue;
        }
        match c {
            '\\' if quoted || comment > 0 => escaped = true,
            '"' if comment == 0 => quoted = !quoted,
            '(' if !quoted => comment += 1,
            ')' if !quoted => comment = comment.saturating_sub(1),
            '<' if !quoted && comment == 0 => angle = true,
            '>' if !quoted && comment == 0 => angle = false,
            _ => {}
        }
        if c == ';' && !quoted && comment == 0 && !angle {
            out.push(',');
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses free-form address input (`Ann <ann@example.com>, bob@example.org`)
/// with `mail-parser`'s address-list parser. Groups are flattened; `;` is
/// accepted as a separator. Returns the valid, cleaned addresses and the
/// number of entries that failed validation (never echoed: callers must not
/// log the input).
pub fn parse_address_input(text: &str) -> (Vec<EmailAddress>, usize) {
    if text.is_empty() {
        return (Vec::new(), 0);
    }
    if has_header_injection(text) {
        return (Vec::new(), 1);
    }
    let bounded = crate::text::truncate_chars(text, 100_000);
    let mut field = Vec::with_capacity(bounded.len() + 3);
    field.push(b' ');
    field.extend_from_slice(normalize_separators(bounded).as_bytes());
    field.extend_from_slice(b"\r\n");
    let parsed = HeaderForm::Addresses.parse(&field);
    let mut addresses = Vec::new();
    let mut invalid = 0usize;
    if let Some(list) = parsed.value().as_address() {
        for mailbox in list.mailboxes() {
            let candidate = EmailAddress {
                name: mailbox.name().map(str::to_owned).filter(|n| !n.is_empty()),
                address: mailbox.address().unwrap_or("").to_owned(),
            };
            if check_address(&candidate).is_ok() {
                addresses.push(EmailAddress {
                    name: clean_outgoing_name(candidate.name.as_deref()),
                    address: candidate.address.trim().to_owned(),
                });
            } else {
                invalid += 1;
            }
        }
    }
    (addresses, invalid)
}
