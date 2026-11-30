//! Inline `style` filtering. Stylesheets (`<style>`, `<link>`) are never kept;
//! inline declarations pass only through a strict property allowlist with a
//! typed value grammar checked on the `raffia` CSS AST, and are re-serialized
//! from that AST, so comments, escapes and unparsed tokens never reach the
//! output.

use raffia::ast::{
    ComponentValue, Declaration, Delimiter, DelimiterKind, Function, FunctionName,
    InterpolableIdent, InterpolableStr, SimpleBlock, Statement,
};
use raffia::{Parser, Syntax};

/// Which allowlist applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StyleProfile {
    /// Received mail in the reader frame.
    Email,
    /// The owner's outgoing rich text.
    Compose,
}

/// Upper bound (characters) on an inline style attribute that is parsed.
pub const MAX_STYLE_LENGTH: usize = 4096;
const MAX_DECLARATIONS: usize = 64;
const MAX_VALUE_TOKENS: usize = 16;
const MAX_VALUE_LENGTH: usize = 512;

const BOX_PROPERTIES: &[&str] = &[
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-width",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-style",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-color",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
];

const EMAIL_PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "font",
    "font-family",
    "font-size",
    "font-style",
    "font-variant",
    "font-weight",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "text-align",
    "text-decoration",
    "text-decoration-line",
    "text-decoration-color",
    "text-decoration-style",
    "text-transform",
    "text-indent",
    "vertical-align",
    "white-space",
    "word-break",
    "word-wrap",
    "overflow-wrap",
    "direction",
    "width",
    "height",
    "min-width",
    "max-width",
    "min-height",
    "max-height",
    "display",
    "float",
    "clear",
    "table-layout",
    "border-collapse",
    "border-spacing",
    "caption-side",
    "empty-cells",
    "list-style-type",
    "list-style-position",
    "overflow",
    "overflow-x",
    "overflow-y",
    "box-sizing",
    "border-radius",
];

const COMPOSE_PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "text-align",
    "text-decoration",
    "text-decoration-line",
];

fn is_allowed_property(profile: StyleProfile, property: &str) -> bool {
    match profile {
        StyleProfile::Email => {
            EMAIL_PROPERTIES.contains(&property) || BOX_PROPERTIES.contains(&property)
        }
        StyleProfile::Compose => COMPOSE_PROPERTIES.contains(&property),
    }
}

/// Properties whose identifiers must come from a closed set.
fn keywords(property: &str) -> Option<&'static [&'static str]> {
    Some(match property {
        "display" => &[
            "block",
            "inline",
            "inline-block",
            "table",
            "inline-table",
            "table-row",
            "table-cell",
            "table-row-group",
            "table-header-group",
            "table-footer-group",
            "table-column",
            "table-column-group",
            "table-caption",
            "list-item",
            "none",
            "flex",
            "inline-flex",
        ],
        "overflow" | "overflow-x" | "overflow-y" => {
            &["visible", "hidden", "auto", "scroll", "clip"]
        }
        "float" => &["left", "right", "none"],
        "clear" => &["left", "right", "both", "none"],
        "text-align" => &[
            "left", "right", "center", "justify", "start", "end", "inherit",
        ],
        "direction" => &["ltr", "rtl"],
        "white-space" => &[
            "normal",
            "nowrap",
            "pre",
            "pre-wrap",
            "pre-line",
            "break-spaces",
        ],
        "table-layout" => &["auto", "fixed"],
        "border-collapse" => &["collapse", "separate"],
        "box-sizing" => &["content-box", "border-box"],
        _ => return None,
    })
}

const UNITS: &[&str] = &[
    "px", "pt", "pc", "em", "rem", "ex", "ch", "cm", "mm", "in", "q", "vw", "vh", "vmin", "vmax",
];
const COLOR_FUNCTIONS: &[&str] = &["rgb", "rgba", "hsl", "hsla"];

fn is_ident(value: &str) -> bool {
    let body = value.strip_prefix('-').unwrap_or(value);
    let mut chars = body.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && body.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_font_string(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 100
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.' | '&' | '\''))
}

fn is_hex_color(value: &str) -> bool {
    (3..=8).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn non_negative(raw: &str, value: f32) -> bool {
    !raw.trim_start().starts_with('-') && value >= 0.0 && value.is_finite()
}

/// One serialized token, and whether it is a delimiter (no space around it).
struct Token {
    text: String,
    delimiter: bool,
}

fn delimiter(d: &Delimiter) -> Option<Token> {
    let text = match d.kind {
        DelimiterKind::Comma => ",",
        DelimiterKind::Solidus => "/",
        DelimiterKind::Semicolon => return None,
    };
    Some(Token {
        text: text.to_owned(),
        delimiter: true,
    })
}

fn join(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut previous_delimiter = true;
    for token in tokens {
        if !out.is_empty() && !token.delimiter && !previous_delimiter {
            out.push(' ');
        }
        out.push_str(&token.text);
        previous_delimiter = token.delimiter;
    }
    out
}

fn function_name(f: &Function<'_>) -> Option<String> {
    match &f.name {
        FunctionName::Ident(InterpolableIdent::Literal(ident)) => {
            Some(ident.raw.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// `rgb()`, `rgba()`, `hsl()`, `hsla()` with non-negative numbers,
/// percentages, `deg` angles, `none`, commas and slashes.
fn color_function(f: &Function<'_>) -> Option<Token> {
    let name = function_name(f)?;
    if !COLOR_FUNCTIONS.contains(&name.as_str()) || f.args.len() > 16 {
        return None;
    }
    let mut tokens = Vec::with_capacity(f.args.len());
    for arg in &f.args {
        let token = match arg {
            ComponentValue::Number(n) if non_negative(n.raw, n.value) => Token {
                text: n.raw.to_owned(),
                delimiter: false,
            },
            ComponentValue::Percentage(p) if non_negative(p.value.raw, p.value.value) => Token {
                text: format!("{}%", p.value.raw),
                delimiter: false,
            },
            ComponentValue::Dimension(d)
                if d.unit.raw.eq_ignore_ascii_case("deg")
                    && non_negative(d.value.raw, d.value.value) =>
            {
                Token {
                    text: format!("{}deg", d.value.raw),
                    delimiter: false,
                }
            }
            ComponentValue::InterpolableIdent(InterpolableIdent::Literal(i))
                if i.raw.eq_ignore_ascii_case("none") =>
            {
                Token {
                    text: "none".to_owned(),
                    delimiter: false,
                }
            }
            ComponentValue::Delimiter(d) => delimiter(d)?,
            _ => return None,
        };
        tokens.push(token);
    }
    Some(Token {
        text: format!("{name}({})", join(&tokens)),
        delimiter: false,
    })
}

/// The canonical serialization of an allowed value, or `None`.
fn safe_value(property: &str, values: &[ComponentValue<'_>]) -> Option<String> {
    if values.is_empty() || values.len() > MAX_VALUE_TOKENS {
        return None;
    }
    let keywords = keywords(property);
    let font = property == "font-family" || property == "font";
    let mut tokens = Vec::with_capacity(values.len());
    for value in values {
        let token = match value {
            ComponentValue::InterpolableIdent(InterpolableIdent::Literal(ident)) => {
                let raw = ident.raw;
                let lower = raw.to_ascii_lowercase();
                if !is_ident(raw) || lower.starts_with("--") {
                    return None;
                }
                if keywords.is_some_and(|k| !k.contains(&lower.as_str())) {
                    return None;
                }
                Token {
                    text: raw.to_owned(),
                    delimiter: false,
                }
            }
            ComponentValue::Number(n) if keywords.is_none() && non_negative(n.raw, n.value) => {
                Token {
                    text: n.raw.to_owned(),
                    delimiter: false,
                }
            }
            ComponentValue::Percentage(p)
                if keywords.is_none() && non_negative(p.value.raw, p.value.value) =>
            {
                Token {
                    text: format!("{}%", p.value.raw),
                    delimiter: false,
                }
            }
            ComponentValue::Dimension(d)
                if keywords.is_none()
                    && UNITS.contains(&d.unit.raw.to_ascii_lowercase().as_str())
                    && non_negative(d.value.raw, d.value.value) =>
            {
                Token {
                    text: format!("{}{}", d.value.raw, d.unit.raw.to_ascii_lowercase()),
                    delimiter: false,
                }
            }
            ComponentValue::HexColor(h) if keywords.is_none() && is_hex_color(h.raw) => Token {
                text: format!("#{}", h.raw.to_ascii_lowercase()),
                delimiter: false,
            },
            ComponentValue::InterpolableStr(InterpolableStr::Literal(s))
                if font && is_font_string(&s.value) =>
            {
                Token {
                    text: format!("\"{}\"", s.value),
                    delimiter: false,
                }
            }
            ComponentValue::Delimiter(d) => delimiter(d)?,
            ComponentValue::Function(f) if keywords.is_none() => color_function(f)?,
            // url(), calc(), unknown functions, raw tokens, blocks, ranges ...
            _ => return None,
        };
        tokens.push(token);
    }
    let out = join(&tokens);
    let lower = out.to_ascii_lowercase();
    let unsafe_text = out.is_empty()
        || out.len() > MAX_VALUE_LENGTH
        || out.contains(['\\', '<', '>', '@', ';', '{', '}'])
        || lower.contains("url(")
        || lower.contains("expression");
    (!unsafe_text).then_some(out)
}

fn declaration(decl: &Declaration<'_>, profile: StyleProfile) -> Option<(String, String)> {
    let InterpolableIdent::Literal(name) = &decl.name else {
        return None;
    };
    if decl.name_suffix.is_some() || decl.less_property_merge.is_some() {
        return None;
    }
    let property = name.raw.to_ascii_lowercase();
    if !property
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b == b'-')
        || !property
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase)
        || !is_allowed_property(profile, &property)
    {
        return None;
    }
    let value = safe_value(&property, &decl.value)?;
    Some((property, value))
}

/// Parses `source` as a declaration list; `None` when the parser rejects it.
fn parse_block(source: &str, profile: StyleProfile) -> Option<Vec<(String, String)>> {
    let wrapped = format!("{{{source}}}");
    let mut parser = Parser::new(&wrapped, Syntax::Css);
    let block = parser.parse::<SimpleBlock>().ok()?;
    Some(
        block
            .statements
            .iter()
            .filter_map(|statement| match statement {
                Statement::Declaration(decl) => declaration(decl, profile),
                _ => None,
            })
            .collect(),
    )
}

/// Splits a declaration list at top-level semicolons (outside strings and
/// parentheses), so that one declaration the parser rejects does not take the
/// others with it.
fn split_declarations(style: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (i, c) in style.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, ';') if depth == 0 => {
                out.push(&style[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&style[start..]);
    out
}

/// Filters an inline style attribute to the allowlisted declarations and
/// returns their canonical serialization (`prop:value;prop:value`), or an
/// empty string. Rejected outright: any backslash (escape tricks), `<`, `>`,
/// `{`, `}`, `@` rules, `url(`, `expression(`, `javascript:`, `image-set`,
/// `-moz-binding`, overlong input and deep parentheses. Dropped per
/// declaration: properties outside the allowlist (positioning, `z-index`,
/// transforms, opacity, visibility, filters, clipping, content, cursor,
/// animations, custom properties ...), negative values anywhere, unknown
/// functions, keyword properties with values outside their closed set.
pub fn filter_style(style: &str, profile: StyleProfile) -> String {
    if style.is_empty() || style.chars().count() > MAX_STYLE_LENGTH {
        return String::new();
    }
    if style.contains(['\\', '<', '>', '@', '{', '}']) {
        return String::new();
    }
    let lower = style.to_lowercase();
    let squeezed: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if squeezed.contains("url(")
        || squeezed.contains("expression(")
        || squeezed.contains("javascript:")
        || lower.contains("image-set")
        || lower.contains("-moz-binding")
        || lower.contains("/*")
    {
        return String::new();
    }
    // Bound parenthesis nesting before handing the text to a recursive parser.
    let mut depth = 0i32;
    for c in style.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth > 2 {
            return String::new();
        }
    }

    let declarations = parse_block(style, profile).unwrap_or_else(|| {
        split_declarations(style)
            .into_iter()
            .filter(|piece| !piece.trim().is_empty())
            .filter_map(|piece| parse_block(piece, profile))
            .flatten()
            .collect()
    });

    let mut out: Vec<(String, String)> = Vec::new();
    for (property, value) in declarations {
        // Later declarations win in CSS; keep only the last one per property.
        out.retain(|(p, _)| *p != property);
        if out.len() >= MAX_DECLARATIONS {
            break;
        }
        out.push((property, value));
    }
    out.iter()
        .map(|(p, v)| format!("{p}:{v}"))
        .collect::<Vec<_>>()
        .join(";")
}
