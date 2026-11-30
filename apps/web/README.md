# @offtray/web

The React UI shared by the macOS shell (WKWebView) and, later, the PWA. It
talks only to the HTTP route table in `@offtray/contracts` (same-origin
`/api/v1`) and never imports server packages.

Stack: React 19, Vite 8, TanStack Query and Virtual, Radix (dialog, dropdown
and context menu, popover), `lucide-react`, CSS custom-property tokens from
`@offtray/ui`. System fonts only, no CDN, no runtime third-party requests, no
analytics.

## Scripts

```sh
pnpm --filter @offtray/web dev           # Vite against a real server (set OFFTRAY_API_TARGET=http://127.0.0.1:PORT to proxy /api)
pnpm --filter @offtray/web dev:fake      # Vite with the in-memory fake API (VITE_FAKE_API=1)
pnpm --filter @offtray/web build         # typecheck + production build to dist/ (no fake API inside)
pnpm --filter @offtray/web typecheck
pnpm --filter @offtray/web test          # Vitest (jsdom)
pnpm --filter @offtray/web test:e2e      # fake-API build to build/e2e, Playwright in Chromium and WebKit
pnpm --filter @offtray/web screenshots   # design captures to screenshots/ (git-ignored)
```

Install browsers once: `corepack pnpm --filter @offtray/web exec playwright install webkit chromium`.

## Layout of the source

| Path                    | Purpose                                                                                                                                                                                                                                                                       |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/api/client.ts`     | `call(route, { params, query, body })` generated from `routes`: path encoding, query serialization, `credentials: 'same-origin'`, `X-CSRF-Token` on non-GET, `ApiError` mapping, one CSRF refresh-and-retry, Zod validation of requests and responses in dev/test/fake builds |
| `src/api/events.ts`     | SSE client with jittered backoff; connection state `connecting / connected / reconnecting / stale / disconnected / signed-out`                                                                                                                                                |
| `src/api/queries.ts`    | Query keys, hooks, and the mapping from `ServerEvent` to cache updates/invalidation                                                                                                                                                                                           |
| `src/features/triage`   | Optimistic actions with rollback and Undo (`performAction` / `undoAction`), the shared action menu                                                                                                                                                                            |
| `src/features/reader`   | Conversation view and the sandboxed mail frame (see below)                                                                                                                                                                                                                    |
| `src/features/list`     | Virtualized, cursor-paginated conversation list, search, filters, bulk bar                                                                                                                                                                                                    |
| `src/features/commands` | One command registry for shortcuts, the palette, menus and native `shell-command` events                                                                                                                                                                                      |
| `src/features/compose`  | Composer (lazy chunk)                                                                                                                                                                                                                                                         |
| `src/app/boot.ts`       | Boot and sign-in state machine: `getMeta` + `getSession` decide between the error screens, first-run setup, sign-in and the app (`resolveBoot` is pure and unit-tested)                                                                                                       |
| `src/app/BootScreens`   | Unreachable / offline / not-Offtray / incompatible screens, the wordmark and the full-window frame. Main bundle on purpose: lazy chunks can't load when the server is gone                                                                                                    |
| `src/features/auth`     | Sign in: passkey, pairing code, recovery code (lazy chunk)                                                                                                                                                                                                                    |
| `src/features/setup`    | First-run setup and the building blocks it shares with Settings: passkeys, recovery codes, pairing codes, host configuration, remote-access guide (lazy chunk)                                                                                                                |
| `src/features/settings` | Settings (incl. Devices & security, Hosting) and the add-account flow with bring-your-own Gmail OAuth (lazy chunk)                                                                                                                                                            |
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
`fake.oauthPolls`, `fake.meta=ok|down|html|foreign|old|v2|error`.
Test controls are on `window.__FAKE_API__` (`failNext(route, 'http'|'result')`,
`setEventsDown`, `deliverNewMail`, `touchDraft`, `setupCode`, `recoveryCodes`,
`issuePairingCode`, `redeemPairing`, `endSession`, `setMeta`, `setOAuthOutcome`, …).
Passkeys: the fake checks the browser's real client data (type, challenge,
origin) but no signatures; Chromium e2e runs WebAuthn against a CDP virtual
authenticator on `http://localhost`, WebKit takes the no-passkey path on
`127.0.0.1`. The production build
contains none of it.

## Local storage

Only per-device layout and appearance: `offtray.layout.v1` (pane widths,
collapsed sidebar) and `offtray.appearance.v1` (theme/accent/density, so the
first paint matches). Never mail content, addresses, tokens or credentials.
Recent searches are kept in memory only.

## Pointing it at the real server

- The production build calls same-origin `/api/v1` with the session cookie
  and reads the CSRF token from `GET /auth/session`.
- The document CSP the server sends for the app must allow what the reader
  frame needs, because `srcdoc` frames inherit the parent's policy in
  addition to their own:
  `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.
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

`getMeta` (public) then `getSession` decide the screen: offline, unreachable,
server error, not an Offtray server, incompatible API, first-run setup
(`setup: needs_owner`, headless only), sign-in, or the app. A 401 on any
session route or a `session_ended` event returns to sign-in, clears the query
cache and keeps an open message's text in memory (never storage) so it reopens
after signing in again. One-time codes live only in component state: never in
URLs, storage or logs; they are sent upper-cased without separators.
