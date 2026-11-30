//! Small deterministic helpers: stable hashing, a seeded PRNG and RFC 5322
//! date formatting and parsing. Nothing here reads the wall clock or uses
//! process-random state, so every value derived from a seed is reproducible
//! across runs, platforms and Rust releases.

use std::fmt::Write as _;

pub(crate) const MINUTE_MS: i64 = 60_000;
pub(crate) const DAY_MS: i64 = 86_400_000;
pub(crate) const WEEK_MS: i64 = 7 * DAY_MS;

/// FNV-1a, 64 bit. Stable by definition (unlike `std`'s `DefaultHasher`).
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// splitmix64 finaliser: spreads the bits of a 64-bit value.
pub(crate) const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// `len` lowercase hex characters derived from `input` (stable).
pub(crate) fn stable_hex(input: &str, len: usize) -> String {
    let mut out = String::with_capacity(len + 16);
    let mut state = fnv1a64(input.as_bytes());
    while out.len() < len {
        state = mix64(state.wrapping_add(0x9e37_79b9_7f4a_7c15));
        let _ = write!(out, "{state:016x}");
    }
    out.truncate(len);
    out
}

/// Seeded PRNG (splitmix64). Small, fast and fully deterministic.
#[derive(Debug, Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: &str) -> Self {
        Self(fnv1a64(seed.as_bytes()))
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix64(self.0)
    }

    /// Uniform in `[0, 1)` with 53 bits of precision.
    #[allow(clippy::cast_precision_loss)] // 53-bit integer -> f64 is exact
    pub(crate) fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform integer in `lo..=hi` (returns `lo` when `hi < lo`).
    pub(crate) fn int(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        let span = hi - lo + 1;
        lo + self.next_u64() % span
    }

    pub(crate) fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p
    }

    /// Index into a slice of length `len` (0 when `len == 0`).
    pub(crate) fn index(&mut self, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let len64 = u64::try_from(len).unwrap_or(u64::MAX);
        usize::try_from(self.next_u64() % len64).unwrap_or(0)
    }

    pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        let i = self.index(items.len());
        items.get(i)
    }

    /// Fisher-Yates shuffle.
    pub(crate) fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.index(i + 1);
            items.swap(i, j);
        }
    }
}

/* ------------------------------------------------------------------ dates */

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Howard Hinnant's `days_from_civil` (proleptic Gregorian).
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's `civil_from_days`: (year, month 1-12, day 1-31).
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `Tue, 10 Nov 2026 12:58:56 +0100` for the UTC instant `utc_ms` shown in
/// the zone `zone_minutes` east of UTC. Days are always two digits.
pub(crate) fn format_rfc5322(utc_ms: i64, zone_minutes: i32) -> String {
    let local = utc_ms.div_euclid(1000) + i64::from(zone_minutes) * 60;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = WEEKDAYS
        .get(usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0))
        .copied()
        .unwrap_or("Sun");
    let month_name = MONTHS
        .get(usize::try_from(month - 1).unwrap_or(0))
        .copied()
        .unwrap_or("Jan");
    let sign = if zone_minutes < 0 { '-' } else { '+' };
    let zone = zone_minutes.unsigned_abs();
    format!(
        "{weekday}, {day:02} {month_name} {year:04} {:02}:{:02}:{:02} {sign}{:02}{:02}",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60,
        zone / 60,
        zone % 60,
    )
}

/// The weekday name of a UTC instant in a zone (for tests and rebasing checks).
pub(crate) fn weekday_name(utc_ms: i64, zone_minutes: i32) -> &'static str {
    let local = utc_ms.div_euclid(1000) + i64::from(zone_minutes) * 60;
    let days = local.div_euclid(86_400);
    WEEKDAYS
        .get(usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0))
        .copied()
        .unwrap_or("Sun")
}

/// Parses a numeric zone (`+0100`, `-0530`) or an obsolete named zone.
pub(crate) fn parse_zone(token: &str) -> Option<i32> {
    let t = token.trim();
    let bytes = t.as_bytes();
    if bytes.len() == 5 && (bytes[0] == b'+' || bytes[0] == b'-') {
        let digits = &t[1..];
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let hh: i32 = digits[..2].parse().ok()?;
        let mm: i32 = digits[2..].parse().ok()?;
        if mm > 59 {
            return None;
        }
        let value = hh * 60 + mm;
        return Some(if bytes[0] == b'-' { -value } else { value });
    }
    let named = match t.to_ascii_uppercase().as_str() {
        "UT" | "UTC" | "GMT" | "Z" => 0,
        "EDT" => -4 * 60,
        "EST" | "CDT" => -5 * 60,
        "CST" | "MDT" => -6 * 60,
        "MST" | "PDT" => -7 * 60,
        "PST" => -8 * 60,
        _ => return None,
    };
    Some(named)
}

/// Parses an RFC 5322 date (`[Tue, ]10 Nov 2026 12:58[:56] +0100`) into
/// epoch milliseconds. Lenient about whitespace, comments and two-digit
/// years; returns `None` for anything it cannot read.
pub(crate) fn parse_rfc5322_date(input: &str) -> Option<i64> {
    // Drop comments and the optional weekday.
    let mut cleaned = String::with_capacity(input.len());
    let mut depth = 0u32;
    for c in input.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => cleaned.push(c),
            _ => {}
        }
    }
    let rest = match cleaned.find(',') {
        Some(i) => &cleaned[i + 1..],
        None => cleaned.as_str(),
    };
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() < 4 {
        return None;
    }
    let day: i64 = tokens[0].parse().ok()?;
    let month_token = tokens[1].get(..3)?.to_ascii_lowercase();
    let month = MONTHS
        .iter()
        .position(|m| m.to_ascii_lowercase() == month_token)?;
    let mut year: i64 = tokens[2].parse().ok()?;
    if tokens[2].len() <= 2 {
        year += if year < 50 { 2000 } else { 1900 };
    } else if tokens[2].len() == 3 {
        year += 1900;
    }
    let mut time = tokens[3].split(':');
    let hour: i64 = time.next()?.parse().ok()?;
    let minute: i64 = time.next()?.parse().ok()?;
    let second: i64 = match time.next() {
        Some(s) => s.parse().ok()?,
        None => 0,
    };
    let zone = tokens.get(4).and_then(|z| parse_zone(z)).unwrap_or(0);
    let month = i64::try_from(month).ok()? + 1;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let local = days * 86_400 + hour * 3600 + minute * 60 + second.min(59);
    Some((local - i64::from(zone) * 60) * 1000)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn rfc5322_round_trip() {
        // 2026-11-10T11:58:56Z shown at +0100.
        let ms = parse_rfc5322_date("Tue, 10 Nov 2026 12:58:56 +0100").unwrap();
        assert_eq!(ms, 1_794_311_936_000);
        assert_eq!(format_rfc5322(ms, 60), "Tue, 10 Nov 2026 12:58:56 +0100");
        assert_eq!(format_rfc5322(ms, -330), "Tue, 10 Nov 2026 06:28:56 -0530");
        assert_eq!(
            parse_rfc5322_date("10 Nov 26 11:58 GMT"),
            Some(1_794_311_880_000)
        );
        assert_eq!(parse_rfc5322_date("garbage"), None);
        assert_eq!(weekday_name(ms, 60), "Tue");
    }

    #[test]
    fn civil_round_trip() {
        for days in [-800_000, -1, 0, 1, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn stable_values() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(stable_hex("x", 20).len(), 20);
        assert_eq!(stable_hex("x", 20), stable_hex("x", 20));
        let mut a = Rng::new("seed");
        let mut b = Rng::new("seed");
        assert_eq!(a.next_u64(), b.next_u64());
        assert!(a.int(3, 5) >= 3);
    }
}
