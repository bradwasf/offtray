// Page-side helpers for the app's automated checks against the real web UI.
// Run by the app itself (WKWebView callAsyncJavaScript, main frame, page
// world) as `<this file>; return JSON.stringify(await H[name](...args))`.
// They read the DOM, click the UI the way an owner would, and call the
// same-origin API with the page's own session. Results carry counts and
// booleans only: no mail content, names or addresses.
'use strict';
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(pred, ms, interval = 100) {
  const end = Date.now() + ms;
  for (;;) {
    try {
      const v = await pred();
      if (v) return v;
    } catch (_) {
      /* keep polling */
    }
    if (Date.now() > end) return null;
    await sleep(interval);
  }
}

// The web UI keeps a browser sign-in's session token here (apps/web
// `SESSION_TOKEN_KEY`); in host mode the app hands it to the main frame.
const UI_TOKEN_KEY = 'offtray.session.v1';

// The session token, sent as the server requires on every session route:
// the app's (host mode), else the one the UI stored after signing in.
function sessionHeaders(extra) {
  const h = Object.assign({}, extra || {});
  const s = window.__OFFTRAY_SHELL__;
  let t = s && typeof s.sessionToken === 'string' ? s.sessionToken : null;
  if (!t) {
    try {
      t = localStorage.getItem(UI_TOKEN_KEY);
    } catch (_) {
      t = null;
    }
  }
  if (t) h['X-CSRF-Token'] = t;
  return h;
}

async function api(path, init) {
  const opts = Object.assign({ credentials: 'same-origin', cache: 'no-store' }, init || {});
  opts.headers = sessionHeaders(opts.headers);
  const r = await fetch('/api/v1' + path, opts);
  let body = null;
  try {
    body = await r.json();
  } catch (_) {
    body = null;
  }
  return { status: r.status, body };
}

const enc = encodeURIComponent;
const rows = () => [...document.querySelectorAll('#conversation-list [role=option][data-id]')];

function rowFor(id) {
  return document.querySelector(
    '#conversation-list [role=option][data-id="' + CSS.escape(id) + '"]',
  );
}

function press(el, x, y) {
  const init = {
    bubbles: true,
    cancelable: true,
    composed: true,
    button: 0,
    buttons: 1,
    detail: 1,
    clientX: x,
    clientY: y,
    view: window,
  };
  el.dispatchEvent(new MouseEvent('mousedown', init));
  el.dispatchEvent(new MouseEvent('mouseup', Object.assign({}, init, { buttons: 0 })));
}

const H = {
  // The bridge global and where the page is.
  async shell() {
    const s = window.__OFFTRAY_SHELL__;
    const d = Object.getOwnPropertyDescriptor(window, '__OFFTRAY_SHELL__');
    let tamper = false;
    try {
      window.__OFFTRAY_SHELL__ = {};
    } catch (_) {
      /* strict mode: assignment to a non-writable property throws */
    }
    try {
      if (s) s.post = null;
    } catch (_) {
      /* frozen */
    }
    tamper = window.__OFFTRAY_SHELL__ === s && !!s && typeof s.post === 'function';
    return {
      origin: location.origin,
      top: window.top === window,
      present: !!s,
      keys: s ? Object.keys(s).sort() : [],
      platform: s ? s.platform : null,
      version: s ? s.version : null,
      postIsFunction: !!s && typeof s.post === 'function',
      frozen: !!s && Object.isFrozen(s),
      writable: d ? d.writable : null,
      configurable: d ? d.configurable : null,
      tamperResisted: tamper,
      sessionTokenType: s ? typeof s.sessionToken : null,
      sessionTokenLength: s && typeof s.sessionToken === 'string' ? s.sessionToken.length : 0,
      dataShell: document.documentElement.dataset.shell || null,
    };
  },

  // The inbox: both demo accounts in the sidebar and a non-empty list.
  // In client mode the page holds its own token, so the API may refuse these
  // helper requests (`apiStatus`); the DOM checks do not depend on them.
  async inbox(timeoutMs) {
    const res = await api('/accounts');
    const accounts = (res.body || {}).items || [];
    const seen = await until(() => {
      const names = [...document.querySelectorAll('nav.sidebar .account-row__name')].map((e) =>
        e.textContent.trim(),
      );
      const n = rows().length;
      const all =
        accounts.length > 0
          ? accounts.every((a) => names.includes(a.displayName))
          : names.length > 0;
      return all && n > 0 ? { names: names.length, rows: n } : null;
    }, timeoutMs);
    return {
      apiStatus: res.status,
      apiAccounts: accounts.length,
      sidebarAccounts: seen
        ? seen.names
        : document.querySelectorAll('nav.sidebar .account-row__name').length,
      allAccountsInSidebar: !!seen,
      conversationRows: seen ? seen.rows : rows().length,
      screen: seen
        ? null
        : {
            app: !!document.querySelector('.app'),
            layout: (document.querySelector('.app') || { dataset: {} }).dataset.layout || null,
            heading: (document.querySelector('h1') || { textContent: '' }).textContent
              .trim()
              .slice(0, 60),
            width: window.innerWidth,
            url: location.pathname,
          },
    };
  },

  // Which boot screen the UI shows to a signed-out window: its sign-in
  // screen, or the "This window isn't signed in" message (UI text only).
  async signInScreen(timeoutMs) {
    const screen = await until(
      () => document.querySelector('.signin') || document.querySelector('.screen h1, main h1'),
      timeoutMs,
    );
    const card = document.querySelector('.signin');
    const pairing = [...document.querySelectorAll('.signin button')].some((b) =>
      /pairing code/i.test(b.textContent),
    );
    const h1 = document.querySelector('h1');
    return {
      signInScreen: !!card,
      pairingOffered: pairing,
      inbox: rows().length > 0,
      heading: screen && h1 ? h1.textContent.trim().slice(0, 60) : null,
    };
  },

  // What the sign-in form does (`POST /auth/enroll` with the pairing code,
  // then the UI keeps the session token), from the page, for when the UI
  // offers no sign-in form.
  async pairViaApi(code) {
    const r = await api('/auth/enroll', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        code: code.replace(/[^A-Za-z0-9]/g, '').toUpperCase(),
        deviceName: 'Offtray (desktop)',
      }),
    });
    let stored = false;
    if (r.status === 200 && r.body && typeof r.body.csrfToken === 'string') {
      try {
        localStorage.setItem(UI_TOKEN_KEY, r.body.csrfToken);
        stored = true;
      } catch (_) {
        stored = false;
      }
    }
    return { status: r.status, kind: r.body ? r.body.kind : null, tokenKept: stored };
  },

  async pair(code) {
    const method = [...document.querySelectorAll('.signin button')].find((b) =>
      /pairing code/i.test(b.textContent),
    );
    if (!method) return { step: 'no pairing method' };
    method.click();
    const input = await until(() => document.querySelector('.code-form input'), 5000);
    if (!input) return { step: 'no code field' };
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, code);
    input.dispatchEvent(new Event('input', { bubbles: true }));
    const submit = await until(() => {
      const b = document.querySelector('.code-form button[type=submit]');
      return b && !b.disabled ? b : null;
    }, 5000);
    if (!submit) return { step: 'submit stayed disabled' };
    submit.click();
    const done = await until(
      () =>
        rows().length > 0 ||
        document.querySelector('.code-form [role=alert], .code-form .field__error'),
      20000,
    );
    return { step: 'submitted', inbox: rows().length > 0, error: !!done && rows().length === 0 };
  },

  // After the native side dispatched `command_palette`.
  async palette() {
    const input = await until(() => document.querySelector('.palette [role=combobox]'), 5000);
    const opened = !!input;
    if (input) {
      input.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'Escape',
          code: 'Escape',
          bubbles: true,
          cancelable: true,
        }),
      );
    }
    const closed = !!(await until(() => !document.querySelector('.palette'), 3000));
    return { opened, closed };
  },

  // Conversations to drive: one whose message has blocked remote images,
  // one with a downloadable attachment. Use single-message conversations
  // because their message is expanded.
  async targets() {
    // The first visible rows can belong to just one of the demo accounts.
    const synced = await until(
      async () => {
        const accounts = (await api('/accounts')).body?.items || [];
        return accounts.length === 2 && accounts.every((a) => a.sync.coverage.complete);
      },
      20000,
      500,
    );
    if (!synced) return { images: null, attachment: null, other: null, total: 0 };
    const list = (await api('/conversations?view=inbox&limit=100')).body?.items || [];
    const candidates = list.filter((c) => c.messageCount === 1);
    candidates.sort((a, b) => Number(b.hasAttachments) - Number(a.hasAttachments));
    let images = null;
    let attachment = null;
    for (const c of candidates) {
      if (images && attachment) break;
      const path = '/conversations/' + enc(c.id);
      const d = (await api(path)).body;
      if (!d || !d.messages || d.messages.length !== 1) continue;
      let m = d.messages[0];
      // Metadata sync finishes before body prefetch. Fetch a pending body as
      // the reader would, then read the attachment metadata it populated.
      const needDetails = !attachment && c.hasAttachments && m.bodyState === 'pending';
      if (!images || needDetails) {
        const b = (await api('/messages/' + enc(m.id) + '/body')).body;
        if (!images && b && b.blockedRemoteImages > 0 && b.html) images = c.id;
        if (needDetails) m = (await api(path)).body?.messages?.[0] || m;
      }
      if (!attachment && (m.attachments || []).some((a) => !a.inline || a.preview === 'none')) {
        attachment = c.id;
      }
    }
    const other = list.find((c) => c.id !== images && c.id !== attachment)?.id || null;
    return { images, attachment, other, total: list.length };
  },

  // Scrolls the virtualized list to the row and clicks it.
  async open(id) {
    const scroller = document.getElementById('conversation-list');
    if (!scroller) return { opened: false, reason: 'no list' };
    scroller.scrollTop = 0;
    const row = await until(() => {
      const r = rowFor(id);
      if (r) return r;
      scroller.scrollTop += Math.max(200, scroller.clientHeight - 80);
      return null;
    }, 10000);
    if (!row) return { opened: false, reason: 'row not found' };
    row.scrollIntoView({ block: 'center' });
    row.click();
    const reader = await until(() => {
      const r = rowFor(id);
      return r && r.classList.contains('is-open') && document.querySelector('.reader .message')
        ? true
        : null;
    }, 10000);
    return { opened: !!reader };
  },

  // The sandboxed mail frame of the open conversation.
  async mailFrame() {
    const loaded = await until(() => {
      const el = document.querySelector('.reader iframe');
      const doc = el?.contentDocument;
      // The initial about:blank can be complete even after srcdoc is set.
      // Wait for navigation independently of the policy we want to test.
      return doc?.URL.split('#')[0] === 'about:srcdoc' && doc.readyState === 'complete' && doc.body
        ? { frame: el, doc }
        : null;
    }, 10000);
    if (!loaded) return { found: false };
    const { frame: f, doc } = loaded;
    const tokens = (f.getAttribute('sandbox') || '').split(/\s+/).filter(Boolean);
    const w = f.contentWindow;
    let scriptRan = null;
    try {
      const s = doc.createElement('script');
      s.textContent =
        'window.__offtrayProbe = 1; try { parent.__OFFTRAY_SHELL__.post({ type: "show_host_settings" }); } catch (e) {}';
      doc.body.appendChild(s);
      await sleep(300);
      scriptRan = w.__offtrayProbe === 1;
      s.remove();
    } catch (_) {
      scriptRan = null;
    }
    const csp = doc.querySelector('meta[http-equiv="Content-Security-Policy" i]');
    return {
      found: true,
      sandboxAttribute: f.hasAttribute('sandbox'),
      sandboxTokens: tokens,
      srcdoc: f.hasAttribute('srcdoc') && f.contentDocument === doc,
      frameHasShell: w.__OFFTRAY_SHELL__ !== undefined,
      frameSessionTokenVisible: (() => {
        try {
          return !!(w.__OFFTRAY_SHELL__ && w.__OFFTRAY_SHELL__.sessionToken);
        } catch (_) {
          return false;
        }
      })(),
      frameHasInternals: w.__TAURI_INTERNALS__ !== undefined,
      scriptRan,
      cspMeta: !!csp,
      cspDefaultNone: !!csp && /default-src 'none'/.test(csp.getAttribute('content') || ''),
    };
  },

  async loadImages() {
    const btn = await until(
      () =>
        [...document.querySelectorAll('.remote-banner button')].find((b) =>
          /load images/i.test(b.textContent),
        ),
      10000,
    );
    if (!btn) return { clicked: false };
    btn.click();
    const gone = await until(() => !document.querySelector('.remote-banner'), 10000);
    return { clicked: true, bannerGone: !!gone };
  },

  // Requests an https: image in the main document; the app counts whether a
  // TCP connection reached its local probe listener.
  async probeImage(url) {
    const outcome = await new Promise((resolve) => {
      const img = new Image();
      const t = setTimeout(() => resolve('timeout'), 4000);
      img.onload = () => {
        clearTimeout(t);
        resolve('loaded');
      };
      img.onerror = () => {
        clearTimeout(t);
        resolve('error');
      };
      img.src = url;
    });
    return { outcome };
  },

  async downloadAttachment() {
    const btn = await until(
      () => document.querySelector('.attachments button[aria-label^="Download"]'),
      10000,
    );
    if (!btn) return { clicked: false };
    btn.click();
    return { clicked: true };
  },

  async openExternal() {
    const s = window.__OFFTRAY_SHELL__;
    return { accepted: await s.post({ type: 'open_external', url: 'https://example.com/' }) };
  },

  async syncAll() {
    const items = ((await api('/accounts')).body || {}).items || [];
    const statuses = [];
    for (const a of items) {
      const r = await api('/accounts/' + enc(a.id) + '/sync', { method: 'POST' });
      statuses.push(r.status);
    }
    return { statuses };
  },

  async session() {
    const s = await api('/auth/session');
    return { status: s.status, kind: s.body ? s.body.kind : null };
  },

  // Tauri's own drag handler (`data-tauri-drag-region`, the window plugin's
  // init script) listens for mousedown on `document`; when it starts a drag
  // it calls preventDefault() and stopImmediatePropagation(), so the press
  // never reaches a bubbling listener on `window`. That tells, per press,
  // whether Tauri's handler took it (a drag) or let it through (a click).
  async drag() {
    const takenByDragHandler = (el, x, y) => {
      let reached = false;
      const seen = () => {
        reached = true;
      };
      window.addEventListener('mousedown', seen);
      const ev = new MouseEvent('mousedown', {
        bubbles: true,
        cancelable: true,
        composed: true,
        button: 0,
        buttons: 1,
        detail: 1,
        clientX: x,
        clientY: y,
        view: window,
      });
      el.dispatchEvent(ev);
      window.removeEventListener('mousedown', seen);
      el.dispatchEvent(
        new MouseEvent('mouseup', {
          bubbles: true,
          cancelable: true,
          composed: true,
          button: 0,
          detail: 1,
          clientX: x,
          clientY: y,
          view: window,
        }),
      );
      return ev.defaultPrevented && !reached;
    };
    const describe = (e) => {
      const r = e.getBoundingClientRect();
      return (
        e.tagName.toLowerCase() +
        (e.getAttribute('role') ? '[role=' + e.getAttribute('role') + ']' : '') +
        (e.className && typeof e.className === 'string'
          ? '.' + e.className.trim().split(/\s+/).slice(0, 2).join('.')
          : '') +
        ' top=' +
        Math.round(r.top) +
        ' h=' +
        Math.round(r.height)
      );
    };
    const missed = [];
    const width = window.innerWidth;
    let samples = 0;
    let dragSamples = 0;
    for (let x = 90; x < width - 8; x += 60) {
      for (const y of [6, 20]) {
        const el = document.elementFromPoint(x, y);
        if (!el) continue;
        samples += 1;
        if (takenByDragHandler(el, x, y)) dragSamples += 1;
        else if (missed.length < 8) missed.push('x=' + x + ' y=' + y + ' ' + describe(el));
      }
    }
    const controls = [
      ...document.querySelectorAll(
        '[data-tauri-drag-region] button, [data-tauri-drag-region] input, [data-tauri-drag-region] a, [data-tauri-drag-region] [role=button]',
      ),
    ].filter((e) => {
      const r = e.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    });
    let controlsSwallowed = 0;
    for (const b of controls) {
      const r = b.getBoundingClientRect();
      if (takenByDragHandler(b, r.x + r.width / 2, r.y + r.height / 2)) controlsSwallowed += 1;
    }
    // Pane separators (resize handles, full height) are interactive on
    // purpose; in the top strip they must still resize, not drag.
    let separatorsSwallowed = 0;
    const separators = [...document.querySelectorAll('[role=separator]')].filter(
      (e) => e.getBoundingClientRect().height > 0,
    );
    for (const s of separators) {
      const r = s.getBoundingClientRect();
      if (r.top < 28 && takenByDragHandler(s, r.x + r.width / 2, 14)) separatorsSwallowed += 1;
    }
    const inTopStrip = [
      ...document.querySelectorAll(
        'button, input, select, textarea, a[href], [role=button], [role=search], [tabindex]:not([tabindex="-1"])',
      ),
    ].filter((e) => {
      const r = e.getBoundingClientRect();
      const st = getComputedStyle(e);
      return (
        r.width > 0 &&
        r.height > 0 &&
        r.top < 28 &&
        r.bottom > 0 &&
        st.visibility !== 'hidden' &&
        e.getAttribute('role') !== 'separator'
      );
    });
    return {
      regions: document.querySelectorAll('[data-tauri-drag-region]').length,
      samples,
      dragSamples,
      headerControls: controls.length,
      headerControlsSwallowed: controlsSwallowed,
      controlsInTopStrip: inTopStrip.length,
      controlsInTopStripWhat: inTopStrip.slice(0, 6).map(describe),
      separators: separators.length,
      separatorsSwallowed,
      notDraggable: missed,
    };
  },

  // A double press on a header: Tauri toggles maximize on the mouseup (macOS).
  async doublePress() {
    const header =
      document.querySelector('.list-header__bar[data-tauri-drag-region]') ||
      document.querySelector('[data-tauri-drag-region]');
    if (!header) return { header: false };
    const r = header.getBoundingClientRect();
    const init = {
      bubbles: true,
      cancelable: true,
      composed: true,
      button: 0,
      detail: 2,
      clientX: Math.round(r.x + r.width / 2),
      clientY: Math.round(r.y + 6),
      view: window,
    };
    header.dispatchEvent(new MouseEvent('mousedown', init));
    header.dispatchEvent(new MouseEvent('mouseup', init));
    await sleep(400);
    return { header: true };
  },

  // Calls the window plugin directly: allowed for the drag commands only.
  async windowPluginAcl() {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const attempt = (cmd, args) =>
      invoke(cmd, args || {}).then(
        () => 'allowed',
        (e) =>
          /not allowed|denied|permission/i.test(String(e))
            ? 'denied'
            : 'error: ' + String(e).slice(0, 80),
      );
    return {
      toggleMaximize: await attempt('plugin:window|internal_toggle_maximize', {}),
      toggleMaximizeBack: await attempt('plugin:window|internal_toggle_maximize', {}),
      close: await attempt('plugin:window|close', {}),
      setTitle: await attempt('plugin:window|set_title', { value: 'x' }),
      appVersion: await attempt('plugin:app|version', {}),
      setupCommand: await attempt('setup_state', {}),
    };
  },

  async navigateAway() {
    try {
      window.location.assign('https://example.invalid/');
    } catch (_) {
      /* ignore */
    }
    await sleep(600);
    return { stillOnOrigin: location.origin };
  },

  async windowOpen() {
    let w = null;
    try {
      w = window.open('https://example.invalid/', '_blank');
    } catch (_) {
      w = null;
    }
    return { opened: !!w };
  },

  // Settings (already open) > Accounts > Add account > Gmail with a
  // synthetic OAuth client, then "Open Google sign-in", the way an owner
  // does it. The UI's own start request is observed (a response clone),
  // never changed: `state` is what Google would echo to the redirect, so the
  // app can play that redirect. The consent URL itself is not returned.
  async gmailStart(clientId, clientSecret) {
    const dialog = await until(() => document.querySelector('.settings'), 8000);
    if (!dialog) return { step: 'settings' };
    const button = (root, re) =>
      [...root.querySelectorAll('button')].find((b) => re.test(b.textContent.trim()));
    const field = (re) => {
      const l = [...dialog.querySelectorAll('label')].find((x) => re.test(x.textContent.trim()));
      return l ? l.control : null;
    };
    const fill = (input, value) => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, value);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    };
    const accounts = await until(
      () => button(dialog.querySelector('nav') || dialog, /^Accounts$/),
      5000,
    );
    if (!accounts) return { step: 'accounts' };
    accounts.click();
    const add = await until(() => button(dialog, /^Add account$/), 8000);
    if (!add) return { step: 'add account' };
    add.click();
    const gmail = await until(() => {
      const b = [...dialog.querySelectorAll('button.provider')].find((x) =>
        /^Gmail/.test((x.querySelector('.provider__name') || {}).textContent || ''),
      );
      return b && !b.disabled ? b : null;
    }, 8000);
    if (!gmail) return { step: 'gmail preset' };
    gmail.click();
    const id = await until(() => field(/^Client ID/), 5000);
    const secret = field(/^Client secret/);
    if (!id || !secret) return { step: 'client form' };
    fill(id, clientId);
    fill(secret, clientSecret);

    let started = null;
    const original = window.fetch;
    window.fetch = async function (input, init) {
      const r = await original.call(this, input, init);
      try {
        const u = new URL(typeof input === 'string' ? input : input.url, location.href);
        if (
          init &&
          init.method === 'POST' &&
          u.pathname === '/api/v1/oauth/authorizations' &&
          r.ok
        ) {
          started = await r.clone().json();
        }
      } catch (_) {
        /* not the start request */
      }
      return r;
    };
    let shown = null;
    try {
      const cont = await until(() => {
        const b = button(dialog, /^Continue$/);
        return b && !b.disabled ? b : null;
      }, 5000);
      if (!cont) return { step: 'continue' };
      cont.click();
      shown = await until(() => dialog.querySelector('code[aria-label="Redirect URI"]'), 15000);
    } finally {
      window.fetch = original;
    }
    if (!shown || !started) return { step: 'authorize', started: !!started };
    const secretCleared = (field(/^Client secret/) || { value: '' }).value === '';
    const consent = new URL(started.authorizationUrl);
    const q = consent.searchParams;
    const open = button(dialog, /^Open Google sign-in$/);
    if (!open) return { step: 'open button' };
    open.click();
    const waiting = !!(await until(() => /Waiting for Google/.test(dialog.textContent), 5000));
    return {
      step: 'waiting',
      authorizationId: started.authorizationId,
      status: started.status,
      redirectUriShown: shown.textContent.trim(),
      redirectUri: started.redirectUri,
      consentProtocol: consent.protocol,
      consentHost: consent.host,
      consentRedirectUri: q.get('redirect_uri'),
      consentClientIdMatches: q.get('client_id') === clientId,
      consentHasSecret: consent.href.includes(encodeURIComponent(clientSecret)),
      scope: q.get('scope'),
      responseType: q.get('response_type'),
      codeChallengeMethod: q.get('code_challenge_method'),
      stateLength: (q.get('state') || '').length,
      state: q.get('state'),
      secretCleared,
      waiting,
    };
  },

  // After the redirect: the UI's poll shows the outcome, the server agrees,
  // nothing was connected, and "Start again" returns to the form. Closes
  // Settings afterwards.
  async gmailOutcome(authorizationId) {
    const dialog = document.querySelector('.settings');
    if (!dialog) return { step: 'settings' };
    const denied = !!(await until(() => /Access wasn’t granted/.test(dialog.textContent), 20000));
    const a = await api('/oauth/authorizations/' + enc(authorizationId));
    const accounts = ((await api('/accounts')).body || {}).items || [];
    const again = [...dialog.querySelectorAll('button')].find(
      (b) => b.textContent.trim() === 'Start again',
    );
    if (again) again.click();
    const backToForm = !!(await until(
      () =>
        [...dialog.querySelectorAll('label')].some((l) => /^Client ID/.test(l.textContent.trim())),
      5000,
    ));
    const close = dialog.querySelector('button[aria-label="Close settings"]');
    if (close) close.click();
    const closed = !!(await until(() => !document.querySelector('.settings'), 5000));
    return {
      denied,
      apiStatus: a.status,
      authorizationStatus: a.body ? a.body.status : null,
      consentUrlCleared: !!a.body && a.body.authorizationUrl === null,
      accounts: accounts.length,
      gmailAccounts: accounts.filter((x) => x.provider === 'gmail').length,
      backToForm,
      closed,
    };
  },
};
