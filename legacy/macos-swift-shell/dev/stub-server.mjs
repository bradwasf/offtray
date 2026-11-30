#!/usr/bin/env node
// Stub of the real server, for developing and testing the macOS shell before
// apps/server exists. Plain Node, no dependencies.
//
// It speaks the desktop IPC protocol from packages/contracts/src/desktop-ipc.ts
// over stdio (NDJSON), binds 127.0.0.1, validates the Host header, implements
// GET /healthz, POST /api/v1/auth/desktop/exchange, GET /api/v1/auth/session,
// and serves a test page that exercises the shell bridge and navigation policy.
//
// Never logs secrets: the database key, bootstrap secret, cookies and secret
// values are not written to stderr.
//
// Test-only flags (the shell itself always passes only `--mode=desktop-host`):
//   --fatal=<code>          reply `fatal` with that code instead of `ready`
//   --no-ready              never send `ready` (ready-timeout tests)
//   --exit-after-ready=<ms> exit(3) that long after `ready` (crash tests)
//   --protocol-noise        emit malformed, oversized and unknown lines first
//   --strict-port           send fatal port_unavailable if the preferred port is taken
//   --ignore-shutdown       ignore `shutdown` and stdin EOF (escalation tests)

import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const STUB_VERSION = '0.0.0-stub';
const MAX_LINE = 1024 * 1024;
const PROTOCOL = 1;

const flags = new Map(
  process.argv.slice(2).map((a) => {
    const [k, ...v] = a.replace(/^--/, '').split('=');
    return [k, v.length ? v.join('=') : true];
  }),
);

const log = (...parts) =>
  process.stderr.write(`[stub ${new Date().toISOString()}] ${parts.join(' ')}\n`);
const send = (msg) => process.stdout.write(JSON.stringify(msg) + '\n');

const state = {
  init: null, // validated init without secrets
  databaseKeyLength: 0,
  bootstrapDigest: null, // sha256 of the bootstrap secret, never the secret itself
  bootstrapConsumed: false,
  port: 0,
  origin: '',
  foreignOrigin: '',
  foreignHits: 0,
  sessions: new Map(), // sha256(token) -> session
  selftest: { secrets: 'pending', invalidKeyIgnored: 'pending', sandbox: null },
  secretResults: new Map(),
  nextSecretId: 1,
  shuttingDown: false,
  unknownFromShell: 0,
};

/* ------------------------------------------------------------- stdio IPC */

let inbuf = '';
let discarding = false;
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  let rest = chunk;
  while (rest.length) {
    const nl = rest.indexOf('\n');
    if (nl === -1) {
      if (!discarding) inbuf += rest;
      if (inbuf.length > MAX_LINE) {
        log('ipc: oversized line from shell discarded');
        inbuf = '';
        discarding = true;
      }
      break;
    }
    const piece = rest.slice(0, nl);
    rest = rest.slice(nl + 1);
    if (discarding) {
      discarding = false;
      inbuf = '';
      continue;
    }
    const line = inbuf + piece;
    inbuf = '';
    if (line.trim()) handleLine(line);
  }
});
process.stdin.on('end', () => {
  if (flags.has('ignore-shutdown')) return log('ipc: stdin EOF ignored (--ignore-shutdown)');
  shutdown('stdin EOF');
});

function handleLine(line) {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    log('ipc: malformed line from shell');
    return;
  }
  if (!msg || typeof msg !== 'object' || typeof msg.type !== 'string')
    return log('ipc: message without type');
  switch (msg.type) {
    case 'init':
      return onInit(msg);
    case 'secret.result': {
      const resolve = state.secretResults.get(msg.id);
      if (resolve) {
        state.secretResults.delete(msg.id);
        resolve(msg);
      }
      return;
    }
    case 'shutdown':
      if (flags.has('ignore-shutdown')) return log('ipc: shutdown ignored (--ignore-shutdown)');
      return shutdown('shutdown message');
    default:
      state.unknownFromShell += 1;
      return log('ipc: unknown message type from shell ignored');
  }
}

const BASE64_KEY = /^[A-Za-z0-9+/_-]{43,88}={0,2}$/;

function validateInit(m) {
  const problems = [];
  if (m.protocol !== PROTOCOL) problems.push('protocol');
  if (typeof m.dataDir !== 'string' || !m.dataDir) problems.push('dataDir');
  if (typeof m.webRoot !== 'string' || !m.webRoot) problems.push('webRoot');
  if (typeof m.databaseKey !== 'string' || !BASE64_KEY.test(m.databaseKey))
    problems.push('databaseKey');
  if (
    typeof m.bootstrapSecret !== 'string' ||
    m.bootstrapSecret.length < 43 ||
    m.bootstrapSecret.length > 256
  )
    problems.push('bootstrapSecret');
  if (!Number.isInteger(m.preferredPort) || m.preferredPort < 0 || m.preferredPort > 65535)
    problems.push('preferredPort');
  if (typeof m.demo !== 'boolean') problems.push('demo');
  return problems;
}

function onInit(m) {
  if (state.init) return log('ipc: duplicate init ignored');
  const problems = validateInit(m);
  if (problems.length) {
    send({
      type: 'fatal',
      code: 'bad_init',
      message: `Invalid init fields: ${problems.join(', ')}`,
    });
    return exitSoon(2);
  }
  let dataDirMode = null;
  try {
    dataDirMode = (fs.statSync(m.dataDir).mode & 0o777).toString(8);
  } catch {
    dataDirMode = 'missing';
  }
  const keyBytes = Buffer.from(m.databaseKey.replace(/-/g, '+').replace(/_/g, '/'), 'base64');
  state.databaseKeyLength = keyBytes.length;
  keyBytes.fill(0);
  state.bootstrapDigest = crypto.createHash('sha256').update(m.bootstrapSecret, 'utf8').digest();
  state.init = {
    dataDirMode,
    webRootExists: fs.existsSync(m.webRoot),
    preferredPort: m.preferredPort,
    demo: m.demo,
    databaseKeyBytes: state.databaseKeyLength,
    bootstrapSecretLength: m.bootstrapSecret.length,
    argv: process.argv.slice(2),
    envKeys: Object.keys(process.env).sort(),
  };
  log(`ipc: init ok (preferredPort=${m.preferredPort}, demo=${m.demo})`);

  if (flags.has('fatal')) {
    send({ type: 'fatal', code: String(flags.get('fatal')), message: 'Stub configured to fail.' });
    return exitSoon(1);
  }
  if (flags.has('protocol-noise')) {
    process.stdout.write('this is not json\n');
    process.stdout.write(JSON.stringify({ type: 'badge', count: -1 }) + '\n');
    process.stdout.write(JSON.stringify({ type: 'secret.get', id: 1, key: '../escape' }) + '\n');
    process.stdout.write(JSON.stringify({ type: 'stub.unknown', payload: 1 }) + '\n');
    process.stdout.write('{"type":"notify","title":"' + 'x'.repeat(600 * 1024) + '"}\n');
  }
  listen(m.preferredPort);
}

function exitSoon(code) {
  process.stdout.write('', () => setTimeout(() => process.exit(code), 20));
}

/* ------------------------------------------------------------------ HTTP */

const mainServer = http.createServer(handleRequest);
const foreignServer = http.createServer((req, res) => {
  // A second loopback origin. Any hit here means a shell layer failed.
  state.foreignHits += 1;
  log(`foreign: hit (${req.method})`);
  res.writeHead(200, { 'content-type': 'text/html' });
  res.end('<!doctype html><title>foreign</title><p>foreign origin</p>');
});

function listen(preferred) {
  const tryListen = (port) =>
    new Promise((resolve, reject) => {
      const onError = (err) => {
        mainServer.off('listening', onListening);
        reject(err);
      };
      const onListening = () => {
        mainServer.off('error', onError);
        resolve();
      };
      mainServer.once('error', onError);
      mainServer.once('listening', onListening);
      mainServer.listen({ host: '127.0.0.1', port });
    });

  (async () => {
    try {
      await tryListen(preferred);
    } catch (err) {
      if (preferred !== 0 && err.code === 'EADDRINUSE' && !flags.has('strict-port')) {
        log('http: preferred port busy, using a free port');
        await tryListen(0);
      } else {
        send({
          type: 'fatal',
          code: 'port_unavailable',
          message: 'The preferred port is not available.',
        });
        return exitSoon(1);
      }
    }
    await new Promise((r) => foreignServer.listen({ host: '127.0.0.1', port: 0 }, r));
    state.port = mainServer.address().port;
    state.origin = `http://127.0.0.1:${state.port}`;
    state.foreignOrigin = `http://127.0.0.1:${foreignServer.address().port}`;
    state.selftest.sandbox = sandboxProbe();
    state.selftest.nativeAddon = nativeAddonProbe();
    log(`http: listening on ${state.origin}`);
    if (flags.has('no-ready')) return log('ipc: not sending ready (--no-ready)');
    send({
      type: 'ready',
      protocol: PROTOCOL,
      port: state.port,
      origin: state.origin,
      serverVersion: STUB_VERSION,
    });
    send({ type: 'stub.hello' }); // unknown type: the shell must ignore it
    runSecretSelftest().catch((e) => log('selftest error', e.message));
    send({ type: 'badge', count: 3 });
    send({ type: 'notify', title: 'Stub server ready', body: '' });
    if (flags.has('exit-after-ready')) {
      setTimeout(
        () => {
          log('exiting on purpose (--exit-after-ready)');
          process.exit(3);
        },
        Number(flags.get('exit-after-ready')) || 0,
      );
    }
  })().catch((e) => {
    send({ type: 'fatal', code: 'internal', message: 'Stub failed to start.' });
    log('startup failed', e.message);
    exitSoon(1);
  });
}

// Non-destructive check whether this process runs inside an App Sandbox:
// exclusive-create (then immediately remove) a randomly named file in a
// world-writable system temp directory that the sandbox does not grant.
function sandboxProbe() {
  const probe = path.join(
    '/private/var/tmp',
    `.shm-sandbox-probe-${crypto.randomBytes(6).toString('hex')}`,
  );
  try {
    const fd = fs.openSync(probe, 'wx', 0o600);
    fs.closeSync(fd);
    fs.unlinkSync(probe);
    return { sandboxed: false };
  } catch (e) {
    return { sandboxed: e.code === 'EPERM' || e.code === 'EACCES', code: e.code };
  }
}

// Optional: if a `native-probe.node` sits beside this file (a minimal N-API
// addon), load it to show that signed native addons load under the hardened
// runtime and the inherited sandbox.
function nativeAddonProbe() {
  const probe = path.join(path.dirname(fileURLToPath(import.meta.url)), 'native-probe.node');
  if (!fs.existsSync(probe)) return null;
  try {
    createRequire(import.meta.url)(probe);
    return { loaded: true };
  } catch (e) {
    return { loaded: false, code: String(e.code || 'error') };
  }
}

function secretRequest(type, key, value) {
  const id = state.nextSecretId++;
  return new Promise((resolve) => {
    state.secretResults.set(id, resolve);
    send(value === undefined ? { type, id, key } : { type, id, key, value });
    setTimeout(() => {
      if (state.secretResults.delete(id)) resolve(null);
    }, 1500);
  });
}

async function runSecretSelftest() {
  const key = `stub/selftest-${crypto.randomBytes(4).toString('hex')}`;
  const value = crypto.randomBytes(24).toString('base64');
  const steps = {};
  steps.set = (await secretRequest('secret.set', key, value))?.ok === true;
  const got = await secretRequest('secret.get', key);
  steps.getMatches = got?.ok === true && got.value === value;
  steps.delete = (await secretRequest('secret.delete', key))?.ok === true;
  const gone = await secretRequest('secret.get', key);
  steps.getAfterDelete = gone?.ok === true && gone.value === null;
  state.selftest.secrets = Object.values(steps).every(Boolean) ? 'ok' : 'failed';
  state.selftest.secretSteps = steps;
  // The shell must drop a request with an invalid key without answering.
  const invalid = await secretRequest('secret.get', 'Bad Key/../x');
  state.selftest.invalidKeyIgnored = invalid === null ? 'ok' : 'failed';
  log(
    `selftest: secrets=${state.selftest.secrets} invalidKeyIgnored=${state.selftest.invalidKeyIgnored}`,
  );
}

const json = (res, status, body, headers = {}) => {
  res.writeHead(status, {
    'content-type': 'application/json',
    'cache-control': 'no-store',
    ...headers,
  });
  res.end(JSON.stringify(body));
};

function parseCookies(header) {
  const out = {};
  for (const part of (header || '').split(';')) {
    const i = part.indexOf('=');
    if (i > 0) out[part.slice(0, i).trim()] = part.slice(i + 1).trim();
  }
  return out;
}

const digest = (s) => crypto.createHash('sha256').update(s, 'utf8').digest();

function sessionFor(req) {
  const token = parseCookies(req.headers.cookie).shm_session;
  if (!token) return null;
  const s = state.sessions.get(digest(token).toString('hex'));
  if (!s || Date.parse(s.expiresAt) < Date.now()) return null;
  return s;
}

function readBody(req, limit) {
  return new Promise((resolve, reject) => {
    let size = 0;
    const chunks = [];
    req.on('data', (c) => {
      size += c.length;
      if (size > limit) {
        reject(new Error('too large'));
        req.destroy();
      } else chunks.push(c);
    });
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

function sessionInfo(s) {
  return {
    sessionId: s.sessionId,
    deviceName: s.deviceName,
    kind: 'desktop',
    csrfToken: s.csrfToken,
    expiresAt: s.expiresAt,
    serverVersion: STUB_VERSION,
    apiVersion: 'v1',
    mode: 'desktop-host',
    demo: Boolean(state.init?.demo),
  };
}

async function handleRequest(req, res) {
  // DNS-rebinding defence: Host must be exactly our own loopback origin.
  if (req.headers.host !== `127.0.0.1:${state.port}`)
    return json(res, 421, { error: 'misdirected_request' });
  const url = new URL(req.url, state.origin);
  const route = `${req.method} ${url.pathname}`;

  if (route === 'GET /healthz') return json(res, 200, { status: 'ok' });

  if (route === 'POST /api/v1/auth/desktop/exchange') {
    if (req.headers.origin && req.headers.origin !== state.origin)
      return json(res, 403, { error: 'bad_origin' });
    let body;
    try {
      body = JSON.parse(await readBody(req, 4096));
    } catch {
      return json(res, 400, { error: 'bad_request' });
    }
    const secret = typeof body?.bootstrapSecret === 'string' ? body.bootstrapSecret : '';
    const deviceName = typeof body?.deviceName === 'string' ? body.deviceName : '';
    const ok =
      !state.bootstrapConsumed &&
      state.bootstrapDigest &&
      secret.length >= 32 &&
      secret.length <= 256 &&
      crypto.timingSafeEqual(digest(secret), state.bootstrapDigest);
    if (!ok || deviceName.length < 1 || deviceName.length > 64) {
      log('auth: desktop exchange rejected');
      return json(res, 401, { error: 'unauthorized' });
    }
    state.bootstrapConsumed = true; // single use
    const token = crypto.randomBytes(32).toString('base64url');
    const session = {
      sessionId: crypto.randomBytes(12).toString('base64url'),
      deviceName,
      csrfToken: crypto.randomBytes(24).toString('base64url'),
      expiresAt: new Date(Date.now() + 12 * 3600 * 1000).toISOString(),
    };
    state.sessions.set(digest(token).toString('hex'), session);
    log('auth: desktop exchange accepted');
    return json(res, 200, sessionInfo(session), {
      'set-cookie': `shm_session=${token}; Path=/; HttpOnly; SameSite=Strict`,
    });
  }

  if (route === 'GET /api/v1/auth/session') {
    const s = sessionFor(req);
    return s ? json(res, 200, sessionInfo(s)) : json(res, 401, { error: 'unauthorized' });
  }

  if (url.pathname.startsWith('/api/v1/')) {
    const s = sessionFor(req);
    if (!s) return json(res, 401, { error: 'unauthorized' });
    if (route === 'GET /api/v1/stub/selftest') {
      return json(res, 200, {
        ...state.selftest,
        init: state.init,
        unknownFromShell: state.unknownFromShell,
      });
    }
    if (route === 'GET /api/v1/stub/attachment') {
      res.writeHead(200, {
        'content-type': 'text/plain; charset=utf-8',
        'content-disposition': 'attachment; filename="example-attachment.txt"',
        'x-content-type-options': 'nosniff',
        'cache-control': 'no-store',
      });
      return res.end('Synthetic attachment from the stub server.\n');
    }
    return json(res, 404, { error: 'not_found' });
  }

  if (route === 'GET /__stub/foreign-hits') return json(res, 200, { hits: state.foreignHits });

  const csp = [
    "default-src 'self'",
    "script-src 'self'",
    "style-src 'self'",
    // The foreign origin is allowed here ON PURPOSE: the test must prove that
    // the shell's own layers (navigation policy, content rules) block it.
    `img-src 'self' data: ${state.foreignOrigin}`,
    `connect-src 'self' ${state.foreignOrigin}`,
    `frame-src 'self' ${state.foreignOrigin}`,
    `form-action 'self' ${state.foreignOrigin}`,
    "base-uri 'none'",
    "object-src 'none'",
  ].join('; ');
  const page = (type, body) => {
    res.writeHead(200, {
      'content-type': type,
      'content-security-policy': csp,
      'x-content-type-options': 'nosniff',
      'cache-control': 'no-store',
    });
    res.end(body);
  };
  if (route === 'GET /' || route === 'GET /index.html')
    return page('text/html; charset=utf-8', indexHtml());
  if (route === 'GET /app.css') return page('text/css', APP_CSS);
  if (route === 'GET /app.js') return page('text/javascript', APP_JS);
  if (route === 'GET /frame.html') return page('text/html; charset=utf-8', FRAME_HTML);
  if (route === 'GET /frame.js') return page('text/javascript', FRAME_JS);
  if (route === 'GET /favicon.ico') {
    res.writeHead(204);
    return res.end();
  }
  if (req.method === 'POST' && url.pathname === '/form-target')
    return page('text/html', '<p>posted</p>');
  return json(res, 404, { error: 'not_found' });
}

/* ------------------------------------------------------------- test page */

function indexHtml() {
  const F = state.foreignOrigin;
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="stub-foreign-origin" content="${F}">
<title>Shell test page</title>
<link rel="stylesheet" href="/app.css">
</head><body>
<header class="titlebar">Shell test page (stub server ${STUB_VERSION})</header>
<main>
<section><h2>State</h2>
<dl>
<dt>Session</dt><dd id="session">checking…</dd>
<dt>window.__SHELL__</dt><dd id="shell">…</dd>
<dt>Shell commands received</dt><dd id="commands">none</dd>
</dl></section>
<section><h2>Bridge</h2>
<button id="btn-open-external">open_external https://example.com/</button>
<button id="btn-host-settings">show_host_settings</button>
<button id="btn-invalid">Post invalid payloads</button>
<button id="btn-subframe">Post from same-origin subframe</button>
</section>
<section><h2>Navigation policy</h2>
<p><a id="link-external" href="https://example.com/">External link (https)</a></p>
<p><a id="link-blank" href="https://example.org/" target="_blank">External link, target=_blank</a></p>
<p><a id="link-mailto" href="mailto:someone@example.com">mailto: link</a></p>
<p><a id="link-js" href="javascript:void(document.title='javascript link ran')">javascript: link (blocked by CSP and policy)</a></p>
<p><a id="link-file" href="file:///System/Library/CoreServices/SystemVersion.plist">file: link</a></p>
<p><a id="link-custom" href="x-custom-scheme://example">custom scheme link</a></p>
<p><a id="link-download" href="/api/v1/stub/attachment" download>Download attachment</a></p>
<button id="btn-window-open">window.open(foreign)</button>
<button id="btn-iframe">Cross-origin iframe</button>
<button id="btn-nav">Navigate main frame to foreign origin</button>
<form id="form-foreign" method="post" action="${F}/form"><input type="hidden" name="x" value="1"><button>Form post to foreign origin</button></form>
<p>Foreign image: <img id="img-foreign" alt="foreign" width="16" height="16"></p>
</section>
<section id="frames"></section>
</main>
<script src="/app.js"></script>
</body></html>`;
}

const APP_CSS = `
:root { color-scheme: dark; }
body { margin: 0; background: #0B0C0E; color: #E6E8EE; font: 13px -apple-system, system-ui, sans-serif; }
.titlebar { height: 38px; line-height: 38px; padding-left: 78px; color: #8A9EFF; font-weight: 600; }
main { padding: 8px 24px 24px; }
section { border-top: 1px solid #23252B; padding: 8px 0; }
a { color: #8A9EFF; }
button { background: #1A1C22; color: #E6E8EE; border: 1px solid #2C2F37; border-radius: 6px; padding: 4px 10px; margin: 2px; }
dt { color: #8B90A0; } dd { margin: 0 0 6px 0; }
iframe { width: 320px; height: 60px; border: 1px solid #2C2F37; }
`;

const APP_JS = `
'use strict';
const ORIGIN = location.origin;
const FOREIGN = document.querySelector('meta[name="stub-foreign-origin"]').content;
const S = (window.__stubState = { commands: [], session: 'unknown' });
const $ = (id) => document.getElementById(id);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function post(message) {
  try { window.webkit.messageHandlers.shell.postMessage(message); return true; } catch { return false; }
}

async function refreshSession() {
  const r = await fetch('/api/v1/auth/session', { credentials: 'same-origin' });
  S.session = r.status === 200 ? 'authenticated' : 'unauthenticated (' + r.status + ')';
  $('session').textContent = S.session;
  return r.status;
}

function render() {
  const info = window.__SHELL__;
  $('shell').textContent = info ? JSON.stringify(info) : 'absent';
  $('commands').textContent = S.commands.length ? S.commands.join(', ') : 'none';
}

window.addEventListener('shell-command', (e) => { S.commands.push(String(e.detail)); render(); });

function addFrame(src) {
  return new Promise((resolve) => {
    const f = document.createElement('iframe');
    f.addEventListener('load', () => resolve(f), { once: true });
    setTimeout(() => resolve(f), 1500);
    f.src = src;
    $('frames').appendChild(f);
  });
}

const INVALID_PAYLOADS = [
  'a string', 42, null, [1, 2], {},
  { type: 'bogus' },
  { type: 'ui_ready', extra: 1 },
  { type: 'open_external' },
  { type: 'open_external', url: 42 },
  { type: 'open_external', url: 'javascript:alert(1)' },
  { type: 'open_external', url: 'file:///etc/hosts' },
  { type: 'open_external', url: 'data:text/html,hello' },
  { type: 'open_external', url: 'x-custom-scheme://example' },
  { type: 'open_external', url: 'https://user:password@example.com/' },
  { type: 'open_external', url: 'https://example.com/' + 'a'.repeat(9000) },
  { type: 'show_host_settings', padding: 'x'.repeat(20000) },
];

$('btn-open-external').onclick = () => post({ type: 'open_external', url: 'https://example.com/' });
$('btn-host-settings').onclick = () => post({ type: 'show_host_settings' });
$('btn-invalid').onclick = () => INVALID_PAYLOADS.forEach(post);
$('btn-subframe').onclick = async () => { const f = await addFrame('/frame.html'); f.contentWindow.postToShell(); };
$('btn-window-open').onclick = () => { window.open(FOREIGN + '/popup'); };
$('btn-iframe').onclick = () => addFrame(FOREIGN + '/frame');
$('btn-nav').onclick = () => { location.href = FOREIGN + '/navigate'; };
$('img-foreign').src = FOREIGN + '/pixel.png';

// Automated run used by the shell's --smoke-test.
window.__stubSmoke = async function () {
  const r = {};
  r.sessionStatus = await refreshSession();
  r.selftest = await (await fetch('/api/v1/stub/selftest')).json();
  const info = window.__SHELL__;
  r.shell = info ? { platform: info.platform, version: info.version, frozen: Object.isFrozen(info) } : null;
  try { window.__SHELL__ = { platform: 'tampered' }; } catch {}
  r.shellTamperResisted = !!window.__SHELL__ && window.__SHELL__.platform === 'macos';

  const sub = await addFrame('/frame.html');
  r.subframeHasShell = typeof sub.contentWindow.__SHELL__ !== 'undefined';
  r.subframeBridgePosted = sub.contentWindow.postToShell();

  r.foreignImage = await new Promise((res) => {
    const i = new Image();
    i.onload = () => res('loaded'); i.onerror = () => res('blocked');
    i.src = FOREIGN + '/pixel.png?smoke'; setTimeout(() => res('timeout'), 3000);
  });
  r.dataImage = await new Promise((res) => {
    const i = new Image();
    i.onload = () => res('loaded'); i.onerror = () => res('blocked');
    i.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
    setTimeout(() => res('timeout'), 3000);
  });
  r.foreignFetch = await fetch(FOREIGN + '/data').then(() => 'loaded', () => 'blocked');
  await addFrame(FOREIGN + '/frame');
  r.windowOpen = window.open(FOREIGN + '/popup') === null ? 'denied' : 'opened';
  r.windowOpenJavascript = window.open('javascript:void(0)') === null ? 'denied' : 'opened';

  INVALID_PAYLOADS.forEach(post);
  r.invalidPayloadsPosted = INVALID_PAYLOADS.length;
  // Valid message but no real user input happened: the shell must refuse it.
  post({ type: 'open_external', url: 'https://example.com/' });
  r.uiReadyPosted = post({ type: 'ui_ready' });

  // Let the download start before the next main-frame navigation supersedes it.
  $('link-download').click();
  await sleep(800);
  $('link-external').click();   // synthetic click: no user activation
  $('link-file').click();
  $('link-custom').click();
  $('form-foreign').submit();
  await sleep(300);
  location.href = FOREIGN + '/navigate';
  await sleep(900);

  r.foreignHits = (await (await fetch('/__stub/foreign-hits')).json()).hits;
  r.stillOnOrigin = location.origin === ORIGIN;
  r.title = document.title;
  return r;
};

refreshSession().then(() => { render(); post({ type: 'ui_ready' }); });
render();
`;

const FRAME_HTML = `<!doctype html><html><head><meta charset="utf-8"><title>subframe</title></head>
<body style="background:#111;color:#ccc;font:12px sans-serif">same-origin subframe<script src="/frame.js"></script></body></html>`;

const FRAME_JS = `
window.postToShell = function () {
  try { window.webkit.messageHandlers.shell.postMessage({ type: 'show_host_settings' }); return true; } catch { return false; }
};
`;

/* -------------------------------------------------------------- shutdown */

function shutdown(reason) {
  if (state.shuttingDown) return;
  state.shuttingDown = true;
  log(`shutting down (${reason})`);
  const done = () => process.stdout.write('', () => process.exit(0));
  let pending = 2;
  const one = () => (--pending === 0 ? done() : null);
  for (const s of [mainServer, foreignServer]) {
    if (s.listening) {
      s.closeAllConnections?.();
      s.close(one);
    } else one();
  }
  setTimeout(done, 1500).unref();
}

process.on('SIGTERM', () =>
  flags.has('ignore-shutdown') ? log('SIGTERM ignored (--ignore-shutdown)') : shutdown('SIGTERM'),
);
log(`started (pid ${process.pid}), waiting for init`);
