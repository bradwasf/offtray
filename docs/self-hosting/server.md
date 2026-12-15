# Running `offtray-server`

This page covers the headless server: building it, creating an installation,
running it, configuration, keys, backups, upgrades, removal and the built-in
checks. Every command and option below exists in the current code;
`offtray-server <command> --help` prints the same information.

The authoritative technical reference is
[`crates/offtray-server/README.md`](../../crates/offtray-server/README.md).

## Install from source

There are no prebuilt binaries yet. On macOS (Apple Silicon; Linux: see [Linux](linux.md)):

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
make setup
make server
```

`make server` builds the web UI, then a release `offtray-server` through
`scripts/build-release.sh`, which remaps build-machine paths (home directory,
user name, repository path) out of the binary and fails if any remain. The
result is one file, `target/release-dist/release/offtray-server` (about
20 MB), with the web UI embedded. Copy it wherever you keep programs, for
example a directory on your `PATH`. Nothing else needs to be installed next to
it. (A plain `cargo build --release -p offtray-server` works too, but leaves
absolute build paths in the binary.)

```text
$ offtray-server --help
Commands:
  init         Create a data directory, keys and a configuration file
  run          Run the server (loopback only by default)
  setup-code   Print a new one-time code to sign in (setup or pairing)
  doctor       Check permissions, keys, the database and the configuration
  backup       Write a consistent, encrypted snapshot of the data
  healthcheck  Check that the server on this machine answers (exit 0 or 1)
  restore      Check a backup and restore it (also onto a new machine)
  backup-key   Create a key pair for backups encrypted to an offline key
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

It listens on `127.0.0.1:8484` unless configured otherwise. While nobody owns
the server it mints an owner setup code: printed to stderr when stderr is a
terminal, otherwise written to `<data-dir>/setup-code.txt` (0600) with only
the path printed, because service logs may be readable by other accounts (see
[first run](first-run.md)). Stop it with Ctrl-C or SIGTERM; it finishes open
requests and closes the database cleanly.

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

`run` also has `--demo-fixture FILE`, which is for the test suites only: with
`--demo` it delivers a fixture pack's synthetic messages into the demo
account. It is not a configuration key and never touches a real provider.

### Limits that protect the server

These are built in; there is nothing to configure except the trusted proxies
below.

- At most 256 connections (64 in desktop host mode) and 64 per client
  address. When a cap is reached, the oldest connection that never carried a
  signed-in request is closed to make room, so idle or slow anonymous
  connections cannot lock you out.
- 10 seconds to send request headers (also the idle time allowed between
  keep-alive requests) and 10 seconds for a TLS handshake.
- A total deadline for reading a request body: 15 seconds, 60 seconds for large
  drafts, 120 seconds for uploads (which need a session).
- At most 32 requests without a session in flight at once, so anonymous
  clients can never occupy every handler.
- Rate limits on every sign-in route and on expensive session routes, keyed by
  the client's address (or, behind a trusted proxy, the forwarded address).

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

On Linux, use the hardened systemd unit in [Linux](linux.md) or the
container in [container](container.md); both use
`offtray-server healthcheck` to check that the server answers.

Under a service manager stderr is not a terminal, so the setup code is in
`<data-dir>/setup-code.txt`, not in the log. `offtray-server setup-code` run
in a terminal prints a new one.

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
# trusted_proxies = ["127.0.0.1"]   # a local proxy such as Tailscale Serve

[server]
demo = false
log = "normal"                   # quiet | normal | debug
# web_root = "/path/to/apps/web/dist"

# [backup]                       # scheduled backups; off until directory is set
# directory = "/absolute/path/outside/the/data/dir"
# interval_hours = 24
# keep = 7
# recipient = "/absolute/path/to/recipient.pub"
```

| Key                                 | Default                                | Rules                                                                                                                                                                                                                                                                                                                                           |
| ----------------------------------- | -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `data_dir`                          | set by `init`                          | Absolute path                                                                                                                                                                                                                                                                                                                                   |
| `keys.source`                       | `keychain` on macOS, `files` elsewhere | `keychain` is refused on other systems                                                                                                                                                                                                                                                                                                          |
| `keys.key_dir`                      | `<data_dir>.keys`                      | Required for `files`; absolute; must not be inside `data_dir` or contain it                                                                                                                                                                                                                                                                     |
| `keys.keychain_service`             | `app.offtray.server`                   | Provider credentials use `<service>.secrets`                                                                                                                                                                                                                                                                                                    |
| `listen.address`                    | `127.0.0.1:8484`                       | A socket address                                                                                                                                                                                                                                                                                                                                |
| `listen.allow_non_loopback`         | `false`                                | Required for any non-loopback address                                                                                                                                                                                                                                                                                                           |
| `listen.tls_cert`, `listen.tls_key` | unset                                  | Both or neither; PEM                                                                                                                                                                                                                                                                                                                            |
| `access.origins`                    | `[]`                                   | Exact `https://host[:port]`, at most 8, no loopback hosts, no paths                                                                                                                                                                                                                                                                             |
| `access.relying_party_id`           | unset                                  | A DNS name equal to, or a parent domain of, every origin host; needs at least one origin                                                                                                                                                                                                                                                        |
| `access.trusted_proxies`            | `[]`                                   | Exact IP addresses of reverse proxies in front of the server. For requests from these addresses only, the client address is taken from `X-Forwarded-For` (the right-most entry that is not itself trusted), and only for **rate limiting**. Never for sign-in, the scheme, or the Host and Origin checks. See [remote access](remote-access.md) |
| `server.demo`                       | `false`                                | Create demo accounts when there are none                                                                                                                                                                                                                                                                                                        |
| `server.log`                        | `normal`                               | `quiet`, `normal` or `debug`                                                                                                                                                                                                                                                                                                                    |
| `server.web_root`                   | embedded UI                            | Development only                                                                                                                                                                                                                                                                                                                                |
| `backup.directory`                  | unset (no scheduled backups)           | Absolute; not inside `data_dir`; created 0700. See [scheduled backups](#scheduled-backups)                                                                                                                                                                                                                                                      |
| `backup.interval_hours`             | `24`                                   | 1 to 720                                                                                                                                                                                                                                                                                                                                        |
| `backup.keep`                       | `7`                                    | 1 to 365; older scheduled backups (only those the schedule wrote) are removed                                                                                                                                                                                                                                                                   |
| `backup.recipient`                  | unset                                  | Absolute path of a recipient public key from `backup-key`; needs `directory`                                                                                                                                                                                                                                                                    |

## Files on disk

```text
<data-dir>/                0700
  offtray.toml             0600  configuration (no secrets)
  mail.db, -wal, -shm      0600  SQLCipher database
  blobs/                   0700  encrypted raw messages and attachments
  secrets.json             0600  provider credentials, encrypted (key-file installs only)
  setup-code.txt           0600  the console code when stderr is not a terminal; deleted once used
  server.lock              0600  held while a server runs (an advisory lock; empty)
<data-dir>.keys/           0700  key-file installs only
  database.key blob.key server-secret.key secret-store.key   0600, 32 bytes each
```

What this encryption does and does not protect against:
[`../security/data-at-rest.md`](../security/data-at-rest.md).

## Check an installation: `doctor`

```sh
offtray-server doctor [--config FILE] [--data-dir DIR] [--backup DIR]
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
  ok    database opens and is encrypted (4.20.0 community, commoncrypto, HMAC_SHA512 HMAC, schema 4)
  ok    database integrity check passed
  warn  nobody owns this server yet: run it and enter the setup code it prints
  ok    listens on loopback (127.0.0.1:8484)

0 problem(s), 1 warning(s).
```

With `--backup DIR` it also checks a backup directory written by `backup`:
directory mode, that its manifest verifies with this installation's keys and
every file matches it, encryption, that it opens and passes an integrity
check (on a private temporary copy; the backup is not modified), and that its
attachment files are all there. `restore --dry-run` checks the same and also
reads encrypted backup files. See below.

## Back up: `backup`

```sh
offtray-server backup --out PATH [--recipient PUBLIC_KEY_FILE] [--config FILE] [--data-dir DIR]
```

Writes a consistent snapshot while the server runs. `PATH` must be outside
the data directory.

### What a backup holds, and what it does not

Included:

- `mail.db`: an online `VACUUM INTO` snapshot of the database (mail, drafts,
  settings, sign-in records, sessions, passkeys, recovery codes; `restore`
  revokes the sessions), encrypted with the **same** key and cipher;
- `blobs/`: the encrypted blob files that snapshot references;
- `manifest.json` and `manifest.hmac`: every file's path, size and SHA-512,
  the schema version and the time, authenticated with HMAC-SHA-512 under a
  key derived from the database key. A changed, missing, truncated or added
  file, or a manifest from another installation, is refused by `restore`.

**Not** included, back these up separately:

- **the keys** (Keychain items, or the key directory with `database.key`,
  `blob.key`, `server-secret.key`, `secret-store.key`). The backup opens only
  with them. Keep them apart from the backup: keeping the keys away from the
  data is what protects it. A copy of the key directory on a second offline
  medium, or in a password manager, is enough; the files are 32 bytes each;
- `offtray.toml` (it holds no secrets; `restore` writes a new one on a new
  machine);
- **provider credentials** (`secrets.json` on key-file installs, or the
  `<service>.secrets` Keychain items). After a restore you re-authorise each
  account in place: enter its app password again, or sign in to Gmail or
  Microsoft again. Its local data is kept.

The command's own summary says the same. From a demo installation
(2026-12-02; paths shortened):

```text
Backup written to <dir>/bk1 (encrypted with the installation keys): 1 file, 1314816 bytes, 0 attachment blobs, schema 5.

Included: the mail database (mail, drafts, settings, sign-in records), the
encrypted attachment and message files it references, and a manifest that
authenticates every file.
NOT included, back these up separately:
- the keys (database, blob, server secret and secret-store keys): the backup
opens only with them, and keeping them apart from the data is what protects it;
- the provider credentials (secrets.json in the data directory, encrypted with secret-store.key from the key directory): after a restore, accounts need their passwords or OAuth sign-in again.
Check it with `offtray-server restore --from <dir>/bk1 --dry-run`.
```

A backup creation is recorded in the server's security log.

### Local backups

Without `--recipient`, `PATH` is a new or empty directory (created 0700,
files 0600) holding the files above. It is protected by the installation keys
only. Check every backup:

```sh
offtray-server restore --from /path/to/backup --dry-run
offtray-server doctor --backup /path/to/backup      # the same checks, from doctor
```

### Backups encrypted to an offline key (post-quantum)

A backup that leaves the machine (an external drive, another server, cloud
storage) can be encrypted a second time, to a **recipient key** whose private
half is not on the server. Someone who takes the server with its keys still
cannot read those backups, and recorded copies stay safe against a future
quantum computer.

1. Create a key pair once, anywhere (it does not need an installation):

   ```sh
   offtray-server backup-key --private-out recipient.key --public-out recipient.pub
   ```

   It asks for a passphrase twice (at least 12 characters; on the terminal,
   or from `--passphrase-fd N`, never as an argument) and prints the key's
   fingerprint, for example `f8859b27 ffbae40e 5f7d3ffd 5e075025`.
   `recipient.key` (0600) is the X-Wing private key sealed with that
   passphrase (Argon2id, AES-256-GCM). **Move it off the server**, for
   example to an offline drive, and keep the passphrase somewhere else.
   Losing either makes these backups unreadable.

2. Back up to the public key:

   ```sh
   offtray-server backup --out /backups/offtray-2026-12-02.otbk --recipient recipient.pub
   ```

   `PATH` is a new file: the same backup packed into one archive and
   encrypted with X-Wing (ML-KEM-768 + X25519) and AES-256-GCM in 64 KiB
   segments. Inside, the database and blobs are still encrypted with the
   installation keys, so restoring needs the private key, its passphrase
   **and** the installation keys. The summary shows the recipient
   fingerprint. The wire format is in
   [`crates/offtray-security/README.md`](../../crates/offtray-security/README.md);
   the design in
   [ADR 0020](../architecture/adr/0020-backups-to-an-offline-recipient-key.md).

### Scheduled backups

Set `[backup]` in `offtray.toml` and `run` writes backups by itself:

```toml
[backup]
directory = "/Volumes/Backup/offtray"
interval_hours = 24
keep = 7
# recipient = "/path/to/recipient.pub"   # optional
```

- Each backup is a new entry `offtray-backup-YYYYMMDDTHHMMSSZ` (a directory),
  or `offtray-backup-YYYYMMDDTHHMMSSZ.otbk` with a recipient.
- Scheduled directory backups appear under their final name only after
  the manifest and its authentication tag are written. After a crash, a hidden
  staging directory may remain. It is ignored by scheduling and retention.
  Older interrupted directories with missing or short tags are ignored too.
- The next one is due `interval_hours` after the newest completed entry, so restarts
  neither skip nor repeat one. One timer is armed for that time; nothing
  polls. The work runs at low priority (the utility QoS class on macOS).
- After a success, scheduled entries beyond the newest `keep` are removed.
  Nothing else in the directory is ever touched, including backups you wrote
  by hand there.
- A failure is logged (without paths) and retried after an hour, or after
  the interval if that is shorter. Run `offtray-server backup` by hand to see
  the reason.
- The server says on start what it will do: `Scheduled backups: every 24 h
into /Volumes/Backup/offtray, keeping 7.`

Check the newest scheduled backup now and then with `restore --dry-run`.

## Restore: `restore`

```sh
offtray-server restore --from PATH [--config FILE | --data-dir DIR]
                       [--key-dir DIR | --keychain-service NAME]
                       [--private-key FILE] [--passphrase-fd N]
                       [--dry-run] [--replace]
```

`PATH` is a backup directory or an encrypted `.otbk` file. The server must be
stopped (`restore` refuses while one holds `server.lock`). In order, it:

1. **verifies** the backup before anything else: the manifest's HMAC with the
   installation's keys, then every file's size and SHA-512. For a `.otbk`
   file, it first checks the file is encrypted to the given private key
   (before asking for the passphrase), then decrypts it into a private
   staging directory beside the data directory (0700), verifying every
   segment;
2. **previews** what it holds: when it was taken, by which version, schema,
   accounts, messages, drafts, attachment files;
3. **refuses** a backup whose schema is newer than this build;
4. **opens a staged copy** with this build: the migrations run there, then
   an integrity check;
5. stops here with `--dry-run`;
6. **refuses** a data directory that already holds data unless `--replace`
   is given;
7. **signs every device out** of the staged copy: every session is revoked,
   every unused setup and pairing code is deleted, every push subscription
   is removed, and a `sessions_revoked_all` security event is recorded;
8. with `--replace`, **renames** the current data directory to
   `<data-dir>.before-restore-<time>` (never deleted), then moves the staged
   copy into place, 0700 directories and 0600 files, and
   keeps `offtray.toml` and this machine's `secrets.json` (or writes a new
   `offtray.toml` on a new machine).

From a demo installation (2026-12-02; paths shortened), the encrypted backup
above restored onto a "new machine" (only the key directory copied over):

```text
$ offtray-server restore --from <dir>/bk2.otbk --private-key <dir>/recipient.key \
    --data-dir <dir>/new --key-dir <dir>/data.keys
Passphrase of the backup recipient private key:
Backup <dir>/bk2.otbk:
  Taken:          2026-12-03T00:05:16.817Z by offtray-storage 0.1.0
  Encryption:     recipient key f8859b27 ffbae40e 5f7d3ffd 5e075025 (X-Wing), then the installation keys
  Schema:         5 (this build: 5, compatible)
  Contents:       2 account(s), 202 message(s), 0 draft(s), 0 attachment/message file(s) (0 bytes of content)
  Verified:       1 file(s), 1314816 bytes, every size and SHA-512 matches the authenticated manifest
  Opens:          with this build (schema 5 after migrations), integrity check passed

Restored into <dir>/new (0700, files 0600).
Configuration written to <dir>/new/offtray.toml.

Next:
  1. Provider credentials are never part of a backup, and there were none here to keep.
     Re-authorise every account without them: Settings > Accounts offers
     "Re-authorise" on each one (a new app password, or the Gmail or Microsoft
     sign-in again). Its drafts, pins, snoozes and settings are kept, and mail
     then syncs again from the providers.
  2. Every device was signed out: 2 session(s) revoked, 0 unused setup/pairing
     code(s) and 1 push subscription(s) removed.
     Sign in again with a passkey, a recovery code, or a pairing code from
     `offtray-server setup-code --data-dir <dir>/new` (run on this machine).
     WARNING: passkeys (1) and recovery codes (10 unused) are those that existed
     when the backup was taken: a passkey removed since then works again, and a
     recovery code used since then is valid again. Once signed in, review the
     passkeys (Settings > Devices & security) and generate new recovery codes.
  3. App-local data (drafts, pins, snoozes) is as it was when the backup was taken.
  4. Check and start it:  offtray-server doctor --data-dir <dir>/new  then  offtray-server run --data-dir <dir>/new
```

Exit status: 0 restored (or verified, with `--dry-run`), 1 refused or
failed; with nothing changed in either case.

### Restore over the same installation

```sh
offtray-server restore --from /path/to/backup --dry-run       # check it first
offtray-server restore --from /path/to/backup --replace
```

The installation's own keys are used, and its provider credentials
(`secrets.json`, or the Keychain items) stay in place: accounts that existed
both now and in the backup keep working. Once you have checked the restored
data, delete `<data-dir>.before-restore-<time>`.

### Restore onto a new machine

1. Install `offtray-server` (the same version or newer).
2. Put the **keys** the backup was made with on the new machine:
   - key-file installs: copy the key directory from your key backup (0700
     directory, 0600 files) and pass it with `--key-dir DIR`;
   - Keychain installs: the keys are Keychain items. They are only on a Mac
     that has that Keychain (the same Mac, or one migrated with Migration
     Assistant or an iCloud Keychain that syncs them). Pass
     `--keychain-service NAME` (default `app.offtray.server`). If you plan
     to restore on another computer, prefer a key-file install
     (`init --key-files`) and back up its key directory.
3. Run `restore` with `--data-dir` set to the new data directory (it must
   not exist yet, or be empty) and, for an encrypted backup,
   `--private-key FILE`. It writes a new `offtray.toml` there (listening on
   `127.0.0.1:8484`; adjust it afterwards).
4. Run `doctor`, start the server, and **re-authorise every account**:
   there is no credential in a backup (see below).

If you no longer have the keys the backup was made with, it cannot be
opened. Your mail is still at your providers: create a new installation and
add the accounts again.

### What a restore brings back

**No device stays signed in.** Every session in the backup is revoked, and
unused setup and pairing codes and push subscriptions are removed, so a
restore never revives a sign-in or a notification subscription that you
revoked after the backup was taken. Sign in again on each device:

- with a **passkey** (passkeys are bound to the server's address: on a new
  machine, serve it under the same origin, or use one of the other ways);
- with a **recovery code**; or
- with a **pairing code** from `offtray-server setup-code` run on the server
  machine (it needs no other device). If nobody had enrolled when the backup
  was taken, `offtray-server run` prints a new owner setup code instead.

**Passkeys and recovery codes are those from the time of the backup.** A
passkey you removed after the backup works again, and a recovery code you
used after the backup is valid again. The restore summary says how many of
each there are. Once signed in, review the passkeys in Settings > Devices &
security (remove any you do not recognise or no longer use) and generate new
recovery codes there, which invalidates every older one.

The owner record, drafts, pins, snoozes and settings come back as they were.
Turn notifications on again on each device that should receive them.

Accounts need their credentials, which no backup contains. An account
without them shows "The provider asked to sign in again" in Settings >
Accounts, with a **Re-authorise** button (the sidebar shows a key beside it
too). Re-authorising gives the account new credentials in place:

- IMAP/SMTP accounts (presets and custom servers): enter the app password or
  password again, and optionally a changed user name for sending. The server
  checks it with the provider before saving it.
- Gmail and Microsoft: run the sign-in with your own OAuth client or app
  registration again, as when adding the account.

It must be the same mailbox: a sign-in to another address is refused and the
account stays as it was. Re-authorising is a sensitive change, so it needs a
sign-in on this device in the last 60 minutes. Nothing else changes: the
account keeps its messages, folders, drafts, pins, snoozes and settings, and
sync resumes from where the backup left it. Do not remove and re-add the
account: that deletes its local data.

## Upgrade

Upgrades are from source until there are releases.

1. `offtray-server backup --out <new dir>` (and confirm you have the keys),
   then `offtray-server restore --from <new dir> --dry-run`.
2. Pull the new source and rebuild (`make server`).
3. Stop the server, replace the binary, start it again.

Database migrations are numbered and forward-only and run automatically when
the store opens, each in one transaction. A failed migration rolls back
completely. A database written by a newer version is refused by an older
binary, so **downgrading requires restoring a backup** made before the
upgrade (`restore` refuses a backup whose schema is newer than the binary).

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

- `offtray-server setup-code [--config FILE] [--data-dir DIR]` gives a new
  owner setup code before the server is claimed (24 h; the previous one stops
  working), and a **pairing code** (10 min, counts as a fresh sign-in)
  afterwards. It works while the server runs. Like `run`, it prints the code
  only on a terminal and otherwise writes `setup-code.txt` in the data
  directory. See [first run](first-run.md).
- `offtray-server version` prints the version, the API version and whether the
  web UI is embedded.
