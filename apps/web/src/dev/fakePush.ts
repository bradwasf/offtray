/*
 * Web Push behind the fake API (dev and e2e only): the VAPID key, one
 * subscription per device session, preferences and the test push. Endpoint
 * rules mirror the server's allowlist closely enough for the UI's tests.
 */
import {
  DEFAULT_PUSH_PREFERENCES,
  type DeviceSession,
  type PushDevice,
  type PushPreferences,
  type PushServiceName,
  type PushState,
  type PushSubscribeRequest,
  type PushSubscriptionId,
  type PushTestResult,
} from '@offtray/contracts';
import { HttpError } from './fakeDb';

/** A synthetic P-256 public key (the RFC 8291 example's sender key). */
export const FAKE_VAPID_PUBLIC_KEY =
  'BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8';

const HOSTS: [RegExp, PushServiceName][] = [
  [/^([a-z0-9-]+\.)+push\.apple\.com$/, 'apple'],
  [/^fcm\.googleapis\.com$/, 'google'],
  [/^updates\.push\.services\.mozilla\.com$/, 'mozilla'],
  [/^([a-z0-9-]+\.)+notify\.windows\.com$/, 'microsoft'],
];

/** The push service of an endpoint, or `null` if the server would refuse it. */
export function serviceOf(endpoint: string): PushServiceName | null {
  let url: URL;
  try {
    url = new URL(endpoint);
  } catch {
    return null;
  }
  if (url.protocol !== 'https:' || url.username || url.password || url.hash) return null;
  if (url.port && url.port !== '443') return null;
  return HOSTS.find(([re]) => re.test(url.hostname))?.[1] ?? null;
}

interface Stored extends PushDevice {
  endpoint: string;
}

export class FakePush {
  vapidPublicKey: string | null = null;
  preferences: PushPreferences = { ...DEFAULT_PUSH_PREFERENCES };
  maxDevices = 20;
  private devices: Stored[] = [];
  private seq = 0;
  /** Pushes "sent" (for tests): subscription and kind. */
  readonly sent: { subscriptionId: string; kind: 'test' | 'new_mail' }[] = [];
  /** The next test push's outcome. */
  nextTestOutcome: 'delivered' | 'removed' | 'failed' = 'delivered';

  constructor(private readonly now: () => number) {}

  state(sessions: DeviceSession[], currentId: string | null): PushState {
    const names = new Map(sessions.map((s) => [s.id as string, s.deviceName]));
    this.devices = this.devices.filter((d) => names.has(d.sessionId));
    return {
      vapidPublicKey: this.vapidPublicKey,
      preferences: this.preferences,
      maxDevices: this.maxDevices,
      devices: this.devices.map(({ endpoint: _e, ...d }) => ({
        ...d,
        deviceName: names.get(d.sessionId) ?? d.deviceName,
        current: d.sessionId === currentId,
      })),
    };
  }

  enable(): { vapidPublicKey: string } {
    this.vapidPublicKey ??= FAKE_VAPID_PUBLIC_KEY;
    return { vapidPublicKey: this.vapidPublicKey };
  }

  subscribe(req: PushSubscribeRequest, session: DeviceSession): PushDevice {
    const service = serviceOf(req.endpoint);
    if (!service)
      throw new HttpError(400, 'validation_failed', 'endpoint: not an allowlisted push service');
    if (!this.vapidPublicKey)
      throw new HttpError(
        409,
        'conflict',
        'Push notifications are not enabled on this server yet.',
      );
    const others = this.devices.filter(
      (d) => d.sessionId !== session.id && d.endpoint !== req.endpoint,
    );
    if (others.length >= this.maxDevices)
      throw new HttpError(409, 'conflict', 'Too many devices receive notifications.');
    this.seq += 1;
    const device: Stored = {
      id: `pushsub${String(this.seq).padStart(4, '0')}` as PushSubscriptionId,
      service,
      sessionId: session.id,
      deviceName: session.deviceName,
      current: true,
      createdAt: new Date(this.now()).toISOString(),
      lastSuccessAt: null,
      lastFailureAt: null,
      endpoint: req.endpoint,
    };
    this.devices = [...others, device];
    const { endpoint: _e, ...out } = device;
    return out;
  }

  remove(id: string): boolean {
    const before = this.devices.length;
    this.devices = this.devices.filter((d) => d.id !== id);
    return this.devices.length < before;
  }

  forgetSession(sessionId: string): void {
    this.devices = this.devices.filter((d) => d.sessionId !== sessionId);
  }

  test(currentId: string | null): PushTestResult {
    const mine = this.devices.filter((d) => d.sessionId === currentId);
    if (mine.length === 0)
      throw new HttpError(409, 'conflict', 'This device is not subscribed to notifications.');
    const outcome = this.nextTestOutcome;
    this.nextTestOutcome = 'delivered';
    const at = new Date(this.now()).toISOString();
    for (const d of mine) {
      this.sent.push({ subscriptionId: d.id, kind: 'test' });
      if (outcome === 'delivered') d.lastSuccessAt = at;
      if (outcome === 'failed') d.lastFailureAt = at;
    }
    if (outcome === 'removed') for (const d of mine) this.remove(d.id);
    return { results: mine.map((d) => ({ subscriptionId: d.id, outcome })) };
  }

  /** A synthetic device on another session (for the device list). */
  addOther(sessionId: string, deviceName: string, service: PushServiceName = 'apple'): void {
    this.seq += 1;
    this.devices.push({
      id: `pushsub${String(this.seq).padStart(4, '0')}` as PushSubscriptionId,
      service,
      sessionId: sessionId as PushDevice['sessionId'],
      deviceName,
      current: false,
      createdAt: new Date(this.now() - 86_400_000).toISOString(),
      lastSuccessAt: new Date(this.now() - 3_600_000).toISOString(),
      lastFailureAt: null,
      endpoint: `https://web.push.apple.com/fake-${this.seq}`,
    });
  }
}
