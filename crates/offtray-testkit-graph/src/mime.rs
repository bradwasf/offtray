//! Minimal RFC 5322 header handling for the fake: unfold the header block of
//! a stored message, read fields, find address and Message-ID tokens. Test
//! data is synthetic and well formed; this is not a production parser.

/// Unfolded `(name, value)` pairs of the header block, in order. Values are
/// raw (encoded words are not decoded).
pub fn header_fields(raw: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(raw);
    let head = match (text.find("\r\n\r\n"), text.find("\n\n")) {
        (Some(a), Some(b)) => &text[..a.min(b)],
        (Some(a), None) => &text[..a],
        (None, Some(b)) => &text[..b],
        (None, None) => &text[..],
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for line in head.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = out.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            out.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    out
}

/// First value of a header field (case-insensitive name).
pub fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The body after the header block (lossy text).
pub fn body_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let start = match (text.find("\r\n\r\n"), text.find("\n\n")) {
        (Some(a), Some(b)) if a <= b => a + 4,
        (Some(_) | None, Some(b)) => b + 2,
        (Some(a), None) => a + 4,
        (None, None) => text.len(),
    };
    text.get(start..).unwrap_or_default().to_owned()
}

/// `<...>` tokens of a Message-ID style field, as they appear.
pub fn msg_ids(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let after = &rest[start..];
        let Some(end) = after.find('>') else { break };
        out.push(after[..=end].to_owned());
        rest = &after[end + 1..];
    }
    out
}

/// Addresses of an address-list field: `<...>` tokens when present,
/// otherwise the comma-separated bare addresses. Lowercased.
pub fn addresses(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let address = match (part.rfind('<'), part.rfind('>')) {
            (Some(a), Some(b)) if a < b => &part[a + 1..b],
            _ => part,
        };
        let address = address.trim().to_ascii_lowercase();
        if address.contains('@') {
            out.push(address);
        }
    }
    out
}

/// Mailboxes of an address-list field as `(display name, address)`.
/// Addresses are kept as written; names lose surrounding quotes.
pub fn mailboxes(value: &str) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    let mut part = String::new();
    let mut quoted = false;
    let mut parts = Vec::new();
    for c in value.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                part.push(c);
            }
            ',' if !quoted => parts.push(std::mem::take(&mut part)),
            c => part.push(c),
        }
    }
    parts.push(part);
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, address) = match (part.rfind('<'), part.rfind('>')) {
            (Some(a), Some(b)) if a < b => {
                let name = part[..a].trim().trim_matches('"').trim();
                (
                    (!name.is_empty()).then(|| name.to_owned()),
                    part[a + 1..b].trim().to_owned(),
                )
            }
            _ => (None, part.to_owned()),
        };
        if address.contains('@') {
            out.push((name, address));
        }
    }
    out
}

/// A Graph-like `bodyPreview`: the first 255 characters of the body text,
/// whitespace collapsed.
pub fn body_preview(raw: &[u8]) -> String {
    body_text(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(255)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fields_and_addresses() {
        let raw = b"From: \"A\" <a@example.com>\r\nTo: b@example.com,\r\n \"C, D\" <C@Example.com>\r\nMessage-ID: <x@y>\r\n\r\nHello 'there'\r\n";
        let f = header_fields(raw);
        assert_eq!(field(&f, "message-id"), Some("<x@y>"));
        let to = addresses(field(&f, "to").unwrap_or_default());
        assert!(to.contains(&"b@example.com".to_owned()));
        assert_eq!(msg_ids("<a@b> <c@d>"), vec!["<a@b>", "<c@d>"]);
        assert_eq!(body_preview(raw), "Hello 'there'");
        let m = mailboxes(field(&f, "to").unwrap_or_default());
        assert_eq!(m[1], (Some("C, D".to_owned()), "C@Example.com".to_owned()));
    }
}
