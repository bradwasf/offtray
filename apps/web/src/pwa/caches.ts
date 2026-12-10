import { foreignEntries, isShellCacheName } from '../sw/shell';

/**
 * Called when a session ends (sign-out, revocation, expiry). The service
 * worker only ever stores the app shell, which holds nothing about the owner,
 * but nothing else may survive a session either: every cache that is not a
 * shell cache is deleted, and anything in a shell cache that is not a shell
 * file (an API response, an attachment) is removed. The worker itself stays,
 * so the app still opens without the server and push keeps working.
 */
export async function clearSessionCaches(): Promise<void> {
  if (typeof caches === 'undefined') return;
  try {
    for (const name of await caches.keys()) {
      if (!isShellCacheName(name)) {
        await caches.delete(name);
        continue;
      }
      const cache = await caches.open(name);
      const urls = (await cache.keys()).map((r) => r.url);
      for (const url of foreignEntries(urls, location.origin)) await cache.delete(url);
    }
  } catch {
    // Cache Storage can be unavailable (private browsing); there is nothing in it then.
  }
}
