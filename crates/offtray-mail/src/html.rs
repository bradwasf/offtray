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
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use html5ever::tree_builder::{TreeBuilder, TreeBuilderOpts};
use html5ever::{Attribute, LocalName, QualName, TokenizerResult, local_name, ns};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};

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
/// algorithm, byte for byte as html5ever's serializer (scripting disabled)
/// writes it, in one linear pass.
///
/// html5ever's own `write_escaped` searches for the next `<`, `>` (or `"`)
/// over the rest of the text before every `&` or `0xC2` byte, which is
/// quadratic for text full of `&`, U+00A0 or any U+0080-U+00BF character
/// (security review F-10: 3.9 million `&` took 212 s).
pub(crate) fn serialize_children(node: &Handle) -> String {
    serialize_with(node, TextMode::Escaped)
}

/// [`serialize_children`], but text nodes carry placeholders instead of `&`
/// and U+0080-U+00BF (see [`PLACEHOLDER_BASE`]), so that a serializer with
/// html5ever's escaping routine (ammonia's) has nothing quadratic to do.
/// Undo with [`restore_placeholders`].
pub(crate) fn serialize_children_with_placeholders(node: &Handle) -> String {
    serialize_with(node, TextMode::Placeholders)
}

/// Text placeholders live at `PLACEHOLDER_BASE + c` for `c` = `&` and
/// U+0080-U+00BF (plane-16 private use). Input that contains these 65 code
/// points has them replaced by U+FFFD first ([`neutralize_placeholders`]).
pub(crate) const PLACEHOLDER_BASE: u32 = 0x10_0000;

fn placeholder_source(c: char) -> Option<char> {
    let code = u32::from(c).checked_sub(PLACEHOLDER_BASE)?;
    (code == u32::from(b'&') || (0x80..=0xbf).contains(&code))
        .then(|| char::from_u32(code))
        .flatten()
}

/// Replaces the placeholder code points (if a sender used them) with U+FFFD.
pub(crate) fn neutralize_placeholders(input: &str) -> std::borrow::Cow<'_, str> {
    if input.chars().any(|c| placeholder_source(c).is_some()) {
        std::borrow::Cow::Owned(
            input
                .chars()
                .map(|c| {
                    if placeholder_source(c).is_some() {
                        '\u{fffd}'
                    } else {
                        c
                    }
                })
                .collect(),
        )
    } else {
        std::borrow::Cow::Borrowed(input)
    }
}

/// Replaces the placeholder code points with U+FFFD in every text node and
/// attribute value of a parsed tree, wherever they came from (literal
/// characters, numeric references such as `&#x100026;`, decoded headers or
/// charsets). Runs on the tree before any placeholder serialization, so the
/// only placeholders [`restore_placeholders`] sees are the serializer's own.
/// Iterative and linear in the tree.
pub(crate) fn neutralize_tree(root: &Handle) {
    let mut stack = vec![Rc::clone(root)];
    while let Some(node) = stack.pop() {
        match &node.data {
            NodeData::Text { contents } => {
                let replaced = match neutralize_placeholders(&contents.borrow()) {
                    Cow::Owned(clean) => Some(clean),
                    Cow::Borrowed(_) => None,
                };
                if let Some(clean) = replaced {
                    *contents.borrow_mut() = StrTendril::from(clean);
                }
            }
            NodeData::Element {
                attrs,
                template_contents,
                ..
            } => {
                for attr in attrs.borrow_mut().iter_mut() {
                    let replaced = match neutralize_placeholders(&attr.value) {
                        Cow::Owned(clean) => Some(clean),
                        Cow::Borrowed(_) => None,
                    };
                    if let Some(clean) = replaced {
                        attr.value = StrTendril::from(clean);
                    }
                }
                if let Some(contents) = template_contents.borrow().as_ref() {
                    stack.push(Rc::clone(contents));
                }
            }
            _ => {}
        }
        stack.extend(node.children.borrow().iter().cloned());
    }
}

/// Turns the placeholders back into what the serializer writes for them:
/// `&amp;`, `&nbsp;`, or the character itself.
pub(crate) fn restore_placeholders(serialized: &str) -> String {
    let mut out = String::with_capacity(serialized.len());
    for c in serialized.chars() {
        match placeholder_source(c) {
            Some('&') => out.push_str("&amp;"),
            Some('\u{a0}') => out.push_str("&nbsp;"),
            Some(original) => out.push(original),
            None => out.push(c),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextMode {
    Escaped,
    Placeholders,
}

fn push_escaped(out: &mut String, text: &str, attribute: bool, mode: TextMode) {
    for c in text.chars() {
        match c {
            '&' if mode == TextMode::Placeholders && !attribute => {
                out.push(char::from_u32(PLACEHOLDER_BASE + 0x26).unwrap_or('\u{fffd}'));
            }
            '\u{80}'..='\u{bf}' if mode == TextMode::Placeholders && !attribute => {
                out.push(char::from_u32(PLACEHOLDER_BASE + u32::from(c)).unwrap_or('\u{fffd}'));
            }
            // Defence in depth: the tree was neutralized already
            // (`neutralize_tree`), so a placeholder in the output can only be
            // one written above.
            c if mode == TextMode::Placeholders && placeholder_source(c).is_some() => {
                out.push('\u{fffd}');
            }
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
}

/// HTML elements whose children the serializer never writes.
fn is_void(name: &LocalName) -> bool {
    matches!(
        &**name,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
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

/// HTML elements whose text is written unescaped (scripting disabled, so
/// `noscript` is not one of them).
fn is_raw_text(name: &LocalName) -> bool {
    matches!(
        &**name,
        "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"
    )
}

enum Op {
    Open(Handle, bool),
    Close(LocalName),
}

fn serialize_with(node: &Handle, mode: TextMode) -> String {
    let mut out = String::new();
    // (node, parent is a raw-text element)
    let mut stack: Vec<Op> = node
        .children
        .borrow()
        .iter()
        .rev()
        .map(|c| Op::Open(c.clone(), false))
        .collect();
    while let Some(op) = stack.pop() {
        let (handle, raw_parent) = match op {
            Op::Close(name) => {
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
                continue;
            }
            Op::Open(handle, raw_parent) => (handle, raw_parent),
        };
        match &handle.data {
            NodeData::Element { name, attrs, .. } => {
                out.push('<');
                out.push_str(&name.local);
                for attr in attrs.borrow().iter() {
                    out.push(' ');
                    match &attr.name.ns {
                        ns if *ns == ns!() => {}
                        ns if *ns == ns!(xml) => out.push_str("xml:"),
                        ns if *ns == ns!(xmlns) => {
                            if attr.name.local != local_name!("xmlns") {
                                out.push_str("xmlns:");
                            }
                        }
                        ns if *ns == ns!(xlink) => out.push_str("xlink:"),
                        _ => out.push_str("unknown_namespace:"),
                    }
                    out.push_str(&attr.name.local);
                    out.push_str("=\"");
                    push_escaped(&mut out, &attr.value, true, mode);
                    out.push('"');
                }
                out.push('>');
                let html = name.ns == ns!(html);
                if html && is_void(&name.local) {
                    continue;
                }
                let raw = html && is_raw_text(&name.local);
                stack.push(Op::Close(name.local.clone()));
                stack.extend(
                    handle
                        .children
                        .borrow()
                        .iter()
                        .rev()
                        .map(|c| Op::Open(c.clone(), raw)),
                );
            }
            NodeData::Text { contents } => {
                if raw_parent {
                    out.push_str(&contents.borrow());
                } else {
                    push_escaped(&mut out, &contents.borrow(), false, mode);
                }
            }
            NodeData::Comment { contents } => {
                out.push_str("<!--");
                out.push_str(contents);
                out.push_str("-->");
            }
            NodeData::Doctype { name, .. } => {
                out.push_str("<!DOCTYPE ");
                out.push_str(name);
                out.push('>');
            }
            NodeData::ProcessingInstruction { target, contents } => {
                out.push_str("<?");
                out.push_str(target);
                out.push(' ');
                out.push_str(contents);
                out.push('>');
            }
            NodeData::Document => {}
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
    use markup5ever_rcdom::SerializableHandle;

    use super::*;

    fn library_serialization(node: &Handle) -> String {
        let mut out = Vec::new();
        let opts = SerializeOpts {
            scripting_enabled: false,
            traversal_scope: TraversalScope::ChildrenOnly(None),
            create_missing_parent: true,
        };
        assert!(serialize(&mut out, &SerializableHandle::from(node.clone()), opts).is_ok());
        String::from_utf8(out).unwrap_or_default()
    }

    /// The linear serializer writes exactly what html5ever's does, on every
    /// fixture HTML body and corpus sample parsed raw (comments, foreign
    /// content, raw text and all) and on escaping-heavy markup.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_serializer_matches_html5ever_byte_for_byte() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let pack: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("hostile-html.json")).unwrap())
                .unwrap();
        let mut inputs: Vec<String> = pack["sanitizerCorpus"]["samples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["html"].as_str().unwrap().to_owned())
            .collect();
        inputs.extend(
            pack["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|m| m["html"].as_str().map(str::to_owned)),
        );
        inputs.extend(
            [
                "a &amp; b \u{a0} \u{a9} \u{bf}\u{c0} &lt;&gt; \"q\" 'q'",
                "<p title=\"&amp;&quot;\u{a0}<>\u{a9}\" lang=en>x</p><br><img alt=\"\u{a0}\">",
                "<svg><a xlink:href=\"#x\" xml:lang=\"en\" xmlns:foo=\"u\"></a></svg>",
                "<style>a&b<c</style><script>&amp;</script><xmp>&</xmp><noscript>&amp;</noscript>",
                "<!-- c --><?pi x?><table>x<tr><td>&nbsp;</td></tr></table>",
                "<pre>\n\nx</pre><textarea>\nt&amp;</textarea><template><b>t</b></template>",
            ]
            .map(str::to_owned),
        );
        for html in inputs {
            let body = parse_body(&html, DEFAULT_CAPS);
            assert_eq!(
                serialize_children(&body),
                library_serialization(&body),
                "{html:?}"
            );
        }
    }

    #[test]
    fn placeholders_round_trip_and_cannot_be_forged() {
        let body = parse_body(
            "<p title=\"&amp;\">a &amp; \u{a0} \u{a9} \u{bf} \u{c0}</p>",
            DEFAULT_CAPS,
        );
        let with = serialize_children_with_placeholders(&body);
        assert!(!with.contains("&amp; ") && !with.contains('\u{a0}') && !with.contains('\u{a9}'));
        assert!(with.contains("title=\"&amp;\""));
        assert_eq!(restore_placeholders(&with), serialize_children(&body));
        let forged = "\u{100026}\u{1000a0}x\u{100041}";
        assert_eq!(
            neutralize_placeholders(forged),
            "\u{fffd}\u{fffd}x\u{100041}"
        );
    }

    #[test]
    fn serialization_is_linear_in_escaping_heavy_text() {
        for text in [
            "&".repeat(2_000_000),
            "\u{a0}".repeat(1_000_000),
            "\u{a9}".repeat(1_000_000),
        ] {
            let body = make_text(&text);
            let parent = empty_body();
            set_children(&parent, vec![body]);
            let started = std::time::Instant::now();
            let _ = serialize_children(&parent);
            let _ = serialize_children_with_placeholders(&parent);
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
        }
    }
}
