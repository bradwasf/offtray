import { describe, expect, it } from 'vitest';
import {
  checkNewOrigin,
  checkOrigin,
  checkRelyingPartyId,
  MAX_ORIGINS,
  suggestRelyingPartyId,
} from '../src/lib/origins';

describe('host origins', () => {
  it('accepts exact https origins and canonicalizes them', () => {
    expect(checkOrigin('https://mail.example.com')).toEqual({
      ok: true,
      origin: 'https://mail.example.com',
    });
    expect(checkOrigin('  HTTPS://Mail.Example.com/ ')).toEqual({
      ok: true,
      origin: 'https://mail.example.com',
    });
    expect(checkOrigin('https://offtray.tailnet-name.ts.net:8443')).toEqual({
      ok: true,
      origin: 'https://offtray.tailnet-name.ts.net:8443',
    });
    // The default port is dropped, as browsers send it.
    expect(checkOrigin('https://mail.example.com:443')).toMatchObject({
      origin: 'https://mail.example.com',
    });
  });

  it('rejects everything else with a reason', () => {
    const reason = (s: string) => {
      const r = checkOrigin(s);
      return r.ok ? null : r.error;
    };
    expect(reason('http://mail.example.com')).toMatch(/Only https:\/\//);
    expect(reason('mail.example.com')).toMatch(/Include https:\/\//);
    expect(reason('ftp://mail.example.com')).toMatch(/Only https:\/\//);
    expect(reason('https://mail.example.com/app')).toMatch(/without a path/);
    expect(reason('https://mail.example.com/?x=1')).toMatch(/without a path/);
    expect(reason('https://mail.example.com/#x')).toMatch(/without a path/);
    expect(reason('https://u:p@mail.example.com')).toMatch(/user names/);
    expect(reason('https://localhost')).toMatch(/always allowed/);
    expect(reason('https://127.0.0.1')).toMatch(/always allowed/);
    expect(reason('https://mailserver')).toMatch(/full host name/);
    expect(reason('')).toMatch(/Enter an address/);
    expect(reason('https://')).toMatch(/valid web address/);
  });

  it('refuses duplicates and more than the limit', () => {
    expect(checkNewOrigin('https://a.example.com/', ['https://a.example.com'])).toMatchObject({
      ok: false,
    });
    const full = Array.from({ length: MAX_ORIGINS }, (_, i) => `https://h${i}.example.com`);
    expect(checkNewOrigin('https://new.example.com', full)).toMatchObject({ ok: false });
  });
});

describe('relying-party ID', () => {
  it('must equal or be a parent domain of every origin', () => {
    const origins = ['https://mail.example.com', 'https://m.example.com'];
    expect(checkRelyingPartyId('example.com', origins)).toEqual({ ok: true });
    expect(checkRelyingPartyId('mail.example.com', ['https://mail.example.com'])).toEqual({
      ok: true,
    });
    expect(checkRelyingPartyId('mail.example.com', origins)).toMatchObject({ ok: false });
    // A suffix that is not on a label boundary does not count.
    expect(checkRelyingPartyId('ample.com', ['https://mail.example.com'])).toMatchObject({
      ok: false,
    });
  });

  it('must be a bare domain name', () => {
    for (const bad of [
      'https://example.com',
      'example.com:443',
      '127.0.0.1',
      'localhost',
      '-x.com',
      '',
    ])
      expect(checkRelyingPartyId(bad, []), bad).toMatchObject({ ok: false });
  });

  it('suggests the host, or a shared parent domain', () => {
    expect(suggestRelyingPartyId([])).toBeNull();
    expect(suggestRelyingPartyId(['https://mail.example.com'])).toBe('mail.example.com');
    expect(
      suggestRelyingPartyId(['https://a.mail.example.com', 'https://b.mail.example.com']),
    ).toBe('mail.example.com');
    expect(
      suggestRelyingPartyId(['https://mail.example.com', 'https://mail.example.org']),
    ).toBeNull();
  });
});
