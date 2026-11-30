//! [`Instant`]: a UTC point in time with millisecond precision.
//!
//! Hand-written against the proleptic Gregorian calendar (Howard Hinnant's
//! `days_from_civil` / `civil_from_days`), so dependants are not forced onto
//! a datetime library.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A UTC instant, stored as milliseconds since the Unix epoch.
///
/// On the wire it is the Zod `z.iso.datetime({ offset: false })` format:
/// `YYYY-MM-DDTHH:MM:SS[.fraction]Z`. Serialization always writes exactly
/// three fractional digits (`2026-01-31T09:30:00.000Z`). Parsing accepts
/// exactly what Zod accepts: years `0000`-`9999`, real calendar dates
/// (proleptic Gregorian leap years), no leap seconds, seconds required, any
/// number (one or more) of fractional digits, uppercase `T` and `Z`, and no
/// numeric offset. Digits beyond milliseconds are truncated: that is the only
/// normalisation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(i64);

/// Why a timestamp was rejected. Display-safe: never contains the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InstantError {
    #[error("expected an RFC 3339 UTC timestamp like 2026-01-31T09:30:00.000Z")]
    Format,
    #[error("timestamp outside the years 0000-9999")]
    OutOfRange,
}

const MS_PER_DAY: i64 = 86_400_000;

impl Instant {
    /// `0000-01-01T00:00:00.000Z`, the earliest representable instant.
    pub const MIN: Self = Self(-62_167_219_200_000);
    /// `9999-12-31T23:59:59.999Z`, the latest representable instant.
    pub const MAX: Self = Self(253_402_300_799_999);
    /// `1970-01-01T00:00:00.000Z`.
    pub const UNIX_EPOCH: Self = Self(0);

    /// From milliseconds since the Unix epoch. Fails outside
    /// [`Instant::MIN`]..=[`Instant::MAX`], which the wire format cannot express.
    pub const fn from_millis(millis: i64) -> Result<Self, InstantError> {
        if millis < Self::MIN.0 || millis > Self::MAX.0 {
            Err(InstantError::OutOfRange)
        } else {
            Ok(Self(millis))
        }
    }

    /// Milliseconds since the Unix epoch (negative before 1970).
    pub const fn as_millis(self) -> i64 {
        self.0
    }

    /// `self + duration`, or `None` when the result is out of range.
    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        let ms = i64::try_from(duration.as_millis()).ok()?;
        Self::from_millis(self.0.checked_add(ms)?).ok()
    }

    /// `self - duration`, or `None` when the result is out of range.
    pub fn checked_sub(self, duration: Duration) -> Option<Self> {
        let ms = i64::try_from(duration.as_millis()).ok()?;
        Self::from_millis(self.0.checked_sub(ms)?).ok()
    }

    /// Time elapsed from `earlier` to `self`, or `None` if `earlier` is later.
    pub fn duration_since(self, earlier: Self) -> Option<Duration> {
        let diff = self.0.checked_sub(earlier.0)?;
        u64::try_from(diff).ok().map(Duration::from_millis)
    }

    /// Parse the wire format. See the type docs for exactly what is accepted.
    pub fn parse(input: &str) -> Result<Self, InstantError> {
        let b = input.as_bytes();
        // YYYY-MM-DDTHH:MM:SS is 19 bytes, then optional .d+ then Z.
        if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
            return Err(InstantError::Format);
        }
        if b[13] != b':' || b[16] != b':' || b[b.len() - 1] != b'Z' {
            return Err(InstantError::Format);
        }
        let year = digits(&b[0..4])?;
        let month = digits(&b[5..7])?;
        let day = digits(&b[8..10])?;
        let hour = digits(&b[11..13])?;
        let minute = digits(&b[14..16])?;
        let second = digits(&b[17..19])?;
        let fraction = &b[19..b.len() - 1];
        let millis = match fraction {
            [] => 0,
            [b'.', rest @ ..] if !rest.is_empty() && rest.iter().all(u8::is_ascii_digit) => rest
                .iter()
                .chain(std::iter::repeat(&b'0'))
                .take(3)
                .fold(0, |acc, d| acc * 10 + i64::from(d - b'0')),
            _ => return Err(InstantError::Format),
        };
        if !(1..=12).contains(&month)
            || day < 1
            || day > days_in_month(year, month)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return Err(InstantError::Format);
        }
        let days = days_from_civil(year, month, day);
        let ms = days * MS_PER_DAY + ((hour * 60 + minute) * 60 + second) * 1000 + millis;
        Self::from_millis(ms)
    }
}

fn digits(bytes: &[u8]) -> Result<i64, InstantError> {
    bytes.iter().try_fold(0i64, |acc, &d| {
        if d.is_ascii_digit() {
            Ok(acc * 10 + i64::from(d - b'0'))
        } else {
            Err(InstantError::Format)
        }
    })
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Proleptic Gregorian `(year, month, day)` of a day count since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

impl fmt::Display for Instant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let days = self.0.div_euclid(MS_PER_DAY);
        let ms_of_day = self.0.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let millis = ms_of_day % 1000;
        let secs = ms_of_day / 1000;
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
            secs / 3600,
            secs / 60 % 60,
            secs % 60,
        )
    }
}

impl fmt::Debug for Instant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Instant({self})")
    }
}

impl FromStr for Instant {
    type Err = InstantError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<i64> for Instant {
    type Error = InstantError;

    fn try_from(millis: i64) -> Result<Self, Self::Error> {
        Self::from_millis(millis)
    }
}

impl From<Instant> for i64 {
    fn from(value: Instant) -> Self {
        value.0
    }
}

impl Serialize for Instant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Instant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InstantVisitor;

        impl serde::de::Visitor<'_> for InstantVisitor {
            type Value = Instant;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an RFC 3339 UTC timestamp")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Instant, E> {
                Instant::parse(v).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(InstantVisitor)
    }
}

impl crate::validate::Validate for Instant {
    fn validate_into(&self, _: &mut crate::validate::Validator) {}
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip_over_a_wide_range() {
        // Every day from 0000-01-01 to 9999-12-31.
        let first = days_from_civil(0, 1, 1);
        let last = days_from_civil(9999, 12, 31);
        let mut expected = (0, 1, 1);
        for days in first..=last {
            let civil = civil_from_days(days);
            assert_eq!(civil, expected, "day {days}");
            assert_eq!(days_from_civil(civil.0, civil.1, civil.2), days);
            let (y, m, d) = expected;
            expected = if d < days_in_month(y, m) {
                (y, m, d + 1)
            } else if m < 12 {
                (y, m + 1, 1)
            } else {
                (y + 1, 1, 1)
            };
        }
    }

    #[test]
    fn bounds_match_the_constants() {
        assert_eq!(days_from_civil(0, 1, 1) * MS_PER_DAY, Instant::MIN.0);
        assert_eq!(
            days_from_civil(10_000, 1, 1) * MS_PER_DAY - 1,
            Instant::MAX.0
        );
        assert_eq!(Instant::MIN.to_string(), "0000-01-01T00:00:00.000Z");
        assert_eq!(Instant::MAX.to_string(), "9999-12-31T23:59:59.999Z");
    }
}
