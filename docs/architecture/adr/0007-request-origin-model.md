# 0007. Request origin model: Host, Origin, CSRF, no CORS

**Status:** accepted

## Context

The server listens on loopback and, behind HTTPS, on a private network. Web
pages in the owner's own browser, DNS-rebinding attacks and other local
processes can all send requests to it.

## Decision

Every request, on every listener, passes one pipeline
(`crates/offtray-server/src/http/mod.rs`, then `src/http/dispatch.rs`); no
route can skip a step:

1. **Host allowlist** on every path, including `/healthz` and static files:
   `127.0.0.1:<port>`, `localhost:<port>`, or the host of an origin the owner
   registered. Alternative IP spellings, trailing dots, userinfo, IPv6
   literals and duplicates are refused (`HostPolicy` in `offtray-security`).
2. **Forwarded and proxy identity headers are ignored** (`X-Forwarded-*`,
   `Forwarded`, `X-Real-IP`, `Remote-User` and similar). There is no
   trusted-proxy configuration in this version, and these headers are never
   an authentication mechanism.
3. **Origin** must be present and exact on every state-changing request; the
   event stream needs `Origin` or `Sec-Fetch-Site: same-origin`; a foreign
   `Origin` or cross-site fetch is refused on other GETs. Only the OAuth
   callback is exempt (a top-level navigation authenticated by its
   single-use state).
4. **Rate limits** on public routes and expensive session routes.
5. **Session** cookie: `HttpOnly`, `SameSite=Strict`, `Path=/`, never
   `Domain`; `__Host-` prefix and `Secure` on registered HTTPS origins.
6. **CSRF token** (`X-CSRF-Token`) on every non-GET session route.
7. **Body limits** and content types per route.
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
- Behind a reverse proxy every client shares the proxy's address for rate
  limiting, because no trusted proxy can be configured yet.
- `https://127.0.0.1:<port>` is not an allowed origin for the built-in HTTPS
  listener; the owner registers the name devices use.

## Alternatives considered

- **CORS with an allowlist.** Rejected: unnecessary for a same-origin UI and
  a common source of misconfiguration.
- **Trusting proxy identity headers** (for example a proxy's user header).
  Rejected: they are trivially forged unless the proxy is the only path,
  which the server cannot verify.
