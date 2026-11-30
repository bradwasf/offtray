import { describe, expect, it } from 'vitest';
import {
  cleanCodeInput,
  codeGroups,
  codeLooksComplete,
  defaultDeviceName,
  formatCountdown,
  normalizeCode,
} from '../src/lib/codes';
import { describeAuthError } from '../src/features/setup/shared';
import { ApiRequestError } from '../src/api/client';

describe('code fields', () => {
  it('normalizes what the owner typed before it is sent', () => {
    expect(normalizeCode(' k7qf-2m9x td4p ')).toBe('K7QF2M9XTD4P');
    expect(normalizeCode('K7QF–2M9X—TD4P')).toBe('K7QF2M9XTD4P');
    expect(normalizeCode('r7kd2_m4qxt')).toBe('R7KD2M4QXT');
  });

  it('cleans input while typing without inventing characters', () => {
    expect(cleanCodeInput('k7qf--2m9x  td4p!')).toBe('K7QF-2M9X-TD4P');
    expect(cleanCodeInput('<script>')).toBe('SCRIPT');
    expect(cleanCodeInput('a'.repeat(100))).toHaveLength(64);
  });

  it('enables submit at the contract’s minimum length', () => {
    expect(codeLooksComplete('K7QF-2M9')).toBe(false);
    expect(codeLooksComplete('K7QF-2M9X')).toBe(true);
  });

  it('groups codes for large display', () => {
    expect(codeGroups('K7QF-2M9X-TD4P')).toEqual(['K7QF', '2M9X', 'TD4P']);
    expect(codeGroups('K7QF2M9XTD4P')).toEqual(['K7QF', '2M9X', 'TD4P']);
    expect(codeGroups('R7KD2 M4QXT')).toEqual(['R7KD2', 'M4QXT']);
  });

  it('formats countdowns', () => {
    expect(formatCountdown(245)).toBe('4:05');
    expect(formatCountdown(0.2)).toBe('0:01');
    expect(formatCountdown(-3)).toBe('0:00');
  });
});

describe('auth errors', () => {
  const err = (code: ConstructorParameters<typeof ApiRequestError>[0]['code'], extra = {}) =>
    new ApiRequestError({ status: 400, code, message: 'server text', ...extra });

  it('turns rate limits into a lockout deadline', () => {
    const f = describeAuthError(err('rate_limited', { retryAfterSeconds: 30 }), 'pairing', 1000);
    expect(f.lockedUntil).toBe(31_000);
    expect(describeAuthError(err('rate_limited'), 'pairing', 0).lockedUntil).toBe(60_000);
  });

  it('never repeats the code and explains per kind', () => {
    expect(describeAuthError(err('unauthenticated'), 'setup').message).toMatch(/terminal/);
    expect(describeAuthError(err('forbidden'), 'pairing').message).toMatch(/expired/);
    expect(describeAuthError(err('not_found'), 'recovery').message).toMatch(/already used/);
    expect(describeAuthError(err('conflict'), 'setup')).toMatchObject({ alreadyClaimed: true });
    expect(describeAuthError(err('network'), 'pairing').message).toMatch(/Can’t reach/);
  });
});

describe('device name', () => {
  const mac =
    'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15';
  it('is a generic browser-and-platform label', () => {
    expect(defaultDeviceName({ userAgent: mac })).toBe('Safari on Mac');
    expect(defaultDeviceName({ userAgent: mac, maxTouchPoints: 5 })).toBe('Safari on iPad');
    expect(
      defaultDeviceName({
        userAgent: 'Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0',
      }),
    ).toBe('Firefox on Linux');
    expect(
      defaultDeviceName({
        userAgent:
          'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0',
      }),
    ).toBe('Edge on Windows');
    expect(
      defaultDeviceName({
        userAgent: 'x',
        uaData: { platform: 'Android', brands: [{ brand: 'Google Chrome' }] },
      }),
    ).toBe('Chrome on Android');
    expect(defaultDeviceName({ userAgent: 'curl/8' })).toBe('Web browser');
    expect(defaultDeviceName({ userAgent: '', shell: true })).toBe('Desktop app on Mac');
  });

  it('never includes anything beyond the fixed vocabulary', () => {
    const name = defaultDeviceName({
      userAgent: 'Mozilla/5.0 (Macintosh) Hostname-alexs-macbook Version/1 Safari/1',
    });
    expect(name).toBe('Safari on Mac');
  });
});
