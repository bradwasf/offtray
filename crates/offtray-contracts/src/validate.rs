//! Bounds checking for wire types.
//!
//! Shapes (field names, enum strings, required vs optional, identifier and
//! timestamp syntax) are enforced by `serde` while deserializing. Everything
//! else the TypeScript schemas express as refinements (string lengths, array
//! sizes, integer ranges, cross-field rules) is enforced by [`Validate`].
//!
//! **One entry point:** the server must call [`Validate::validate`] on every
//! request value after deserializing it, before using it, and turn the
//! returned [`ValidationErrors`] into a `400 validation_failed` response whose
//! `details` are [`ValidationErrors::details`]. [`parse_json`] does both steps
//! for JSON bodies; query-string extractors must call `validate()` themselves.
//! Every wire type implements `Validate` (response types too, so tests and
//! debug builds can check what the server is about to send).
//!
//! Lengths are counted in UTF-16 code units, exactly like JavaScript's
//! `String.prototype.length`, which is what Zod's `.min()`/`.max()` measure.
//! Paths are dot-joined field names and array indices (`settings.imap.port`,
//! `to.3.address`); the empty path means the value as a whole.

use std::fmt;

use serde::de::DeserializeOwned;

use crate::errors::ErrorDetail;

/// Largest integer JavaScript represents exactly (`Number.MAX_SAFE_INTEGER`).
/// Zod's `.int()` accepts only safe integers.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A value whose documented bounds can be checked.
pub trait Validate {
    /// Report every violation below the validator's current path.
    fn validate_into(&self, v: &mut Validator);

    /// Check the value. Returns every violation, not only the first.
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut v = Validator::new();
        self.validate_into(&mut v);
        v.finish()
    }
}

impl<T: Validate> Validate for Vec<T> {
    fn validate_into(&self, v: &mut Validator) {
        for (index, item) in self.iter().enumerate() {
            v.at(index, |v| item.validate_into(v));
        }
    }
}

impl<T: Validate> Validate for Option<T> {
    fn validate_into(&self, v: &mut Validator) {
        if let Some(value) = self {
            value.validate_into(v);
        }
    }
}

/// Field-level validation failures, in the order they were found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationErrors(Vec<ErrorDetail>);

impl ValidationErrors {
    /// A single failure at `path`.
    pub fn single(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self(vec![ErrorDetail {
            path: path.into(),
            message: message.into(),
        }])
    }

    /// The failures, ready for `ApiErrorBody::details`.
    pub fn details(&self) -> &[ErrorDetail] {
        &self.0
    }

    pub fn into_details(self) -> Vec<ErrorDetail> {
        self.0
    }

    /// True when some failure is reported at exactly `path`.
    pub fn has_path(&self, path: &str) -> bool {
        self.0.iter().any(|d| d.path == path)
    }
}

impl fmt::Display for ValidationErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, d) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            if d.path.is_empty() {
                f.write_str(&d.message)?;
            } else {
                write!(f, "{}: {}", d.path, d.message)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for ValidationErrors {}

/// One step of a validation path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathSegment {
    Field(&'static str),
    Index(usize),
    Key(String),
}

impl From<&'static str> for PathSegment {
    fn from(name: &'static str) -> Self {
        Self::Field(name)
    }
}

impl From<usize> for PathSegment {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// Collects violations while walking a value. See the module docs.
#[derive(Debug, Default)]
pub struct Validator {
    path: Vec<PathSegment>,
    errors: Vec<ErrorDetail>,
}

impl Validator {
    pub fn new() -> Self {
        Self::default()
    }

    /// `Ok(())` when nothing was reported.
    pub fn finish(self) -> Result<(), ValidationErrors> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors(self.errors))
        }
    }

    /// Run `f` one level deeper.
    pub fn at<R>(&mut self, segment: impl Into<PathSegment>, f: impl FnOnce(&mut Self) -> R) -> R {
        self.path.push(segment.into());
        let out = f(self);
        self.path.pop();
        out
    }

    /// Report a violation at the current path.
    pub fn error(&mut self, message: impl Into<String>) {
        let path = self.current_path();
        self.errors.push(ErrorDetail {
            path,
            message: message.into(),
        });
    }

    /// Report `message` at the current path unless `ok`.
    pub fn check(&mut self, ok: bool, message: impl FnOnce() -> String) {
        if !ok {
            self.error(message());
        }
    }

    /// Validate a nested value under `field`.
    pub fn child<T: Validate + ?Sized>(&mut self, field: &'static str, value: &T) {
        self.at(field, |v| value.validate_into(v));
    }

    /// String length in UTF-16 code units within `min..=max`.
    pub fn str_len(&mut self, field: &'static str, value: &str, min: usize, max: usize) {
        self.at(field, |v| v.check_str_len(value, min, max));
    }

    /// Like [`Self::str_len`], skipping `None`.
    pub fn opt_str_len(
        &mut self,
        field: &'static str,
        value: Option<&str>,
        min: usize,
        max: usize,
    ) {
        if let Some(value) = value {
            self.str_len(field, value, min, max);
        }
    }

    /// Every element of a string array within `min..=max` UTF-16 code units.
    pub fn each_str_len(&mut self, field: &'static str, values: &[String], min: usize, max: usize) {
        self.at(field, |v| {
            for (i, value) in values.iter().enumerate() {
                v.at(i, |v| v.check_str_len(value, min, max));
            }
        });
    }

    /// String length check at the current path.
    pub fn check_str_len(&mut self, value: &str, min: usize, max: usize) {
        let len = utf16_len(value);
        if len < min {
            self.error(if min == 1 {
                "must not be empty".to_owned()
            } else {
                format!("must be at least {min} characters")
            });
        } else if len > max {
            self.error(format!("must be at most {max} characters"));
        }
    }

    /// Array of at most `max` items.
    pub fn max_items(&mut self, field: &'static str, len: usize, max: usize) {
        if len > max {
            self.at(field, |v| {
                v.error(format!("must contain at most {max} items"));
            });
        }
    }

    /// Unsigned integer within `min..=max` (and a JavaScript safe integer).
    pub fn uint(&mut self, field: &'static str, value: u64, min: u64, max: u64) {
        self.at(field, |v| v.check_uint(value, min, max));
    }

    /// Unsigned integer check at the current path.
    pub fn check_uint(&mut self, value: u64, min: u64, max: u64) {
        let max = max.min(MAX_SAFE_INTEGER.unsigned_abs());
        if value < min || value > max {
            self.error(range_message(i128::from(min), i128::from(max)));
        }
    }

    /// Signed integer that must be a JavaScript safe integer.
    pub fn safe_int(&mut self, field: &'static str, value: i64) {
        if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
            self.at(field, |v| v.error("must be a safe integer"));
        }
    }

    /// Absolute URL in the sense of [`is_url`].
    pub fn url(&mut self, field: &'static str, value: &str) {
        if !is_url(value) {
            self.at(field, |v| v.error("must be an absolute URL"));
        }
    }

    fn current_path(&self) -> String {
        let mut out = String::new();
        for seg in &self.path {
            if !out.is_empty() {
                out.push('.');
            }
            match seg {
                PathSegment::Field(name) => out.push_str(name),
                PathSegment::Index(i) => out.push_str(&i.to_string()),
                PathSegment::Key(key) => out.push_str(key),
            }
        }
        out
    }
}

fn range_message(min: i128, max: i128) -> String {
    if min == 0 && max >= i128::from(MAX_SAFE_INTEGER) {
        "must be a non-negative safe integer".to_owned()
    } else if max >= i128::from(MAX_SAFE_INTEGER) {
        format!("must be at least {min}")
    } else {
        format!("must be between {min} and {max}")
    }
}

/// Length in UTF-16 code units (JavaScript `string.length`).
pub fn utf16_len(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

/// Approximation of Zod's `z.string().url()` (which defers to the WHATWG URL
/// parser): a scheme (`[A-Za-z][A-Za-z0-9+.-]*`), a colon and a non-empty
/// remainder, no whitespace or control characters anywhere, and for the
/// `http`/`https` schemes a `//` authority with a non-empty host. It is
/// stricter than Zod for surrounding whitespace (Zod trims) and looser for
/// malformed hosts of other schemes.
pub fn is_url(value: &str) -> bool {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let scheme_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !scheme_ok || rest.is_empty() {
        return false;
    }
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let Some(after) = rest.strip_prefix("//") else {
            return false;
        };
        let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host = if host.starts_with('[') {
            host.split(']')
                .next()
                .map_or("", |h| h.trim_start_matches('['))
        } else {
            host.split(':').next().unwrap_or_default()
        };
        return !host.is_empty();
    }
    true
}

/// Deserialize a JSON request body and validate it: the single entry point
/// for JSON bodies. A syntax or shape error is reported as one detail with
/// an empty path. Its message comes from `serde` and may quote the offending
/// input: return it to the client, never log it.
pub fn parse_json<T>(body: &[u8]) -> Result<T, ValidationErrors>
where
    T: DeserializeOwned + Validate,
{
    let value: T =
        serde_json::from_slice(body).map_err(|e| ValidationErrors::single("", e.to_string()))?;
    value.validate()?;
    Ok(value)
}
