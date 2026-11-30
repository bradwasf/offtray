/**
 * Time helpers that respect the owner's configured IANA timezone (from
 * Preferences), independent of the device timezone.
 */

export interface ZonedParts {
  year: number;
  month: number; // 1-12
  day: number;
  hour: number;
  minute: number;
  /** 0 = Sunday. */
  weekday: number;
}

const partsFormatters = new Map<string, Intl.DateTimeFormat>();
const WEEKDAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];

export function safeTimeZone(tz: string | undefined): string {
  if (!tz) return 'UTC';
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: tz });
    return tz;
  } catch {
    return 'UTC';
  }
}

export function zonedParts(date: Date, timeZone: string): ZonedParts {
  let f = partsFormatters.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat('en-US', {
      timeZone,
      hourCycle: 'h23',
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: 'numeric',
      weekday: 'short',
    });
    partsFormatters.set(timeZone, f);
  }
  const out: Record<string, string> = {};
  for (const p of f.formatToParts(date)) out[p.type] = p.value;
  return {
    year: Number(out.year),
    month: Number(out.month),
    day: Number(out.day),
    hour: Number(out.hour) % 24,
    minute: Number(out.minute),
    weekday: WEEKDAYS.indexOf(out.weekday ?? 'Sun'),
  };
}

/** The UTC instant at which the wall clock in `timeZone` shows the given local time. Handles DST. */
export function zonedTimeToDate(
  local: { year: number; month: number; day: number; hour: number; minute: number },
  timeZone: string,
): Date {
  const target = Date.UTC(local.year, local.month - 1, local.day, local.hour, local.minute);
  let guess = target;
  for (let i = 0; i < 3; i++) {
    const p = zonedParts(new Date(guess), timeZone);
    const shown = Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute);
    const diff = target - shown;
    if (diff === 0) break;
    guess += diff;
  }
  return new Date(guess);
}

/** Adds calendar days to a local date (no timezone involved: pure calendar arithmetic). */
export function addDays(
  d: { year: number; month: number; day: number },
  days: number,
): { year: number; month: number; day: number } {
  const t = new Date(Date.UTC(d.year, d.month - 1, d.day + days));
  return { year: t.getUTCFullYear(), month: t.getUTCMonth() + 1, day: t.getUTCDate() };
}

function dayNumber(p: { year: number; month: number; day: number }): number {
  return Math.floor(Date.UTC(p.year, p.month - 1, p.day) / 86_400_000);
}

/** Whole calendar days between two instants as seen in `timeZone` (positive when `a` is later). */
export function calendarDaysBetween(a: Date, b: Date, timeZone: string): number {
  return dayNumber(zonedParts(a, timeZone)) - dayNumber(zonedParts(b, timeZone));
}

const fmtCache = new Map<string, Intl.DateTimeFormat>();
function fmt(timeZone: string, opts: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const key = `${timeZone}|${JSON.stringify(opts)}`;
  let f = fmtCache.get(key);
  if (!f) {
    f = new Intl.DateTimeFormat(undefined, { timeZone, ...opts });
    fmtCache.set(key, f);
  }
  return f;
}

export function formatClock(date: Date, timeZone: string): string {
  return fmt(timeZone, { hour: 'numeric', minute: '2-digit' }).format(date);
}

/**
 * Compact list timestamp: "now", "12m", "9:41 AM", "Yesterday", "Tue",
 * "Mar 4", "3/4/25". Future instants (snoozes, schedules) use the same scale.
 */
export function formatListTime(iso: string, now: Date, timeZone: string): string {
  const date = new Date(iso);
  const diffMs = now.getTime() - date.getTime();
  if (diffMs >= 0 && diffMs < 60_000) return 'now';
  if (diffMs >= 0 && diffMs < 60 * 60_000) return `${Math.floor(diffMs / 60_000)}m`;
  const days = calendarDaysBetween(now, date, timeZone);
  if (days === 0) return formatClock(date, timeZone);
  if (days === 1) return 'Yesterday';
  if (days > 1 && days < 7) return fmt(timeZone, { weekday: 'short' }).format(date);
  if (zonedParts(now, timeZone).year === zonedParts(date, timeZone).year) {
    return fmt(timeZone, { month: 'short', day: 'numeric' }).format(date);
  }
  return fmt(timeZone, { year: '2-digit', month: 'numeric', day: 'numeric' }).format(date);
}

/** Full, unambiguous timestamp for tooltips and message headers. */
export function formatFull(iso: string, timeZone: string): string {
  return fmt(timeZone, {
    weekday: 'short',
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
  }).format(new Date(iso));
}

/** Relative-to-now label for a future instant: "Today 6:00 PM", "Tomorrow 8:00 AM", "Sat 8:00 AM", "Mar 4, 8:00 AM". */
export function formatUpcoming(date: Date, now: Date, timeZone: string): string {
  const days = calendarDaysBetween(date, now, timeZone);
  const clock = formatClock(date, timeZone);
  if (days === 0) return `Today ${clock}`;
  if (days === 1) return `Tomorrow ${clock}`;
  if (days > 1 && days < 7) return `${fmt(timeZone, { weekday: 'short' }).format(date)} ${clock}`;
  return `${fmt(timeZone, { month: 'short', day: 'numeric' }).format(date)}, ${clock}`;
}

export type DateGroup = { key: string; label: string };

/** Date grouping for the conversation list. */
export function dateGroup(iso: string, now: Date, timeZone: string): DateGroup {
  const date = new Date(iso);
  const days = calendarDaysBetween(now, date, timeZone);
  if (days <= 0) return { key: 'today', label: 'Today' };
  if (days === 1) return { key: 'yesterday', label: 'Yesterday' };
  if (days < 7) return { key: 'week', label: 'Previous 7 days' };
  const n = zonedParts(now, timeZone);
  const p = zonedParts(date, timeZone);
  if (n.year === p.year && n.month === p.month)
    return { key: 'month', label: 'Earlier this month' };
  if (n.year === p.year) {
    return { key: `m${p.month}`, label: fmt(timeZone, { month: 'long' }).format(date) };
  }
  return {
    key: `y${p.year}m${p.month}`,
    label: fmt(timeZone, { month: 'long', year: 'numeric' }).format(date),
  };
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 102.4) / 10} KB`;
  if (n < 1024 * 1024 * 1024) return `${Math.round(n / (1024 * 102.4)) / 10} MB`;
  return `${Math.round(n / (1024 * 1024 * 102.4)) / 10} GB`;
}
