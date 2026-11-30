//! Snooze presets, custom times and restart policies, computed as wall-clock
//! times in the owner's IANA timezone and converted to exact UTC instants, so
//! they stay correct across DST transitions and month/year boundaries.
//!
//! The IANA database is compiled into the binary (`jiff` with
//! `tzdb-bundle-always`): the server never reads the host's zoneinfo, so a
//! standalone executable behaves the same everywhere.

use std::sync::LazyLock;
use std::time::Duration;

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone, TimeZoneDatabase};
use jiff::{Span, Timestamp};
use offtray_contracts::Instant;
use offtray_contracts::domain::SnoozePreferences;

/// The bundled IANA database (bounded: it can only hold the zones it ships).
static TZDB: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

/// The timezone name is not a zone of the bundled IANA database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("unknown or unsupported IANA timezone")]
pub struct InvalidTimeZone;

/// Looks up an IANA zone (at most 64 characters) in the bundled database.
pub fn time_zone(name: &str) -> Result<TimeZone, InvalidTimeZone> {
    if name.is_empty() || name.len() > 64 {
        return Err(InvalidTimeZone);
    }
    if name == "UTC" {
        return Ok(TimeZone::UTC);
    }
    TZDB.get(name).map_err(|_| InvalidTimeZone)
}

pub fn is_valid_time_zone(name: &str) -> bool {
    time_zone(name).is_ok()
}

/// A wall-clock time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalDateTime {
    pub year: i16,
    /// 1-12.
    pub month: i8,
    /// 1-31.
    pub day: i8,
    /// 0-23.
    pub hour: i8,
    /// 0-59.
    pub minute: i8,
}

/// Wall-clock fields of an instant in a zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ZonedParts {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: i8,
    pub minute: i8,
    pub second: i8,
    /// 0 = Sunday ... 6 = Saturday.
    pub weekday: u8,
}

/// How a local time that does not exist (DST gap) or exists twice (DST
/// overlap) is resolved. The semantics of Temporal's `disambiguation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Disambiguation {
    /// Gap: forward by the length of the gap. Overlap: the first occurrence.
    Compatible,
    /// Gap: back by the length of the gap. Overlap: the first occurrence.
    Earlier,
    /// Gap: forward by the length of the gap. Overlap: the second occurrence.
    Later,
    /// Fail on a gap or an overlap.
    Reject,
}

/// What [`resolve_local`] had to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Adjustment {
    None,
    /// The time fell into a gap and was shifted (`02:30` -> `03:30`).
    GapShifted,
    /// The time existed twice; the first occurrence was taken.
    AmbiguousEarlier,
    /// The time existed twice; the second occurrence was taken.
    AmbiguousLater,
}

/// Why a local time could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum LocalTimeError {
    #[error("unknown or unsupported IANA timezone")]
    InvalidTimeZone,
    #[error("not a valid calendar date and time")]
    Invalid,
    #[error("the local time does not exist in this timezone (DST gap)")]
    Nonexistent,
    #[error("the local time is ambiguous in this timezone (DST overlap)")]
    Ambiguous,
}

impl From<InvalidTimeZone> for LocalTimeError {
    fn from(_: InvalidTimeZone) -> Self {
        Self::InvalidTimeZone
    }
}

fn to_instant(ts: Timestamp) -> Option<Instant> {
    Instant::from_millis(ts.as_millisecond()).ok()
}

fn to_timestamp(instant: Instant) -> Option<Timestamp> {
    Timestamp::from_millisecond(instant.as_millis()).ok()
}

/// Wall-clock fields of `instant` in `tz`.
pub fn zoned_parts(instant: Instant, tz: &TimeZone) -> Option<ZonedParts> {
    let dt = tz.to_datetime(to_timestamp(instant)?);
    Some(parts_of(dt))
}

fn parts_of(dt: DateTime) -> ZonedParts {
    ZonedParts {
        year: dt.year(),
        month: dt.month(),
        day: dt.day(),
        hour: dt.hour(),
        minute: dt.minute(),
        second: dt.second(),
        weekday: u8::try_from(dt.weekday().to_sunday_zero_offset()).unwrap_or(0),
    }
}

fn civil(local: LocalDateTime) -> Result<DateTime, LocalTimeError> {
    DateTime::new(
        local.year,
        local.month,
        local.day,
        local.hour,
        local.minute,
        0,
        0,
    )
    .map_err(|_| LocalTimeError::Invalid)
}

/// Converts a wall-clock time in `tz` to an instant.
pub fn resolve_local_in(
    local: LocalDateTime,
    tz: &TimeZone,
    disambiguation: Disambiguation,
) -> Result<(Instant, Adjustment), LocalTimeError> {
    let dt = civil(local)?;
    let ambiguous = tz.to_ambiguous_timestamp(dt);
    let (ts, adjustment) = match (ambiguous.offset(), disambiguation) {
        (AmbiguousOffset::Unambiguous { .. }, _) => (ambiguous.compatible(), Adjustment::None),
        (AmbiguousOffset::Gap { .. }, Disambiguation::Reject) => {
            return Err(LocalTimeError::Nonexistent);
        }
        (AmbiguousOffset::Fold { .. }, Disambiguation::Reject) => {
            return Err(LocalTimeError::Ambiguous);
        }
        (AmbiguousOffset::Gap { .. }, Disambiguation::Earlier) => {
            (ambiguous.earlier(), Adjustment::GapShifted)
        }
        (AmbiguousOffset::Gap { .. }, _) => (ambiguous.compatible(), Adjustment::GapShifted),
        (AmbiguousOffset::Fold { .. }, Disambiguation::Later) => {
            (ambiguous.later(), Adjustment::AmbiguousLater)
        }
        (AmbiguousOffset::Fold { .. }, _) => (ambiguous.earlier(), Adjustment::AmbiguousEarlier),
    };
    let ts = ts.map_err(|_| LocalTimeError::Invalid)?;
    Ok((to_instant(ts).ok_or(LocalTimeError::Invalid)?, adjustment))
}

/// [`resolve_local_in`] with a zone name.
pub fn resolve_local(
    local: LocalDateTime,
    timezone: &str,
    disambiguation: Disambiguation,
) -> Result<(Instant, Adjustment), LocalTimeError> {
    resolve_local_in(local, &time_zone(timezone)?, disambiguation)
}

/// Local midnight at the start of `date` in `tz` (compatible
/// disambiguation: a midnight inside a gap moves forward).
pub(crate) fn start_of_local_day(date: Date, tz: &TimeZone) -> Option<Instant> {
    let local = LocalDateTime {
        year: date.year(),
        month: date.month(),
        day: date.day(),
        hour: 0,
        minute: 0,
    };
    resolve_local_in(local, tz, Disambiguation::Compatible)
        .ok()
        .map(|(at, _)| at)
}

/// Parses a strict `YYYY-MM-DD` calendar date (no `2026-02-30`).
pub fn parse_iso_date(value: &str) -> Option<Date> {
    let b = value.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |s: &[u8]| -> Option<i32> {
        s.iter().try_fold(0i32, |acc, &d| {
            d.is_ascii_digit().then(|| acc * 10 + i32::from(d - b'0'))
        })
    };
    let year = i16::try_from(digits(&b[0..4])?).ok()?;
    let month = i8::try_from(digits(&b[5..7])?).ok()?;
    let day = i8::try_from(digits(&b[8..10])?).ok()?;
    Date::new(year, month, day).ok()
}

/* ------------------------------------------------------------- snooze */

/// The snooze presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SnoozePresetId {
    LaterToday,
    Tonight,
    Tomorrow,
    ThisWeekend,
    NextWeek,
}

impl SnoozePresetId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LaterToday => "later_today",
            Self::Tonight => "tonight",
            Self::Tomorrow => "tomorrow",
            Self::ThisWeekend => "this_weekend",
            Self::NextWeek => "next_week",
        }
    }
}

/// One preset: the exact wake instant and the wall-clock time it represents
/// (after DST adjustment).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnoozePreset {
    pub id: SnoozePresetId,
    pub at: Instant,
    pub local: ZonedParts,
}

/// Tuning of [`snooze_presets_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnoozePresetOptions {
    /// Hours added for "later today" before rounding up to the next full
    /// local hour (1-12). Default 3.
    pub later_today_hours: u8,
    /// A preset closer than this to `now` is omitted. Default 30 minutes.
    pub min_lead: Duration,
}

impl Default for SnoozePresetOptions {
    fn default() -> Self {
        Self {
            later_today_hours: 3,
            min_lead: Duration::from_mins(30),
        }
    }
}

fn clamp_hour(value: u8, fallback: i8) -> i8 {
    i8::try_from(value)
        .ok()
        .filter(|h| (0..=23).contains(h))
        .unwrap_or(fallback)
}

fn clamp_day(value: u8, fallback: u8) -> u8 {
    if value <= 6 { value } else { fallback }
}

fn add_days(date: Date, days: i64) -> Option<Date> {
    date.checked_add(Span::new().days(days)).ok()
}

fn local_at(date: Date, hour: i8) -> LocalDateTime {
    LocalDateTime {
        year: date.year(),
        month: date.month(),
        day: date.day(),
        hour,
        minute: 0,
    }
}

/// [`snooze_presets_with`] with the default options.
pub fn snooze_presets(
    now: Instant,
    timezone: &str,
    prefs: &SnoozePreferences,
) -> Result<Vec<SnoozePreset>, InvalidTimeZone> {
    snooze_presets_with(now, timezone, prefs, SnoozePresetOptions::default())
}

/// Computes the snooze presets for `now` in `timezone`, sorted by time:
/// - `LaterToday`: now + 3 h rounded up to the next full local hour; omitted
///   when that is no longer today.
/// - `Tonight`: today at `evening_hour`; omitted when less than `min_lead`
///   away (e.g. at 23:00) rather than silently moved to another day.
/// - `Tomorrow`: tomorrow at `morning_hour`.
/// - `ThisWeekend`: the next `weekend_day` at `morning_hour` at least
///   `min_lead` ahead (on the weekend day after the morning hour, the
///   following week's).
/// - `NextWeek`: the next `week_start_day` strictly after today at
///   `morning_hour`.
///
/// Nonexistent local times (DST gap) move forward by the gap; ambiguous ones
/// take the first occurrence.
pub fn snooze_presets_with(
    now: Instant,
    timezone: &str,
    prefs: &SnoozePreferences,
    options: SnoozePresetOptions,
) -> Result<Vec<SnoozePreset>, InvalidTimeZone> {
    let tz = time_zone(timezone)?;
    let Some(now_ts) = to_timestamp(now) else {
        return Ok(Vec::new());
    };
    let morning = clamp_hour(prefs.morning_hour, 8);
    let evening = clamp_hour(prefs.evening_hour, 18);
    let weekend_day = clamp_day(prefs.weekend_day, 6);
    let week_start = clamp_day(prefs.week_start_day, 1);
    let min_lead = i64::try_from(options.min_lead.as_millis()).unwrap_or(i64::MAX);
    let later_hours = i64::from(options.later_today_hours.clamp(1, 12));

    let today_dt = tz.to_datetime(now_ts);
    let today = today_dt.date();
    let mut presets: Vec<SnoozePreset> = Vec::new();

    let make = |id: SnoozePresetId, local: LocalDateTime| -> Option<SnoozePreset> {
        let (at, _) = resolve_local_in(local, &tz, Disambiguation::Compatible).ok()?;
        Some(SnoozePreset {
            id,
            at,
            local: zoned_parts(at, &tz)?,
        })
    };
    let far_enough =
        |p: &SnoozePreset| p.at.as_millis().saturating_sub(now.as_millis()) >= min_lead;

    // Later today: exact instant arithmetic, then up to the next full local hour.
    let later = now.as_millis().saturating_add(later_hours * 3_600_000);
    if let Some(later_parts) = Instant::from_millis(later)
        .ok()
        .and_then(|i| zoned_parts(i, &tz))
    {
        let millis = later.rem_euclid(1000);
        let rounded = if later_parts.minute == 0 && later_parts.second == 0 {
            later - millis
        } else {
            later
                - i64::from(later_parts.minute) * 60_000
                - i64::from(later_parts.second) * 1000
                - millis
                + 3_600_000
        };
        if let Ok(at) = Instant::from_millis(rounded)
            && let Some(local) = zoned_parts(at, &tz)
            && (local.year, local.month, local.day) == (today.year(), today.month(), today.day())
        {
            let preset = SnoozePreset {
                id: SnoozePresetId::LaterToday,
                at,
                local,
            };
            if far_enough(&preset) {
                presets.push(preset);
            }
        }
    }

    if let Some(p) =
        make(SnoozePresetId::Tonight, local_at(today, evening)).filter(|p| far_enough(p))
    {
        presets.push(p);
    }
    if let Some(p) = add_days(today, 1)
        .and_then(|d| make(SnoozePresetId::Tomorrow, local_at(d, morning)))
        .filter(|p| far_enough(p))
    {
        presets.push(p);
    }
    for offset in 0..=7 {
        let Some(date) = add_days(today, offset) else {
            continue;
        };
        if u8::try_from(date.weekday().to_sunday_zero_offset()).ok() != Some(weekend_day) {
            continue;
        }
        if let Some(p) =
            make(SnoozePresetId::ThisWeekend, local_at(date, morning)).filter(|p| far_enough(p))
        {
            presets.push(p);
            break;
        }
    }
    let weekday = u8::try_from(today.weekday().to_sunday_zero_offset()).unwrap_or(0);
    let days_to_week_start = match (week_start + 7 - weekday) % 7 {
        0 => 7,
        n => n,
    };
    if let Some(p) = add_days(today, i64::from(days_to_week_start))
        .and_then(|d| make(SnoozePresetId::NextWeek, local_at(d, morning)))
        .filter(|p| far_enough(p))
    {
        presets.push(p);
    }

    presets.sort_by_key(|p| (p.at, p.id));
    Ok(presets)
}

/* --------------------------------------------------------- custom times */

/// Why a custom snooze or schedule time was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum CustomTimeError {
    #[error("not a valid time")]
    Invalid,
    #[error("the time is in the past")]
    InPast,
    #[error("the time is too soon")]
    TooSoon,
    #[error("the time is too far ahead")]
    TooFar,
}

/// Bounds of [`validate_custom_time`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomTimeLimits {
    /// Minimum distance into the future. Default 60 s.
    pub min_lead: Duration,
    /// Maximum distance into the future. Default 5 x 365 days.
    pub max_ahead: Duration,
}

impl Default for CustomTimeLimits {
    fn default() -> Self {
        Self {
            min_lead: Duration::from_mins(1),
            max_ahead: Duration::from_hours(5 * 365 * 24),
        }
    }
}

/// Validates a custom snooze/schedule instant against `now`.
pub fn validate_custom_time(
    at: Instant,
    now: Instant,
    limits: CustomTimeLimits,
) -> Result<Instant, CustomTimeError> {
    let Some(ahead) = at.duration_since(now) else {
        return Err(CustomTimeError::InPast);
    };
    if ahead.is_zero() {
        return Err(CustomTimeError::InPast);
    }
    if ahead < limits.min_lead {
        return Err(CustomTimeError::TooSoon);
    }
    if ahead > limits.max_ahead {
        return Err(CustomTimeError::TooFar);
    }
    Ok(at)
}

/// Parses an ISO 8601 instant with an explicit offset
/// (`YYYY-MM-DDTHH:MM[:SS[.fff]](Z|+HH:MM|-HH:MM)`, at most 64 characters)
/// and validates it like [`validate_custom_time`].
pub fn parse_custom_time(
    value: &str,
    now: Instant,
    limits: CustomTimeLimits,
) -> Result<Instant, CustomTimeError> {
    if !is_iso_with_offset(value) {
        return Err(CustomTimeError::Invalid);
    }
    let with_seconds = if value.as_bytes().get(16) == Some(&b':') {
        value.to_owned()
    } else {
        format!("{}:00{}", &value[..16], &value[16..])
    };
    let ts: Timestamp = with_seconds.parse().map_err(|_| CustomTimeError::Invalid)?;
    let at = to_instant(ts).ok_or(CustomTimeError::Invalid)?;
    validate_custom_time(at, now, limits)
}

fn is_iso_with_offset(value: &str) -> bool {
    let b = value.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    if value.len() > 64
        || !(0..4).all(digit)
        || !at(4, b'-')
        || !digit(5)
        || !digit(6)
        || !at(7, b'-')
        || !digit(8)
        || !digit(9)
        || !at(10, b'T')
        || !digit(11)
        || !digit(12)
        || !at(13, b':')
        || !digit(14)
        || !digit(15)
    {
        return false;
    }
    let mut i = 16;
    if at(i, b':') {
        if !digit(i + 1) || !digit(i + 2) {
            return false;
        }
        i += 3;
        if at(i, b'.') {
            let start = i + 1;
            let mut end = start;
            while digit(end) {
                end += 1;
            }
            if !(1..=3).contains(&(end - start)) {
                return false;
            }
            i = end;
        }
    }
    match b.get(i) {
        Some(b'Z') => i + 1 == b.len(),
        Some(b'+' | b'-') => {
            i + 6 == b.len()
                && digit(i + 1)
                && digit(i + 2)
                && at(i + 3, b':')
                && digit(i + 4)
                && digit(i + 5)
        }
        _ => false,
    }
}

/// Resolves a custom wall-clock time picked in the UI (`YYYY-MM-DDTHH:mm` in
/// `timezone`), reporting DST adjustments so the UI can tell the owner
/// ("02:30 does not exist on that day; snoozing until 03:30").
pub fn resolve_custom_local_time(
    value: &str,
    timezone: &str,
    disambiguation: Disambiguation,
) -> Result<(Instant, Adjustment), LocalTimeError> {
    let tz = time_zone(timezone)?;
    let b = value.as_bytes();
    if b.len() != 16 || b[10] != b'T' || b[13] != b':' {
        return Err(LocalTimeError::Invalid);
    }
    let date = parse_iso_date(&value[..10]).ok_or(LocalTimeError::Invalid)?;
    let number = |s: &[u8]| -> Option<i8> {
        if s.iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(s).ok()?.parse().ok()
        } else {
            None
        }
    };
    let hour = number(&b[11..13])
        .filter(|h| (0..=23).contains(h))
        .ok_or(LocalTimeError::Invalid)?;
    let minute = number(&b[14..16])
        .filter(|m| (0..=59).contains(m))
        .ok_or(LocalTimeError::Invalid)?;
    resolve_local_in(
        LocalDateTime {
            year: date.year(),
            month: date.month(),
            day: date.day(),
            hour,
            minute,
        },
        &tz,
        disambiguation,
    )
}

/* ----------------------------------------------------- restart policies */

/// A snooze loaded from storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueSnooze<Id> {
    pub id: Id,
    pub wake_at: Instant,
    /// When the snooze was set; breaks ties between equal wake times.
    pub created_at: Instant,
}

/// Result of [`plan_missed_wakes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedWakePlan<Id> {
    /// Overdue snoozes to wake now, in their original order (wake time, then
    /// creation time, then input order).
    pub wake_now: Vec<DueSnooze<Id>>,
    /// Snoozes still in the future, by wake time.
    pub pending: Vec<DueSnooze<Id>>,
}

/// Missed-wake policy: after a restart (or a sleep or clock jump) every
/// snooze whose wake time has passed wakes immediately; none is dropped and
/// none is moved to a later preset. They wake in the order they would have
/// woken had the server been running.
pub fn plan_missed_wakes<Id: Clone>(snoozes: &[DueSnooze<Id>], now: Instant) -> MissedWakePlan<Id> {
    let mut due: Vec<(usize, &DueSnooze<Id>)> = Vec::new();
    let mut pending: Vec<(usize, &DueSnooze<Id>)> = Vec::new();
    for (i, s) in snoozes.iter().enumerate() {
        if s.wake_at <= now {
            due.push((i, s));
        } else {
            pending.push((i, s));
        }
    }
    due.sort_by_key(|(i, s)| (s.wake_at, s.created_at, *i));
    pending.sort_by_key(|(i, s)| (s.wake_at, *i));
    MissedWakePlan {
        wake_now: due.into_iter().map(|(_, s)| s.clone()).collect(),
        pending: pending.into_iter().map(|(_, s)| s.clone()).collect(),
    }
}

/// How late a scheduled send may still go out automatically by default.
pub const DEFAULT_SCHEDULED_SEND_GRACE: Duration = Duration::from_mins(15);

/// Result of [`decide_scheduled_send`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScheduledSendDecision {
    /// Not yet due.
    Wait { due_in: Duration },
    /// Due, or overdue within the grace period: send now.
    Send { overdue: Duration },
    /// Overdue beyond the grace period: do not send automatically; ask the
    /// owner to confirm.
    HoldForConfirmation { overdue: Duration },
}

/// Overdue scheduled-send policy. A message scheduled for a time that passed
/// while the server was down is sent automatically only if it is at most
/// `grace` late; beyond that the context may have changed ("see you in an
/// hour" sent the next morning), so it is held for the owner. This applies
/// to `scheduled` items only: an `unknown` send is never retried.
pub fn decide_scheduled_send(
    send_at: Instant,
    now: Instant,
    grace: Duration,
) -> ScheduledSendDecision {
    match send_at.duration_since(now) {
        Some(due_in) if !due_in.is_zero() => ScheduledSendDecision::Wait { due_in },
        _ => {
            let overdue = now.duration_since(send_at).unwrap_or_default();
            if overdue <= grace {
                ScheduledSendDecision::Send { overdue }
            } else {
                ScheduledSendDecision::HoldForConfirmation { overdue }
            }
        }
    }
}

/// `Jan 6, 2026, 10:30 AM` in `tz` (English month names), for quote
/// attributions.
pub(crate) fn format_attribution_date(instant: Instant, tz: &TimeZone) -> Option<String> {
    let dt = tz.to_datetime(to_timestamp(instant)?);
    Some(dt.strftime("%b %-d, %Y, %-I:%M %p").to_string())
}
