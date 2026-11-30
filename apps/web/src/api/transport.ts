/**
 * The network seam. Production uses the browser's fetch and EventSource
 * against same-origin `/api/v1`. The dev/test fake API (src/dev) replaces both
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
  openEvents: (url: string) => EventStreamLike;
}

const browserTransport: Transport = {
  fetch: (input, init) => globalThis.fetch(input, init),
  openEvents: (url) => new EventSource(url, { withCredentials: false }),
};

let current: Transport = browserTransport;

export function setTransport(t: Transport): void {
  current = t;
}

export function transport(): Transport {
  return current;
}
