import { afterEach, describe, expect, it, vi } from 'vitest';
import { FAKE_VAPID_PUBLIC_KEY, FakePush, serviceOf } from '../src/dev/fakePush';
import {
  PushSetupError,
  readyRegistration,
  subscribe,
  uint8ArrayToUrlBase64,
  urlBase64ToUint8Array,
} from '../src/features/notifications/pushClient';
import { isIos, type PushEnvironment, pushSupport } from '../src/features/notifications/support';

const env = (over: Partial<PushEnvironment> = {}): PushEnvironment => ({
  secureContext: true,
  serviceWorker: true,
  pushManager: true,
  notification: true,
  permission: 'default',
  userAgent: 'Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0',
  maxTouchPoints: 0,
  standalone: false,
  macShell: false,
  ...over,
});

const IPHONE = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15';
const IPAD_AS_MAC = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15';

describe('push support', () => {
  it('says why push is not available, most actionable reason first', () => {
    expect(pushSupport(env())).toEqual({ kind: 'supported', permission: 'default' });
    expect(pushSupport(env({ permission: 'granted' }))).toEqual({
      kind: 'supported',
      permission: 'granted',
    });
    expect(pushSupport(env({ macShell: true })).kind).toBe('mac-app');
    expect(pushSupport(env({ userAgent: IPHONE, pushManager: false })).kind).toBe('ios-browser');
    expect(pushSupport(env({ userAgent: IPHONE, standalone: true })).kind).toBe('supported');
    expect(pushSupport(env({ userAgent: IPAD_AS_MAC, maxTouchPoints: 5 })).kind).toBe(
      'ios-browser',
    );
    expect(pushSupport(env({ secureContext: false })).kind).toBe('insecure');
    expect(pushSupport(env({ pushManager: false })).kind).toBe('unsupported');
    expect(pushSupport(env({ serviceWorker: false })).kind).toBe('unsupported');
    expect(pushSupport(env({ notification: false })).kind).toBe('unsupported');
    expect(pushSupport(env({ permission: 'denied' })).kind).toBe('denied');
  });

  it('recognises iPhone and iPadOS but not a Mac', () => {
    expect(isIos(IPHONE, 5)).toBe(true);
    expect(isIos(IPAD_AS_MAC, 5)).toBe(true);
    expect(isIos(IPAD_AS_MAC, 0)).toBe(false);
  });
});

describe('base64url', () => {
  it('round-trips and rejects other alphabets', () => {
    const key = urlBase64ToUint8Array(FAKE_VAPID_PUBLIC_KEY);
    expect(key?.length).toBe(65);
    expect(key?.[0]).toBe(4);
    expect(uint8ArrayToUrlBase64(key ?? new Uint8Array())).toBe(FAKE_VAPID_PUBLIC_KEY);
    expect(urlBase64ToUint8Array('AQID')).toEqual(new Uint8Array([1, 2, 3]));
    expect(urlBase64ToUint8Array('AQ==')).toEqual(new Uint8Array([1]));
    expect(urlBase64ToUint8Array('A+/=')).toBeNull();
    expect(urlBase64ToUint8Array('A')).toBeNull();
    expect(urlBase64ToUint8Array('not base64!')).toBeNull();
  });
});

interface FakeSub {
  endpoint: string;
  options: { applicationServerKey: ArrayBuffer | null };
  unsubscribe: ReturnType<typeof vi.fn>;
  toJSON: () => { endpoint: string; keys: { p256dh: string; auth: string } };
}

function fakeSub(key: Uint8Array | null, endpoint = 'https://fcm.googleapis.com/fcm/send/x') {
  const sub: FakeSub = {
    endpoint,
    options: { applicationServerKey: key ? key.slice().buffer : null },
    unsubscribe: vi.fn(() => Promise.resolve(true)),
    toJSON: () => ({ endpoint, keys: { p256dh: 'BPpp', auth: 'AAAA' } }),
  };
  return sub;
}

function installWorker(existing: FakeSub | null, ready = true) {
  const subscribeFn = vi.fn((opts: { applicationServerKey: Uint8Array }) =>
    Promise.resolve(fakeSub(opts.applicationServerKey, 'https://fcm.googleapis.com/fcm/send/new')),
  );
  const registration = {
    pushManager: {
      getSubscription: vi.fn(() => Promise.resolve(existing)),
      subscribe: subscribeFn,
    },
  };
  Object.defineProperty(navigator, 'serviceWorker', {
    configurable: true,
    value: { ready: ready ? Promise.resolve(registration) : new Promise(() => undefined) },
  });
  return { subscribeFn };
}

describe('subscribing', () => {
  afterEach(() => {
    vi.useRealTimers();
    Reflect.deleteProperty(navigator, 'serviceWorker');
  });

  it('sends only the endpoint and keys, and replaces a subscription for another key', async () => {
    const old = fakeSub(new Uint8Array([4, 1, 2]));
    const { subscribeFn } = installWorker(old);
    const body = await subscribe(Promise.resolve('granted'), FAKE_VAPID_PUBLIC_KEY);
    expect(old.unsubscribe).toHaveBeenCalledOnce();
    expect(subscribeFn).toHaveBeenCalledOnce();
    const opts = subscribeFn.mock.calls[0]?.[0] as unknown as {
      userVisibleOnly: boolean;
      applicationServerKey: Uint8Array;
    };
    expect(opts.userVisibleOnly).toBe(true);
    expect(uint8ArrayToUrlBase64(opts.applicationServerKey)).toBe(FAKE_VAPID_PUBLIC_KEY);
    expect(body).toEqual({
      endpoint: 'https://fcm.googleapis.com/fcm/send/new',
      keys: { p256dh: 'BPpp', auth: 'AAAA' },
    });
  });

  it('keeps a subscription made for the same key', async () => {
    const same = fakeSub(urlBase64ToUint8Array(FAKE_VAPID_PUBLIC_KEY));
    const { subscribeFn } = installWorker(same);
    const body = await subscribe(Promise.resolve('granted'), FAKE_VAPID_PUBLIC_KEY);
    expect(subscribeFn).not.toHaveBeenCalled();
    expect(same.unsubscribe).not.toHaveBeenCalled();
    expect(body.endpoint).toBe(same.endpoint);
  });

  it('stops at a refused or dismissed permission', async () => {
    const { subscribeFn } = installWorker(null);
    await expect(subscribe(Promise.resolve('denied'), FAKE_VAPID_PUBLIC_KEY)).rejects.toMatchObject(
      { reason: 'denied' },
    );
    await expect(
      subscribe(Promise.resolve('default'), FAKE_VAPID_PUBLIC_KEY),
    ).rejects.toBeInstanceOf(PushSetupError);
    expect(subscribeFn).not.toHaveBeenCalled();
  });

  it('gives up when no service worker becomes ready', async () => {
    vi.useFakeTimers();
    installWorker(null, false);
    const r = readyRegistration(1000);
    const check = expect(r).rejects.toMatchObject({ reason: 'no-worker' });
    await vi.advanceTimersByTimeAsync(1001);
    await check;
  });
});

describe('fake push API', () => {
  it('applies the server allowlist', () => {
    expect(serviceOf('https://web.push.apple.com/x')).toBe('apple');
    expect(serviceOf('https://fcm.googleapis.com/fcm/send/x')).toBe('google');
    expect(serviceOf('https://updates.push.services.mozilla.com/wpush/v2/x')).toBe('mozilla');
    expect(serviceOf('https://db5p.notify.windows.com/w/?token=x')).toBe('microsoft');
    for (const bad of [
      'http://fcm.googleapis.com/x',
      'https://push.apple.com/x',
      'https://fcm.googleapis.com.evil.example/x',
      'https://user@fcm.googleapis.com/x',
      'https://fcm.googleapis.com:8443/x',
      'https://127.0.0.1/x',
      'nonsense',
    ]) {
      expect(serviceOf(bad)).toBeNull();
    }
  });

  it('keeps one subscription per session and drops those of ended sessions', () => {
    const push = new FakePush(() => Date.UTC(2026, 0, 1));
    const me = {
      id: 'ses_me',
      deviceName: 'Phone',
      kind: 'browser',
      createdAt: '2026-01-01T00:00:00.000Z',
      lastSeenAt: '2026-01-01T00:00:00.000Z',
      expiresAt: '2026-01-31T00:00:00.000Z',
      current: true,
    } as never;
    const req = (e: string) => ({ endpoint: e, keys: { p256dh: 'B', auth: 'A' } });
    expect(() => push.subscribe(req('https://fcm.googleapis.com/a'), me)).toThrow(/not enabled/);
    push.enable();
    push.subscribe(req('https://fcm.googleapis.com/a'), me);
    push.subscribe(req('https://fcm.googleapis.com/b'), me);
    expect(push.state([me], 'ses_me').devices).toHaveLength(1);
    expect(JSON.stringify(push.state([me], 'ses_me'))).not.toContain('fcm.googleapis.com');
    expect(push.state([], null).devices).toHaveLength(0);
  });
});
