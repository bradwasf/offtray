# @offtray/desktop

The Offtray desktop app for macOS, built with Tauri 2. A thin, locked-down
native shell that either **supervises a local `offtray-server`** (host mode)
or **connects to a server the owner hosts elsewhere** (client mode), and shows
that server's web UI. It follows the trust model in
[`docs/architecture/ARCHITECTURE.md`](../../docs/architecture/ARCHITECTURE.md)
and replaces the Swift shell in `legacy/macos-swift-shell` (same behaviour,
ported policy matrices).

Identity (name, bundle id, version, minimum macOS) comes from
[`project.config.json`](../../project.config.json): the core crate reads it at
build time, `build.sh` passes it to `tauri build`, and a test fails if
`src-tauri/tauri.conf.json` drifts from it.

## Layout

| Path                                | What                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src-tauri/core/`                   | `offtray-desktop-core`: all policy and state-machine logic, testable without a webview: origins, navigation / download / external-link / request policies, bridge validation, menu catalog, injected scripts, the supervisor state machine and its Tokio driver, instance lock and stale-server reaper, rotating log, Keychain store and secret broker, session handshake, connection validation and `meta` checks, HTTP/TLS clients. `unsafe` forbidden. |
| `src-tauri/macos/`                  | `offtray-desktop-macos`: the one reviewed FFI module (`src/ffi.rs`) for what Tauri does not expose: `WKContentRuleList`, an `NSEvent` input monitor, `UNUserNotificationCenter`, `SMAppService`, `NSSavePanel`, quarantine properties, Dock badge, Finder reveal, `NSAlert`.                                                                                                                                                                              |
| `src-tauri/src/`                    | The Tauri app: windows, commands, menus, tray, host control, lifecycle, `--smoke-test`. `unsafe` forbidden.                                                                                                                                                                                                                                                                                                                                               |
| `src-tauri/capabilities/setup.json` | The only static capability: the local setup window.                                                                                                                                                                                                                                                                                                                                                                                                       |
| `src-tauri/entitlements/`           | App (sandbox) and bundled-server (`inherit`) entitlements.                                                                                                                                                                                                                                                                                                                                                                                                |
| `ui/`                               | The setup UI (Vite + React + TypeScript, `@offtray/ui` tokens and primitives, `lucide-react` icons; no remote requests).                                                                                                                                                                                                                                                                                                                                  |
| `scripts/`                          | `prepare-sidecar.sh`, `build.sh`, `test-rust.sh`.                                                                                                                                                                                                                                                                                                                                                                                                         |
| `design/make-tray-icon.swift`       | Menu-bar template icon (from the app icon's artwork). App icons were generated from the legacy icon set (`tauri icon`).                                                                                                                                                                                                                                                                                                                                   |

## Build, run, test

Requirements: Apple Silicon, Xcode command line tools, Rust (pinned), Node 24
with `corepack pnpm`.

```sh
corepack pnpm install                                  # once (scripts/pnpm-locked.sh when sharing a checkout)
apps/desktop/scripts/prepare-sidecar.sh                # stub server -> src-tauri/binaries/
corepack pnpm --filter @offtray/desktop dev            # tauri dev (setup UI from Vite, port 5183)
corepack pnpm --filter @offtray/desktop test           # setup UI unit tests (Vitest)
corepack pnpm --filter @offtray/desktop typecheck
corepack pnpm --filter @offtray/desktop screenshots    # every screen, dark + light -> apps/desktop/screenshots/ (git-ignored)
apps/desktop/scripts/test-rust.sh                      # offtray-ipc + desktop workspace: fmt, clippy -D warnings, tests
apps/desktop/scripts/build.sh                          # .app + .dmg + .sha256 + smoke test
```

`VITE_DESKTOP_MOCK=1 corepack pnpm --filter @offtray/desktop dev:ui` runs the
setup UI in a browser against an in-memory mock (`?scenario=welcome|starting|running|crashed|servers|remote-only&theme=dark|light`).
The mock is not part of the production bundle.

Debug builds only: `OFFTRAY_DEV_SERVER=/abs/path/offtray-server` runs another
server binary (compiled out of release builds). Debug builds use the data
directory and Keychain namespace `<bundleId>.dev`, so they never touch a
release install.

## Host mode

1. Keys: the **database key** and the **blob key** are two independent
   32-byte values from the OS CSPRNG, stored as generic passwords in the login
   keychain (service `<bundleId>.database`, accounts `database-key` /
   `blob-key`), not synchronizable, labelled, never logged and never written
   anywhere else. Server secrets live under `<bundleId>.secrets`.
2. The server is spawned as `offtray-server desktop-host` (the bundled
   `Contents/MacOS/offtray-server`) with `env_clear()` plus exactly `PATH`,
   `HOME`, `TMPDIR`, its own process group, stdin/stdout pipes, and stderr to
   `logs/server.log` (2 MiB, two rotations, 0600) on a dedicated thread.
3. `init` carries the data directory (`server/`, 0700), both keys, a fresh
   256-bit bootstrap secret, the preferred port from the last run and the demo
   flag. `ready` must arrive within 30 s and its origin must be exactly
   `http://127.0.0.1:<port>` for the reported port, otherwise the server is
   restarted. `fatal` is shown with a clear title and is not retried (one
   retry on a free port after `port_unavailable`).
4. After `ready`: `GET /healthz` must be exactly `{"status":"ok"}`; then
   `POST /api/v1/auth/desktop/exchange` from Rust (no proxy, no redirects, no
   cookie jar, `Origin` set, device name "This Mac"). The `offtray_session`
   cookie (host-only, `HttpOnly`) is kept in memory only and installed into
   the webview's cookie store with `Webview::set_cookie`; then the window
   navigates to the origin.
5. `secret.get/set/delete`: keys are validated against the contract pattern;
   only the app's own service is addressable; an invalid key or value is
   answered `ok: false`.
6. Supervision: a pure state machine (`supervisor::state`) with states idle,
   starting, running, stopping, stopped, restarting, crashed. Crashes restart
   with exponential backoff (0.5 s doubling to 30 s); more than 5 crashes in 5
   minutes stop retrying and show Retry / Show Logs. Stop is `shutdown`, then
   stdin close + SIGTERM after 5 s, then SIGKILL after 3 s. Event driven: the
   only timers are one-shot.
7. The server never outlives the app: on quit the app stops it gracefully; on
   force quit the kernel closes the pipe and the server exits on stdin EOF;
   a pid + start-time record lets the next launch terminate an orphan (only if
   both match, so a reused pid is never signalled). An exclusive `flock` in
   `shell/instance.lock` makes the app single-instance per data directory
   (Finder/`open` already activate the running app; a second copy started
   directly exits). `tauri-plugin-single-instance` is not used: it relies on a
   socket in `/tmp`.

Data layout (inside the sandbox container for release builds):
`~/Library/Application Support/<bundleId>/` with `server/` (the server's data
directory), `shell/` (lock, pid record, preferred port, settings,
connections) and `logs/`.

## Client mode

No local server. "On a server I host" normalises the address (no scheme means
`https://`; `http://` only for `localhost`, `127.0.0.0/8`, `::1`; no
credentials, no path) and checks `GET /api/v1/meta`: `product` must be
`offtray` and `apiVersion` must equal the app's (`v1`); the result shows the
setup state and the sign-in methods. Errors are specific: not reachable,
timeout, not HTTPS, certificate expired / not yet valid / wrong name /
untrusted issuer / revoked, TLS failure (usually HTTP on an HTTPS port),
redirect, HTTP status, not an Offtray server, incompatible version.
Certificate errors cannot be bypassed.

TLS: Rustls with the AWS-LC provider, key exchange `X25519MLKEM768` first
(then X25519, P-256), TLS 1.3/1.2, certificates verified by macOS trust
evaluation (`rustls-platform-verifier`), so a private CA installed in
Keychain Access works. Tests use a CA generated at runtime (never committed)
and assert that the hybrid group was negotiated.

Each saved connection has its own webview data store
(`profile_identifier`, a random UUID), so cookies and storage of different
servers never mix. Removing a remote connection deletes only the saved entry
and its data store (`remove_profile`).

### Passkeys in the webview

Not expected to work for owner-hosted domains, and **not tested on this
machine**. In `WKWebView`, WebAuthn is available to an app only for relying
parties that are its Associated Domains (an entitlement listing each domain
plus an `apple-app-site-association` file on that domain, both bound to a
Developer ID team) or with Apple's web-browser public-key-credential
entitlement, which Apple grants to browsers. A self-hosting owner's domain
(for example `*.ts.net`) cannot be listed at build time, so neither applies.
Pairing-code and setup-code sign-in work regardless (plain forms in the web
UI). A future option is signing in through `ASWebAuthenticationSession` (the
system browser, where passkeys work) and handing a short-lived code back to
the app; that needs a contract addition.

## Security model of the webview

**Two windows, two trust levels.** The setup window (`home`) loads only the
bundled setup UI (`tauri://localhost`, strict CSP) and holds the only static
capability (`capabilities/setup.json`: the setup commands, event listen /
unlisten, window dragging). The main window loads an **external URL**: the
active server origin.

**IPC for remote content.** The app declares an ACL manifest (`build.rs`), so
every command needs an explicit permission. The main window gets, per launch
of an origin, a fresh label `main-<n>` and a runtime capability
`remote-main-<n>` with `remote.urls = [<exact origin>]`, `local: false`, that
window and webview only, and exactly two permissions: `allow-shell-post` and
`allow-shell-window`. No core or plugin permission is granted to remote
content; capabilities of earlier labels match no live window. Tauri injects
its IPC script and the per-run invoke key into the **main frame only**; the
smoke test proves that a same-origin sub-frame has no `__TAURI_INTERNALS__`,
an opaque-origin sandboxed frame cannot reach the parent bridge and its
guessed-key IPC posts are dropped, and that setup commands and core plugin
commands are refused from the page.

**Bridge.** At document start, in the main frame only and only when
`location.origin` is the active origin, a frozen, non-writable
`window.__OFFTRAY_SHELL__ = { platform: 'macos', version, post(message) }` is
defined. `post` forwards one argument to `shell_post`, which accepts exactly
the four `WebToShell` messages field for field (no extra keys, no coercion),
at most 16 KiB, only from the active main webview whose URL is at the active
origin. `open_external` accepts only `http`, `https` and `mailto` (no
credentials, whitespace, control or bidi characters) and needs a real key or
mouse press in the app within 5 s (an `NSEvent` monitor; page scripts cannot
fake it), rate-limited to one per second; it opens the default app with
`NSWorkspace`. `remote_images` recompiles the request rules. There is no
file, process, shell or network bridge.

`shell_window` implements the title-bar drag strip: the web UI draws under
the traffic lights (overlay title bar); a press in the top 28 px (or on
`[data-tauri-drag-region]`), not on an interactive element, drags the window;
a double press zooms.

**Navigation.** Tauri's navigation handler sees only a URL (not the frame,
the navigation type or a user gesture), so the policy is URL-only: the
active origin and `about:blank` / `about:srcdoc` are allowed, everything
else is cancelled (other origins and ports, `localhost` aliases,
credentials, `javascript:`, `file:`, `data:`, `blob:`, custom schemes).
External links never open from a navigation; the UI uses `open_external`.
`window.open` and `target=_blank` never create a webview.

**Downloads.** Only from the active origin or a `blob:` URL it created
(attachments are saved by the UI through `blob:` + `<a download>`), always
through a save panel with a sanitised default name, never opened, and the
file gets the quarantine attribute (`NSURLQuarantinePropertiesKey`).

**Requests.** A `WKContentRuleList` is attached before the first navigation
(fail closed: the window is not loaded if it cannot be set): block
everything, then allow the active origin, `blob:` URLs of that origin and
`data:` images and fonts; while the UI has sent
`remote_images { enabled: true }`, also `https:` images (nothing else). The
rule JSON and an equivalent Rust model are checked against each other on a
matrix of URLs × resource types. The UI's own CSP and sandboxed `srcdoc`
mail frames remain the primary controls.

**Other.** Dark background `#0B0C0E` (no white flash), link previews off,
zoom hotkeys off, Tauri's file-drop handler off, devtools only in debug
builds, `withGlobalTauri` off. Menu and shortcut commands are delivered as
`CustomEvent('shell-command', { detail })`.

### Compared with the legacy Swift shell

| Legacy (WKWebView directly)                                         | Tauri                                                                                                                                      | Notes                                                                                                                                                 |
| ------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| Navigation policy by frame, type and user activation                | URL-only (`on_navigation`)                                                                                                                 | Main-frame-only rules for `about:blank`/`about:srcdoc` cannot be enforced; external links are never opened from navigations, only through the bridge. |
| Bridge accepted messages only from the main frame's security origin | Tauri injects IPC and the invoke key only into the main frame; capability scoped to the origin; the command checks the webview and its URL | A **same-origin** sub-frame can still call `parent.__OFFTRAY_SHELL__.post` (same principal, as in any browser). Mail frames have no scripts.          |
| JavaScript enabled per navigation only at the origin                | Not available                                                                                                                              | Mail frames rely on their sandbox + CSP.                                                                                                              |
| Non-persistent data store per launch                                | Persistent store per connection                                                                                                            | So remote sign-in survives restarts; removing the connection deletes it.                                                                              |
| Safe Browsing lookups off, media capture denied                     | Not exposed by Tauri                                                                                                                       | WebKit defaults apply.                                                                                                                                |
| Content rule list                                                   | Same, through the FFI module                                                                                                               |                                                                                                                                                       |

Known Tauri behaviour: when an IPC message arrives with a wrong invoke key,
Tauri prints the expected key to stderr (seen when the smoke test's sub-frame
probes post guessed keys). The key only authorises the main frame of a page
that already has it; stderr of a GUI app is not persisted.

## App Sandbox: enabled

Release builds run in the App Sandbox and the bundled server inherits it.

| Need                  | How                                                                           | Evidence (`--smoke-test` of the built app)                                                                                  |
| --------------------- | ----------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| Spawn the server      | `Contents/MacOS/offtray-server` signed with exactly `app-sandbox` + `inherit` | server starts; `sandbox.inheritedByServer`: its attempt to create a file in `/private/var/tmp` fails with permission denied |
| Loopback listener     | `network.server` (inherited)                                                  | `server.ready`, `/healthz`, exchange, page load                                                                             |
| Outbound HTTPS / mail | `network.client`                                                              | not exercised by the stub                                                                                                   |
| Data                  | the container's Application Support                                           | `dataDir.mode0700`, `ipc.initPayload`                                                                                       |
| Keychain              | login keychain items owned by the app                                         | `keychain.databaseAndBlobKeys`, `ipc.secretsRoundTrip`, `cleanup.keychain`                                                  |
| Attachments           | `files.user-selected.read-write` via the save panel                           | `download.savedQuarantinedNeverOpened`                                                                                      |

Tauri signs sidecars with the app's own entitlements, which would give the
server `app-sandbox` without `inherit`. `build.sh` therefore runs
`tauri build --no-sign` and signs inside out itself. Debug builds (`tauri
dev`) are not sandboxed. Not requested: JIT, unsigned memory, library
validation exceptions, Apple Events, camera, microphone, broad file access.
The data-protection keychain (`kSecAttrAccessible…ThisDeviceOnly`,
access-control flags) needs a keychain-access-group entitlement, which an ad
hoc build cannot have (`-34018` observed); the login keychain is used, items
are not synchronizable. Consequence for local builds: after a rebuild macOS
asks once whether the new binary may read the existing keys.

Consequence of the sandbox for the server: it can do nothing outside the
container without a shell-side flow (for example opening the browser for an
OAuth consent page needs a contract message that does not exist yet).

## Packaging and signing

`scripts/build.sh [--server PATH] [--out DIR] [--no-smoke]`:

1. sidecar: `--server PATH` (a real `offtray-server`) or the stub, built in
   release mode (this is the one switch);
2. `tauri build --target aarch64-apple-darwin --bundles app --no-sign` with
   identity from `project.config.json`, setup UI built first;
3. stamps `OfftrayBuildKind`, signs the server then the app with the hardened
   runtime, `codesign --verify --deep --strict`;
4. notarizes and staples when credentials are present;
5. runs the smoke test of the built app;
6. DMG (`hdiutil`, UDZO, with an Applications link) and a `.sha256`, checked.

Artifacts: `artifacts/Offtray-<version>-arm64[-dev]/Offtray.app`,
`artifacts/Offtray-<version>-arm64[-dev].dmg` and `.dmg.sha256`.

Without `APPLE_SIGNING_IDENTITY` the build is ad hoc signed and stamped
**local development build** (About panel, Settings, `-dev` names). It runs
only on the Mac that built it. Do not distribute it, and do not work around
Gatekeeper or quarantine to run it elsewhere.

Signed, notarized builds (owner prerequisites): an Apple Developer Program
membership, a **Developer ID Application** certificate in the keychain, then

```sh
APPLE_SIGNING_IDENTITY="Developer ID Application: … (TEAMID)" \
APPLE_API_KEY=… APPLE_API_ISSUER=… APPLE_API_KEY_PATH=… \
  apps/desktop/scripts/build.sh            # or APPLE_ID / APPLE_PASSWORD / APPLE_TEAM_ID
```

This path (timestamped signature, `notarytool submit --wait`, `stapler
staple`, `spctl --assess`) is written but has **not been run**: there is no
Developer ID on the build machine.

## Smoke test

`Offtray.app/Contents/MacOS/Offtray --smoke-test [--smoke-output FILE] [--smoke-hold SECONDS]`
runs without visible windows or a Dock icon and quits by itself (0 pass, 1 a
check failed, 2 watchdog after 90 s). Temporary data directory, Keychain
service `<bundleId>.tests.smoke-<random>`, no notifications, panels, browser
or login items; everything it created is deleted. It checks: server ready,
handshake, both keys, data directory mode, rule list applied, page loaded at
the origin, session cookie in the webview store, `ui_ready`, init payload,
argv and the minimal environment, secret round trip and the invalid-key
reply, the frozen bridge global (main frame only), sub-frame and
sandboxed-frame isolation, refused setup/plugin commands, blocked foreign
image/fetch/iframe, allowed `data:` image, `remote_images` scope,
`window.open` denied, 17 invalid bridge payloads refused, `open_external`
refused without input, zero hits on a second loopback origin, cancelled
navigations, two downloads saved and quarantined, a `shell-command` round
trip, badge and notify, unknown message types ignored, sandbox inheritance
(sandboxed builds), graceful stop, process gone and cleanup. In a sandboxed
build `--smoke-output` must point into the container; stdout is the default.
`--smoke-hold` keeps the app idle (server and page up) for a footprint
measurement before stopping.

## Settings, lifecycle, uninstall

- **Keep the server running when the window is closed** (default on): the
  app stays in the menu bar (Dock icon hidden while no window is open); the
  first time, a notice explains it. Off, or in client mode, closing the last
  window quits. Quitting always stops the server.
- Menu bar item: status (running / starting / restarting / stopped /
  connected to …), Open, Start / Stop / Restart (host mode), Servers…,
  Settings…, Quit. The protocol has no "syncing" state, so none is shown.
- Settings: server state, address, version, uptime, Show in Finder, Show
  Logs, Start / Stop / Restart, keep running, open at login
  (`SMAppService.mainApp`; only an explicit toggle changes it), demo data
  (next restart).
- Uninstall: **Stop and unregister** stops the server and removes the login
  item; then move the app to the Trash. **Delete local data…** (separate
  explicit confirmation) stops the server and deletes `server/`, `logs/`, the
  two keys and the stored secrets. Mail at the providers is never touched.
  Removing the local server from Servers asks separately whether to delete
  the encrypted data; keeping it is the default. The sandbox container itself
  is managed by macOS.

## Footprint

Measured on the built, sandboxed local development build with the stub
server (Apple Silicon, macOS 27), using `--smoke-test --smoke-hold 260`: all
smoke checks pass, then the app idles with the server running and the page
loaded. After 3 min 36 s, `top -l 3 -s 30 -stats pid,command,cpu,rsize,mem,idlew`
(three samples 30 s apart) and `ps -o rss`:

| Process               | CPU (each 30 s sample) | Memory footprint (`top` MEM) | RSS (`ps`) | Idle wakeups per 30 s |
| --------------------- | ---------------------- | ---------------------------- | ---------- | --------------------- |
| Offtray (app)         | 0.0 %                  | 27 MB                        | 103 MB     | 1                     |
| offtray-server (stub) | 0.0 %                  | 1.9 MB                       | 2.9 MB     | 0                     |
| WebKit WebContent     | 0.0 %                  | 18 MB                        | 37 MB      | 0                     |
| WebKit GPU            | 0.0 %                  | 11 MB                        | 24 MB      | 0                     |
| WebKit Networking     | 0.0 %                  | 5.6 MB                       | 13 MB      | 0                     |

Total memory footprint about 64 MB (RSS counts shared framework pages and
overstates it). Caveats: the window is hidden in smoke mode with WebKit
background throttling disabled; the page is the stub's test page, not the
real web UI; the stub server does no sync. The app itself runs no periodic
timers: supervisor timers are one-shot, the tray updates on status changes,
and the Settings screen refreshes uptime once a minute only while it is open.
