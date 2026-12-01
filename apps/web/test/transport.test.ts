import { describe, expect, it } from 'vitest';
import { FetchEventStream } from '../src/api/transport';

function streamOf(chunks: string[]): ReadableStream<Uint8Array> {
  const enc = new TextEncoder();
  return new ReadableStream({
    start(c) {
      for (const ch of chunks) c.enqueue(enc.encode(ch));
      c.close();
    },
  });
}

describe('FetchEventStream (event stream with the session token header)', () => {
  it('sends the headers, parses data frames across chunks, then reports the end', async () => {
    const seen: { url: string; headers: Record<string, string> }[] = [];
    const messages: string[] = [];
    let opened = false;
    const done = new Promise<void>((resolve) => {
      const s = new FetchEventStream('/api/v1/events', { 'x-csrf-token': 'tok' }, (url, init) => {
        seen.push({ url, headers: init.headers as Record<string, string> });
        return Promise.resolve(
          new Response(streamOf(['data: {"a":', '1}\n\n: keep-alive\n\n', 'data: two\r\n\r\n']), {
            headers: { 'content-type': 'text/event-stream' },
          }),
        );
      });
      s.onopen = () => {
        opened = true;
      };
      s.onmessage = (e) => messages.push(e.data);
      s.onerror = () => resolve();
    });
    await done;
    expect(seen[0]?.headers['x-csrf-token']).toBe('tok');
    expect(seen[0]?.headers.accept).toBe('text/event-stream');
    expect(opened).toBe(true);
    expect(messages).toEqual(['{"a":1}', 'two']);
  });

  it('a refused stream (401) is an error, never an open', async () => {
    let opened = false;
    await new Promise<void>((resolve) => {
      const s = new FetchEventStream('/api/v1/events', {}, () =>
        Promise.resolve(
          new Response('{}', { status: 401, headers: { 'content-type': 'application/json' } }),
        ),
      );
      s.onopen = () => {
        opened = true;
      };
      s.onerror = () => resolve();
    });
    expect(opened).toBe(false);
  });
});
