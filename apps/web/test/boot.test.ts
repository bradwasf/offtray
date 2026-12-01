import type { ServerMeta, SessionInfo } from '@offtray/contracts';
import { afterEach, describe, expect, it } from 'vitest';
import { classifyMetaResponse, loadBoot, resolveBoot } from '../src/app/boot';
import { setCsrfToken } from '../src/api/client';
import { setTransport } from '../src/api/transport';
import { apiError, json, recordingTransport } from './fakeFetch';

const meta = (over: Partial<ServerMeta> = {}): ServerMeta => ({
  product: 'offtray',
  apiVersion: 'v1',
  serverVersion: '0.1.0',
  mode: 'headless',
  setup: 'ready',
  auth: { passkeys: true, passkeysAvailable: true, enrollmentCode: true, recoveryCode: true },
  ...over,
});

const session = (over: Partial<SessionInfo> = {}): SessionInfo => ({
  sessionId: 'ses_1' as SessionInfo['sessionId'],
  deviceName: 'Safari on Mac',
  kind: 'browser',
  csrfToken: 'csrf',
  expiresAt: '2026-12-31T00:00:00.000Z',
  serverVersion: '0.1.0',
  apiVersion: 'v1',
  mode: 'headless',
  demo: false,
  ...over,
});

const online = { online: true };

describe('resolveBoot', () => {
  it('tells offline apart from an unreachable server', () => {
    expect(resolveBoot({ kind: 'network' }, { kind: 'none' }, { online: false }).kind).toBe(
      'offline',
    );
    expect(resolveBoot({ kind: 'network' }, { kind: 'none' }, online).kind).toBe('unreachable');
  });

  it('reports a foreign server, a server error and a version mismatch separately', () => {
    expect(resolveBoot({ kind: 'foreign' }, { kind: 'none' }, online).kind).toBe('foreign');
    expect(resolveBoot({ kind: 'server-error', status: 503 }, { kind: 'none' }, online)).toEqual({
      kind: 'server-error',
      status: 503,
    });
    expect(
      resolveBoot({ kind: 'ok', meta: meta({ apiVersion: 'v2' }) }, { kind: 'none' }, online),
    ).toMatchObject({ kind: 'incompatible', serverApiVersion: 'v2' });
    expect(
      resolveBoot(
        { kind: 'ok', meta: meta() },
        { kind: 'ok', session: session({ apiVersion: 'v0' }) },
        online,
      ),
    ).toMatchObject({ kind: 'incompatible', serverApiVersion: 'v0' });
  });

  it('starts the first-run setup only when nobody owns the server and there is no session', () => {
    expect(
      resolveBoot({ kind: 'ok', meta: meta({ setup: 'needs_owner' }) }, { kind: 'none' }, online)
        .kind,
    ).toBe('setup');
    expect(
      resolveBoot({ kind: 'ok', meta: meta({ setup: 'ready' }) }, { kind: 'none' }, online).kind,
    ).toBe('sign-in');
    expect(
      resolveBoot(
        { kind: 'ok', meta: meta({ setup: 'needs_owner' }) },
        { kind: 'ok', session: session() },
        online,
      ).kind,
    ).toBe('signed-in');
  });

  it('never offers the console-code claim for a desktop-host server or inside the desktop app', () => {
    expect(
      resolveBoot(
        { kind: 'ok', meta: meta({ setup: 'needs_owner', mode: 'desktop-host' }) },
        { kind: 'none' },
        online,
      ).kind,
    ).toBe('desktop-signed-out');
    expect(
      resolveBoot(
        { kind: 'ok', meta: meta({ mode: 'desktop-host' }) },
        { kind: 'none' },
        { online: true, inShell: true },
      ).kind,
    ).toBe('desktop-signed-out');
    // After a session ends inside the shell, the normal sign-in methods are offered.
    expect(
      resolveBoot(
        { kind: 'ok', meta: meta() },
        { kind: 'none' },
        { online: true, inShell: true, sessionEnded: true },
      ),
    ).toMatchObject({ kind: 'sign-in', sessionEnded: true });
  });

  it('covers the matrix of shell, server mode and session', () => {
    const cases: Array<{
      shell: boolean;
      mode: 'headless' | 'desktop-host';
      setup: 'ready' | 'needs_owner';
      session: 'none' | 'ok';
      expected: string;
    }> = [];
    for (const shell of [false, true])
      for (const mode of ['headless', 'desktop-host'] as const)
        for (const setup of ['ready', 'needs_owner'] as const)
          for (const session of ['none', 'ok'] as const) {
            let expected: string;
            if (session === 'ok') expected = 'signed-in';
            else if (mode === 'desktop-host' && (shell || setup === 'needs_owner'))
              expected = 'desktop-signed-out';
            else if (setup === 'needs_owner') expected = 'setup';
            else expected = 'sign-in';
            cases.push({ shell, mode, setup, session, expected });
          }
    for (const c of cases) {
      const state = resolveBoot(
        { kind: 'ok', meta: meta({ mode: c.mode, setup: c.setup }) },
        c.session === 'ok' ? { kind: 'ok', session: session() } : { kind: 'none' },
        { online: true, inShell: c.shell },
      );
      expect(state.kind, JSON.stringify(c)).toBe(c.expected);
    }
    // Desktop client mode (shell present, headless server): sign-in, never
    // "this window isn't signed in".
    expect(
      resolveBoot({ kind: 'ok', meta: meta() }, { kind: 'none' }, { online: true, inShell: true })
        .kind,
    ).toBe('sign-in');
  });

  it('treats a failing session probe like the server being unreachable', () => {
    expect(resolveBoot({ kind: 'ok', meta: meta() }, { kind: 'network' }, online).kind).toBe(
      'unreachable',
    );
    expect(
      resolveBoot({ kind: 'ok', meta: meta() }, { kind: 'server-error', status: 500 }, online),
    ).toEqual({ kind: 'server-error', status: 500 });
  });
});

describe('classifyMetaResponse', () => {
  const html = new Response('<!doctype html><h1>Hi</h1>', {
    status: 200,
    headers: { 'content-type': 'text/html' },
  });
  it('recognises what answered', async () => {
    expect((await classifyMetaResponse(json(200, meta()))).kind).toBe('ok');
    expect((await classifyMetaResponse(html)).kind).toBe('foreign');
    expect((await classifyMetaResponse(json(200, { product: 'other' }))).kind).toBe('foreign');
    expect((await classifyMetaResponse(json(404, { detail: 'nope' }))).kind).toBe('foreign');
    expect(await classifyMetaResponse(apiError(404, 'not_found'))).toEqual({
      kind: 'incompatible',
      serverApiVersion: null,
      serverVersion: null,
    });
    expect(await classifyMetaResponse(apiError(503, 'unavailable'))).toEqual({
      kind: 'server-error',
      status: 503,
    });
    expect(
      await classifyMetaResponse(json(200, { ...meta(), apiVersion: 'v9', serverVersion: '9' })),
    ).toEqual({ kind: 'incompatible', serverApiVersion: 'v9', serverVersion: '9' });
    // Right product, malformed shape: a different version of the contract.
    expect((await classifyMetaResponse(json(200, { product: 'offtray' }))).kind).toBe(
      'incompatible',
    );
  });
});

describe('loadBoot', () => {
  afterEach(() => {
    setCsrfToken(null);
    setTransport({ fetch: globalThis.fetch, openEvents: () => new EventSource('') });
  });

  it('asks for meta, then the session, and signs in', async () => {
    const { transport, calls } = recordingTransport((url) =>
      url.endsWith('/meta') ? json(200, meta()) : json(200, session()),
    );
    setTransport(transport);
    setCsrfToken('stored-token');
    const state = await loadBoot();
    expect(calls.map((c) => c.url)).toEqual(['/api/v1/meta', '/api/v1/auth/session']);
    expect(state.kind).toBe('signed-in');
  });

  it('without a stored session token it shows sign-in and never probes the cookie alone', async () => {
    const { transport, calls } = recordingTransport((url) =>
      url.endsWith('/meta') ? json(200, meta()) : json(200, session()),
    );
    setTransport(transport);
    expect((await loadBoot()).kind).toBe('sign-in');
    expect(calls.map((c) => c.url)).toEqual(['/api/v1/meta']);
  });

  it('does not probe the session of something that is not a matching server', async () => {
    const { transport, calls } = recordingTransport(() => json(200, { product: 'other' }));
    setTransport(transport);
    expect((await loadBoot()).kind).toBe('foreign');
    expect(calls).toHaveLength(1);
  });

  it('maps a 401 session probe to sign-in without signalling a session end', async () => {
    const { transport } = recordingTransport((url) =>
      url.endsWith('/meta') ? json(200, meta()) : apiError(401, 'unauthenticated'),
    );
    setTransport(transport);
    setCsrfToken('revoked');
    expect(await loadBoot()).toMatchObject({ kind: 'sign-in', sessionEnded: false });
  });

  it('maps a thrown fetch to unreachable', async () => {
    setTransport({
      fetch: () => Promise.reject(new TypeError('Failed to fetch')),
      openEvents: () => {
        throw new Error('unused');
      },
    });
    expect((await loadBoot()).kind).toBe('unreachable');
  });
});
