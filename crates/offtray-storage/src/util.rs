//! Small helpers: identifiers, time, enum and JSON column mapping.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use offtray_contracts::domain::EmailAddress;
use offtray_contracts::ids::{Instant, InvalidId};
use rusqlite::Row;
use rusqlite::types::Type;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{Result, StorageError};

/* ------------------------------------------------------------------ ids */

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Last issued (milliseconds, 80-bit randomness), for monotonic ids.
static LAST_ID: Mutex<(u64, u128)> = Mutex::new((0, 0));

/// A new ULID (26 Crockford base32 characters: 48-bit wall-clock
/// milliseconds, 80 random bits; monotonic within a millisecond in this
/// process). Valid for the contracts' opaque-id pattern. Ids carry no
/// meaning; the wall clock is used only to keep index inserts mostly
/// append-only.
pub(crate) fn new_id() -> Result<String> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        & 0xFFFF_FFFF_FFFF;
    let mut rnd = [0u8; 16];
    aws_lc_rs::rand::fill(&mut rnd[6..])?;
    let fresh = u128::from_be_bytes(rnd);
    let (ms, rand80) = {
        let mut last = LAST_ID
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = if ms <= last.0 {
            // Same (or an earlier, clock went backwards) millisecond: increment.
            (last.0, (last.1 + 1) & ((1u128 << 80) - 1))
        } else {
            (ms, fresh)
        };
        *last = next;
        next
    };
    let value: u128 = (u128::from(ms) << 80) | rand80;
    let mut out = [0u8; 26];
    for (i, slot) in out.iter_mut().enumerate() {
        let shift = 5 * (25 - i);
        let idx = usize::try_from((value >> shift) & 0x1f).unwrap_or(0);
        *slot = CROCKFORD[idx];
    }
    Ok(out.iter().map(|b| char::from(*b)).collect())
}

/// Parse a validated id newtype from a column value.
pub(crate) fn id_col<T>(row: &Row<'_>, idx: usize) -> rusqlite::Result<T>
where
    T: TryFrom<String, Error = InvalidId>,
{
    let s: String = row.get(idx)?;
    T::try_from(s)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(e)))
}

pub(crate) fn opt_id_col<T>(row: &Row<'_>, idx: usize) -> rusqlite::Result<Option<T>>
where
    T: TryFrom<String, Error = InvalidId>,
{
    let s: Option<String> = row.get(idx)?;
    s.map(|s| {
        T::try_from(s)
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(e)))
    })
    .transpose()
}

/// Wrap a freshly generated id in its newtype.
pub(crate) fn typed_id<T>() -> Result<T>
where
    T: TryFrom<String, Error = InvalidId>,
{
    T::try_from(new_id()?).map_err(|_| StorageError::Validation("generated id rejected"))
}

/* ----------------------------------------------------------------- time */

/// Database timestamps are epoch milliseconds; out-of-range values (never
/// written by this crate) are clamped.
pub(crate) fn instant(ms: i64) -> Instant {
    let clamped = ms.clamp(Instant::MIN.as_millis(), Instant::MAX.as_millis());
    Instant::from_millis(clamped).unwrap_or(Instant::UNIX_EPOCH)
}

pub(crate) fn opt_instant(ms: Option<i64>) -> Option<Instant> {
    ms.map(instant)
}

/* ---------------------------------------------------------------- enums */

/// The serde wire string of a unit enum (e.g. `MailboxRole::Inbox` -> `"inbox"`).
pub(crate) fn enum_str<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

pub(crate) fn enum_parse<T: DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
}

/// Enum column, failing the row on an unknown value.
pub(crate) fn enum_col<T: DeserializeOwned>(row: &Row<'_>, idx: usize) -> rusqlite::Result<T> {
    let s: String = row.get(idx)?;
    enum_parse(&s).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            idx,
            Type::Text,
            Box::from("unknown enum value in database"),
        )
    })
}

pub(crate) fn opt_enum_col<T: DeserializeOwned>(
    row: &Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<T>> {
    let s: Option<String> = row.get(idx)?;
    match s {
        None => Ok(None),
        Some(s) => enum_parse(&s).map(Some).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                idx,
                Type::Text,
                Box::from("unknown enum value in database"),
            )
        }),
    }
}

/* ----------------------------------------------------------------- json */

pub(crate) fn to_json<T: Serialize + ?Sized>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| StorageError::Validation("value is not serializable"))
}

/// JSON column into a value, with a fallback for malformed content.
pub(crate) fn from_json_or<T: DeserializeOwned>(text: Option<&str>, fallback: T) -> T {
    text.and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or(fallback)
}

pub(crate) fn addresses(text: &str) -> Vec<EmailAddress> {
    from_json_or(Some(text), Vec::new())
}

/// `Name address` text of a list, for the full-text index.
pub(crate) fn address_text<'a>(list: impl IntoIterator<Item = &'a EmailAddress>) -> String {
    let mut out = String::new();
    for a in list {
        if !out.is_empty() {
            out.push(' ');
        }
        if let Some(n) = a.name.as_deref().filter(|n| !n.is_empty()) {
            out.push_str(n);
            out.push(' ');
        }
        out.push_str(&a.address);
    }
    out
}

pub(crate) const fn bool_int(b: bool) -> i64 {
    if b { 1 } else { 0 }
}

/// Optional boolean as an optional SQL integer.
pub(crate) fn opt_bool(b: Option<bool>) -> Option<i64> {
    b.map(bool_int)
}

/// Truncate to at most `max` characters (on a char boundary).
pub(crate) fn truncate_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Saturating conversion for counts read from SQLite.
pub(crate) fn count(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// `u64` sizes into SQLite integers.
pub(crate) fn sql_u64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
