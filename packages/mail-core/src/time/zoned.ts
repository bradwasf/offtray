/**
 * Timezone arithmetic on `Intl.DateTimeFormat`. `Temporal` is not available
 * unflagged in Node 24, so wall-clock <-> instant conversion is done here with
 * the platform's IANA database (full ICU ships with Node).
 */
import { InvalidTimeZoneError } from '../errors';

export interface LocalDateTime {
  year: number;
  /** 1-12 */
  month: number;
  /** 1-31 */
  day: number;
  hour: number;
  minute: number;
  second?: number;
}

export interface ZonedParts extends Required<LocalDateTime> {
  /** 0 = Sunday ... 6 = Saturday */
  weekday: number;
}

/** How a local time that does not exist (DST gap) or exists twice (DST overlap) is resolved. */
export type Disambiguation = 'compatible' | 'earlier' | 'later' | 'reject';

const formatters = new Map<string, Intl.DateTimeFormat>();

function formatter(timeZone: string): Intl.DateTimeFormat {
  let f = formatters.get(timeZone);
  if (!f) {
    try {
      f = new Intl.DateTimeFormat('en-US', {
        timeZone,
        hourCycle: 'h23',
        year: 'numeric',
        month: 'numeric',
        day: 'numeric',
        hour: 'numeric',
        minute: 'numeric',
        second: 'numeric',
        weekday: 'short',
        era: 'short',
      });
    } catch {
      throw new InvalidTimeZoneError();
    }
    if (formatters.size > 256) formatters.clear();
    formatters.set(timeZone, f);
  }
  return f;
}

export function isValidTimeZone(timeZone: unknown): timeZone is string {
  if (typeof timeZone !== 'string' || timeZone.length === 0 || timeZone.length > 64) return false;
  try {
    formatter(timeZone);
    return true;
  } catch {
    return false;
  }
}

const WEEKDAYS: Record<string, number> = { Sun: 0, Mon: 1, Tue: 2, Wed: 3, Thu: 4, Fri: 5, Sat: 6 };

/** Wall-clock fields of `instant` in `timeZone`. */
export function zonedParts(instant: number, timeZone: string): ZonedParts {
  const parts = formatter(timeZone).formatToParts(new Date(instant));
  const get = (type: Intl.DateTimeFormatPartTypes): string =>
    parts.find((p) => p.type === type)?.value ?? '';
  let year = Number(get('year'));
  if (get('era') === 'BC' || get('era') === 'B') year = 1 - year;
  return {
    year,
    month: Number(get('month')),
    day: Number(get('day')),
    hour: Number(get('hour')),
    minute: Number(get('minute')),
    second: Number(get('second')),
    weekday: WEEKDAYS[get('weekday')] ?? 0,
  };
}

function wallAsUtc(local: LocalDateTime): number {
  const d = new Date(0);
  d.setUTCFullYear(local.year, local.month - 1, local.day);
  d.setUTCHours(local.hour, local.minute, local.second ?? 0, 0);
  return d.getTime();
}

/** UTC offset of `timeZone` at `instant`, in ms (local = utc + offset). */
export function offsetAt(instant: number, timeZone: string): number {
  const p = zonedParts(instant, timeZone);
  const secondsOnly = Math.floor(instant / 1000) * 1000;
  return wallAsUtc(p) - secondsOnly;
}

export type ResolvedLocal =
  | {
      ok: true;
      instant: number;
      adjustment: 'none' | 'gap_shifted' | 'ambiguous_earlier' | 'ambiguous_later';
    }
  | { ok: false; reason: 'nonexistent' | 'ambiguous' };

/**
 * Converts a wall-clock time in `timeZone` to an instant.
 * - Nonexistent times (spring-forward gap): `compatible`/`later` move forward
 *   by the length of the gap (02:30 -> 03:30 on a 1 h gap); `earlier` moves
 *   back by it; `reject` fails.
 * - Ambiguous times (fall-back overlap): `compatible`/`earlier` pick the first
 *   occurrence, `later` the second; `reject` fails.
 * Matches the semantics of `Temporal` disambiguation.
 */
export function resolveLocal(
  local: LocalDateTime,
  timeZone: string,
  disambiguation: Disambiguation = 'compatible',
): ResolvedLocal {
  const guess = wallAsUtc(local);
  const day = 86_400_000;
  const offsets = [
    ...new Set([
      offsetAt(guess - day, timeZone),
      offsetAt(guess, timeZone),
      offsetAt(guess + day, timeZone),
    ]),
  ];
  const candidates = offsets
    .map((o) => guess - o)
    .filter((t) => wallAsUtc(zonedParts(t, timeZone)) === guess)
    .sort((a, b) => a - b);
  const unique = [...new Set(candidates)];
  if (unique.length === 1) return { ok: true, instant: unique[0]!, adjustment: 'none' };
  if (unique.length >= 2) {
    if (disambiguation === 'reject') return { ok: false, reason: 'ambiguous' };
    if (disambiguation === 'later')
      return { ok: true, instant: unique[unique.length - 1]!, adjustment: 'ambiguous_later' };
    return { ok: true, instant: unique[0]!, adjustment: 'ambiguous_earlier' };
  }
  if (disambiguation === 'reject') return { ok: false, reason: 'nonexistent' };
  // In a gap: the offset before the transition is the one in effect a day earlier.
  const before = offsetAt(guess - day, timeZone);
  const after = offsetAt(guess + day, timeZone);
  const instant = disambiguation === 'earlier' ? guess - after : guess - before;
  return { ok: true, instant, adjustment: 'gap_shifted' };
}

/** `resolveLocal` that always succeeds (compatible disambiguation). */
export function localToInstant(local: LocalDateTime, timeZone: string): number {
  const r = resolveLocal(local, timeZone, 'compatible');
  if (!r.ok) throw new Error('unreachable: compatible disambiguation always resolves');
  return r.instant;
}

/** Calendar date `days` after the given one (handles month/year boundaries). */
export function addDays(
  date: { year: number; month: number; day: number },
  days: number,
): { year: number; month: number; day: number } {
  const d = new Date(0);
  d.setUTCFullYear(date.year, date.month - 1, date.day + days);
  return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1, day: d.getUTCDate() };
}

/** Weekday (0 = Sunday) of a calendar date. */
export function weekdayOf(date: { year: number; month: number; day: number }): number {
  const d = new Date(0);
  d.setUTCFullYear(date.year, date.month - 1, date.day);
  return d.getUTCDay();
}

/** Parses a strict `YYYY-MM-DD` calendar date; null for invalid dates such as 2026-02-30. */
export function parseIsoDate(value: string): { year: number; month: number; day: number } | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!m) return null;
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  const check = addDays({ year, month, day }, 0);
  if (check.year !== year || check.month !== month || check.day !== day) return null;
  return { year, month, day };
}
