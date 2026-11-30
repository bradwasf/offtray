import { describe, expect, it } from 'vitest';
import { DEFAULT_PREFERENCES } from '@shm/contracts';
import {
  decideScheduledSend,
  InvalidTimeZoneError,
  planMissedWakes,
  resolveCustomLocalTime,
  resolveLocal,
  snoozePresets,
  validateCustomTime,
  zonedParts,
  type SnoozePreset,
} from '../src';

const PREFS = DEFAULT_PREFERENCES.snooze; // morning 8, evening 18, weekend Saturday, week starts Monday

const iso = (presets: SnoozePreset[]): Record<string, string> =>
  Object.fromEntries(presets.map((p) => [p.id, p.atIso]));

describe('resolveLocal: DST transitions', () => {
  it('America/New_York: spring-forward gap and fall-back overlap', () => {
    expect(
      resolveLocal({ year: 2026, month: 3, day: 8, hour: 2, minute: 30 }, 'America/New_York'),
    ).toEqual({
      ok: true,
      instant: Date.parse('2026-03-08T07:30:00Z'), // 03:30 EDT
      adjustment: 'gap_shifted',
    });
    expect(
      resolveLocal({ year: 2026, month: 11, day: 1, hour: 1, minute: 30 }, 'America/New_York'),
    ).toEqual({
      ok: true,
      instant: Date.parse('2026-11-01T05:30:00Z'), // first 01:30 (EDT)
      adjustment: 'ambiguous_earlier',
    });
    expect(
      resolveLocal(
        { year: 2026, month: 11, day: 1, hour: 1, minute: 30 },
        'America/New_York',
        'later',
      ),
    ).toMatchObject({
      instant: Date.parse('2026-11-01T06:30:00Z'),
    });
    expect(
      resolveLocal(
        { year: 2026, month: 3, day: 8, hour: 2, minute: 30 },
        'America/New_York',
        'reject',
      ),
    ).toEqual({ ok: false, reason: 'nonexistent' });
  });

  it('Europe/Berlin', () => {
    expect(
      resolveLocal({ year: 2026, month: 3, day: 29, hour: 2, minute: 30 }, 'Europe/Berlin'),
    ).toMatchObject({
      instant: Date.parse('2026-03-29T01:30:00Z'),
      adjustment: 'gap_shifted',
    });
    expect(
      resolveLocal({ year: 2026, month: 10, day: 25, hour: 2, minute: 30 }, 'Europe/Berlin'),
    ).toMatchObject({
      instant: Date.parse('2026-10-25T00:30:00Z'),
      adjustment: 'ambiguous_earlier',
    });
  });

  it('Australia/Lord_Howe: 30-minute shift', () => {
    // DST starts 2026-10-04 02:00 -> 02:30 (+10:30 -> +11:00).
    expect(
      resolveLocal({ year: 2026, month: 10, day: 4, hour: 2, minute: 15 }, 'Australia/Lord_Howe'),
    ).toMatchObject({
      instant: Date.parse('2026-10-03T15:45:00Z'), // 02:45 +11:00
      adjustment: 'gap_shifted',
    });
    // DST ends 2026-04-05 02:00 -> 01:30: 01:45 happens twice.
    expect(
      resolveLocal({ year: 2026, month: 4, day: 5, hour: 1, minute: 45 }, 'Australia/Lord_Howe'),
    ).toMatchObject({
      instant: Date.parse('2026-04-04T14:45:00Z'),
      adjustment: 'ambiguous_earlier',
    });
    expect(
      resolveLocal(
        { year: 2026, month: 4, day: 5, hour: 1, minute: 45 },
        'Australia/Lord_Howe',
        'later',
      ),
    ).toMatchObject({
      instant: Date.parse('2026-04-04T15:15:00Z'),
    });
  });

  it('zones without DST resolve every local time exactly once', () => {
    for (const month of [1, 3, 7, 10, 11]) {
      expect(
        resolveLocal({ year: 2026, month, day: 8, hour: 2, minute: 30 }, 'Asia/Kolkata'),
      ).toMatchObject({ adjustment: 'none' });
    }
    expect(
      resolveLocal({ year: 2026, month: 3, day: 8, hour: 2, minute: 30 }, 'Asia/Tokyo'),
    ).toMatchObject({
      instant: Date.parse('2026-03-07T17:30:00Z'),
    });
  });
});

describe('snoozePresets', () => {
  it('computes presets in New York the evening before DST starts', () => {
    const now = Date.parse('2026-03-07T20:00:00-05:00'); // Saturday 20:00 EST
    expect(iso(snoozePresets(now, 'America/New_York', PREFS))).toEqual({
      later_today: '2026-03-08T04:00:00.000Z', // 23:00 EST
      tomorrow: '2026-03-08T12:00:00.000Z', // Sunday 08:00 EDT (offset changed overnight)
      next_week: '2026-03-09T12:00:00.000Z',
      this_weekend: '2026-03-14T12:00:00.000Z',
    });
  });

  it('omits tonight when it is too late, and later_today when it would cross midnight', () => {
    const now = Date.parse('2026-06-10T23:00:00+02:00'); // Wednesday 23:00 Berlin
    const ids = snoozePresets(now, 'Europe/Berlin', PREFS).map((p) => p.id);
    expect(ids).not.toContain('tonight');
    expect(ids).not.toContain('later_today');
    expect(ids).toEqual(['tomorrow', 'this_weekend', 'next_week']);
  });

  it('includes tonight and later_today earlier in the day', () => {
    const now = Date.parse('2026-06-10T09:10:00+02:00');
    expect(iso(snoozePresets(now, 'Europe/Berlin', PREFS))).toEqual({
      later_today: '2026-06-10T11:00:00.000Z', // 13:00 local (12:10 rounded up)
      tonight: '2026-06-10T16:00:00.000Z',
      tomorrow: '2026-06-11T06:00:00.000Z',
      this_weekend: '2026-06-13T06:00:00.000Z',
      next_week: '2026-06-15T06:00:00.000Z',
    });
  });

  it('handles a nonexistent morning hour on the DST day', () => {
    const now = Date.parse('2026-03-07T12:00:00-05:00');
    const presets = snoozePresets(now, 'America/New_York', { ...PREFS, morningHour: 2 });
    const tomorrow = presets.find((p) => p.id === 'tomorrow')!;
    expect(tomorrow.atIso).toBe('2026-03-08T07:00:00.000Z'); // 03:00 EDT
    expect(tomorrow.local.hour).toBe(3);
  });

  it('crosses month and year boundaries in a zone without DST', () => {
    const now = Date.parse('2026-12-31T22:00:00+09:00'); // Thursday in Tokyo
    expect(iso(snoozePresets(now, 'Asia/Tokyo', PREFS))).toEqual({
      tomorrow: '2026-12-31T23:00:00.000Z', // 2027-01-01 08:00 JST
      this_weekend: '2027-01-01T23:00:00.000Z', // Saturday 2027-01-02
      next_week: '2027-01-03T23:00:00.000Z', // Monday 2027-01-04
    });
  });

  it('Lord Howe: presets land on the half-hour-shifted offset correctly', () => {
    const now = Date.parse('2026-10-03T20:00:00+10:30'); // Saturday evening, DST starts overnight
    const tomorrow = snoozePresets(now, 'Australia/Lord_Howe', PREFS).find(
      (p) => p.id === 'tomorrow',
    )!;
    expect(tomorrow.atIso).toBe('2026-10-03T21:00:00.000Z'); // 08:00 +11:00
    expect(zonedParts(tomorrow.at, 'Australia/Lord_Howe')).toMatchObject({ hour: 8, minute: 0 });
  });

  it('on the weekend day after the morning hour, this_weekend is the next one; next_week skips today', () => {
    const now = Date.parse('2026-06-13T10:00:00Z'); // Saturday 10:00 UTC
    const r = iso(snoozePresets(now, 'UTC', PREFS));
    expect(r.this_weekend).toBe('2026-06-20T08:00:00.000Z');
    const monday = Date.parse('2026-06-15T06:00:00Z');
    expect(iso(snoozePresets(monday, 'UTC', PREFS)).next_week).toBe('2026-06-22T08:00:00.000Z');
  });

  it('every preset is in the future and sorted', () => {
    for (let h = 0; h < 24; h += 1) {
      const now = Date.parse(`2026-11-01T${String(h).padStart(2, '0')}:17:00Z`);
      const presets = snoozePresets(now, 'America/New_York', PREFS);
      for (const p of presets) expect(p.at).toBeGreaterThan(now);
      expect([...presets].sort((a, b) => a.at - b.at)).toEqual(presets);
    }
  });

  it('rejects an invalid timezone with a typed error', () => {
    expect(() => snoozePresets(0, 'Not/AZone', PREFS)).toThrow(InvalidTimeZoneError);
  });
});

describe('custom time validation', () => {
  const now = Date.parse('2026-06-10T10:00:00Z');

  it('validates instants', () => {
    expect(validateCustomTime('2026-06-10T12:00:00Z', now)).toEqual({
      ok: true,
      at: Date.parse('2026-06-10T12:00:00Z'),
    });
    expect(validateCustomTime(now - 1, now)).toEqual({ ok: false, reason: 'in_past' });
    expect(validateCustomTime(now + 10_000, now)).toEqual({ ok: false, reason: 'too_soon' });
    expect(validateCustomTime(now + 20 * 365 * 86_400_000, now)).toEqual({
      ok: false,
      reason: 'too_far',
    });
    expect(validateCustomTime('tomorrow', now)).toEqual({ ok: false, reason: 'invalid' });
    expect(validateCustomTime(Number.NaN, now)).toEqual({ ok: false, reason: 'invalid' });
    expect(validateCustomTime('2026-06-10T12:00:00', now)).toEqual({
      ok: false,
      reason: 'invalid',
    });
  });

  it('resolves local picks and reports DST adjustments', () => {
    expect(resolveCustomLocalTime('2026-03-29T02:30', 'Europe/Berlin')).toEqual({
      ok: true,
      at: Date.parse('2026-03-29T01:30:00Z'),
      adjustment: 'gap_shifted',
    });
    expect(resolveCustomLocalTime('2026-03-29T02:30', 'Europe/Berlin', 'reject')).toEqual({
      ok: false,
      reason: 'nonexistent',
    });
    expect(resolveCustomLocalTime('2026-04-05T01:45', 'Australia/Lord_Howe', 'reject')).toEqual({
      ok: false,
      reason: 'ambiguous',
    });
    expect(resolveCustomLocalTime('2026-02-30T10:00', 'UTC')).toEqual({
      ok: false,
      reason: 'invalid',
    });
    expect(resolveCustomLocalTime('2026-02-03T24:00', 'UTC')).toEqual({
      ok: false,
      reason: 'invalid',
    });
  });
});

describe('missed-wake policy', () => {
  it('wakes every overdue snooze immediately, in original wake order', () => {
    const now = 1_000_000;
    const plan = planMissedWakes(
      [
        { id: 'late', wakeAt: 900_000, createdAt: 5 },
        { id: 'future', wakeAt: 2_000_000, createdAt: 1 },
        { id: 'earliest', wakeAt: 100_000, createdAt: 9 },
        { id: 'tie-b', wakeAt: 500_000, createdAt: 7 },
        { id: 'tie-a', wakeAt: 500_000, createdAt: 3 },
        { id: 'exactly-now', wakeAt: now, createdAt: 1 },
        { id: 'broken', wakeAt: Number.NaN, createdAt: 1 },
      ],
      now,
    );
    expect(plan.wakeNow.map((s) => s.id)).toEqual([
      'broken',
      'earliest',
      'tie-a',
      'tie-b',
      'late',
      'exactly-now',
    ]);
    expect(plan.pending.map((s) => s.id)).toEqual(['future']);
  });
});

describe('overdue scheduled-send policy', () => {
  const sendAt = Date.parse('2026-06-10T09:00:00Z');

  it('waits, sends within grace, and holds beyond grace', () => {
    expect(decideScheduledSend(sendAt, sendAt - 5_000)).toEqual({ action: 'wait', dueInMs: 5_000 });
    expect(decideScheduledSend(sendAt, sendAt)).toEqual({ action: 'send', overdueMs: 0 });
    expect(decideScheduledSend(sendAt, sendAt + 15 * 60_000)).toEqual({
      action: 'send',
      overdueMs: 15 * 60_000,
    });
    expect(decideScheduledSend(sendAt, sendAt + 15 * 60_000 + 1)).toEqual({
      action: 'hold_for_confirmation',
      overdueMs: 15 * 60_000 + 1,
    });
    expect(decideScheduledSend(sendAt, sendAt + 3_600_000, { graceMs: 2 * 3_600_000 }).action).toBe(
      'send',
    );
    expect(decideScheduledSend(Number.NaN, sendAt).action).toBe('hold_for_confirmation');
  });
});
