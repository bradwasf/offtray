//! Text armour for key, signature and sealed-key files: RFC 7468 style
//! ("PEM") with standard base64 (RFC 4648 section 4, padded) in lines of 64
//! characters.
//!
//! ```text
//! -----BEGIN <LABEL>-----
//! <base64, 64 characters per line, the last line shorter>
//! -----END <LABEL>-----
//! ```
//!
//! Parsing is strict about the label and the base64 and lenient only about
//! line endings (`\n` or `\r\n`) and blank lines around the block. Text
//! before or after the block is refused, so a file holds exactly one object.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::CryptoError;

/// Labels of the objects Offtray writes.
pub mod labels {
    pub const BACKUP_RECIPIENT_PUBLIC_KEY: &str = "OFFTRAY BACKUP RECIPIENT PUBLIC KEY";
    pub const BACKUP_RECIPIENT_PRIVATE_KEY: &str = "OFFTRAY BACKUP RECIPIENT PRIVATE KEY";
    pub const RELEASE_SIGNING_PUBLIC_KEY: &str = "OFFTRAY RELEASE SIGNING PUBLIC KEY";
    pub const RELEASE_SIGNING_PRIVATE_KEY: &str = "OFFTRAY RELEASE SIGNING PRIVATE KEY";
    pub const RELEASE_SIGNATURE: &str = "OFFTRAY RELEASE MANIFEST SIGNATURE";
}

/// Largest object accepted (sealed keys and signatures are a few KiB).
pub const MAX_ARMORED_BYTES: usize = 64 * 1024;

/// Encodes `bytes` under `label`.
pub fn armor(label: &str, bytes: &[u8]) -> String {
    let b64 = STANDARD.encode(bytes);
    let mut out = String::with_capacity(b64.len() + b64.len() / 64 + 2 * label.len() + 40);
    out.push_str("-----BEGIN ");
    out.push_str(label);
    out.push_str("-----\n");
    let mut rest = b64.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at(rest.len().min(64));
        out.push_str(line);
        out.push('\n');
        rest = tail;
    }
    out.push_str("-----END ");
    out.push_str(label);
    out.push_str("-----\n");
    out
}

/// Decodes an armoured object that must carry `label`.
pub fn dearmor(label: &str, text: &str) -> Result<Vec<u8>, CryptoError> {
    const E: CryptoError = CryptoError::Format("armoured file");
    if text.len() > MAX_ARMORED_BYTES {
        return Err(E);
    }
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let mut lines = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .skip_while(|l| l.is_empty());
    if lines.next() != Some(begin.as_str()) {
        return Err(E);
    }
    let mut b64 = String::new();
    let mut ended = false;
    for line in lines.by_ref() {
        if line == end {
            ended = true;
            break;
        }
        if line.len() > 64 || line.is_empty() {
            return Err(E);
        }
        b64.push_str(line);
    }
    if !ended || lines.any(|l| !l.is_empty()) {
        return Err(E);
    }
    STANDARD.decode(b64.as_bytes()).map_err(|_| E)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_strictness() {
        let data: Vec<u8> = (0..=255u8).cycle().take(300).collect();
        let text = armor("OFFTRAY TEST", &data);
        assert!(
            text.lines()
                .all(|l| l.len() <= 64 || l.starts_with("-----"))
        );
        assert_eq!(dearmor("OFFTRAY TEST", &text).unwrap(), data);
        assert_eq!(
            dearmor("OFFTRAY TEST", &text.replace('\n', "\r\n")).unwrap(),
            data
        );
        assert!(dearmor("OFFTRAY OTHER", &text).is_err());
        assert!(dearmor("OFFTRAY TEST", &format!("junk\n{text}")).is_err());
        assert!(dearmor("OFFTRAY TEST", &format!("{text}junk\n")).is_err());
        assert!(dearmor("OFFTRAY TEST", &text.replace("-----END", "x-----END")).is_err());
        let cut: String = text.lines().take(3).collect::<Vec<_>>().join("\n");
        assert!(dearmor("OFFTRAY TEST", &cut).is_err());
    }
}
