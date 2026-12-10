/**
 * The service worker's rules for which requests it answers and what it may
 * keep. Pure, so they are unit-tested; `sw.ts` only wires them to events.
 *
 * Only the app shell is ever stored: `index.html` (as `/`), the web app
 * manifest and the content-hashed build assets under `/assets/`, all fetched
 * once at install time from the list the build baked into the worker. API
 * responses (`/api/*`, `/healthz`), attachments, message bodies and anything
 * else that depends on who is signed in are never answered from or written
 * to a cache.
 */

export const CACHE_PREFIX = 'offtray-shell-';

/** The cache of one build of the shell. */
export function shellCacheName(buildId: string): string {
  return `${CACHE_PREFIX}${buildId}`;
}

export function isShellCacheName(name: string): boolean {
  return name.startsWith(CACHE_PREFIX);
}

/** The key the app shell document is stored under. */
export const SHELL_DOCUMENT = '/';

const ASSET = /^\/assets\/[A-Za-z0-9][A-Za-z0-9._-]*$/;

/** Paths that may ever be stored: the shell document, the manifest and hashed assets. */
export function isShellPath(path: string): boolean {
  return path === SHELL_DOCUMENT || path === '/manifest.webmanifest' || ASSET.test(path);
}

/** Never answered by the worker, never stored: everything the server answers per session. */
export function isApiPath(path: string): boolean {
  return path === '/api' || path.startsWith('/api/') || path === '/healthz';
}

export type Route = 'navigation' | 'asset' | 'pass';

export interface RequestLike {
  method: string;
  url: string;
  mode: string;
}

/**
 * How the worker treats a request:
 * - `navigation`: the network first; the cached shell only when the server
 *   can't be reached (the offline shell).
 * - `asset`: a precached build asset, from the cache.
 * - `pass`: not touched at all (the browser's own fetch, no cache).
 */
export function routeFor(req: RequestLike, origin: string, precached: ReadonlySet<string>): Route {
  if (req.method !== 'GET') return 'pass';
  let url: URL;
  try {
    url = new URL(req.url);
  } catch {
    return 'pass';
  }
  if (url.origin !== origin) return 'pass';
  if (isApiPath(url.pathname)) return 'pass';
  if (req.mode === 'navigate') return 'navigation';
  if (precached.has(url.pathname) && url.search === '') return 'asset';
  return 'pass';
}

/** The `/assets/` files a shell document loads (scripts, styles, preloads). */
export function referencedAssets(html: string): string[] {
  const out = new Set<string>();
  for (const m of html.matchAll(/\b(?:src|href)="(\/assets\/[^"?#]+)"/g)) {
    if (m[1]) out.add(m[1]);
  }
  return [...out];
}

/**
 * Whether a precache list is safe to install: shell paths only, and the
 * shell document's own assets all in it (a document from a different build
 * than the worker would otherwise be kept with missing assets).
 */
export function shellIsConsistent(precache: readonly string[], html: string): boolean {
  const set = new Set(precache);
  return (
    precache.every(isShellPath) &&
    set.has(SHELL_DOCUMENT) &&
    referencedAssets(html).every((a) => set.has(a))
  );
}

/** Entries of a cache that must go: anything that is not a shell path of this origin. */
export function foreignEntries(urls: readonly string[], origin: string): string[] {
  return urls.filter((u) => {
    try {
      const url = new URL(u);
      return url.origin !== origin || !isShellPath(url.pathname) || url.search !== '';
    } catch {
      return true;
    }
  });
}
