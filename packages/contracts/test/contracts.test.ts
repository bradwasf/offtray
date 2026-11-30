import { describe, expect, it } from 'vitest';
import {
  ActionRequest,
  API_PREFIX,
  ConversationListQuery,
  DEFAULT_PREFERENCES,
  Preferences,
  ProviderError,
  routes,
  ShellToServer,
  WebToShell,
} from '../src';

describe('contracts', () => {
  it('default preferences satisfy the schema and keep privacy defaults', () => {
    const prefs = Preferences.parse(DEFAULT_PREFERENCES);
    expect(prefs.remoteImages).not.toBe('always');
    expect(prefs.notifications.showSender).toBe(false);
    expect(prefs.updateChecks).toBe(false);
  });

  it('every route has a unique method and path under the versioned prefix', () => {
    expect(API_PREFIX).toBe('/api/v1');
    const seen = new Set<string>();
    for (const [name, def] of Object.entries(routes)) {
      const key = `${def.method} ${def.path}`;
      expect(seen.has(key), `duplicate route ${key} (${name})`).toBe(false);
      seen.add(key);
      expect(def.path.startsWith('/')).toBe(true);
    }
  });

  it('exactly the documented routes are reachable without a session', () => {
    const open = Object.entries(routes)
      .filter(([, def]) => def.auth !== 'session')
      .map(([name]) => name);
    expect(open.sort()).toEqual([
      'desktopExchange',
      'enroll',
      'getMeta',
      'oauthCallback',
      'passkeyLoginOptions',
      'passkeyLoginVerify',
      'recoverySignIn',
    ]);
  });

  it('rejects an action without targets', () => {
    const result = ActionRequest.safeParse({ operationId: 'op1', type: 'done' });
    expect(result.success).toBe(false);
  });

  it('parses list query strings', () => {
    const q = ConversationListQuery.parse({ view: 'inbox', unread: 'true', limit: '25' });
    expect(q.unread).toBe(true);
    expect(q.limit).toBe(25);
  });

  it('refuses non-web schemes on the shell bridge only at the URL level it can', () => {
    expect(WebToShell.safeParse({ type: 'open_external', url: 'not a url' }).success).toBe(false);
    expect(WebToShell.safeParse({ type: 'run', cmd: 'ls' }).success).toBe(false);
  });

  it('requires a full-size database key in the init message', () => {
    const init = {
      type: 'init',
      protocol: 1,
      dataDir: '/tmp/x',
      webRoot: '/tmp/w',
      databaseKey: 'short',
      blobKey: Buffer.alloc(32, 9).toString('base64'),
      bootstrapSecret: 'x'.repeat(43),
      preferredPort: 0,
      demo: true,
    };
    expect(ShellToServer.safeParse(init).success).toBe(false);
    expect(
      ShellToServer.safeParse({ ...init, databaseKey: Buffer.alloc(32, 7).toString('base64') })
        .success,
    ).toBe(true);
  });

  it('carries a retry classification on provider errors', () => {
    const err = new ProviderError('rate_limited', 'Provider quota reached', { retryAfterMs: 5000 });
    expect(err.category).toBe('rate_limited');
    expect(err.retryAfterMs).toBe(5000);
  });
});
