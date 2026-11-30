//! `Instant` conversion against reference values computed with JavaScript's
//! `Date` (which uses the same proleptic Gregorian calendar).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::similar_names
)]

use std::time::Duration;

use offtray_contracts::{Instant, InstantError};
use proptest::prelude::*;

/// `(wire string, epoch milliseconds)` from `new Date(s).getTime()`.
const REFERENCE: &[(&str, i64)] = &[
    ("1970-01-01T00:00:00.000Z", 0),
    ("1969-12-31T23:59:59.999Z", -1),
    ("2000-01-01T00:00:00.000Z", 946_684_800_000),
    ("1999-12-31T23:59:59.999Z", 946_684_799_999),
    ("2000-02-29T12:00:00.000Z", 951_825_600_000),
    ("2024-02-29T23:59:59.999Z", 1_709_251_199_999),
    ("2100-03-01T00:00:00.000Z", 4_107_542_400_000),
    ("1900-03-01T00:00:00.000Z", -2_203_891_200_000),
    ("1600-02-29T00:00:00.000Z", -11_670_998_400_000),
    ("0000-01-01T00:00:00.000Z", -62_167_219_200_000),
    ("0000-02-29T00:00:00.000Z", -62_162_121_600_000),
    ("0001-01-01T00:00:00.000Z", -62_135_596_800_000),
    ("1582-10-15T00:00:00.000Z", -12_219_292_800_000),
    ("9999-12-31T23:59:59.999Z", 253_402_300_799_999),
    ("2026-01-31T09:30:00.000Z", 1_769_851_800_000),
    ("2038-01-19T03:14:07.000Z", 2_147_483_647_000),
    ("2262-04-11T23:47:16.854Z", 9_223_372_036_854),
];

#[test]
fn matches_javascript_reference_values() {
    for &(text, millis) in REFERENCE {
        let parsed = Instant::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(parsed.as_millis(), millis, "{text}");
        assert_eq!(Instant::from_millis(millis).unwrap().to_string(), text);
        let json = serde_json::to_value(parsed).unwrap();
        assert_eq!(json, serde_json::json!(text));
        assert_eq!(serde_json::from_value::<Instant>(json).unwrap(), parsed);
    }
}

#[test]
fn epoch_and_bounds() {
    assert_eq!(Instant::UNIX_EPOCH.as_millis(), 0);
    assert_eq!(Instant::MIN.to_string(), "0000-01-01T00:00:00.000Z");
    assert_eq!(Instant::MAX.to_string(), "9999-12-31T23:59:59.999Z");
    assert_eq!(
        Instant::from_millis(Instant::MIN.as_millis() - 1),
        Err(InstantError::OutOfRange)
    );
    assert_eq!(
        Instant::from_millis(Instant::MAX.as_millis() + 1),
        Err(InstantError::OutOfRange)
    );
    assert_eq!(
        Instant::from_millis(i64::MIN),
        Err(InstantError::OutOfRange)
    );
    assert_eq!(
        Instant::from_millis(i64::MAX),
        Err(InstantError::OutOfRange)
    );
    assert_eq!(Instant::MAX.checked_add(Duration::from_millis(1)), None);
    assert_eq!(Instant::MIN.checked_sub(Duration::from_millis(1)), None);
}

#[test]
fn leap_years_follow_the_gregorian_rule() {
    for year in [0, 4, 400, 1600, 1996, 2000, 2024, 2400, 9996] {
        let text = format!("{year:04}-02-29T00:00:00Z");
        assert!(Instant::parse(&text).is_ok(), "{text} should be a leap day");
    }
    for year in [1, 100, 1700, 1800, 1900, 2023, 2100, 2200, 9999] {
        let text = format!("{year:04}-02-29T00:00:00Z");
        assert_eq!(Instant::parse(&text), Err(InstantError::Format), "{text}");
    }
    let leap = Instant::parse("2024-02-28T00:00:00Z").unwrap();
    let next = leap.checked_add(Duration::from_hours(24)).unwrap();
    assert_eq!(next.to_string(), "2024-02-29T00:00:00.000Z");
    let plain = Instant::parse("2023-02-28T00:00:00Z").unwrap();
    let next = plain.checked_add(Duration::from_hours(24)).unwrap();
    assert_eq!(next.to_string(), "2023-03-01T00:00:00.000Z");
}

#[test]
fn year_and_month_boundaries() {
    let cases = [
        ("1999-12-31T23:59:59.999Z", "2000-01-01T00:00:00.000Z"),
        ("1969-12-31T23:59:59.999Z", "1970-01-01T00:00:00.000Z"),
        ("0000-12-31T23:59:59.999Z", "0001-01-01T00:00:00.000Z"),
        ("2026-01-31T23:59:59.999Z", "2026-02-01T00:00:00.000Z"),
        ("2026-04-30T23:59:59.999Z", "2026-05-01T00:00:00.000Z"),
        ("9998-12-31T23:59:59.999Z", "9999-01-01T00:00:00.000Z"),
    ];
    for (before, after) in cases {
        let a = Instant::parse(before).unwrap();
        let b = a.checked_add(Duration::from_millis(1)).unwrap();
        assert_eq!(b.to_string(), after);
        assert_eq!(b.duration_since(a), Some(Duration::from_millis(1)));
        assert_eq!(a.duration_since(b), None);
    }
}

#[test]
fn fractional_seconds_of_zero_to_nine_digits() {
    let cases = [
        ("2026-01-31T09:30:00Z", 0),
        ("2026-01-31T09:30:00.1Z", 100),
        ("2026-01-31T09:30:00.12Z", 120),
        ("2026-01-31T09:30:00.123Z", 123),
        ("2026-01-31T09:30:00.1234Z", 123),
        ("2026-01-31T09:30:00.12345Z", 123),
        ("2026-01-31T09:30:00.123456Z", 123),
        ("2026-01-31T09:30:00.1234567Z", 123),
        ("2026-01-31T09:30:00.12345678Z", 123),
        ("2026-01-31T09:30:00.123456789Z", 123),
        // truncation, never rounding
        ("2026-01-31T09:30:00.9999999Z", 999),
        ("2026-01-31T09:30:00.000000001Z", 0),
        // Zod has no upper bound on digits
        ("2026-01-31T09:30:00.12345678901234567890Z", 123),
    ];
    let base = 1_769_851_800_000;
    for (text, ms) in cases {
        assert_eq!(
            Instant::parse(text).unwrap().as_millis(),
            base + ms,
            "{text}"
        );
    }
    // before the epoch the fraction still adds to the second
    assert_eq!(
        Instant::parse("1969-12-31T23:59:59.5Z")
            .unwrap()
            .as_millis(),
        -500
    );
}

#[test]
fn rejects_offsets_and_malformed_input() {
    for bad in [
        "2026-01-31T09:30:00+00:00",
        "2026-01-31T09:30:00-05:00",
        "2026-01-31T09:30:00.000+0000",
        "2026-01-31T09:30:00",
        "2026-01-31",
        "2026-01-31T09:30Z",
        "2026-01-31T9:30:00Z",
        "+2026-01-31T09:30:00Z",
        "2026-01-31T09:30:00.Z",
        "2026-01-31T09:30:00ZZ",
        "2026-01-31T09:30:00 Z",
        "\u{ff12}026-01-31T09:30:00Z",
    ] {
        assert_eq!(Instant::parse(bad), Err(InstantError::Format), "{bad}");
    }
}

proptest! {
    #[test]
    fn display_parse_round_trip(ms in Instant::MIN.as_millis()..=Instant::MAX.as_millis()) {
        let i = Instant::from_millis(ms).unwrap();
        let text = i.to_string();
        prop_assert_eq!(text.len(), 24);
        prop_assert_eq!(Instant::parse(&text).unwrap(), i);
    }

    #[test]
    fn ordering_matches_millis(a in any::<i32>(), b in any::<i32>()) {
        let (ia, ib) = (Instant::from_millis(i64::from(a) * 1000).unwrap(), Instant::from_millis(i64::from(b) * 1000).unwrap());
        prop_assert_eq!(ia.cmp(&ib), a.cmp(&b));
        prop_assert_eq!(ia.to_string().cmp(&ib.to_string()), a.cmp(&b));
    }
}
