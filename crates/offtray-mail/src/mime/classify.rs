//! Attachment preview classification. Only inert formats are previewable, and
//! only when the declared type AND the content's magic bytes agree.

use offtray_contracts::domain::AttachmentPreview;

/// The raster image types the reader may display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InertImageType {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl InertImageType {
    /// The canonical media type, e.g. `image/png`.
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }
}

/// Identifies an inert raster image by its magic bytes alone.
pub fn sniff_inert_image_type(content: &[u8]) -> Option<InertImageType> {
    if content.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some(InertImageType::Png)
    } else if content.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(InertImageType::Jpeg)
    } else if content.starts_with(b"GIF87a") || content.starts_with(b"GIF89a") {
        Some(InertImageType::Gif)
    } else if content.starts_with(b"RIFF") && content.get(8..12) == Some(b"WEBP") {
        Some(InertImageType::Webp)
    } else {
        None
    }
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_lowercase()
        || b.is_ascii_digit()
        || matches!(
            b,
            b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
        )
}

fn is_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.iter().all(|&b| is_token_char(b))
}

/// Lowercased `type/subtype` without parameters, or `None` when the value is
/// not a valid media type (at most 255 characters).
pub fn normalize_mime_type(value: &str) -> Option<String> {
    let essence = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if essence.len() > 255 {
        return None;
    }
    let (kind, subtype) = essence.split_once('/')?;
    (is_token(kind) && is_token(subtype)).then_some(essence)
}

/// The declared type mapped to the inert image type it claims to be.
pub fn declared_inert_image_type(mime_type: &str) -> Option<InertImageType> {
    match normalize_mime_type(mime_type)?.as_str() {
        "image/png" | "image/x-png" => Some(InertImageType::Png),
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Some(InertImageType::Jpeg),
        "image/gif" => Some(InertImageType::Gif),
        "image/webp" => Some(InertImageType::Webp),
        _ => None,
    }
}

const BINARY_SIGNATURES: &[&[u8]] = &[
    b"MZ",
    &[0x7f, b'E', b'L', b'F'],
    b"PK\x03\x04",
    b"%PDF-",
    &[0xca, 0xfe, 0xba, 0xbe],
    &[0xcf, 0xfa, 0xed, 0xfe],
    &[0xd0, 0xcf, 0x11, 0xe0],
    b"Rar!",
    &[0x1f, 0x8b],
];

const MARKUP_PREFIXES: &[&str] = &[
    "<!doctype",
    "<html",
    "<head",
    "<body",
    "<script",
    "<svg",
    "<?xml",
    "<iframe",
    "<object",
    "<meta",
    "<style",
    "<!--",
];

fn looks_like_safe_text(content: &[u8]) -> bool {
    if BINARY_SIGNATURES.iter().any(|sig| content.starts_with(sig)) {
        return false;
    }
    if sniff_inert_image_type(content).is_some() {
        return false;
    }
    let head = &content[..content.len().min(65_536)];
    if head.contains(&0) {
        return false;
    }
    let decoded = match std::str::from_utf8(head) {
        Ok(text) => text,
        // A cut inside a multi-byte sequence at the 64 KiB boundary is fine;
        // anything else is not UTF-8 text we want to preview.
        Err(e) if content.len() > head.len() && e.error_len().is_none() => {
            match std::str::from_utf8(&head[..e.valid_up_to()]) {
                Ok(text) => text,
                Err(_) => return false,
            }
        }
        Err(_) => return false,
    };
    let start: String = decoded
        .trim_start_matches('\u{feff}')
        .trim_start()
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    !MARKUP_PREFIXES.iter().any(|p| start.starts_with(p))
}

/// Decides how an attachment may be previewed. `Image`: PNG, JPEG, GIF or WebP
/// declared as such and matching its magic bytes. `Pdf`: declared
/// `application/pdf` starting with `%PDF-`. `Text`: declared `text/plain`,
/// valid UTF-8 without NUL bytes and not sniffable as markup or a known
/// binary. Everything else, including SVG, HTML, Office documents, scripts and
/// archives, is `None` (download only).
pub fn classify_attachment(mime_type: &str, content: &[u8]) -> AttachmentPreview {
    let Some(essence) = normalize_mime_type(mime_type) else {
        return AttachmentPreview::None;
    };
    if let Some(declared) = declared_inert_image_type(&essence) {
        return if sniff_inert_image_type(content) == Some(declared) {
            AttachmentPreview::Image
        } else {
            AttachmentPreview::None
        };
    }
    match essence.as_str() {
        "application/pdf" if content.starts_with(b"%PDF-") => AttachmentPreview::Pdf,
        "text/plain" if looks_like_safe_text(content) => AttachmentPreview::Text,
        _ => AttachmentPreview::None,
    }
}
