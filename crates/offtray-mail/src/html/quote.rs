//! Recognises quoted history in mail HTML and plain text. Detection only reads
//! markup and text; it never executes anything.

use std::sync::LazyLock;

use markup5ever_rcdom::Handle;
use regex::Regex;

use super::{children, get_attr, html_name, is_element, text_content};

/// Attribute the sanitizer sets on quoted history (value `1`).
pub const QUOTE_ATTR: &str = "data-offtray-quote";

/// Class names used by common clients for the quoted part of a reply or forward.
const QUOTE_CLASSES: &[&str] = &[
    "gmail_quote",
    "gmail_quote_container",
    "gmail_extra",
    "yahoo_quoted",
    "protonmail_quote",
    "moz-cite-prefix",
    "moz-forward-container",
    "outlookmessageheader",
    "apple-mail-quote",
    "zmail_extra",
    "tutanota_quote",
];

/// Element ids used by Outlook for the reply header and the quoted original.
const QUOTE_IDS: &[&str] = &[
    "divrplyfwdmsg",
    "appendonsend",
    "mail-editor-reference-message-container",
];

/// Attribution lines that introduce quoted history: localized variants of
/// "On <date>, <name> wrote:" plus separator lines. Lines are bounded to 700
/// characters before matching; the regex engine is linear-time.
static ATTRIBUTION_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:",
        r"On\b.+\bwrote:?",
        r"|Am\b.+\bschrieb\b.*:?",
        r"|Le\b.+\ba [ée]crit\s*:?",
        r"|El\b.+\bescribi[óo]\s*:?",
        r"|Il\b.+\bha scritto\s*:?",
        r"|Op\b.+\bschreef\b.*:?",
        r"|Em\b.+\bescreveu\s*:?",
        r"|-{2,}\s*Original Message\s*-{2,}",
        r"|-{2,}\s*Urspr[üu]ngliche Nachricht\s*-{2,}",
        r"|-{2,}\s*Message d'origine\s*-{2,}",
        r")$"
    ))
    .ok()
});

static OUTLOOK_RULE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^_{20,}$").ok());
static OUTLOOK_FROM: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:From|Von|De|Da|Van):").ok());
static HEADER_FROM: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:From|Von|De):\s").ok());
static HEADER_SENT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:Sent|Gesendet|Envoy[ée]|Date):\s").ok());

fn matches(re: &LazyLock<Option<Regex>>, value: &str) -> bool {
    re.as_ref().is_some_and(|re| re.is_match(value))
}

/// True for an "On ... wrote:"-style attribution or separator line.
pub fn is_attribution_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && trimmed.chars().count() <= 700 && matches(&ATTRIBUTION_LINE, trimmed)
}

fn class_tokens(el: &Handle) -> Vec<String> {
    get_attr(el, "class").map_or_else(Vec::new, |value| {
        value
            .to_lowercase()
            .split_ascii_whitespace()
            .map(|c| c.strip_prefix("x_").unwrap_or(c).to_owned())
            .collect()
    })
}

fn outlook_id(el: &Handle) -> Option<String> {
    get_attr(el, "id").map(|id| {
        let lower = id.to_lowercase();
        lower.strip_prefix("x_").unwrap_or(&lower).to_owned()
    })
}

/// True when the element itself is a quote container by tag, class or id.
/// [`QUOTE_ATTR`] does not count: it is this crate's output, and on input it
/// would let a sender hide text (review note I-1).
pub(crate) fn is_quote_container(el: &Handle) -> bool {
    let Some(name) = html_name(el) else {
        return false;
    };
    if &**name == "blockquote" {
        return true;
    }
    if class_tokens(el)
        .iter()
        .any(|c| QUOTE_CLASSES.contains(&c.as_str()))
    {
        return true;
    }
    outlook_id(el).is_some_and(|id| QUOTE_IDS.contains(&id.as_str()))
}

/// Outlook-style containers after which every following sibling is quoted history.
pub(crate) fn starts_trailing_quote(el: &Handle) -> bool {
    html_name(el).is_some()
        && outlook_id(el).is_some_and(|id| id == "divrplyfwdmsg" || id == "appendonsend")
}

/// For each child, the next element sibling after it (linear time).
pub(crate) fn next_element_siblings(kids: &[Handle]) -> Vec<Option<Handle>> {
    let mut out = vec![None; kids.len()];
    let mut next: Option<Handle> = None;
    for (i, kid) in kids.iter().enumerate().rev() {
        out[i].clone_from(&next);
        if is_element(kid) {
            next = Some(kid.clone());
        }
    }
    out
}

const ATTRIBUTION_TAGS: &[&str] = &["div", "p", "span"];
const INLINE_IN_ATTRIBUTION: &[&str] = &["a", "b", "strong", "i", "em", "span", "br", "font", "u"];

/// True for a short block whose whole text is an attribution line and whose
/// next element sibling is a quote container.
pub(crate) fn is_attribution_block(el: &Handle, next: Option<&Handle>) -> bool {
    let Some(name) = html_name(el) else {
        return false;
    };
    if !ATTRIBUTION_TAGS.contains(&&**name) {
        return false;
    }
    if !next.is_some_and(is_quote_container) {
        return false;
    }
    let only_inline = children(el).iter().all(|c| {
        !is_element(c) || html_name(c).is_some_and(|n| INLINE_IN_ATTRIBUTION.contains(&&**n))
    });
    if !only_inline {
        return false;
    }
    let text = text_content(el, 800);
    let collapsed: String = text
        .split(|c: char| c.is_whitespace() || c == '\u{a0}')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    is_attribution_line(&collapsed)
}

/// Removes quoted history from plain text: lines starting with `>` and
/// everything after an attribution line or an Outlook separator block.
pub fn strip_quoted_text(text: &str) -> String {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut kept: Vec<&str> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('>') {
            continue;
        }
        if is_attribution_line(trimmed) {
            break;
        }
        let next = lines.get(i + 1).map_or("", |l| l.trim());
        if matches(&OUTLOOK_RULE, trimmed) && matches(&OUTLOOK_FROM, next) {
            break;
        }
        if matches(&HEADER_FROM, trimmed) && matches(&HEADER_SENT, next) {
            break;
        }
        kept.push(line);
    }
    kept.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribution_lines() {
        assert!(is_attribution_line("On Mon, Ann wrote:"));
        assert!(is_attribution_line("Am 6. Jan. 2026 schrieb Ann:"));
        assert!(is_attribution_line("-----Original Message-----"));
        assert!(!is_attribution_line("Online we wrote nothing else today."));
        assert!(!is_attribution_line(""));
    }

    #[test]
    fn strips_quoted_plain_text() {
        assert_eq!(strip_quoted_text("Hi\n> old\nThere"), "Hi\nThere");
        assert_eq!(
            strip_quoted_text("Mine\n\nOn Mon, Ann wrote:\n> old"),
            "Mine\n"
        );
    }
}
