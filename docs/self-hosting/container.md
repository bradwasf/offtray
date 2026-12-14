# Container (Docker Compose)

Run `offtray-server` headless on a Linux machine (x86-64 or ARM64) in a
container, with the hardened Compose example in
[`deploy/container/compose.yaml`](../../deploy/container/compose.yaml). For
a native install with systemd instead, see [Linux](linux.md).

> [!WARNING]
> **Status: built and smoke-tested in Docker Desktop, not yet on a native
> Linux host, not published.** On 2026-12-14 the image was built for arm64
> and amd64 and passed the [smoke test](#check-a-host-the-smoke-test) inside
> Docker Desktop's Linux VM on a Mac; the Compose example ran there too. No
> image has been published, and nobody has run it on a Linux server yet. The
> first person to follow this page on a real host should run the smoke test
> and report what they find (without real addresses, hostnames or mail).
> Details: [what has been verified](#what-has-been-verified).

## What you get

| Property        | Value                                                                                                                                                                               |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Image           | Built from the repository's [`Dockerfile`](../../Dockerfile); `linux/amd64` and `linux/arm64`                                                                                       |
| Base images     | Rust and Node build stages, `gcr.io/distroless/cc-debian13:nonroot` at runtime, all pinned by digest                                                                                |
| Runtime content | The `offtray-server` binary (web UI embedded), glibc, libgcc, libcrypto (SQLCipher's page cipher on Linux), the Debian CA bundle (provider TLS roots). No shell, no package manager |
| User            | UID/GID 65532, fixed; never root                                                                                                                                                    |
| Health          | `offtray-server healthcheck`: a loopback `GET /healthz` by the binary itself (no `curl` in the image)                                                                               |
| Data            | Named volume `offtray-data` at `/data`: configuration, encrypted database, encrypted blobs, encrypted provider credentials                                                          |
| Keys            | Four files in `./keys` on the host, mounted read-only as Compose secrets at `/run/offtray-keys`; never in the data volume, the image, environment variables or arguments            |
| Network         | Published on `127.0.0.1:8484` of the host only                                                                                                                                      |
| Sandbox         | Read-only root filesystem, every capability dropped, `no-new-privileges`, no Docker socket, 512 MiB memory, 1 CPU, 64 processes, `/tmp` as a small `noexec` tmpfs                   |
| Logs            | Docker's `local` driver, at most 3 x 10 MB. Logs never contain mail or secrets                                                                                                      |
| Stop            | SIGTERM; the server finishes open requests and closes the database; 30 s grace period                                                                                               |

## Requirements

- A 64-bit Linux host (x86-64 or ARM64) you control.
- Docker Engine with the Compose plugin (`docker compose version`). The
  steps assume **rootful** Docker; for rootless Docker or Podman see
  [other runtimes](#other-runtimes).
- **Docker Engine 28.0 or later.** Older versions let other machines on the
  same local network reach a port published on `127.0.0.1` (or the
  container's own address) by routing packets to it directly. If you must use
  an older Docker, add a host firewall rule that drops traffic to the
  container network from anything but the host itself. Either way the mail
  API still needs a signed-in session, but enrolment and sign-in screens
  would be reachable, and every client shares one rate-limit bucket because
  all traffic arrives from the bridge gateway address.
- To build the image: `git`, about 4 GB of free memory and 10 GB of disk for
  the build (Rust compiles everything once; later builds reuse the cache).
  The running server needs far less (about 30 MB of memory when idle).
- Outbound HTTPS/IMAPS/SMTPS to your mail providers. **No** inbound access
  from the internet.

## 1. Build the image

There is no published image yet, so build it from a checkout:

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
docker build -t offtray-server:local .
```

This builds for the host's own architecture. To build both architectures
(with `docker buildx`; the foreign one runs under emulation and is slow):

```sh
docker buildx build --platform linux/amd64,linux/arm64 -t offtray-server:local .
```

Once releases publish images, use
`ghcr.io/bradwasf/offtray-server:<version>`, pinned by its digest (the release
summary prints it), in `compose.yaml` instead, and delete the
`pull_policy: never` lines there.

## 2. Prepare a directory

Keep the deployment outside the source checkout:

```sh
sudo mkdir -p /srv/offtray
sudo cp deploy/container/compose.yaml /srv/offtray/
cd /srv/offtray
sudo install -d -m 0700 -o 65532 -g 65532 keys
```

`keys` will hold the four keys. It must be owned by UID 65532 (the server's
user inside the container) with mode 0700; the server refuses keys that other
users could read.

## 3. Create the installation (once)

```sh
sudo docker compose --profile init run --rm offtray-init
```

This runs `offtray-server init` in a one-shot container with no network: it
writes the configuration into the `offtray-data` volume and four random
256-bit keys (`database.key`, `blob.key`, `server-secret.key`,
`secret-store.key`, mode 0600) into `./keys`. It refuses to run a second time
(it never overwrites a configuration or keys).

The configuration sets `listen.address = "0.0.0.0:8484"` with
`allow_non_loopback = true`. That is the container's own network interface:
Docker forwards only `127.0.0.1:8484` of the host to it, so nothing else on
your network can connect. The server still prints its standard warning about
a non-loopback address at every start; here it is expected.

Without Compose, the same thing:

```sh
sudo docker run --rm --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true --user 65532:65532 \
  -v offtray_offtray-data:/data -v "$PWD/keys:/run/offtray-keys" \
  offtray-server:local init --data-dir /data --key-dir /run/offtray-keys \
  --listen 0.0.0.0:8484 --allow-non-loopback
```

## 4. Start it

```sh
sudo docker compose up -d
sudo docker compose ps          # STATUS shows "(healthy)" after up to a minute
```

## 5. Claim it with the setup code

The server shows a one-time owner setup code only on its own console
([first run](first-run.md)). Under Compose its output is not a terminal, so
the log shows only where the code was written. Get a fresh code on a
terminal instead:

```sh
sudo docker compose exec offtray offtray-server setup-code --data-dir /data
```

It prints `Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX` (valid 24 hours; any
older code stops working). After the server is claimed, the same command
prints a 10-minute **pairing code** that signs in one more device: your way
back in if you are locked out.

Then open the web interface **on the host** at <http://127.0.0.1:8484> and
enter the code. On a headless host, forward the port over SSH from your own
computer and open the same address there:

```sh
ssh -L 8484:127.0.0.1:8484 you@your-server
```

The address must stay `127.0.0.1:8484` (or `localhost:8484`): the server
admits only its loopback origin and the HTTPS origins you register.

## 6. Reach it from your other devices

Put HTTPS in front of the host's loopback port and register that exact
origin, as described in [remote access](remote-access.md). Never publish the
container's port on another address: no `"8484:8484"`, no `0.0.0.0`, no port
forwarding on your router.

**Tailscale Serve** (recommended), on the host:

```sh
tailscale serve --bg http://127.0.0.1:8484
```

Then register `https://<machine>.<tailnet>.ts.net` under Settings > Hosting
(after claiming over the SSH tunnel), or at the very first start by adding it
to the `command` in `compose.yaml`:

```yaml
command:
  - run
  - --data-dir
  - /data
  - --origin
  - https://offtray.<your-tailnet>.ts.net
  - --relying-party-id
  - offtray.<your-tailnet>.ts.net
```

**Your own HTTPS reverse proxy** on the host: forward to
`http://127.0.0.1:8484`, keep `Host` and `Origin` unchanged, do not buffer
`/api/v1/events`, and register the exact origin.

Rate limits behind a proxy: Docker's port forwarding makes every connection
arrive from the Compose network's gateway address (a private address Docker
chooses), not from `127.0.0.1`, so all clients behind your proxy share
one set of rate limits. That is safe; to give them their own limits, list the
gateway (`sudo docker network inspect offtray_default --format '{{(index .IPAM.Config 0).Gateway}}'`)
in `access.trusted_proxies` after reading the
[trusted proxies](remote-access.md#trusted-proxies) trade-offs, as described
in [change the configuration](#change-the-configuration).

Keep the host port equal to the container port (8484). The server admits
`Host: 127.0.0.1:<its own port>`; a different host port makes browsers send
a `Host` it refuses with `403`.

## Change the configuration

`offtray.toml` lives in the data volume (owned by 65532, mode 0600), and the
image has no shell or editor. Origins and the passkey domain are easiest to
change in the web UI (Settings > Hosting). For anything else, copy the file
out, edit it, and copy it back with its owner and mode intact (untested):

```sh
sudo docker compose cp offtray:/data/offtray.toml ./offtray.toml
sudo nano ./offtray.toml
sudo chown 65532:65532 ./offtray.toml && sudo chmod 0600 ./offtray.toml
sudo docker compose cp --archive ./offtray.toml offtray:/data/offtray.toml
sudo rm ./offtray.toml
sudo docker compose restart offtray
sudo docker compose exec offtray offtray-server doctor --data-dir /data
```

Keep `data_dir = "/data"`, `keys.key_dir = "/run/offtray-keys"` and
`listen.address = "0.0.0.0:8484"`: the Compose file depends on them.

## Keys: where they are and how to back them up

| What                                                | Where                                                          |
| --------------------------------------------------- | -------------------------------------------------------------- |
| Database key, blob key, server secret, secret-store | `/srv/offtray/keys/*.key` on the host (UID 65532, 0700 / 0600) |
| Encrypted database, blobs, configuration            | Docker volume `offtray_offtray-data`                           |
| Encrypted provider credentials (`secrets.json`)     | the same volume, sealed with `secret-store.key`                |

Back up `keys/` **separately** from the data (for example to an encrypted USB
drive kept offline, or a password manager's file attachments). Without the
keys, the data and every backup are unreadable; anyone holding both can read
everything. Never put the keys into the data volume, an image, an environment
variable or a command line.

Check permissions, keys and the database at any time:

```sh
sudo docker compose exec offtray offtray-server doctor --data-dir /data
```

## Back up

[`backup`](server.md) writes a consistent, encrypted snapshot
while the server runs. Compose mounts a second named volume at `/backups` for
it:

```sh
sudo docker compose exec offtray offtray-server backup --data-dir /data --out /backups/$(date +%F)
sudo docker compose exec offtray offtray-server doctor --data-dir /data --backup /backups/$(date +%F)
sudo docker compose cp offtray:/backups/$(date +%F) ./backup-$(date +%F)
sudo chmod -R go-rwx ./backup-$(date +%F)
```

By design the backup contains neither the keys nor the provider credentials
(`/data/secrets.json`, sealed with `secret-store.key`); without the latter,
accounts need their password or OAuth sign-in again after a restore. Copy
`secrets.json` out the same way if you want to keep it, and store it apart
from the keys. For restoring, follow [Restore](server.md#restore) with the
container stopped (`sudo docker compose stop`) and the files copied into the
`offtray_offtray-data` volume.

## Update

1. Back up (above) and make sure you have the keys.
2. Get the new version and rebuild the image:

   ```sh
   cd /path/to/offtray && git pull && docker build -t offtray-server:local .
   ```

   (with published images: change the version and digest in `compose.yaml`).

3. Recreate the container:

   ```sh
   cd /srv/offtray && sudo docker compose up -d
   ```

Database migrations run automatically at start. An older version refuses a
database written by a newer one, so going back means restoring a backup made
before the update.

## Uninstall

```sh
cd /srv/offtray
sudo docker compose down                 # stops and removes the container; keeps the data
sudo docker compose down --volumes       # ALSO DELETES the data and backup volumes
sudo rm -rf keys                         # deletes the keys: every backup becomes unreadable
sudo docker image rm offtray-server:local
```

If you used Tailscale Serve, remove that configuration
(`tailscale serve reset`). At each provider, revoke the app password or OAuth
grant you created for Offtray.

## Check a host: the smoke test

[`deploy/container/smoke-test.sh`](../../deploy/container/smoke-test.sh)
runs the whole Compose example against synthetic demo data in a throwaway
project and checks: health (Docker's and `/healthz` from the host), UID 65532,
read-only root filesystem, dropped capabilities, `no-new-privileges`, the port
bound to `127.0.0.1` only, resource limits, no Docker socket, `doctor`,
`setup-code`, `backup`, a clean exit on SIGTERM, and no key material in the
logs. It needs rootful Docker, `sudo`, and `127.0.0.1:8484` free:

```sh
docker build -t offtray-server:local .
deploy/container/smoke-test.sh offtray-server:local
```

The release workflow runs the same script on both architectures before it
pushes an image.

## Other runtimes

Not tested; what is expected to differ:

- **Rootless Docker or Podman**: UID 65532 inside the container maps to a
  different UID on the host. Give `keys` to the mapped user, for example
  `podman unshare chown 65532:65532 keys`. The server's ownership check runs
  inside the container, so the key files must appear owned by 65532 there.
- **Podman** builds OCI images, which drop the `HEALTHCHECK` instruction;
  the Compose file defines the health check itself, or build with
  `podman build --format docker`. `podman compose` delegates to
  `docker-compose` or `podman-compose`; secrets with absolute targets and
  profiles need a recent version of either.

## Troubleshooting

| Symptom                                                        | Cause and fix                                                                                                                        |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| `init`: `Permission denied` on `/run/offtray-keys`             | `keys` is not owned by 65532: `sudo chown 65532:65532 keys && sudo chmod 0700 keys`                                                  |
| `run`: key file `is not owned by the current user`             | `sudo chown 65532:65532 keys/*.key`                                                                                                  |
| `run`: key file `is accessible by group or others`             | `sudo chmod 0600 keys/*.key` (and `0700` on `keys`)                                                                                  |
| `run`: `No configuration at /data/offtray.toml`                | Step 3 was skipped: run the `init` profile first                                                                                     |
| The browser shows `403`                                        | Wrong address: use `http://127.0.0.1:8484` (same port as the container) or a registered HTTPS origin                                 |
| `unhealthy` in `docker compose ps`                             | `sudo docker compose logs offtray`; `sudo docker compose exec offtray offtray-server healthcheck --data-dir /data` prints the reason |
| `writing outside /data fails` / `Read-only file system` errors | Expected for anything but `/data`, `/backups` and `/tmp`                                                                             |

## What has been verified

| Check                                                                                     | Result                                                                                                                                                                                                                                                                                                   |
| ----------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `offtray-server healthcheck` (unit tests, and against the real binary bound to `0.0.0.0`) | PASS on macOS (2026-12-02): healthy while running, unhealthy (exit 1) after SIGTERM, no key material in its output                                                                                                                                                                                       |
| Static hardening checks of the Compose file, Dockerfile, `.dockerignore`, release jobs    | PASS (`cargo test -p offtray-server --test deploy_hardening`), each check shown to fail when its setting is removed                                                                                                                                                                                      |
| Base image digests and contents                                                           | Digests read from the registries on 2026-12-02; the distroless image was confirmed to contain `libcrypto.so.3` and the CA bundle                                                                                                                                                                         |
| Building the image, running the Compose example, the smoke test                           | PASS in Docker Desktop 29.10.1 on macOS (arm64 Linux VM; amd64 under emulation), 2026-12-14: image 23 MB compressed, every smoke-test check passed on both architectures, Compose steps 3–5 healthy on `127.0.0.1:8484` and refused on the LAN address, about 7 MiB idle. Not yet on a native Linux host |
| Release workflow container jobs                                                           | **NOT RUN**: the release workflow has never run; `actionlint` passes. Only a run with kind `release` publishes the image                                                                                                                                                                                 |
