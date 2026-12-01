/**
 * The test side's view of the HTTP API: every call goes through the route
 * table of `@offtray/contracts` and every JSON response of the REAL server
 * (real engine, demo mode) is validated against the route's Zod schema, the
 * source of truth the OpenAPI document is generated from. A drift between
 * what the engine produces and the contract fails the test that hit it.
 *
 * Requests use the browser context's own cookie jar (`context.request`), so
 * a session created here is the session the page uses, and they carry the
 * same `Origin` and CSRF header a browser would.
 */
import {
  API_PREFIX,
  CSRF_HEADER,
  type RouteDef,
  type RouteName,
  routes,
  type SessionInfo,
} from '@offtray/contracts';
import type { APIRequestContext, APIResponse, Page } from '@playwright/test';
import type { z } from 'zod';

type Routes = typeof routes;
type Out<S> = S extends z.ZodType ? z.output<S> : undefined;
type In<S> = S extends z.ZodType ? z.input<S> : undefined;
export type ResponseOf<N extends RouteName> =
  Routes[N] extends RouteDef<infer _P, infer _Q, infer _B, infer R> ? Out<R> : never;
export type BodyOf<N extends RouteName> =
  Routes[N] extends RouteDef<infer _P, infer _Q, infer B, infer _R> ? In<B> : never;

export interface CallOptions {
  params?: Record<string, string>;
  query?: Record<string, string | number | boolean | undefined>;
  body?: unknown;
  /** Extra headers (for example a raw upload's `x-filename`). */
  headers?: Record<string, string>;
  /** Raw body bytes instead of JSON. */
  data?: Buffer;
}

/** Routes whose real responses were validated in this worker (reported by the contract spec). */
export const validatedRoutes = new Set<RouteName>();

export class ApiError extends Error {
  constructor(
    readonly route: RouteName,
    readonly status: number,
    readonly body: unknown,
  ) {
    super(`${route} answered ${status}: ${JSON.stringify(body)}`);
  }
  get code(): string | undefined {
    return (this.body as { error?: { code?: string } } | null)?.error?.code;
  }
}

export function routePath(
  name: RouteName,
  params?: Record<string, string>,
  query?: CallOptions['query'],
): string {
  const def = routes[name] as RouteDef;
  const path = def.path.replace(/:([A-Za-z]+)/g, (_, key: string) => {
    const v = params?.[key];
    if (!v) throw new Error(`missing path parameter ${key}`);
    return encodeURIComponent(v);
  });
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) if (v !== undefined) sp.set(k, String(v));
  const qs = sp.toString();
  return `${API_PREFIX}${path}${qs ? `?${qs}` : ''}`;
}

export class Api {
  csrf: string | null = null;

  constructor(
    readonly request: APIRequestContext,
    readonly origin: string,
  ) {}

  /** The raw response (no validation, no throwing). */
  async raw(name: RouteName, opts: CallOptions = {}): Promise<APIResponse> {
    const def = routes[name] as RouteDef;
    const headers: Record<string, string> = {
      accept: 'application/json',
      origin: this.origin,
      ...opts.headers,
    };
    // The session token goes with EVERY session request (GET too): the
    // cookie alone never authenticates.
    if (def.auth === 'session' && this.csrf) headers[CSRF_HEADER] = this.csrf;
    let data: string | Buffer | undefined;
    if (opts.data) data = opts.data;
    else if (opts.body !== undefined) {
      headers['content-type'] = 'application/json';
      data = JSON.stringify(opts.body);
    }
    return this.request.fetch(`${this.origin}${routePath(name, opts.params, opts.query)}`, {
      method: def.method,
      headers,
      data,
      failOnStatusCode: false,
      maxRedirects: 0,
    });
  }

  /** Calls a route; throws `ApiError` on a non-2xx answer; validates the JSON response. */
  async call<N extends RouteName>(name: N, opts: CallOptions = {}): Promise<ResponseOf<N>> {
    const res = await this.raw(name, opts);
    const def = routes[name] as RouteDef;
    const text = await res.text();
    const json: unknown = text ? JSON.parse(text) : undefined;
    if (!res.ok()) throw new ApiError(name, res.status(), json);
    if (!def.response || res.status() === 204) return undefined as ResponseOf<N>;
    const parsed = def.response.safeParse(json);
    if (!parsed.success) {
      throw new Error(
        `CONTRACT DRIFT: ${name} response does not match the contract: ${parsed.error.issues
          .slice(0, 5)
          .map((i) => `${i.path.join('.')}: ${i.message}`)
          .join('; ')}`,
      );
    }
    validatedRoutes.add(name);
    return parsed.data as ResponseOf<N>;
  }

  /** Re-reads the session (needs the session token already). */
  async refreshSession(): Promise<SessionInfo> {
    const s = await this.call('getSession');
    this.csrf = s.csrfToken;
    return s;
  }

  /** Adopts the session token the page keeps (after the UI signed in). */
  async adoptFromPage(page: Page): Promise<SessionInfo> {
    this.csrf = await page.evaluate(() => localStorage.getItem('offtray.session.v1'));
    return this.refreshSession();
  }

  /** Claims the server with the console code (creates the owner's first session). */
  async enroll(code: string, deviceName = 'E2E browser'): Promise<SessionInfo> {
    const s = await this.call('enroll', { body: { code, deviceName } });
    this.csrf = s.csrfToken;
    return s;
  }
}
