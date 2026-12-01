//! A linear pre-scan that bounds the per-tag cost of html5ever.
//!
//! html5ever's tokenizer compares every new attribute of a tag with all the
//! attributes it already has, so one tag with `n` attributes costs `O(n²)`
//! (400,000 attributes: about 26 s). Every markup string this crate hands to
//! an HTML parser first passes [`guard_markup`]:
//!
//! 1. **Check.** A context-free scan computes an upper bound of the
//!    attributes of every tag *in every interpretation*: it starts a tag
//!    automaton at every `<` (whether the parser will be in text, raw text,
//!    a comment, a quoted value or CDATA there or not), merges runs that
//!    reach the same automaton state at the same byte (their futures are
//!    identical, so the larger count bounds both) and fails when any run
//!    exceeds [`MAX_ATTRIBUTES_PER_TAG`]. Inside a tag the HTML tokenizer
//!    does not depend on the tree builder, and every tag token begins with
//!    `<` + letter or `</` + letter, so this bound holds whatever state the
//!    tree builder puts the tokenizer in. At most 12 states are alive at any
//!    byte and bytes outside any run are skipped with a search for `<`, so
//!    the check is linear. Almost every document passes unchanged.
//! 2. **Filter.** Otherwise a spec-shaped tokenizer for HTML content (text,
//!    comments, bogus comments, raw-text and RCDATA elements, the tag states
//!    with `"`/`'` quoting) drops, in each tag, every attribute after the
//!    first [`MAX_ATTRIBUTES_PER_TAG`] and every attribute that would take the
//!    tag's attributes past [`MAX_TAG_ATTRIBUTE_BYTES`]. A dropped run of
//!    attributes becomes one space, so no two kept pieces of input are joined
//!    into new syntax, and only bytes are removed. The result is checked
//!    again (step 1).
//! 3. **Degrade.** If the check still fails (the filter's idea of the
//!    context disagrees with some interpretation, e.g. foreign content or
//!    script-data escapes), the whole input is escaped to plain text, which
//!    the parser reads in linear time.

use std::borrow::Cow;

/// Attributes kept per tag. Real mail stays far below this (newsletters use
/// a dozen or so); 256 bounds html5ever's duplicate check to 32,768
/// comparisons per tag.
pub(crate) const MAX_ATTRIBUTES_PER_TAG: u32 = 256;

/// Bytes of attributes kept per tag: room for a 2 MiB inline image as a
/// base64 `data:` URI (about 2.8 MB) plus the usual attributes.
pub(crate) const MAX_TAG_ATTRIBUTE_BYTES: usize = 3 * 1024 * 1024;

/// What [`guard_markup`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuardOutcome {
    Unchanged,
    /// Excess attributes were dropped.
    AttributesDropped,
    /// The input was escaped to plain text.
    Degraded,
}

/// States of the HTML tokenizer between `<` and the end of a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    TagOpen,
    EndTagOpen,
    TagName,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    ValueDq,
    ValueSq,
    ValueUnq,
    AfterQuoted,
    SelfClosing,
}

const STATES: usize = 12;

impl St {
    const fn index(self) -> usize {
        self as usize
    }

    const ALL: [Self; STATES] = [
        Self::TagOpen,
        Self::EndTagOpen,
        Self::TagName,
        Self::BeforeAttrName,
        Self::AttrName,
        Self::AfterAttrName,
        Self::BeforeAttrValue,
        Self::ValueDq,
        Self::ValueSq,
        Self::ValueUnq,
        Self::AfterQuoted,
        Self::SelfClosing,
    ];
}

/// HTML whitespace in tag states (CR counts: the tokenizer turns it into LF).
const fn is_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0c | b' ' | b'\r')
}

/// One tokenizer step inside a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Next state; `true` when this byte starts a new attribute.
    Next(St, bool),
    /// The tag ends after this byte (`>`).
    End,
    /// Not a tag after all (`<` or `</` not followed by a letter).
    Die,
}

const fn step(st: St, b: u8) -> Step {
    use Step::{Die, End, Next};
    match st {
        St::TagOpen => match b {
            b'/' => Next(St::EndTagOpen, false),
            _ if b.is_ascii_alphabetic() => Next(St::TagName, false),
            _ => Die,
        },
        St::EndTagOpen => {
            if b.is_ascii_alphabetic() {
                Next(St::TagName, false)
            } else {
                Die
            }
        }
        St::TagName => match b {
            b'/' => Next(St::SelfClosing, false),
            b'>' => End,
            _ if is_ws(b) => Next(St::BeforeAttrName, false),
            _ => Next(St::TagName, false),
        },
        // After a quoted value or a `/`, a byte that is neither `/`, `>` nor
        // whitespace starts an attribute, exactly as before an attribute name.
        St::BeforeAttrName | St::AfterQuoted | St::SelfClosing => match b {
            b'/' => Next(St::SelfClosing, false),
            b'>' => End,
            _ if is_ws(b) => Next(St::BeforeAttrName, false),
            _ => Next(St::AttrName, true),
        },
        St::AttrName => match b {
            b'/' => Next(St::SelfClosing, false),
            b'>' => End,
            b'=' => Next(St::BeforeAttrValue, false),
            _ if is_ws(b) => Next(St::AfterAttrName, false),
            _ => Next(St::AttrName, false),
        },
        St::AfterAttrName => match b {
            b'/' => Next(St::SelfClosing, false),
            b'>' => End,
            b'=' => Next(St::BeforeAttrValue, false),
            _ if is_ws(b) => Next(St::AfterAttrName, false),
            _ => Next(St::AttrName, true),
        },
        St::BeforeAttrValue => match b {
            b'"' => Next(St::ValueDq, false),
            b'\'' => Next(St::ValueSq, false),
            b'>' => End,
            _ if is_ws(b) => Next(St::BeforeAttrValue, false),
            _ => Next(St::ValueUnq, false),
        },
        St::ValueDq => match b {
            b'"' => Next(St::AfterQuoted, false),
            _ => Next(St::ValueDq, false),
        },
        St::ValueSq => match b {
            b'\'' => Next(St::AfterQuoted, false),
            _ => Next(St::ValueSq, false),
        },
        St::ValueUnq => match b {
            b'>' => End,
            _ if is_ws(b) => Next(St::BeforeAttrName, false),
            _ => Next(St::ValueUnq, false),
        },
    }
}

/// The context-free check: `true` when no tag in any interpretation of
/// `input` has more than `max` attributes.
pub(crate) fn within_attribute_cap(input: &[u8], max: u32) -> bool {
    let mut runs: [Option<u32>; STATES] = [None; STATES];
    let mut alive = false;
    let mut i = 0;
    while i < input.len() {
        if !alive {
            // Nothing to track until the next `<`.
            match input[i..].iter().position(|&b| b == b'<') {
                Some(offset) => i += offset,
                None => return true,
            }
        }
        let b = input[i];
        let mut next: [Option<u32>; STATES] = [None; STATES];
        alive = false;
        for st in St::ALL {
            let Some(count) = runs[st.index()] else {
                continue;
            };
            if let Step::Next(to, new_attribute) = step(st, b) {
                let count = count + u32::from(new_attribute);
                if count > max {
                    return false;
                }
                let slot = &mut next[to.index()];
                *slot = Some(slot.map_or(count, |c| c.max(count)));
                alive = true;
            }
        }
        if b == b'<' {
            next[St::TagOpen.index()].get_or_insert(0);
            alive = true;
        }
        runs = next;
        i += 1;
    }
    true
}

/// Elements whose content the tokenizer reads as raw text or RCDATA in
/// HTML content (scripting disabled, as the reader frame).
const RAW_TEXT: &[&str] = &[
    "script",
    "style",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "textarea",
    "title",
    "plaintext",
];

fn starts_with_ignore_case(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// End of a comment that starts at `start` (`<!--`), per the tokenizer:
/// `<!-->`, `<!--->`, else the first `-->` or `--!>`.
fn comment_end(input: &[u8], start: usize) -> usize {
    let body = start + 4;
    if input.get(body) == Some(&b'>') {
        return body + 1;
    }
    if input.get(body..body + 2) == Some(b"->") {
        return body + 2;
    }
    let mut i = body;
    while let Some(dash) = find(input, i, b"--") {
        match input.get(dash + 2) {
            Some(b'>') => return dash + 3,
            Some(b'!') if input.get(dash + 3) == Some(&b'>') => return dash + 4,
            _ => i = dash + 1,
        }
    }
    input.len()
}

/// Start of the end tag `</name` (followed by whitespace, `/`, `>` or the
/// end) at or after `from`, or the end of the input.
fn raw_text_end(input: &[u8], from: usize, name: &[u8]) -> usize {
    let mut i = from;
    while let Some(lt) = find(input, i, b"</") {
        let after = lt + 2;
        if starts_with_ignore_case(&input[after..], name) {
            match input.get(after + name.len()) {
                None => return lt,
                Some(&b) if is_ws(b) || b == b'/' || b == b'>' => return lt,
                _ => {}
            }
        }
        i = lt + 1;
    }
    input.len()
}

/// Byte ranges to remove, in order.
struct Drops {
    ranges: Vec<(usize, usize)>,
}

impl Drops {
    fn push(&mut self, input: &[u8], start: usize, end: usize) {
        if let Some(last) = self.ranges.last_mut()
            && input[last.1..start].iter().all(|&b| is_ws(b))
        {
            last.1 = end;
            return;
        }
        self.ranges.push((start, end));
    }
}

/// Scans one tag starting at `start` (`<`); records attributes to drop and
/// returns the position after the tag and its lower-cased name when the
/// name is short enough to be a raw-text element.
fn scan_tag(input: &[u8], start: usize, drops: &mut Drops) -> (usize, Option<String>, bool) {
    let mut st = St::TagOpen;
    let mut i = start + 1;
    let mut name_start = 0;
    let mut name_end = 0;
    let mut attributes = 0u32;
    let mut kept_bytes = 0usize;
    let mut current: Option<(usize, usize)> = None; // (start, last byte)
    let mut finish = |current: &mut Option<(usize, usize)>, attributes: u32, drops: &mut Drops| {
        if let Some((s, last)) = current.take() {
            let len = last + 1 - s;
            if attributes <= MAX_ATTRIBUTES_PER_TAG && kept_bytes + len <= MAX_TAG_ATTRIBUTE_BYTES {
                kept_bytes += len;
            } else {
                drops.push(input, s, last + 1);
            }
        }
    };
    let end_tag = input.get(start + 1) == Some(&b'/');
    while i < input.len() {
        let b = input[i];
        match step(st, b) {
            Step::Die => return (i, None, end_tag),
            Step::End => {
                finish(&mut current, attributes, drops);
                let name = &input[name_start..name_end];
                let lower =
                    (name.len() <= 9).then(|| String::from_utf8_lossy(name).to_ascii_lowercase());
                return (i + 1, lower, end_tag);
            }
            Step::Next(to, new_attribute) => {
                if to == St::TagName && st != St::TagName {
                    name_start = i;
                }
                if to == St::TagName {
                    name_end = i + 1;
                }
                if new_attribute {
                    finish(&mut current, attributes, drops);
                    attributes += 1;
                    current = Some((i, i));
                } else if let Some((_, last)) = current.as_mut()
                    && matches!(
                        to,
                        St::AttrName | St::ValueDq | St::ValueSq | St::ValueUnq | St::AfterQuoted
                    )
                {
                    *last = i;
                }
                st = to;
            }
        }
        i += 1;
    }
    // End of input inside the tag: the parser drops the tag, but it builds
    // the attributes first.
    finish(&mut current, attributes, drops);
    (input.len(), None, end_tag)
}

/// The filter (step 2): ranges to drop from `input`.
fn filter_ranges(input: &[u8]) -> Vec<(usize, usize)> {
    let mut drops = Drops { ranges: Vec::new() };
    let mut i = 0;
    while let Some(offset) = input[i..].iter().position(|&b| b == b'<') {
        let lt = i + offset;
        let rest = &input[lt..];
        i = if rest.starts_with(b"<!--") {
            comment_end(input, lt)
        } else if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            find(input, lt, b">").map_or(input.len(), |gt| gt + 1)
        } else if rest.starts_with(b"</") {
            match rest.get(2) {
                Some(b) if b.is_ascii_alphabetic() => scan_tag(input, lt, &mut drops).0,
                Some(b'>') => lt + 3,
                Some(_) => find(input, lt, b">").map_or(input.len(), |gt| gt + 1),
                None => input.len(),
            }
        } else if rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
            let (after, name, end_tag) = scan_tag(input, lt, &mut drops);
            match name {
                Some(name) if !end_tag && name == "plaintext" => input.len(),
                Some(name) if !end_tag && RAW_TEXT.contains(&name.as_str()) => {
                    raw_text_end(input, after, name.as_bytes())
                }
                _ => after,
            }
        } else {
            lt + 1
        };
        if i >= input.len() {
            break;
        }
    }
    drops.ranges
}

fn apply(input: &str, ranges: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    for &(start, end) in ranges {
        out.push_str(&input[copied..start]);
        // One separator: the dropped run becomes a space unless one is there.
        if !out.as_bytes().last().is_some_and(|&b| is_ws(b)) {
            out.push(' ');
        }
        copied = end;
    }
    out.push_str(&input[copied..]);
    out
}

/// Escapes `&`, `<` and `>`: the parser reads the result as plain text.
fn escape_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + input.len() / 8);
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// Bounds the per-tag cost of `input` for html5ever (see the module docs).
/// Linear in the input; borrows when nothing needs to change.
pub(crate) fn guard_markup(input: &str) -> (Cow<'_, str>, GuardOutcome) {
    if within_attribute_cap(input.as_bytes(), MAX_ATTRIBUTES_PER_TAG) {
        return (Cow::Borrowed(input), GuardOutcome::Unchanged);
    }
    let filtered = apply(input, &filter_ranges(input.as_bytes()));
    if within_attribute_cap(filtered.as_bytes(), MAX_ATTRIBUTES_PER_TAG) {
        (Cow::Owned(filtered), GuardOutcome::AttributesDropped)
    } else {
        (Cow::Owned(escape_text(input)), GuardOutcome::Degraded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn each(n: usize, f: impl Fn(usize) -> String) -> String {
        (0..n).fold(String::new(), |mut s, i| {
            s.push_str(&f(i));
            s
        })
    }

    fn attrs(n: usize) -> String {
        each(n, |i| format!(" a{i}"))
    }

    #[test]
    fn ordinary_markup_is_borrowed_unchanged() {
        for html in [
            "",
            "plain text",
            "<p class=\"x\" style=\"color:red\">a</p><img src=x alt='b'>",
            "<!-- <p a b c> --><style>a<b{}</style><script>if (a<b) {}</script>",
            "a < b > c <3 </ > <!doctype html> <?xml?> <![CDATA[x]]>",
            "<p title=\"unterminated",
        ] {
            let (out, outcome) = guard_markup(html);
            assert_eq!(outcome, GuardOutcome::Unchanged, "{html}");
            assert!(matches!(out, Cow::Borrowed(_)));
        }
    }

    #[test]
    fn counts_attributes_per_tag_in_every_interpretation() {
        assert!(within_attribute_cap(
            format!("<p{}>", attrs(256)).as_bytes(),
            256
        ));
        assert!(!within_attribute_cap(
            format!("<p{}>", attrs(257)).as_bytes(),
            256
        ));
        // End tags build attributes too.
        assert!(!within_attribute_cap(
            format!("</p{}>", attrs(300)).as_bytes(),
            256
        ));
        // Unterminated tags are still tokenized.
        assert!(!within_attribute_cap(
            format!("<p{}", attrs(300)).as_bytes(),
            256
        ));
        // Hidden in a quoted value, a comment or raw text of one
        // interpretation: still counted.
        for wrapper in [
            format!("<x title=\"<p{}>\">", attrs(300)),
            format!("<!-- <p{}> -->", attrs(300)),
            format!("<style><p{}></style>", attrs(300)),
            format!("<svg><![CDATA[ <p{}> ]]></svg>", attrs(300)),
        ] {
            assert!(!within_attribute_cap(wrapper.as_bytes(), 256), "{wrapper}");
        }
        // Quoted values with `>` do not end the tag.
        let quoted: String = each(300, |i| format!(" a{i}=\">\""));
        assert!(!within_attribute_cap(
            format!("<p{quoted}>").as_bytes(),
            256
        ));
        // Duplicates are counted too (conservative).
        assert!(!within_attribute_cap(
            format!("<p{}>", " a".repeat(300)).as_bytes(),
            256
        ));
    }

    #[test]
    fn drops_excess_attributes_and_keeps_the_rest() {
        let html = format!("<p{} class=\"last\">text</p><b x=1>y</b>", attrs(300));
        let (out, outcome) = guard_markup(&html);
        assert_eq!(outcome, GuardOutcome::AttributesDropped);
        assert!(
            out.starts_with(&format!("<p{} >text</p>", attrs(256))),
            "{out}"
        );
        assert!(out.ends_with("<b x=1>y</b>"));
        assert!(!out.contains("last"));
        // Applying the guard again changes nothing.
        assert_eq!(guard_markup(&out).1, GuardOutcome::Unchanged);
    }

    #[test]
    fn dropping_never_joins_pieces_or_makes_tags_self_closing() {
        let tail: String = each(300, |i| format!("/a{i}"));
        let svg = format!("<svg><g{tail}>x</g></svg>");
        let (out, _) = guard_markup(&svg);
        assert!(!out.contains("/>"), "{out}");
        let quoted: String = each(300, |i| format!("a{i}=\"v\""));
        let p = format!("<p {quoted}>x</p>");
        let (out, _) = guard_markup(&p);
        assert!(out.ends_with("\" >x</p>"), "{}", &out[out.len() - 20..]);
        assert_eq!(guard_markup(&out).1, GuardOutcome::Unchanged);
    }

    #[test]
    fn handles_raw_text_comments_and_quotes_like_the_tokenizer() {
        // Attribute-heavy fake tags inside raw text are not real tags for the
        // filter; the check still sees them, so the input is escaped.
        let hidden = format!("<style><p{}></style><p>after</p>", attrs(300));
        let (out, outcome) = guard_markup(&hidden);
        assert_eq!(outcome, GuardOutcome::Degraded);
        assert!(!out.contains('<'));
        // A real tag after a raw-text element is filtered.
        let real = format!("<style>a{{}}</style><p{}>after</p>", attrs(300));
        let (out, outcome) = guard_markup(&real);
        assert_eq!(outcome, GuardOutcome::AttributesDropped);
        assert!(out.starts_with("<style>a{}</style><p"));
        assert!(out.ends_with(">after</p>"));
        // `>` inside quotes does not end the tag; `'` quoting works too.
        let quoted: String = each(300, |i| format!(" a{i}='>'"));
        let p = format!("<p{quoted}>z");
        let (out, outcome) = guard_markup(&p);
        assert_eq!(outcome, GuardOutcome::AttributesDropped);
        assert!(out.ends_with(" >z"), "{}", &out[out.len() - 20..]);
    }

    #[test]
    fn keeps_a_large_inline_image_and_drops_an_oversized_attribute() {
        let image = format!(
            "<img alt=x src=\"data:image/png;base64,{}\">",
            "A".repeat(2_900_000)
        );
        assert_eq!(guard_markup(&image).1, GuardOutcome::Unchanged);
        let ranges = filter_ranges(
            format!("<p a=\"{}\" b=1>", "A".repeat(MAX_TAG_ATTRIBUTE_BYTES)).as_bytes(),
        );
        assert_eq!(ranges.len(), 1);
    }

    /// Every HTML body of the fixture packs (the demo newsletters included)
    /// and every corpus sample passes the guard untouched.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn fixture_markup_is_never_altered() {
        use base64::Engine as _;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let load = |name: &str| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
        };
        let mut checked = 0;
        for pack in [
            "demo-personal.json",
            "demo-work.json",
            "edge.json",
            "hostile-html.json",
            "prompt-injection.json",
        ] {
            let pack = load(pack);
            for message in pack["messages"].as_array().unwrap() {
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(message["rawBase64"].as_str().unwrap())
                    .unwrap();
                let Ok(parsed) =
                    crate::mime::parse_message(&raw, &crate::mime::MimeLimits::default())
                else {
                    continue;
                };
                for html in parsed
                    .html
                    .iter()
                    .chain(message["html"].as_str().map(str::to_owned).iter())
                {
                    assert_eq!(
                        guard_markup(html).1,
                        GuardOutcome::Unchanged,
                        "{}",
                        message["id"]
                    );
                    checked += 1;
                }
            }
        }
        let pack = load("hostile-html.json");
        for sample in pack["sanitizerCorpus"]["samples"].as_array().unwrap() {
            let html = sample["html"].as_str().unwrap();
            assert_eq!(
                guard_markup(html).1,
                GuardOutcome::Unchanged,
                "{}",
                sample["id"]
            );
            checked += 1;
        }
        assert!(checked > 300, "{checked}");
    }

    #[test]
    fn the_check_is_linear_on_adversarial_input() {
        // Thousands of overlapping potential tags: each `<` spawns a run.
        let html = "<a x=\"<b y='<c z=".repeat(200_000);
        let started = std::time::Instant::now();
        let _ = guard_markup(&html);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
