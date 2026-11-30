/** Time helpers. Every timestamp derives from an injected `now`; nothing reads the wall clock. */

export const SECOND = 1000;
export const MINUTE = 60 * SECOND;
export const HOUR = 60 * MINUTE;
export const DAY = 24 * HOUR;

const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

const pad = (n: number, w = 2) => String(n).padStart(w, '0');

/**
 * RFC 5322 date-time for an instant as seen in a zone with the given offset,
 * e.g. `Tue, 01 Dec 2026 09:00:00 +0100`.
 */
export function formatRfc5322Date(epochMs: number, offsetMinutes = 0): string {
  const d = new Date(epochMs + offsetMinutes * MINUTE);
  const sign = offsetMinutes < 0 ? '-' : '+';
  const abs = Math.abs(offsetMinutes);
  return (
    `${DAYS[d.getUTCDay()]}, ${pad(d.getUTCDate())} ${MONTHS[d.getUTCMonth()]} ${d.getUTCFullYear()} ` +
    `${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}:${pad(d.getUTCSeconds())} ` +
    `${sign}${pad(Math.floor(abs / 60))}${pad(abs % 60)}`
  );
}

/** Short human date in the given offset, e.g. `Tue 1 Dec, 09:00`. Used inside message copy. */
export function formatHumanDate(epochMs: number, offsetMinutes = 0, withTime = true): string {
  const d = new Date(epochMs + offsetMinutes * MINUTE);
  const base = `${DAYS[d.getUTCDay()]} ${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]}`;
  return withTime ? `${base}, ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}` : base;
}

/** ISO-like UTC stamp used inside iCalendar data: `20261201T090000Z`. */
export function formatIcsDate(epochMs: number): string {
  const d = new Date(epochMs);
  return (
    `${d.getUTCFullYear()}${pad(d.getUTCMonth() + 1)}${pad(d.getUTCDate())}T` +
    `${pad(d.getUTCHours())}${pad(d.getUTCMinutes())}${pad(d.getUTCSeconds())}Z`
  );
}

/**
 * Parses a relative age such as `3d`, `2h30m`, `1d4h`, `45m` into milliseconds.
 * Used by the demo scripts to place messages relative to `now`.
 */
export function parseAge(age: string): number {
  const re = /(\d+)\s*([dhm])/g;
  let total = 0;
  let matched = false;
  for (const m of age.matchAll(re)) {
    matched = true;
    const n = Number(m[1]);
    total += m[2] === 'd' ? n * DAY : m[2] === 'h' ? n * HOUR : n * MINUTE;
  }
  if (!matched) throw new Error(`Invalid age: ${age}`);
  return total;
}

/** Start of the UTC day containing `epochMs` shifted into a zone offset, returned as epoch ms. */
export function startOfLocalDay(epochMs: number, offsetMinutes = 0): number {
  const local = epochMs + offsetMinutes * MINUTE;
  return local - (local % DAY) - offsetMinutes * MINUTE;
}
