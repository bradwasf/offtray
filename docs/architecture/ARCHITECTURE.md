# Architecture

This document records the binding architecture of Offtray. Individual
decisions with their trade-offs live in [`adr/`](./adr). Security invariants in
this file are requirements, not aspirations: a change that violates one needs a
new ADR and a security review, not just a passing build.

## What this is

Offtray is a private email **client and synchronization engine**. Mail stays
with the providers (Gmail, iCloud, Microsoft, any IMAP/SMTP host). One
installation runs one authoritative server that syncs the owner's accounts into
an encrypted local store and serves one UI to that owner's devices. There is no
vendor account, no hosted relay, no telemetry and no developer-controlled OAuth
broker. **You bring your own hosting**: a Mac, a home server, a NAS or any
machine you control.

It is not an end-to-end encrypted mail system: the server necessarily handles
plaintext mail.

## Shape

```text
 Mail providers (Gmail API / IMAP+SMTP / Microsoft Graph)
            ^  outbound TLS only, hybrid post-quantum where offered
            |
 +----------+--------------------------------------------------+
 | offtray-server: one standalone Rust executable              |
 |   provider adapters -> sync + mutation engine -> storage    |
 |   HTTP API /api/v1 + SSE, embedded web UI                   |
 +----------^------------------------^-------------------------+
            |                        |
   stdio pipe (host mode)     HTTP(S) + session cookie
            |                        |
 +----------+-----------+   +--------+---------------------------+
 | Offtray desktop app  |   | Browsers and (later) the PWA on    |
 | (Tauri): supervises  |   | the owner's other devices, over a  |
 | or connects          |   | private network                    |
 +----------------------+   +------------------------------------+
```

Three ways to run it, one server binary:

1. **Desktop host mode.** The desktop app starts `offtray-server` as a child
   process on the same Mac and shows its UI.
2. **Headless.** `offtray-server run` on any machine the owner controls. The
   owner reaches it from a browser or from the desktop app in client mode.
3. **Desktop client mode.** The desktop app connects to an existing server and
   runs no mail engine of its own.

## Repository layout

| Path                                             | Language   | Owns                                                                                                                 |
| ------------------------------------------------ | ---------- | -------------------------------------------------------------------------------------------------------------------- |
| `crates/offtray-contracts`                       | Rust       | API and domain types (serde), provider adapter traits, error taxonomy. Mirrors `packages/contracts`                  |
| `crates/offtray-ipc`                             | Rust       | Desktop app to server stdio protocol types and codec                                                                 |
| `crates/offtray-security`                        | Rust       | Sessions, CSRF, origin and Host validation, passkeys, recovery codes, secret stores, cryptographic helpers           |
| `crates/offtray-storage`                         | Rust       | SQLCipher database, migrations, repositories, FTS5 search, AES-256-GCM blob store                                    |
| `crates/offtray-mail`                            | Rust       | MIME parsing, HTML sanitization, threading, search-query parsing, snooze time rules, MIME construction, retry policy |
| `crates/offtray-provider-mock`                   | Rust       | Deterministic in-memory provider for demo mode and tests, plus the adapter conformance suite                         |
| `crates/offtray-provider-imap`                   | Rust       | Generic IMAP + SMTP adapter and provider presets                                                                     |
| `crates/offtray-provider-gmail`                  | Rust       | Gmail API adapter and loopback OAuth                                                                                 |
| `crates/offtray-engine`                          | Rust       | Sync workers, durable mutation outbox, send pipeline, schedulers                                                     |
| `crates/offtray-server`                          | Rust       | The `offtray-server` executable: HTTP API, composition root, CLI                                                     |
| `apps/desktop`                                   | Rust + TS  | Tauri desktop app: setup, server supervision, Keychain broker                                                        |
| `apps/web`                                       | TypeScript | React UI served by the server                                                                                        |
| `packages/contracts`                             | TypeScript | Zod schemas and the route table: the source of truth for the HTTP contract                                           |
| `packages/ui`                                    | TypeScript | Design tokens and UI primitives                                                                                      |
| `packages/testing`, `packages/testing-protocols` | TypeScript | Synthetic mail generator and in-process protocol fakes used to produce fixtures and to test adapters                 |
| `fixtures/`                                      | data       | Generated synthetic fixture packs consumed by Rust tests and demo mode                                               |

Dependencies point downward only: contracts, then security / storage / mail,
then providers, then engine, then server. Provider adapters never touch
storage, HTTP or the UI. The UI never links server code: it talks to the route
table.

**The HTTP contract has one source of truth:** `packages/contracts`. An
OpenAPI document with JSON Schemas is exported from it and committed. Rust
types are written by hand and proven compatible by contract tests that
validate real serialized values and real server responses against those
schemas.

## Stack

- **Server:** Rust (stable, pinned in `rust-toolchain.toml`), Axum on Tokio.
- **TLS:** Rustls with the AWS-LC cryptographic provider, for outbound
  provider connections and for the optional built-in HTTPS listener. No
  OpenSSL or native-tls in the server's TLS path.
- **Storage:** SQLite with SQLCipher through `rusqlite`, FTS5 for search, WAL.
  Attachments and raw messages in a separate blob store sealed with
  AES-256-GCM.
- **Mail:** maintained crates for MIME parsing and construction, IMAP, SMTP
  and allowlist HTML sanitization. Nothing hand-rolled.
- **Desktop:** Tauri 2.
- **Web:** React 19, Vite, TanStack Query and Virtual, CSS custom-property
  tokens, `lucide` icons. No remote fonts or runtime asset requests.
- **Tests:** `cargo test`, Vitest, Playwright (WebKit and Chromium).

### Footprint is a requirement

The server must be able to run continuously without the owner noticing it.

- One self-contained executable with the web UI embedded, linking only
  libraries the operating system already ships. No runtime to
  install, no interpreter, no container required.
- Idle means idle: IMAP IDLE or long, jittered polling intervals; no busy
  loops; timers coalesced; nothing wakes more often than it must.
- Bounded everything: per-account connection and concurrency caps, bounded
  queues, streaming for large bodies and attachments, no unbounded caches.
- Background work runs at low scheduling priority (utility QoS on macOS).
- Budgets are measured, not assumed: idle resident memory, idle CPU and
  wakeups are recorded in `docs/implementation-status.md` for each release.

## Process and trust model

### Desktop host mode

1. The desktop app reads (or creates on first run) a 256-bit database key and
   a blob key in the macOS Keychain and spawns `offtray-server desktop-host`
   with a private stdio pipe and a minimal environment.
2. The app sends one `init` message over the pipe (`offtray-ipc`): data
   directory, keys, a fresh per-launch bootstrap secret, preferred port.
   **Secrets never appear in argv or the environment.**
3. The server opens the encrypted store, runs migrations, binds `127.0.0.1`
   on the preferred or a free port and replies `ready`.
4. The app exchanges the bootstrap secret for a session cookie, installs it in
   the webview's cookie store and loads the UI from the server's origin.
5. Provider credentials are held in the Keychain. The server asks the app for
   them over the pipe; they are not written to the database.
6. When the pipe closes the server shuts down gracefully.

### Headless

`offtray-server init` creates the data directory (0700), key material (0600)
and a configuration file. Keys live in the OS keychain where one is available,
otherwise in an owner-supplied protected key file kept apart from the data.
`offtray-server run` binds loopback by default. Listening on another address
requires an explicit flag, and remote access requires the owner to register
the exact origin (see below).

### Owner setup and devices

A new server belongs to nobody until someone proves local presence:

1. At first run the server prints a **single-use setup code** to its own
   console (never to a network client). The setup screen asks for it.
2. The first device enrols with that code and becomes the owner's session.
   On a secure origin the owner then registers a **passkey** and receives
   **recovery codes** (shown once, stored as hashes).
3. Further devices sign in with a passkey, or with a short-lived **pairing
   code** generated on a device that is already signed in.

There is no default password, no shared secret baked into the software and no
anonymous first-visitor takeover.

### Every request, on every listener

Loopback is **not** a trust boundary, and neither is a private network or a
reverse proxy.

- Every `/api/v1` route requires a valid session except the few public ones
  listed in the contract (server meta, enrolment, passkey sign-in, recovery,
  the desktop bootstrap exchange and the OAuth redirect), which are strictly
  rate limited.
- `Host` must be the server's own loopback origin or an origin the owner
  registered (DNS-rebinding defence). `Origin` must match on every
  state-changing request and on the event stream. Non-GET requests also need
  the CSRF token. CORS is never enabled.
- Forwarded headers and proxy identity headers are ignored unless a trusted
  proxy is explicitly configured, and are never an authentication mechanism.
- Sessions are 256-bit opaque tokens stored only as hashes, with expiry, idle
  timeout and revocation. The cookie is `HttpOnly`, `SameSite=Strict`, and
  `Secure` with the `__Host-` prefix on HTTPS origins.
- `GET /healthz` returns `{"status":"ok"}` and nothing else.

### Remote access

Remote access is opt-in and owner-controlled. Tailscale Serve is the
recommended path; any private network with HTTPS in front of the server (the
built-in Rustls listener with the owner's certificate, or the owner's reverse
proxy) works. The project never operates a relay, and the documentation never
tells anyone to expose an unauthenticated port or to disable TLS.

## Cryptography and post-quantum posture

Policy: use post-quantum or hybrid cryptography wherever the platform and the
peer make it possible, and say plainly where they do not. No homegrown
primitives: AWS-LC (through `aws-lc-rs` and Rustls), SQLCipher and audited
RustCrypto crates only. Constructions that combine primitives follow published
designs and are documented with their wire formats.

| Use                                                | Choice                                                                                                                                                                                                                                                                                                                    | Post-quantum status                                                                                                                                        |
| -------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Database, FTS index, WAL                           | SQLCipher, AES-256, random 256-bit key, per-page HMAC                                                                                                                                                                                                                                                                     | Symmetric 256-bit: quantum-resistant (Grover leaves about 128-bit strength)                                                                                |
| Attachments and raw messages                       | AES-256-GCM in a chunked STREAM construction, separate random 256-bit key                                                                                                                                                                                                                                                 | Quantum-resistant                                                                                                                                          |
| Secret-store files                                 | AES-256-GCM, 256-bit key                                                                                                                                                                                                                                                                                                  | Quantum-resistant                                                                                                                                          |
| Backups                                            | A SQLCipher snapshot of the database plus the already sealed blob files, under the same keys, with a manifest (every file's size and SHA-512) authenticated by HMAC-SHA-512 under a key derived from the database key. Keys, provider credentials and the configuration are not included and must be backed up separately | Quantum-resistant                                                                                                                                          |
| Token and code hashing, integrity                  | SHA-384 / SHA-512, HMAC-SHA-512, HKDF-SHA-512                                                                                                                                                                                                                                                                             | Quantum-resistant at these sizes                                                                                                                           |
| Passphrase-derived keys                            | Argon2id                                                                                                                                                                                                                                                                                                                  | Symmetric; quantum-resistant with a strong passphrase                                                                                                      |
| Outbound TLS to providers                          | TLS 1.2 minimum, TLS 1.3 preferred, key-exchange preference `X25519MLKEM768`, then `X25519`, `P-256`                                                                                                                                                                                                                      | **Hybrid PQ when the provider supports it** (TLS 1.3 only); classical fallback otherwise. The negotiated group is recorded per account and shown in the UI |
| Inbound HTTPS (built-in listener)                  | TLS 1.3, `X25519MLKEM768` preferred                                                                                                                                                                                                                                                                                       | Hybrid PQ with clients that support it                                                                                                                     |
| Public-key encryption (backup recipients)          | `backup --recipient`: X-Wing (draft-connolly-cfrg-xwing-kem-10, ML-KEM-768 + X25519), then AES-256-GCM STREAM; private key sealed with Argon2id + AES-256-GCM                                                                                                                                                             | Hybrid PQ. Implemented ([ADR 0020](adr/0020-backups-to-an-offline-recipient-key.md))                                                                       |
| Signatures made by the project (release manifests) | Dual: Ed25519 **and** ML-DSA-65, both must verify (`offtray-release-sign`)                                                                                                                                                                                                                                                | Hybrid PQ. Implemented; the release workflow signs only when its key is configured ([ADR 0021](adr/0021-signed-release-manifests.md))                      |
| Loopback HTTP between desktop app and server       | Not encrypted: never leaves the machine                                                                                                                                                                                                                                                                                   | Not applicable                                                                                                                                             |
| Apple code signing and notarization                | Apple's scheme                                                                                                                                                                                                                                                                                                            | Not PQ: outside the project's control                                                                                                                      |
| WebAuthn passkeys                                  | Platform authenticator algorithms                                                                                                                                                                                                                                                                                         | Not PQ today: outside the project's control                                                                                                                |
| Tailscale / WireGuard transport                    | Tailscale's scheme                                                                                                                                                                                                                                                                                                        | Outside the project's control; the HTTPS session inside it follows the rows above                                                                          |

Classical fallback for provider TLS is a compatibility necessity, not a
silent downgrade: the UI reports whether each account's connection is hybrid
post-quantum. Certificate and hostname verification is always on; there is no
option to accept invalid certificates and no plaintext fallback.

Keys are separated by purpose: database key, blob key, secret-store wrapping
key and session material are independent random values. Nothing is derived
from, or stored beside, the data it protects.

## Mail content is hostile

Every header, body, link, image and attachment is untrusted, including mail
from known contacts.

- MIME is parsed by a maintained library under size, depth and time limits.
- HTML is sanitized on the server with a restrictive allowlist: no scripts,
  event handlers, forms, frames, objects, embeds, SVG, meta refresh, external
  stylesheets, `@import`, CSS `url()`, `srcset`, or non-http(s)/mailto links.
  Remote image sources are removed and counted, not fetched.
- The UI renders the sanitized HTML only inside a sandboxed `iframe` with no
  `allow-scripts`, no forms, no popups and no top navigation, whose document
  carries a `default-src 'none'` Content Security Policy. Sanitizer, sandbox
  and CSP are independent layers and each is tested on its own.
- Mail HTML is never inserted into the application document.
- Remote images load only on an explicit per-message request. Previews,
  notifications, search results and quotes never trigger network requests.
- Links open in the system browser only after an explicit click that shows the
  real destination.
- Attachments are addressed by account- and message-scoped IDs, served with
  `Content-Disposition: attachment` and `nosniff`, never auto-opened, and only
  inert types are previewable.
- The desktop bridge is reachable only from the main frame at the trusted
  origin and accepts a small set of validated messages. Mail content cannot
  reach it or the authenticated API.

## Sync, mutations and delivery

- One sync worker per account, isolated from other accounts, with bounded
  queues, cancellation, jittered exponential backoff and `Retry-After`.
- Adapters stream sync batches. The engine commits each batch **and its
  cursor in one transaction**, so a crash never skips or repeats work.
- An invalid cursor triggers a full reconciliation that preserves app-local
  data: drafts, pins, snoozes and pending mutations.
- User actions go through a durable outbox: an operation ID (idempotency key),
  optimistic local state, provider application, then reconciliation. Failures
  surface in the UI and roll back; they never lose mail.
- **Done** is the provider's archive operation. It never deletes. Where a
  provider has no archive, the capability is reported as missing; nothing
  destructive is substituted.
- Snooze, pin and priority are app-only metadata and are labelled as such.
  Snoozes are stored in UTC with the owner's timezone and wake after a restart
  if overdue.
- Sending uses a durable, atomically claimed job with an Undo Send window.
  A send whose outcome is uncertain is marked `unknown` and **never retried
  automatically**.

## Logging and privacy

Logs contain operation categories, durations, results and an opaque account
alias. They never contain subjects, bodies, addresses, filenames, cookies,
tokens, OAuth codes or secret-bearing URLs. There is no analytics, crash
upload or phone-home. Update checks are off by default.

## Test data

All fixtures, screenshots, benchmarks and demo content are synthetic and
generated in-repo. Real mail and real credentials never enter the repository,
CI or test fixtures. Demo mode runs the real schema, sync engine and API
against the mock provider.
