/**
 * The network seam. Production uses the browser's fetch, and a fetch-based
 * server-sent-events reader (EventSource cannot send the session token
 * header), against same-origin `/api/v1`. The dev/test fake API (src/dev) replaces both
 * when the build is made with VITE_FAKE_API=1; it never ships in production.
 */
export interface EventStreamLike {
  onopen: ((ev: Event) => void) | null;
  onmessage: ((ev: MessageEvent<string>) => void) | null;
  onerror: ((ev: Event) => void) | null;
  close: () => void;
}

export interface Transport {
  fetch: (input: string, init: RequestInit) => Promise<Response>;
  /** Opens the event stream with these request headers (the session token). */
  openEvents: (url: string, headers: Record<string, string>) => EventStreamLike;
}

const EVENT_END = /\r\n\r\n|\n\n|\r\r/;

/**
 * Server-sent events over `fetch`, so the request can carry headers. Parses
 * `data:` lines into `message` events (comments and other fields are
 * ignored, as the client uses only `onmessage`); any failure or the end of
 * the stream is one `error`, after which the caller reconnects.
 */
export class FetchEventStream implements EventStreamLike {
  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent<string>) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  private readonly ctrl = new AbortController();
  private closed = false;

  constructor(
    url: string,
    headers: Record<string, string>,
    doFetch: (input: string, init: RequestInit) => Promise<Response> = (i, n) =>
      globalThis.fetch(i, n),
  ) {
    void this.run(url, headers, doFetch);
  }

  private async run(
    url: string,
    headers: Record<string, string>,
    doFetch: (input: string, init: RequestInit) => Promise<Response>,
  ): Promise<void> {
    try {
      const res = await doFetch(url, {
        headers: { ...headers, accept: 'text/event-stream' },
        credentials: 'same-origin',
        cache: 'no-store',
        signal: this.ctrl.signal,
      });
      const type = res.headers.get('content-type') ?? '';
      if (!res.ok || !res.body || !type.includes('text/event-stream')) {
        void res.body?.cancel().catch(() => undefined);
        this.fail();
        return;
      }
      if (this.closed) return;
      this.onopen?.(new Event('open'));
      const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
      let buf = '';
      for (;;) {
        const { value, done } = await reader.read();
        if (done || this.closed) break;
        buf += value;
        for (let m = EVENT_END.exec(buf); m; m = EVENT_END.exec(buf)) {
          this.dispatch(buf.slice(0, m.index));
          buf = buf.slice(m.index + m[0].length);
        }
        // A single event is small; a stream that never ends an event is broken.
        if (buf.length > 1_000_000) break;
      }
    } catch {
      // Aborted or network failure: reported below.
    }
    this.fail();
  }

  private dispatch(block: string): void {
    const data = block
      .split(/\r\n|\n|\r/)
      .filter((l) => l.startsWith('data:'))
      .map((l) => l.slice(5).replace(/^ /, ''))
      .join('\n');
    if (data && !this.closed) this.onmessage?.(new MessageEvent('message', { data }));
  }

  private fail(): void {
    if (this.closed) return;
    this.onerror?.(new Event('error'));
  }

  close(): void {
    this.closed = true;
    this.ctrl.abort();
  }
}

const browserTransport: Transport = {
  fetch: (input, init) => globalThis.fetch(input, init),
  openEvents: (url, headers) => new FetchEventStream(url, headers),
};

let current: Transport = browserTransport;

export function setTransport(t: Transport): void {
  current = t;
}

export function transport(): Transport {
  return current;
}
