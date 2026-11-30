import type { Transport } from '../src/api/transport';

export interface Recorded {
  url: string;
  init: RequestInit;
}

type Handler = (url: string, init: RequestInit) => Response | Promise<Response>;

/** A transport whose fetch is answered by `handler` and records every request. */
export function recordingTransport(handler: Handler): { transport: Transport; calls: Recorded[] } {
  const calls: Recorded[] = [];
  return {
    calls,
    transport: {
      fetch: async (url, init) => {
        calls.push({ url, init });
        return handler(url, init);
      },
      openEvents: () => {
        throw new Error('not used');
      },
    },
  };
}

/** Parses the JSON body of a recorded request. */
export const bodyOf = <T>(init: RequestInit | undefined): T =>
  JSON.parse(typeof init?.body === 'string' ? init.body : 'null') as T;

export const json = (status: number, body: unknown) =>
  new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });

export const apiError = (status: number, code: string, message = 'x') =>
  json(status, { error: { code, message, requestId: 'req_1' } });
