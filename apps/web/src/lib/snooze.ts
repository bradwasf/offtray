import type { Preferences } from '@offtray/contracts';
import { addDays, formatUpcoming, zonedParts, zonedTimeToDate } from './time';

export type SnoozePresetId = 'later_today' | 'tonight' | 'tomorrow' | 'weekend' | 'next_week';

export interface SnoozePreset {
  id: SnoozePresetId;
  label: string;
  /** Absolute instant sent to the server. */
  at: Date;
  /** Human description in the owner's timezone, e.g. "Tomorrow 8:00 AM". */
  detail: string;
}

/**
 * Snooze presets computed client-side for display. The server receives the
 * absolute instant only; it never re-interprets the label.
 *
 * - Later today: three hours from now, rounded up to the next half hour; only while it is still today.
 * - Tonight: today at `eveningHour`; only before that hour.
 * - Tomorrow: tomorrow at `morningHour`.
 * - This weekend: the next `weekendDay` (strictly after today) at `morningHour`.
 * - Next week: the next `weekStartDay` (strictly after today) at `morningHour`.
 * Presets resolving to the same instant are collapsed (first label wins).
 */
export function snoozePresets(
  now: Date,
  prefs: Pick<Preferences, 'timezone' | 'snooze'>,
): SnoozePreset[] {
  const tz = prefs.timezone;
  const { morningHour, eveningHour, weekendDay, weekStartDay } = prefs.snooze;
  const today = zonedParts(now, tz);
  const at = (d: { year: number; month: number; day: number }, hour: number, minute = 0) =>
    zonedTimeToDate({ ...d, hour, minute }, tz);

  const out: { id: SnoozePresetId; label: string; at: Date }[] = [];

  const later = new Date(now.getTime() + 3 * 3_600_000);
  const halfHour = 30 * 60_000;
  const laterRounded = new Date(Math.ceil(later.getTime() / halfHour) * halfHour);
  const lp = zonedParts(laterRounded, tz);
  if (lp.year === today.year && lp.month === today.month && lp.day === today.day) {
    out.push({ id: 'later_today', label: 'Later today', at: laterRounded });
  }

  const tonight = at(today, eveningHour);
  if (tonight.getTime() > now.getTime() + 30 * 60_000) {
    out.push({ id: 'tonight', label: 'This evening', at: tonight });
  }

  out.push({ id: 'tomorrow', label: 'Tomorrow morning', at: at(addDays(today, 1), morningHour) });

  const toWeekend = (weekendDay - today.weekday + 7) % 7 || 7;
  out.push({
    id: 'weekend',
    label: 'This weekend',
    at: at(addDays(today, toWeekend), morningHour),
  });

  const toWeekStart = (weekStartDay - today.weekday + 7) % 7 || 7;
  out.push({
    id: 'next_week',
    label: 'Next week',
    at: at(addDays(today, toWeekStart), morningHour),
  });

  const seen = new Set<number>();
  return out
    .filter((p) => p.at.getTime() > now.getTime())
    .filter((p) => (seen.has(p.at.getTime()) ? false : (seen.add(p.at.getTime()), true)))
    .map((p) => ({ ...p, detail: formatUpcoming(p.at, now, tz) }));
}

/** Parses a `datetime-local` value as wall-clock time in the owner's timezone. */
export function parseLocalDateTime(value: string, timeZone: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(value);
  if (!m) return null;
  const [, y, mo, d, h, mi] = m.map(Number) as [number, number, number, number, number, number];
  return zonedTimeToDate({ year: y, month: mo, day: d, hour: h, minute: mi }, timeZone);
}

/** Formats an instant as a `datetime-local` value in the owner's timezone. */
export function toLocalInputValue(date: Date, timeZone: string): string {
  const p = zonedParts(date, timeZone);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${p.year}-${pad(p.month)}-${pad(p.day)}T${pad(p.hour)}:${pad(p.minute)}`;
}
