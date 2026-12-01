//! Helpers over html5ever's reference DOM (`markup5ever_rcdom`).
//!
//! html5ever implements the WHATWG HTML parsing algorithm, so the tree it
//! builds is the tree a browser builds from the same string. Every walk here
//! is iterative: hostile input can nest arbitrarily deep.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use std::borrow::Cow;
use std::collections::HashMap;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use html5ever::tree_builder::{TreeBuilder, TreeBuilderOpts};
use html5ever::{Attribute, LocalName, QualName, TokenizerResult, local_name, ns};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};

pub(crate) mod guard;
pub(crate) mod quote;

use guard::GuardOutcome;

/// The document prefix the reader frame uses: the sanitized fragment becomes
/// the content of `<body>`.
const BODY_PREFIX: &str = "<!DOCTYPE html><html><head></head><body>";

/// Default nesting cap of [`parse_body`] callers that have no depth limit of
/// their own (text extraction). Chromium caps the DOM depth of its HTML
/// parser at 512; for text the structure below 256 levels does not matter.
pub(crate) const DEFAULT_DEPTH_CAP: usize = 256;

/// Bounds of one [`parse_body`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParseCaps {
    /// Start tags nested deeper than this are dropped before tree building.
    pub depth: usize,
    /// Once the tree builder has created this many elements, the rest of
    /// the input is ignored.
    pub elements: usize,
}

/// Caps for callers without limits of their own (text extraction).
pub(crate) const DEFAULT_CAPS: ParseCaps = ParseCaps {
    depth: DEFAULT_DEPTH_CAP,
    elements: 200_000,
};

/// What bounded a parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParseReport {
    pub guard: GuardOutcome,
    /// The element cap stopped the parse.
    pub element_cap_hit: bool,
}

impl ParseReport {
    /// True when anything was cut or escaped.
    pub(crate) fn limited(self) -> bool {
        self.element_cap_hit || self.guard != GuardOutcome::Unchanged
    }
}

/// [`parse_body_with`] without the report.
pub(crate) fn parse_body(html: &str, caps: ParseCaps) -> Handle {
    parse_body_with(html, caps).0
}

/// Parses `html` the way the reader frame parses its document (doctype, empty
/// head, `html` as the body content, scripting disabled because the frame is
/// sandboxed without scripts) and returns the `<body>` element, detached from
/// its document. A frameset document has no body: an empty detached `<body>`
/// is returned instead.
///
/// Every parse is bounded (all linear in the input):
/// - [`guard::guard_markup`] first caps the attributes per tag (html5ever's
///   duplicate check is quadratic in them);
/// - start tags that would open an element nested deeper than `caps.depth`
///   are dropped before they reach the tree builder (their text is kept;
///   raw-text and void elements still pass), with their matching end tags:
///   html5ever's scope checks scan the stack of open elements, so hostile
///   nesting is quadratic otherwise (80,000 nested `<div>`: 6 s);
/// - after `caps.elements` elements the rest of the input is ignored
///   (reconstruction of active formatting elements can multiply elements);
/// - insertions before a sibling and removals find the node from the end of
///   its parent's children (rcdom searches from the start, which made
///   foster parenting quadratic: 400,000 unclosed `<table>`: 69 s);
/// - attributes of repeated `<html>`/`<body>` tags are not merged (quadratic
///   in rcdom, and never used: only the body's children are serialized).
///
/// Documents within the caps parse exactly as the specification says.
pub(crate) fn parse_body_with(html: &str, caps: ParseCaps) -> (Handle, ParseReport) {
    let (guarded, guard) = guard::guard_markup(html);
    let mut input = String::with_capacity(BODY_PREFIX.len() + guarded.len());
    input.push_str(BODY_PREFIX);
    input.push_str(&guarded);
    drop(guarded);
    let tree_builder = TreeBuilder::new(
        DepthSink::default(),
        TreeBuilderOpts {
            scripting_enabled: false,
            ..TreeBuilderOpts::default()
        },
    );
    let limiter = DepthLimiter {
        inner: tree_builder,
        // The prefix opens html and body.
        cap: caps.depth.saturating_add(2),
        element_cap: caps.elements.saturating_add(3),
        suppressed: RefCell::new(HashMap::new()),
        stopped: Cell::new(false),
    };
    let tokenizer = Tokenizer::new(limiter, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(input));
    while !matches!(tokenizer.feed(&queue), TokenizerResult::Done) {}
    tokenizer.end();
    let document = tokenizer.sink.inner.sink.dom.document.clone();
    let element_cap_hit = tokenizer.sink.stopped.get();
    let body = find_body(&document).unwrap_or_else(empty_body);
    drop(tokenizer);
    (
        body,
        ParseReport {
            guard,
            element_cap_hit,
        },
    )
}

/// `RcDom` that remembers where the tree builder inserted last, so the
/// nesting depth of the current insertion point can be measured.
#[derive(Default)]
struct DepthSink {
    dom: RcDom,
    last_parent: RefCell<Option<Handle>>,
    elements: Cell<usize>,
}

impl DepthSink {
    fn note_parent(&self, parent: Option<Handle>) {
        *self.last_parent.borrow_mut() = parent;
    }

    /// Ancestors of the current insertion point, counted up to `limit`.
    fn depth(&self, limit: usize) -> usize {
        let mut current = self.last_parent.borrow().clone();
        let mut depth = 0;
        while let Some(node) = current {
            depth += 1;
            if depth > limit {
                break;
            }
            current = parent_of(&node);
        }
        depth
    }
}

/// The parent of `node` and its index among the parent's children, searched
/// from the end.
fn parent_and_index(node: &Handle) -> Option<(Handle, usize)> {
    let parent = parent_of(node)?;
    let index = parent
        .children
        .borrow()
        .iter()
        .rposition(|c| Rc::ptr_eq(c, node))?;
    Some((parent, index))
}

/// Removes `node` from its parent (no-op without one).
fn detach(node: &Handle) {
    if let Some((parent, i)) = parent_and_index(node) {
        parent.children.borrow_mut().remove(i);
        node.parent.set(None);
    }
}

fn parent_of(node: &Handle) -> Option<Handle> {
    let weak = node.parent.take();
    let parent = weak.as_ref().and_then(std::rc::Weak::upgrade);
    node.parent.set(weak);
    parent
}

impl TreeSink for DepthSink {
    type Handle = Handle;
    type Output = RcDom;
    type ElemName<'a>
        = <RcDom as TreeSink>::ElemName<'a>
    where
        Self: 'a;

    fn finish(self) -> RcDom {
        self.dom
    }

    fn parse_error(&self, msg: Cow<'static, str>) {
        self.dom.parse_error(msg);
    }

    fn get_document(&self) -> Handle {
        self.dom.get_document()
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> Self::ElemName<'a> {
        self.dom.elem_name(target)
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.elements.set(self.elements.get().saturating_add(1));
        self.dom.create_element(name, attrs, flags)
    }

    fn create_comment(&self, text: StrTendril) -> Handle {
        self.dom.create_comment(text)
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        self.dom.create_pi(target, data)
    }

    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.note_parent(Some(parent.clone()));
        self.dom.append(parent, child);
    }

    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        // rcdom's logic, but through this sink's `append_before_sibling`.
        if parent_of(element).is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        self.dom
            .append_doctype_to_document(name, public_id, system_id);
    }

    fn mark_script_already_started(&self, node: &Handle) {
        self.dom.mark_script_already_started(node);
    }

    fn pop(&self, node: &Handle) {
        self.note_parent(parent_of(node));
        self.dom.pop(node);
    }

    fn get_template_contents(&self, target: &Handle) -> Handle {
        self.dom.get_template_contents(target)
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.dom.same_node(x, y)
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode);
    }

    /// rcdom's version, finding the sibling from the end of its parent's
    /// children (the tree builder inserts before the last child in practice:
    /// foster parenting before the open table).
    fn append_before_sibling(&self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        let Some((parent, i)) = parent_and_index(sibling) else {
            return;
        };
        self.note_parent(Some(parent.clone()));
        let child = match new_node {
            NodeOrText::AppendText(text) => {
                if i > 0
                    && let Some(NodeData::Text { contents }) =
                        parent.children.borrow().get(i - 1).map(|n| &n.data)
                {
                    contents.borrow_mut().push_tendril(&text);
                    return;
                }
                Node::new(NodeData::Text {
                    contents: RefCell::new(text),
                })
            }
            NodeOrText::AppendNode(node) => node,
        };
        detach(&child);
        // The sibling may have moved if `child` was its earlier sibling.
        let Some((parent, i)) = parent_and_index(sibling) else {
            return;
        };
        child.parent.set(Some(Rc::downgrade(&parent)));
        parent.children.borrow_mut().insert(i, child);
    }

    /// Not merged: only `<html>` and `<body>` receive attributes this way,
    /// the sanitizer never reads them, and rcdom's merge is quadratic in the
    /// number of repeated tags.
    fn add_attrs_if_missing(&self, _target: &Handle, _attrs: Vec<Attribute>) {}

    fn associate_with_form(
        &self,
        target: &Handle,
        form: &Handle,
        nodes: (&Handle, Option<&Handle>),
    ) {
        self.dom.associate_with_form(target, form, nodes);
    }

    fn remove_from_parent(&self, target: &Handle) {
        detach(target);
    }

    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.dom.reparent_children(node, new_parent);
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Handle) -> bool {
        self.dom.is_mathml_annotation_xml_integration_point(handle)
    }

    fn set_current_line(&self, line_number: u64) {
        self.dom.set_current_line(line_number);
    }

    fn allow_declarative_shadow_roots(&self, intended_parent: &Handle) -> bool {
        self.dom.allow_declarative_shadow_roots(intended_parent)
    }

    fn attach_declarative_shadow(
        &self,
        location: &Handle,
        template: &Handle,
        attrs: &[Attribute],
    ) -> bool {
        self.dom
            .attach_declarative_shadow(location, template, attrs)
    }

    fn maybe_clone_an_option_into_selectedcontent(&self, option: &Handle) {
        self.dom.maybe_clone_an_option_into_selectedcontent(option);
    }
}

/// Elements whose start tag switches the tokenizer state or that never nest:
/// always passed to the tree builder.
fn passes_depth_cap(name: &LocalName) -> bool {
    matches!(
        &**name,
        "script"
            | "style"
            | "xmp"
            | "iframe"
            | "noembed"
            | "noframes"
            | "noscript"
            | "textarea"
            | "title"
            | "plaintext"
            | "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "image"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Drops start tags beyond the nesting cap (see [`parse_body`]).
struct DepthLimiter {
    inner: TreeBuilder<Handle, DepthSink>,
    cap: usize,
    element_cap: usize,
    suppressed: RefCell<HashMap<LocalName, usize>>,
    /// Set once the element cap is reached; every later token but the end
    /// of input is ignored.
    stopped: Cell<bool>,
}

impl TokenSink for DepthLimiter {
    type Handle = Handle;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<Handle> {
        if !matches!(token, Token::EOFToken) {
            if self.stopped.get() {
                return TokenSinkResult::Continue;
            }
            if self.inner.sink.elements.get() >= self.element_cap {
                self.stopped.set(true);
                return TokenSinkResult::Continue;
            }
        }
        if let Token::TagToken(tag) = &token {
            match tag.kind {
                TagKind::StartTag
                    if !tag.self_closing
                        && !passes_depth_cap(&tag.name)
                        && self.inner.sink.depth(self.cap) >= self.cap =>
                {
                    *self
                        .suppressed
                        .borrow_mut()
                        .entry(tag.name.clone())
                        .or_insert(0) += 1;
                    return TokenSinkResult::Continue;
                }
                TagKind::EndTag => {
                    let mut suppressed = self.suppressed.borrow_mut();
                    if let Some(count) = suppressed.get_mut(&tag.name)
                        && *count > 0
                    {
                        *count -= 1;
                        return TokenSinkResult::Continue;
                    }
                }
                TagKind::StartTag => {}
            }
        }
        self.inner.process_token(token, line_number)
    }

    fn end(&self) {
        self.inner.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.inner
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

fn find_body(document: &Handle) -> Option<Handle> {
    let html = document
        .children
        .borrow()
        .iter()
        .find(|n| is_html_element(n, &local_name!("html")))
        .cloned()?;
    let body = html
        .children
        .borrow()
        .iter()
        .find(|n| is_html_element(n, &local_name!("body")))
        .cloned()?;
    // Detach the body: dropping an rcdom node empties the child lists of its
    // whole subtree, so the body must not stay below the document.
    html.children.borrow_mut().retain(|n| !Rc::ptr_eq(n, &body));
    body.parent.set(None);
    Some(body)
}

fn empty_body() -> Handle {
    Node::new(NodeData::Element {
        name: QualName::new(None, ns!(html), local_name!("body")),
        attrs: RefCell::new(Vec::new()),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    })
}

/// Serializes the children of `node` with the HTML fragment serialization
/// algorithm.
pub(crate) fn serialize_children(node: &Handle) -> String {
    let mut out = Vec::new();
    let handle = SerializableHandle::from(node.clone());
    let opts = SerializeOpts {
        scripting_enabled: false,
        traversal_scope: TraversalScope::ChildrenOnly(None),
        create_missing_parent: true,
    };
    if serialize(&mut out, &handle, opts).is_err() {
        return String::new();
    }
    // The serializer only writes the UTF-8 of `&str` values it is given.
    String::from_utf8(out).unwrap_or_default()
}

/// Local name of an element in the HTML namespace.
pub(crate) fn html_name(node: &Handle) -> Option<&LocalName> {
    match &node.data {
        NodeData::Element { name, .. } if name.ns == ns!(html) => Some(&name.local),
        _ => None,
    }
}

pub(crate) fn is_html_element(node: &Handle, local: &LocalName) -> bool {
    html_name(node) == Some(local)
}

pub(crate) fn is_element(node: &Handle) -> bool {
    matches!(node.data, NodeData::Element { .. })
}

/// Value of a non-namespaced attribute.
pub(crate) fn get_attr(node: &Handle, name: &str) -> Option<String> {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .find(|a| a.name.ns == ns!() && &*a.name.local == name)
            .map(|a| a.value.to_string()),
        _ => None,
    }
}

pub(crate) fn has_attr(node: &Handle, name: &str) -> bool {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .any(|a| a.name.ns == ns!() && &*a.name.local == name),
        _ => false,
    }
}

/// Sets (or adds) a non-namespaced attribute.
pub(crate) fn set_attr(node: &Handle, name: &str, value: &str) {
    if let NodeData::Element { attrs, .. } = &node.data {
        let mut attrs = attrs.borrow_mut();
        if let Some(existing) = attrs
            .iter_mut()
            .find(|a| a.name.ns == ns!() && &*a.name.local == name)
        {
            existing.value = StrTendril::from(value);
        } else {
            attrs.push(Attribute {
                name: QualName::new(None, ns!(), LocalName::from(name)),
                value: StrTendril::from(value),
            });
        }
    }
}

/// Replaces every attribute of an element.
pub(crate) fn replace_attrs(node: &Handle, new_attrs: Vec<(LocalName, String)>) {
    if let NodeData::Element { attrs, .. } = &node.data {
        *attrs.borrow_mut() = new_attrs
            .into_iter()
            .map(|(local, value)| Attribute {
                name: QualName::new(None, ns!(), local),
                value: StrTendril::from(value),
            })
            .collect();
    }
}

/// Attributes as `(namespaced, local name, value)`.
pub(crate) fn attrs_of(node: &Handle) -> Vec<(bool, LocalName, String)> {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .map(|a| {
                (
                    a.name.ns != ns!() || a.name.prefix.is_some(),
                    a.name.local.clone(),
                    a.value.to_string(),
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The children of `node`, including the contents of a `<template>`.
pub(crate) fn children(node: &Handle) -> Vec<Handle> {
    let mut out = node.children.borrow().clone();
    if let NodeData::Element {
        template_contents, ..
    } = &node.data
        && let Some(contents) = template_contents.borrow().as_ref()
    {
        out.extend(contents.children.borrow().iter().cloned());
    }
    out
}

pub(crate) fn make_text(value: &str) -> Handle {
    Node::new(NodeData::Text {
        contents: RefCell::new(StrTendril::from(value)),
    })
}

/// Replaces the children of `parent` (detaching the old ones).
pub(crate) fn set_children(parent: &Handle, new_children: Vec<Handle>) {
    let old = std::mem::take(&mut *parent.children.borrow_mut());
    for child in &old {
        child.parent.set(None);
    }
    for child in &new_children {
        child.parent.set(Some(Rc::downgrade(parent)));
    }
    *parent.children.borrow_mut() = new_children;
}

/// Concatenated text below `node`, bounded to `max` characters. Iterative.
pub(crate) fn text_content(node: &Handle, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut stack: Vec<Handle> = children(node).into_iter().rev().collect();
    while let Some(current) = stack.pop() {
        if count >= max {
            break;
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

/// Visits every node below `root` in document order without recursion. The
/// visitor gets the node and its depth (children of `root` have depth 1) and
/// returns whether to descend into it.
pub(crate) fn walk(root: &Handle, mut visit: impl FnMut(&Handle, usize) -> bool) {
    let mut stack: Vec<(Handle, usize)> =
        children(root).into_iter().rev().map(|c| (c, 1)).collect();
    while let Some((node, depth)) = stack.pop() {
        if visit(&node, depth) {
            stack.extend(children(&node).into_iter().rev().map(|c| (c, depth + 1)));
        }
    }
}
