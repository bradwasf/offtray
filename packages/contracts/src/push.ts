import { z } from 'zod';
import { AccountId, Instant, SessionId } from './ids';

/*
 * Web Push notifications ("New email") for browsers and Home Screen web
 * apps. Routes are in `api.ts` (`getPushState` ... `updatePushPreferences`).
 *
 * The push message itself is not part of the HTTP contract: it is JSON
 * encrypted for the subscription (RFC 8291) and decrypted by the browser for
 * the service worker. Its only shapes are
 *   {"v":1,"kind":"new_mail"}, {"v":1,"kind":"new_mail","count":<n >= 1>}
 *   and {"v":1,"kind":"test"}
 * and it never carries a subject, sender, account, address or body.
 */

/** Identifier of a push subscription, minted by the server. */
export const PushSubscriptionId = z
  .string()
  .min(1)
  .max(64)
  .regex(/^[A-Za-z0-9_-]+$/)
  .brand<'PushSubscriptionId'>();
export type PushSubscriptionId = z.infer<typeof PushSubscriptionId>;

/** The push service a subscription belongs to (from its endpoint's host). */
export const PushServiceName = z.enum(['apple', 'google', 'mozilla', 'microsoft']);
export type PushServiceName = z.infer<typeof PushServiceName>;

const Hour = z.number().int().min(0).max(23);

/** Hours in the owner's timezone (`Preferences.timezone`); `start == end` means none. */
export const PushQuietHours = z.object({ start: Hour, end: Hour });
export type PushQuietHours = z.infer<typeof PushQuietHours>;

/** The owner's push preferences, shared by every subscribed device. */
export const PushPreferences = z.object({
  /** Master switch. Devices stay subscribed while it is off. */
  enabled: z.boolean(),
  /** Put the number of new messages in the notification. Off by default. */
  includeCount: z.boolean(),
  /** No notifications from `start` to `end`; mail arriving then is not notified later. */
  quietHours: PushQuietHours.nullable(),
  /** Accounts whose new mail never notifies. */
  mutedAccountIds: z.array(AccountId).max(100),
});
export type PushPreferences = z.infer<typeof PushPreferences>;

export const DEFAULT_PUSH_PREFERENCES: PushPreferences = {
  enabled: true,
  includeCount: false,
  quietHours: null,
  mutedAccountIds: [],
};

/** `PushSubscription.toJSON()` of the browser (other members are ignored by the client). */
export const PushSubscribeRequest = z.object({
  /** HTTPS URL on an allowlisted push service. */
  endpoint: z.string().min(1).max(2048),
  keys: z.object({
    /** base64url uncompressed P-256 public key (65 octets). */
    p256dh: z.string().min(1).max(88),
    /** base64url authentication secret (16 octets). */
    auth: z.string().min(1).max(24),
  }),
});
export type PushSubscribeRequest = z.infer<typeof PushSubscribeRequest>;

/** A subscribed device. The endpoint (a capability URL) is never returned. */
export const PushDevice = z.object({
  id: PushSubscriptionId,
  service: PushServiceName,
  /** The device session the subscription belongs to; revoking it removes the subscription. */
  sessionId: SessionId,
  deviceName: z.string(),
  /** Belongs to the session making this request. */
  current: z.boolean(),
  createdAt: Instant,
  lastSuccessAt: Instant.nullable(),
  lastFailureAt: Instant.nullable(),
});
export type PushDevice = z.infer<typeof PushDevice>;

export const PushState = z.object({
  /** The server's VAPID public key (base64url); null until push was first enabled. */
  vapidPublicKey: z.string().nullable(),
  preferences: PushPreferences,
  devices: z.array(PushDevice),
  /** Most subscriptions the server keeps (one per device session). */
  maxDevices: z.number().int().min(1),
});
export type PushState = z.infer<typeof PushState>;

/** The `applicationServerKey` for `PushManager.subscribe()`. */
export const PushKey = z.object({ vapidPublicKey: z.string().min(1).max(128) });
export type PushKey = z.infer<typeof PushKey>;

export const PushTestOutcome = z.enum(['delivered', 'removed', 'failed']);
export type PushTestOutcome = z.infer<typeof PushTestOutcome>;

/** Outcome per subscription of this session: `removed` means the push service said it is gone. */
export const PushTestResult = z.object({
  results: z.array(z.object({ subscriptionId: PushSubscriptionId, outcome: PushTestOutcome })),
});
export type PushTestResult = z.infer<typeof PushTestResult>;
