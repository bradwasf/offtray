//! Quoted content for replies and forwards.

use jiff::tz::TimeZone;
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;

use super::{SanitizeEmailOptions, sanitize_compose_html, sanitize_email_html};
use crate::mime::{HtmlToTextOptions, html_to_text};
use crate::text::{escape_html, truncate_chars};
use crate::time::{format_attribution_date, time_zone};

/// What a quote is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteKind {
    Reply,
    Forward,
}

/// The parts of a received message a quote needs.
#[derive(Debug, Clone, Copy)]
pub struct QuoteSource<'a> {
    pub from: Option<&'a EmailAddress>,
    pub date: Option<Instant>,
    pub subject: &'a str,
    pub to: &'a [EmailAddress],
    pub cc: &'a [EmailAddress],
    pub text: Option<&'a str>,
    /// Original (unsanitized) HTML. It is sanitized here; remote images never
    /// survive.
    pub html: Option<&'a str>,
}

/// A quote as plain text and as safe HTML within the compose allowlist (no
/// images, no remote resources).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotedContent {
    pub text: String,
    pub html: String,
}

/// `Name <address>`, or the address alone, or `Unknown sender`.
pub fn format_address(address: Option<&EmailAddress>) -> String {
    match address {
        None => "Unknown sender".to_owned(),
        Some(a) => match &a.name {
            Some(name) => format!("{name} <{}>", a.address),
            None => a.address.clone(),
        },
    }
}

fn text_to_html(text: &str) -> String {
    text.split('\n')
        .map(escape_html)
        .collect::<Vec<_>>()
        .join("<br>")
}

/// The quoted part of a reply or forward, as plain text and as safe HTML.
/// The source HTML is first sanitized for reading with remote images and
/// inline images disabled, then narrowed to the compose allowlist, so a
/// quote can never carry an image, a tracking pixel or any resource
/// reference. The attribution date is formatted in `timezone` (UTC when the
/// name is unknown). At most `max_quoted_chars` characters of body are quoted.
pub fn quote_for_reply(
    source: &QuoteSource<'_>,
    kind: QuoteKind,
    timezone: &str,
    max_quoted_chars: usize,
) -> QuotedContent {
    let body_text = match (source.text, source.html) {
        (Some(text), _) => truncate_chars(text, max_quoted_chars).to_owned(),
        (None, Some(html)) => html_to_text(
            html,
            HtmlToTextOptions {
                max_chars: max_quoted_chars,
                ..HtmlToTextOptions::default()
            },
        ),
        (None, None) => String::new(),
    }
    .replace("\r\n", "\n")
    .replace('\r', "\n");
    let body_html = match source.html {
        Some(html) => {
            let read = sanitize_email_html(html, &SanitizeEmailOptions::default());
            sanitize_compose_html(&read.html)
        }
        None => text_to_html(&body_text),
    };
    let tz = time_zone(timezone).unwrap_or(TimeZone::UTC);
    let date = source.date.and_then(|d| format_attribution_date(d, &tz));
    let from = format_address(source.from);

    match kind {
        QuoteKind::Forward => {
            let mut lines = vec![
                "---------- Forwarded message ---------".to_owned(),
                format!("From: {from}"),
            ];
            if let Some(date) = &date {
                lines.push(format!("Date: {date}"));
            }
            lines.push(format!("Subject: {}", source.subject));
            if !source.to.is_empty() {
                let to: Vec<String> = source.to.iter().map(|a| format_address(Some(a))).collect();
                lines.push(format!("To: {}", to.join(", ")));
            }
            if !source.cc.is_empty() {
                let cc: Vec<String> = source.cc.iter().map(|a| format_address(Some(a))).collect();
                lines.push(format!("Cc: {}", cc.join(", ")));
            }
            let header = lines.join("\n");
            QuotedContent {
                text: format!("{header}\n\n{body_text}"),
                html: sanitize_compose_html(&format!(
                    "<div>{}</div><br><div>{body_html}</div>",
                    text_to_html(&header)
                )),
            }
        }
        QuoteKind::Reply => {
            let attribution = match &date {
                Some(date) => format!("On {date}, {from} wrote:"),
                None => format!("{from} wrote:"),
            };
            let quoted: Vec<String> = body_text
                .split('\n')
                .map(|line| {
                    if line.is_empty() {
                        ">".to_owned()
                    } else {
                        format!("> {line}")
                    }
                })
                .collect();
            QuotedContent {
                text: format!("{attribution}\n{}", quoted.join("\n")),
                html: sanitize_compose_html(&format!(
                    "<div>{}</div><blockquote>{body_html}</blockquote>",
                    escape_html(&attribution)
                )),
            }
        }
    }
}
