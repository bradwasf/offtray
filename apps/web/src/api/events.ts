import { ServerEvent } from '@offtray/contracts';
import { createStore } from '../lib/store';
import { authHeaders, routeUrl } from './client';
import { type EventStreamLike, transport } from './transport';

/**
 * App-wide connection state, shown unobtrusively in the sidebar footer.
 * - connected: the event stream is open.
 * - reconnecting: the stream dropped recently and is being retried.
 * - stale: still retrying after STALE_AFTER_MS; cached data may be out of date.
 * - disconnected: the device reports no network.
 * - signed-out: the session ended or was revoked.
 */
export type ConnectionStatus =
  'connecting' | 'connected' | 'reconnecting' | 'stale' | 'disconnected' | 'signed-out';

export interface ConnectionState {
  status: ConnectionStatus;
  /** When the stream was last known to be open (ms since epoch). */
  lastConnectedAt: number | null;
  /** When the next reconnect attempt is due. */
  retryAt: number | null;
  attempt: number;
}

export const STALE_AFTER_MS = 30_000;

export const connectionStore = createStore<ConnectionState>({
  status: 'connecting',
  lastConnectedAt: null,
  retryAt: null,
  attempt: 0,
});

/** Exponential backoff with full jitter: 1s, 2s, 4s ... capped at 30s. */
export function backoffDelay(attempt: number, random: () => number = Math.random): number {
  const cap = Math.min(30_000, 1_000 * 2 ** Math.max(0, attempt - 1));
  return Math.round(cap / 2 + (random() * cap) / 2);
}

export interface EventClientOptions {
  onEvent: (event: ServerEvent) => void;
  /** Called after a reconnect: events may have been missed, so everything should be refetched. */
  onResync: () => void;
  /** Called when the stream keeps failing; resolves true if the session is still valid. */
  probeSession: () => Promise<boolean>;
}

export interface EventClient {
  stop: () => void;
  /** Force an immediate reconnect (e.g. after coming back online). */
  reconnectNow: () => void;
}

export function startEventClient(opts: EventClientOptions): EventClient {
  let stream: EventStreamLike | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let staleTimer: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;
  let everConnected = false;
  let failures = 0;
  let downSince: number | null = null;

  const set = (patch: Partial<ConnectionState>) => connectionStore.set((s) => ({ ...s, ...patch }));
  const isOffline = () => typeof navigator !== 'undefined' && navigator.onLine === false;

  const clearTimers = () => {
    if (timer) clearTimeout(timer);
    if (staleTimer) clearTimeout(staleTimer);
    timer = null;
    staleTimer = null;
  };

  const open = () => {
    if (stopped) return;
    if (connectionStore.get().status === 'signed-out') return;
    stream?.close();
    const s = transport().openEvents(routeUrl('events'), authHeaders());
    stream = s;
    s.onopen = () => {
      if (stream !== s) return;
      failures = 0;
      downSince = null;
      clearTimers();
      set({ status: 'connected', lastConnectedAt: Date.now(), retryAt: null, attempt: 0 });
      if (everConnected) opts.onResync();
      everConnected = true;
    };
    s.onmessage = (ev) => {
      if (stream !== s) return;
      let data: unknown;
      try {
        data = JSON.parse(ev.data);
      } catch {
        return;
      }
      const parsed = ServerEvent.safeParse(data);
      // Unknown or malformed events are ignored: events are only refetch hints.
      if (!parsed.success) return;
      if (parsed.data.type === 'session_ended') {
        set({ status: 'signed-out' });
        s.close();
        stream = null;
      }
      opts.onEvent(parsed.data);
    };
    s.onerror = () => {
      if (stream !== s) return;
      s.close();
      stream = null;
      scheduleRetry();
    };
  };

  const scheduleRetry = () => {
    if (stopped || connectionStore.get().status === 'signed-out') return;
    failures += 1;
    downSince ??= Date.now();
    const delay = backoffDelay(failures);
    const status = isOffline()
      ? 'disconnected'
      : Date.now() - downSince >= STALE_AFTER_MS
        ? 'stale'
        : 'reconnecting';
    set({ status, retryAt: Date.now() + delay, attempt: failures });
    clearTimers();
    if (!isOffline() && status === 'reconnecting') {
      staleTimer = setTimeout(
        () => {
          if (connectionStore.get().status === 'reconnecting') set({ status: 'stale' });
        },
        Math.max(0, STALE_AFTER_MS - (Date.now() - downSince)),
      );
    }
    timer = setTimeout(() => {
      if (failures >= 2) {
        void opts.probeSession().then((valid) => {
          if (!valid) set({ status: 'signed-out' });
          else open();
        });
      } else {
        open();
      }
    }, delay);
  };

  const onOnline = () => reconnectNow();
  const onOffline = () => set({ status: 'disconnected' });
  const onVisible = () => {
    if (document.visibilityState === 'visible' && !stream && !stopped) reconnectNow();
  };

  const reconnectNow = () => {
    if (stopped) return;
    clearTimers();
    if (connectionStore.get().status !== 'connected') set({ status: 'reconnecting' });
    open();
  };

  if (typeof window !== 'undefined') {
    window.addEventListener('online', onOnline);
    window.addEventListener('offline', onOffline);
    document.addEventListener('visibilitychange', onVisible);
  }
  open();

  return {
    stop: () => {
      stopped = true;
      clearTimers();
      stream?.close();
      stream = null;
      if (typeof window !== 'undefined') {
        window.removeEventListener('online', onOnline);
        window.removeEventListener('offline', onOffline);
        document.removeEventListener('visibilitychange', onVisible);
      }
    },
    reconnectNow,
  };
}
