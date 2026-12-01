# 0007. Request origin model: Host, Origin, session token, no CORS

**Status:** accepted (revised after the security review: findings F-02, F-03,
F-05)

## Context

The server listens on loopback and, behind HTTPS, on a private network. Web
pages in the owner's own browser, DNS-rebinding attacks and other local
processes can all send requests to it. Browsers do not isolate cookies by
port, so every other service on `127.0.0.1` that the owner's browser visits
also receives the loopback session cookie (review finding F-02).

## Decision

Every request, on every listener, passes one pipeline
(`crates/offtray-server/src/http/mod.rs`, then `src/http/dispatch.rs`); no
route can skip a step:

1. **Host allowlist** on every path, including `/healthz` and static files:
   `127.0.0.1:<port>`, `localhost:<port>`, or the host of an origin the owner
   registered. Alternative IP spellings, trailing dots, userinfo, IPv6
   literals and duplicates are refused (`HostPolicy` in `offtray-security`).
2. **Forwarded and proxy identity headers are ignored** (`X-Forwarded-*`,
   `Forwarded`, `X-Real-IP`, `Remote-User` and similar), with one exception
   (F-05): for requests from an address listed in `access.trusted_proxies`,
   the right-most untrusted `X-Forwarded-For` entry becomes the rate-limit
   key. Never authentication, the scheme, or the Host and Origin checks.
3. **Origin** must be present and exact on every state-changing request; the
   event stream needs `Origin` or `Sec-Fetch-Site: same-origin`; a foreign
   `Origin` or cross-site fetch is refused on other GETs. Only the OAuth
   callback is exempt (a top-level navigation authenticated by its
   single-use state).
4. **Rate limits** on public routes and expensive session routes; at most 32
   requests without a session in flight at once.
5. **Session: two credentials** (F-02). The cookie (`HttpOnly`,
   `SameSite=Strict`, `Path=/`, never `Domain`; `__Host-` prefix and `Secure`
   on registered HTTPS origins) **and** the per-session token in
   `X-CSRF-Token` on **every** session route, GET, attachment downloads and
   the event stream included. The token is returned only by sign-in routes
   and by a passkey registration (rotation); `GET /auth/session` needs it too,
   so a cookie-only request cannot obtain it. The web UI keeps it in
   `localStorage` for the origin and reads the event stream with `fetch` so it
   can send the header; the desktop app gives it to its main frame only.
6. **Body limits** and content types per route, and a total body read
   deadline (15 s; 60 s for large drafts; 120 s for uploads).
7. **Connection limits** (F-03): 256 connections (64 in desktop host mode),
   64 per client address, the oldest connection that never carried a
   signed-in request evicted first; 10 s for headers and keep-alive idle time,
   10 s for TLS handshakes.
8. **Handler** under a timeout, with inputs validated by the contract types.

CORS is never enabled: no `OPTIONS` route and no `Access-Control-*` header.
Registered origins are at most 8 exact `https://host[:port]` values with no
loopback hosts, validated by `validate_host_config`; the new allowlist applies
at once.

## Consequences

- A page on any other origin, or reached through a rebinding DNS name, cannot
  read or change anything, even on loopback.
- The Vite dev server's proxy does not work against a real server (it keeps
  `Host: localhost:5173`); the documented UI dev loop serves a built UI from
  the server instead.
- The loopback cookie leaking to other local services is no longer enough to
  act as the owner; such a service would also need the token, which other
  origins cannot read.
- The token sits in browser storage for the origin, so script running in the
  origin (an XSS bug) could read it; the hostile-mail layers
  ([0008](0008-hostile-mail-rendering.md)) are what keep script out.
- Behind a reverse proxy every client shares the proxy's address for rate
  limiting unless the proxy is listed in `access.trusted_proxies`.
- `https://127.0.0.1:<port>` is not an allowed origin for the built-in HTTPS
  listener; the owner registers the name devices use.

## Alternatives considered

- **CORS with an allowlist.** Rejected: unnecessary for a same-origin UI and
  a common source of misconfiguration.
- **Trusting proxy identity headers** (for example a proxy's user header).
  Rejected: they are trivially forged unless the proxy is the only path,
  which the server cannot verify.
- **A CSRF token on writes only, the cookie alone for reads** (the original
  design). Replaced after F-02: on loopback the cookie is visible to other
  local services, so it must never authenticate on its own.
- **A per-port cookie name or `Domain` tricks.** Not possible: cookies are not
  isolated by port in any browser.
