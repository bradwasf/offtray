//! Allowlists for the two sanitizer profiles. Anything not listed here is
//! removed. Attribute values are validated by [`validate_attribute`].

use std::sync::LazyLock;

use regex::Regex;

use super::css::{StyleProfile, filter_style};
use crate::html::quote::QUOTE_ATTR;
use crate::text::{is_control, truncate_chars};

/// Marker the sanitizer sets on `<img>` whose remote source was removed.
pub const BLOCKED_ATTR: &str = "data-offtray-blocked";

/// Prefix of the private marker attributes ([`BLOCKED_ATTR`] and
/// [`QUOTE_ATTR`]) that the reader UI acts on. Only the pipeline sets them:
/// every attribute with this prefix is removed from the input before quoted
/// history is detected (review note I-1).
pub const PRIVATE_ATTR_PREFIX: &str = "data-offtray-";

/// True for an attribute name the input may not carry (see
/// [`PRIVATE_ATTR_PREFIX`]). ASCII case-insensitive.
pub fn is_private_attribute(name: &str) -> bool {
    name.get(..PRIVATE_ATTR_PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(PRIVATE_ATTR_PREFIX))
}

/// `rel` set on every link.
pub const LINK_REL: &str = "noopener noreferrer nofollow";

/// Elements removed together with everything inside them before the
/// allowlist runs: executable, embedding, form-control, metadata, raw-text
/// and foreign content. Other disallowed elements are unwrapped (their text
/// is kept).
pub const DROP_SUBTREE: &[&str] = &[
    "script",
    "style",
    "template",
    "svg",
    "math",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "applet",
    "noscript",
    "noembed",
    "noframes",
    "xmp",
    "plaintext",
    "title",
    "head",
    "meta",
    "link",
    "base",
    "audio",
    "video",
    "source",
    "track",
    "canvas",
    "map",
    "area",
    "input",
    "button",
    "select",
    "textarea",
    "option",
    "optgroup",
    "datalist",
    "output",
    "dialog",
    "portal",
    "slot",
    "param",
    "keygen",
    "menu",
    "image",
    "isindex",
    "listing",
    "fencedframe",
    "selectedcontent",
    "bgsound",
];

const EMAIL_TAGS: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "font",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
    "wbr",
];

const COMPOSE_TAGS: &[&str] = &[
    "a",
    "b",
    "strong",
    "i",
    "em",
    "u",
    "s",
    "strike",
    "del",
    "sub",
    "sup",
    "p",
    "br",
    "div",
    "span",
    "ul",
    "ol",
    "li",
    "blockquote",
    "pre",
    "code",
    "hr",
    "h1",
    "h2",
    "h3",
];

/// A sanitizer profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub profile: StyleProfile,
    pub tags: &'static [&'static str],
    pub images: bool,
    pub mark_quotes: bool,
}

/// Received mail in the reader frame: tables, text formatting, images,
/// links, lists, blockquote, `hr`, `span`/`div`, `font`/`center`.
pub const EMAIL_POLICY: Policy = Policy {
    profile: StyleProfile::Email,
    tags: EMAIL_TAGS,
    images: true,
    mark_quotes: true,
};

/// The owner's rich text: basic formatting, links, lists, blockquote and a
/// few text styles. No images, tables, classes or private attributes (no
/// client fingerprint in sent mail).
pub const COMPOSE_POLICY: Policy = Policy {
    profile: StyleProfile::Compose,
    tags: COMPOSE_TAGS,
    images: false,
    mark_quotes: false,
};

const TABLE_SECTION: &[&str] = &["align", "valign", "bgcolor", "height"];

const EMAIL_GENERIC_ATTRIBUTES: &[&str] = &["dir", "lang", "title", "style", "align", QUOTE_ATTR];
const COMPOSE_GENERIC_ATTRIBUTES: &[&str] = &["dir", "style"];

/// Per-tag attributes of the reader profile (besides the generic ones).
/// `rel` is not listed: the sanitizer sets it on every link.
const EMAIL_TAG_ATTRIBUTES: &[(&str, &[&str])] = &[
    ("a", &["href"]),
    (
        "img",
        &[
            "src",
            "alt",
            "width",
            "height",
            "border",
            "hspace",
            "vspace",
            BLOCKED_ATTR,
        ],
    ),
    (
        "table",
        &[
            "width",
            "height",
            "border",
            "cellpadding",
            "cellspacing",
            "bgcolor",
        ],
    ),
    (
        "td",
        &[
            "width", "height", "colspan", "rowspan", "valign", "bgcolor", "nowrap",
        ],
    ),
    (
        "th",
        &[
            "width", "height", "colspan", "rowspan", "valign", "bgcolor", "nowrap", "scope",
        ],
    ),
    ("tr", TABLE_SECTION),
    ("tbody", TABLE_SECTION),
    ("thead", TABLE_SECTION),
    ("tfoot", TABLE_SECTION),
    ("col", &["span", "width", "valign"]),
    ("colgroup", &["span", "width", "valign"]),
    ("font", &["color", "face", "size"]),
    ("ol", &["start", "type"]),
    ("ul", &["type"]),
    ("li", &["value"]),
    ("hr", &["width", "size", "noshade", "color"]),
];

const COMPOSE_TAG_ATTRIBUTES: &[(&str, &[&str])] = &[("a", &["href"]), ("ol", &["start"])];

impl Policy {
    pub fn allows_tag(&self, tag: &str) -> bool {
        self.tags.contains(&tag)
    }

    /// Attributes allowed on every tag of the profile.
    pub fn generic_attributes(&self) -> &'static [&'static str] {
        match self.profile {
            StyleProfile::Email => EMAIL_GENERIC_ATTRIBUTES,
            StyleProfile::Compose => COMPOSE_GENERIC_ATTRIBUTES,
        }
    }

    /// Attributes allowed on particular tags, besides the generic ones.
    /// `rel` is never listed: the sanitizer sets it on links itself.
    pub fn tag_attributes(&self) -> &'static [(&'static str, &'static [&'static str])] {
        match self.profile {
            StyleProfile::Email => EMAIL_TAG_ATTRIBUTES,
            StyleProfile::Compose => COMPOSE_TAG_ATTRIBUTES,
        }
    }

    /// Whether `name` may appear on `tag` (values are checked separately).
    pub fn allows_attribute(&self, tag: &str, name: &str) -> bool {
        (tag == "a" && name == "rel")
            || self.generic_attributes().contains(&name)
            || self
                .tag_attributes()
                .iter()
                .any(|(t, names)| *t == tag && names.contains(&name))
    }
}

macro_rules! lazy_regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new($pattern).ok());
    };
}

lazy_regex!(LANG, r"(?i-u)^[a-z]{1,8}(?:-[a-z0-9]{1,8}){0,4}$");
lazy_regex!(LENGTH, r"(?-u)^[0-9]{1,5}(?:\.[0-9]{1,3})?(?:%|px)?$");
lazy_regex!(COLOR, r"(?i-u)^(?:#[0-9a-f]{3,8}|[a-z]{3,20})$");
lazy_regex!(NUMBER, r"(?-u)^[0-9]{1,4}$");
lazy_regex!(FONT_SIZE, r"(?-u)^[+-]?[1-7]$");
lazy_regex!(FACE, r"^[\p{L}\p{N} ,\-_']{1,200}$");

fn is_match(re: &LazyLock<Option<Regex>>, value: &str) -> bool {
    re.as_ref().is_some_and(|re| re.is_match(value))
}

fn number(value: &str) -> Option<String> {
    is_match(&NUMBER, value)
        .then(|| value.parse::<u16>().ok().map(|n| n.to_string()))
        .flatten()
}

/// Validates and normalizes a non-URL attribute value. Returns the value to
/// keep, or `None` to drop the attribute. `href` and `src` are decided by the
/// URL module and `rel` is always set by the sanitizer, so they are `None`
/// here.
pub fn validate_attribute(
    tag: &str,
    name: &str,
    value: &str,
    profile: StyleProfile,
) -> Option<String> {
    let v = value.trim();
    match name {
        "dir" => {
            let lower = v.to_ascii_lowercase();
            matches!(lower.as_str(), "ltr" | "rtl" | "auto").then_some(lower)
        }
        "align" => {
            let lower = v.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "left" | "right" | "center" | "justify" | "top" | "middle" | "bottom"
            )
            .then_some(lower)
        }
        "valign" => {
            let lower = v.to_ascii_lowercase();
            matches!(lower.as_str(), "top" | "middle" | "bottom" | "baseline").then_some(lower)
        }
        "scope" => {
            let lower = v.to_ascii_lowercase();
            matches!(lower.as_str(), "row" | "col" | "rowgroup" | "colgroup").then_some(lower)
        }
        "lang" => is_match(&LANG, v).then(|| v.to_owned()),
        "title" | "alt" => {
            let cleaned: String = value
                .chars()
                .map(|c| if is_control(c) { ' ' } else { c })
                .collect();
            Some(truncate_chars(&cleaned, 1024).to_owned())
        }
        "style" => {
            let filtered = filter_style(value, profile);
            (!filtered.is_empty()).then_some(filtered)
        }
        "width" | "height" => {
            let lower = v.to_ascii_lowercase();
            is_match(&LENGTH, &lower).then_some(lower)
        }
        "bgcolor" | "color" => is_match(&COLOR, v).then(|| v.to_ascii_lowercase()),
        "size" if tag == "font" => is_match(&FONT_SIZE, v).then(|| v.to_owned()),
        "border" | "cellpadding" | "cellspacing" | "colspan" | "rowspan" | "span" | "start"
        | "value" | "hspace" | "vspace" | "size" => number(v),
        "face" => is_match(&FACE, v).then(|| v.to_owned()),
        "type" if tag == "ol" => matches!(v, "1" | "a" | "A" | "i" | "I").then(|| v.to_owned()),
        "type" if tag == "ul" => {
            let lower = v.to_ascii_lowercase();
            matches!(lower.as_str(), "disc" | "circle" | "square").then_some(lower)
        }
        "nowrap" | "noshade" => Some(name.to_owned()),
        // Set by the pipeline only (sender copies are removed first).
        QUOTE_ATTR => (v == "1").then(|| "1".to_owned()),
        BLOCKED_ATTR => (tag == "img" && v == "remote").then(|| "remote".to_owned()),
        _ => None,
    }
}
