import { CSRF_HEADER, DEFAULT_PREFERENCES } from '@offtray/contracts';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  ApiRequestError,
  call,
  onUnauthenticated,
  setCsrfToken,
  buildQuery,
  SESSION_TOKEN_KEY,
  sessionToken,
} from '../src/api/client';
import { setTransport } from '../src/api/transport';
import { apiError, bodyOf, json, recordingTransport } from './fakeFetch';

afterEach(() => {
  setCsrfToken(null);
});

const page = { items: [], nextCursor: null };

describe('typed API client', () => {
  it('builds the path, serializes the query and sends the session token on GET too', async () => {
    const { transport, calls } = recordingTransport(() => json(200, page));
    setTransport(transport);
    setCsrfToken('tok');
    await call('listConversations', { query: { view: 'inbox', unread: true, limit: 25 } });
    expect(calls[0]?.url).toBe('/api/v1/conversations?view=inbox&unread=true&limit=25');
    expect(calls[0]?.init.method).toBe('GET');
    expect(calls[0]?.init.credentials).toBe('same-origin');
    // The cookie alone never authenticates (security review F-02).
    expect((calls[0]?.init.headers as Record<string, string>)[CSRF_HEADER]).toBe('tok');
  });

  it('never sends the session token to public routes', async () => {
    const { transport, calls } = recordingTransport(() => json(200, { product: 'offtray' }));
    setTransport(transport);
    setCsrfToken('tok');
    await call('getMeta').catch(() => undefined);
    expect((calls[0]?.init.headers as Record<string, string>)[CSRF_HEADER]).toBeUndefined();
  });

  it('keeps the token in localStorage and forgets it on a 401', async () => {
    setCsrfToken('persisted');
    expect(localStorage.getItem(SESSION_TOKEN_KEY)).toBe('persisted');
    setTransport(recordingTransport(() => apiError(401, 'unauthenticated')).transport);
    await call('listAccounts').catch(() => undefined);
    expect(sessionToken()).toBeNull();
    expect(localStorage.getItem(SESSION_TOKEN_KEY)).toBeNull();
  });

  it('encodes path parameters and sends the CSRF header and JSON body on non-GET', async () => {
    const { transport, calls } = recordingTransport(() => json(200, DEFAULT_PREFERENCES));
    setTransport(transport);
    setCsrfToken('tok-123');
    await call('updatePreferences', { body: { theme: 'light' } });
    const headers = calls[0]?.init.headers as Record<string, string>;
    expect(calls[0]?.init.method).toBe('PATCH');
    expect(headers[CSRF_HEADER]).toBe('tok-123');
    expect(headers['content-type']).toBe('application/json');
    expect(bodyOf(calls[0]?.init)).toEqual({ theme: 'light' });
  });

  it('maps ApiError responses to ApiRequestError with code and request id', async () => {
    setTransport(
      recordingTransport(() => apiError(404, 'not_found', 'Conversation not found.')).transport,
    );
    const err = await call('getConversation', {
      params: { conversationId: 'cnv_1' as never },
    }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiRequestError);
    expect(err).toMatchObject({
      status: 404,
      code: 'not_found',
      requestId: 'req_1',
      message: 'Conversation not found.',
    });
  });

  it('reports network failures as code "network"', async () => {
    setTransport(
      recordingTransport(() => Promise.reject(new TypeError('Failed to fetch'))).transport,
    );
    await expect(call('getSession')).rejects.toMatchObject({ code: 'network', status: 0 });
  });

  it('rejects responses that do not match the contract (dev/test validation)', async () => {
    setTransport(recordingTransport(() => json(200, { items: 'nope' })).transport);
    await expect(call('listAccounts')).rejects.toMatchObject({ code: 'internal' });
  });

  it('rejects request bodies that do not match the contract before sending', async () => {
    const { transport, calls } = recordingTransport(() => json(200, {}));
    setTransport(transport);
    await expect(
      call('performAction', { body: { operationId: 'op_1', type: 'done', conversationIds: [] } }),
    ).rejects.toMatchObject({ code: 'validation_failed' });
    expect(calls).toHaveLength(0);
  });

  it('notifies listeners on 401 so the UI can show the signed-out state', async () => {
    setTransport(recordingTransport(() => apiError(401, 'unauthenticated')).transport);
    const listener = vi.fn();
    const off = onUnauthenticated(listener);
    await expect(call('getSession')).rejects.toMatchObject({ status: 401 });
    expect(listener).toHaveBeenCalledOnce();
    off();
  });

  it('a wrong code on a public route is not a session ending', async () => {
    setTransport(recordingTransport(() => apiError(401, 'unauthenticated')).transport);
    const listener = vi.fn();
    const off = onUnauthenticated(listener);
    await expect(
      call('enroll', { body: { code: 'K7QF2M9XTD4P', deviceName: 'Safari on Mac' } }),
    ).rejects.toMatchObject({ code: 'unauthenticated' });
    expect(listener).not.toHaveBeenCalled();
    off();
  });

  it('carries retryAfterSeconds from rate limits', async () => {
    setTransport(
      recordingTransport(() =>
        json(429, {
          error: {
            code: 'rate_limited',
            message: 'Slow down',
            requestId: 'r',
            retryAfterSeconds: 42,
          },
        }),
      ).transport,
    );
    await expect(
      call('recoverySignIn', { body: { code: 'R7KD2M4QXT', deviceName: 'x' } }),
    ).rejects.toMatchObject({ code: 'rate_limited', retryAfterSeconds: 42 });
  });

  it('serializes only defined scalar query values', () => {
    expect(buildQuery({ a: 'x', b: undefined, c: false, d: 3 })).toBe('?a=x&c=false&d=3');
    expect(buildQuery({})).toBe('');
  });
});
