//! Search query parsing into the structured, storage-neutral
//! [`SearchFilter`]. No SQL or FTS syntax is built here; the storage crate
//! binds every value as a parameter. Parsing never fails: unusable parts
//! become warnings.

use offtray_contracts::search::{SearchFilter, SearchPlacement};
use unicode_normalization::UnicodeNormalization;

use crate::text::is_control;
use crate::time::{parse_iso_date, start_of_local_day, time_zone};

/// Bounds of [`parse_search_query_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchLimits {
    /// Characters considered; the rest is ignored with a warning. Default 512.
    pub max_length: usize,
    /// Terms considered; extra terms are ignored with a warning. Default 32.
    pub max_terms: usize,
    /// Characters of a single term or filter value. Default 128.
    pub max_term_length: usize,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            max_length: 512,
            max_terms: 32,
            max_term_length: 128,
        }
    }
}

/// One recognised filter, normalized (`in:done` is reported as `archive`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterpretedFilter {
    pub key: String,
    pub value: String,
}

/// What the query was understood as, for display next to the results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterpretedQuery {
    /// Free text, phrases quoted.
    pub text: String,
    pub filters: Vec<InterpretedFilter>,
}

/// Result of [`parse_search_query`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSearchQuery {
    pub filter: SearchFilter,
    pub interpreted: InterpretedQuery,
    /// Display-safe explanations of everything that was ignored or changed.
    pub warnings: Vec<String>,
}

const KNOWN_KEYS: &[&str] = &[
    "from", "to", "subject", "has", "is", "in", "after", "before",
];

fn placement(value: &str) -> Option<SearchPlacement> {
    Some(match value {
        "inbox" => SearchPlacement::Inbox,
        "archive" | "done" => SearchPlacement::Archive,
        "sent" => SearchPlacement::Sent,
        "drafts" => SearchPlacement::Drafts,
        "trash" => SearchPlacement::Trash,
        "junk" | "spam" => SearchPlacement::Junk,
        _ => return None,
    })
}

const fn placement_name(p: SearchPlacement) -> &'static str {
    match p {
        SearchPlacement::Inbox => "inbox",
        SearchPlacement::Archive => "archive",
        SearchPlacement::Sent => "sent",
        SearchPlacement::Drafts => "drafts",
        SearchPlacement::Trash => "trash",
        SearchPlacement::Junk => "junk",
    }
}

struct Token {
    key: Option<String>,
    value: String,
    quoted: bool,
    raw: String,
}

fn short(value: &str) -> String {
    if value.chars().count() > 40 {
        format!("{}...", value.chars().take(40).collect::<String>())
    } else {
        value.to_owned()
    }
}

fn tokenize(q: &[char], warnings: &mut Vec<String>) -> Vec<Token> {
    let mut tokens = Vec::new();
    let n = q.len();
    let mut i = 0;
    let read_quoted = |i: &mut usize| -> (String, bool) {
        *i += 1; // opening quote
        let start = *i;
        while *i < n && q[*i] != '"' {
            *i += 1;
        }
        let value: String = q[start..*i].iter().collect();
        let closed = *i < n;
        if closed {
            *i += 1;
        }
        (value, closed)
    };
    while i < n {
        while i < n && q[i].is_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let start = i;
        if q[i] == '"' {
            let (value, closed) = read_quoted(&mut i);
            if !closed {
                warnings.push(
                    "Unclosed quote: the rest of the query was searched as a phrase".to_owned(),
                );
            }
            tokens.push(Token {
                key: None,
                value,
                quoted: true,
                raw: q[start..i].iter().collect(),
            });
            continue;
        }
        let letters = q[i..]
            .iter()
            .take(15)
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let key = (letters > 0 && q.get(i + letters) == Some(&':'))
            .then(|| {
                q[i..i + letters]
                    .iter()
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .filter(|k| KNOWN_KEYS.contains(&k.as_str()));
        if let Some(key) = key {
            i += letters + 1;
            if q.get(i) == Some(&'"') {
                let (value, closed) = read_quoted(&mut i);
                if !closed {
                    warnings.push(format!("Unclosed quote in {key}: filter"));
                }
                tokens.push(Token {
                    key: Some(key),
                    value,
                    quoted: true,
                    raw: q[start..i].iter().collect(),
                });
            } else {
                let value_start = i;
                while i < n && !q[i].is_whitespace() {
                    i += 1;
                }
                tokens.push(Token {
                    key: Some(key),
                    value: q[value_start..i].iter().collect(),
                    quoted: false,
                    raw: q[start..i].iter().collect(),
                });
            }
            continue;
        }
        while i < n && !q[i].is_whitespace() {
            i += 1;
        }
        let word: String = q[start..i].iter().collect();
        tokens.push(Token {
            key: None,
            value: word.clone(),
            quoted: false,
            raw: word,
        });
    }
    tokens
}

/// NFC, controls replaced by spaces, whitespace collapsed, trimmed, at most
/// `max` characters.
fn clean_value(value: &str, max: usize) -> String {
    let normalized: String = value
        .nfc()
        .map(|c| if is_control(c) { ' ' } else { c })
        .collect();
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `key:value` where key is `[A-Za-z][A-Za-z0-9_-]*` and value is not
/// empty: returns the key.
fn unknown_filter_key(word: &str) -> Option<&str> {
    let (key, value) = word.split_once(':')?;
    let mut chars = key.chars();
    let valid_key = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (valid_key && !value.is_empty() && !value.starts_with("//")).then_some(key)
}

/// [`parse_search_query_with`] with the default limits.
pub fn parse_search_query(q: &str, timezone: &str) -> ParsedSearchQuery {
    parse_search_query_with(q, timezone, SearchLimits::default())
}

/// Parses a search query. Supported: free text, `"quoted phrases"`,
/// `from:`, `to:`, `subject:` (values may be quoted), `has:attachment`,
/// `is:unread|read|starred`, `in:inbox|archive|done|sent|drafts|trash|junk|spam`
/// (`done` = archive, `spam` = junk), `after:YYYY-MM-DD` (inclusive, from
/// local midnight) and `before:YYYY-MM-DD` (exclusive), in the owner's IANA
/// `timezone` (UTC with a warning when it is unknown).
///
/// Unknown `key:value` terms are searched as text (with a warning) so nothing
/// the owner typed silently disappears; malformed values of known filters
/// (`is:banana`, `after:2026-02-30`, empty values) are ignored with a
/// warning; negated terms (`-word`) are ignored with a warning rather than
/// searched with the opposite meaning. Conflicting `is:read`/`is:unread` or
/// several `in:` use the last one (warning). Never panics.
pub fn parse_search_query_with(q: &str, timezone: &str, limits: SearchLimits) -> ParsedSearchQuery {
    let max_length = limits.max_length.max(1);
    let max_terms = limits.max_terms.max(1);
    let mut state = State {
        out: ParsedSearchQuery::default(),
        text_parts: Vec::new(),
        max_term_length: limits.max_term_length.max(1),
        tz: jiff::tz::TimeZone::UTC,
    };

    let mut chars: Vec<char> = q.chars().take(max_length.saturating_add(1)).collect();
    if chars.len() > max_length {
        chars.truncate(max_length);
        state.warn(format!(
            "Query was longer than {max_length} characters; the rest was ignored"
        ));
    }
    for c in &mut chars {
        if is_control(*c) {
            *c = ' ';
        }
    }
    match time_zone(timezone) {
        Ok(tz) => state.tz = tz,
        Err(_) => state.warn("Unknown timezone; dates were interpreted in UTC".to_owned()),
    }

    let mut tokens = tokenize(&chars, &mut state.out.warnings);
    if tokens.len() > max_terms {
        tokens.truncate(max_terms);
        state.warn(format!("Only the first {max_terms} terms were used"));
    }
    for token in tokens {
        match token.key.clone() {
            None => state.free_text(&token),
            Some(key) => state.apply_filter(key, &token),
        }
    }

    let filter = &state.out.filter;
    if let (Some(after), Some(before)) = (filter.after, filter.before)
        && after >= before
    {
        state.warn("after: is not earlier than before:; nothing can match".to_owned());
    }
    state.out.interpreted.text = state.text_parts.join(" ");
    state.out
}

struct State {
    out: ParsedSearchQuery,
    text_parts: Vec<String>,
    max_term_length: usize,
    tz: jiff::tz::TimeZone,
}

impl State {
    fn warn(&mut self, warning: String) {
        self.out.warnings.push(warning);
    }

    fn interpreted(&mut self, key: String, value: String) {
        self.out
            .interpreted
            .filters
            .push(InterpretedFilter { key, value });
    }

    fn add_text(&mut self, value: &str, quoted: bool) {
        let v = clean_value(value, self.max_term_length);
        if v.is_empty() {
            return;
        }
        self.text_parts.push(if quoted || v.contains(' ') {
            format!("\"{v}\"")
        } else {
            v.clone()
        });
        self.out.filter.text.push(v);
    }

    fn free_text(&mut self, token: &Token) {
        if !token.quoted && token.value.starts_with('-') && token.value.chars().count() > 1 {
            self.warn(format!(
                "Excluding terms is not supported; \"{}\" was ignored",
                short(&token.raw)
            ));
            return;
        }
        if !token.quoted
            && let Some(unknown) = unknown_filter_key(&token.value)
        {
            self.warn(format!(
                "Unknown filter \"{}:\" was searched as text",
                short(unknown)
            ));
        }
        self.add_text(&token.value, token.quoted);
    }

    fn apply_filter(&mut self, key: String, token: &Token) {
        let value = clean_value(&token.value, self.max_term_length);
        let lower = value.to_lowercase();
        if value.is_empty() {
            self.warn(format!("Empty {key}: filter was ignored"));
            return;
        }
        match key.as_str() {
            "from" => self.out.filter.from.push(value.clone()),
            "to" => self.out.filter.to.push(value.clone()),
            "subject" => self.out.filter.subject.push(value.clone()),
            "has" if lower == "attachment" || lower == "attachments" => {
                self.out.filter.has_attachment = Some(true);
                self.interpreted(key, "attachment".to_owned());
                return;
            }
            "has" => {
                self.warn(format!("Unsupported has:{} was ignored", short(&value)));
                return;
            }
            "is" => {
                self.apply_is(key, &value, lower);
                return;
            }
            "in" => {
                self.apply_in(key, &value, &lower);
                return;
            }
            "after" | "before" => {
                self.apply_date(key, value);
                return;
            }
            _ => {
                self.add_text(&token.raw, false);
                return;
            }
        }
        self.interpreted(key, value);
    }

    fn apply_is(&mut self, key: String, value: &str, lower: String) {
        match lower.as_str() {
            "unread" | "read" => {
                let unread = lower == "unread";
                if self.out.filter.unread.is_some_and(|u| u != unread) {
                    self.warn("is:read and is:unread conflict; the last one was used".to_owned());
                }
                self.out.filter.unread = Some(unread);
                self.interpreted(key, lower);
            }
            "starred" => {
                self.out.filter.starred = Some(true);
                self.interpreted(key, lower);
            }
            _ => self.warn(format!("Unsupported is:{} was ignored", short(value))),
        }
    }

    fn apply_in(&mut self, key: String, value: &str, lower: &str) {
        let Some(p) = placement(lower) else {
            self.warn(format!("Unknown folder in:{} was ignored", short(value)));
            return;
        };
        if self
            .out
            .filter
            .placement
            .is_some_and(|existing| existing != p)
        {
            self.warn("Several in: filters; the last one was used".to_owned());
        }
        self.out.filter.placement = Some(p);
        self.interpreted(key, placement_name(p).to_owned());
    }

    fn apply_date(&mut self, key: String, value: String) {
        let Some(instant) = parse_iso_date(&value).and_then(|d| start_of_local_day(d, &self.tz))
        else {
            self.warn(format!(
                "{key}: needs a date like 2026-01-31; \"{}\" was ignored",
                short(&value)
            ));
            return;
        };
        let filter = &mut self.out.filter;
        if key == "after" {
            filter.after = Some(filter.after.map_or(instant, |a| a.max(instant)));
        } else {
            filter.before = Some(filter.before.map_or(instant, |b| b.min(instant)));
        }
        self.interpreted(key, value);
    }
}
