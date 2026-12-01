//! Attachment download and draft attachment upload.
//!
//! Downloads are `application/octet-stream` with `Content-Disposition:
//! attachment` and `nosniff`, unless `inline=true` was asked for **and** the
//! attachment's preview kind is image, PDF or text: then the exact inert
//! type is served inline inside a sandbox CSP. HTML and SVG are never served
//! inline, whatever the stored type says.

use std::fmt::Write as _;

use axum::body::Body;
use axum::response::Response;
use http::{HeaderName, HeaderValue, StatusCode, header};
use offtray_contracts::api::{AttachmentQuery, DraftPath, MessageAttachmentPath};
use offtray_contracts::domain::AttachmentPreview;
use offtray_engine::DraftAttachmentUpload;

use super::dispatch::Ctx;
use super::error::ApiFailure;
use super::handlers::{HandlerResult, ok};
use super::headers::INLINE_ATTACHMENT_CSP;
use super::request;

/// Image types that are safe to show inline (raster formats only).
const INLINE_IMAGES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
];

/// The inert type to serve inline, or `None` to download.
pub fn inline_type(preview: AttachmentPreview, mime_type: &str) -> Option<&'static str> {
    let essence = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match preview {
        AttachmentPreview::Image => INLINE_IMAGES.iter().find(|t| **t == essence).copied(),
        AttachmentPreview::Pdf if essence == "application/pdf" => Some("application/pdf"),
        AttachmentPreview::Text => Some("text/plain; charset=utf-8"),
        _ => None,
    }
}

/// RFC 5987 `attr-char`.
const fn is_attr_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
}

/// `Content-Disposition` for `filename` (RFC 6266 / RFC 5987): an ASCII
/// fallback in a quoted string plus the exact UTF-8 name percent-encoded.
/// Control characters, quotes, backslashes and path separators never reach
/// the header, so it cannot be split or injected.
pub fn content_disposition(disposition: &str, filename: &str) -> String {
    let cleaned: String = filename
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\') || is_bidi_control(c) {
                '_'
            } else {
                c
            }
        })
        .take(255)
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    let name = if cleaned.is_empty() {
        "attachment"
    } else {
        cleaned
    };
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' && c != '%' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(name.len() * 3);
    for b in name.bytes() {
        if is_attr_char(b) {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!("{disposition}; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
}

const CORP: HeaderName = HeaderName::from_static("cross-origin-resource-policy");

pub async fn get_attachment(ctx: &Ctx) -> HandlerResult {
    let path: MessageAttachmentPath = request::path(&ctx.params)?;
    let query: AttachmentQuery = request::query(&ctx.parts)?;
    // Both ids must match one stored attachment of that message.
    let (message, attachment) = (path.message_id.clone(), path.attachment_id.clone());
    let exists = ctx
        .state
        .store
        .read(move |rx| rx.messages().attachment(&message, &attachment, None))
        .await?
        .is_some();
    if !exists {
        return Err(ApiFailure::not_found());
    }
    let content = ctx
        .state
        .engine
        .open_attachment(&path.message_id, &path.attachment_id)
        .await?;
    let meta = &content.meta;
    let inline = if query.inline == Some(true) {
        inline_type(meta.preview, &meta.mime_type)
    } else {
        None
    };
    let mut response = Response::new(Body::from(content.content.clone()));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    let (content_type, disposition) = if let Some(inert) = inline {
        (inert, content_disposition("inline", &meta.filename))
    } else {
        (
            "application/octet-stream",
            content_disposition("attachment", &meta.filename),
        )
    };
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(INLINE_ATTACHMENT_CSP),
    );
    let mut value = HeaderValue::from_str(&disposition).map_err(|_| ApiFailure::internal())?;
    value.set_sensitive(true);
    headers.insert(header::CONTENT_DISPOSITION, value);
    headers.insert(CORP, HeaderValue::from_static("same-origin"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// The original source of a message, as a download only (F-10: offered for
/// messages too expensive to display). Same headers as an attachment
/// download: never inline, never sniffed.
pub async fn get_message_source(ctx: &Ctx) -> HandlerResult {
    let path: offtray_contracts::api::MessagePath = request::path(&ctx.params)?;
    let m = path.message_id.clone();
    let exists = ctx
        .state
        .store
        .read(move |rx| rx.messages().get(&m, None))
        .await?
        .is_some();
    if !exists {
        return Err(ApiFailure::not_found());
    }
    let bytes = ctx.state.engine.message_source(&path.message_id).await?;
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(INLINE_ATTACHMENT_CSP),
    );
    let disposition = content_disposition("attachment", "message.eml");
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).map_err(|_| ApiFailure::internal())?,
    );
    headers.insert(CORP, HeaderValue::from_static("same-origin"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// The uploaded file's name from the URI-encoded `X-Filename` header.
fn upload_filename(ctx: &Ctx) -> Result<String, ApiFailure> {
    let mut values = ctx.parts.headers.get_all("x-filename").iter();
    let (Some(raw), None) = (values.next(), values.next()) else {
        return Err(ApiFailure::invalid("X-Filename", "is required once"));
    };
    let raw = raw
        .to_str()
        .map_err(|_| ApiFailure::invalid("X-Filename", "must be URI-encoded"))?;
    let decoded = percent_decode(raw)
        .ok_or_else(|| ApiFailure::invalid("X-Filename", "must be URI-encoded UTF-8"))?;
    let name: String = decoded
        .chars()
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .collect();
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 255
        || name.chars().any(|c| c.is_control() || is_bidi_control(c))
        || name == "."
        || name == ".."
    {
        return Err(ApiFailure::invalid(
            "X-Filename",
            "must be 1-255 visible characters",
        ));
    }
    Ok(name.to_owned())
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3)?;
                let hex = std::str::from_utf8(hex).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// A plausible MIME type (`type/subtype`, token characters) or the default.
fn upload_mime_type(ctx: &Ctx) -> String {
    let token = |s: &str| {
        !s.is_empty()
            && s.len() <= 127
            && s.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'!' | b'#' | b'$' | b'&' | b'-' | b'^' | b'_' | b'.' | b'+'
                    )
            })
    };
    ctx.parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|v| v.split_once('/').is_some_and(|(t, s)| token(t) && token(s)))
        .unwrap_or_else(|| "application/octet-stream".to_owned())
}

pub async fn add_draft_attachment(ctx: &Ctx) -> HandlerResult {
    let path: DraftPath = request::path(&ctx.params)?;
    let filename = upload_filename(ctx)?;
    if ctx.body.is_empty() {
        return Err(ApiFailure::invalid("", "the file is empty"));
    }
    let upload = DraftAttachmentUpload {
        filename,
        mime_type: upload_mime_type(ctx),
        content: ctx.body.clone(),
    };
    ok(&ctx
        .state
        .engine
        .add_draft_attachment(&path.draft_id, upload)
        .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispositions_are_safe() {
        assert_eq!(
            content_disposition("attachment", "report.pdf"),
            "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf"
        );
        let d = content_disposition("attachment", "a\"b\r\nSet-Cookie: x=1;.txt");
        assert!(!d.contains('\r') && !d.contains('\n'));
        assert!(d.starts_with("attachment; filename=\"a_b__Set-Cookie: x=1;.txt\""));
        let d = content_disposition("attachment", "../../etc/passwd");
        assert!(!d.contains('/'));
        let d = content_disposition("inline", "résumé €.txt");
        assert!(d.contains("filename*=UTF-8''r%C3%A9sum%C3%A9%20%E2%82%AC.txt"));
        assert!(d.is_ascii());
        assert_eq!(
            content_disposition("attachment", "\u{202E}gpj.exe"),
            "attachment; filename=\"_gpj.exe\"; filename*=UTF-8''_gpj.exe"
        );
        assert!(content_disposition("attachment", "").contains("filename=\"attachment\""));
    }

    #[test]
    fn inline_rules() {
        assert_eq!(
            inline_type(AttachmentPreview::Image, "image/png"),
            Some("image/png")
        );
        assert_eq!(inline_type(AttachmentPreview::Image, "image/svg+xml"), None);
        assert_eq!(inline_type(AttachmentPreview::Image, "text/html"), None);
        assert_eq!(
            inline_type(AttachmentPreview::Pdf, "application/pdf"),
            Some("application/pdf")
        );
        assert_eq!(inline_type(AttachmentPreview::Pdf, "text/html"), None);
        assert_eq!(
            inline_type(AttachmentPreview::Text, "text/html"),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(inline_type(AttachmentPreview::None, "image/png"), None);
    }
}
