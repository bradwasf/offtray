//! Plain-text derivation for snippets, search and the text alternative of
//! outgoing mail. Uses the WHATWG parser and never resolves URLs.

use markup5ever_rcdom::{Handle, NodeData};

use crate::html::quote::{
    QUOTE_ATTR, is_attribution_block, is_quote_container, next_element_siblings,
    starts_trailing_quote, strip_quoted_text,
};
use crate::html::{DEFAULT_CAPS, children, get_attr, html_name, is_element, parse_body};
use crate::text::{
    is_control, is_control_except_whitespace, is_invisible, truncate_chars, truncate_graphemes,
};

/// Elements whose content is not rendered as text.
const SKIP: &[&str] = &[
    "script", "style", "head", "title", "template", "noscript", "svg", "math", "object", "iframe",
    "frame", "frameset", "embed", "applet", "select", "textarea", "button", "audio", "video",
    "canvas", "map",
];

/// Blocks separated from their surroundings by a blank line.
const PARAGRAPH: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "dl",
    "blockquote",
    "table",
    "pre",
    "figure",
    "address",
];

/// Blocks that start on a new line.
const LINE: &[&str] = &[
    "article",
    "aside",
    "center",
    "dd",
    "details",
    "dialog",
    "div",
    "dt",
    "fieldset",
    "figcaption",
    "footer",
    "form",
    "header",
    "li",
    "main",
    "nav",
    "section",
    "summary",
    "tbody",
    "tfoot",
    "thead",
    "tr",
    "caption",
];

/// Options of [`html_to_text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HtmlToTextOptions {
    /// Leave out quoted history (blockquote, client quote containers,
    /// attribution lines).
    pub skip_quotes: bool,
    /// With `skip_quotes`, also leave out elements carrying the sanitizer's
    /// quote marker ([`QUOTE_ATTR`]). Set it ONLY for the output of
    /// `sanitize_email_html`: the sanitizer removes every `data-offtray-*`
    /// attribute of the input and sets the marker itself, on the quoted
    /// history it found by class, id and tag before it removed those. On any
    /// other HTML the marker is the sender's, and trusting it would let a
    /// sender hide text (review note I-1). Off by default.
    pub trusted_markers: bool,
    /// Maximum output length in characters.
    pub max_chars: usize,
    /// Maximum input length in characters that is parsed.
    pub max_input_chars: usize,
}

impl Default for HtmlToTextOptions {
    fn default() -> Self {
        Self {
            skip_quotes: false,
            trusted_markers: false,
            max_chars: 2_000_000,
            max_input_chars: 4_000_000,
        }
    }
}

/// Output pieces before line breaks are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Break {
    Soft,
    Hard,
}

enum Piece {
    Text(String),
    Break(Break),
}

enum Frame {
    Node(Handle, bool),
    Close(Piece),
}

struct Output {
    pieces: Vec<Piece>,
    chars: usize,
    /// True when nothing but breaks or a newline was written last.
    at_line_start: bool,
}

impl Output {
    fn push_text(&mut self, value: String) {
        if value.is_empty() {
            return;
        }
        self.chars += value.chars().count();
        self.at_line_start = value.ends_with('\n');
        self.pieces.push(Piece::Text(value));
    }

    fn push_break(&mut self, kind: Break) {
        self.at_line_start = true;
        self.pieces.push(Piece::Break(kind));
    }

    fn push(&mut self, piece: Piece) {
        match piece {
            Piece::Text(t) => self.push_text(t),
            Piece::Break(b) => self.push_break(b),
        }
    }
}

fn collapse_spaces(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_space = false;
    for c in raw.chars() {
        if matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{c}') {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn child_frames(node: &Handle, pre: bool, options: HtmlToTextOptions) -> Vec<Frame> {
    let skip_quotes = options.skip_quotes;
    let kids = children(node);
    let next = if skip_quotes {
        next_element_siblings(&kids)
    } else {
        Vec::new()
    };
    let mut frames = Vec::with_capacity(kids.len());
    let mut trailing_quote = false;
    for (i, kid) in kids.into_iter().enumerate() {
        if trailing_quote {
            continue;
        }
        if skip_quotes && is_element(&kid) {
            if starts_trailing_quote(&kid) {
                trailing_quote = true;
                continue;
            }
            if is_quote_container(&kid)
                || (options.trusted_markers && get_attr(&kid, QUOTE_ATTR).as_deref() == Some("1"))
                || is_attribution_block(&kid, next.get(i).and_then(Option::as_ref))
            {
                continue;
            }
        }
        frames.push(Frame::Node(kid, pre));
    }
    frames
}

/// Converts (untrusted) HTML to readable plain text. Block elements become
/// line breaks, list items get a `- ` prefix, `pre` keeps its whitespace,
/// non-rendered content (scripts, styles, SVG, form controls) is dropped.
pub fn html_to_text(html: &str, options: HtmlToTextOptions) -> String {
    let body = parse_body(truncate_chars(html, options.max_input_chars), DEFAULT_CAPS);
    let mut out = Output {
        pieces: Vec::new(),
        chars: 0,
        at_line_start: true,
    };
    let mut stack: Vec<Frame> = child_frames(&body, false, options);
    stack.reverse();

    while let Some(frame) = stack.pop() {
        if out.chars >= options.max_chars {
            break;
        }
        let (node, pre) = match frame {
            Frame::Close(piece) => {
                out.push(piece);
                continue;
            }
            Frame::Node(node, pre) => (node, pre),
        };
        if let NodeData::Text { contents } = &node.data {
            let raw: String = contents
                .borrow()
                .chars()
                .filter(|&c| !is_control_except_whitespace(c))
                .collect();
            if pre {
                out.push_text(raw);
            } else {
                let collapsed = collapse_spaces(&raw);
                let value = if out.at_line_start {
                    collapsed.trim_start_matches(' ').to_owned()
                } else {
                    collapsed
                };
                out.push_text(value);
            }
            continue;
        }
        let Some(tag) = html_name(&node).map(ToString::to_string) else {
            continue;
        };
        let tag = tag.as_str();
        if SKIP.contains(&tag) {
            continue;
        }
        match tag {
            "br" => {
                out.push_text("\n".to_owned());
                continue;
            }
            "img" => {
                if let Some(alt) = get_attr(&node, "alt") {
                    let alt = alt.trim();
                    if !alt.is_empty() && alt.chars().count() <= 200 {
                        out.push_text(alt.chars().filter(|&c| !is_control(c)).collect());
                    }
                }
                continue;
            }
            "hr" => {
                out.push_break(Break::Hard);
                continue;
            }
            _ => {}
        }
        if tag == "td" || tag == "th" {
            stack.push(Frame::Close(Piece::Text(" ".to_owned())));
        } else if PARAGRAPH.contains(&tag) {
            out.push_break(Break::Hard);
            stack.push(Frame::Close(Piece::Break(Break::Hard)));
        } else if LINE.contains(&tag) {
            out.push_break(Break::Soft);
            stack.push(Frame::Close(Piece::Break(Break::Soft)));
        }
        if tag == "li" {
            out.push_text("- ".to_owned());
        }
        let mut kids = child_frames(&node, pre || tag == "pre", options);
        kids.reverse();
        stack.extend(kids);
    }

    let joined = resolve_breaks(out.pieces);
    let lines: Vec<&str> = joined
        .split('\n')
        .map(|line| line.trim_end_matches([' ', '\t', '\u{a0}']))
        .collect();
    let text = lines.join("\n");
    let text = text.trim_start_matches('\n').trim_end();
    truncate_chars(text, options.max_chars).to_owned()
}

/// Turns runs of breaks and newlines (with only spaces and tabs between them)
/// into one or two newlines: two when the run contains a hard break, else as
/// many newlines as the run contains (at most two, at least one).
fn resolve_breaks(pieces: Vec<Piece>) -> String {
    let mut out = String::new();
    let mut run: Option<(usize, bool)> = None; // (newlines, hard)
    let mut pending_ws = String::new();
    let flush = |out: &mut String, run: &mut Option<(usize, bool)>| {
        if let Some((newlines, hard)) = run.take() {
            let wanted = if hard { 2 } else { newlines.clamp(1, 2) };
            for _ in 0..wanted {
                out.push('\n');
            }
        }
    };
    for piece in pieces {
        match piece {
            Piece::Break(kind) => {
                pending_ws.clear();
                let entry = run.get_or_insert((0, false));
                entry.1 |= kind == Break::Hard;
            }
            Piece::Text(text) => {
                for c in text.chars() {
                    if c == '\n' {
                        pending_ws.clear();
                        let entry = run.get_or_insert((0, false));
                        entry.0 += 1;
                    } else if run.is_some() && (c == ' ' || c == '\t') {
                        pending_ws.push(c);
                    } else {
                        flush(&mut out, &mut run);
                        out.push_str(&pending_ws);
                        pending_ws.clear();
                        out.push(c);
                    }
                }
            }
        }
    }
    flush(&mut out, &mut run);
    out
}

/// One-line preview: quoted history and invisible preheader padding removed,
/// whitespace collapsed, capped at `max_graphemes` user-perceived characters.
/// Prefers the plain-text body and falls back to the HTML.
pub fn make_snippet(text: Option<&str>, html: Option<&str>, max_graphemes: usize) -> String {
    let source = match (text, html) {
        (Some(t), _) if !t.trim().is_empty() => strip_quoted_text(truncate_chars(t, 100_000)),
        (_, Some(h)) if !h.is_empty() => html_to_text(
            h,
            HtmlToTextOptions {
                skip_quotes: true,
                max_chars: 100_000,
                max_input_chars: 1_000_000,
                ..HtmlToTextOptions::default()
            },
        ),
        _ => String::new(),
    };
    let mut cleaned = String::with_capacity(source.len());
    let mut in_space = false;
    for c in source.chars() {
        if is_invisible(c) {
            continue;
        }
        let space = is_control(c)
            || c.is_whitespace()
            || matches!(
                c,
                '\u{a0}' | '\u{2000}'
                    ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
            );
        if space {
            if !in_space && !cleaned.is_empty() {
                cleaned.push(' ');
            }
            in_space = true;
        } else {
            cleaned.push(c);
            in_space = false;
        }
    }
    truncate_graphemes(cleaned.trim_end(), max_graphemes)
        .trim()
        .to_owned()
}
