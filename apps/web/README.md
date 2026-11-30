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
| `src/features/settings` | Settings, add-account flow and first-run onboarding (lazy chunk)                                                                                                                                                                                                              |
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
`fake.theme`, `fake.density`, `fake.latency` (ms), `fake.undoSend` (s).
Test controls are on `window.__FAKE_API__` (`failNext(route, 'http'|'result')`,
`setEventsDown`, `deliverNewMail`, `touchDraft`, …). The production build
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
- The shell posts `ShellCommand`s as `window.dispatchEvent(new CustomEvent('shell-command', { detail }))`
  and sets `window.__OFFTRAY_SHELL__ = { platform: 'macos' }` before load (enables the
  78 px traffic-light inset and `-webkit-app-region` drag strips).
