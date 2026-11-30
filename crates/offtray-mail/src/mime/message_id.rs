//! RFC 5322 msg-id handling. Header values are hostile: they may be absent,
//! duplicated, unbracketed, enormous or garbage. Normalized ids keep their
//! angle brackets (`<left@right>`, case preserved), as the contract requires.

use std::collections::HashSet;

/// Maximum length of one normalized msg-id including the angle brackets.
pub const MAX_MESSAGE_ID_LENGTH: usize = 250;

/// Input scanned by [`normalize_message_id`].
const MAX_SINGLE_SCAN: usize = 4096;
/// Longest candidate between angle brackets that is examined.
const MAX_CANDIDATE: usize = 1024;

/// Placeholder left parts some broken mailers emit for every message.
const JUNK_LEFT: &[&str] = &["", "0", "1", "null", "undefined", "none", "unknown", "nil"];

/// Printable ASCII except space, `"`, `(`, `)`, `,`, `:`, `;`, `<`, `>`,
/// `@`, `[`, `\`, `]` (dot-atom text plus `.`).
fn is_left_char(b: u8) -> bool {
    matches!(b, b'!' | b'#'..=b'\'' | b'*' | b'+' | b'-' | b'/'..=b'9' | b'=' | b'?' | b'A'..=b'Z' | b'^'..=b'~' | b'.')
}

fn is_right_char(b: u8) -> bool {
    is_left_char(b) || b == b'[' || b == b']'
}

fn valid_inner(inner: &str) -> Option<String> {
    if inner.len() < 3 || inner.len() > MAX_MESSAGE_ID_LENGTH - 2 {
        return None;
    }
    let at = inner.rfind('@')?;
    if at == 0 || at == inner.len() - 1 {
        return None;
    }
    let (left, right) = (&inner[..at], &inner[at + 1..]);
    if !left.bytes().all(is_left_char) || !right.bytes().all(is_right_char) {
        return None;
    }
    if JUNK_LEFT.contains(&left.to_ascii_lowercase().as_str()) {
        return None;
    }
    Some(format!("<{inner}>"))
}

/// Byte-bounded prefix on a char boundary.
fn bounded(value: &str, max: usize) -> &str {
    crate::text::truncate_bytes(value, max)
}

/// Candidates between `<` and `>` that contain no whitespace or nested
/// brackets, in order.
fn bracketed_candidates(value: &str) -> impl Iterator<Item = &str> {
    let mut rest = value;
    std::iter::from_fn(move || {
        loop {
            let open = rest.find('<')?;
            let after = &rest[open + 1..];
            let end = after
                .find(|c: char| c == '<' || c == '>' || c.is_whitespace())
                .unwrap_or(after.len());
            if after[end..].starts_with('>') && (1..=MAX_CANDIDATE).contains(&end) {
                rest = &after[end + 1..];
                return Some(&after[..end]);
            }
            rest = &after[end..];
            if rest.is_empty() {
                return None;
            }
        }
    })
}

/// The first valid msg-id in `value` in canonical `<left@right>` form. A bare
/// `left@right` without brackets (seen from broken mailers) is accepted. Case
/// is preserved: msg-ids compare case-sensitively.
pub fn normalize_message_id(value: &str) -> Option<String> {
    let value = bounded(value, MAX_SINGLE_SCAN);
    if let Some(candidate) = bracketed_candidates(value).next() {
        return valid_inner(candidate);
    }
    let bare = value.trim();
    if bare.contains(char::is_whitespace) {
        return None;
    }
    valid_inner(bare)
}

/// Every valid msg-id of a References / In-Reply-To value, in order and
/// de-duplicated. Scanning is bounded by `max_scan` bytes: of an oversized
/// value the head (thread root) and the tail (closest ancestors) are kept.
pub fn parse_message_id_list_bounded(value: &str, max_scan: usize) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    let owned;
    let scanned: &str = if value.len() > max_scan {
        let head_len = (max_scan / 4).min(4096);
        let head = bounded(value, head_len);
        let mut tail_start = value.len() - (max_scan - head_len);
        while !value.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        owned = format!("{head} {}", &value[tail_start..]);
        &owned
    } else {
        value
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for candidate in bracketed_candidates(scanned) {
        if let Some(id) = valid_inner(candidate)
            && seen.insert(id.clone())
        {
            out.push(id);
        }
    }
    if out.is_empty() {
        // Some mailers send unbracketed, whitespace- or comma-separated ids.
        for token in scanned.split(|c: char| c.is_whitespace() || c == ',') {
            if let Some(id) = valid_inner(token)
                && seen.insert(id.clone())
            {
                out.push(id);
            }
        }
    }
    out
}

/// [`parse_message_id_list_bounded`] with a 64 KiB scan bound.
pub fn parse_message_id_list(value: &str) -> Vec<String> {
    parse_message_id_list_bounded(value, 65_536)
}

/// Bounds a References list: keeps the first id (thread root) and the most
/// recent `max - 1` ids (closest ancestors), which is what threading needs.
pub fn bound_references(ids: &[String], max: usize) -> Vec<String> {
    if ids.len() <= max {
        return ids.to_vec();
    }
    match max {
        0 => Vec::new(),
        1 => ids.last().cloned().into_iter().collect(),
        _ => {
            let mut out = Vec::with_capacity(max);
            out.push(ids[0].clone());
            out.extend_from_slice(&ids[ids.len() - (max - 1)..]);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize_message_id("garbage"), None);
        assert_eq!(normalize_message_id("<>"), None);
        assert_eq!(normalize_message_id("<null@example.com>"), None);
        assert_eq!(normalize_message_id("<a b@example.com>"), None);
        assert_eq!(
            normalize_message_id(&format!("<{}@example.com>", "a".repeat(400))),
            None
        );
        assert_eq!(
            normalize_message_id("abc123@example.com").as_deref(),
            Some("<abc123@example.com>")
        );
        assert_eq!(
            normalize_message_id("  <Case.Kept@Example.COM> (comment)").as_deref(),
            Some("<Case.Kept@Example.COM>")
        );
    }

    #[test]
    fn lists() {
        assert_eq!(
            parse_message_id_list("a@example.com b@example.com"),
            vec!["<a@example.com>", "<b@example.com>"]
        );
        assert_eq!(
            parse_message_id_list("<a@x.test> <a@x.test>, <b@x.test> junk"),
            vec!["<a@x.test>", "<b@x.test>"]
        );
    }
}
