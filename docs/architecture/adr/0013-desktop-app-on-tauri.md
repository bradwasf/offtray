# 0013. Desktop app on Tauri

**Status:** accepted, implementation in progress. The app, its policies and
its smoke test exist and run against a stub server; integration with the real
`offtray-server` is in progress. Only ad hoc signed local development builds
exist (no Apple Developer ID).

## Context

The earlier Swift shell drove `WKWebView` directly. The new app must
supervise or connect to the Rust server, keep keys in the Keychain and show
the server's web UI while giving remote content as little power as possible.

## Decision

- Tauri 2 with **its own Cargo workspace** (`apps/desktop/src-tauri`), so
  server crates never pull in GUI dependencies. Policy logic lives in
  `offtray-desktop-core` (no `unsafe`); one reviewed FFI module
  (`offtray-desktop-macos`) covers what Tauri does not expose
  (`WKContentRuleList`, input monitor, notifications, login item, save panel,
  quarantine, Dock badge).
- **App Sandbox on** for release builds; the bundled server is signed with
  exactly `app-sandbox` + `inherit`.
- **Capabilities pinned to the server origin.** The main window gets, per
  launch of an origin, a runtime capability whose `remote.urls` is exactly
  that origin with two permissions (`allow-shell-post`, `allow-shell-window`).
  No core or plugin permission is granted to remote content.
- **Bridge.** A frozen `window.__OFFTRAY_SHELL__` exists only in the main frame
  at the active origin and accepts four validated messages. `open_external`
  accepts `http`, `https` and `mailto` only after a real key or mouse press in
  the app. There is no file, process, shell or network bridge.
- **Navigation, requests, downloads**: URL-only navigation policy (active
  origin and `about:blank`/`about:srcdoc`); a content rule list blocks every
  request except the active origin, its `blob:` URLs and `data:` images and
  fonts (plus `https:` images while "Load images" is on); downloads only from
  the active origin or its `blob:` URLs, through a save panel, quarantined.

## Consequences

What Tauri cannot enforce, compared with the Swift shell:

- Navigation decisions see only a URL, not the frame, navigation type or user
  gesture.
- A same-origin sub-frame can call `parent.__OFFTRAY_SHELL__.post` (as in any
  browser). Mail frames run no scripts, so mail cannot.
- JavaScript cannot be disabled per navigation; Safe Browsing lookups and
  media capture are WebKit defaults.
- On a wrong IPC invoke key, Tauri prints the expected key to stderr.

Passkeys in the webview are not expected to work for self-hosted domains
(WebAuthn in `WKWebView` needs Associated Domains bound to a Developer ID
team) and are untested; pairing codes work. The Keychain items use the login
keychain (the data-protection keychain needs an entitlement an ad hoc build
cannot have), so a rebuilt app asks once for access to existing keys.

## Alternatives considered

- **Keep the Swift shell.** Rejected: macOS-only, a second language for the
  shell's policy code.
- **Electron.** Rejected: bundles a browser engine and a Node runtime; larger
  and harder to lock down.
