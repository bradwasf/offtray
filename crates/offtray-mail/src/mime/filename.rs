//! Attachment filename sanitizing.

use unicode_normalization::UnicodeNormalization;

use crate::text::{is_bidi_control, is_control, is_invisible, truncate_bytes, truncate_chars};

/// Default cap in UTF-8 bytes: below the 255-byte limit of common filesystems
/// and the contract's 255-character limit.
pub const DEFAULT_FILENAME_MAX_BYTES: usize = 200;

/// Characters that are path separators or invalid in filenames on common platforms.
fn is_unsafe(c: char) -> bool {
    matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn clean(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut pending_space = false;
    for c in value.nfc() {
        if is_control(c) || is_bidi_control(c) || is_invisible(c) {
            continue;
        }
        if c.is_whitespace() || c == '\u{a0}' {
            pending_space = true;
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(if is_unsafe(c) { '_' } else { c });
    }
    if pending_space {
        out.push(' ');
    }
    trim_dots_and_spaces(&out).to_owned()
}

fn trim_dots_and_spaces(value: &str) -> &str {
    value.trim_matches(|c: char| c == '.' || c.is_whitespace())
}

fn is_windows_reserved(stem: &str) -> bool {
    let lower = stem.trim().to_lowercase();
    if matches!(
        lower.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    let mut chars = lower.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let rest: Vec<char> = chars.collect();
    (prefix == "com" || prefix == "lpt")
        && rest.len() == 1
        && (rest[0].is_ascii_digit() || matches!(rest[0], '\u{b9}' | '\u{b2}' | '\u{b3}'))
}

/// Makes an untrusted attachment filename safe to display and to offer as a
/// download name: NFC; control, bidi and invisible characters removed; path
/// separators and characters invalid on Windows replaced by `_`; whitespace
/// collapsed; no leading dots and no trailing dots or spaces; Windows reserved
/// device names prefixed with `_`; at most `max_bytes` UTF-8 bytes (at least
/// 16) keeping a short extension. Never returns an empty string: `fallback`
/// (itself cleaned) or `attachment` is used when nothing usable is left.
pub fn sanitize_filename_with(name: Option<&str>, fallback: &str, max_bytes: usize) -> String {
    let max_bytes = max_bytes.max(16);
    let fallback = {
        let cleaned = clean(fallback);
        if cleaned.is_empty() {
            "attachment".to_owned()
        } else {
            cleaned
        }
    };
    let mut value = name.map_or_else(String::new, |n| clean(truncate_chars(n, 4096)));
    if value.is_empty() {
        value.clone_from(&fallback);
    }

    let (mut base, mut ext) = match value.rfind('.') {
        Some(dot) if dot > 0 => (value[..dot].to_owned(), value[dot..].to_owned()),
        _ => (value.clone(), String::new()),
    };
    let ext_chars = ext.chars().count();
    if !(2..=17).contains(&ext_chars) {
        base.clone_from(&value);
        ext.clear();
    }
    let stem = base.split('.').next().unwrap_or(&base);
    if is_windows_reserved(stem) {
        base = format!("_{base}");
    }

    let base_budget = max_bytes.saturating_sub(ext.len());
    let mut base = truncate_bytes(&base, base_budget)
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();
    if base.is_empty() {
        base = fallback;
    }
    let joined = format!("{base}{ext}");
    let result = truncate_bytes(&joined, max_bytes);
    if result.is_empty() {
        "attachment".to_owned()
    } else {
        result.to_owned()
    }
}

/// [`sanitize_filename_with`] with the fallback `attachment` and the default
/// byte cap.
pub fn sanitize_filename(name: Option<&str>) -> String {
    sanitize_filename_with(name, "attachment", DEFAULT_FILENAME_MAX_BYTES)
}

/// A neutral fallback name for a part without a filename, e.g. `attachment.pdf`.
pub fn fallback_filename(mime_type: &str) -> String {
    let ext = match mime_type {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "application/pdf" => ".pdf",
        "text/plain" => ".txt",
        "text/html" => ".html",
        "text/calendar" => ".ics",
        "message/rfc822" | "message/global" => ".eml",
        _ => "",
    };
    format!("attachment{ext}")
}
