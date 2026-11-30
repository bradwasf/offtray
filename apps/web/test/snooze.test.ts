import { describe, expect, it } from 'vitest';
import { parseLocalDateTime, snoozePresets, toLocalInputValue } from '../src/lib/snooze';
import { zonedParts, zonedTimeToDate } from '../src/lib/time';

const prefs = (timezone: string) => ({
  timezone,
  snooze: { morningHour: 8, eveningHour: 18, weekendDay: 6, weekStartDay: 1 },
});
const byId = (list: ReturnType<typeof snoozePresets>) =>
  Object.fromEntries(list.map((p) => [p.id, p.at.toISOString()]));

describe('snooze presets', () => {
  it('computes absolute instants in the owner’s timezone (Wednesday 10:10 in New York)', () => {
    // 2026-03-04 is a Wednesday. 15:10Z = 10:10 EST.
    const now = new Date('2026-03-04T15:10:00.000Z');
    const p = byId(snoozePresets(now, prefs('America/New_York')));
    expect(p.later_today).toBe('2026-03-04T18:30:00.000Z'); // 13:30 local, rounded up to the half hour
    expect(p.tonight).toBe('2026-03-04T23:00:00.000Z'); // 18:00 EST
    expect(p.tomorrow).toBe('2026-03-05T13:00:00.000Z'); // 08:00 EST
    expect(p.weekend).toBe('2026-03-07T13:00:00.000Z'); // Saturday 08:00
    expect(p.next_week).toBe('2026-03-09T12:00:00.000Z'); // Monday 08:00 EDT (DST began 8 March)
  });

  it('drops presets that are no longer possible late in the day', () => {
    const now = new Date('2026-03-04T22:30:00.000Z'); // 23:30 in Berlin
    const ids = snoozePresets(now, prefs('Europe/Berlin')).map((p) => p.id);
    expect(ids).not.toContain('later_today');
    expect(ids).not.toContain('tonight');
    expect(ids[0]).toBe('tomorrow');
  });

  it('collapses presets that resolve to the same instant', () => {
    // Friday: tomorrow morning == this weekend (Saturday 08:00).
    const now = new Date('2026-03-06T10:00:00.000Z');
    const list = snoozePresets(now, prefs('UTC'));
    expect(list.map((p) => p.id)).toEqual(['later_today', 'tonight', 'tomorrow', 'next_week']);
  });

  it('every preset is in the future', () => {
    const now = new Date('2026-07-11T05:00:00.000Z');
    for (const tz of ['UTC', 'Asia/Tokyo', 'America/Los_Angeles', 'Australia/Lord_Howe']) {
      for (const p of snoozePresets(now, prefs(tz)))
        expect(p.at.getTime()).toBeGreaterThan(now.getTime());
    }
  });

  it('round-trips datetime-local values in a timezone', () => {
    const d = parseLocalDateTime('2026-11-01T01:30', 'America/New_York');
    expect(d?.toISOString()).toBe('2026-11-01T05:30:00.000Z');
    expect(toLocalInputValue(new Date('2026-06-01T12:00:00.000Z'), 'Europe/Berlin')).toBe(
      '2026-06-01T14:00',
    );
    expect(parseLocalDateTime('nonsense', 'UTC')).toBeNull();
  });

  it('maps wall-clock time across a DST gap to a real instant', () => {
    // 02:30 does not exist on 2026-03-08 in New York; we land within the hour after.
    const d = zonedTimeToDate(
      { year: 2026, month: 3, day: 8, hour: 2, minute: 30 },
      'America/New_York',
    );
    const p = zonedParts(d, 'America/New_York');
    expect([1, 3]).toContain(p.hour);
  });
});
