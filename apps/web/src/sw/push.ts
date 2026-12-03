/**
 * What a Web Push message turns into. Pure, so it is unit-tested and shared
 * by nothing but the service worker.
 *
 * The payload contract (JSON, after the browser has decrypted it):
 * `{"v":1,"kind":"new_mail","count":<positive integer, optional>}` or
 * `{"v":1,"kind":"test"}`. A notification never carries a subject, sender,
 * address or body: the server never sends them and nothing here would show
 * them. Anything else (unknown version or kind, bad JSON, no payload) still
 * shows the generic "New email": iOS revokes push for a site whose push
 * event shows no notification.
 */

/** One notification slot: new notices replace the last one instead of piling up. */
export const NOTIFICATION_TAG = 'offtray-new-mail';

/** Payloads longer than this are not parsed at all. */
export const MAX_PAYLOAD_CHARS = 1024;

/** Counts above this are shown as "999+". */
export const MAX_SHOWN_COUNT = 999;

export interface PushNotice {
  title: string;
  body: string;
  tag: string;
  /** Never alert again for a notice that replaces an earlier one. */
  renotify: false;
}

export type PushPayload = { v: 1; kind: 'new_mail'; count: number | null } | { v: 1; kind: 'test' };

/** Validates a decrypted payload; `null` for anything that is not exactly the contract. */
export function parsePushPayload(text: string | null | undefined): PushPayload | null {
  if (typeof text !== 'string' || text.length === 0 || text.length > MAX_PAYLOAD_CHARS) return null;
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const o = value as Record<string, unknown>;
  if (o.v !== 1) return null;
  if (o.kind === 'test') return { v: 1, kind: 'test' };
  if (o.kind !== 'new_mail') return null;
  if (o.count === undefined || o.count === null) return { v: 1, kind: 'new_mail', count: null };
  const c = o.count;
  if (typeof c !== 'number' || !Number.isSafeInteger(c) || c < 1) return null;
  return { v: 1, kind: 'new_mail', count: c };
}

function countText(count: number): string {
  if (count === 1) return 'New email';
  return count > MAX_SHOWN_COUNT ? `${MAX_SHOWN_COUNT}+ new emails` : `${count} new emails`;
}

/** The notification for a push message's text (or its absence). */
export function noticeFor(text: string | null | undefined, appName: string): PushNotice {
  const payload = parsePushPayload(text);
  const body =
    payload?.kind === 'test'
      ? 'Test notification'
      : payload?.kind === 'new_mail' && payload.count !== null
        ? countText(payload.count)
        : 'New email';
  return { title: appName, body, tag: NOTIFICATION_TAG, renotify: false };
}
