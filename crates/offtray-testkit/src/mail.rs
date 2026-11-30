//! Small, deterministic mail helpers for tests: compose a single-part
//! message, read a header, and decode every MIME part to text so content
//! checks (reserved domains) see through quoted-printable and base64.
//! Not a production parser.

use std::fmt::Write as _;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use offtray_contracts::domain::EmailAddress;

const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// RFC 5322 date in UTC (`Thu, 15 Jan 2026 12:00:00 +0000`).
pub fn rfc5322_date(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let weekday = usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0);
    let month = usize::try_from(m - 1).unwrap_or(0);
    format!(
        "{}, {d:02} {} {y:04} {:02}:{:02}:{:02} +0000",
        WEEKDAYS.get(weekday).copied().unwrap_or("Sun"),
        MONTHS.get(month).copied().unwrap_or("Jan"),
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn format_address(a: &EmailAddress) -> String {
    match a.name.as_deref() {
        Some(name) if !name.is_empty() && name.is_ascii() => {
            let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\" <{}>", a.address)
        }
        Some(name) if !name.is_empty() => format!(
            "=?utf-8?B?{}?= <{}>",
            STANDARD.encode(name.as_bytes()),
            a.address
        ),
        _ => a.address.clone(),
    }
}

/// A single-part `text/plain` message to compose.
#[derive(Debug, Clone)]
pub struct Compose<'a> {
    pub message_id: &'a str,
    pub date_ms: i64,
    pub from: &'a EmailAddress,
    pub to: &'a [EmailAddress],
    pub subject: &'a str,
    pub text: &'a str,
    pub in_reply_to: Option<&'a str>,
    pub references: &'a [String],
}

/// Complete RFC 5322 bytes with CRLF line endings (ASCII subject expected).
pub fn compose(m: &Compose<'_>) -> Vec<u8> {
    let mut out = String::new();
    let _ = write!(out, "From: {}\r\n", format_address(m.from));
    let to: Vec<String> = m.to.iter().map(format_address).collect();
    let _ = write!(out, "To: {}\r\n", to.join(", "));
    let _ = write!(out, "Subject: {}\r\n", m.subject);
    let _ = write!(out, "Date: {}\r\n", rfc5322_date(m.date_ms));
    let _ = write!(out, "Message-ID: {}\r\n", m.message_id);
    if let Some(parent) = m.in_reply_to {
        let _ = write!(out, "In-Reply-To: {parent}\r\n");
    }
    if !m.references.is_empty() {
        let _ = write!(out, "References: {}\r\n", m.references.join(" "));
    }
    out.push_str("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n");
    out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
    for line in m.text.lines() {
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

fn split_entity(raw: &[u8]) -> (&[u8], &[u8]) {
    for i in 0..raw.len() {
        if raw[i] == b'\n' {
            if raw.get(i + 1) == Some(&b'\n') {
                return (&raw[..i], &raw[i + 2..]);
            }
            if raw.get(i + 1) == Some(&b'\r') && raw.get(i + 2) == Some(&b'\n') {
                return (&raw[..i], &raw[i + 3..]);
            }
        }
    }
    (raw, &[])
}

/// Unfolded headers of the top-level entity: (lower-case name, value).
pub fn headers(raw: &[u8]) -> Vec<(String, String)> {
    let (block, _) = split_entity(raw);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in block.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let text = String::from_utf8_lossy(line);
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(text.trim());
            }
        } else if let Some((name, value)) = text.split_once(':') {
            out.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    out
}

/// First value of header `name` (case-insensitive).
pub fn header(raw: &[u8], name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    headers(raw)
        .into_iter()
        .find(|(n, _)| *n == lower)
        .map(|(_, v)| v)
}

fn param(value: &str, name: &str) -> Option<String> {
    value.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        (k.trim().eq_ignore_ascii_case(name)).then(|| v.trim().trim_matches('"').to_owned())
    })
}

fn decode_qp(body: &[u8]) -> Vec<u8> {
    let hex = |b: u8| {
        char::from(b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] == b'=' {
            if body.get(i + 1) == Some(&b'\r') && body.get(i + 2) == Some(&b'\n') {
                i += 3;
                continue;
            }
            if body.get(i + 1) == Some(&b'\n') {
                i += 2;
                continue;
            }
            if let (Some(h), Some(l)) = (
                body.get(i + 1).copied().and_then(hex),
                body.get(i + 2).copied().and_then(hex),
            ) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(body[i]);
        i += 1;
    }
    out
}

fn walk(entity: &[u8], depth: usize, out: &mut Vec<String>) {
    if depth > 64 || out.len() > 4096 {
        return;
    }
    let (block, body) = split_entity(entity);
    let hs = headers(block);
    let get = |n: &str| hs.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    let ct = get("content-type").unwrap_or_default();
    let mut header_text = String::new();
    for (k, v) in &hs {
        let _ = writeln!(header_text, "{k}: {v}");
    }
    out.push(header_text);
    if ct.to_ascii_lowercase().starts_with("multipart/") {
        if let Some(boundary) = param(&ct, "boundary") {
            let delimiter = format!("--{boundary}");
            let text = body;
            let mut starts = Vec::new();
            let mut pos = 0;
            while let Some(found) = find(&text[pos..], delimiter.as_bytes()) {
                let at = pos + found;
                starts.push(at);
                pos = at + delimiter.len();
            }
            for w in starts.windows(2) {
                let part = &text[w[0] + delimiter.len()..w[1]];
                let part = part
                    .strip_prefix(b"\r\n")
                    .or_else(|| part.strip_prefix(b"\n"))
                    .unwrap_or(part);
                walk(part, depth + 1, out);
            }
        }
        return;
    }
    let cte = get("content-transfer-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let decoded = match cte.as_str() {
        "base64" => {
            let compact: Vec<u8> = body
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            LENIENT.decode(compact).unwrap_or_else(|_| body.to_vec())
        }
        "quoted-printable" => decode_qp(body),
        _ => body.to_vec(),
    };
    if ct.to_ascii_lowercase().starts_with("message/rfc822") {
        walk(&decoded, depth + 1, out);
    }
    out.push(String::from_utf8_lossy(&decoded).into_owned());
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Every MIME part's headers and decoded body (base64 and
/// quoted-printable undone, nested messages included). Scanning these, not
/// the raw text, avoids hosts split by quoted-printable soft line breaks.
pub fn decoded_texts(raw: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    walk(raw, 0, &mut out);
    out
}
