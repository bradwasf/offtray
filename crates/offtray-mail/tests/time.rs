//! Time rules on real DST transitions (`America/New_York`, `Europe/Berlin`,
//! `Australia/Lord_Howe`'s 30-minute shift) and zones without DST.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::collections::BTreeMap;
use std::time::Duration;

use offtray_contracts::Instant;
use offtray_contracts::domain::default_preferences;
use offtray_mail::time::{
    Adjustment, CustomTimeError, CustomTimeLimits, DEFAULT_SCHEDULED_SEND_GRACE, Disambiguation,
    DueSnooze, InvalidTimeZone, LocalDateTime, LocalTimeError, ScheduledSendDecision, SnoozePreset,
    SnoozePresetId, decide_scheduled_send, is_valid_time_zone, parse_custom_time,
    plan_missed_wakes, resolve_custom_local_time, resolve_local, snooze_presets, time_zone,
    validate_custom_time, zoned_parts,
};

fn at(iso: &str) -> Instant {
    Instant::parse(iso).unwrap()
}

fn local(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> LocalDateTime {
    LocalDateTime {
        year,
        month,
        day,
        hour,
        minute,
    }
}

fn iso(presets: &[SnoozePreset]) -> BTreeMap<&'static str, String> {
    presets
        .iter()
        .map(|p| (p.id.as_str(), p.at.to_string()))
        .collect()
}

fn expected(pairs: &[(&'static str, &str)]) -> BTreeMap<&'static str, String> {
    pairs.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
}

/* ---------------------------------------------------- DST transitions */

#[test]
fn new_york_spring_forward_gap_and_fall_back_overlap() {
    let ny = "America/New_York";
    assert_eq!(
        resolve_local(local(2026, 3, 8, 2, 30), ny, Disambiguation::Compatible).unwrap(),
        (at("2026-03-08T07:30:00Z"), Adjustment::GapShifted) // 03:30 EDT
    );
    assert_eq!(
        resolve_local(local(2026, 3, 8, 2, 30), ny, Disambiguation::Earlier).unwrap(),
        (at("2026-03-08T06:30:00Z"), Adjustment::GapShifted) // 01:30 EST
    );
    assert_eq!(
        resolve_local(local(2026, 11, 1, 1, 30), ny, Disambiguation::Compatible).unwrap(),
        (at("2026-11-01T05:30:00Z"), Adjustment::AmbiguousEarlier) // first 01:30 (EDT)
    );
    assert_eq!(
        resolve_local(local(2026, 11, 1, 1, 30), ny, Disambiguation::Later).unwrap(),
        (at("2026-11-01T06:30:00Z"), Adjustment::AmbiguousLater)
    );
    assert_eq!(
        resolve_local(local(2026, 3, 8, 2, 30), ny, Disambiguation::Reject),
        Err(LocalTimeError::Nonexistent)
    );
    assert_eq!(
        resolve_local(local(2026, 11, 1, 1, 30), ny, Disambiguation::Reject),
        Err(LocalTimeError::Ambiguous)
    );
}

#[test]
fn berlin_transitions() {
    let berlin = "Europe/Berlin";
    assert_eq!(
        resolve_local(
            local(2026, 3, 29, 2, 30),
            berlin,
            Disambiguation::Compatible
        )
        .unwrap(),
        (at("2026-03-29T01:30:00Z"), Adjustment::GapShifted)
    );
    assert_eq!(
        resolve_local(
            local(2026, 10, 25, 2, 30),
            berlin,
            Disambiguation::Compatible
        )
        .unwrap(),
        (at("2026-10-25T00:30:00Z"), Adjustment::AmbiguousEarlier)
    );
}

#[test]
fn lord_howe_thirty_minute_shift() {
    let lh = "Australia/Lord_Howe";
    // DST starts 2026-10-04 02:00 -> 02:30 (+10:30 -> +11:00).
    assert_eq!(
        resolve_local(local(2026, 10, 4, 2, 15), lh, Disambiguation::Compatible).unwrap(),
        (at("2026-10-03T15:45:00Z"), Adjustment::GapShifted) // 02:45 +11:00
    );
    // DST ends 2026-04-05 02:00 -> 01:30: 01:45 happens twice.
    assert_eq!(
        resolve_local(local(2026, 4, 5, 1, 45), lh, Disambiguation::Compatible).unwrap(),
        (at("2026-04-04T14:45:00Z"), Adjustment::AmbiguousEarlier)
    );
    assert_eq!(
        resolve_local(local(2026, 4, 5, 1, 45), lh, Disambiguation::Later)
            .unwrap()
            .0,
        at("2026-04-04T15:15:00Z")
    );
}

#[test]
fn zones_without_dst_resolve_every_local_time_exactly_once() {
    for month in [1, 3, 7, 10, 11] {
        assert_eq!(
            resolve_local(
                local(2026, month, 8, 2, 30),
                "Asia/Kolkata",
                Disambiguation::Reject
            )
            .unwrap()
            .1,
            Adjustment::None
        );
    }
    assert_eq!(
        resolve_local(
            local(2026, 3, 8, 2, 30),
            "Asia/Tokyo",
            Disambiguation::Compatible
        )
        .unwrap()
        .0,
        at("2026-03-07T17:30:00Z")
    );
}

#[test]
fn the_database_is_bundled_and_names_are_validated() {
    for zone in [
        "UTC",
        "America/New_York",
        "Europe/Berlin",
        "Australia/Lord_Howe",
        "Asia/Kolkata",
        "Pacific/Chatham",
    ] {
        assert!(is_valid_time_zone(zone), "{zone}");
    }
    for bad in [
        "",
        "Mars/Olympus",
        "../../etc/passwd",
        "America/New_York\u{0}",
        &"A".repeat(65),
    ] {
        assert!(!is_valid_time_zone(bad), "{bad:?}");
    }
    assert_eq!(time_zone("Not/AZone").unwrap_err(), InvalidTimeZone);
}

/* ------------------------------------------------------------- presets */

#[test]
fn presets_in_new_york_the_evening_before_dst_starts() {
    let prefs = default_preferences().snooze;
    let now = at("2026-03-08T01:00:00Z"); // Saturday 20:00 EST
    assert_eq!(
        iso(&snooze_presets(now, "America/New_York", &prefs).unwrap()),
        expected(&[
            ("later_today", "2026-03-08T04:00:00.000Z"), // 23:00 EST
            ("tomorrow", "2026-03-08T12:00:00.000Z"),    // Sunday 08:00 EDT
            ("next_week", "2026-03-09T12:00:00.000Z"),
            ("this_weekend", "2026-03-14T12:00:00.000Z"),
        ])
    );
}

#[test]
fn omits_tonight_when_too_late_and_later_today_past_midnight() {
    let prefs = default_preferences().snooze;
    let now = at("2026-06-10T21:00:00Z"); // Wednesday 23:00 Berlin
    let ids: Vec<SnoozePresetId> = snooze_presets(now, "Europe/Berlin", &prefs)
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(
        ids,
        [
            SnoozePresetId::Tomorrow,
            SnoozePresetId::ThisWeekend,
            SnoozePresetId::NextWeek
        ]
    );
}

#[test]
fn includes_tonight_and_later_today_earlier_in_the_day() {
    let prefs = default_preferences().snooze;
    let now = at("2026-06-10T07:10:00Z"); // 09:10 Berlin
    assert_eq!(
        iso(&snooze_presets(now, "Europe/Berlin", &prefs).unwrap()),
        expected(&[
            ("later_today", "2026-06-10T11:00:00.000Z"), // 13:00 local (12:10 rounded up)
            ("tonight", "2026-06-10T16:00:00.000Z"),
            ("tomorrow", "2026-06-11T06:00:00.000Z"),
            ("this_weekend", "2026-06-13T06:00:00.000Z"),
            ("next_week", "2026-06-15T06:00:00.000Z"),
        ])
    );
}

#[test]
fn a_nonexistent_morning_hour_on_the_dst_day_moves_forward() {
    let mut prefs = default_preferences().snooze;
    prefs.morning_hour = 2;
    let now = at("2026-03-07T17:00:00Z"); // Saturday 12:00 EST
    let presets = snooze_presets(now, "America/New_York", &prefs).unwrap();
    let tomorrow = presets
        .iter()
        .find(|p| p.id == SnoozePresetId::Tomorrow)
        .unwrap();
    assert_eq!(tomorrow.at, at("2026-03-08T07:00:00Z")); // 03:00 EDT
    assert_eq!(tomorrow.local.hour, 3);
}

#[test]
fn crosses_month_and_year_boundaries_in_a_zone_without_dst() {
    let prefs = default_preferences().snooze;
    let now = at("2026-12-31T13:00:00Z"); // Thursday 22:00 in Tokyo
    assert_eq!(
        iso(&snooze_presets(now, "Asia/Tokyo", &prefs).unwrap()),
        expected(&[
            ("tomorrow", "2026-12-31T23:00:00.000Z"), // 2027-01-01 08:00 JST
            ("this_weekend", "2027-01-01T23:00:00.000Z"), // Saturday 2027-01-02
            ("next_week", "2027-01-03T23:00:00.000Z"), // Monday 2027-01-04
        ])
    );
}

#[test]
fn lord_howe_presets_land_on_the_half_hour_shifted_offset() {
    let prefs = default_preferences().snooze;
    let now = at("2026-10-03T09:30:00Z"); // Saturday 20:00 +10:30, DST starts overnight
    let presets = snooze_presets(now, "Australia/Lord_Howe", &prefs).unwrap();
    let tomorrow = presets
        .iter()
        .find(|p| p.id == SnoozePresetId::Tomorrow)
        .unwrap();
    assert_eq!(tomorrow.at, at("2026-10-03T21:00:00Z")); // 08:00 +11:00
    let tz = time_zone("Australia/Lord_Howe").unwrap();
    let parts = zoned_parts(tomorrow.at, &tz).unwrap();
    assert_eq!((parts.hour, parts.minute), (8, 0));
    // later_today rounds to the next full LOCAL hour: 20:00 + 3 h = 23:00 local.
    let later = presets
        .iter()
        .find(|p| p.id == SnoozePresetId::LaterToday)
        .unwrap();
    assert_eq!((later.local.hour, later.local.minute), (23, 0));
}

#[test]
fn this_weekend_and_next_week_skip_today() {
    let prefs = default_preferences().snooze;
    let r = iso(&snooze_presets(at("2026-06-13T10:00:00Z"), "UTC", &prefs).unwrap()); // Saturday 10:00
    assert_eq!(r["this_weekend"], "2026-06-20T08:00:00.000Z");
    let monday = iso(&snooze_presets(at("2026-06-15T06:00:00Z"), "UTC", &prefs).unwrap());
    assert_eq!(monday["next_week"], "2026-06-22T08:00:00.000Z");
}

#[test]
fn every_preset_is_in_the_future_and_sorted_through_a_fall_back_day() {
    let prefs = default_preferences().snooze;
    for zone in [
        "America/New_York",
        "Europe/Berlin",
        "Australia/Lord_Howe",
        "Asia/Kolkata",
    ] {
        for hour in 0..24 {
            let now = at(&format!("2026-11-01T{hour:02}:17:00Z"));
            let presets = snooze_presets(now, zone, &prefs).unwrap();
            assert!(!presets.is_empty());
            for p in &presets {
                assert!(
                    p.at.as_millis() - now.as_millis() >= 30 * 60_000,
                    "{zone} {hour}"
                );
            }
            assert!(
                presets.windows(2).all(|w| w[0].at <= w[1].at),
                "{zone} {hour}"
            );
        }
    }
}

#[test]
fn rejects_an_invalid_timezone_with_a_typed_error() {
    assert_eq!(
        snooze_presets(
            at("2026-01-01T00:00:00Z"),
            "Not/AZone",
            &default_preferences().snooze
        )
        .unwrap_err(),
        InvalidTimeZone
    );
}

/* -------------------------------------------------------- custom times */

#[test]
fn validates_custom_instants() {
    let now = at("2026-06-10T10:00:00Z");
    let limits = CustomTimeLimits::default();
    assert_eq!(
        parse_custom_time("2026-06-10T12:00:00Z", now, limits),
        Ok(at("2026-06-10T12:00:00Z"))
    );
    assert_eq!(
        parse_custom_time("2026-06-10T14:00+02:00", now, limits),
        Ok(at("2026-06-10T12:00:00Z"))
    );
    assert_eq!(
        parse_custom_time("2026-06-10T12:00:00.5-01:00", now, limits),
        Ok(at("2026-06-10T13:00:00.500Z"))
    );
    let before = Instant::from_millis(now.as_millis() - 1).unwrap();
    assert_eq!(
        validate_custom_time(before, now, limits),
        Err(CustomTimeError::InPast)
    );
    assert_eq!(
        validate_custom_time(now, now, limits),
        Err(CustomTimeError::InPast)
    );
    let soon = now.checked_add(Duration::from_secs(10)).unwrap();
    assert_eq!(
        validate_custom_time(soon, now, limits),
        Err(CustomTimeError::TooSoon)
    );
    let far = now
        .checked_add(Duration::from_hours(20 * 365 * 24))
        .unwrap();
    assert_eq!(
        validate_custom_time(far, now, limits),
        Err(CustomTimeError::TooFar)
    );
    for bad in [
        "tomorrow",
        "2026-06-10T12:00:00",
        "2026-06-10 12:00:00Z",
        "2026-02-30T12:00:00Z",
        "2026-06-10T12:00:00.1234Z",
    ] {
        assert_eq!(
            parse_custom_time(bad, now, limits),
            Err(CustomTimeError::Invalid),
            "{bad}"
        );
    }
}

#[test]
fn resolves_local_picks_and_reports_dst_adjustments() {
    assert_eq!(
        resolve_custom_local_time(
            "2026-03-29T02:30",
            "Europe/Berlin",
            Disambiguation::Compatible
        ),
        Ok((at("2026-03-29T01:30:00Z"), Adjustment::GapShifted))
    );
    assert_eq!(
        resolve_custom_local_time("2026-03-29T02:30", "Europe/Berlin", Disambiguation::Reject),
        Err(LocalTimeError::Nonexistent)
    );
    assert_eq!(
        resolve_custom_local_time(
            "2026-04-05T01:45",
            "Australia/Lord_Howe",
            Disambiguation::Reject
        ),
        Err(LocalTimeError::Ambiguous)
    );
    assert_eq!(
        resolve_custom_local_time("2026-02-30T10:00", "UTC", Disambiguation::Compatible),
        Err(LocalTimeError::Invalid)
    );
    assert_eq!(
        resolve_custom_local_time("2026-02-03T24:00", "UTC", Disambiguation::Compatible),
        Err(LocalTimeError::Invalid)
    );
    assert_eq!(
        resolve_custom_local_time("2026-02-03T10:00", "Nope/Zone", Disambiguation::Compatible),
        Err(LocalTimeError::InvalidTimeZone)
    );
}

/* ------------------------------------------------------ restart policies */

#[test]
fn wakes_every_overdue_snooze_immediately_in_original_order() {
    let now = Instant::from_millis(1_000_000).unwrap();
    let s = |id: &'static str, wake: i64, created: i64| DueSnooze {
        id,
        wake_at: Instant::from_millis(wake).unwrap(),
        created_at: Instant::from_millis(created).unwrap(),
    };
    let plan = plan_missed_wakes(
        &[
            s("late", 900_000, 5),
            s("future", 2_000_000, 1),
            s("earliest", 100_000, 9),
            s("tie-b", 500_000, 7),
            s("tie-a", 500_000, 3),
            s("exactly-now", 1_000_000, 1),
            s("same-tie-first", 300_000, 2),
            s("same-tie-second", 300_000, 2),
        ],
        now,
    );
    let ids: Vec<&str> = plan.wake_now.iter().map(|d| d.id).collect();
    assert_eq!(
        ids,
        [
            "earliest",
            "same-tie-first",
            "same-tie-second",
            "tie-a",
            "tie-b",
            "late",
            "exactly-now"
        ]
    );
    assert_eq!(
        plan.pending.iter().map(|d| d.id).collect::<Vec<_>>(),
        ["future"]
    );
}

#[test]
fn waits_sends_within_grace_and_holds_beyond_it() {
    let send_at = at("2026-06-10T09:00:00Z");
    let plus = |ms: u64| send_at.checked_add(Duration::from_millis(ms)).unwrap();
    let minus = |ms: u64| send_at.checked_sub(Duration::from_millis(ms)).unwrap();
    let grace = DEFAULT_SCHEDULED_SEND_GRACE;
    assert_eq!(
        decide_scheduled_send(send_at, minus(5_000), grace),
        ScheduledSendDecision::Wait {
            due_in: Duration::from_secs(5)
        }
    );
    assert_eq!(
        decide_scheduled_send(send_at, send_at, grace),
        ScheduledSendDecision::Send {
            overdue: Duration::ZERO
        }
    );
    assert_eq!(
        decide_scheduled_send(send_at, plus(15 * 60_000), grace),
        ScheduledSendDecision::Send {
            overdue: Duration::from_mins(15)
        }
    );
    assert_eq!(
        decide_scheduled_send(send_at, plus(15 * 60_000 + 1), grace),
        ScheduledSendDecision::HoldForConfirmation {
            overdue: Duration::from_millis(15 * 60_000 + 1)
        }
    );
    assert!(matches!(
        decide_scheduled_send(send_at, plus(3_600_000), Duration::from_secs(7_200)),
        ScheduledSendDecision::Send { .. }
    ));
}
