# Linux

> [!WARNING]
> **Status: not yet built or tested.** No Linux build of `offtray-server` has
> been run. Everything below is what the code and its build scripts lead us to
> expect. It is **untested**; please report what you find (without real
> addresses, hostnames or logs with content).

The desktop app is macOS only. The server is intended to run on Linux; the
code has Linux paths (XDG data directory, key files, no QoS calls) but they
have only been compiled and tested on macOS.

## Expected differences from macOS (untested)

| Area                   | Expectation                                                                                                                                                                                            |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Default data directory | `$XDG_DATA_HOME/offtray`, default `~/.local/share/offtray`                                                                                                                                             |
| Keys                   | Always key files (`keys.source = "files"`), by default in `<data-dir>.keys`; there is no Keychain                                                                                                      |
| Database encryption    | SQLCipher links the **system libcrypto** dynamically (`-lcrypto`), so the build host needs the OpenSSL development headers and libraries and the runtime host needs libcrypto. TLS stays Rustls/AWS-LC |
| Static build           | `cargo build --release -p offtray-server --features offtray-storage/vendored-openssl` compiles OpenSSL statically for SQLCipher's page cipher only                                                     |
| TLS trust roots        | Read from the operating system store. A minimal host needs the `ca-certificates` package (or `SSL_CERT_FILE`); without any root, provider connections fail closed with `tls:no-roots`                  |
| Background priority    | No QoS calls on Linux; use your service manager's `Nice=` (or equivalent)                                                                                                                              |
| Time zones             | Built into the binary; the host's zoneinfo is not read                                                                                                                                                 |

The feature flag syntax above follows Cargo's `package/feature` form for a
dependency's feature; whether it applies cleanly from the server package has
not been checked on Linux.

## Expected build steps (untested)

Same as macOS (Rust via rustup, Node 24, `corepack pnpm`), plus a C toolchain
and the OpenSSL development package of your distribution for the default
build:

```sh
make setup
make server                                              # -> target/release-dist/release/offtray-server
target/release-dist/release/offtray-server init          # key files are the only option on Linux
target/release-dist/release/offtray-server doctor
```

The repository's CI workflow (`.github/workflows/ci.yml`) has Linux jobs, but
no workflow has ever run (GitHub Actions is disabled on the private
repository), so they are no evidence yet.

## Running as a service (untested sketch)

Run it as a dedicated, unprivileged user that owns the data and key
directories. A systemd unit would look roughly like this; it has **not** been
tested:

```ini
# UNTESTED example
[Unit]
Description=Offtray server
After=network-online.target
Wants=network-online.target

[Service]
User=offtray
ExecStart=/usr/local/bin/offtray-server run --data-dir /var/lib/offtray
Nice=10
Restart=on-failure
# The server stops gracefully on SIGTERM (the default KillSignal).
NoNewPrivileges=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

With `--data-dir /var/lib/offtray` the default key directory is
`/var/lib/offtray.keys`. An administrator creates both directories, empty,
owned by that user and mode 0700; then run
`offtray-server init --data-dir /var/lib/offtray` as that user (`init`
refuses a non-empty data directory). The setup code is printed to stderr
(the journal); `offtray-server setup-code --data-dir /var/lib/offtray`
prints a new one.

Key files are protected only by file permissions: anyone with root or the
service user's privileges on the host can read them. See
[data at rest](../security/data-at-rest.md).

## What would move Linux to "tested"

A Linux build of the workspace, `cargo test --workspace` passing on it, the
footprint measured there, and the steps on this page confirmed and corrected.
These are tracked in the [acceptance matrix](../acceptance-matrix.md).
