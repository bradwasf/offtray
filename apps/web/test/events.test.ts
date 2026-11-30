import { afterEach, describe, expect, it, vi } from 'vitest';
import { connectionStore, startEventClient } from '../src/api/events';
import { type EventStreamLike, setTransport } from '../src/api/transport';

class Stream implements EventStreamLike {
  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent<string>) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  closed = false;
  close() {
    this.closed = true;
  }
}

afterEach(() => vi.useRealTimers());

describe('event stream client', () => {
  it('tracks connected, reconnecting and signed-out states and resyncs after reconnecting', async () => {
    vi.useFakeTimers();
    const streams: Stream[] = [];
    setTransport({
      fetch: () => Promise.reject(new Error('unused')),
      openEvents: () => (streams.push(new Stream()), streams.at(-1) as Stream),
    });
    connectionStore.set({ status: 'connecting', lastConnectedAt: null, retryAt: null, attempt: 0 });
    const onEvent = vi.fn();
    const onResync = vi.fn();
    const client = startEventClient({
      onEvent,
      onResync,
      probeSession: () => Promise.resolve(true),
    });

    streams[0]?.onopen?.(new Event('open'));
    expect(connectionStore.get().status).toBe('connected');
    streams[0]?.onmessage?.(
      new MessageEvent('message', {
        data: JSON.stringify({ type: 'new_mail', accountId: 'acc_1', count: 2 }),
      }),
    );
    streams[0]?.onmessage?.(new MessageEvent('message', { data: '{"type":"bogus"}' }));
    expect(onEvent).toHaveBeenCalledTimes(1);

    streams[0]?.onerror?.(new Event('error'));
    expect(connectionStore.get().status).toBe('reconnecting');
    await vi.advanceTimersByTimeAsync(1100);
    expect(streams).toHaveLength(2);
    streams[1]?.onopen?.(new Event('open'));
    expect(connectionStore.get().status).toBe('connected');
    expect(onResync).toHaveBeenCalledTimes(1);

    streams[1]?.onmessage?.(
      new MessageEvent('message', { data: JSON.stringify({ type: 'session_ended' }) }),
    );
    expect(connectionStore.get().status).toBe('signed-out');
    client.stop();
  });

  it('becomes stale after failing for a while', async () => {
    vi.useFakeTimers();
    const streams: Stream[] = [];
    setTransport({
      fetch: () => Promise.reject(new Error('unused')),
      openEvents: () => (streams.push(new Stream()), streams.at(-1) as Stream),
    });
    connectionStore.set({ status: 'connecting', lastConnectedAt: null, retryAt: null, attempt: 0 });
    const client = startEventClient({
      onEvent: () => undefined,
      onResync: () => undefined,
      probeSession: () => Promise.resolve(true),
    });
    streams[0]?.onerror?.(new Event('error'));
    await vi.advanceTimersByTimeAsync(31_000);
    expect(connectionStore.get().status).toBe('stale');
    client.stop();
  });
});
