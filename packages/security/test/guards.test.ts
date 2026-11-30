import { describe, expect, it } from 'vitest';
import {
  buildClearedSessionCookie,
  buildSessionCookie,
  checkHost,
  checkOrigin,
  decideForwarded,
  readSessionCookie,
  resolveOriginPolicy,
} from '../src';

const loopback = resolveOriginPolicy({ port: 48123 });
const hosted = resolveOriginPolicy({ port: 48123, canonicalOrigin: 'https://mail.example.com' });

describe('Host allowlist', () => {
  const accepted = ['127.0.0.1:48123', 'localhost:48123', 'LOCALHOST:48123', 'LocalHost:48123'];
  const rejected: Array<string | string[] | undefined> = [
    undefined,
    '',
    '127.0.0.1',
    'localhost',
    '127.0.0.1:48124',
    '127.0.0.1:048123',
    'localhost.:48123',
    'localhost..:48123',
    '127.0.0.1.:48123',
    'user@127.0.0.1:48123',
    'user:pass@localhost:48123',
    '[::1]:48123',
    '[::ffff:127.0.0.1]:48123',
    '[0:0:0:0:0:0:0:1]:48123',
    '127.1:48123',
    '127.0.1:48123',
    '0x7f.0.0.1:48123',
    '0177.0.0.1:48123',
    '2130706433:48123',
    '0.0.0.0:48123',
    '127.0.0.2:48123',
    'attacker.example.com:48123',
    'localhost.example.com:48123',
    '127.0.0.1.nip.io:48123',
    'localhost:48123.example.com',
    '127.0.0.1:48123 ',
    ' 127.0.0.1:48123',
    '127.0.0.1:48123,evil.test',
    '127.0.0.1:48123/path',
    '127.0.0.1:48123#',
    'localhost\t:48123',
    'locaլhost:48123',
    ['127.0.0.1:48123', '127.0.0.1:48123'],
    'mail.example.com',
  ];

  it.each(accepted)('accepts %s', (h) => {
    expect(checkHost(h, loopback)).toEqual({ ok: true });
  });

  it.each(rejected.map((r) => [r]))('rejects %j', (h) => {
    expect(checkHost(h, loopback).ok).toBe(false);
  });

  it('accepts the canonical origin host when configured', () => {
    expect(checkHost('mail.example.com', hosted).ok).toBe(true);
    expect(checkHost('MAIL.EXAMPLE.COM', hosted).ok).toBe(true);
    expect(checkHost('mail.example.com:443', hosted).ok).toBe(true);
    expect(checkHost('mail.example.com.', hosted).ok).toBe(false);
    expect(checkHost('mail.example.com:8443', hosted).ok).toBe(false);
    expect(checkHost('evil.mail.example.com', hosted).ok).toBe(false);
  });

  it('handles port 80 where browsers omit the port', () => {
    const p80 = resolveOriginPolicy({ port: 80 });
    expect(checkHost('127.0.0.1', p80).ok).toBe(true);
    expect(checkHost('127.0.0.1:80', p80).ok).toBe(true);
  });

  it('refuses malformed canonical origins', () => {
    for (const bad of [
      'ftp://mail.example.com',
      'https://user@mail.example.com',
      'https://mail.example.com/app',
      'https://mail.example.com?x=1',
      'https://mail.example.com.',
      'not a url',
    ]) {
      expect(() => resolveOriginPolicy({ port: 1, canonicalOrigin: bad })).toThrow();
    }
    expect(() => resolveOriginPolicy({ port: 0 })).toThrow();
  });
});

describe('Origin validation', () => {
  const good = 'http://127.0.0.1:48123';
  const stateChanging = ['POST', 'PUT', 'PATCH', 'DELETE', 'OPTIONS'];

  it.each(stateChanging)('%s requires an exact allowed Origin', (method) => {
    expect(checkOrigin({ method, origin: good }, loopback)).toEqual({ ok: true });
    expect(checkOrigin({ method, origin: 'http://localhost:48123' }, loopback).ok).toBe(true);
    for (const origin of [
      undefined,
      null,
      '',
      'null',
      'http://127.0.0.1:48124',
      'http://127.0.0.1',
      'https://127.0.0.1:48123',
      'http://127.0.0.1:48123/',
      'HTTP://127.0.0.1:48123',
      'http://LOCALHOST:48123',
      'http://localhost.:48123',
      'http://evil.test',
      'http://127.0.0.1:48123.evil.test',
      'http://[::1]:48123',
    ]) {
      expect(checkOrigin({ method, origin }, loopback).ok, `${method} ${origin}`).toBe(false);
    }
  });

  it('rejects state-changing requests that a browser marks cross-site or same-site', () => {
    expect(
      checkOrigin({ method: 'POST', origin: good, secFetchSite: 'same-origin' }, loopback).ok,
    ).toBe(true);
    expect(
      checkOrigin({ method: 'POST', origin: good, secFetchSite: 'same-site' }, loopback).ok,
    ).toBe(false);
    expect(
      checkOrigin({ method: 'POST', origin: good, secFetchSite: 'cross-site' }, loopback).ok,
    ).toBe(false);
    expect(checkOrigin({ method: 'POST', origin: good, secFetchSite: 'none' }, loopback).ok).toBe(
      false,
    );
  });

  it('allows same-origin GET navigation without Origin and rejects cross-origin GETs', () => {
    expect(checkOrigin({ method: 'GET', origin: undefined }, loopback).ok).toBe(true);
    expect(
      checkOrigin({ method: 'GET', origin: undefined, secFetchSite: 'none' }, loopback).ok,
    ).toBe(true);
    expect(
      checkOrigin({ method: 'GET', origin: undefined, secFetchSite: 'same-origin' }, loopback).ok,
    ).toBe(true);
    expect(checkOrigin({ method: 'HEAD', origin: good }, loopback).ok).toBe(true);
    expect(checkOrigin({ method: 'GET', origin: 'http://evil.test' }, loopback).ok).toBe(false);
    expect(checkOrigin({ method: 'GET', origin: 'null' }, loopback).ok).toBe(false);
    expect(
      checkOrigin({ method: 'GET', origin: undefined, secFetchSite: 'cross-site' }, loopback).ok,
    ).toBe(false);
    expect(
      checkOrigin({ method: 'GET', origin: undefined, secFetchSite: 'same-site' }, loopback).ok,
    ).toBe(false);
    expect(checkOrigin({ method: 'GET', origin: [good, good] }, loopback).ok).toBe(false);
  });

  it('accepts the canonical HTTPS origin when configured', () => {
    expect(checkOrigin({ method: 'POST', origin: 'https://mail.example.com' }, hosted).ok).toBe(
      true,
    );
    expect(checkOrigin({ method: 'POST', origin: 'http://mail.example.com' }, hosted).ok).toBe(
      false,
    );
    expect(hosted.secure).toBe(true);
    expect(loopback.secure).toBe(false);
  });
});

describe('forwarded headers', () => {
  const headers = {
    'x-forwarded-for': '198.51.100.7, 10.0.0.2',
    'x-forwarded-proto': 'https',
    'x-forwarded-host': 'mail.example.com',
  };

  it('are ignored without a trusted proxy', () => {
    expect(decideForwarded({ remoteAddress: '127.0.0.1', headers, trustedProxies: [] })).toEqual({
      trusted: false,
      clientAddress: '127.0.0.1',
      protocol: null,
      host: null,
    });
    expect(
      decideForwarded({ remoteAddress: '192.0.2.9', headers, trustedProxies: ['10.0.0.2'] })
        .trusted,
    ).toBe(false);
  });

  it('are used from a trusted proxy, taking the right-most untrusted hop', () => {
    const d = decideForwarded({
      remoteAddress: '::ffff:10.0.0.1',
      headers,
      trustedProxies: ['10.0.0.1', '10.0.0.2'],
    });
    expect(d).toEqual({
      trusted: true,
      clientAddress: '198.51.100.7',
      protocol: 'https',
      host: 'mail.example.com',
    });
  });

  it('a spoofed left-most entry does not win', () => {
    const d = decideForwarded({
      remoteAddress: '10.0.0.1',
      headers: { 'x-forwarded-for': '127.0.0.1, 203.0.113.5' },
      trustedProxies: ['10.0.0.1'],
    });
    expect(d.clientAddress).toBe('203.0.113.5');
  });
});

describe('session cookie', () => {
  it('loopback: HttpOnly, SameSite=Strict, Path=/, no Secure, plain name', () => {
    expect(buildSessionCookie({ value: 'abc_DEF-123', secure: false })).toBe(
      'shm_session=abc_DEF-123; Path=/; HttpOnly; SameSite=Strict',
    );
  });

  it('HTTPS: __Host- prefix and Secure, no Domain', () => {
    const c = buildSessionCookie({ value: 'abc', secure: true, maxAgeSeconds: 3600 });
    expect(c).toBe(
      '__Host-shm_session=abc; Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age=3600',
    );
    expect(c).not.toMatch(/Domain/i);
  });

  it('rejects injection in the value and clears correctly', () => {
    expect(() => buildSessionCookie({ value: 'a; Domain=evil.test', secure: false })).toThrow();
    expect(buildClearedSessionCookie(true)).toContain('Max-Age=0');
  });

  it('reads the cookie and refuses duplicates', () => {
    expect(readSessionCookie('a=1; shm_session=tok_1; b=2', false)).toBe('tok_1');
    expect(readSessionCookie('shm_session=tok_1; shm_session=tok_2', false)).toBeNull();
    expect(readSessionCookie('__Host-shm_session=tok', true)).toBe('tok');
    expect(readSessionCookie('shm_session=tok', true)).toBeNull();
    expect(readSessionCookie('shm_session=bad value', false)).toBeNull();
    expect(readSessionCookie(undefined, false)).toBeNull();
  });
});
