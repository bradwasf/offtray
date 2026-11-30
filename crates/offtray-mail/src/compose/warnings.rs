//! Non-blocking compose warnings shown before sending.

use std::sync::LazyLock;

use regex::Regex;

use crate::html::quote::strip_quoted_text;
use crate::mime::{HtmlToTextOptions, html_to_text};
use crate::text::truncate_chars;

/// A warning the UI shows before sending; none of them blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposeWarning {
    /// The owner's own text mentions an attachment but there is none.
    MissingAttachment,
    BlankSubject,
    ManyRecipients,
    /// Attachments are large enough that providers may refuse the message.
    Oversize,
}

/// What [`compose_warnings`] looks at.
#[derive(Debug, Clone, Copy)]
pub struct ComposeWarningInput<'a> {
    pub subject: &'a str,
    pub text: Option<&'a str>,
    pub html: Option<&'a str>,
    /// Sizes of the attachments in bytes.
    pub attachment_sizes: &'a [u64],
    pub recipient_count: usize,
}

/// Thresholds of [`compose_warnings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposeWarningOptions {
    /// Default 25.
    pub many_recipients: usize,
    /// Total attachment bytes. Default 20 MiB (below common provider limits
    /// once base64-encoded).
    pub oversize_bytes: u64,
}

impl Default for ComposeWarningOptions {
    fn default() -> Self {
        Self {
            many_recipients: 25,
            oversize_bytes: 20 * 1024 * 1024,
        }
    }
}

/// Words that suggest an attachment, in several languages.
static ATTACHMENT_HINT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\battach(?:ed|ment|ments|ing)?\b",
        r"|\benclos(?:ed|ure)\b",
        r"|\bsee the file\b",
        r"|\banbei\b",
        r"|\bangeh(?:ä|ae)ngt\b",
        r"|\banhang\b",
        r"|\bpi(?:è|e)ce jointe\b",
        r"|\bci-joint\b",
        r"|\badjunt[oa]s?\b",
        r"|\ballegat[oi]\b",
        r"|\bbijlage\b",
        r"|\bbijgevoegd\b",
        r"|\bvedh(?:æ|ae)ft\b",
        r"|\bbifogad\b",
        r"|\bza(?:ł|l)(?:ą|a)cz(?:nik|eniu)\b",
    ))
    .ok()
});

fn mentions_attachment(value: &str) -> bool {
    ATTACHMENT_HINT
        .as_ref()
        .is_some_and(|re| re.is_match(value))
}

/// Non-blocking warnings: `MissingAttachment` (multilingual keywords in the
/// owner's own text, quoted history ignored), `BlankSubject`,
/// `ManyRecipients`, `Oversize`.
pub fn compose_warnings(
    input: &ComposeWarningInput<'_>,
    options: ComposeWarningOptions,
) -> Vec<ComposeWarning> {
    let mut warnings = Vec::new();
    if input.attachment_sizes.is_empty() {
        let own = match (input.text, input.html) {
            (Some(text), _) => text.to_owned(),
            (None, Some(html)) => html_to_text(
                html,
                HtmlToTextOptions {
                    skip_quotes: true,
                    max_chars: 200_000,
                    ..HtmlToTextOptions::default()
                },
            ),
            (None, None) => String::new(),
        };
        let body = strip_quoted_text(truncate_chars(&own, 200_000));
        if mentions_attachment(&body) || mentions_attachment(input.subject) {
            warnings.push(ComposeWarning::MissingAttachment);
        }
    }
    if input.subject.trim().is_empty() {
        warnings.push(ComposeWarning::BlankSubject);
    }
    if input.recipient_count >= options.many_recipients {
        warnings.push(ComposeWarning::ManyRecipients);
    }
    let total = input
        .attachment_sizes
        .iter()
        .fold(0u64, |acc, s| acc.saturating_add(*s));
    if total >= options.oversize_bytes {
        warnings.push(ComposeWarning::Oversize);
    }
    warnings
}
