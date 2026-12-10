//! Topic detection and routing-rule values for app-only folders (ADR 0025).
//!
//! Pure and deterministic: the topic of a message comes from its header
//! signals (all untrusted, already bounded by the adapters) and the first
//! From address, never from a model and never from the network.
//!
//! Classification, first match wins:
//!
//! 1. `mailing_list`: `List-Post` present and not `NO`.
//! 2. `notification`: `Auto-Submitted` other than `no`, or a From local part
//!    in [`AUTOMATED_LOCAL_PARTS`].
//! 3. `newsletter`: `List-Unsubscribe` present, or `Precedence: bulk`.
//! 4. Otherwise no topic.

use offtray_contracts::folders::{FOLDER_RULE_VALUE_MAX, FolderRuleKind, Topic};
use offtray_contracts::provider::ProviderMessageHeaders;

/// From local parts that mark automated mail (compared ignoring ASCII case).
pub const AUTOMATED_LOCAL_PARTS: [&str; 9] = [
    "noreply",
    "no-reply",
    "donotreply",
    "do-not-reply",
    "notifications",
    "notification",
    "alerts",
    "alert",
    "mailer-daemon",
];

/// The first token of a header value: up to whitespace, `;` or a comment.
fn first_token(value: &str) -> &str {
    value
        .trim()
        .split(|c: char| c.is_whitespace() || c == ';' || c == '(')
        .next()
        .unwrap_or_default()
}

/// The local part of an address (before the last `@`), when it has one.
fn local_part(address: &str) -> Option<&str> {
    let (local, domain) = address.trim().rsplit_once('@')?;
    (!local.is_empty() && !domain.is_empty()).then_some(local)
}

/// The topic of a message from its header signals. See the module docs.
pub fn classify_topic(headers: &ProviderMessageHeaders) -> Option<Topic> {
    if headers.list_post {
        return Some(Topic::MailingList);
    }
    let auto_submitted = headers
        .auto_submitted
        .as_deref()
        .map(first_token)
        .is_some_and(|t| !t.is_empty() && !t.eq_ignore_ascii_case("no"));
    let automated_sender = headers
        .from
        .first()
        .and_then(|f| local_part(&f.address))
        .is_some_and(|local| {
            AUTOMATED_LOCAL_PARTS
                .iter()
                .any(|p| local.eq_ignore_ascii_case(p))
        });
    if auto_submitted || automated_sender {
        return Some(Topic::Notification);
    }
    let bulk = headers
        .precedence
        .as_deref()
        .map(first_token)
        .is_some_and(|t| t.eq_ignore_ascii_case("bulk"));
    if headers.list_unsubscribe || bulk {
        return Some(Topic::Newsletter);
    }
    None
}

/// Why a rule value was refused. Display-safe: never contains the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RuleValueError {
    #[error("must not be empty")]
    Empty,
    #[error("is too long")]
    TooLong,
    #[error("must be an email address")]
    NotAnAddress,
    #[error("must be a domain name without @")]
    NotADomain,
    #[error("must be newsletter, notification or mailing_list")]
    NotATopic,
}

/// A plausible hostname: 2 to 127 labels of 1-63 letters, digits or `-`
/// (not at either end), at most 253 bytes. Letters may be non-ASCII (an
/// internationalized domain as mail shows it); dots, `@`, `_`, `%`,
/// whitespace and controls are never part of a label.
fn is_hostname(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    (2..=127).contains(&labels.len())
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.chars().count() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

/// A plausible address: one `@`, a local part of 1-64 visible characters
/// without whitespace, quotes, angle brackets or commas, and a hostname.
fn is_address(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.chars().count() <= 64
        && local
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !"\"<>(),;:@[]\\".contains(c))
        && !local.starts_with('.')
        && !local.ends_with('.')
        && is_hostname(domain)
}

/// Normalize a rule value as the server stores it: trimmed and lowercased,
/// then checked for its kind (`sender`: a plausible address; `domain`: a
/// plausible hostname without `@` and without a trailing dot; `topic`: a
/// [`Topic`]).
pub fn normalize_rule_value(kind: FolderRuleKind, raw: &str) -> Result<String, RuleValueError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RuleValueError::Empty);
    }
    if trimmed.chars().map(char::len_utf16).sum::<usize>() > FOLDER_RULE_VALUE_MAX {
        return Err(RuleValueError::TooLong);
    }
    let value = trimmed.to_lowercase();
    match kind {
        FolderRuleKind::Sender => {
            let value = match value.rsplit_once('@') {
                Some((local, domain)) => format!("{local}@{}", domain.trim_end_matches('.')),
                None => value,
            };
            if is_address(&value) {
                Ok(value)
            } else {
                Err(RuleValueError::NotAnAddress)
            }
        }
        FolderRuleKind::Domain => {
            let value = value.trim_end_matches('.').to_owned();
            if !value.contains('@') && is_hostname(&value) {
                Ok(value)
            } else {
                Err(RuleValueError::NotADomain)
            }
        }
        FolderRuleKind::Topic => Topic::parse(&value)
            .map(|t| t.as_str().to_owned())
            .ok_or(RuleValueError::NotATopic),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use offtray_contracts::domain::EmailAddress;

    fn headers() -> ProviderMessageHeaders {
        ProviderMessageHeaders {
            from: vec![EmailAddress {
                name: None,
                address: "person@example.com".into(),
            }],
            ..ProviderMessageHeaders::default()
        }
    }

    fn with(f: impl FnOnce(&mut ProviderMessageHeaders)) -> Option<Topic> {
        let mut h = headers();
        f(&mut h);
        classify_topic(&h)
    }

    fn signals(fields: &[(&str, &str)]) -> Option<Topic> {
        with(|h| {
            for (n, v) in fields {
                h.apply_signal(n, v);
            }
        })
    }

    #[test]
    fn ordinary_mail_has_no_topic() {
        assert_eq!(classify_topic(&headers()), None);
        assert_eq!(classify_topic(&ProviderMessageHeaders::default()), None);
    }

    #[test]
    fn rules_apply_in_order() {
        // 1. A postable list beats everything else.
        assert_eq!(
            signals(&[
                ("List-Post", "<mailto:list@lists.example.org>"),
                ("Auto-Submitted", "auto-generated"),
                ("List-Unsubscribe", "<mailto:leave@lists.example.org>"),
                ("Precedence", "bulk"),
            ]),
            Some(Topic::MailingList)
        );
        // An announcement list (`List-Post: NO`) is not a mailing list.
        assert_eq!(
            signals(&[
                ("List-Post", "NO (posting not allowed on this list)"),
                ("List-Unsubscribe", "<https://lists.example.org/leave>"),
            ]),
            Some(Topic::Newsletter)
        );
        assert_eq!(signals(&[("List-Post", "  no ")]), None);
        // 2. Automated mail.
        assert_eq!(
            signals(&[
                ("Auto-Submitted", "auto-replied"),
                ("List-Unsubscribe", "<mailto:x@example.org>"),
            ]),
            Some(Topic::Notification)
        );
        assert_eq!(
            signals(&[("Auto-Submitted", "Auto-Generated; type=alert")]),
            Some(Topic::Notification)
        );
        assert_eq!(signals(&[("Auto-Submitted", "No")]), None);
        assert_eq!(signals(&[("Auto-Submitted", "no (manual)")]), None);
        for local in [
            "noreply",
            "No-Reply",
            "DONOTREPLY",
            "mailer-daemon",
            "alerts",
        ] {
            let t = with(|h| {
                h.from[0].address = format!("{local}@service.example.com");
                h.list_unsubscribe = true;
            });
            assert_eq!(t, Some(Topic::Notification), "{local}");
        }
        // Only the exact local part counts, not a prefix or a display name.
        for address in ["noreply-team@example.com", "alerts.desk@example.com"] {
            let t = with(|h| h.from[0].address = address.into());
            assert_eq!(t, None, "{address}");
        }
        let t = with(|h| h.from[0].name = Some("noreply".into()));
        assert_eq!(t, None);
        // Only the first From counts.
        let t = with(|h| {
            h.from.push(EmailAddress {
                name: None,
                address: "noreply@example.com".into(),
            });
        });
        assert_eq!(t, None);
        // 3. Bulk mail.
        assert_eq!(
            signals(&[("List-Unsubscribe", "<https://example.org/u>")]),
            Some(Topic::Newsletter)
        );
        assert_eq!(signals(&[("Precedence", "BULK")]), Some(Topic::Newsletter));
        assert_eq!(signals(&[("Precedence", "list")]), None);
        assert_eq!(signals(&[("Precedence", "junk")]), None);
        assert_eq!(signals(&[("Precedence", "bulky")]), None);
    }

    #[test]
    fn hostile_and_malformed_values_are_harmless() {
        // Empty and whitespace-only values are absent.
        assert_eq!(signals(&[("List-Unsubscribe", "   ")]), None);
        assert_eq!(signals(&[("Auto-Submitted", "\u{0}\r\n\t")]), None);
        assert_eq!(signals(&[("List-Post", "")]), None);
        // Controls and oversized values are bounded before classification.
        let huge = format!("bulk{}", "x".repeat(100_000));
        let mut h = headers();
        h.apply_signal("Precedence", &huge);
        assert!(h.precedence.as_ref().is_some_and(|p| p.len() <= 256));
        assert_eq!(classify_topic(&h), None);
        assert_eq!(
            signals(&[("Precedence", "bulk\u{0}\u{1b}[31m")]),
            Some(Topic::Newsletter)
        );
        // Header names are matched exactly (ignoring case), never by prefix.
        assert_eq!(signals(&[("X-List-Post", "<mailto:a@example.org>")]), None);
        assert_eq!(
            signals(&[("list-post ", "<mailto:a@example.org>")]),
            Some(Topic::MailingList)
        );
        // Odd From addresses never panic and never match.
        for address in [
            "",
            "@",
            "noreply@",
            "@example.com",
            "no reply@example.com",
            "\u{202e}noreply@example.com",
        ] {
            let t = with(|h| h.from[0].address = address.into());
            assert_eq!(t, None, "{address:?}");
        }
        // Unicode case folding does not turn look-alikes into a match.
        let t = with(|h| h.from[0].address = "nоreply@example.com".into()); // Cyrillic о
        assert_eq!(t, None);
        // The first occurrence of a field wins.
        assert_eq!(
            signals(&[
                ("Auto-Submitted", "no"),
                ("Auto-Submitted", "auto-generated")
            ]),
            None
        );
    }

    #[test]
    fn rule_values_are_normalized_and_checked() {
        use FolderRuleKind::{Domain, Sender, Topic as T};
        assert_eq!(
            normalize_rule_value(Sender, "  News@Example.ORG "),
            Ok("news@example.org".into())
        );
        assert_eq!(
            normalize_rule_value(Sender, "news@example.org."),
            Ok("news@example.org".into())
        );
        for bad in [
            "",
            "   ",
            "news",
            "news@",
            "@example.org",
            "a b@example.org",
            "news@example",
            "news@exa_mple.org",
            "\"x\"@example.org",
            "news@-bad.example.org",
            "x@y@example.org",
        ] {
            assert!(normalize_rule_value(Sender, bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            normalize_rule_value(Domain, " Shop.Example.COM. "),
            Ok("shop.example.com".into())
        );
        for bad in [
            "@example.com",
            "news@example.com",
            "example",
            "exa mple.com",
            "%.com",
            "a..example.com",
            ".example.com",
            "ex_ample.com",
            "*.example.com",
            "-a.example.com",
        ] {
            assert_eq!(
                normalize_rule_value(Domain, bad),
                Err(RuleValueError::NotADomain),
                "{bad:?}"
            );
        }
        assert_eq!(normalize_rule_value(Domain, ""), Err(RuleValueError::Empty));
        let long = format!("{}.example.com", "a".repeat(400));
        assert_eq!(
            normalize_rule_value(Domain, &long),
            Err(RuleValueError::TooLong)
        );
        assert_eq!(
            normalize_rule_value(T, " Mailing_List "),
            Ok("mailing_list".into())
        );
        assert_eq!(
            normalize_rule_value(T, "spam"),
            Err(RuleValueError::NotATopic)
        );
    }
}
