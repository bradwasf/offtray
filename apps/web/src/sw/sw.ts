/// <reference lib="webworker" />
/**
 * The service worker (built to `/sw.js` by `vite.config.ts`, classic script,
 * scope `/`). It does three things and nothing else:
 *
 * 1. Keeps the app shell (see `shell.ts`) so the app opens when the server
 *    can't be reached. API requests, attachments and message bodies are never
 *    cached; they always go to the network, untouched by the worker.
 * 2. Shows Web Push notifications with generic text only (see `push.ts`).
 * 3. Focuses or opens the app when a notification is clicked.
 *
 * Updates: a new worker installs its own shell next to the old one and waits.
 * The page offers "Reload" and then asks it to take over (`skip-waiting`);
 * the old shell is deleted when the new worker activates.
 */
import { noticeFor } from './push';
import {
  foreignEntries,
  isShellCacheName,
  routeFor,
  SHELL_DOCUMENT,
  shellCacheName,
  shellIsConsistent,
} from './shell';

declare const __PRECACHE__: string[];
declare const __BUILD_ID__: string;
declare const __APP_NAME__: string;

const sw = self as unknown as ServiceWorkerGlobalScope;
const CACHE = shellCacheName(__BUILD_ID__);
const PRECACHE = new Set(__PRECACHE__);
/** How long a navigation waits for the server before the offline shell is shown. */
const NAVIGATION_TIMEOUT_MS = 6000;
const ICON = '/icons/icon-192.png';

async function fetchShellFile(path: string): Promise<Response> {
  const res = await fetch(new Request(path, { cache: 'reload', credentials: 'same-origin' }));
  if (!res.ok || res.type !== 'basic' || res.redirected) throw new Error('shell file unavailable');
  return res;
}

async function precache(): Promise<void> {
  const cache = await caches.open(CACHE);
  try {
    const shell = await fetchShellFile(SHELL_DOCUMENT);
    const html = await shell.clone().text();
    // A shell document from another build than this worker is never kept.
    if (!shellIsConsistent([...PRECACHE], html)) throw new Error('shell and worker differ');
    const rest = [...PRECACHE].filter((p) => p !== SHELL_DOCUMENT);
    const responses = await Promise.all(
      rest.map(async (p) => [p, await fetchShellFile(p)] as const),
    );
    await cache.put(SHELL_DOCUMENT, shell);
    await Promise.all(responses.map(([p, r]) => cache.put(p, r)));
  } catch (e) {
    await caches.delete(CACHE);
    throw e;
  }
}

async function activate(): Promise<void> {
  for (const name of await caches.keys()) {
    if (isShellCacheName(name) && name !== CACHE) await caches.delete(name);
  }
  // Defence in depth: nothing but shell files ever stays in the shell cache.
  const cache = await caches.open(CACHE);
  const keys = await cache.keys();
  for (const url of foreignEntries(
    keys.map((k) => k.url),
    sw.location.origin,
  ))
    await cache.delete(url);
  await sw.clients.claim();
}

async function navigation(request: Request): Promise<Response> {
  // A navigation request can't be re-created with an abort signal, so a slow
  // server loses a race instead; the request itself is left to finish.
  const network = fetch(request);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), NAVIGATION_TIMEOUT_MS);
  });
  const first = await Promise.race([network.catch(() => null), timeout]);
  clearTimeout(timer);
  if (first) return first;
  const cached = await caches.match(SHELL_DOCUMENT, { cacheName: CACHE });
  if (cached) return cached;
  return network.catch(() => Response.error());
}

async function asset(request: Request): Promise<Response> {
  const path = new URL(request.url).pathname;
  const cached = await caches.match(path, { cacheName: CACHE });
  return cached ?? fetch(request);
}

sw.addEventListener('install', (event) => {
  event.waitUntil(precache());
});

sw.addEventListener('activate', (event) => {
  event.waitUntil(activate());
});

sw.addEventListener('fetch', (event) => {
  const route = routeFor(event.request, sw.location.origin, PRECACHE);
  if (route === 'navigation') event.respondWith(navigation(event.request));
  else if (route === 'asset') event.respondWith(asset(event.request));
  // 'pass': not answered; the browser fetches it as if there were no worker.
});

sw.addEventListener('message', (event) => {
  const data: unknown = event.data;
  if (
    typeof data === 'object' &&
    data !== null &&
    (data as { type?: unknown }).type === 'skip-waiting'
  )
    void sw.skipWaiting();
});

function pushText(event: PushEvent): string | null {
  try {
    return event.data ? event.data.text() : null;
  } catch {
    return null;
  }
}

sw.addEventListener('push', (event) => {
  const notice = noticeFor(pushText(event), __APP_NAME__);
  const options: NotificationOptions & { renotify: boolean } = {
    body: notice.body,
    tag: notice.tag,
    renotify: notice.renotify,
    icon: ICON,
  };
  event.waitUntil(sw.registration.showNotification(notice.title, options));
});

sw.addEventListener('notificationclick', (event) => {
  event.notification.close();
  event.waitUntil(
    (async () => {
      const windows = await sw.clients.matchAll({ type: 'window', includeUncontrolled: true });
      const own = windows.find((c) => new URL(c.url).origin === sw.location.origin);
      if (own) {
        await own.focus();
        return;
      }
      await sw.clients.openWindow('/');
    })(),
  );
});
