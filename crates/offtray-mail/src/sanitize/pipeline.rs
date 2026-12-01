//! The sanitizer pipeline shared by the reader and compose profiles.
//!
//!  1. Bound the input, parse it with html5ever (the WHATWG algorithm
//!     browsers use) as the body of a document, drop comments, foreign
//!     (SVG/MathML) content and dangerous subtrees with their contents,
//!     flatten nesting beyond the depth limit, cap the element count and mark
//!     quoted history.
//!  2. Allowlist, twice, by independent implementations. (a) This crate's
//!     walk over the tree: disallowed elements are unwrapped (text kept),
//!     every attribute is checked against the profile and its value
//!     validated; links, image sources (`cid:` resolution, remote-image
//!     counting and marking) and inline styles get their own validators.
//!     The tree is serialized. (b) `ammonia`, configured with the same
//!     allowlist, cleans that string; its `attribute_filter` re-runs the
//!     value validators (see `allowlist.rs`).
//!  3. Re-parse the result exactly as the reader frame will and re-serialize
//!     until the string is a fixed point, so what was checked is what the
//!     browser builds (closes parser-differential / mXSS gaps).
//!  4. Verify the final tree against the policy independently of step 2. Any
//!     violation replaces the output with escaped plain text.

use std::collections::HashSet;
use std::rc::Rc;

use html5ever::{LocalName, ns};
use markup5ever_rcdom::{Handle, NodeData};

use super::allowlist;
use super::policy::{BLOCKED_ATTR, DROP_SUBTREE, LINK_REL, Policy, validate_attribute};
use super::url::{
    ImageSrcContext, ImageSrcDecision, InlineImages, decide_image_src, is_canonical_data_image,
    is_canonical_https_url, sanitize_link_href,
};
use super::{SanitizeLimits, SanitizedHtml};
use crate::html::quote::{
    QUOTE_ATTR, is_attribution_block, is_quote_container, next_element_siblings,
    starts_trailing_quote,
};
use crate::html::{
    ParseCaps, attrs_of, children, has_attr, html_name, is_element, make_text, parse_body_with,
    replace_attrs, serialize_children, set_attr, set_children, walk,
};
use crate::mime::{HtmlToTextOptions, html_to_text};
use crate::text::{escape_html, truncate_chars};

pub(crate) struct Context<'c, 'a> {
    pub allow_remote_images: bool,
    pub inline_images: &'c InlineImages<'a>,
    pub limits: SanitizeLimits,
    pub deadline: Deadline,
}

/// The sanitizer's time budget, checked before every parse and between
/// stages (monotonic clock).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline {
    started: std::time::Instant,
    budget: std::time::Duration,
}

impl Deadline {
    pub(crate) fn start(budget: std::time::Duration) -> Self {
        Self {
            started: std::time::Instant::now(),
            budget,
        }
    }

    fn expired(self) -> bool {
        self.started.elapsed() > self.budget
    }
}

/// What the sanitizer returns when its time budget ran out: nothing to
/// render (the UI falls back to the text body).
fn out_of_time(blocked_remote_images: u64) -> SanitizedHtml {
    SanitizedHtml {
        html: String::new(),
        blocked_remote_images,
        has_quoted_history: false,
        truncated: true,
        degraded_to_text: true,
    }
}

#[derive(Default)]
struct Counters {
    blocked_remote_images: u64,
    inline_bytes: usize,
    truncated: bool,
}

fn addr(node: &Handle) -> usize {
    Rc::as_ptr(node).addr()
}

fn parent_of(node: &Handle) -> Option<Handle> {
    let weak = node.parent.take();
    let parent = weak.as_ref().and_then(std::rc::Weak::upgrade);
    node.parent.set(weak);
    parent
}

/* -------------------------------------------------------------- stage 1 */

fn is_dropped_subtree(node: &Handle) -> bool {
    match &node.data {
        NodeData::Element { name, .. } => {
            name.ns != ns!(html) || DROP_SUBTREE.contains(&&*name.local)
        }
        NodeData::Text { .. } | NodeData::Document => false,
        NodeData::Comment { .. }
        | NodeData::Doctype { .. }
        | NodeData::ProcessingInstruction { .. } => true,
    }
}

/// Text below `node` that a reader would see: dropped subtrees excluded.
fn visible_text(node: &Handle, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut stack: Vec<Handle> = children(node).into_iter().rev().collect();
    while let Some(current) = stack.pop() {
        if count >= max {
            break;
        }
        if is_dropped_subtree(&current) {
            continue;
        }
        if let NodeData::Text { contents } = &current.data {
            for c in contents.borrow().chars() {
                if count >= max {
                    break;
                }
                out.push(c);
                count += 1;
            }
            continue;
        }
        stack.extend(children(&current).into_iter().rev());
    }
    out
}

fn prepare(body: &Handle, policy: &Policy, limits: &SanitizeLimits, counters: &mut Counters) {
    let mut dropped: HashSet<usize> = HashSet::new();
    let mut parents: Vec<Handle> = Vec::new();
    let mut parent_seen: HashSet<usize> = HashSet::new();
    let mut elements = 0usize;
    let mut overflow = false;
    walk(body, |node, depth| {
        let mut drop_it = overflow || is_dropped_subtree(node);
        if !drop_it && is_element(node) {
            elements += 1;
            if elements > limits.max_elements {
                overflow = true;
                counters.truncated = true;
                drop_it = true;
            }
        }
        if drop_it {
            dropped.insert(addr(node));
            if let Some(parent) = parent_of(node)
                && parent_seen.insert(addr(&parent))
            {
                parents.push(parent);
            }
            return false;
        }
        if is_element(node) && depth >= limits.max_depth && !node.children.borrow().is_empty() {
            let text = visible_text(node, 100_000);
            let flattened = if text.is_empty() {
                Vec::new()
            } else {
                vec![make_text(&text)]
            };
            set_children(node, flattened);
            counters.truncated = true;
            return false;
        }
        true
    });
    for parent in parents {
        parent
            .children
            .borrow_mut()
            .retain(|c| !dropped.contains(&addr(c)));
    }
    if policy.mark_quotes {
        mark_quotes(body);
    }
}

fn mark_children(parent: &Handle) {
    let kids = children(parent);
    let next = next_element_siblings(&kids);
    let mut trailing = false;
    for (i, kid) in kids.iter().enumerate() {
        if !is_element(kid) {
            continue;
        }
        let starts = starts_trailing_quote(kid);
        if trailing
            || starts
            || is_quote_container(kid)
            || is_attribution_block(kid, next[i].as_ref())
        {
            set_attr(kid, QUOTE_ATTR, "1");
        }
        trailing |= starts;
    }
}

fn mark_quotes(body: &Handle) {
    mark_children(body);
    walk(body, |node, _| {
        if is_element(node) {
            mark_children(node);
        }
        true
    });
}

/* -------------------------------------------------------------- stage 2 */

fn sanitize_attributes(
    el: &Handle,
    tag: &str,
    policy: &Policy,
    ctx: &Context<'_, '_>,
    counters: &mut Counters,
) {
    let attrs = attrs_of(el);
    let mut out: Vec<(LocalName, String)> = Vec::with_capacity(attrs.len() + 1);
    for (namespaced, name, value) in &attrs {
        let n: &str = name;
        if *namespaced
            || n.starts_with("on")
            || matches!(n, "href" | "src" | "rel")
            || !policy.allows_attribute(tag, n)
        {
            continue;
        }
        if let Some(kept) = validate_attribute(tag, n, value, policy.profile) {
            out.push((name.clone(), kept));
        }
    }
    let original = |wanted: &str| {
        attrs
            .iter()
            .find(|(namespaced, name, _)| !namespaced && &**name == wanted)
            .map(|(_, _, v)| v.as_str())
    };
    if tag == "a" {
        if let Some(href) = original("href").and_then(sanitize_link_href) {
            out.push((LocalName::from("href"), href));
        }
        out.push((LocalName::from("rel"), LINK_REL.to_owned()));
    }
    if tag == "img" && policy.images {
        let image_ctx = ImageSrcContext {
            allow_remote_images: ctx.allow_remote_images,
            inline_images: ctx.inline_images,
            max_inline_image_bytes: ctx.limits.max_inline_image_bytes,
        };
        match original("src").map(|src| decide_image_src(src, &image_ctx)) {
            Some(ImageSrcDecision::Data { src, bytes }) => {
                if counters.inline_bytes.saturating_add(bytes)
                    <= ctx.limits.max_inline_images_total_bytes
                {
                    counters.inline_bytes += bytes;
                    out.push((LocalName::from("src"), src));
                }
            }
            Some(ImageSrcDecision::RemoteAllowed { src }) => {
                out.push((LocalName::from("src"), src));
            }
            Some(ImageSrcDecision::RemoteBlocked) => {
                counters.blocked_remote_images += 1;
                if !out.iter().any(|(n, _)| &**n == BLOCKED_ATTR) {
                    out.push((LocalName::from(BLOCKED_ATTR), "remote".to_owned()));
                }
            }
            Some(ImageSrcDecision::Dropped) | None => {}
        }
    }
    replace_attrs(el, out);
}

fn allowlist(body: &Handle, policy: &Policy, ctx: &Context<'_, '_>, counters: &mut Counters) {
    let mut parents = vec![body.clone()];
    while let Some(parent) = parents.pop() {
        let mut kept = Vec::new();
        let mut work: Vec<Handle> = parent.children.borrow().iter().rev().cloned().collect();
        while let Some(child) = work.pop() {
            match &child.data {
                NodeData::Text { .. } => kept.push(child),
                NodeData::Element { .. } => {
                    let Some(tag) = html_name(&child).map(ToString::to_string) else {
                        continue;
                    };
                    if policy.allows_tag(&tag) {
                        sanitize_attributes(&child, &tag, policy, ctx, counters);
                        parents.push(child.clone());
                        kept.push(child);
                    } else if !DROP_SUBTREE.contains(&tag.as_str()) {
                        // Unwrap: the children take the element's place.
                        work.extend(children(&child).into_iter().rev());
                    }
                }
                _ => {}
            }
        }
        set_children(&parent, kept);
    }
}

/* ----------------------------------------------------------- stage 3, 4 */

/// Nesting cap of the canonicalizing re-parse: far above anything stage 2
/// can emit (its depth is at most `max_depth` <= 512 plus reconstructed
/// formatting elements), so the re-parse is the specification's parse.
const CANONICAL_DEPTH_CAP: usize = 2048;

/// Element cap of the canonicalizing re-parse: far above what stage 2 can
/// emit (`max_elements` plus reconstructed formatting elements).
const CANONICAL_ELEMENT_CAP: usize = 1_000_000;

/// Re-parses as the reader frame does and re-serializes until stable.
/// `None` when no fixed point is reached, when a parser bound had to act
/// (then the parse would not be the reader frame's) or when the deadline
/// passed.
fn canonicalize(html: &str, deadline: Deadline) -> Option<(String, Handle)> {
    let caps = ParseCaps {
        depth: CANONICAL_DEPTH_CAP,
        elements: CANONICAL_ELEMENT_CAP,
    };
    let mut current = html.to_owned();
    for _ in 0..4 {
        if deadline.expired() {
            return None;
        }
        let (body, report) = parse_body_with(&current, caps);
        if report.limited() {
            return None;
        }
        let next = serialize_children(&body);
        if next == current {
            return Some((current, body));
        }
        current = next;
    }
    None
}

/// Independent check of the final tree: element and attribute allowlists and
/// a fixed point of every value validator. Returns whether quoted history is
/// marked, or `None` on any violation.
pub(crate) fn verify_tree(
    body: &Handle,
    policy: &Policy,
    allow_remote_images: bool,
) -> Option<bool> {
    let mut ok = true;
    let mut quoted = false;
    walk(body, |node, _| {
        if !ok {
            return false;
        }
        match &node.data {
            NodeData::Text { .. } => return false,
            NodeData::Element { name, .. }
                if name.ns == ns!(html) && policy.allows_tag(&name.local) => {}
            _ => {
                ok = false;
                return false;
            }
        }
        let Some(tag) = html_name(node).map(ToString::to_string) else {
            ok = false;
            return false;
        };
        for (namespaced, name, value) in attrs_of(node) {
            let n: &str = &name;
            let valid = !namespaced
                && !n.starts_with("on")
                && policy.allows_attribute(&tag, n)
                && match n {
                    "href" => {
                        tag == "a" && sanitize_link_href(&value).as_deref() == Some(value.as_str())
                    }
                    "src" => {
                        tag == "img"
                            && policy.images
                            && (is_canonical_data_image(&value)
                                || (allow_remote_images && is_canonical_https_url(&value)))
                    }
                    "rel" => tag == "a" && value == LINK_REL,
                    _ => {
                        validate_attribute(&tag, n, &value, policy.profile).as_deref()
                            == Some(value.as_str())
                    }
                };
            if !valid {
                ok = false;
                return false;
            }
        }
        quoted |= has_attr(node, QUOTE_ATTR);
        true
    });
    ok.then_some(quoted)
}

/* ------------------------------------------------------------- fallback */

/// Escaped plain text with `<br>` line breaks, in canonical form, at most
/// `max_output_bytes`.
fn text_fallback(source: &str, max_output_bytes: usize, deadline: Deadline) -> (String, bool) {
    if deadline.expired() {
        return (String::new(), true);
    }
    let mut text = html_to_text(
        source,
        HtmlToTextOptions {
            max_chars: max_output_bytes / 2,
            ..HtmlToTextOptions::default()
        },
    );
    let mut truncated = false;
    loop {
        let escaped = text
            .split('\n')
            .map(escape_html)
            .collect::<Vec<_>>()
            .join("<br>");
        let html = canonicalize(&escaped, deadline).map_or_else(String::new, |(html, _)| html);
        if html.len() <= max_output_bytes || deadline.expired() {
            return (html, truncated);
        }
        let chars = text.chars().count();
        text = truncate_chars(&text, chars / 2).to_owned();
        truncated = true;
    }
}

struct Run {
    result: SanitizedHtml,
    too_large: bool,
}

fn run_once(input: &str, policy: &Policy, ctx: &Context<'_, '_>) -> Run {
    let mut counters = Counters::default();
    let mut source = input;
    if source.chars().count() > ctx.limits.max_input_chars {
        source = truncate_chars(source, ctx.limits.max_input_chars);
        counters.truncated = true;
    }
    let source = source.replace('\0', "");

    if ctx.deadline.expired() {
        return Run {
            result: out_of_time(0),
            too_large: false,
        };
    }
    let (body, report) = parse_body_with(
        &source,
        ParseCaps {
            depth: ctx.limits.max_depth.saturating_add(8),
            elements: ctx.limits.max_elements.saturating_mul(2).max(1_024),
        },
    );
    counters.truncated |= report.limited();
    prepare(&body, policy, &ctx.limits, &mut counters);
    allowlist(&body, policy, ctx, &mut counters);
    let allowlisted = serialize_children(&body);
    drop(body);
    if ctx.deadline.expired() {
        return Run {
            result: out_of_time(counters.blocked_remote_images),
            too_large: false,
        };
    }
    // Stage 2b: the same allowlist again, enforced by ammonia.
    let cleaned = allowlist::clean(&allowlisted, policy, ctx.allow_remote_images);

    let verified = canonicalize(&cleaned, ctx.deadline).and_then(|(html, body)| {
        verify_tree(&body, policy, ctx.allow_remote_images).map(|quoted| (html, quoted))
    });
    match verified {
        Some((html, quoted)) if !html.contains('\0') => {
            let too_large = html.len() > ctx.limits.max_output_bytes;
            Run {
                result: SanitizedHtml {
                    html,
                    blocked_remote_images: counters.blocked_remote_images,
                    has_quoted_history: quoted,
                    truncated: counters.truncated,
                    degraded_to_text: false,
                },
                too_large,
            }
        }
        _ => {
            if ctx.deadline.expired() {
                return Run {
                    result: out_of_time(counters.blocked_remote_images),
                    too_large: false,
                };
            }
            let (html, cut) =
                text_fallback(&allowlisted, ctx.limits.max_output_bytes, ctx.deadline);
            Run {
                result: SanitizedHtml {
                    html,
                    blocked_remote_images: counters.blocked_remote_images,
                    has_quoted_history: false,
                    truncated: counters.truncated || cut,
                    degraded_to_text: true,
                },
                too_large: false,
            }
        }
    }
}

pub(crate) fn run_pipeline(html: &str, policy: &Policy, ctx: &Context<'_, '_>) -> SanitizedHtml {
    if html.is_empty() {
        return SanitizedHtml::default();
    }
    let first = run_once(html, policy, ctx);
    if !first.too_large {
        return first.result;
    }
    if ctx.deadline.expired() {
        return out_of_time(first.result.blocked_remote_images);
    }
    // Too large: retry without embedded images, then fall back to bounded text.
    let no_images = InlineImages::new();
    let lean = Context {
        allow_remote_images: ctx.allow_remote_images,
        inline_images: &no_images,
        limits: SanitizeLimits {
            max_inline_image_bytes: 0,
            max_inline_images_total_bytes: 0,
            ..ctx.limits
        },
        deadline: ctx.deadline,
    };
    let second = run_once(html, policy, &lean);
    if !second.too_large {
        return SanitizedHtml {
            truncated: true,
            ..second.result
        };
    }
    let (html, _) = text_fallback(
        &second.result.html,
        ctx.limits.max_output_bytes,
        ctx.deadline,
    );
    SanitizedHtml {
        html,
        blocked_remote_images: second.result.blocked_remote_images,
        has_quoted_history: false,
        truncated: true,
        degraded_to_text: true,
    }
}
