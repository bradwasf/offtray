# Running `offtray-server`

This page covers the headless server: building it, creating an installation,
running it, configuration, keys, backups, upgrades, removal and the built-in
checks. Every command and option below exists in the current code;
`offtray-server <command> --help` prints the same information.

The authoritative technical reference is
[`crates/offtray-server/README.md`](../../crates/offtray-server/README.md).

## Install from source

There are no prebuilt binaries yet. On macOS (Apple Silicon; Linux:
[untested](linux.md)):

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
corepack enable && pnpm install
corepack pnpm --filter @offtray/web build
cargo build --release -p offtray-server
```

The result is one file, `target/release/offtray-server`, with the web UI
embedded. Copy it wherever you keep programs, for example a directory on your
`PATH`. Nothing else needs to be installed next to it.

```text
$ offtray-server --help
Commands:
  init         Create a data directory, keys and a configuration file
  run          Run the server (loopback only by default)
  setup-code   Print a new one-time code to sign in (setup or pairing)
  doctor       Check permissions, keys, the database and the configuration
  backup       Write a consistent, encrypted snapshot of the data
  version      Print the version
  desktop-host Used by the Offtray desktop app; not for direct use
  help         Show this help, or help for a command: help <COMMAND>
```

Secrets are never read from command-line arguments or environment variables.

## Create an installation: `init`

```sh
offtray-server init
```

`init` creates the data directory (mode 0700), three independent random
256-bit keys (database key, blob key, server secret) and a commented
`offtray.toml` (0600). It **never overwrites** anything: an existing
configuration, a non-empty data directory, existing key files or existing
Keychain items stop it before anything is written.

| Option                    | Meaning                                                                                                                                                     |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--data-dir DIR`          | Data directory. Default: `~/Library/Application Support/app.offtray.server` on macOS, `$XDG_DATA_HOME/offtray` (default `~/.local/share/offtray`) elsewhere |
| `--key-files`             | Keep the keys in protected files instead of the macOS Keychain (always the case on other systems)                                                           |
| `--key-dir DIR`           | Directory for the key files. Default `<data-dir>.keys`. Must be outside the data directory                                                                  |
| `--keychain-service NAME` | Keychain service for the keys (macOS)                                                                                                                       |
| `--listen ADDR:PORT`      | Address to listen on. Default `127.0.0.1:8484`                                                                                                              |
| `--allow-non-loopback`    | Required with a `--listen` address other than loopback                                                                                                      |
| `--demo`                  | Start with two synthetic demo accounts                                                                                                                      |

### Where the keys live

| Platform and option                              | Keys                                                                                                                                                                                                                                  | Provider credentials (app passwords, OAuth tokens)                             |
| ------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------ |
| macOS, default                                   | Login Keychain, generic passwords `database-key`, `blob-key`, `server-secret` under service `app.offtray.server` (a per-directory suffix for a non-default data directory, so two installations never share keys). Not synchronizable | Login Keychain under service `<service>.secrets`                               |
| macOS with `--key-files`, and every other system | `database.key`, `blob.key`, `server-secret.key`, `secret-store.key` (32 raw bytes each, 0600) in a 0700 directory outside the data directory, by default `<data-dir>.keys`                                                            | `<data-dir>/secrets.json`, encrypted with AES-256-GCM under `secret-store.key` |

`init` prints the key location. **Back up the keys separately from the data**:
without them the database cannot be read, and anyone holding both the data and
the keys can read everything. Never put the key directory inside the data
directory (the server refuses that) or in the same backup as the data.

Keychain items are tied to the binary that created them. After you rebuild
the server, macOS may ask whether the new binary may access them; answer from
a logged-in session. (This is documented for the desktop app; for the
command-line server it is expected but unverified.)

## Run it: `run`

```sh
offtray-server run
```

It listens on `127.0.0.1:8484` unless configured otherwise and, while nobody
owns the server, prints an owner setup code to its console (stderr). Stop it
with Ctrl-C or SIGTERM; it finishes open requests and closes the database
cleanly.

| Option                              | Meaning                                                                                      |
| ----------------------------------- | -------------------------------------------------------------------------------------------- |
| `--config FILE`                     | Configuration file. Default `<data-dir>/offtray.toml`                                        |
| `--data-dir DIR`                    | Data directory (finds `<DIR>/offtray.toml`)                                                  |
| `--listen ADDR:PORT`                | Override the listen address                                                                  |
| `--allow-non-loopback`              | Allow a non-loopback address. Prints a warning; other devices still need a registered origin |
| `--tls-cert FILE`, `--tls-key FILE` | Serve HTTPS with this PEM chain and key (TLS 1.3 only, hybrid `X25519MLKEM768` preferred)    |
| `--origin URL`                      | Register an HTTPS origin at first start (repeatable)                                         |
| `--relying-party-id NAME`           | WebAuthn relying-party ID for those origins (enables passkeys)                               |
| `--demo`                            | Create two synthetic demo accounts if there are none                                         |
| `--web-root DIR`                    | Serve the web UI from a directory (development)                                              |
| `--log LEVEL`                       | `quiet`, `normal` or `debug` (default `normal`)                                              |

Command-line flags override the file. `--origin` and `--relying-party-id` are
used only until origins are set in the web UI (Settings > Hosting); after
that, the stored host configuration is used. See
[remote access](remote-access.md).

Logs go to stderr as plain text. They contain request methods, route
templates, statuses, durations and opaque ids, never mail content, addresses,
cookies, tokens or codes.

### Keeping it running

Running the server as a background service has **not been tested**. The
server needs nothing special from a service manager: start
`offtray-server run --data-dir <dir>` as your own user, send SIGTERM to stop
it, and capture stderr. With Keychain keys on macOS, the login keychain must
be available to the process, which normally means running as a LaunchAgent in
a logged-in session rather than as a system daemon. An untested example
LaunchAgent (`~/Library/LaunchAgents/app.offtray.server.plist`):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- UNTESTED example. Adjust the paths. -->
<plist version="1.0">
<dict>
  <key>Label</key><string>app.offtray.server</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/local/bin/offtray-server</string>
    <string>run</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Background</string>
</dict>
</plist>
```

The setup code goes to stderr; if you claim the server after starting it as a
service, print a new one with `offtray-server setup-code`.

## Configuration reference: `offtray.toml`

`init` writes this file into the data directory (0600). It contains no
secrets. Unknown keys are refused.

```toml
data_dir = "/absolute/path/to/data"

[keys]
source = "keychain"              # "keychain" (macOS only) or "files"
keychain_service = "app.offtray.server"
# key_dir = "/absolute/path/to/data.keys"   # required when source = "files"

[listen]
address = "127.0.0.1:8484"
allow_non_loopback = false
# tls_cert = "/path/to/fullchain.pem"
# tls_key = "/path/to/privkey.pem"

[access]
origins = []                     # e.g. ["https://offtray.<your-tailnet>.ts.net"]
# relying_party_id = "offtray.<your-tailnet>.ts.net"

[server]
demo = false
log = "normal"                   # quiet | normal | debug
# web_root = "/path/to/apps/web/dist"
```

| Key                                 | Default                                | Rules                                                                                    |
| ----------------------------------- | -------------------------------------- | ---------------------------------------------------------------------------------------- |
| `data_dir`                          | set by `init`                          | Absolute path                                                                            |
| `keys.source`                       | `keychain` on macOS, `files` elsewhere | `keychain` is refused on other systems                                                   |
| `keys.key_dir`                      | `<data_dir>.keys`                      | Required for `files`; absolute; must not be inside `data_dir` or contain it              |
| `keys.keychain_service`             | `app.offtray.server`                   | Provider credentials use `<service>.secrets`                                             |
| `listen.address`                    | `127.0.0.1:8484`                       | A socket address                                                                         |
| `listen.allow_non_loopback`         | `false`                                | Required for any non-loopback address                                                    |
| `listen.tls_cert`, `listen.tls_key` | unset                                  | Both or neither; PEM                                                                     |
| `access.origins`                    | `[]`                                   | Exact `https://host[:port]`, at most 8, no loopback hosts, no paths                      |
| `access.relying_party_id`           | unset                                  | A DNS name equal to, or a parent domain of, every origin host; needs at least one origin |
| `server.demo`                       | `false`                                | Create demo accounts when there are none                                                 |
| `server.log`                        | `normal`                               | `quiet`, `normal` or `debug`                                                             |
| `server.web_root`                   | embedded UI                            | Development only                                                                         |

## Files on disk

```text
<data-dir>/                0700
  offtray.toml             0600  configuration (no secrets)
  mail.db, -wal, -shm      0600  SQLCipher database
  blobs/                   0700  encrypted raw messages and attachments
  secrets.json             0600  provider credentials, encrypted (key-file installs only)
<data-dir>.keys/           0700  key-file installs only
  database.key blob.key server-secret.key secret-store.key   0600, 32 bytes each
```

What this encryption does and does not protect against:
[`../security/data-at-rest.md`](../security/data-at-rest.md).

## Check an installation: `doctor`

```sh
offtray-server doctor [--config FILE] [--data-dir DIR]
```

Checks the modes of the configuration, data and key directories and files,
that the keys are available, that the database has no plaintext header, opens
with the keys and passes an integrity check, that the secret store opens, the
listen address, the TLS files and the configured origins. It prints paths and
outcomes, never key material, and exits 1 when something fails. Example from a
fresh demo install (paths shortened):

```text
  ok    data directory <data-dir> is 0700
  ok    key file <data-dir>.keys/database.key is 0600
  ok    the database file has no plaintext header
  ok    database opens and is encrypted (4.20.0 community, commoncrypto, HMAC_SHA512 HMAC, schema 3)
  ok    database integrity check passed
  warn  nobody owns this server yet: run it and enter the setup code it prints
  ok    listens on loopback (127.0.0.1:8484)

0 problem(s), 1 warning(s).
```

## Back up: `backup`

```sh
offtray-server backup --out /path/outside/the/data/dir [--config FILE] [--data-dir DIR]
```

Writes a consistent snapshot while the server runs, into a new or empty
directory outside the data directory:

- `mail.db`: an online `VACUUM INTO` snapshot of the database, encrypted with
  the **same** key and cipher;
- `blobs/`: the encrypted blob files that snapshot references.

The backup opens only with the same keys. It does **not** contain:

- the keys (Keychain items or the key directory): back them up separately and
  store them apart from the backup;
- `offtray.toml`;
- provider credentials (`secrets.json` on key-file installs, or the
  `<service>.secrets` Keychain items). Without them you re-enter app passwords
  or sign in to Gmail again after a restore.

A backup creation is recorded in the server's security log. Backups to a
public-key recipient (hybrid ML-KEM-768 + X25519) are planned, not built.

## Restore

There is no restore command. The procedure below was checked on a demo
installation (2026-11-30) with `doctor` afterwards; it has not been exercised
on a real mailbox.

1. Stop the server.
2. Make sure the installation has the **same keys** the backup was made with
   (same Keychain items or the same key files; restore the key directory from
   your key backup if needed) and an `offtray.toml` pointing at the data
   directory.
3. Move the current `mail.db`, `mail.db-wal`, `mail.db-shm` and `blobs/` out of
   the data directory (keep them until the restore is confirmed).
4. Copy `mail.db` and `blobs/` from the backup into the data directory. Keep
   permissions private (0600 files, 0700 directories); `doctor` reports any
   that are not.
5. Run `offtray-server doctor`. It must report the database as encrypted and
   intact.
6. Start the server. Sessions, passkeys, recovery codes and app-local data
   (pins, snoozes, local drafts) are as they were at backup time; mail syncs
   again from your providers.

If the backup came from a machine whose keys you no longer have, it cannot be
opened. Your mail is still at your providers: create a new installation and
add the accounts again.

## Upgrade

Upgrades are from source until there are releases.

1. `offtray-server backup --out <new dir>` (and confirm you have the keys).
2. Pull the new source and rebuild (UI, then server).
3. Stop the server, replace the binary, start it again.

Database migrations are numbered and forward-only and run automatically when
the store opens, each in one transaction. A failed migration rolls back
completely. A database written by a newer version is refused by an older
binary, so **downgrading requires restoring a backup** made before the
upgrade.

## Uninstall

1. Stop the server (and remove any service definition you created).
2. If you used Tailscale Serve, remove that configuration
   (`tailscale serve reset` removes all Serve configuration on that machine).
3. Delete the data directory and, for key-file installs, the key directory.
4. On macOS with Keychain keys, delete the items of service
   `app.offtray.server` (`database-key`, `blob-key`, `server-secret`) and of
   service `app.offtray.server.secrets` (provider credentials), for example in
   Keychain Access (search for `app.offtray.server`), or:

   ```sh
   security delete-generic-password -s app.offtray.server -a database-key
   security delete-generic-password -s app.offtray.server -a blob-key
   security delete-generic-password -s app.offtray.server -a server-secret
   ```

   Use the service name `init` printed if you used a non-default data
   directory or `--keychain-service`.

5. At each provider, revoke the app password or OAuth grant you created for
   Offtray. Your mail at the providers is untouched by any of this.

## `setup-code` and `version`

- `offtray-server setup-code [--config FILE] [--data-dir DIR]` prints a new
  owner setup code before the server is claimed (24 h; the previous one stops
  working), and a **pairing code** (10 min) afterwards. It works while the
  server runs. See [first run](first-run.md).
- `offtray-server version` prints the version, the API version and whether the
  web UI is embedded.
