# 0005. Process and trust model: host, headless and client modes

**Status:** accepted. The desktop app bundles and supervises the real server;
its smoke test runs the built, sandboxed app against it, and client mode is
tested against a real headless server over loopback HTTP. See
[`docs/implementation-status.md`](../../implementation-status.md).

## Context

One installation serves one owner. The same server must work when a desktop
app starts it on the owner's Mac and when it runs headless on another
machine. Keys and provider credentials must never be exposed through process
listings, environment variables or files beside the data.

## Decision

Three ways to run one binary:

1. **Desktop host mode.** The app reads or creates the database key and the
   blob key in the macOS Keychain and spawns `offtray-server desktop-host`
   with a minimal environment (`PATH`, `HOME`, `TMPDIR`). It sends one `init`
   line over a private stdio pipe (`offtray-ipc`, NDJSON with a 512 KiB line
   cap) with the data directory, both keys, a fresh per-launch bootstrap
   secret and a preferred port. The server binds `127.0.0.1`, replies
   `ready`, and the app exchanges the bootstrap secret for a session: the
   `HttpOnly` cookie, installed in the webview's cookie store, and the session
   token, kept in memory and given only to the page's main frame
   (`window.__OFFTRAY_SHELL__.sessionToken`); both are needed on every session
   request ([0007](0007-request-origin-model.md)).
   Provider credentials stay in the app's Keychain; the server reaches them
   through a **secret broker** over the pipe. When the pipe closes, the
   server shuts down.
2. **Headless.** `offtray-server init` creates the data directory (0700),
   three independent 256-bit keys and `offtray.toml`. Keys live in the macOS
   login Keychain by default, or (`--key-files`, and always on other systems)
   in a 0700 key directory that must be outside the data directory.
   `offtray-server run` listens on `127.0.0.1:8484` by default.
3. **Desktop client mode.** The app connects to a server the owner hosts
   elsewhere and runs no mail engine. It signs nobody in: the owner signs in
   through the server's own sign-in screen (normally a pairing code), and each
   saved server gets its own webview data store.

Rules that hold in every mode:

- **Secrets never appear in argv or the environment.**
- **Loopback is not a trust boundary**, and neither is a private network or a
  reverse proxy: every request on every listener passes the same guard
  pipeline ([0007](0007-request-origin-model.md)) and needs a session.
- Listening on a non-loopback address needs an explicit flag
  (`--allow-non-loopback`) and remote devices need an origin the owner
  registered.

## Consequences

- Anyone who can run code as the same OS user can read the Keychain items or
  key files the server uses (see the threat model). The design protects data
  at rest and against network and browser attackers, not against same-user
  code execution.
- In desktop host mode the server lives only as long as the app; an orphan is
  terminated on the next launch.
- The server in the App Sandbox can do nothing outside its container without
  a shell-side flow; opening a browser for an OAuth consent page needs a
  contract message that does not exist yet.
  _Update (2026-12-01):_ none was needed. The server only builds the consent
  link; the UI hands it to the existing `open_external` bridge message on the
  owner's click, and the browser's redirect reaches the server's loopback
  listener. The desktop smoke test covers this up to Google (`gmail.*`
  checks, `apps/desktop/README.md`).

## Alternatives considered

- **Keys in environment variables or arguments.** Rejected: visible to other
  processes and often logged.
- **A system-wide daemon (launchd/systemd) as the only mode.** Rejected for
  the desktop: the app supervises its own server. Headless installs may use a
  service manager (not yet documented as tested).
- **Trusting loopback connections.** Rejected: browsers, DNS rebinding and
  other local processes can all reach loopback.
