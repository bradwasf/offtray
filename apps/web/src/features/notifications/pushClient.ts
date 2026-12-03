/**
 * The browser side of Web Push for this page: the service worker's
 * `PushManager` (the worker itself, with its `push` and `notificationclick`
 * handlers, is registered elsewhere; this code only waits for it).
 *
 * Only `endpoint` and the two keys of a subscription ever leave the browser,
 * and only to this server.
 */
import type { PushSubscribeRequest } from '@offtray/contracts';

/** How long to wait for the service worker before giving up. */
export const SERVICE_WORKER_TIMEOUT_MS = 10_000;

export class PushSetupError extends Error {
  constructor(
    readonly reason: 'denied' | 'dismissed' | 'no-worker' | 'subscribe-failed',
    message: string,
  ) {
    super(message);
    this.name = 'PushSetupError';
  }
}

/** base64url (padding optional) to bytes; `null` if it is not base64url. */
export function urlBase64ToUint8Array(value: string): Uint8Array<ArrayBuffer> | null {
  if (!/^[A-Za-z0-9_-]*={0,2}$/.test(value)) return null;
  const b64 = value.replace(/=+$/, '').replace(/-/g, '+').replace(/_/g, '/');
  if (b64.length % 4 === 1) return null;
  const padded = b64 + '='.repeat((4 - (b64.length % 4)) % 4);
  let raw: string;
  try {
    raw = atob(padded);
  } catch {
    return null;
  }
  const out = new Uint8Array(new ArrayBuffer(raw.length));
  for (let i = 0; i < raw.length; i += 1) out[i] = raw.charCodeAt(i);
  return out;
}

/** bytes to base64url without padding. */
export function uint8ArrayToUrlBase64(bytes: Uint8Array): string {
  let raw = '';
  for (const b of bytes) raw += String.fromCharCode(b);
  return btoa(raw).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** The active service worker registration, or an error after `timeoutMs`. */
export async function readyRegistration(
  timeoutMs = SERVICE_WORKER_TIMEOUT_MS,
): Promise<ServiceWorkerRegistration> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(
      () =>
        reject(
          new PushSetupError(
            'no-worker',
            'This page’s background worker isn’t running. Reload the page and try again.',
          ),
        ),
      timeoutMs,
    );
  });
  try {
    return await Promise.race([navigator.serviceWorker.ready, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

/** This browser's current subscription, if any (no waiting, no prompts). */
export async function currentSubscription(timeoutMs = 3_000): Promise<PushSubscription | null> {
  try {
    const reg = await readyRegistration(timeoutMs);
    return await reg.pushManager.getSubscription();
  } catch {
    return null;
  }
}

/**
 * Asks for notification permission. Call it first thing in a click handler,
 * before any `await`: browsers only show the prompt for a user gesture.
 */
export function requestPermission(): Promise<NotificationPermission> {
  return Notification.requestPermission();
}

function sameKey(sub: PushSubscription, key: Uint8Array): boolean {
  const current = sub.options?.applicationServerKey;
  if (!current) return false;
  const a = new Uint8Array(current);
  return a.length === key.length && a.every((b, i) => b === key[i]);
}

/**
 * Subscribes this browser for `vapidPublicKey` (replacing a subscription made
 * for another key) and returns what the server needs.
 */
export async function subscribe(
  permission: Promise<NotificationPermission>,
  vapidPublicKey: string,
): Promise<PushSubscribeRequest> {
  const granted = await permission;
  if (granted === 'denied') {
    throw new PushSetupError(
      'denied',
      'Notifications are blocked for this site. Allow them in your browser’s site settings, then try again.',
    );
  }
  if (granted !== 'granted') {
    throw new PushSetupError('dismissed', 'Notifications weren’t allowed.');
  }
  const key = urlBase64ToUint8Array(vapidPublicKey);
  if (!key) throw new PushSetupError('subscribe-failed', 'The server’s push key is not valid.');
  const reg = await readyRegistration();
  let sub = await reg.pushManager.getSubscription();
  if (sub && !sameKey(sub, key)) {
    await sub.unsubscribe();
    sub = null;
  }
  try {
    sub ??= await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
  } catch {
    throw new PushSetupError(
      'subscribe-failed',
      'The browser couldn’t subscribe to its push service. Try again later.',
    );
  }
  const json = sub.toJSON();
  const p256dh = json.keys?.p256dh;
  const auth = json.keys?.auth;
  if (!json.endpoint || !p256dh || !auth) {
    throw new PushSetupError(
      'subscribe-failed',
      'The browser returned an incomplete subscription.',
    );
  }
  return { endpoint: json.endpoint, keys: { p256dh, auth } };
}

/** Removes this browser's subscription (best effort). */
export async function unsubscribe(): Promise<void> {
  const sub = await currentSubscription();
  await sub?.unsubscribe().catch(() => false);
}
