# The desktop app (macOS)

The Offtray desktop app is a small, locked-down Tauri shell around the web UI
of an Offtray server. It does not have a mail engine of its own; it either
runs `offtray-server` on this Mac or connects to one you host elsewhere.

> [!IMPORTANT]
> The Mac beta is available for testing. Use demo data or a dedicated test mailbox.
> The app is built and signed locally on your Mac. Keep Gatekeeper enabled
> and do not redistribute the resulting bundle.

## Install with Homebrew

You need Apple Silicon, macOS 14 or later, the Xcode Command Line Tools
(`xcode-select --install` if missing) and Homebrew. Homebrew installs the build
dependencies and compiles the app and server. Allow several minutes and
several GB of temporary disk space. No paid Apple account is needed.

Review the [formula](../../Formula/offtray.rb) before running these commands.
The tap uses the public Offtray repository. On Homebrew versions that require
trust, the second command trusts just this formula.

```sh
brew tap bradwasf/offtray https://github.com/bradwasf/offtray.git
if brew help trust >/dev/null 2>&1; then brew trust --formula bradwasf/offtray/offtray; fi
brew install bradwasf/offtray/offtray
offtray --link
offtray
```

The optional `offtray --link` command adds a shortcut in your home **Applications** folder.
It follows upgrades and refuses to overwrite an existing app. Open it
in Finder or run `offtray` again. Choose **This Mac** to run the bundled
server automatically. No browser, separate service or `brew services`
command is required.

**Updates.** Back up first and quit Offtray from the menu bar. Closing
the window can leave it running. In **This Mac** mode, the first launch of
this version upgrades the local database to schema 10. Earlier versions
cannot reopen it. Keep the pre-upgrade backup if you need to go back.
Then run

```sh
brew update
brew upgrade bradwasf/offtray/offtray
offtray
```

The app says “Built from source”. Homebrew tracks the source
snapshot separately from the app version. macOS may ask again for access
to the login Keychain or app container after a rebuild. Check the requesting
app before approving. Confirm your accounts and settings are intact and
check Open at Login if you enabled it. If access fails, keep the existing
data and keys while investigating.

**Removal.** Use **Stop and unregister** in Settings, quit, then run
`brew uninstall bradwasf/offtray/offtray` and `brew untap bradwasf/offtray`.
Remove just the shortcut you created in Finder. The encrypted mail store
and Keychain items remain unless you explicitly
[remove local data](#uninstall-and-remove-data) before uninstalling.

## Two modes

|                        | Host mode ("This Mac")                                                    | Client mode ("On a server I host")                                                                                                     |
| ---------------------- | ------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Where the server runs  | On this Mac, started and supervised by the app                            | Anywhere you run `offtray-server`                                                                                                      |
| Where keys live        | This Mac's login Keychain (database key and blob key, not synchronizable) | On the server machine                                                                                                                  |
| When mail syncs        | While this Mac is on, awake and you are logged in                         | Whenever the server machine runs                                                                                                       |
| How the app reaches it | `http://127.0.0.1:<port>` over a private stdio pipe and loopback          | `https://` address you registered (plain `http://` only for loopback addresses)                                                        |
| Sign-in                | Automatic: the app proves local presence with a per-launch secret         | A pairing code (or recovery code) in the server's sign-in screen; passkeys are not expected to work in the app for self-hosted domains |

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

![The desktop app's first screen: where does your Offtray server run?, dark theme](../assets/screenshots/desktop-welcome-dark.png)

![Host mode: run your server on this Mac, light theme](../assets/screenshots/desktop-this-mac-light.png)

### Client mode details

Enter the server's address. The app normalises it (no scheme means
`https://`; `http://` is accepted only for `localhost`, `127.0.0.0/8` and
`::1`; no credentials or paths) and checks `GET /api/v1/meta` before saving it:
the server must identify itself as Offtray with the same API version.
Certificate errors cannot be bypassed. Because client mode verifies
certificates with macOS trust evaluation, a private CA you installed in
Keychain Access is accepted by the app's own check. Each saved server gets its
own isolated web data store, so the cookies of different servers never mix.

![Client mode: an Offtray server found at its address, with its version and sign-in methods, light theme](../assets/screenshots/desktop-connect-server-light.png)

The app signs nobody in to a server it does not host: you sign in through the
server's own sign-in screen, normally with a pairing code from another
device or from the server's console (`offtray-server setup-code`). This was
verified by an automated test of the built app against a real headless server
over loopback `http://` (address check, isolated data store, pairing-code
sign-in, the remote inbox, removing the connection). Loading an `https://`
server with a private CA inside the app's webview, and passkeys there, have
**not** been verified.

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
with Corepack, and `make setup` done once.

```sh
make desktop
```

`make desktop` runs `make server` (web UI plus a release server with build
paths remapped and verified) and then `apps/desktop/scripts/build.sh` with that
server. The build bundles the real server as the app's sidecar (signed with
the App Sandbox `inherit` entitlement), remaps build paths in the app too and
fails if the bundle contains the home directory, user name or repository path,
signs ad hoc, runs the app's smoke test with the real server (53 checks in a
sandboxed build) and writes `Offtray-<version>-arm64-dev/Offtray.app`,
`Offtray-<version>-arm64-dev.dmg` and its `.sha256` to `apps/desktop/artifacts/`.
For just the application, run `apps/desktop/scripts/build.sh --app-only`.
This keeps local signing, the sandbox and the smoke test and skips the disk
image. `build.sh --stub` bundles the protocol stub for development.

To work on the app, `make desktop-dev` runs it without bundling: a debug,
unsandboxed build (`tauri dev`) around a debug real server with the web UI,
keeping its data apart from a release install
(`~/Library/Application Support/app.offtray.Offtray.dev`). More options, the
development loop and the security model are in
[`apps/desktop/README.md`](../../apps/desktop/README.md).

Measured for the build of 2026-11-30 on the development Mac: `Offtray.app`
31 MB (the bundled server about 19.9 MB), DMG 15 MB. Idle footprint on that
machine after 300 seconds idle with the window hidden, demo data, real UI:
the app about 27 MB, `offtray-server` about 13 MB, WebKit's page process about
98 MB, all at 0.0 % CPU; about 160 MB in total, most of it WebKit running the
UI. These are measurements on one machine, not guarantees; the full tables
are in [`apps/desktop/README.md`](../../apps/desktop/README.md).

The About panel and Settings identify a locally signed build as “Built from
source”. Do not distribute it, and do not work around Gatekeeper or
quarantine to run it on another Mac. Signed, notarized builds need an Apple
Developer ID and an App Store Connect API key or a `notarytool` Keychain
profile (never an Apple ID password; see
[Packaging and signing](../../apps/desktop/README.md#packaging-and-signing));
that path is written but has not been run.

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

## What has not been verified

Automated checks cover the built, sandboxed app with the real server and UI,
client mode against a real headless server over loopback HTTP, a normal-mode
launch, and the build-path check. They cannot verify, and nobody has yet
verified by hand:

- client mode over HTTPS inside the webview, and passkeys in the webview;
- a real mouse drag of the window and a real double click on the title bar;
- clicking the native menu bar and the menu-bar item (the handlers are called
  directly);
- the save panel, and opening a link in the browser after a real click;
- notifications and the Dock badge on screen, launch at login, the
  first-close notice;
- adding a Gmail account from inside the app against Google itself: the
  smoke test covers the app's side up to Google (the consent link through the
  bridge, the browser's redirect to the sandboxed server, a declined
  consent), but not a real consent and token exchange;
- a Developer ID signed, notarized build.

![The Servers screen listing this Mac and two remote servers, dark theme](../assets/screenshots/desktop-servers-dark.png)

The desktop screenshots on this page come from the setup UI's own screenshot
suite (`corepack pnpm --filter @offtray/desktop screenshots`), which renders
the setup screens in WebKit against an in-memory mock, not from the native
app.

## Uninstall and remove data

1. In Settings, choose **Stop and unregister**: stops the server and removes
   the login item.
2. To also remove local data, choose **Delete local data...** (a separate,
   explicit confirmation): it stops the server and deletes `server/`, `logs/`,
   the two Keychain keys and the stored secrets. Mail at your providers is
   never touched.
3. For a manual build, move the app to the Trash. For Homebrew, use the
   [removal instructions](#install-with-homebrew).
4. Revoke the app passwords or OAuth grants you created for Offtray at your
   providers if you will not use them again.

Removing the local server from the Servers list asks separately whether to
delete its encrypted data; keeping it is the default. The sandbox container
itself is managed by macOS.
