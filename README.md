# Offtray

Offtray is a private email client and sync engine that you host yourself. One
standalone executable, `offtray-server`, syncs your mail accounts into an
encrypted store on a machine you control and serves the web interface to your
own devices. A macOS desktop app can run that server on the same Mac or
connect to one you host elsewhere.

Your mail stays with your providers. There is no Offtray account, no relay,
no OAuth broker and no telemetry. You bring your own hosting.

> [!IMPORTANT]
> **Status: pre-release, not ready for daily use.**
>
> - Nothing has been tested against a live mail provider. The IMAP/SMTP and
>   Gmail adapters are `fixture-tested` (against in-process protocol fakes and
>   a shared conformance suite); the provider presets are `implemented`.
> - The Gmail adapter exists but is not yet composed into `offtray-server`,
>   so Gmail accounts cannot be added through the server yet.
> - There are no releases and no downloads. The only desktop builds are
>   ad hoc signed local development builds you make yourself (there is no
>   Apple Developer ID yet). Linux builds have not been run.
> - Integration work is in progress: an end-to-end suite against real
>   servers, the desktop app with the real server, and an independent security
>   review. See [`docs/implementation-status.md`](docs/implementation-status.md)
>   and [`docs/acceptance-matrix.md`](docs/acceptance-matrix.md).
> - The mobile web app (PWA), the public website, a container image, Microsoft
>   accounts, local AI features and push notifications are planned, not built.

<!-- TODO(owner): add synthetic screenshots here (demo mode only, reserved domains). -->

## What it is, and what it is not

| Offtray is                                                               | Offtray is not                                                                                                              |
| ------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------- |
| A mail **client** with its own sync engine, search and outbox            | A mail **server**: it does not receive mail for a domain, and your provider still stores and delivers your mail             |
| One server per owner, reached from that owner's devices                  | A multi-user or hosted service                                                                                              |
| Encrypted at rest on the machine that runs it                            | End-to-end encrypted mail: the server necessarily handles plaintext mail, and so does your provider                         |
| Hardened against hostile mail, malicious web pages and network attackers | Protection against malware or other code running as your user on the server machine (see [Security](#security-and-privacy)) |
| Open source under Apache-2.0, with every network destination documented  | A product with a company, support contract or uptime promise                                                                |

## Bring your own hosting

Offtray never runs your server for you. The software is one binary; where it
runs is your choice:

1. **On your Mac, with the desktop app (host mode).** The app starts
   `offtray-server` in the background and shows its interface. Mail syncs
   while that Mac is on and you are logged in.
2. **On any machine you control, headless.** `offtray-server run` on a Mac
   mini, a home server or a NAS keeps mail syncing around the clock. You use
   it from a browser or from the desktop app.
3. **Desktop app as a client only (client mode).** The app connects to a
   server you host elsewhere and runs no mail engine itself.

In every case your devices reach **your** server at an address you choose, for
example `http://127.0.0.1:8484` on the same machine or
`https://offtray.<your-tailnet>.ts.net` over Tailscale. The project may
publish a public website later; it would host documentation and releases
only. It would never host, proxy or see your server, your mail or your
credentials.

Remote access is opt-in and private-network only: Tailscale Serve
(recommended), your own HTTPS reverse proxy, or the built-in HTTPS listener
with your certificate. Never expose the server to the public internet. See
[`docs/self-hosting/remote-access.md`](docs/self-hosting/remote-access.md).

## How it fits together

```text
 Mail providers (IMAP + SMTP; Gmail API adapter fixture-tested, not yet composed)
            ^  outbound TLS only; hybrid post-quantum key exchange when the provider offers it
            |
 +----------+--------------------------------------------------+
 | offtray-server (one Rust executable)                         |
 |   provider adapters -> sync and mutation engine -> storage   |
 |   (SQLCipher database + AES-256-GCM blob store, local disk)  |
 |   HTTP API /api/v1 + event stream, embedded web UI           |
 +----------^------------------------^-------------------------+
            |                        |
   stdio pipe (host mode)     HTTP(S) + session cookie
            |                        |
 +----------+-----------+   +--------+---------------------------+
 | Offtray desktop app  |   | Browsers on your devices, over     |
 | (Tauri, macOS)       |   | loopback or a private network      |
 +----------------------+   +------------------------------------+
```

Stack: Rust (Axum, Tokio, Rustls with AWS-LC, SQLCipher through `rusqlite`),
React 19 and TypeScript for the UI, Tauri 2 for the desktop app. Read
[`docs/architecture/ARCHITECTURE.md`](docs/architecture/ARCHITECTURE.md) and
the [decision records](docs/architecture/adr/README.md).

## Providers

Statuses mean exactly this: `implemented` (code exists, never exercised
against the real service), `fixture-tested` (passes the conformance suite
against in-process fakes), `live-tested` (verified against the real service;
nothing is, yet). Details: [`docs/providers/`](docs/providers/README.md).

| Provider                               | How                                                  | Sign-in                     | Status                                                           |
| -------------------------------------- | ---------------------------------------------------- | --------------------------- | ---------------------------------------------------------------- |
| iCloud Mail                            | IMAP/SMTP preset `icloud`                            | app-specific password       | `implemented`                                                    |
| Fastmail                               | IMAP/SMTP preset `fastmail`                          | app password                | `implemented`                                                    |
| Yahoo Mail                             | IMAP/SMTP preset `yahoo`                             | app password                | `implemented`                                                    |
| Zoho Mail (two presets)                | IMAP/SMTP presets `zoho`, `zoho-pro`                 | app password or password    | `implemented` (zoho.com data center only)                        |
| GMX (gmx.com), mail.com                | IMAP/SMTP presets `gmx`, `mail-com`                  | password                    | `implemented`                                                    |
| Any other IMAP + SMTP server           | Custom                                               | password or app password    | `fixture-tested`                                                 |
| Gmail / Google Workspace               | Gmail API, bring your own OAuth client               | OAuth (`gmail.modify` only) | adapter `fixture-tested`; not yet composed into `offtray-server` |
| Demo mailbox                           | built-in mock provider                               | none                        | `fixture-tested`                                                 |
| Microsoft (Outlook.com, Microsoft 365) | Microsoft Graph                                      |                             | planned, not built                                               |
| POP3-only accounts, AOL preset, Proton | see [not supported](docs/providers/not-supported.md) |                             |                                                                  |

## Security and privacy

Summary; the full model is in [`docs/security/`](docs/security/README.md) and
[`SECURITY.md`](SECURITY.md).

- **No default password, no first-visitor takeover.** A new server prints a
  one-time setup code on its own console. Further devices sign in with a
  passkey (on an HTTPS origin), a short-lived pairing code, or a recovery
  code.
- **Every request is checked**, on loopback too: Host allowlist
  (DNS-rebinding defence), exact `Origin` on writes, CSRF token, session
  cookie (`HttpOnly`, `SameSite=Strict`), rate limits. No CORS.
- **Mail is treated as hostile.** HTML is sanitized on the server by two
  independent allowlist passes and rendered only in a sandboxed frame with no
  scripts and a `default-src 'none'` policy. Remote images load only when you
  ask, per message. Attachments are never opened automatically.
- **Encryption at rest.** The database (SQLCipher, AES-256 with per-page
  HMAC) and the attachment store (AES-256-GCM, separate key) are encrypted
  with random 256-bit keys kept in the macOS Keychain or in key files outside
  the data directory. Provider credentials live in the Keychain or an
  encrypted secret store, never in the database.
  - It **protects** a copied disk, a backup or a stolen machine while the
    server is not running, provided the keys are not stored with the data.
  - It **does not protect** against anyone or anything that can run code as
    your user on the server machine (malware, a compromised dependency, an
    unrestricted local coding agent): such code can read the same Keychain
    items or key files the server uses, or talk to the running server. It
    does not protect mail at your provider, and it is not end-to-end
    encryption.
- **Post-quantum posture.** Provider and built-in HTTPS connections prefer the
  hybrid `X25519MLKEM768` key exchange **only when the peer supports it**, and
  fall back to classical X25519 or P-256 otherwise; the negotiated group is
  recorded per account and the UI shows whether each connection is hybrid
  post-quantum. Data at rest uses 256-bit symmetric keys. Hybrid KEM
  (ML-KEM-768 + X25519) and hybrid signature (Ed25519 + ML-DSA-65) helpers
  exist for backup recipients and signed manifests, which are not built yet.
  Apple code signing, WebAuthn passkeys and Tailscale/WireGuard are not
  post-quantum and are outside the project's control.
- **No telemetry.** The server talks only to the mail providers you configure
  (and Google's OAuth and Gmail endpoints for Gmail accounts). Update checks
  are off and no update-check code exists. See
  [`docs/security/network-destinations.md`](docs/security/network-destinations.md).
- No security audit has been completed. An independent review is in progress.

Report vulnerabilities privately: [`SECURITY.md`](SECURITY.md).

## Footprint

Measured on an Apple M5 Pro, macOS 27, release builds, synthetic demo data
(2026-11-30 and 2026-12-01). These are measurements on that machine, not
guarantees.

| What                                                  | Measured                                                                                |
| ----------------------------------------------------- | --------------------------------------------------------------------------------------- |
| `offtray-server` binary, stripped, web UI embedded    | about 19.8 MB                                                                           |
| Idle server, two demo accounts, one open event stream | 0.0 % CPU, 0 idle wakeups, about 12 MB memory footprint (about 26-29 MB RSS), 2 threads |
| Storage benchmark, 100 000 messages: inbox page       | about 0.15 ms p95                                                                       |
| Storage benchmark, 100 000 messages: search           | 0.07 to 6.7 ms depending on the query                                                   |
| Desktop app bundle (before the real server is added)  | about 12 MB                                                                             |

## Quickstart

Prerequisites: macOS on Apple Silicon (the only platform built so far), the
Rust toolchain from [rustup](https://rustup.rs) (the version is pinned in
`rust-toolchain.toml`), Node.js 24, and Git. Linux is untested; see
[`docs/self-hosting/linux.md`](docs/self-hosting/linux.md).

### a) Five-minute demo, no secrets

Two synthetic accounts, no real provider, keys in throwaway files.

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
corepack enable
pnpm install
corepack pnpm --filter @offtray/web build      # the web UI, embedded at build time
cargo build --release -p offtray-server

./target/release/offtray-server init --data-dir /tmp/offtray-demo --key-files --demo
./target/release/offtray-server run --data-dir /tmp/offtray-demo
```

`run` prints `Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX`. Open
<http://127.0.0.1:8484> on the same machine and enter it. Stop with Ctrl-C;
remove the demo with `rm -rf /tmp/offtray-demo /tmp/offtray-demo.keys`.
More: [`docs/getting-started/demo-mode.md`](docs/getting-started/demo-mode.md).

### b) Self-host on your own machine

```sh
./target/release/offtray-server init     # macOS: keys in the login Keychain
./target/release/offtray-server run      # loopback only, prints the setup code
```

Then claim the server at <http://127.0.0.1:8484>, save your recovery codes, and
make it reachable from your other devices privately, for example with
Tailscale Serve:

```sh
tailscale serve --bg http://127.0.0.1:8484
```

and register the HTTPS address Tailscale shows under Settings > Hosting.
Step by step: [`docs/self-hosting/`](docs/self-hosting/README.md),
[`docs/self-hosting/first-run.md`](docs/self-hosting/first-run.md),
[`docs/self-hosting/remote-access.md`](docs/self-hosting/remote-access.md).

### c) Build the desktop app (local development build)

```sh
corepack pnpm --filter @offtray/web build
cargo build --release -p offtray-server
apps/desktop/scripts/build.sh --server target/release/offtray-server
```

This produces an ad hoc signed `Offtray.app` and DMG under
`apps/desktop/artifacts/`, labelled **local development build**. It runs only
on the Mac that built it; do not distribute it and do not work around
Gatekeeper to run it elsewhere. Running the app with the real server is still
being integrated. Details:
[`docs/getting-started/desktop-app.md`](docs/getting-started/desktop-app.md).

## Repository layout

| Path                                             | What                                                                                |
| ------------------------------------------------ | ----------------------------------------------------------------------------------- |
| `crates/offtray-server`                          | The `offtray-server` executable: CLI, HTTP API, embedded UI, desktop stdio protocol |
| `crates/offtray-engine`                          | Sync workers, durable mutation outbox, send pipeline, schedulers                    |
| `crates/offtray-storage`                         | SQLCipher database, migrations, FTS5 search, encrypted blob store                   |
| `crates/offtray-security`                        | Sessions, CSRF, guards, passkeys, codes, secret stores, cryptographic helpers       |
| `crates/offtray-mail`                            | MIME parsing, HTML sanitizer, threading, search parsing, MIME construction          |
| `crates/offtray-tls`                             | TLS policy (Rustls + AWS-LC)                                                        |
| `crates/offtray-provider-*`                      | Provider adapters: IMAP/SMTP, Gmail, mock (demo)                                    |
| `crates/offtray-contracts`, `crates/offtray-ipc` | Rust mirror of the HTTP contract and adapter traits; desktop stdio protocol         |
| `crates/offtray-testkit*`                        | Conformance suite, fixture loaders, Gmail fake, IMAP/SMTP fake client (tests only)  |
| `apps/web`                                       | React web UI served by the server                                                   |
| `apps/desktop`                                   | Tauri desktop app for macOS                                                         |
| `packages/contracts`                             | Zod schemas and route table: the source of truth for the HTTP contract              |
| `packages/ui`, `packages/testing*`               | Design tokens and primitives; synthetic mail generator and protocol fakes           |
| `fixtures/`                                      | Generated synthetic fixture packs                                                   |
| `docs/`                                          | Documentation (start at [`docs/README.md`](docs/README.md))                         |

## Documentation

- Getting started: [quickstart](docs/getting-started/quickstart.md),
  [desktop app](docs/getting-started/desktop-app.md),
  [demo mode](docs/getting-started/demo-mode.md)
- Self-hosting: [overview](docs/self-hosting/README.md),
  [server](docs/self-hosting/server.md),
  [first run](docs/self-hosting/first-run.md),
  [remote access](docs/self-hosting/remote-access.md),
  [Linux](docs/self-hosting/linux.md)
- [Providers](docs/providers/README.md), [security](docs/security/README.md),
  [architecture](docs/architecture/ARCHITECTURE.md),
  [development](docs/development/README.md),
  [troubleshooting](docs/troubleshooting/README.md)
- Status: [implementation status](docs/implementation-status.md),
  [acceptance matrix](docs/acceptance-matrix.md), [roadmap](ROADMAP.md),
  [changelog](CHANGELOG.md)

## Contributing

Contributions are welcome under the project license (inbound = outbound,
Apache-2.0, no CLA). Read [`CONTRIBUTING.md`](CONTRIBUTING.md),
[`AGENTS.md`](AGENTS.md) for the coding rules, and the
[code of conduct](CODE_OF_CONDUCT.md). Synthetic data only: never real mail,
addresses, credentials or hostnames.

## License

Apache License 2.0; see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE). "Offtray"
was chosen by the project owner; no trademark clearance is implied.
