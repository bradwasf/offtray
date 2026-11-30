//! URL validation for links and image sources in hostile HTML. Values arrive
//! entity-decoded (the HTML parser decodes them), so obfuscations such as
//! `&#106;avascript:` or `java&#x09;script:` are seen in their decoded form.

use std::collections::HashMap;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use regex::Regex;
use url::Url;

use crate::mime::{
    InertImageType, ParsedAttachment, declared_inert_image_type, sniff_inert_image_type,
};

/// Longest href or remote image URL kept.
pub const MAX_URL_LENGTH: usize = 4096;

/// C0/C1 controls, DEL and the Unicode line/paragraph separators.
fn forbidden_in_url(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}')
}

/// The URL standard strips leading/trailing C0 controls and spaces; only
/// spaces are stripped here and everything else is rejected, so nothing is
/// "repaired" silently.
fn trim_url(value: &str) -> &str {
    value.trim_matches(' ')
}

fn has_scheme(value: &str) -> bool {
    let mut chars = value.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return false;
        }
    }
    false
}

/// The normalized absolute href for an `http:`, `https:` or `mailto:` link,
/// or `None`. Relative and protocol-relative URLs are rejected: inside an
/// `srcdoc` frame they would resolve against the application's own origin.
/// Embedded credentials are kept (normalized and visible) so the UI can show
/// the real destination. WHATWG URL parsing (the `url` crate) does the
/// normalization.
pub fn sanitize_link_href(value: &str) -> Option<String> {
    let trimmed = trim_url(value);
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LENGTH || trimmed.chars().any(forbidden_in_url)
    {
        return None;
    }
    if !has_scheme(trimmed) {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    match url.scheme() {
        "http" | "https" => {
            if url.host_str().is_none_or(str::is_empty) {
                return None;
            }
        }
        "mailto" => {
            if url.path().is_empty() && url.query().is_none_or(str::is_empty) {
                return None;
            }
        }
        _ => return None,
    }
    let href = url.as_str();
    if href.len() > MAX_URL_LENGTH || href.chars().any(forbidden_in_url) {
        return None;
    }
    Some(href.to_owned())
}

/// An inline part the caller can turn into a `data:` URI.
#[derive(Clone, Copy)]
pub struct InlineImage<'a> {
    /// Declared media type of the part.
    pub mime_type: &'a str,
    pub content: &'a [u8],
}

impl std::fmt::Debug for InlineImage<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineImage")
            .field("mime_type", &self.mime_type)
            .field("len", &self.content.len())
            .finish()
    }
}

/// Inline parts by Content-ID. Only these can become `data:` images, and only
/// when they are validated inert rasters.
#[derive(Debug, Clone, Default)]
pub struct InlineImages<'a> {
    by_id: HashMap<String, InlineImage<'a>>,
}

impl<'a> InlineImages<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a part; `content_id` may carry angle brackets.
    pub fn insert(&mut self, content_id: &str, image: InlineImage<'a>) {
        self.by_id.insert(content_id_key(content_id), image);
    }

    /// Every attachment with a Content-ID (validation happens on use).
    pub fn from_attachments(attachments: &'a [ParsedAttachment<'_>]) -> Self {
        let mut out = Self::new();
        for a in attachments {
            if let Some(cid) = &a.content_id {
                out.insert(
                    cid,
                    InlineImage {
                        mime_type: &a.mime_type,
                        content: &a.content,
                    },
                );
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    fn get(&self, content_id: &str) -> Option<&InlineImage<'a>> {
        self.by_id.get(&content_id_key(content_id))
    }
}

/// Content-ID lookup key: no angle brackets, percent-decoded, lowercase.
pub fn content_id_key(value: &str) -> String {
    let trimmed = value.trim();
    let decoded = percent_decode(trimmed).unwrap_or_else(|| trimmed.to_owned());
    let inner = decoded.trim();
    let inner = inner.strip_prefix('<').unwrap_or(inner);
    let inner = inner.strip_suffix('>').unwrap_or(inner);
    inner.trim().to_lowercase()
}

/// Strict percent-decoding into UTF-8; `None` on malformed input.
fn percent_decode(value: &str) -> Option<String> {
    if !value.contains('%') {
        return Some(value.to_owned());
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What happens to an `<img src>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSrcDecision {
    /// A validated raster as a canonical `data:` URI of `bytes` decoded bytes.
    Data { src: String, bytes: usize },
    /// Remote images were allowed and this is a credential-free `https:` URL.
    RemoteAllowed { src: String },
    /// A remote source (`http:`, `https:`, protocol-relative) that was blocked.
    RemoteBlocked,
    /// Anything else: dropped, never fetched.
    Dropped,
}

/// Inputs of [`decide_image_src`].
#[derive(Debug, Clone, Copy)]
pub struct ImageSrcContext<'c, 'a> {
    pub allow_remote_images: bool,
    pub inline_images: &'c InlineImages<'a>,
    pub max_inline_image_bytes: usize,
}

static B64: LazyLock<GeneralPurpose> = LazyLock::new(|| {
    GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    )
});

static DATA_IMAGE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^data:(image/(?:png|jpeg|gif|webp));base64,([A-Za-z0-9+/]+={0,2})$").ok()
});

/// Encodes validated inert raster bytes as a canonical `data:` URI.
pub fn inert_image_data_uri(
    content: &[u8],
    declared: Option<InertImageType>,
    max_bytes: usize,
) -> Option<(String, usize)> {
    if content.is_empty() || content.len() > max_bytes {
        return None;
    }
    let sniffed = sniff_inert_image_type(content)?;
    if Some(sniffed) != declared {
        return None;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(content);
    Some((
        format!("data:{};base64,{b64}", sniffed.mime_type()),
        content.len(),
    ))
}

/// Decides what happens to an `<img src>`. `cid:` resolves only to a
/// validated inline raster supplied by the caller; a `data:` URI survives only
/// as a validated raster; `https:` survives only when remote images are
/// allowed; everything else (`http:` included when remote images are allowed,
/// relative and protocol-relative URLs) is dropped. Nothing is ever fetched.
pub fn decide_image_src(value: &str, ctx: &ImageSrcContext<'_, '_>) -> ImageSrcDecision {
    let trimmed = trim_url(value);
    if trimmed.is_empty() || trimmed.chars().any(forbidden_in_url) {
        return ImageSrcDecision::Dropped;
    }
    let lower_prefix: String = trimmed
        .chars()
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();

    if lower_prefix.starts_with("cid:") {
        let Some(image) = ctx.inline_images.get(&trimmed[4..]) else {
            return ImageSrcDecision::Dropped;
        };
        return match inert_image_data_uri(
            image.content,
            declared_inert_image_type(image.mime_type),
            ctx.max_inline_image_bytes,
        ) {
            Some((src, bytes)) => ImageSrcDecision::Data { src, bytes },
            None => ImageSrcDecision::Dropped,
        };
    }

    if lower_prefix.starts_with("data:") {
        // Base64 of the byte cap plus the prefix; checked before decoding.
        if trimmed.len() > ctx.max_inline_image_bytes.div_ceil(3) * 4 + 64 {
            return ImageSrcDecision::Dropped;
        }
        let Some(caps) = DATA_IMAGE.as_ref().and_then(|re| re.captures(trimmed)) else {
            return ImageSrcDecision::Dropped;
        };
        let (Some(kind), Some(payload)) = (caps.get(1), caps.get(2)) else {
            return ImageSrcDecision::Dropped;
        };
        let Ok(bytes) = B64.decode(payload.as_str()) else {
            return ImageSrcDecision::Dropped;
        };
        return match inert_image_data_uri(
            &bytes,
            declared_inert_image_type(kind.as_str()),
            ctx.max_inline_image_bytes,
        ) {
            Some((src, bytes)) => ImageSrcDecision::Data { src, bytes },
            None => ImageSrcDecision::Dropped,
        };
    }

    let remote = lower_prefix.starts_with("http:")
        || lower_prefix.starts_with("https:")
        || trimmed.starts_with("//");
    if !remote {
        return ImageSrcDecision::Dropped;
    }
    if !ctx.allow_remote_images || trimmed.len() > MAX_URL_LENGTH {
        return ImageSrcDecision::RemoteBlocked;
    }
    match Url::parse(trimmed) {
        Ok(url)
            if url.scheme() == "https"
                && url.host_str().is_some_and(|h| !h.is_empty())
                && url.username().is_empty()
                && url.password().is_none()
                && url.as_str().len() <= MAX_URL_LENGTH =>
        {
            ImageSrcDecision::RemoteAllowed {
                src: url.as_str().to_owned(),
            }
        }
        _ => ImageSrcDecision::RemoteBlocked,
    }
}

/// True for a value [`decide_image_src`] could have produced as `Data`.
pub(crate) fn is_canonical_data_image(value: &str) -> bool {
    let Some(caps) = DATA_IMAGE.as_ref().and_then(|re| re.captures(value)) else {
        return false;
    };
    let (Some(kind), Some(payload)) = (caps.get(1), caps.get(2)) else {
        return false;
    };
    if kind.as_str() != kind.as_str().to_ascii_lowercase() || !value.starts_with("data:") {
        return false;
    }
    let Ok(bytes) = B64.decode(payload.as_str()) else {
        return false;
    };
    sniff_inert_image_type(&bytes).is_some_and(|t| t.mime_type() == kind.as_str())
        && base64::engine::general_purpose::STANDARD.encode(&bytes) == payload.as_str()
}

/// True for a credential-free, canonical `https:` URL.
pub(crate) fn is_canonical_https_url(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.as_str() == value
            && url.host_str().is_some_and(|h| !h.is_empty())
            && url.username().is_empty()
            && url.password().is_none()
    })
}
