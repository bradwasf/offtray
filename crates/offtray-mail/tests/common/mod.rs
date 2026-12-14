//! Shared test helpers: fixture loading, a seeded PRNG and an independent
//! HTML safety oracle.
//!
//! The oracle re-parses sanitizer output with html5ever exactly as the
//! reader frame will (as the content of `<body>`) and inspects the resulting
//! tree against the `sanitizerInvariants` checklist from
//! `fixtures/hostile-html.json`. It deliberately does not reuse the
//! sanitizer's own verifier.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::LazyLock;

use base64::Engine as _;
use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, local_name, ns, parse_document};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};
use regex::Regex;
use serde_json::Value;

pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

pub fn load_fixture(name: &str) -> Value {
    let path = fixtures_dir().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

pub fn decode_raw(message: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(message["rawBase64"].as_str().unwrap())
        .unwrap()
}

pub fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    })
}

/* ------------------------------------------------------------------ PRNG */

/// mulberry32, as in the legacy tests: small, seeded, reproducible.
#[derive(Debug, Clone)]
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self(seed)
    }

    pub fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 0x3d));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    /// Uniform in `0..max` (0 when `max` is 0).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn below(&mut self, max: usize) -> usize {
        if max == 0 {
            return 0;
        }
        ((self.next_f64() * max as f64) as usize).min(max - 1)
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/* ---------------------------------------------------------------- oracle */

pub struct Invariants {
    forbidden_elements: Vec<String>,
    forbidden_attributes: Vec<String>,
    allowed_data_attributes: Vec<String>,
    forbidden_style_substrings: Vec<String>,
    forbidden_style_properties: Vec<String>,
    allowed_href_schemes: Vec<String>,
    img_data_url: Regex,
}

/// The checklist of `fixtures/hostile-html.json`. The retired sanitizer's
/// marker names (`data-shm-*`) are replaced by this crate's
/// (`data-offtray-*`), as the fixture README asks.
pub static INVARIANTS: LazyLock<Invariants> = LazyLock::new(|| {
    let pack = load_fixture("hostile-html.json");
    let inv = &pack["sanitizerInvariants"];
    Invariants {
        forbidden_elements: strings(&inv["forbiddenElements"]),
        forbidden_attributes: strings(&inv["forbiddenAttributes"]),
        allowed_data_attributes: strings(&inv["allowedDataAttributes"])
            .into_iter()
            .map(|a| a.replace("data-shm-", "data-offtray-"))
            .collect(),
        forbidden_style_substrings: strings(&inv["forbiddenStyleSubstrings"]),
        forbidden_style_properties: strings(&inv["forbiddenStyleProperties"]),
        allowed_href_schemes: strings(&inv["allowedHrefSchemes"]),
        img_data_url: Regex::new(inv["allowedImgDataUrlPattern"].as_str().unwrap()).unwrap(),
    }
});

pub fn parse_document_of(html: &str) -> Handle {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts {
            scripting_enabled: false,
            ..TreeBuilderOpts::default()
        },
        ..ParseOpts::default()
    };
    let input = format!("<!DOCTYPE html><html><head></head><body>{html}");
    parse_document(RcDom::default(), opts).one(input).document
}

fn child_element(node: &Handle, name: &str) -> Option<Handle> {
    node.children
        .borrow()
        .iter()
        .find(|n| matches!(&n.data, NodeData::Element { name: q, .. } if &*q.local == name))
        .cloned()
}

pub fn body_of(html: &str) -> Handle {
    let doc = parse_document_of(html);
    let html_el = child_element(&doc, "html").unwrap();
    let body = child_element(&html_el, "body").expect("a body element");
    // Dropping an rcdom document empties every child list below it.
    html_el
        .children
        .borrow_mut()
        .retain(|n| !std::rc::Rc::ptr_eq(n, &body));
    body
}

fn head_children(html: &str) -> usize {
    let doc = parse_document_of(html);
    let html_el = child_element(&doc, "html").unwrap();
    child_element(&html_el, "head").map_or(0, |h| h.children.borrow().len())
}

fn all_nodes(root: &Handle) -> Vec<Handle> {
    let mut out = Vec::new();
    let mut stack: Vec<Handle> = root.children.borrow().iter().rev().cloned().collect();
    while let Some(node) = stack.pop() {
        if let NodeData::Element {
            template_contents, ..
        } = &node.data
            && let Some(t) = template_contents.borrow().as_ref()
        {
            stack.extend(t.children.borrow().iter().rev().cloned());
        }
        stack.extend(node.children.borrow().iter().rev().cloned());
        out.push(node);
    }
    out
}

fn is_control(c: char) -> bool {
    ('\u{0}'..='\u{1f}').contains(&c) || c == '\u{7f}'
}

/// Every violation of the invariants in `html` (empty when safe).
pub fn find_violations(html: &str, allow_remote_https_images: bool) -> Vec<String> {
    let inv = &*INVARIANTS;
    let mut problems = Vec::new();
    if html.contains('\0') {
        problems.push("NUL byte in output".to_owned());
    }
    if head_children(html) > 0 {
        problems.push("content would be placed in <head>".to_owned());
    }
    for node in all_nodes(&body_of(html)) {
        match &node.data {
            NodeData::Comment { .. } => problems.push("comment node".to_owned()),
            NodeData::Doctype { .. } => problems.push("doctype node".to_owned()),
            NodeData::ProcessingInstruction { .. } => {
                problems.push("processing instruction".to_owned());
            }
            NodeData::Element { name, attrs, .. } => {
                let tag = name.local.to_string();
                if name.ns != ns!(html) {
                    problems.push(format!("foreign element {tag}"));
                }
                if inv.forbidden_elements.contains(&tag) {
                    problems.push(format!("forbidden element <{tag}>"));
                }
                for attr in attrs.borrow().iter() {
                    let local = attr.name.local.to_string();
                    let full = match &attr.name.prefix {
                        Some(p) => format!("{p}:{local}"),
                        None => local.clone(),
                    };
                    let value = attr.value.to_string();
                    if attr.name.ns != ns!() || attr.name.prefix.is_some() {
                        problems.push(format!("namespaced attribute {full}"));
                    }
                    if full.starts_with("on") {
                        problems.push(format!("event handler {full}"));
                    }
                    if inv.forbidden_attributes.contains(&full) {
                        problems.push(format!("forbidden attribute {full}"));
                    }
                    if full.starts_with("data-") && !inv.allowed_data_attributes.contains(&full) {
                        problems.push(format!("data attribute {full}"));
                    }
                    match full.as_str() {
                        "href" => {
                            if tag != "a" {
                                problems.push(format!("href on <{tag}>"));
                            }
                            match url::Url::parse(&value) {
                                Ok(u)
                                    if inv.allowed_href_schemes.iter().any(|s| s == u.scheme()) => {
                                }
                                Ok(u) => problems.push(format!("href scheme {}", u.scheme())),
                                Err(_) => problems.push("unparseable or relative href".to_owned()),
                            }
                            if value.chars().any(is_control) {
                                problems.push("control character in href".to_owned());
                            }
                        }
                        "src" => {
                            if tag != "img" {
                                problems.push(format!("src on <{tag}>"));
                            }
                            let data_ok = inv.img_data_url.is_match(&value);
                            let https_ok = allow_remote_https_images
                                && url::Url::parse(&value).is_ok_and(|u| u.scheme() == "https");
                            if !data_ok && !https_ok {
                                problems.push("disallowed img src".to_owned());
                            }
                        }
                        "style" => style_problems(&value, &mut problems),
                        "title" | "alt" => {}
                        _ => {
                            let compact: String = value
                                .chars()
                                .filter(|c| !c.is_whitespace() && !is_control(*c))
                                .collect::<String>()
                                .to_lowercase();
                            for scheme in ["javascript:", "vbscript:", "data:", "file:", "blob:"] {
                                if compact.contains(scheme) {
                                    problems.push(format!("URL-like value in {full}"));
                                }
                            }
                        }
                    }
                }
            }
            NodeData::Text { .. } | NodeData::Document => {}
        }
    }
    problems
}

fn style_problems(value: &str, problems: &mut Vec<String>) {
    let inv = &*INVARIANTS;
    let lower = value.to_lowercase();
    for bad in &inv.forbidden_style_substrings {
        if lower.contains(bad.as_str()) {
            problems.push(format!("style contains {bad}"));
        }
    }
    for declaration in value.split(';') {
        let property = declaration
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if inv.forbidden_style_properties.contains(&property) {
            problems.push(format!("style property {property}"));
        }
        if property.starts_with("--") {
            problems.push("custom property in style".to_owned());
        }
        let value_part = declaration.split_once(':').map_or("", |(_, v)| v).trim();
        if (property.starts_with("margin") || property == "text-indent") && value_part.contains('-')
        {
            problems.push("negative offset in style".to_owned());
        }
    }
}

/// Serializing the parsed output reproduces it exactly.
pub fn is_parse_stable(html: &str) -> bool {
    let body = body_of(html);
    let mut out = Vec::new();
    serialize(
        &mut out,
        &SerializableHandle::from(body),
        SerializeOpts {
            traversal_scope: TraversalScope::ChildrenOnly(None),
            ..SerializeOpts::default()
        },
    )
    .unwrap();
    String::from_utf8(out).unwrap() == html
}

/// `html` serialized again without the private markers (`data-offtray-*`).
pub fn without_private_markers(html: &str) -> String {
    let body = body_of(html);
    for node in all_nodes(&body) {
        if let NodeData::Element { attrs, .. } = &node.data {
            attrs
                .borrow_mut()
                .retain(|a| !a.name.local.starts_with("data-offtray-"));
        }
    }
    let mut out = Vec::new();
    serialize(
        &mut out,
        &SerializableHandle::from(body),
        SerializeOpts {
            traversal_scope: TraversalScope::ChildrenOnly(None),
            ..SerializeOpts::default()
        },
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

/// Idempotence of a sanitizer `output` under `sanitize`. Markers in input are
/// never trusted (review note I-1), so sanitizing the output again keeps only
/// the markers the pipeline derives once more from what is left (no class or
/// id, no remote image source): the HTML must be the same apart from private
/// markers, and must not gain one; sanitizing that again changes nothing.
pub fn is_idempotent(output: &str, sanitize: impl Fn(&str) -> String) -> bool {
    let again = sanitize(output);
    let markers = |html: &str| -> Vec<(String, String)> {
        all_nodes(&body_of(html))
            .iter()
            .flat_map(|n| match &n.data {
                NodeData::Element { attrs, .. } => attrs
                    .borrow()
                    .iter()
                    .filter(|a| a.name.local.starts_with("data-offtray-"))
                    .map(|a| (a.name.local.to_string(), a.value.to_string()))
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    };
    let before = markers(output);
    let after = markers(&again);
    let gained = after.len() > before.len() || after.iter().any(|m| !before.contains(m));
    without_private_markers(&again) == without_private_markers(output)
        && !gained
        && sanitize(&again) == again
}

pub fn text_of(html: &str) -> String {
    all_nodes(&body_of(html))
        .iter()
        .filter_map(|n| match &n.data {
            NodeData::Text { contents } => Some(contents.borrow().to_string()),
            _ => None,
        })
        .collect()
}

pub fn count_elements(html: &str, tag: &str) -> usize {
    all_nodes(&body_of(html))
        .iter()
        .filter(|n| matches!(&n.data, NodeData::Element { name, .. } if &*name.local == tag))
        .count()
}

/// `(tag, attributes)` of every element carrying `attribute`.
pub fn elements_with_attribute(
    html: &str,
    attribute: &str,
) -> Vec<(String, Vec<(String, String)>)> {
    all_nodes(&body_of(html))
        .iter()
        .filter_map(|n| match &n.data {
            NodeData::Element { name, attrs, .. } => {
                let attrs: Vec<(String, String)> = attrs
                    .borrow()
                    .iter()
                    .map(|a| (a.name.local.to_string(), a.value.to_string()))
                    .collect();
                attrs
                    .iter()
                    .any(|(n, _)| n == attribute)
                    .then(|| (name.local.to_string(), attrs))
            }
            _ => None,
        })
        .collect()
}

pub fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// URLs from `urls` that still sit somewhere they could load: any attribute
/// other than a link's `href`, `title` and `alt`.
pub fn loadable_urls(html: &str, urls: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for node in all_nodes(&body_of(html)) {
        if let NodeData::Element { name, attrs, .. } = &node.data {
            for a in attrs.borrow().iter() {
                let local = &*a.name.local;
                if (name.local == local_name!("a") && local == "href")
                    || local == "title"
                    || local == "alt"
                {
                    continue;
                }
                let value = a.value.to_lowercase();
                for url in urls {
                    let lower = url.to_lowercase();
                    let without_scheme = lower
                        .split_once("//")
                        .map_or(lower.as_str(), |(_, rest)| rest);
                    if value.contains(&lower)
                        || (!without_scheme.is_empty() && value.contains(without_scheme))
                    {
                        found.push(format!("{local}={url}"));
                    }
                }
            }
        }
    }
    found
}

/* ----------------------------------------------------------- raw builders */

pub const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 73, 72, 68, 82,
];
pub const GIF: &[u8] = &[0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0];

pub const BASE_HEADERS: &[&str] = &[
    "From: Ann Example <ann@example.com>",
    "To: Owner <owner@example.org>",
    "Subject: Hello",
    "Date: Tue, 06 Jan 2026 10:00:00 +0100",
    "Message-ID: <msg-1@example.com>",
    "MIME-Version: 1.0",
];

pub fn crlf(lines: &[&str]) -> String {
    lines.join("\r\n")
}

pub fn simple_message(extra: &[&str], body: &str, content_type: &str) -> Vec<u8> {
    let mut lines: Vec<String> = BASE_HEADERS.iter().map(|s| (*s).to_owned()).collect();
    lines.extend(extra.iter().map(|s| (*s).to_owned()));
    lines.push(format!("Content-Type: {content_type}"));
    lines.push(String::new());
    lines.push(body.to_owned());
    lines.join("\r\n").into_bytes()
}

pub fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}
