import { describe, expect, it } from 'vitest';
import {
  foreignEntries,
  isApiPath,
  isShellCacheName,
  isShellPath,
  referencedAssets,
  routeFor,
  shellCacheName,
  shellIsConsistent,
} from '../src/sw/shell';

const ORIGIN = 'https://mail.example.test';
const PRECACHE = new Set(['/', '/manifest.webmanifest', '/assets/index-abc123.js']);
const get = (path: string, mode = 'cors') => ({ method: 'GET', url: `${ORIGIN}${path}`, mode });

describe('service worker routing', () => {
  it('never touches API requests, whatever their kind', () => {
    for (const path of [
      '/api/v1/conversations',
      '/api/v1/messages/m1/body',
      '/api/v1/messages/m1/attachments/a1',
      '/api/v1/messages/m1/attachments/a1?inline=true',
      '/api/v1/events',
      '/api/v1/meta',
      '/api',
      '/healthz',
    ]) {
      expect(routeFor(get(path), ORIGIN, PRECACHE), path).toBe('pass');
      expect(routeFor(get(path, 'navigate'), ORIGIN, PRECACHE), path).toBe('pass');
    }
  });

  it('answers navigations (offline shell) and precached assets only', () => {
    expect(routeFor(get('/', 'navigate'), ORIGIN, PRECACHE)).toBe('navigation');
    expect(routeFor(get('/inbox?x=1', 'navigate'), ORIGIN, PRECACHE)).toBe('navigation');
    expect(routeFor(get('/assets/index-abc123.js'), ORIGIN, PRECACHE)).toBe('asset');
    expect(routeFor(get('/assets/other-999.js'), ORIGIN, PRECACHE)).toBe('pass');
    expect(routeFor(get('/assets/index-abc123.js?v=2'), ORIGIN, PRECACHE)).toBe('pass');
    expect(routeFor(get('/icons/icon-192.png'), ORIGIN, PRECACHE)).toBe('pass');
  });

  it('leaves other methods and other origins alone', () => {
    expect(
      routeFor({ method: 'POST', url: `${ORIGIN}/`, mode: 'navigate' }, ORIGIN, PRECACHE),
    ).toBe('pass');
    expect(
      routeFor(
        { method: 'GET', url: 'https://images.example.com/a.png', mode: 'no-cors' },
        ORIGIN,
        PRECACHE,
      ),
    ).toBe('pass');
    expect(routeFor({ method: 'GET', url: 'not a url', mode: 'cors' }, ORIGIN, PRECACHE)).toBe(
      'pass',
    );
  });

  it('shell paths are the document, the manifest and hashed assets only', () => {
    expect(isShellPath('/')).toBe(true);
    expect(isShellPath('/manifest.webmanifest')).toBe(true);
    expect(isShellPath('/assets/vendor-react-3TXWmzc3.js')).toBe(true);
    for (const p of [
      '/index.html',
      '/api/v1/meta',
      '/assets/',
      '/assets/../x',
      '/assets/a/b.js',
      '/sw.js',
    ])
      expect(isShellPath(p), p).toBe(false);
    expect(isApiPath('/api/v1/x')).toBe(true);
    expect(isApiPath('/apiary')).toBe(false);
  });

  it('a shell document must belong to the worker that keeps it', () => {
    const html =
      '<script type="module" src="/assets/index-abc123.js"></script><link rel="stylesheet" href="/assets/index-def.css">';
    expect(referencedAssets(html)).toEqual(['/assets/index-abc123.js', '/assets/index-def.css']);
    expect(shellIsConsistent([...PRECACHE], html)).toBe(false);
    expect(shellIsConsistent([...PRECACHE, '/assets/index-def.css'], html)).toBe(true);
    expect(shellIsConsistent(['/', '/api/v1/meta'], '')).toBe(false);
    expect(shellIsConsistent(['/assets/index-abc123.js'], '')).toBe(false);
  });

  it('cache names and what must go from a cache', () => {
    expect(shellCacheName('0123456789abcdef')).toBe('offtray-shell-0123456789abcdef');
    expect(isShellCacheName('offtray-shell-x')).toBe(true);
    expect(isShellCacheName('other')).toBe(false);
    expect(
      foreignEntries(
        [
          `${ORIGIN}/`,
          `${ORIGIN}/assets/a-1.js`,
          `${ORIGIN}/api/v1/accounts`,
          `${ORIGIN}/assets/a-1.js?x=1`,
          'https://other.example/',
          'garbage',
        ],
        ORIGIN,
      ),
    ).toEqual([
      `${ORIGIN}/api/v1/accounts`,
      `${ORIGIN}/assets/a-1.js?x=1`,
      'https://other.example/',
      'garbage',
    ]);
  });
});
