/**
 * What to show when the UI starts: decided from the public `getMeta` and the
 * session probe. `resolveBoot` is pure and unit-tested; `loadBoot` performs
 * the two requests and classifies their outcomes.
 */
import { ApiError, type RouteDef, routes, ServerMeta, SessionInfo } from '@offtray/contracts';
import { call, isApiError, routeUrl, sessionToken } from '../api/client';
import { transport } from '../api/transport';
import { isMacShell } from '../lib/shell';
import { CLIENT_API_VERSION } from './identity';

export type MetaOutcome =
  | { kind: 'ok'; meta: ServerMeta }
  /** The request never got an HTTP answer. */
  | { kind: 'network' }
  /** An Offtray server answered with a server-side error (5xx). */
  | { kind: 'server-error'; status: number }
  /** Something answered, but not an Offtray server (HTML, other JSON, a 404 without our error shape). */
  | { kind: 'foreign' }
  /** An Offtray server that speaks a different API version or shape. */
  | { kind: 'incompatible'; serverApiVersion: string | null; serverVersion: string | null };

export type SessionOutcome =
  | { kind: 'ok'; session: SessionInfo }
  | { kind: 'none' }
  | { kind: 'network' }
  | { kind: 'server-error'; status: number };

export type BootState =
  | { kind: 'loading' }
  | { kind: 'offline' }
  | { kind: 'unreachable' }
  | { kind: 'server-error'; status: number }
  | { kind: 'foreign' }
  | {
      kind: 'incompatible';
      serverApiVersion: string | null;
      serverVersion: string | null;
    }
  /** No owner yet: the first-run setup, starting with claiming the server. */
  | { kind: 'setup'; meta: ServerMeta }
  /** The desktop app should have signed this window in but didn't. */
  | { kind: 'desktop-signed-out'; meta: ServerMeta }
  | { kind: 'sign-in'; meta: ServerMeta; sessionEnded: boolean }
  | { kind: 'signed-in'; meta: ServerMeta; session: SessionInfo };

export function resolveBoot(
  meta: MetaOutcome,
  session: SessionOutcome,
  env: { online: boolean; sessionEnded?: boolean; inShell?: boolean },
): BootState {
  switch (meta.kind) {
    case 'network':
      return env.online ? { kind: 'unreachable' } : { kind: 'offline' };
    case 'server-error':
      return { kind: 'server-error', status: meta.status };
    case 'foreign':
      return { kind: 'foreign' };
    case 'incompatible':
      return {
        kind: 'incompatible',
        serverApiVersion: meta.serverApiVersion,
        serverVersion: meta.serverVersion,
      };
    case 'ok':
      break;
  }
  const m = meta.meta;
  if (m.apiVersion !== CLIENT_API_VERSION)
    return { kind: 'incompatible', serverApiVersion: m.apiVersion, serverVersion: m.serverVersion };
  switch (session.kind) {
    case 'network':
      return env.online ? { kind: 'unreachable' } : { kind: 'offline' };
    case 'server-error':
      return { kind: 'server-error', status: session.status };
    case 'ok':
      if (session.session.apiVersion !== CLIENT_API_VERSION)
        return {
          kind: 'incompatible',
          serverApiVersion: session.session.apiVersion,
          serverVersion: session.session.serverVersion,
        };
      return { kind: 'signed-in', meta: m, session: session.session };
    case 'none':
      // A desktop-host server's own app signs its window in itself (and
      // provides the session token). A desktop window connected to a
      // headless server (client mode) signs in like a browser.
      if (m.mode === 'desktop-host' && env.inShell && !env.sessionEnded)
        return { kind: 'desktop-signed-out', meta: m };
      if (m.setup === 'needs_owner') {
        // A desktop-host server is claimed by its desktop app, not with a console code.
        if (m.mode === 'desktop-host') return { kind: 'desktop-signed-out', meta: m };
        return { kind: 'setup', meta: m };
      }
      return { kind: 'sign-in', meta: m, sessionEnded: env.sessionEnded ?? false };
  }
}

/* ------------------------------------------------------------------ loading */

/** Classifies the raw `/meta` answer. Always validated, also in production builds. */
export async function classifyMetaResponse(res: Response): Promise<MetaOutcome> {
  let body: unknown = null;
  const type = res.headers.get('content-type') ?? '';
  if (type.includes('json')) {
    try {
      body = await res.json();
    } catch {
      return { kind: 'foreign' };
    }
  }
  if (!res.ok) {
    // An Offtray server always answers errors with its own error shape.
    const ours = ApiError.safeParse(body).success;
    if (res.status >= 500)
      return ours ? { kind: 'server-error', status: res.status } : { kind: 'foreign' };
    // An Offtray server without /meta is an older one.
    if (ours && res.status === 404)
      return { kind: 'incompatible', serverApiVersion: null, serverVersion: null };
    return ours ? { kind: 'server-error', status: res.status } : { kind: 'foreign' };
  }
  if (!body || typeof body !== 'object') return { kind: 'foreign' };
  const record = body as Record<string, unknown>;
  if (record.product !== 'offtray') return { kind: 'foreign' };
  const parsed = ServerMeta.safeParse(body);
  if (!parsed.success || parsed.data.apiVersion !== CLIENT_API_VERSION) {
    return {
      kind: 'incompatible',
      serverApiVersion: typeof record.apiVersion === 'string' ? record.apiVersion : null,
      serverVersion: typeof record.serverVersion === 'string' ? record.serverVersion : null,
    };
  }
  return { kind: 'ok', meta: parsed.data };
}

export async function fetchMeta(signal?: AbortSignal): Promise<MetaOutcome> {
  const def = routes.getMeta as RouteDef;
  let res: Response;
  try {
    res = await transport().fetch(routeUrl('getMeta'), {
      method: def.method,
      headers: { accept: 'application/json' },
      credentials: 'same-origin',
      cache: 'no-store',
      signal,
    });
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    return { kind: 'network' };
  }
  return classifyMetaResponse(res);
}

export async function fetchSession(signal?: AbortSignal): Promise<SessionOutcome> {
  // Without the session token this device is signed out, whatever cookie it
  // holds: the cookie alone never authenticates.
  if (!sessionToken()) return { kind: 'none' };
  try {
    const session = await call('getSession', { signal });
    const parsed = SessionInfo.safeParse(session);
    return parsed.success
      ? { kind: 'ok', session: parsed.data }
      : { kind: 'server-error', status: 200 };
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    if (isApiError(e, 'unauthenticated')) return { kind: 'none' };
    if (isApiError(e, 'network')) return { kind: 'network' };
    return { kind: 'server-error', status: isApiError(e) ? e.status : 0 };
  }
}

export async function loadBoot(
  opts: { sessionEnded?: boolean; signal?: AbortSignal } = {},
): Promise<BootState> {
  const meta = await fetchMeta(opts.signal);
  // Without a usable meta there is nothing to sign in to; skip the session probe.
  const session: SessionOutcome =
    meta.kind === 'ok' ? await fetchSession(opts.signal) : { kind: 'none' };
  return resolveBoot(meta, session, {
    online: typeof navigator === 'undefined' || navigator.onLine !== false,
    sessionEnded: opts.sessionEnded,
    inShell: isMacShell(),
  });
}
