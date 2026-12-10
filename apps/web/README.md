# @offtray/web

The React UI shared by the desktop app and the installable web app (PWA). It
talks only to the HTTP route table in `@offtray/contracts` (same-origin
`/api/v1`) and never imports server packages.

Stack: React 19, Vite 8, TanStack Query and Virtual, Radix (dialog, dropdown
and context menu, popover), `lucide-react`, CSS custom-property tokens from
`@offtray/ui`. System fonts only, no CDN, no runtime third-party requests, no
analytics.

## Scripts

```sh
pnpm --filter @offtray/web dev:fake      # Vite with the in-memory fake API (VITE_FAKE_API=1)
pnpm --filter @offtray/web build         # typecheck + production build to dist/ (no fake API inside)
pnpm --filter @offtray/web typecheck
pnpm --filter @offtray/web test          # Vitest (jsdom)
pnpm --filter @offtray/web test:e2e      # fake-API build to build/e2e, Playwright in Chromium and WebKit
pnpm --filter @offtray/web screenshots   # design captures to screenshots/ (git-ignored)
```

Install browsers once: `corepack pnpm --filter @offtray/web exec playwright install webkit chromium`.

### Developing against a real server

A Vite dev-server proxy cannot work: it keeps `Host: localhost:5173` and the
page's `Origin`, which the server's Host and Origin guards refuse by design.
Instead, rebuild on change and let the server serve the files from its own
origin, so every guard stays intact:

```sh
offtray-server init --data-dir /tmp/offtray-demo --key-files --demo   # once
corepack pnpm --filter @offtray/web exec vite build --watch --outDir /tmp/offtray-web &
offtray-server run --data-dir /tmp/offtray-demo --web-root /tmp/offtray-web
open http://127.0.0.1:8484    # reload after a rebuild
```

The setup code is printed on a terminal (otherwise it is in
`/tmp/offtray-demo/setup-code.txt`). The end-to-end suite against the real
binary is `tests/e2e` (`corepack pnpm --filter @offtray/e2e test`).

## Layout of the source

| Path                    | Purpose                                                                                                                                                                                                                                                                       |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/api/client.ts`     | `call(route, { params, query, body })` generated from `routes`: path encoding, query serialization, `credentials: 'same-origin'`, `X-CSRF-Token` on non-GET, `ApiError` mapping, one CSRF refresh-and-retry, Zod validation of requests and responses in dev/test/fake builds |
| `src/api/events.ts`     | SSE client with jittered backoff; connection state `connecting / connected / reconnecting / stale / disconnected / signed-out`                                                                                                                                                |
| `src/api/queries.ts`    | Query keys, hooks, and the mapping from `ServerEvent` to cache updates/invalidation                                                                                                                                                                                           |
| `src/features/triage`   | Optimistic actions with rollback and Undo (`performAction` / `undoAction`), the shared action menu                                                                                                                                                                            |
| `src/features/reader`   | Conversation view and the sandboxed mail frame (see below)                                                                                                                                                                                                                    |
| `src/features/list`     | Virtualized, cursor-paginated conversation list, search, filters, bulk bar, Mark all done                                                                                                                                                                                     |
| `src/features/commands` | One command registry for shortcuts, the palette, menus and native `shell-command` events                                                                                                                                                                                      |
| `src/features/compose`  | Composer (lazy chunk)                                                                                                                                                                                                                                                         |
| `src/features/folders`  | App-only folders and routing rules (ADR 0025): folder queries and mutations, “Move to folder…” picker (`Shift V`), create/edit dialog, “Always move mail from …” rule dialog, folder view options, Settings › Folders                                                         |
| `src/app/boot.ts`       | Boot and sign-in state machine: `getMeta` + `getSession` decide between the error screens, first-run setup, sign-in and the app (`resolveBoot` is pure and unit-tested)                                                                                                       |
| `src/app/BootScreens`   | Unreachable / offline / not-Offtray / incompatible screens, the wordmark and the full-window frame. Main bundle on purpose: lazy chunks can't load when the server is gone                                                                                                    |
| `src/features/auth`     | Sign in: passkey, pairing code, recovery code (lazy chunk)                                                                                                                                                                                                                    |
| `src/features/setup`    | First-run setup and the building blocks it shares with Settings: passkeys, recovery codes, pairing codes, host configuration, remote-access guide (lazy chunk)                                                                                                                |
| `src/features/settings` | Settings (incl. Devices & security, Hosting) and the add-account flow with bring-your-own Gmail OAuth (lazy chunk)                                                                                                                                                            |
| `src/pwa`               | Service worker registration and updates, cache clean-up at a session's end, install state (see "Installable web app")                                                                                                                                                         |
| `src/sw`                | The service worker (built separately into `sw.js`): shell precache, routing, push notices                                                                                                                                                                                     |
| `src/lib/shell.ts`      | The only seam to the desktop app (see below)                                                                                                                                                                                                                                  |
| `src/dev`               | Fake API harness and fabricated dataset. Compiled in only when `VITE_FAKE_API=1`                                                                                                                                                                                              |

## Mail content isolation

Every message body is rendered only inside
`<iframe sandbox="allow-same-origin" srcdoc=…>` (no `allow-scripts`, forms,
popups, top navigation or modals). The srcdoc's first element is a CSP meta:
`default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src 'none'; form-action 'none'; base-uri 'none'`
(`https:` is added to `img-src` only after “Load images” for that message,
which re-requests the body with `remoteImages=true`). Mail HTML is never
inserted into the app document; subjects, names and snippets are text.

**Link interception works without events.** WebKit does not run listeners
that the parent attaches inside a script-less sandboxed frame (Chromium
does), so a click handler cannot be relied on. Instead, an inert pre-pass in
the parent (`DOMParser`, which never runs script or loads resources)
rewrites every link to the same-document fragment
`about:srcdoc#offtray-<nonce>-<i>` and places a sentinel next to it. Activating a
link changes `:target`. A `ResizeObserver` in the parent sees the sentinel
change size, reads the fragment, resets it and opens a dialog that shows the
real destination. Only `http:`, `https:` and `mailto:` are accepted. Links
open through the shell bridge (`open_external`) on macOS, or with
`window.open(url, '_blank', 'noopener,noreferrer')`, only after the owner
confirms. `mailto:` opens the composer. The pre-pass deliberately leaves
scripts, handlers, images, styles, forms and frames alone: those are
contained by the sandbox and CSP, and `e2e/isolation.spec.ts` proves that
with a hostile corpus served unsanitized.

**Dark mode for HTML mail.** HTML that sets any colour or background of its
own is shown on a light “paper” surface in every theme, never inverted. HTML
without explicit colours, and all plain-text mail, uses the app's own colours.
(`hasExplicitColors` in `frameDocument.ts`.)

Quoted history (`data-offtray-quote`) is hidden by default and toggled from
outside the frame. Height is measured from the parent with `ResizeObserver`.

## Fake API (dev and tests only)

`VITE_FAKE_API=1` builds include `src/dev`: every route of the contract,
validated with the contract schemas, with CSRF enforcement, latency and SSE
events. URL parameters configure only the fake: `fake.scenario=default|empty|hostile|large`,
`fake.theme`, `fake.density`, `fake.latency` (ms), `fake.undoSend` (s),
`fake.auth=signed-in|signed-out|needs-owner`, `fake.mode=desktop-host|headless`,
`fake.passkeys` (count), `fake.recovery=0|1`, `fake.lockout` (s), `fake.pairing` (s),
`fake.oauthPolls`, `fake.meta=ok|down|html|foreign|old|v2|error`, `fake.sw=1` (register the
service worker, which fake builds otherwise skip).
Test controls are on `window.__FAKE_API__` (`failNext(route, 'http'|'result')`,
`setEventsDown`, `deliverNewMail`, `touchDraft`, `setupCode`, `recoveryCodes`,
`issuePairingCode`, `redeemPairing`, `endSession`, `setMeta`, `setOAuthOutcome`,
`setServerVersion` (the version the next `hello` event reports), …). The default scenario
seeds two app-only folders, “Travel” (beside the Inbox) and “Receipts” (hides its mail from
the Inbox), with one rule each, and gives some messages a detected `topic`; `deliverNewMail`
runs the routing rules like the server's sync batch.
Passkeys: the fake checks the browser's real client data (type, challenge,
origin) but no signatures; Chromium e2e runs WebAuthn against a CDP virtual
authenticator on `http://localhost`, WebKit takes the no-passkey path on
`127.0.0.1`. The production build
contains none of it.

## Local storage

- `offtray.layout.v1` (pane widths, collapsed sidebar) and
  `offtray.appearance.v1` (theme/accent/density, so the first paint matches);
- `offtray.session.v1`: the **session token** (`SessionInfo.csrfToken`), the
  second credential every session request sends in `X-CSRF-Token` next to the
  HttpOnly cookie (see "Session token"). Origin-scoped (other ports cannot
  read it), useless without the cookie, removed on sign-out, on any 401 and
  on `session_ended`. Inside the desktop app in host mode the shell provides
  it (`__OFFTRAY_SHELL__.sessionToken`) and nothing is stored.

Never mail content, addresses, codes or provider credentials. Recent
searches are kept in memory only.

The service worker's cache (`offtray-shell-<build id>`) holds only the page,
the manifest and the build's hashed assets. Signing out, a 401 and
`session_ended` delete every other cache and anything in the shell cache that
is not one of those files (`src/pwa/caches.ts`).

## Installable web app (PWA)

User guide and limits: [`docs/getting-started/pwa.md`](../../docs/getting-started/pwa.md).

- **Manifest.** `vite.config.ts` writes `manifest.webmanifest` at build time:
  name from `project.config.json`, colours from `packages/ui/src/tokens.css`,
  icons under `public/icons/` (`icon-192.png`, `icon-512.png`,
  `icon-maskable-512.png`, `apple-touch-icon.png`, `favicon-32.png`).
  `index.html` carries the iOS meta tags, `viewport-fit=cover` and
  `interactive-widget=resizes-content`; zoom is never disabled.
- **Service worker.** `src/sw/` is built by a nested Vite build into one
  classic `sw.js` (own `tsconfig.json` with the WebWorker library), no
  third-party library. It precaches `/`, the manifest and every emitted
  asset under a cache named after a hash of all of them; navigations go
  network first (the cached page after 6 s or on a network error); `/api/`
  and anything not precached pass straight through. A new worker waits;
  `src/pwa/register.ts` shows "Reload" (`UpdateBanner`) when one is waiting,
  or when the server's version (`/api/v1/meta`, the `hello` event) differs
  from the page's. The worker registers only in production builds on a
  secure origin, never inside the desktop app. Push: `src/sw/push.ts` turns
  `{"v":1,"kind":"new_mail","count":n}` or `{"v":1,"kind":"test"}` into a
  notice titled with the app name ("New email", "n new emails", "Test
  notification"; anything else is "New email"), tag `offtray-new-mail`, no
  content ever; a click focuses an open window or opens `/`.
- **Layouts.** `features/layout/MailApp.tsx` picks by the window's width:
  below 600 px one pane (full-screen reader with Back and a bottom toolbar),
  600 to 979 px list and conversation with the navigation in a drawer, 980 px
  and wider three panes. Container queries on `body` (`app`) and the reader
  pane (`reader`) do the rest. Nothing reads the user agent or a device size.
- **Touch** (`styles/touch.css`): safe-area insets, 44 px targets for
  `(pointer: coarse)`, hover actions only with `(any-hover: hover) and
(any-pointer: fine)` and not after a tap (`lib/inputMode.ts` sets
  `data-input`), `--keyboard-inset` from `visualViewport`
  (`lib/viewport.ts`). Swipe on rows: `features/list/swipe.ts` (pure,
  unit-tested thresholds) and `useRowSwipe.ts` (touch and pen pointers only;
  vertical drags and the left screen edge are left to the browser).
- **Tests.** `test/push.test.ts`, `test/swShell.test.ts`, `test/swipe.test.ts`,
  `test/pwa.test.ts`; Playwright `e2e/pwa.spec.ts` and
  `e2e/responsive.spec.ts`; the real-server suite's `tests/e2e/specs/pwa.spec.ts`.

## Session token

The loopback session cookie is visible to every other service on
`127.0.0.1` that the browser visits (cookies are not isolated by port), so
the server never accepts it alone (security review F-02): every session
route, GET, attachment downloads and the event stream included, also needs
the session token in `X-CSRF-Token`. The token comes only from a sign-in
response (enrolment, passkey, recovery code, desktop exchange, and the
rotated session after a passkey registration); `GET /auth/session` itself
needs it. A browser with a valid cookie but no stored token shows sign-in.
`EventSource` cannot send headers, so the event stream is read with `fetch`
(`FetchEventStream` in `src/api/transport.ts`, same reconnect and backoff).
Attachments are fetched with `fetch` and shown or saved through `blob:` URLs,
never as a bare URL. Headless owners should prefer the registered HTTPS
origin (an `__Host-` cookie shared with no other service).

## Pointing it at the real server

- The production build calls same-origin `/api/v1` with the session cookie
  and the session token header (see "Session token").
- The document CSP the server sends for the app must allow what the reader
  frame needs, because `srcdoc` frames inherit the parent's policy in
  addition to their own:
  `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; connect-src 'self'; font-src 'self'; object-src 'none'; worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.
  `https:` in `img-src` is only exercised after “Load images”; the frame's own
  CSP still blocks remote images otherwise. `blob:` is used for attachment
  previews and downloads.
- Attachments are fetched with `fetch` and saved through a `blob:` URL and
  `<a download>`: the shell's WKWebView needs a download delegate.
- The desktop app sets `window.__OFFTRAY_SHELL__ = { platform: 'macos', version, post(message) }`
  before load. `post` receives validated `WebToShell` messages: `ui_ready`,
  `open_external` (explicit clicks only), `show_host_settings`, and
  `remote_images` (`enabled: true` on "Load images", `false` as soon as that
  message is left or the page hides). Menu commands come back as
  `window.dispatchEvent(new CustomEvent('shell-command', { detail }))`.
  Inside the shell the 78 px traffic-light inset applies and the top 28 px is a
  drag strip (`-webkit-app-region: drag` and `data-tauri-drag-region`) with no
  controls under it: pane headers grow by 12 px and keep their buttons below it.

## Boot, sign-in and setup

`getMeta` (public) then `getSession` (only when a session token is stored)
decide the screen: offline, unreachable, server error, not an Offtray server,
incompatible API, first-run setup (`setup: needs_owner`, headless only),
sign-in, or the app. "This window isn't signed in" appears only in the
desktop app on a desktop-host server (the app signs its window in); a
desktop-app window connected to a headless server (client mode) signs in like
a browser. After claiming a headless server, setup continues until recovery
codes exist, also when demo accounts are already there. A 401 on any
session route or a `session_ended` event returns to sign-in, clears the query
cache and keeps an open message's text in memory (never storage) so it reopens
after signing in again. One-time codes live only in component state: never in
URLs, storage or logs; they are sent upper-cased without separators.
