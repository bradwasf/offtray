# @offtray/desktop

The Offtray desktop app for macOS, built with Tauri 2. A thin, locked-down
native shell that either **supervises a local `offtray-server`** (host mode)
or **connects to a server the owner hosts elsewhere** (client mode), and shows
that server's web UI. It follows the trust model in
[`docs/architecture/ARCHITECTURE.md`](../../docs/architecture/ARCHITECTURE.md)
and replaces an earlier Swift prototype (same behaviour, ported policy
matrices).

Identity (name, bundle id, version, minimum macOS) comes from
[`project.config.json`](../../project.config.json): the core crate reads it at
build time, `build.sh` passes it to `tauri build`, and a test fails if
`src-tauri/tauri.conf.json` drifts from it.

## Layout

| Path                                | What                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src-tauri/core/`                   | `offtray-desktop-core`: all policy and state-machine logic, testable without a webview: origins, navigation / download / external-link / request policies, bridge validation, menu catalog, injected scripts, the supervisor state machine and its Tokio driver, instance lock and stale-server reaper, rotating log, Keychain store and secret broker, session handshake, connection validation and `meta` checks, HTTP/TLS clients. `unsafe` forbidden. |
| `src-tauri/macos/`                  | `offtray-desktop-macos`: the one reviewed FFI module (`src/ffi.rs`) for what Tauri does not expose: `WKContentRuleList`, an `NSEvent` input monitor, `UNUserNotificationCenter`, `SMAppService`, `NSSavePanel`, quarantine properties, Dock badge, Finder reveal, `NSAlert`; for the app's own automated checks only, running a compiled-in script in the main frame (`callAsyncJavaScript`) and `WKWebView` snapshots.                                   |
| `src-tauri/src/`                    | The Tauri app: windows, commands, menus, tray, host control, lifecycle, `--smoke-test` (`smoke/`: `real`, `stub`, `client` profiles and the page helpers `page.js`), `--self-check` (debug builds). `unsafe` forbidden.                                                                                                                                                                                                                                   |
| `src-tauri/capabilities/setup.json` | The only static capability: the local setup window.                                                                                                                                                                                                                                                                                                                                                                                                       |
| `src-tauri/entitlements/`           | App (sandbox) and bundled-server (`inherit`) entitlements.                                                                                                                                                                                                                                                                                                                                                                                                |
| `ui/`                               | The setup UI (Vite + React + TypeScript, `@offtray/ui` tokens and primitives, `lucide-react` icons; no remote requests).                                                                                                                                                                                                                                                                                                                                  |
| `scripts/`                          | `dev.sh`, `build.sh`, `test-rust.sh`, `test-client-mode.sh`, `smoke-debug.sh`, `self-check.sh`, `footprint.sh`, `prepare-sidecar.sh`.                                                                                                                                                                                                                                                                                                                     |
| `design/make-tray-icon.swift`       | Menu-bar template icon (from the app icon's artwork). App icons were generated from the legacy icon set (`tauri icon`).                                                                                                                                                                                                                                                                                                                                   |

## Build, run, test

Requirements: Apple Silicon, Xcode command line tools, Rust (pinned), Node 24
with `corepack pnpm`.

```sh
corepack pnpm install                                  # once (scripts/pnpm-locked.sh when sharing a checkout)
corepack pnpm --filter @offtray/desktop dev            # tauri dev around the real debug server and web UI (= make desktop-dev)
corepack pnpm --filter @offtray/desktop dev:stub       # tauri dev around the protocol stub and its test page
corepack pnpm --filter @offtray/desktop test           # setup UI unit tests (Vitest)
corepack pnpm --filter @offtray/desktop typecheck
corepack pnpm --filter @offtray/desktop screenshots    # every screen, dark + light -> apps/desktop/screenshots/ (git-ignored)
apps/desktop/scripts/test-rust.sh                      # the three desktop crates only: rustfmt --check, clippy --no-deps -D warnings, tests
apps/desktop/scripts/build.sh --app-only               # locally signed .app + bundled real server + smoke test
apps/desktop/scripts/build.sh                          # also create a .dmg and .sha256

# End-to-end, after build.sh (exact commands used for the results below):
S=$PWD/target/release-dist/release/offtray-server         # built by build.sh via scripts/build-release.sh
APP=$PWD/apps/desktop/artifacts/Offtray-0.1.0-arm64-dev/Offtray.app
apps/desktop/scripts/test-client-mode.sh --server "$S" --app "$APP"   # client mode against a headless real server
apps/desktop/scripts/smoke-debug.sh --profile stub                     # policy matrix with the stub's test page (debug binary)
apps/desktop/scripts/smoke-debug.sh --profile real --server "$S"       # real profile on a debug binary
apps/desktop/scripts/self-check.sh                                     # normal-mode launch check (debug bundle, visible windows)
apps/desktop/scripts/footprint.sh --app "$APP" [--visible]             # idle footprint
OFFTRAY_REAL_SERVER="$S" apps/desktop/scripts/test-rust.sh             # + meta check against the real HTTPS listener
```

`dev` (`scripts/dev.sh`) builds the web UI and a debug `offtray-server`
through `scripts/build-release.sh --debug --no-verify` (as `make demo` does),
copies it to `src-tauri/binaries/` with `prepare-sidecar.sh --server` and runs
`tauri dev` with `OFFTRAY_DEV_SERVER` pointing at it: the debug app, not
sandboxed, supervising the real server and showing the real web UI, with the
setup UI hot-reloaded by Vite. The server embeds the web UI when it is built,
so after a change under `apps/web` stop the app and run `dev` again
(`--skip-web` reuses `apps/web/dist`; `--server PATH` runs a prebuilt
server). Turn on demo data in the app's Settings for synthetic mail without
an account. `dev:stub` is the earlier loop: the protocol stub
(`crates/offtray-ipc/examples/stub-server.rs`) and its test page, for work on
the bridge, navigation and request policies.

`VITE_DESKTOP_MOCK=1 corepack pnpm --filter @offtray/desktop dev:ui` runs the
setup UI in a browser against an in-memory mock (`?scenario=welcome|starting|running|crashed|servers|remote-only&theme=dark|light`).
The mock is not part of the production bundle.

Debug builds only: `OFFTRAY_DEV_SERVER=/abs/path/offtray-server` runs another
server binary (compiled out of release builds), and `--self-check` exists. Debug builds use the data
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
3. `init` carries the data directory (`server/`, 0700), `webRoot:
"embedded"` (the UI built into the server), the database key and the
   independent `blobKey`, a fresh 256-bit bootstrap secret, the preferred port
   from the last run and the `demo` flag (checked against the stub's
   self-test in `supervisor_stub.rs` and accepted by the real server in the
   smoke test, which starts it with demo data). `ready` must arrive within 30 s and its origin must be exactly
   `http://127.0.0.1:<port>` for the reported port, otherwise the server is
   restarted. `fatal` is shown with a clear title and is not retried (one
   retry on a free port after `port_unavailable`).
4. After `ready`: `GET /healthz` must be exactly `{"status":"ok"}`; then
   `POST /api/v1/auth/desktop/exchange` from Rust (no proxy, no redirects, no
   cookie jar, `Origin: http://127.0.0.1:<port>` set, device name "This
   Mac"). The `offtray_session` cookie (host-only, `HttpOnly`) and the
   session token from the response (`SessionInfo.csrfToken`) are kept in
   memory only (never logged or written). The cookie is installed into the
   webview's cookie store with `Webview::set_cookie`; the token is given to
   the page's main frame as `window.__OFFTRAY_SHELL__.sessionToken` (security
   review F-02: the server requires it as `x-csrf-token` on every session
   route). The window is created per session (a server restart means
   a new token, so a new webview), then navigates to the origin. The app makes
   no session-route requests of its own (`/healthz` is public); the smoke test
   does, with both credentials.
5. `secret.get/set/delete`: keys are validated against the contract pattern;
   only the app's own service is addressable; an invalid key or value is
   answered `ok: false`. The real server keeps its server secret there
   (`server/secret`, created on first run).
6. `activity` (`idle` / `syncing` / `attention`) updates the host status and
   the menu-bar item ("Server running on this Mac", "Syncing…", "An account
   needs attention"; Settings shows an Activity row while not idle). `badge`
   sets the Dock badge, `notify` posts a notification (both skipped in
   automated runs).
7. Supervision: a pure state machine (`supervisor::state`) with states idle,
   starting, running, stopping, stopped, restarting, crashed. Crashes restart
   with exponential backoff (0.5 s doubling to 30 s); more than 5 crashes in 5
   minutes stop retrying and show Retry / Show Logs. Stop is `shutdown`, then
   stdin close + SIGTERM after 5 s, then SIGKILL after 3 s. Event driven: the
   only timers are one-shot.
8. The server never outlives the app: on quit the app stops it gracefully; on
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
and its data store (`remove_profile`). In client mode the app signs nobody
in: the bridge carries no `sessionToken`, the owner signs in through the
server's own web UI (pairing code, passkey, recovery code).

### Client mode end to end (`scripts/test-client-mode.sh`)

A second, headless real server in a temporary directory (`init --key-files
--demo`, `run` on `127.0.0.1:<free port>`); the harness enrols the owner with
the console's setup code and generates recovery codes through the API (the
first-device setup the UI asks for), then mints a pairing code with
`offtray-server setup-code`. The app runs `--smoke-test --smoke-profile client
--smoke-remote http://127.0.0.1:<port>` and reads the pairing code from stdin.
It starts its own local server first (demo data, UI loaded), then:

| Check                             | What is proven                                                                                                                                                                                                                                                                   |
| --------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `client.metaCheck`                | the setup UI's address parsing and `GET /api/v1/meta` check: `product` offtray, `apiVersion` v1, server version, `headless`, setup `ready`                                                                                                                                       |
| `client.webviewAtRemoteOrigin`    | a new main window at exactly that origin, for that connection                                                                                                                                                                                                                    |
| `client.isolatedDataStore`        | the local server's session cookie is **not** in the remote connection's store. Both servers are on `127.0.0.1`, where cookies ignore the port, so a shared store would send it                                                                                                   |
| `client.signInScreen`             | the web UI shows its sign-in screen with the pairing-code method (failed until the web UI fix of `resolveBoot`, see "Known issues"; passes since)                                                                                                                                |
| `client.pairingCodeSignIn`        | pairing-code sign-in in that webview (through the form when the UI offers it; otherwise what the form does from the page: `POST /auth/enroll`, the session token kept where the UI keeps it (`localStorage` `offtray.session.v1`), a reload), then `ui_ready` from the remote UI |
| `client.remoteInbox`              | the remote UI reaches its inbox (both demo accounts, conversation rows)                                                                                                                                                                                                          |
| `client.bridgeAtRemoteOrigin`     | the bridge exists at the remote origin, without a `sessionToken`                                                                                                                                                                                                                 |
| `client.cookiesNotShared`         | after sign-in the remote store has exactly one session cookie, different from the local server's                                                                                                                                                                                 |
| `client.removeDeletesWebviewData` | removing the connection deletes its data store (listed by `fetch_profile_identifiers` before, not after)                                                                                                                                                                         |

**HTTPS.** The webview trusts only the system trust store, and the app has
no way to trust a private CA other than the owner installing it in Keychain
Access (which tests must not do). So the webview is driven over loopback
`http://` (the one plain-HTTP form the app accepts), and the HTTPS side is
tested at the level the app can verify itself: `core/tests/real_server.rs`
(run by the script, or `OFFTRAY_REAL_SERVER=... test-rust.sh`) starts the real
server with its built-in TLS listener, a CA and certificate generated at
runtime for `mail.offtray.test`, and `--origin https://mail.offtray.test:<port>`,
and runs the app's meta check with that CA as an extra verifier root and the
name resolved to 127.0.0.1 in the test client only: success, then
`UntrustedIssuer` with the system roots only, `IncompatibleVersion`,
`WrongName` by IP, and no meta document over plain HTTP to the TLS port.
**Not tested: the webview loading an HTTPS origin, and sign-in there.**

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
window and webview only, and exactly three permissions: `allow-shell-post`,
and Tauri's `core:window:allow-start-dragging` and
`core:window:allow-internal-toggle-maximize` (used by Tauri's own
`data-tauri-drag-region` handler). No other core or plugin permission is
granted to remote content (the smoke test shows `plugin:window|close`,
`set_title`, `plugin:app|version` and setup commands denied); capabilities of earlier labels match no live window. Tauri injects
its IPC script and the per-run invoke key into the **main frame only**; the
smoke test proves that a same-origin sub-frame has no `__TAURI_INTERNALS__`,
an opaque-origin sandboxed frame cannot reach the parent bridge and its
guessed-key IPC posts are dropped, and that setup commands and core plugin
commands are refused from the page.

**Bridge.** At document start, in the main frame only and only when
`location.origin` is the active origin, a frozen, non-writable
`window.__OFFTRAY_SHELL__ = { platform: 'macos', version, post(message) }`
(plus `sessionToken` in host mode, see "Host mode") is defined. Tauri injects
initialization scripts into the main frame only; the smoke test shows the
mail frame has neither the object nor the token. `post` forwards one argument to `shell_post`, which accepts exactly
the four `WebToShell` messages field for field (no extra keys, no coercion),
at most 16 KiB, only from the active main webview whose URL is at the active
origin. `open_external` accepts only `http`, `https` and `mailto` (no
credentials, whitespace, control or bidi characters) and needs a real key or
mouse press in the app within 5 s (an `NSEvent` monitor; page scripts cannot
fake it), rate-limited to one per second; it opens the default app with
`NSWorkspace`. `remote_images` recompiles the request rules. There is no
file, process, shell or network bridge.

**Title bar.** The web UI draws under the traffic lights (overlay title bar)
and marks its pane headers with `data-tauri-drag-region`; Tauri's own handler
(the window plugin's init script) starts the drag on a press on such an
element (not on a button, link, input or other interactive element inside
it) and zooms on a double press. The earlier native 28 px strip emulation
(`shell_window` and a mousedown handler in the bridge script) is removed. The
smoke test presses the top 28 px of the real UI with synthetic events and
observes Tauri's handler (it cancels and stops the press when it drags): the
sidebar and list headers drag; header controls (4) and pane separators (2)
are never taken; no control sits in the top 28 px; a double press zooms and
a second one restores. The empty reader pane is **not** draggable (web UI
bug, see "Known issues"). A real mouse drag cannot be automated without
Accessibility permission and was not performed.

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

The Swift shell was removed from the tree in `0e3a44c` and remains in git
history.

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

| Need                  | How                                                                           | Evidence (`--smoke-test` of the built app, real server)                                                                                                                        |
| --------------------- | ----------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Spawn the server      | `Contents/MacOS/offtray-server` signed with exactly `app-sandbox` + `inherit` | `server.ready`; `sandbox.serverCannotWriteOutsideContainer`: the bundled server started again with `dataDir` `/private/var/tmp/…` answers `fatal internal` and creates nothing |
| Loopback listener     | `network.server` (inherited)                                                  | `server.ready` (origin `http://127.0.0.1:<port>`), `http.healthz`, exchange, page load, `server.portReleased`                                                                  |
| Database, sync        | the container's Application Support                                           | `sandbox.serverWorksInsideContainer`: `mail.db` in the container, both demo accounts synced from the mock provider, `ipc.activity` (sync requests answered `204`)              |
| Outbound HTTPS / mail | `network.client`                                                              | not exercised (the mock provider needs no network); the app's own meta check runs unsandboxed in `real_server.rs`                                                              |
| OAuth redirect        | the loopback listener; the browser is opened by the app, not the server       | `gmail.*`: the consent link leaves through the bridge, and the system browser's redirect reaches the sandboxed server's callback                                               |
| Data                  | the container's Application Support                                           | `dataDir.mode0700`                                                                                                                                                             |
| Keychain              | login keychain items owned by the app                                         | `keychain.databaseAndBlobKeys`, `ipc.secretBrokerRoundTrip`, `cleanup.keychain`                                                                                                |
| Attachments           | `files.user-selected.read-write` via the save panel                           | `download.savedQuarantinedNeverOpened` (the panel itself is skipped in automated runs)                                                                                         |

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
container itself. Where something must happen outside, the UI asks the app
through the bridge. Gmail's consent page is the example: the server only
builds the link, the UI hands it to `open_external` on the owner's click, the
app opens the default browser, and Google redirects that browser to the
server's loopback callback, which the sandbox allows (`network.server`). No
extra contract message is needed.

## Packaging and signing

For a local app bundle, run `apps/desktop/scripts/build.sh --app-only`.
This keeps the sandbox, path checks, ad hoc signature, build label and
smoke test. It skips DMG creation. It requires a real server and rejects
release modes and signing credentials. In an environment without an
interactive login, add `--no-smoke` and run the
[smoke test](#smoke-test) in a logged-in session afterward.

`scripts/build.sh [--server PATH | --stub] [--out DIR] [--no-smoke]` is
the default packaging path used by `make desktop`.

1. sidecar: by default the **real server**, built with the web UI embedded
   through the repository's `scripts/build-release.sh` (path-remapped,
   verified, `target/release-dist/release/offtray-server`); `--server PATH`
   bundles a prebuilt one (`make desktop` passes the same binary); `--stub`
   bundles the protocol stub instead (its smoke profile then runs);
2. `tauri build --target aarch64-apple-darwin --bundles app --no-sign` with
   identity from `project.config.json`, setup UI built first, with the same
   build-path remapping as `build-release.sh` (security review F-09):
   `CARGO_ENCODED_RUSTFLAGS` gains `--remap-path-prefix` for the repository
   (logical and physical path), the rustup toolchain, `RUSTUP_HOME`,
   `CARGO_HOME` and `HOME`; `CFLAGS`/`CXXFLAGS` gain `-ffile-prefix-map` for
   the same (AWS-LC and other C code); flags the caller set are kept;
3. **build-path check** before signing: every file of the bundle (both
   Mach-O binaries, the plist, resources) and the assets the binaries embed
   compressed (`apps/desktop/ui/dist`, `apps/web/dist`) are searched for the
   home directory, the user name and the repository's absolute path; any
   occurrence fails the build. The counts before (the previous artifact) and
   after are printed once;
4. stamps `OfftrayBuildKind`, signs the server then the app with the hardened
   runtime, `codesign --verify --deep --strict`;
5. notarizes and staples when a notarization method is set (below); a
   configured notarization that fails stops the build;
6. runs the smoke test of the built app (`real` profile with the real
   server) and checks that the sandbox probe left nothing in `/private/var/tmp`;
7. verifies the local “built from source” label and `OfftrayBuildKind` before
   returning the app bundle for `--app-only`;
8. otherwise builds the DMG (`hdiutil`, UDZO, with an Applications link),
   checks the `.sha256` and prints sizes.

Artifacts: `artifacts/Offtray-<version>-arm64[-dev]/Offtray.app` (with the
smoke test's `smoke-test.json` beside it), `artifacts/Offtray-<version>-arm64[-dev].dmg`
and `.dmg.sha256`.

Exact command of the last verified build (2026-11-30, after the F-09
change): `apps/desktop/scripts/build.sh` (it runs `scripts/build-release.sh`,
which builds the web UI and the server). Result: `build-release: clean` (home
directory, repository path, user name: 0 each in the server), then for the
bundle `Contents/MacOS/Offtray 0`, `Contents/MacOS/offtray-server 0`,
`apps/desktop/ui/dist 0`, `apps/web/dist 0`, "occurrences in the bundle:
before 2319, after 0" (`strings -a … | grep -c /Users/` on the app binary:
652 before, 0 after; dependency panic locations now read
`/cargo/registry/src/…`). `codesign --verify --deep --strict` valid,
entitlements app `app-sandbox`, `network.client`, `network.server`,
`files.user-selected.read-write`; server `app-sandbox`, `inherit`; smoke test
pass (46/46, sandboxed, development build); `Offtray-0.1.0-arm64-dev.dmg: OK`;
About panel "0.1.0 (local development build)". Sizes: `Offtray.app` 31 MB
(32,296,960 bytes on disk; the bundled server 19,885,568 bytes), DMG 15 MB
(15,371,174 bytes).

Without `APPLE_SIGNING_IDENTITY`, the app signs locally and displays
**Built from source**. About and Settings explain that Apple has not
notarized this copy. The internal `local-development` stamp and `-dev`
artifact suffix stay the same. Keep this copy on the Mac that built it. Do not distribute it, and do not work around
Gatekeeper or quarantine to run it elsewhere.

Signed, notarized builds (owner prerequisites): an Apple Developer Program
membership, a **Developer ID Application** certificate in the keychain, and
one of the two notarization methods below. Neither puts a secret on a
command line; `build.sh` refuses `APPLE_ID` / `APPLE_PASSWORD` (Apple ID and
app-specific password), because `notarytool` would receive the password as
an argument that other processes can read.

- **App Store Connect API key** (what the release workflow uses): create a
  team key with the Developer role in App Store Connect (Users and Access >
  Integrations > App Store Connect API), download `AuthKey_<key id>.p8` once,
  keep it outside the repository and `chmod 600` it (`build.sh` refuses a
  key file that group or others can read).

  ```sh
  APPLE_SIGNING_IDENTITY="Developer ID Application: … (TEAMID)" \
  APPLE_API_KEY=<key id> APPLE_API_ISSUER=<issuer id> \
  APPLE_API_KEY_PATH=/path/to/AuthKey_<key id>.p8 \
    apps/desktop/scripts/build.sh
  ```

- **notarytool Keychain profile** (convenient on your own Mac): store the
  credentials in the Keychain once, answering the prompts rather than
  passing the secret as an option,

  ```sh
  xcrun notarytool store-credentials offtray-notary
  APPLE_SIGNING_IDENTITY="Developer ID Application: … (TEAMID)" \
  APPLE_NOTARY_PROFILE=offtray-notary apps/desktop/scripts/build.sh
  ```

Set one method only: the three `APPLE_API_*` variables together, or
`APPLE_NOTARY_PROFILE`; anything else fails before the build starts. With
neither, a Developer ID build is signed but not notarized. `build.sh`
removes all of these variables from the environment of every process it
starts.

Distributable builds come from the release workflow
(`.github/workflows/release.yml`, started by hand with kind `release`),
which splits the build from the signing so that the Developer ID never
shares a machine with code from the build (security review N-2):

- job `build` has no environment and no secrets. It installs the
  dependencies and runs every build, then
  `build.sh --unsigned-release --server PATH`: steps 1-4 and 6 above, with the
  app stamped `release` (no “built from source” label in the About panel)
  but signed ad hoc, no notarization and no DMG, written to
  `<out>/Offtray-<version>-arm64-unsigned/Offtray.app`. It refuses any
  signing or notarization setting. The job uploads the app and the unsigned
  server as one zip and passes its SHA-256 as a job output.
- job `sign` (the protected `release` environment) checks the zip against
  that hash, imports the Developer ID certificate into a temporary keychain
  with the private key non-extractable (`security import -x`) and the
  `.p12` password on a descriptor only (`openssl pkcs12 -passin fd:3`, never
  `security import -P`), signs the standalone server, then runs
  `build.sh --sign-only APP --out DIR`. That mode runs no pnpm, cargo, rustc
  or tauri: it checks that APP is this app at this version stamped
  `release`, checks its build paths, signs it inside out, notarizes and
  staples it, then builds, signs, notarizes and staples the DMG. It refuses
  to run without both `APPLE_SIGNING_IDENTITY` and a notarization method, so
  a release build is never signed but not notarized. An `always()` step
  deletes the keychain and the notarization key. The job executes nothing
  from the build, not even the signed app (security review M-2): the
  runner's own process keeps every secret the job references in memory,
  where root (passwordless on these runners) can read it. It uploads the
  archive, the DMG and `SHA256SUMS` as `signed-release-build` and passes the
  SHA-256 of `SHA256SUMS` as a job output.
- job `smoke-signed` has no environment and no secrets. It checks those
  files against that hash, copies the app out of the DMG (the copy users
  get), checks its signature, stapled ticket and Gatekeeper assessment, and
  runs `build.sh --smoke-only APP`. Only then is the build labelled
  `release`. It uploads nothing.
- job `attest` runs on that label alone: it checks the files from `sign`
  against the hash again, attests them and only then publishes them as
  `offtray-macos-arm64-release`. The manifest-signing job also requires the
  label and takes the files from `sign`, checked the same way.

The `release` environment must define all six Apple secrets for such a run:
`APPLE_CERTIFICATE` (base64 of the `.p12`), `APPLE_CERTIFICATE_PASSWORD`,
`APPLE_SIGNING_IDENTITY`, and the API key as `APPLE_API_KEY_ID`,
`APPLE_API_ISSUER_ID` and `APPLE_API_KEY_P8_BASE64` (`base64 -i
AuthKey_<key id>.p8`); `sign` fails if any is missing. It writes the key to
an owner-only file under `$RUNNER_TEMP`, deleted by the `always()` step.
Kind `development` (the default) runs only `build`, with the `make desktop`
path: ad hoc, labelled not for distribution.

This path (timestamped signature, `notarytool submit --wait`, `stapler
staple`, `spctl --assess`) is written but has **not been run**: there is no
Developer ID on the build machine.

## Smoke test

`Offtray.app/Contents/MacOS/Offtray --smoke-test [--smoke-profile real|stub|client] [--smoke-remote ORIGIN] [--smoke-output FILE] [--smoke-hold SECONDS [--smoke-visible]]`
runs without visible windows or a Dock icon and quits by itself (0 pass, 1 a
check failed, 2 watchdog after 150 s plus the hold; the watchdog stops the
server and deletes the test Keychain items and data before exiting).
Temporary data directory, Keychain service
`<bundleId>.tests.smoke-<random>`, demo data, no notifications, Dock badge,
save panels, browser or login items; everything it created is deleted,
including each connection's webview data store. In a sandboxed build
`--smoke-output` must point into the container; stdout is the default. The
result JSON has `result`, `profile`, `passed`, `failed`, `sandboxed`,
`developmentBuild`, the `activity` and `badge` sequences and every check.

The checks drive the real UI through compiled-in page helpers
(`src/smoke/page.js`, run in the main frame with `callAsyncJavaScript`):
clicks, the native menu command, "Load images", an attachment download.

**`real`** (default; what `build.sh` runs), 53 checks in a sandboxed build
(51 unsandboxed, without the two sandbox checks): server ready, handshake
(`/healthz`, exchange with `Origin`), both keys, data dir 0700, `/healthz`
exact body, session routes with cookie + `x-csrf-token` (and whether the
cookie alone is still accepted: records which side of the F-02 server change
the run met), rule list, page at the origin, one `HttpOnly` session cookie,
hidden window, `ui_ready`, the bridge global (keys `platform`, `post`,
`sessionToken`, `version`; frozen, non-writable, non-configurable, tamper
resistant; the token is the app's session token), the UI's Mac layout, the
inbox with both demo accounts in the sidebar and conversation rows, a
desktop session, `command_palette` from the native side opens and closes the
palette, title-bar drag regions / no controls in the top strip / double-click
zoom, only the drag commands of the window plugin allowed, a conversation
with blocked remote images opened: the mail frame is an `srcdoc` frame
sandboxed without `allow-scripts` and with a `default-src 'none'` CSP, has
no bridge, token or IPC global, and a script inserted into it does not run
(so its post to the parent bridge never arrives); an `https:` image probe to
a local TCP listener gets **0** connections before "Load images", connections
after the UI posted `remote_images {enabled:true}`, and none after leaving
the message (`enabled:false`); an attachment downloaded through the UI's
`blob:` + `<a download>` path is saved (automated runs skip the panel),
quarantined and never opened; `open_external` without a user gesture refused;
`window.open` denied; a foreign navigation cancelled; the secret broker
(server secret stored under the test service); `activity` syncing → idle after
the page requests a sync of both accounts; `badge`; no protocol anomalies;
adding a Gmail account up to Google (Settings from the native command,
Accounts, Add account, Gmail, a synthetic client ID and secret, Continue:
the UI shows the app server's own loopback redirect URI, the consent link is
`https://accounts.google.com` with that redirect URI, `gmail.modify`, PKCE
S256, a state and no client secret; "Open Google sign-in" posts
`open_external`, which the bridge accepts and the gate holds for want of a
real click; Google's redirect for a declined consent, sent from outside the
webview as a browser sends it (no cookie, no `Origin`, cross-site), gets the
static callback page; the UI's poll shows the refusal, nothing is connected,
and the same redirect again is refused); sandbox probe (sandboxed builds); graceful stop, process gone, port released;
cleanup.

**`stub`** (`scripts/smoke-debug.sh --profile stub`, debug binary with
`OFFTRAY_DEV_SERVER` = the stub), 46 checks: the stub's test page probes what
needs a cooperating page: exact `init` payload, argv and environment, secret
round trip and invalid-key reply, same-origin sub-frame and opaque sandboxed
frame isolation with guessed IPC keys, refused setup/plugin commands, foreign
image/fetch/iframe blocked, `data:` image allowed, `remote_images` scope
(`http:` stays blocked), 17 invalid bridge payloads refused, zero hits on a
second loopback origin, cancelled navigations, two downloads, unknown message
types ignored.

**`client`**: see "Client mode end to end".

`--smoke-hold` keeps the app idle (server and page up) after the checks for a
footprint measurement; `--smoke-visible` shows the main window meanwhile.

## Normal-mode launch check (`--self-check`, debug builds)

`scripts/self-check.sh` builds a debug bundle (`tauri build --debug`, the
sidecar in `src-tauri/binaries`, normally the real server) and runs
`Offtray --self-check --self-check-output FILE --self-check-screenshots DIR`:
the normal start path (`lifecycle::start_normal`) with visible windows,
temporary data and a test Keychain service, no notifications, badge, login
item, browser or notices. It records:

1. first launch, nothing saved: one window (`home`, the welcome screen), the
   menu bar (8 menus with every item and its id), the menu-bar item and its
   menu;
2. launch with a saved local server: the status screen first, then the main
   window with the real UI (inbox, both demo accounts) and the setup window
   closed; the menu-bar item's status ("Server running on this Mac") and menu;
   the `command_palette` menu action reaches the page;
3. Host Settings… and Servers… (menu actions) open the setup window on those
   screens;
4. server stopped, Keychain items and data deleted, exit.

Screenshots are `WKWebView` snapshots (no screen-recording permission):
`selfcheck-01-welcome.png`, `-02-inbox.png`, `-03-settings.png`,
`-04-servers.png` in `apps/desktop/test-results/self-check/` (git-ignored).
Menu actions are invoked through the app's menu handler, not by clicking the
menu bar (that would need Accessibility permission). The second phase runs
in the same process as the first rather than as a fresh launch.

## Settings, lifecycle, uninstall

- **Keep the server running when the window is closed** (default on): the
  app stays in the menu bar (Dock icon hidden while no window is open); the
  first time, a notice explains it. Off, or in client mode, closing the last
  window quits. Quitting always stops the server.
- Menu bar item: status (running / starting / restarting / stopped /
  connected to …), Open, Start / Stop / Restart (host mode), Servers…,
  Settings…, Quit. While the local server runs, the status line follows its
  `activity`: "Server running on this Mac", "Syncing…" or "An account needs
  attention".
- Settings: server state, address, version, uptime, Show in Finder, Show
  Logs, Start / Stop / Restart, keep running, open at login
  (`SMAppService.mainApp`; only an explicit toggle changes it), demo data
  (next restart).
- Uninstall: **Stop and unregister** stops the server and removes the login
  item. Quit and uninstall through Homebrew or move a manually installed
  app to the Trash. **Delete local data…** (separate
  explicit confirmation) stops the server and deletes `server/`, `logs/`, the
  two keys and the stored secrets. Mail at the providers is never touched.
  Removing the local server from Servers asks separately whether to delete
  the encrypted data; keeping it is the default. The sandbox container itself
  is managed by macOS.

## Footprint

Measured 2026-11-30 on the built, sandboxed local development build (the
F-09 build above) with the **real** server that requires the session token
(F-02), demo data with both mock accounts synced, Apple Silicon, macOS 27,
with `scripts/footprint.sh --app <Offtray.app> [--visible]`: the `real`
smoke profile runs first (UI loaded on the inbox, a conversation opened, a
sync of both accounts), then the app idles with `--smoke-hold`; after **300 s
idle**, `top -l 4 -s 30 -stats pid,command,cpu,mem,idlew` (MEM is the
physical footprint; IDLEW per 30 s sample, the value of the last samples)
and `ps -o rss,time`.

Window hidden (smoke mode; WebKit background throttling disabled for the
checks, so this overstates the page's idle cost):

| Process                     | CPU (each 30 s sample) | Footprint (`top` MEM) | RSS (`ps`) | Idle wakeups / 30 s | CPU time since start |
| --------------------------- | ---------------------- | --------------------- | ---------- | ------------------- | -------------------- |
| Offtray (app)               | 0.0 %                  | 27 MB                 | 105 MB     | 25                  | 0.30 s               |
| offtray-server (2 accounts) | 0.0 %                  | 13 MB                 | 29 MB      | 0                   | 0.19 s               |
| WebKit WebContent (real UI) | 0.0 %                  | 98 MB                 | 129 MB     | 1–2                 | 0.99 s               |
| WebKit GPU                  | 0.0 %                  | 17 MB                 | 29 MB      | 2                   | 0.20 s               |
| WebKit Networking           | 0.0 %                  | 6.1 MB                | 16 MB      | 1                   | 0.19 s               |

Window visible on the inbox (`--smoke-visible`):

| Process           | CPU (each 30 s sample) | Footprint | RSS    | Idle wakeups / 30 s | CPU time since start |
| ----------------- | ---------------------- | --------- | ------ | ------------------- | -------------------- |
| Offtray (app)     | 0.0 %                  | 29 MB     | 93 MB  | 5                   | 0.33 s               |
| offtray-server    | 0.0 %                  | 13 MB     | 24 MB  | 0                   | 0.23 s               |
| WebKit WebContent | 0.0–0.1 %              | 108 MB    | 96 MB  | 0                   | 0.91 s               |
| WebKit GPU        | 0.0 %                  | 20 MB     | 21 MB  | 1                   | 0.19 s               |
| WebKit Networking | 0.0 %                  | 7.4 MB    | 9.5 MB | 1                   | 0.18 s               |

During the visible run an unrelated WebKit test run started on the machine;
its processes were excluded by hand (the script now keeps only WebKit
processes started within 60 s of the app). Machine memory pressure was high
then (about 45 GB used), which lowers RSS. An earlier measurement the same
day (server before F-02) gave the same picture: app 27–28 MB, server 12 MB,
WebContent 98–101 MB, app 8–13 idle wakeups per 30 s.

Total footprint about 160 MB, most of it the WebContent process running the
real UI (the stub's test page needed 18 MB). RSS counts shared framework
pages and overstates. The app runs no periodic timers of its own
(supervisor timers are one-shot, the menu-bar item updates on status
changes, Settings refreshes the uptime once a minute only while open; the
automated-run helpers poll only while a check waits). Its 5–25 idle wakeups
per 30 s vary between runs and were not attributed further: `powermetrics`
and `spindump` need root, and `sample`/`vmmap` cannot attach to a
hardened-runtime process. With the stub's static page they were 1 per 30 s,
so they follow WebKit's activity for the page, not a timer in the app.

## Known issues found in other components

1. **Web UI: no sign-in screen in client mode** (fixed by the web owner in
   `boot.ts` the same day; `client.signInScreen` and the form sign-in pass
   since; kept here for the record). `apps/web/src/app/boot.ts`
   `resolveBoot`, `case 'none'`: inside the shell (`env.inShell`) it returns
   `desktop-signed-out` for every server, so a window of the desktop app
   connected to a **headless** server shows "This window isn't signed in …
   Quit and reopen the app" instead of the sign-in screen, and the owner
   cannot sign in from the app at all. Reproduction:
   `scripts/test-client-mode.sh` (check `client.signInScreen`), or any page
   with `window.__OFFTRAY_SHELL__` defined on a headless server with an owner
   and no session. Expected: `sign-in` (or `setup` for `needs_owner`) when
   `meta.mode === 'headless'`; `desktop-signed-out` only for `desktop-host`.
   The test signs in through the page instead (the same `POST /auth/enroll`
   the form makes, keeping the session token where the UI keeps it) so the
   rest of client mode is covered; no workaround in the app. Since the
   server requires the session token on every route (F-02), an owner has no
   way to sign in to a headless server from the app until this is fixed.
2. **Web UI: empty reader pane is not a drag region.**
   `apps/web/src/features/reader/Reader.tsx` (the `.pane-header.reader-empty`
   element) has the CSS drag class but no `data-tauri-drag-region`, so in the
   app the title bar over the reader pane does not move the window while no
   conversation is open (22 of 40 sampled presses in the top 28 px, all over
   the separator or that pane). The sidebar and list headers, and the reader
   toolbar when a conversation is open, work. No workaround in the app (it
   would bring back the custom strip).

## What automation verifies, and what it does not

Verified by automation (commands above): everything listed under "Smoke
test" (built, sandboxed app with the real server and real UI), "Client mode
end to end", "Normal-mode launch check", the build-path check of the bundle and the Rust and UI test suites.

Not verified without a person, or not at all:

- a real mouse drag of the window and a real double click on the title bar
  (synthetic events prove Tauri's handler takes the press and that zoom
  toggles; moving the window needs a real `NSEvent`);
- clicking the native menu bar and the menu-bar item (the menu handlers are
  invoked directly);
- the save panel (automated runs save into their temporary directory) and
  opening a link in the browser after a real click (`open_external` is
  proven refused without one, never opened);
- Gmail beyond the redirect: Google's consent page itself and the sandboxed
  server's token exchange and sync against Google (the `gmail.*` checks
  decline the consent, so no code is exchanged; this needs a Google test
  account and OAuth client, an owner prerequisite);
- notifications and the Dock badge on screen (messages received, display
  skipped), launch at login (never toggled), the first-close notice;
- client mode over HTTPS in the webview (needs the CA in the system trust
  store); passkeys in the webview;
- the visible appearance beyond the `--self-check` snapshots;
- a Developer ID signed, notarized build (no identity on this machine);
- the webview data store of a `--smoke-test` that hits the watchdog (the
  watchdog stops the server and deletes Keychain items and data, but cannot
  remove the data store; it is inside the container or `~/Library/WebKit`).
