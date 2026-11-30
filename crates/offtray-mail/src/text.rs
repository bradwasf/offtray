//! Small string helpers shared by every module. Pure, no I/O.
//!
//! Lengths follow Rust semantics (`char`s or bytes) and are documented per
//! function. Hostile input may contain any code point, so every helper here is
//! total: no panics, bounded work.

use unicode_segmentation::UnicodeSegmentation;

/// C0 controls, DEL and C1 controls.
pub fn is_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}')
}

/// C0/C1 controls except TAB, LF and CR (for multi-line text).
pub fn is_control_except_whitespace(c: char) -> bool {
    is_control(c) && !matches!(c, '\t' | '\n' | '\r')
}

/// Bidirectional embedding, override and isolate controls plus the implicit
/// marks. They let a sender visually reorder a filename or display name
/// (`invoice\u{202e}fdp.exe` renders as `invoiceexe.pdf`).
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Invisible characters used for preheader padding and filename spoofing.
/// ZWJ (U+200D) is kept: emoji sequences and several scripts need it.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
    )
}

/// CR, LF and NUL: the characters that allow header injection.
pub fn has_header_injection(value: &str) -> bool {
    value.contains(['\r', '\n', '\0'])
}

pub fn has_control(value: &str) -> bool {
    value.chars().any(is_control)
}

/// At most `max` characters (Unicode scalar values) of `value`.
pub fn truncate_chars(value: &str, max: usize) -> &str {
    match value.char_indices().nth(max) {
        Some((at, _)) => &value[..at],
        None => value,
    }
}

/// At most `max_bytes` bytes of `value`, cut on a character boundary.
pub fn truncate_bytes(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// At most `max` user-perceived characters (extended grapheme clusters).
pub fn truncate_graphemes(value: &str, max: usize) -> &str {
    match value.grapheme_indices(true).nth(max) {
        Some((at, _)) => &value[..at],
        None => value,
    }
}

/// Minimal HTML escaping for text and double-quoted attribute values.
pub fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + value.len() / 8);
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Collapses whitespace runs (including NBSP) to single spaces and trims.
pub fn collapse_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for word in value.split(|c: char| c.is_whitespace() || c == '\u{a0}') {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Display-name cleanup: no controls, no bidi tricks, single spaces, bounded
/// to `max` characters.
pub fn clean_display_text(value: &str, max: usize) -> String {
    let replaced: String = value
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .map(|c| if is_control(c) { ' ' } else { c })
        .collect();
    let collapsed = collapse_whitespace(&replaced);
    truncate_chars(&collapsed, max).to_owned()
}

/// Replaces NUL with U+FFFD.
pub fn replace_nul(value: String) -> String {
    if value.contains('\0') {
        value.replace('\0', "\u{fffd}")
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_respects_boundaries() {
        assert_eq!(truncate_chars("héllo", 2), "hé");
        assert_eq!(truncate_bytes("héllo", 2), "h");
        assert_eq!(
            truncate_graphemes("a\u{1f468}\u{200d}\u{1f469}b", 2),
            "a\u{1f468}\u{200d}\u{1f469}"
        );
        assert_eq!(truncate_chars("", 3), "");
    }

    #[test]
    fn display_text_is_cleaned() {
        assert_eq!(
            clean_display_text("Bank\u{202e}Support\u{7}", 100),
            "BankSupport"
        );
        assert_eq!(clean_display_text("  a \t b  ", 100), "a b");
    }
}
