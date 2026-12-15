# Linux

Run `offtray-server` headless on a Linux machine you control, natively as a
hardened systemd service (this page) or in a container
([container](container.md)). The desktop app is macOS only; on Linux you use
the web interface from a browser.

## Status

| What                                                                                        | Status                                                                                                                                                                                                            |
| ------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Build and test suite on Linux x86-64                                                        | Passed in CI on `ubuntu-latest` (lints, `cargo test --workspace`, both browser suites against a Linux build; see the [acceptance matrix](../acceptance-matrix.md)). The service check also passed on Ubuntu 24.04 |
| Linux ARM64                                                                                 | The Compose smoke test passed on an ARM64 runner. The native systemd job runs on x86-64.                                                                                                                          |
| The systemd unit ([`deploy/systemd/offtray.service`](../../deploy/systemd/offtray.service)) | Passed two start and stop cycles, credential delivery, healthcheck and doctor on Ubuntu 24.04 in [PR #34](https://github.com/bradwasf/offtray/pull/34)                                                            |
| Footprint on Linux                                                                          | Not measured (macOS: about 12 MB footprint, 0 % CPU when idle)                                                                                                                                                    |

If you run the service long term, please report what you find (without
real addresses, hostnames or logs with content), including the output of
`systemd-analyze security offtray`.

## Differences from macOS

| Area                   | On Linux                                                                                                                                                                               |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Keys                   | Always key files (`keys.source = "files"`); there is no Keychain                                                                                                                       |
| Default data directory | `$XDG_DATA_HOME/offtray` (default `~/.local/share/offtray`); the service below uses `/var/lib/offtray`                                                                                 |
| Database encryption    | SQLCipher links the system **libcrypto** dynamically: the build host needs the OpenSSL development package, the running host needs libcrypto (`libssl3`). TLS stays Rustls with AWS-LC |
| Fully static build     | `cargo build --release -p offtray-server --features offtray-storage/vendored-openssl` compiles OpenSSL's libcrypto in, for SQLCipher's page cipher only (not used by the steps below)  |
| TLS trust roots        | Read from the system store: install `ca-certificates`. Without any root, provider connections fail closed (`tls:no-roots`)                                                             |
| Background priority    | No QoS calls; the unit sets `Nice=10`, batch CPU scheduling and low I/O priority                                                                                                       |
| Time zones             | Built into the binary; the host's zoneinfo is not read                                                                                                                                 |

## 1. Build

On the build machine (Debian/Ubuntu package names; the same packages exist
on other distributions):

```sh
sudo apt-get install -y build-essential pkg-config libssl-dev git curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # Rust; the repository pins the version
# Node 24 with corepack, from your distribution or nodejs.org
git clone https://github.com/bradwasf/offtray.git
cd offtray
make setup
make server        # -> target/release-dist/release/offtray-server
```

`make server` builds the web UI, then a release binary with build-machine
paths remapped out of it (see [server](server.md#install-from-source)). The
running host needs only `libssl3` (libcrypto) and `ca-certificates`.

## 2. Install as a systemd service

The unit runs the server as a dedicated system user `offtray` under a strict
sandbox: read-only system, no access to home directories, private `/tmp` and
devices, no capabilities, a system-call filter, and write access only to
`/var/lib/offtray`.

Where everything lives:

| Path                            | Owner and mode                    | Holds                                                                                             |
| ------------------------------- | --------------------------------- | ------------------------------------------------------------------------------------------------- |
| `/usr/local/bin/offtray-server` | root, 0755                        | The binary                                                                                        |
| `/var/lib/offtray`              | offtray, 0700                     | `offtray.toml`, the encrypted database and blobs, `secrets.json` (encrypted provider credentials) |
| `/etc/offtray/keys/*.key`       | root, directory 0700, files 0400  | The four keys. The service user cannot read them                                                  |
| `/run/offtray` (tmpfs)          | offtray, 0700, only while it runs | The keys, handed over by systemd (`LoadCredential=`) at each start and removed at stop            |

Why the hand-over: systemd passes the root-only key files to the service as
credentials. The server insists that its key files are owned by its own user
and readable by nobody else, and systemd's credential files are owned by root
and shared through an ACL, so the unit's `ExecStartPre` copies them (0600)
into the private runtime directory `/run/offtray`, which is what
`keys.key_dir` names. The keys never sit in the data directory, the
environment or a command line, and they leave the disk only into memory.

Steps, as an administrator, from the checkout:

```sh
# The binary
sudo install -m 0755 -o root -g root target/release-dist/release/offtray-server /usr/local/bin/offtray-server

# The service user (no login, no home directory of its own)
sudo useradd --system --user-group --home-dir /var/lib/offtray --no-create-home \
  --shell /usr/sbin/nologin offtray

# Create the installation as that user: data in /var/lib/offtray, keys
# written to /run/offtray, which is where the service will find them.
sudo install -d -m 0700 -o offtray -g offtray /var/lib/offtray /run/offtray
sudo -u offtray /usr/local/bin/offtray-server init --data-dir /var/lib/offtray --key-dir /run/offtray

# Move the keys to the root-only directory systemd reads them from
sudo install -d -m 0700 -o root -g root /etc/offtray/keys
sudo sh -c 'install -m 0400 -o root -g root /run/offtray/*.key /etc/offtray/keys/ && rm -rf /run/offtray'
sudo ls -l /etc/offtray/keys      # database.key blob.key server-secret.key secret-store.key

# The unit
sudo install -m 0644 deploy/systemd/offtray.service /etc/systemd/system/offtray.service
sudo systemctl daemon-reload
sudo systemctl enable --now offtray
systemctl status offtray
sudo -u offtray offtray-server healthcheck --data-dir /var/lib/offtray
```

`healthcheck` prints `healthy: /healthz answered ok on 127.0.0.1:8484` and
exits 0. `sudo systemd-analyze security offtray` rates the sandbox.

Keep a copy of `/etc/offtray/keys` **now** (see [keys](#keys-and-their-backup)).

Notes:

- The unit needs systemd 247 or later. `RestartSteps=` and
  `RestartMaxDelaySec=` (exponential restart backoff) need 254; older
  versions log that they ignore them and retry every 5 seconds.
- `ExecStartPre` uses `/usr/bin/install` (coreutils), present on every
  systemd distribution.
- To listen elsewhere than `127.0.0.1:8484`, edit `listen.address` in
  `/var/lib/offtray/offtray.toml` (`sudo -u offtray nano ...`) and read
  [remote access](remote-access.md) first.

## 3. Claim it with the setup code

Under systemd the server's output goes to the journal, which is not a
terminal, so the owner setup code is **not** logged. It is in
`/var/lib/offtray/setup-code.txt` (0600, readable by `offtray` and root), and
a fresh one is printed when you ask on a terminal while the service runs:

```sh
sudo -u offtray offtray-server setup-code --data-dir /var/lib/offtray
```

Open <http://127.0.0.1:8484> on the host and enter it. On a headless host,
forward the port over SSH from your computer and open the same address
there (it must stay `127.0.0.1:8484` or `localhost:8484`):

```sh
ssh -L 8484:127.0.0.1:8484 you@your-server
```

After the server is claimed, the same command prints a 10-minute pairing
code: your way back in if you are locked out. See [first run](first-run.md).

## 4. Reach it from your other devices

Put HTTPS in front of `http://127.0.0.1:8484` on the host, with Tailscale
Serve (`tailscale serve --bg http://127.0.0.1:8484`) or your own HTTPS reverse
proxy, and register the exact origin: [remote access](remote-access.md).
Never expose the port to the internet.

## Keys and their backup

The four files in `/etc/offtray/keys` decrypt everything: the database and
blobs (`database.key`, `blob.key`), sessions and sign-in material
(`server-secret.key`) and the provider credentials (`secret-store.key`).

- Back them up **separately** from the data, for example to an encrypted USB
  drive kept offline or a password manager's file attachments:
  `sudo tar -C /etc/offtray -cf - keys > /path/on/encrypted/medium/offtray-keys.tar`.
- Without them, the data and every backup are unreadable. Anyone with both
  can read everything; root on this host can always read both.
- Never copy them into `/var/lib/offtray` or into the same backup as the data
  (the server refuses a key directory inside the data directory).

## Back up

[`backup`](server.md) writes a consistent, encrypted snapshot
while the service runs:

```sh
sudo install -d -m 0700 -o offtray -g offtray /var/backups/offtray
sudo -u offtray offtray-server backup --data-dir /var/lib/offtray --out /var/backups/offtray/$(date +%F)
sudo -u offtray offtray-server doctor --data-dir /var/lib/offtray --backup /var/backups/offtray/$(date +%F)
```

The backup holds neither the keys nor `secrets.json` (provider credentials);
copy `/var/lib/offtray/secrets.json` separately if you want to keep them. To
restore, stop the service and follow [Restore](server.md#restore).

## Check the installation

```sh
sudo -u offtray offtray-server doctor --data-dir /var/lib/offtray   # while the service runs
journalctl -u offtray -e
```

`doctor` checks the modes of the configuration, data and key directories, the
keys, that the database is encrypted and intact, and the listen address. It
needs the service running, because the keys are in `/run/offtray` only then.

## Upgrade

1. Back up (above) and confirm you have the keys.
2. Build the new version (`git pull && make server`).
3. Replace the binary and restart:

   ```sh
   sudo install -m 0755 -o root -g root target/release-dist/release/offtray-server /usr/local/bin/offtray-server
   sudo systemctl restart offtray
   sudo -u offtray offtray-server healthcheck --data-dir /var/lib/offtray
   ```

4. If the unit file changed in the new version:
   `sudo install -m 0644 deploy/systemd/offtray.service /etc/systemd/system/ && sudo systemctl daemon-reload && sudo systemctl restart offtray`.

Migrations run automatically at start; an older binary refuses a database
written by a newer one, so going back means restoring a backup made before
the upgrade.

## Uninstall

```sh
sudo systemctl disable --now offtray
sudo rm /etc/systemd/system/offtray.service
sudo systemctl daemon-reload
sudo rm -rf /var/lib/offtray            # the data
sudo rm -rf /etc/offtray                # the keys: every backup becomes unreadable
sudo userdel offtray
sudo rm /usr/local/bin/offtray-server
```

If you used Tailscale Serve, remove that configuration
(`tailscale serve reset`). At each provider, revoke the app password or OAuth
grant you created for Offtray.

## Running without systemd or as your own user

`offtray-server init` and `offtray-server run` work as any user: keys go to
`<data-dir>.keys` (0700, files 0600), and the server listens on
`127.0.0.1:8484`. See [server](server.md). Run it under whatever supervises
your processes; it stops gracefully on SIGTERM.
