# Architecture

This document records the binding architecture of the project. Individual
decisions with their trade-offs live in [`adr/`](./adr). Security invariants in
this file are requirements, not aspirations: a change that violates one needs a
new ADR and a security review, not just a passing build.

The product name is undecided. `self-hosted-mail` and the display label "Mail"
are provisional placeholders that live only in `project.config.json`.

## What this is

A private email **client and synchronization engine**. Mail stays with the
providers (Gmail, iCloud, Microsoft, any IMAP/SMTP host). One installation runs
one authoritative server that syncs the owner's accounts into an encrypted
local store and serves one UI to that owner's devices. There is no vendor
account, no hosted relay, no telemetry and no developer-controlled OAuth
broker.

It is not an end-to-end encrypted mail system: the server necessarily handles
plaintext mail.

## First increment: the Mac app

The first deliverable is the downloadable macOS application in **host mode**.
The PWA device work, public website, Linux container and remote access are
later phases, but the boundaries below are drawn so they slot in without
rework.

```text
 Mail providers (Gmail API / IMAP+SMTP / Microsoft Graph)
            ^  outbound TLS only, hybrid post-quantum where offered
            |
 +----------+--------------------------------------------------+
 | Server process (Node, one per installation)                 |
 |   provider adapters -> sync + mutation engine -> storage    |
 |   HTTP API /api/v1 + SSE, bound to 127.0.0.1                |
 +----------^------------------------^-------------------------+
            | stdio pipe (NDJSON)    | loopback HTTP, session cookie
 +----------+------------------------+-------------------------+
 | macOS shell (Swift, AppKit/SwiftUI)                         |
 |   Keychain broker, process supervisor, menus, WKWebView     |
 +--------------------------------------------------------------+
```

## Repository layout

| Path                           | Owns                                                                                                                  | May depend on                 |
| ------------------------------ | --------------------------------------------------------------------------------------------------------------------- | ----------------------------- |
| `packages/contracts`           | Zod API schemas, route table, provider adapter interface, desktop IPC protocol                                        | nothing                       |
| `packages/security`            | Sessions, CSRF, origin/Host validation, secret-store interface, crypto helpers                                        | contracts                     |
| `packages/storage`             | SQLCipher database, migrations, repositories, encrypted blob store, FTS index                                         | contracts                     |
| `packages/mail-core`           | MIME parsing, HTML sanitization, threading, search-query parsing, snooze time rules, sync and mutation engine, outbox | contracts, storage, security  |
| `packages/providers/mock`      | Deterministic in-memory provider used by demo mode and tests                                                          | contracts, testing            |
| `packages/providers/imap-smtp` | Generic IMAP + SMTP adapter and provider presets                                                                      | contracts                     |
| `packages/providers/gmail`     | Gmail API adapter and loopback OAuth                                                                                  | contracts                     |
| `packages/testing`             | Synthetic mail generator, demo dataset, adapter conformance suite                                                     | contracts                     |
| `packages/testing-protocols`   | In-process fake IMAP server and SMTP sink for tests                                                                   | (test-only)                   |
| `packages/ui`                  | Design tokens and reusable UI primitives                                                                              | nothing                       |
| `apps/server`                  | Executable entry point, HTTP API, composition root                                                                    | all packages                  |
| `apps/web`                     | React UI shared by the Mac shell and (later) the PWA                                                                  | contracts, ui                 |
| `apps/macos`                   | Native shell, Keychain broker, packaging                                                                              | the desktop IPC protocol only |

Dependencies point downward only. Provider adapters never import storage, the
HTTP layer or the UI. The UI never imports server packages: it talks to the
route table in `@shm/contracts`.

Workspace packages export TypeScript source (`"exports": "./src/index.ts"`),
use extensionless relative imports and are consumed directly by `tsx`,
`vitest`, `vite` and `esbuild`. There is no per-package build step.

## Stack

- **Runtime:** Node 24 LTS (pinned in `.node-version`), pnpm workspaces, TypeScript strict.
- **Server:** Fastify 5, Zod 4 validation at every boundary, pino logging with redaction.
- **Storage:** SQLite through `better-sqlite3-multiple-ciphers` using the SQLCipher scheme, FTS5 for search, WAL mode.
- **Mail:** `imapflow` (IMAP), `nodemailer` (SMTP and MIME construction), `postal-mime` (MIME parsing), `sanitize-html` (allowlist sanitizer).
- **Web:** React 19, Vite, TanStack Query and Virtual, CSS custom-property tokens, `lucide` line icons. No remote fonts or runtime asset requests.
- **Mac shell:** Swift, AppKit + SwiftUI, WKWebView, XcodeGen project, a local Swift package for testable logic.
- **Tests:** Vitest, Playwright (WebKit and Chromium), XCTest.

## Process and trust model (host mode)

1. The shell reads (or creates on first run) a 256-bit database key in the
   macOS Keychain and spawns the bundled server with a private stdio pipe.
2. The shell sends one `init` message over the pipe (`@shm/contracts`
   `desktop-ipc.ts`): data directory, database key, a fresh per-launch
   bootstrap secret, preferred port. **Secrets never appear in argv or the
   environment.**
3. The server opens the encrypted database, runs migrations, binds
   `127.0.0.1` on the preferred or a free port and replies `ready`.
4. The shell exchanges the bootstrap secret for a session cookie
   (`POST /api/v1/auth/desktop/exchange`), installs the cookie in the
   WKWebView cookie store and loads the UI from the server's origin.
5. Provider credentials are held in the Keychain. The server asks the shell
   for them over the pipe (`secret.get/set/delete`); they are not written to
   the database.
6. When the pipe closes the server shuts down gracefully.

Loopback is **not** a trust boundary. Any local process can reach the port, so:

- Every `/api/v1` route except the bootstrap exchange requires a valid session.
- The bootstrap secret is single-use, per-launch and compared in constant time.
- `Host` must equal the server's own loopback origin (DNS-rebinding defence);
  `Origin` must match on every state-changing request; non-GET requests also
  need the CSRF token. CORS is never enabled.
- Forwarded headers (`X-Forwarded-*`, identity headers of any proxy) are
  ignored unless a trusted proxy is explicitly configured, and are never an
  authentication mechanism.
- Sessions are 256-bit opaque tokens, stored only as hashes, with expiry, idle
  timeout and revocation. The cookie is `HttpOnly`, `SameSite=Strict`, and
  `Secure` with the `__Host-` prefix on HTTPS origins.
- `GET /healthz` returns `{"status":"ok"}` and nothing else.

Remote devices (the later PWA) will authenticate with passkeys against the
same session machinery; that work is tracked in the implementation status.

## Cryptography and post-quantum posture

Policy: use post-quantum or hybrid cryptography wherever the platform and the
peer make it possible, and say plainly where they do not. No homegrown
primitives: only the Node/OpenSSL implementations and SQLCipher.

| Use                                                                 | Choice                                                                                               | Post-quantum status                                                                                                                                             |
| ------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Database, FTS index, WAL, blobs                                     | SQLCipher scheme, AES-256, 256-bit random key                                                        | Symmetric 256-bit: quantum-resistant (Grover leaves about 128-bit strength)                                                                                     |
| Secret wrapping, backup payloads                                    | AES-256-GCM, 256-bit keys, random 96-bit nonces                                                      | Quantum-resistant                                                                                                                                               |
| Hashing of tokens and integrity                                     | SHA-384 / SHA-512, HMAC-SHA-512                                                                      | Quantum-resistant at these sizes                                                                                                                                |
| Passphrase key derivation                                           | Argon2id                                                                                             | Symmetric; quantum-resistant with a strong passphrase                                                                                                           |
| Outbound TLS to providers                                           | TLS 1.2 minimum, TLS 1.3 preferred, key-exchange preference `X25519MLKEM768`, then `X25519`, `P-256` | **Hybrid PQ when the provider supports it** (TLS 1.3 only); classical fallback otherwise. The negotiated group is recorded per account and shown in diagnostics |
| Public-key encryption (backup recipients)                           | Hybrid: ML-KEM-768 + X25519, combined with HKDF-SHA-512                                              | Hybrid PQ                                                                                                                                                       |
| Signatures made by the project (update manifests, backup manifests) | Dual: Ed25519 **and** ML-DSA-65, both must verify                                                    | Hybrid PQ                                                                                                                                                       |
| Loopback HTTP between shell and server                              | Not encrypted: never leaves the machine                                                              | Not applicable                                                                                                                                                  |
| Apple code signing and notarization                                 | Apple's scheme                                                                                       | Not PQ: outside the project's control                                                                                                                           |
| WebAuthn passkeys, Web Push (later phases)                          | Platform algorithms                                                                                  | Not PQ today: outside the project's control                                                                                                                     |

Classical fallback for provider TLS is a compatibility necessity, not a
silent downgrade: the UI reports whether each account's connection is hybrid
post-quantum. Certificate and hostname verification is always on; there is no
option to accept invalid certificates and no plaintext fallback.

Keys are separated by purpose: database key, secret-store wrapping key and
session material are independent random values. Nothing is derived from, or
stored beside, the data it protects.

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
- The native bridge is reachable only from the main frame at the trusted
  origin and accepts three validated message types. Mail content cannot reach
  it or the authenticated API.

## Sync, mutations and delivery

- One sync worker per account, isolated from other accounts, with bounded
  queues, cancellation, jittered exponential backoff and `Retry-After`.
- Adapters stream `SyncBatch`es. The engine commits each batch **and its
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
