//! Hostile HTML: [`sanitize_email_html`] for the sandboxed reader frame,
//! [`sanitize_compose_html`] for the owner's outgoing rich text and
//! [`quote_for_reply`]. See the crate README for the rule set and rationale.

mod allowlist;
mod css;
mod pipeline;
mod policy;
mod quote;
mod url;

pub use css::{MAX_STYLE_LENGTH, StyleProfile, filter_style};
pub use policy::{
    BLOCKED_ATTR, COMPOSE_POLICY, DROP_SUBTREE, EMAIL_POLICY, LINK_REL, PRIVATE_ATTR_PREFIX,
    Policy, is_private_attribute, validate_attribute,
};
pub use quote::{QuoteKind, QuoteSource, QuotedContent, format_address, quote_for_reply};
pub use url::{
    ImageSrcContext, ImageSrcDecision, InlineImage, InlineImages, MAX_URL_LENGTH, content_id_key,
    decide_image_src, inert_image_data_uri, sanitize_link_href,
};

pub use crate::html::quote::QUOTE_ATTR;

use std::time::Duration;

use pipeline::{Context, Deadline, run_pipeline};

/// Limits of the sanitizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SanitizeLimits {
    /// Input characters considered; the rest is cut (`truncated`).
    pub max_input_chars: usize,
    /// Output cap in UTF-8 bytes: over it the HTML is rebuilt without
    /// embedded images, then replaced by escaped text (`truncated`).
    pub max_output_bytes: usize,
    /// Element nesting kept; deeper content is flattened to text
    /// (`truncated`). Clamped to 4-512.
    pub max_depth: usize,
    /// Elements kept; the rest is dropped (`truncated`).
    pub max_elements: usize,
    /// Largest embedded (`cid:` or `data:`) image in bytes.
    pub max_inline_image_bytes: usize,
    /// All embedded images together, in bytes.
    pub max_inline_images_total_bytes: usize,
    /// Wall-clock budget, checked before every parse and between stages.
    /// When it runs out the result has empty `html` with `truncated` and
    /// `degraded_to_text` set. The parser bounds keep every input within
    /// the size limits far below the default (worst case measured: about
    /// 0.4 s).
    pub time_budget: Duration,
}

impl Default for SanitizeLimits {
    fn default() -> Self {
        Self {
            max_input_chars: 4_000_000,
            max_output_bytes: 8 * 1024 * 1024,
            max_depth: 128,
            max_elements: 50_000,
            max_inline_image_bytes: 2 * 1024 * 1024,
            max_inline_images_total_bytes: 6 * 1024 * 1024,
            time_budget: Duration::from_secs(5),
        }
    }
}

impl SanitizeLimits {
    fn clamped(self) -> Self {
        Self {
            max_depth: self.max_depth.clamp(4, 512),
            ..self
        }
    }
}

/// Options of [`sanitize_email_html`].
#[derive(Debug, Clone, Default)]
pub struct SanitizeEmailOptions<'a> {
    /// When true, credential-free `https:` image sources are kept (never
    /// `http:`). Default false.
    pub allow_remote_images: bool,
    /// Inline parts by Content-ID that `cid:` sources may resolve to.
    pub inline_images: InlineImages<'a>,
    pub limits: SanitizeLimits,
}

/// Result of [`sanitize_email_html`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SanitizedHtml {
    /// Body fragment for the sandboxed, script-less, CSP-restricted reader
    /// frame.
    pub html: String,
    /// Remote (`http:`, `https:`, protocol-relative) image sources removed.
    pub blocked_remote_images: u64,
    /// True when quoted history was found and marked with
    /// `data-offtray-quote="1"`.
    pub has_quoted_history: bool,
    /// True when a size, depth or element limit cut content.
    pub truncated: bool,
    /// True when the HTML was replaced by escaped plain text (size limit or
    /// verification failure).
    pub degraded_to_text: bool,
}

/// Sanitizes hostile message HTML for display in the reader frame.
/// Idempotent apart from the private markers: sanitizing the output again
/// with the same options returns the same HTML, except that markers the
/// input carried are never trusted (review note I-1), so only those derived
/// again from what is left survive (`blockquote` and attribution lines, not
/// client classes or ids; no blocked-image marker without a source). A
/// third run changes nothing.
pub fn sanitize_email_html(html: &str, options: &SanitizeEmailOptions<'_>) -> SanitizedHtml {
    let ctx = Context {
        allow_remote_images: options.allow_remote_images,
        inline_images: &options.inline_images,
        limits: options.limits.clamped(),
        deadline: Deadline::start(options.limits.time_budget),
    };
    run_pipeline(html, &EMAIL_POLICY, &ctx)
}

/// Sanitizes owner-authored rich text before it is stored or sent: basic
/// formatting, links, lists, blockquote and a few text styles. No images, no
/// tables, no client-specific attributes (no fingerprinting). Idempotent.
pub fn sanitize_compose_html(html: &str) -> String {
    sanitize_compose_html_with(html, SanitizeLimits::default())
}

/// [`sanitize_compose_html`] with explicit limits.
pub fn sanitize_compose_html_with(html: &str, limits: SanitizeLimits) -> String {
    let no_images = InlineImages::new();
    let ctx = Context {
        allow_remote_images: false,
        inline_images: &no_images,
        limits: limits.clamped(),
        deadline: Deadline::start(limits.time_budget),
    };
    run_pipeline(html, &COMPOSE_POLICY, &ctx).html
}
