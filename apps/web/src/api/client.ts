import {
  API_PREFIX,
  ApiError,
  type ApiErrorCode,
  CSRF_HEADER,
  type RouteDef,
  type RouteName,
  routes,
} from '@offtray/contracts';
import type { z } from 'zod';
import { transport } from './transport';

/* ------------------------------------------------------------------- types */

type Routes = typeof routes;
type Def<N extends RouteName> = Routes[N];

type SchemaOut<S> = S extends z.ZodType ? z.output<S> : undefined;
type SchemaIn<S> = S extends z.ZodType ? z.input<S> : undefined;

export type ParamsOf<N extends RouteName> =
  Def<N> extends RouteDef<infer P, infer _Q, infer _B, infer _R> ? SchemaOut<P> : never;
/** Query values are given in their parsed form (booleans, numbers) and serialized here. */
export type QueryOf<N extends RouteName> =
  Def<N> extends RouteDef<infer _P, infer Q, infer _B, infer _R> ? Partial<SchemaOut<Q>> : never;
export type BodyOf<N extends RouteName> =
  Def<N> extends RouteDef<infer _P, infer _Q, infer B, infer _R> ? SchemaIn<B> : never;
export type ResponseOf<N extends RouteName> =
  Def<N> extends RouteDef<infer _P, infer _Q, infer _B, infer R>
    ? R extends z.ZodType
      ? z.output<R>
      : void
    : never;

type ParamsOpt<N extends RouteName> =
  ParamsOf<N> extends undefined ? { params?: undefined } : { params: ParamsOf<N> };
type QueryOpt<N extends RouteName> =
  QueryOf<N> extends Partial<undefined> ? { query?: undefined } : { query?: QueryOf<N> };
type BodyOpt<N extends RouteName> =
  BodyOf<N> extends undefined ? { body?: undefined } : { body: BodyOf<N> };

export type CallOptions<N extends RouteName> = ParamsOpt<N> &
  QueryOpt<N> &
  BodyOpt<N> & { signal?: AbortSignal };

type CallArgs<N extends RouteName> =
  object extends CallOptions<N> ? [CallOptions<N>?] : [CallOptions<N>];

/* ------------------------------------------------------------------ errors */

/** A failed API call. `status` 0 means the server could not be reached. */
export class ApiRequestError extends Error {
  readonly status: number;
  readonly code: ApiErrorCode | 'network';
  readonly requestId: string | null;
  readonly details: { path: string; message: string }[];
  readonly retryAfterSeconds: number | null;

  constructor(init: {
    status: number;
    code: ApiErrorCode | 'network';
    message: string;
    requestId?: string | null;
    details?: { path: string; message: string }[];
    retryAfterSeconds?: number | null;
  }) {
    super(init.message);
    this.name = 'ApiRequestError';
    this.status = init.status;
    this.code = init.code;
    this.requestId = init.requestId ?? null;
    this.details = init.details ?? [];
    this.retryAfterSeconds = init.retryAfterSeconds ?? null;
  }

  get isNetwork(): boolean {
    return this.code === 'network';
  }
}

export function isApiError(e: unknown, code?: ApiRequestError['code']): e is ApiRequestError {
  return e instanceof ApiRequestError && (code === undefined || e.code === code);
}

/** Display-safe message for any thrown value. Never includes mail content. */
export function errorMessage(e: unknown): string {
  if (e instanceof ApiRequestError) {
    if (e.code === 'network') return 'Can’t reach the mail server.';
    return e.message || 'Something went wrong.';
  }
  return 'Something went wrong.';
}

/* ----------------------------------------------------------------- session */

let csrfToken: string | null = null;
const unauthenticatedListeners = new Set<() => void>();

export function setCsrfToken(token: string | null): void {
  csrfToken = token;
}

/** Called whenever the server answers 401: the UI switches to its signed-out state. */
export function onUnauthenticated(listener: () => void): () => void {
  unauthenticatedListeners.add(listener);
  return () => unauthenticatedListeners.delete(listener);
}

/** Response validation runs in development, tests and fake-API builds; production trusts the contract. */
export const VALIDATE_RESPONSES =
  import.meta.env.DEV || import.meta.env.MODE === 'test' || import.meta.env.VITE_FAKE_API === '1';

/* --------------------------------------------------------------- building */

export function buildPath(path: string, params: Record<string, unknown> | undefined): string {
  return path.replace(/:([A-Za-z]+)/g, (_, key: string) => {
    const v = params?.[key];
    if (typeof v !== 'string' || v.length === 0) throw new Error(`missing path parameter ${key}`);
    return encodeURIComponent(v);
  });
}

export function buildQuery(query: Record<string, unknown> | undefined): string {
  if (!query) return '';
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) {
    if (v === undefined || v === null) continue;
    if (typeof v === 'boolean' || typeof v === 'number' || typeof v === 'string')
      sp.set(k, String(v));
  }
  const s = sp.toString();
  return s ? `?${s}` : '';
}

export function routeUrl<N extends RouteName>(
  name: N,
  params?: Record<string, unknown>,
  query?: Record<string, unknown>,
): string {
  const def = routes[name] as RouteDef;
  return `${API_PREFIX}${buildPath(def.path, params)}${buildQuery(query)}`;
}

async function parseError(res: Response): Promise<ApiRequestError> {
  let payload: unknown;
  try {
    payload = await res.json();
  } catch {
    payload = null;
  }
  const parsed = ApiError.safeParse(payload);
  if (parsed.success) {
    const e = parsed.data.error;
    return new ApiRequestError({
      status: res.status,
      code: e.code,
      message: e.message,
      requestId: e.requestId,
      details: e.details,
      retryAfterSeconds: e.retryAfterSeconds ?? null,
    });
  }
  return new ApiRequestError({
    status: res.status,
    code:
      res.status === 401 ? 'unauthenticated' : res.status >= 500 ? 'internal' : 'validation_failed',
    message: `Request failed (${res.status}).`,
  });
}

/* -------------------------------------------------------------------- call */

let sessionRefresher: (() => Promise<void>) | null = null;

/** Registered by the session bootstrap so a rotated CSRF token can be recovered once. */
export function setSessionRefresher(fn: (() => Promise<void>) | null): void {
  sessionRefresher = fn;
}

async function send(
  def: RouteDef,
  url: string,
  init: { body?: BodyInit; headers: Record<string, string>; signal?: AbortSignal },
): Promise<Response> {
  const headers: Record<string, string> = { accept: 'application/json', ...init.headers };
  if (def.method !== 'GET' && csrfToken) headers[CSRF_HEADER] = csrfToken;
  try {
    return await transport().fetch(url, {
      method: def.method,
      headers,
      body: init.body,
      credentials: 'same-origin',
      cache: 'no-store',
      signal: init.signal,
    });
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    throw new ApiRequestError({ status: 0, code: 'network', message: 'Network unavailable.' });
  }
}

async function finish<N extends RouteName>(def: RouteDef, res: Response): Promise<ResponseOf<N>> {
  if (!res.ok) {
    const err = await parseError(res);
    // Only a session route answering 401 means "this device's session ended".
    // Public routes (sign-in, enrolment) answer 401 for a wrong code.
    if (err.status === 401 && def.auth === 'session')
      for (const l of [...unauthenticatedListeners]) l();
    throw err;
  }
  if (!def.response || res.status === 204) return undefined as ResponseOf<N>;
  const json: unknown = await res.json();
  if (!VALIDATE_RESPONSES) return json as ResponseOf<N>;
  const checked = def.response.safeParse(json);
  if (!checked.success) {
    throw new ApiRequestError({
      status: res.status,
      code: 'internal',
      message: `Response did not match the contract: ${checked.error.issues
        .slice(0, 3)
        .map((i) => `${i.path.join('.')} ${i.message}`)
        .join('; ')}`,
    });
  }
  return checked.data as ResponseOf<N>;
}

/**
 * Calls one route of the contract table. Path params are encoded, query values
 * serialized, JSON bodies sent with the CSRF header on non-GET requests and
 * responses validated against the route's Zod schema in dev/test.
 */
export async function call<N extends RouteName>(
  name: N,
  ...args: CallArgs<N>
): Promise<ResponseOf<N>> {
  const opts = (args[0] ?? {}) as {
    params?: Record<string, unknown>;
    query?: Record<string, unknown>;
    body?: unknown;
    signal?: AbortSignal;
  };
  const def = routes[name] as RouteDef;
  if (VALIDATE_RESPONSES && def.body && opts.body !== undefined) {
    const ok = def.body.safeParse(opts.body);
    if (!ok.success) {
      throw new ApiRequestError({
        status: 0,
        code: 'validation_failed',
        message: `Request for ${name} did not match the contract.`,
      });
    }
  }
  const url = routeUrl(name, opts.params, opts.query);
  const exec = () =>
    send(def, url, {
      body: opts.body === undefined ? undefined : JSON.stringify(opts.body),
      headers: opts.body === undefined ? {} : { 'content-type': 'application/json' },
      signal: opts.signal,
    });
  let res = await exec();
  if (res.status === 403 && def.method !== 'GET' && sessionRefresher) {
    const err = await parseError(res.clone());
    if (err.code === 'csrf_failed') {
      await sessionRefresher();
      res = await exec();
    }
  }
  return finish<N>(def, res);
}

/** Raw upload for `addDraftAttachment`: the body is the file bytes. */
export async function uploadDraftAttachment(
  draftId: string,
  file: Blob & { name?: string },
  signal?: AbortSignal,
): Promise<ResponseOf<'addDraftAttachment'>> {
  const def = routes.addDraftAttachment as RouteDef;
  const url = routeUrl('addDraftAttachment', { draftId });
  const res = await send(def, url, {
    body: file,
    headers: {
      'content-type': file.type || 'application/octet-stream',
      'x-filename': encodeURIComponent(file.name ?? 'attachment'),
    },
    signal,
  });
  return finish<'addDraftAttachment'>(def, res);
}

/** URL of an attachment download; fetched with the session cookie by the browser itself. */
export function attachmentUrl(messageId: string, attachmentId: string, inline = false): string {
  return routeUrl(
    'getAttachment',
    { messageId, attachmentId },
    inline ? { inline: true } : undefined,
  );
}
