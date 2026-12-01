# The desktop app (macOS)

The Offtray desktop app is a small, locked-down Tauri shell around the web UI
of an Offtray server. It does not have a mail engine of its own; it either
runs `offtray-server` on this Mac or connects to one you host elsewhere.

> [!IMPORTANT]
> There is no downloadable app. Without an Apple Developer ID, the only builds
> are **ad hoc signed local development builds** that run on the Mac that
> built them. The app's own tests (`--smoke-test`) run against a stub server;
> running it with the real `offtray-server` is integration work in progress
> ([status](../implementation-status.md)).

## Two modes

|                        | Host mode ("This Mac")                                                    | Client mode ("On a server I host")                                                       |
| ---------------------- | ------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| Where the server runs  | On this Mac, started and supervised by the app                            | Anywhere you run `offtray-server`                                                        |
| Where keys live        | This Mac's login Keychain (database key and blob key, not synchronizable) | On the server machine                                                                    |
| When mail syncs        | While this Mac is on, awake and you are logged in                         | Whenever the server machine runs                                                         |
| How the app reaches it | `http://127.0.0.1:<port>` over a private stdio pipe and loopback          | `https://` address you registered (plain `http://` only for loopback addresses)          |
| Sign-in                | Automatic: the app proves local presence with a per-launch secret         | Passkeys are not expected to work in the app for self-hosted domains; use a pairing code |

### What "syncs while this Mac is on and you are logged in" means

In host mode the server is a child process of the app, running in your user
session. It stops when you quit the app, log out or shut down, and it does
not run while the Mac sleeps. After a sleep it catches up: sync resumes and
overdue snoozes wake, although a scheduled wake-up can be up to 15 minutes
late after the host slept. Mail is never lost while the server is off; it
stays at your provider and syncs on the next start. Scheduled sends that are
more than 15 minutes overdue are held for you to confirm, not sent
automatically.

If you need mail to sync around the clock, run the server headless on an
always-on machine and use the app in client mode
([self-hosting](../self-hosting/README.md)).

### Client mode details

Enter the server's address. The app normalises it (no scheme means
`https://`; `http://` is accepted only for `localhost`, `127.0.0.0/8` and
`::1`; no credentials or paths) and checks `GET /api/v1/meta` before saving it:
the server must identify itself as Offtray with the same API version.
Certificate errors cannot be bypassed. Because client mode verifies
certificates with macOS trust evaluation, a private CA you installed in
Keychain Access is accepted. Each saved server gets its own isolated web data
store.

## Menu bar behaviour

- **Keep the server running when the window is closed** is on by default: the
  app stays in the menu bar and hides its Dock icon while no window is open.
  The first time, a notice explains this. Off, or in client mode, closing the
  last window quits the app.
- **Quitting always stops the local server.** A force quit closes the pipe and
  the server exits on its own; an orphaned server is cleaned up at the next
  launch.
- The menu bar item shows the state (running, starting, restarting, stopped,
  connected to ...) and offers Open, Start / Stop / Restart (host mode),
  Servers..., Settings... and Quit.
- **Open at login** is off until you turn it on in Settings.
- Optional notifications for new mail are off by default; when on they say
  only "New mail" unless you also choose to show the sender's name.

## Build it from source

Requirements: Apple Silicon, Xcode command line tools, Rust (pinned), Node 24
with `corepack pnpm`, and `pnpm install` done once.

```sh
corepack pnpm --filter @offtray/web build
cargo build --release -p offtray-server
apps/desktop/scripts/build.sh --server target/release/offtray-server
```

`build.sh` builds the setup UI, bundles the server as the app's sidecar
(signed with the App Sandbox `inherit` entitlement), signs ad hoc, runs the
app's smoke test and writes `Offtray-<version>-arm64-dev/Offtray.app`,
`Offtray-<version>-arm64-dev.dmg` and its `.sha256` to `apps/desktop/artifacts/`
(the default `--out`). Without `--server` it
bundles a stub server for development. More options, the development loop
(`corepack pnpm --filter @offtray/desktop dev`) and the security model are in
[`apps/desktop/README.md`](../../apps/desktop/README.md).

A local development build is labelled as such in the About panel and in
Settings. Do not distribute it, and do not work around Gatekeeper or
quarantine to run it on another Mac. Signed, notarized builds need an Apple
Developer ID; that path is written but has not been run.

After a rebuild, macOS asks once whether the new binary may read the existing
Keychain items: ad hoc signed builds cannot use the data-protection keychain,
so the login keychain is used.

## Where data lives

Release builds run in the App Sandbox, so the app's data is inside its
container: `Library/Application Support/app.offtray.Offtray/` under the
container, with `server/` (the encrypted server data directory), `shell/`
(lock, saved connections, settings) and `logs/` (the server's log, rotated at
2 MiB). Debug builds use `app.offtray.Offtray.dev` and a separate Keychain
namespace, so they never touch a release install.

## Uninstall and remove data

1. In Settings, choose **Stop and unregister**: stops the server and removes
   the login item.
2. To also remove local data, choose **Delete local data...** (a separate,
   explicit confirmation): it stops the server and deletes `server/`, `logs/`,
   the two Keychain keys and the stored secrets. Mail at your providers is
   never touched.
3. Move the app to the Trash.
4. Revoke the app passwords or OAuth grants you created for Offtray at your
   providers if you will not use them again.

Removing the local server from the Servers list asks separately whether to
delete its encrypted data; keeping it is the default. The sandbox container
itself is managed by macOS.
