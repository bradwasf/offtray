/**
 * Snooze presets and validation. Every preset is computed as a wall-clock
 * time in the owner's IANA timezone and converted to an exact UTC instant,
 * so presets stay correct across DST transitions and month/year boundaries.
 */
import type { Preferences } from '@shm/contracts';
import { InvalidTimeZoneError } from '../errors';
import {
  addDays,
  isValidTimeZone,
  resolveLocal,
  weekdayOf,
  zonedParts,
  type LocalDateTime,
} from './zoned';

export type SnoozePresetId = 'later_today' | 'tonight' | 'tomorrow' | 'this_weekend' | 'next_week';

export interface SnoozePreset {
  id: SnoozePresetId;
  /** Exact wake instant, epoch ms (UTC). */
  at: number;
  /** ISO 8601 UTC form of `at`. */
  atIso: string;
  /** Wall-clock time in the owner's timezone that `at` represents (after DST adjustment). */
  local: {
    year: number;
    month: number;
    day: number;
    hour: number;
    minute: number;
    weekday: number;
  };
}

export type SnoozePrefs = Preferences['snooze'];

export interface SnoozePresetOptions {
  /** Hours added for "later today" before rounding up to the next full hour. Default 3. */
  laterTodayHours?: number;
  /** A preset closer than this to `now` is omitted. Default 30 minutes. */
  minLeadMs?: number;
}

function clampHour(value: number, fallback: number): number {
  return Number.isInteger(value) && value >= 0 && value <= 23 ? value : fallback;
}

function clampDay(value: number, fallback: number): number {
  return Number.isInteger(value) && value >= 0 && value <= 6 ? value : fallback;
}

/**
 * Computes the snooze presets for `now` in `timezone`:
 * - `later_today`: now + 3 h rounded up to the next full local hour; omitted
 *   when that is no longer today.
 * - `tonight`: today at `eveningHour`; omitted when less than `minLeadMs` away
 *   (e.g. at 23:00) rather than silently moved to another day.
 * - `tomorrow`: tomorrow at `morningHour`.
 * - `this_weekend`: the next `weekendDay` at `morningHour` that is still at
 *   least `minLeadMs` ahead (on the weekend day after the morning hour this is
 *   the following week's).
 * - `next_week`: the next `weekStartDay` strictly after today at `morningHour`.
 * Nonexistent local times (DST gap) move forward by the gap; ambiguous ones
 * take the first occurrence. Results are sorted by time.
 */
export function snoozePresets(
  now: number,
  timezone: string,
  prefs: SnoozePrefs,
  options: SnoozePresetOptions = {},
): SnoozePreset[] {
  if (!isValidTimeZone(timezone)) throw new InvalidTimeZoneError();
  const morning = clampHour(prefs.morningHour, 8);
  const evening = clampHour(prefs.eveningHour, 18);
  const weekendDay = clampDay(prefs.weekendDay, 6);
  const weekStart = clampDay(prefs.weekStartDay, 1);
  const minLead = Math.max(0, options.minLeadMs ?? 30 * 60_000);
  const laterHours = Math.max(1, Math.min(12, options.laterTodayHours ?? 3));

  const today = zonedParts(now, timezone);
  const todayDate = { year: today.year, month: today.month, day: today.day };
  const presets: SnoozePreset[] = [];

  const make = (id: SnoozePresetId, local: LocalDateTime): SnoozePreset | null => {
    const resolved = resolveLocal(local, timezone, 'compatible');
    if (!resolved.ok) return null;
    const at = resolved.instant;
    const p = zonedParts(at, timezone);
    return {
      id,
      at,
      atIso: new Date(at).toISOString(),
      local: {
        year: p.year,
        month: p.month,
        day: p.day,
        hour: p.hour,
        minute: p.minute,
        weekday: p.weekday,
      },
    };
  };
  const push = (preset: SnoozePreset | null): void => {
    if (preset && preset.at - now >= minLead) presets.push(preset);
  };

  // Later today: exact instant arithmetic, then round up to the next full local hour.
  const later = now + laterHours * 3_600_000;
  const lp = zonedParts(later, timezone);
  const roundedUp =
    lp.minute === 0 && lp.second === 0
      ? later
      : later + (60 - lp.minute) * 60_000 - lp.second * 1000;
  const rp = zonedParts(roundedUp, timezone);
  if (rp.year === today.year && rp.month === today.month && rp.day === today.day) {
    const startOfHour = Math.floor(roundedUp / 60_000) * 60_000;
    push({
      id: 'later_today',
      at: startOfHour,
      atIso: new Date(startOfHour).toISOString(),
      local: {
        year: rp.year,
        month: rp.month,
        day: rp.day,
        hour: rp.hour,
        minute: rp.minute,
        weekday: rp.weekday,
      },
    });
  }

  push(make('tonight', { ...todayDate, hour: evening, minute: 0 }));
  push(make('tomorrow', { ...addDays(todayDate, 1), hour: morning, minute: 0 }));

  for (let offset = 0; offset <= 7; offset += 1) {
    const date = addDays(todayDate, offset);
    if (weekdayOf(date) !== weekendDay) continue;
    const candidate = make('this_weekend', { ...date, hour: morning, minute: 0 });
    if (candidate && candidate.at - now >= minLead) {
      presets.push(candidate);
      break;
    }
  }

  const daysToWeekStart = (weekStart - today.weekday + 7) % 7 || 7;
  push(make('next_week', { ...addDays(todayDate, daysToWeekStart), hour: morning, minute: 0 }));

  return presets.sort((a, b) => a.at - b.at);
}

export type SnoozeValidation =
  { ok: true; at: number } | { ok: false; reason: 'invalid' | 'in_past' | 'too_soon' | 'too_far' };

export interface SnoozeValidationOptions {
  /** Minimum distance into the future. Default 60 s. */
  minLeadMs?: number;
  /** Maximum distance into the future. Default 5 years. */
  maxAheadMs?: number;
}

/** Validates a custom snooze/schedule instant (epoch ms or ISO 8601 string with offset). */
export function validateCustomTime(
  value: number | string,
  now: number,
  options: SnoozeValidationOptions = {},
): SnoozeValidation {
  const minLead = options.minLeadMs ?? 60_000;
  const maxAhead = options.maxAheadMs ?? 5 * 365 * 86_400_000;
  let at: number;
  if (typeof value === 'number') {
    at = value;
  } else if (
    typeof value === 'string' &&
    value.length <= 64 &&
    /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,3})?)?(Z|[+-]\d{2}:\d{2})$/.test(value)
  ) {
    at = Date.parse(value);
  } else {
    return { ok: false, reason: 'invalid' };
  }
  if (!Number.isFinite(at) || !Number.isInteger(at)) return { ok: false, reason: 'invalid' };
  if (at <= now) return { ok: false, reason: 'in_past' };
  if (at - now < minLead) return { ok: false, reason: 'too_soon' };
  if (at - now > maxAhead) return { ok: false, reason: 'too_far' };
  return { ok: true, at };
}

export type LocalTimeResolution =
  | {
      ok: true;
      at: number;
      adjustment: 'none' | 'gap_shifted' | 'ambiguous_earlier' | 'ambiguous_later';
    }
  | { ok: false; reason: 'invalid' | 'nonexistent' | 'ambiguous' };

/**
 * Resolves a custom wall-clock time picked in the UI (`YYYY-MM-DDTHH:mm` in
 * `timezone`) to an instant, reporting DST adjustments so the UI can tell the
 * owner ("02:30 does not exist on that day; snoozing until 03:30").
 */
export function resolveCustomLocalTime(
  value: string,
  timezone: string,
  disambiguation: 'compatible' | 'reject' = 'compatible',
): LocalTimeResolution {
  if (!isValidTimeZone(timezone)) throw new InvalidTimeZoneError();
  const m =
    typeof value === 'string' ? /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(value) : null;
  if (!m) return { ok: false, reason: 'invalid' };
  const [year, month, day, hour, minute] = m.slice(1).map(Number) as [
    number,
    number,
    number,
    number,
    number,
  ];
  if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59)
    return { ok: false, reason: 'invalid' };
  const check = addDays({ year, month, day }, 0);
  if (check.month !== month || check.day !== day) return { ok: false, reason: 'invalid' };
  const r = resolveLocal({ year, month, day, hour, minute }, timezone, disambiguation);
  return r.ok ? { ok: true, at: r.instant, adjustment: r.adjustment } : r;
}
