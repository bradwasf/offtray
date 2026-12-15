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
> - Nothing has been tested against a live mail provider. The IMAP/SMTP,
>   Gmail and Microsoft Graph adapters are `fixture-tested` (against
>   in-process protocol fakes and a shared conformance suite); the provider
>   presets are `implemented`. Gmail and Microsoft accounts are part of the
>   server, tested end to end against fake APIs, never against Google or
>   Microsoft.
> - There are no prebuilt downloads. The [Homebrew formula](Formula/offtray.rb)
>   builds the sandboxed desktop app on your own Apple Silicon Mac.
>   On Linux the server builds and passes its tests
>   in CI (x86-64); nobody has run it as a service there yet.
> - An independent security review found 0 Critical, 0 High, 4 Medium and
>   5 Low issues. They were fixed, and the reviewer verified the fixes in two
>   further passes, which turned up one more Medium and two Low issues; at the
>   last verified commit nothing at Medium or above was open. Two later
>   reviews of the new code (backups, push, local AI, release signing,
>   container, drafts, Microsoft) found 6 Low and 8 informational issues and
>   nothing above. Their fixes were re-verified independently on 2026-12-11
>   and 2026-12-14; the last pass found and fixed two Medium issues in the
>   new fixes, and nothing at Medium or above is open
>   ([report](docs/security/review-2026-12.md)). This is a review, not a
>   formal audit.
> - No continuous integration until the first release: the CI, Security and
>   Pages workflows were removed during development, and the same checks run
>   locally (`make check`) before each merge. The release workflow has never
>   run.
>   What has and has not been tested is in the
>   [acceptance matrix](docs/acceptance-matrix.md).
> - Built and tested, not yet checked for real: the installable web app
>   (PWA) and push notifications on an iPhone or iPad (tested in desktop
>   browsers and against a fake push service), the container image (built
>   and smoke-tested only in Docker Desktop on a Mac, not on a Linux host),
>   the systemd unit (never run on a host) and the public website (built, not
>   deployed). Optional local AI was checked against a real Ollama with a
>   small model on 2026-12-14.
>   See [`docs/implementation-status.md`](docs/implementation-status.md).

![The Offtray inbox with a conversation open, synthetic demo data, dark theme](docs/assets/screenshots/inbox-dark.png)

<sub>Screenshots use the built-in synthetic demo data; every name and address
is invented and uses reserved domains. More in the
[guides](docs/getting-started/quickstart.md).</sub>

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
   it from a browser or from the desktop app in client mode.
3. **Desktop app as a client only (client mode).** The app connects to a
   server you host elsewhere and runs no mail engine itself.

In every case your devices reach **your** server at an address you choose, for
example `http://127.0.0.1:8484` on the same machine or
`https://offtray.<your-tailnet>.ts.net` over Tailscale. The project website
(built, not yet deployed) hosts documentation and releases only. It never
hosts, proxies or sees your server, your mail or your credentials.

Remote access is opt-in and private-network only: Tailscale Serve
(recommended), your own HTTPS reverse proxy, or the built-in HTTPS listener
with your certificate. Never expose the server to the public internet. See
[`docs/self-hosting/remote-access.md`](docs/self-hosting/remote-access.md).

## How it fits together

```text
 Mail providers (IMAP + SMTP, Gmail API)
            ^  outbound TLS only; hybrid post-quantum key exchange when the provider offers it
            |
 +----------+--------------------------------------------------+
 | offtray-server (one Rust executable)                         |
 |   provider adapters -> sync and mutation engine -> storage   |
 |   (SQLCipher database + AES-256-GCM blob store, local disk)  |
 |   HTTP API /api/v1 + event stream, embedded web UI           |
 +----------^------------------------^-------------------------+
            |                        |
   stdio pipe (host mode)     HTTP(S): session cookie + session token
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

| Provider                               | How                                                  | Sign-in                                                                                 | Status                                    |
| -------------------------------------- | ---------------------------------------------------- | --------------------------------------------------------------------------------------- | ----------------------------------------- |
| iCloud Mail                            | IMAP/SMTP preset `icloud`                            | app-specific password; user names derived from the address (IMAP tries two forms, once) | `implemented`                             |
| Fastmail                               | IMAP/SMTP preset `fastmail`                          | app password                                                                            | `implemented`                             |
| Yahoo Mail                             | IMAP/SMTP preset `yahoo`                             | app password                                                                            | `implemented`                             |
| Zoho Mail (two presets)                | IMAP/SMTP presets `zoho`, `zoho-pro`                 | app password or password                                                                | `implemented` (zoho.com data center only) |
| GMX (gmx.com), mail.com                | IMAP/SMTP presets `gmx`, `mail-com`                  | password                                                                                | `implemented`                             |
| Any other IMAP + SMTP server           | Custom (optional separate SMTP user name)            | password or app password                                                                | `fixture-tested`                          |
| Gmail / Google Workspace               | Gmail API, bring your own OAuth client               | OAuth (`gmail.modify` only)                                                             | `fixture-tested`                          |
| Demo mailbox                           | built-in mock provider                               | none                                                                                    | `fixture-tested`                          |
| Microsoft (Outlook.com, Microsoft 365) | Microsoft Graph, bring your own app registration     | OAuth with PKCE (`Mail.ReadWrite`, `Mail.Send`)                                         | `fixture-tested`                          |
| POP3-only accounts, AOL preset, Proton | see [not supported](docs/providers/not-supported.md) |                                                                                         |                                           |

## Security and privacy

Summary; the full model is in [`docs/security/`](docs/security/README.md) and
[`SECURITY.md`](SECURITY.md).

- **No default password, no first-visitor takeover.** A new server writes a
  one-time setup code to its own console only (a terminal, or a private file
  in the data directory when there is no terminal). Further devices sign in
  with a passkey (on an HTTPS origin), a short-lived pairing code, or a
  recovery code.
- **The cookie alone never authenticates.** Every session request, reads
  included, needs the `HttpOnly` session cookie **and** a per-session token
  that only a sign-in returns. Requests are also checked for Host
  (DNS-rebinding defence), exact `Origin` on writes, rate limits and
  connection limits. No CORS. Sensitive changes, minting a pairing code and
  registering a passkey also need a sign-in from the last 60 minutes.
- **Mail is treated as hostile.** HTML is sanitized on the server by two
  independent allowlist passes under size, attribute and time limits, and
  rendered only in a sandboxed frame with no scripts and a
  `default-src 'none'` policy. Remote images load only when you ask, per
  message.
  Attachments are never opened automatically.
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
  are used for backups to an offline recipient key (X-Wing) and for signed
  release manifests.
  Apple code signing, WebAuthn passkeys and Tailscale/WireGuard are not
  post-quantum and are outside the project's control.
- **No telemetry.** The server talks only to the mail providers you configure
  (Google's OAuth and Gmail endpoints for Gmail accounts, Microsoft's sign-in
  and Graph endpoints for Microsoft accounts), to a local Ollama on the same
  machine if you turn local AI on, and to your browsers' push services if you
  turn notifications on (no mail content). Update checks
  are off and no update-check code exists. See
  [`docs/security/network-destinations.md`](docs/security/network-destinations.md).
- An independent security review, with two rounds of fix verification, is
  published in
  [`docs/security/review-2026-12.md`](docs/security/review-2026-12.md).

Report vulnerabilities privately: [`SECURITY.md`](SECURITY.md).

## Footprint

Measured on an Apple M5 Pro, macOS 27, release builds, synthetic demo data
(2026-11-30 and 2026-12-01). These are measurements on that machine, not
guarantees.

| What                                                          | Measured                                                                                |
| ------------------------------------------------------------- | --------------------------------------------------------------------------------------- |
| `offtray-server` binary, stripped, web UI embedded            | about 20 MB (19.8 MB measured earlier; 20,859,216 bytes for the build of 2026-11-30)    |
| Idle server, two demo accounts, one open event stream         | 0.0 % CPU, 0 idle wakeups, about 12 MB memory footprint (about 26-29 MB RSS), 2 threads |
| Storage benchmark, 100 000 messages: inbox page               | about 0.15 ms p95                                                                       |
| Storage benchmark, 100 000 messages: search                   | 0.07 to 6.7 ms depending on the query                                                   |
| Desktop app with the real server bundled: `Offtray.app` / DMG | 31 MB / 15 MB                                                                           |

The desktop app's idle footprint per process is in
[`apps/desktop/README.md`](apps/desktop/README.md).

## Quickstart

Prerequisites: macOS on Apple Silicon (the only platform built so far), the
Rust toolchain from [rustup](https://rustup.rs) (the version is pinned in
`rust-toolchain.toml`), Node.js 24 with Corepack, and Git. For Linux (native
with systemd, or in a container) see
[`docs/self-hosting/linux.md`](docs/self-hosting/linux.md) and
[`docs/self-hosting/container.md`](docs/self-hosting/container.md).

The `Makefile` is the front door (`make help` lists every target):

```text
  setup            Install the pinned pnpm (via corepack) and all JavaScript dependencies
  check            Everything CI checks: Rust fmt, clippy, tests, cargo-deny; TypeScript typecheck, lint, format, tests
  server           Build the web UI, then offtray-server (release, build paths remapped and verified)
  demo             Run the server on synthetic demo data in a throwaway directory (Ctrl-C stops it)
  desktop          Build the macOS app and DMG around the freshly built server (Apple Silicon)
  audit            Secret and personal-data audit, cargo-deny, pnpm audit (runs all, fails if any fails)
  notices          Regenerate THIRD_PARTY_NOTICES.md (fails on a license outside deny.toml)
  links            Check relative links and anchors in all Markdown files
```

### a) Five-minute demo, no secrets

```sh
git clone https://github.com/bradwasf/offtray.git
cd offtray
make setup
make demo
```

`make demo` builds the UI and the server, creates a throwaway installation
under `target/demo` with two synthetic accounts and keys in plain files
(never the Keychain), and runs it on `127.0.0.1:8484`. On a terminal it
prints `Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX`. Open
<http://127.0.0.1:8484> on the same machine and enter it. Ctrl-C stops it;
`make clean-demo` deletes it. More:
[`docs/getting-started/demo-mode.md`](docs/getting-started/demo-mode.md).

### b) Self-host on your own machine

```sh
make server                                        # -> target/release-dist/release/offtray-server
target/release-dist/release/offtray-server init    # macOS: keys in the login Keychain
target/release-dist/release/offtray-server run     # loopback only; prints the setup code
```

Claim the server at <http://127.0.0.1:8484>, save your recovery codes, and
make it reachable from your other devices privately, for example with
Tailscale Serve (`tailscale serve --bg http://127.0.0.1:8484`), then register
the HTTPS address Tailscale shows under Settings > Hosting. Step by step:
[`docs/self-hosting/`](docs/self-hosting/README.md),
[`docs/self-hosting/first-run.md`](docs/self-hosting/first-run.md),
[`docs/self-hosting/remote-access.md`](docs/self-hosting/remote-access.md).

![First-run setup: the step for reaching the server from other devices, light theme](docs/assets/screenshots/setup-remote-access-light.png)

### c) Install the Mac app with Homebrew

The [desktop guide](docs/getting-started/desktop-app.md#install-with-homebrew)
covers installation, Finder, upgrades and removal. Homebrew builds
`Offtray.app` with the server inside it. Launch it with `offtray` or from
Finder. No Apple Developer membership is required.

### d) Build the desktop app manually (local development build)

```sh
make desktop
```

This builds the server, bundles it into an ad hoc signed `Offtray.app`, runs
the app's smoke test and writes the app and a DMG under
`apps/desktop/artifacts/`, labelled **local development build**. It runs only
on the Mac that built it; do not distribute it and do not work around
Gatekeeper to run it elsewhere. Details:
[`docs/getting-started/desktop-app.md`](docs/getting-started/desktop-app.md).

## Repository layout

| Path                                             | What                                                                                |
| ------------------------------------------------ | ----------------------------------------------------------------------------------- |
| `crates/offtray-server`                          | The `offtray-server` executable: CLI, HTTP API, embedded UI, desktop stdio protocol |
| `crates/offtray-engine`                          | Sync workers, durable mutation outbox, send pipeline, schedulers                    |
| `crates/offtray-storage`                         | SQLCipher database, migrations, FTS5 search, encrypted blob store                   |
| `crates/offtray-security`                        | Sessions, guards, passkeys, codes, secret stores, cryptographic helpers             |
| `crates/offtray-mail`                            | MIME parsing, HTML sanitizer, threading, search parsing, MIME construction          |
| `crates/offtray-tls`                             | TLS policy (Rustls + AWS-LC)                                                        |
| `crates/offtray-provider-*`                      | Provider adapters: IMAP/SMTP, Gmail, mock (demo)                                    |
| `crates/offtray-contracts`, `crates/offtray-ipc` | Rust mirror of the HTTP contract and adapter traits; desktop stdio protocol         |
| `crates/offtray-testkit*`                        | Conformance suite, fixture loaders, Gmail fake, IMAP/SMTP fake client (tests only)  |
| `apps/web`                                       | React web UI served by the server                                                   |
| `apps/desktop`                                   | Tauri desktop app for macOS                                                         |
| `packages/contracts`                             | Zod schemas and route table: the source of truth for the HTTP contract              |
| `packages/ui`, `packages/testing*`               | Design tokens and primitives; synthetic mail generator and protocol fakes           |
| `tests/e2e`                                      | End-to-end suite: the real server binary in Chromium and WebKit                     |
| `fixtures/`                                      | Generated synthetic fixture packs                                                   |
| `scripts/`, `Makefile`                           | Release build, audits, notices, link check                                          |
| `docs/`                                          | Documentation (start at [`docs/README.md`](docs/README.md))                         |

## Documentation

- Getting started: [quickstart](docs/getting-started/quickstart.md),
  [desktop app](docs/getting-started/desktop-app.md),
  [installable web app](docs/getting-started/pwa.md),
  [demo mode](docs/getting-started/demo-mode.md)
- Self-hosting: [overview](docs/self-hosting/README.md),
  [server](docs/self-hosting/server.md),
  [first run](docs/self-hosting/first-run.md),
  [remote access](docs/self-hosting/remote-access.md),
  [Linux](docs/self-hosting/linux.md),
  [container](docs/self-hosting/container.md)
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

Apache License 2.0; see [`LICENSE`](LICENSE), [`NOTICE`](NOTICE) and
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md). "Offtray" was chosen by
the project owner; no trademark clearance is implied.
