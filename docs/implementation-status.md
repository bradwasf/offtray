# Implementation status

Public-safe record of what exists, the evidence for it, and what is next.
Last updated 2026-12-01 (`main` at `da10375`). Gate-by-gate evidence is in
[`acceptance-matrix.md`](acceptance-matrix.md). Statuses there: `PASS`
(evidence exists), `FAIL`, `NOT RUN`, `BLOCKED`. A mocked or emulated check is
never recorded as a live or hardware `PASS`.

## Current direction

The backend is a standalone Rust executable (`offtray-server`: Axum, Tokio,
Rustls with AWS-LC, SQLCipher) with a Tauri desktop app. An earlier
TypeScript backend and Swift shell reached a tested first slice and were used
as porting reference; they have been removed from the tree and remain in git
history.

## What exists

| Area                                                                                | State                                                                                                                                                                                                                                                       | Evidence                                                                                    |
| ----------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| HTTP contract (`packages/contracts`)                                                | Defined, incl. setup, passkeys, pairing, host configuration and outbox decisions; OpenAPI exported                                                                                                                                                          | `make contracts`; Rust mirror tests                                                         |
| Web UI (`apps/web`, `packages/ui`)                                                  | Served by the real server; sends the session token on every request                                                                                                                                                                                         | fake-API Playwright suite, real-server suite (`tests/e2e`)                                  |
| Synthetic fixtures (`packages/testing`, `fixtures/`)                                | Working, reproducible                                                                                                                                                                                                                                       | `pnpm --filter @offtray/testing test`; `SHA256SUMS`                                         |
| Protocol fakes (`packages/testing-protocols`)                                       | IMAP and SMTP fakes working                                                                                                                                                                                                                                 | `pnpm --filter @offtray/testing-protocols test`                                             |
| Storage (`offtray-storage`)                                                         | Implemented: SQLCipher, migrations (schema version 4), FTS5, blob store, backup with an authenticated manifest                                                                                                                                              | `cargo test -p offtray-storage`; benchmark in its README                                    |
| Security (`offtray-security`)                                                       | Implemented, incl. the review fixes (session token, recent sign-in inheritance, no code burning, trusted proxies)                                                                                                                                           | `cargo test -p offtray-security`                                                            |
| Release signing (`offtray-release-sign`)                                            | Implemented: manifests signed with Ed25519 and ML-DSA-65, verify command; release workflow job signs only with a configured key, never run; no project key yet                                                                                              | `cargo test -p offtray-release-sign`                                                        |
| Mail core (`offtray-mail`)                                                          | Implemented, incl. per-tag attribute caps and a sanitizer time budget                                                                                                                                                                                       | `cargo test -p offtray-mail`                                                                |
| TLS policy (`offtray-tls`)                                                          | Implemented                                                                                                                                                                                                                                                 | `cargo test -p offtray-tls`                                                                 |
| Mock provider (`offtray-provider-mock`)                                             | `fixture-tested`                                                                                                                                                                                                                                            | conformance suite                                                                           |
| IMAP/SMTP adapter (`offtray-provider-imap`)                                         | `fixture-tested`; presets `implemented`; separate SMTP user name; iCloud user-name forms; not live-tested                                                                                                                                                   | conformance suite against the protocol fakes                                                |
| Gmail adapter (`offtray-provider-gmail`)                                            | `fixture-tested`; composed into the server (default-on `gmail` feature); not live-tested                                                                                                                                                                    | conformance suite; `crates/offtray-server/tests/gmail.rs`                                   |
| Engine (`offtray-engine`)                                                           | Implemented: sync workers, outbox with owner decisions, send pipeline, snooze, bodies, events                                                                                                                                                               | `cargo test -p offtray-engine`                                                              |
| Server (`offtray-server`)                                                           | Implemented: CLI (`init`, `run`, `setup-code`, `doctor [--backup]`, `backup [--recipient]`, `restore`, `healthcheck`, `backup-key`, `version`, `desktop-host`), scheduled backups, HTTP API, embedded UI                                                    | `cargo test -p offtray-server` incl. the real binary                                        |
| Provider drafts (ADR 0023)                                                          | `fixture-tested`: two-way sync with the mock, the IMAP fakes (UIDPLUS required; without it drafts stay local) and the Gmail fake; composer statuses; not live-tested                                                                                        | engine `tests/drafts.rs`; adapter tests; `compose.spec.ts`                                  |
| Real-server end-to-end suite (`tests/e2e`)                                          | Implemented: the real binary in Chromium and WebKit                                                                                                                                                                                                         | 86 passed (lead, 2026-12-01)                                                                |
| Desktop app (`apps/desktop`)                                                        | Real server bundled; App Sandbox on; host and client mode; ad hoc signed development builds only                                                                                                                                                            | smoke test with the real server; client-mode test                                           |
| Build entry points                                                                  | `Makefile` (`make setup`, `server`, `demo`, `check`, `desktop`, `desktop-dev`, `audit`, `notices`, `links`); release builds remap and verify build paths                                                                                                    | `make server`                                                                               |
| CI                                                                                  | GitHub Actions workflows for Rust on macOS and Linux, TypeScript, both browser suites, desktop, contract, secret audit, dependency policy, CodeQL; turned off on GitHub during development (local `make check` instead). The release workflow has never run |
| Independent security review                                                         | Done at `0e3a44c` (0 Critical, 0 High, 4 Medium, 5 Low); fixed; two verification passes by the reviewer (`bdfbe5e`, `07b6ce9`) found one more Medium and two Low issues, also fixed; nothing at Medium or above open at the last verified commit            | [`security/review-2026-12.md`](security/review-2026-12.md)                                  |
| Linux                                                                               | Builds and passes the test suite and both browser suites in CI (`ubuntu-latest`, x86-64); not yet run as a service by a person; no packages                                                                                                                 |
| Public website (`apps/website`)                                                     | Built and tested locally from the repository's own records (providers, changelog, docs index); strict CSP, no third-party requests; Pages workflow written, **not deployed** (GitHub Pages not enabled)                                                     | [`development/website.md`](development/website.md)                                          |
| Container image (`Dockerfile`, `deploy/container/`)                                 | Implemented: distroless, UID 65532, no shell, `healthcheck`; hardened Compose example; smoke-test script; GHCR release jobs (amd64/arm64, SBOM, provenance). **Never built or run** (no container runtime available); no image published                    | static: `tests/deploy_hardening.rs`; smoke test not run                                     |
| systemd unit (`deploy/systemd/offtray.service`)                                     | Implemented: dedicated user, `ProtectSystem=strict` and further sandboxing, keys from a root-only directory via `LoadCredential=`, restart backoff, low CPU and I/O priority. **Not yet run on a host**                                                     | static: `tests/deploy_hardening.rs`                                                         |
| Local AI (`offtray-ai`): optional, off by default, through a loopback Ollama server | Implemented: settings, reader and composer tools; tested against a fake Ollama and the prompt-injection fixtures; not checked against a real Ollama                                                                                                         | [`features/local-ai.md`](features/local-ai.md)                                              |
| Installable web app (PWA), plus the phone, foldable and tablet layouts (`apps/web`) | Implemented: manifest, service worker (app shell only, never `/api`), offline shell, update prompt, push notices without content, 1/2/3-pane layouts by width, swipe, safe areas; not run on a real iPhone or iPad                                          | `docs/getting-started/pwa.md`; both browser suites                                          |
| Web Push notifications (`crates/offtray-push`, server, Settings › Notifications UI) | Implemented; tested against a local fake push service and a fake browser push API; delivery to real devices `NOT RUN` (needs the PWA service worker)                                                                                                        | `docs/features/notifications.md`                                                            |
| Microsoft Graph adapter (`offtray-provider-graph`)                                  | `fixture-tested`; composed into the server (default-on `graph` feature); add-account form in the web UI; not live-tested                                                                                                                                    | conformance suite; `crates/offtray-server/tests/graph.rs`; `apps/web/e2e/microsoft.spec.ts` |

Latest recorded runs (2026-12-01, on top of `e8306aa`, by the lead, locally
since CI is off): `make check` (`cargo test --workspace` 1069 passed, 0
failed, 57 ignored; clippy, fmt, `cargo deny check` ok; TypeScript typecheck,
lint, format and 351 unit tests passed); `make check-desktop` passed;
real-server browser suite 88 passed; secret audit no findings; `make demo` and
`make desktop-dev` start.

## Measurements

Measured on an Apple M5 Pro, macOS 27, release builds, synthetic demo data,
2026-11-30 and 2026-12-01. Measurements on that machine, not guarantees.

| What                                                  | Result                                                                                         |
| ----------------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `offtray-server` binary, stripped, UI embedded        | about 20 MB (19.8 MB at first; 20,859,216 bytes for the `make server` build of 2026-11-30)     |
| Idle server, two demo accounts, one open event stream | 0.0 % CPU, 0 idle wakeups, about 12 MB memory footprint (about 26-29 MB RSS), 2 threads        |
| Storage benchmark, 100 000 messages                   | inbox page about 0.15 ms p95; search 0.07-6.7 ms                                               |
| Desktop app with the real server: `Offtray.app` / DMG | 31 MB / 15 MB                                                                                  |
| Desktop app idle, window hidden, after 300 s          | app about 27 MB footprint, server about 13 MB, WebKit page process about 98 MB; 0.0 % CPU each |

Method and raw numbers: `crates/offtray-server/README.md` (runtime and
footprint), `crates/offtray-storage/README.md` (benchmark),
`crates/offtray-engine/README.md` and `apps/desktop/README.md` (footprint).

## Phases

| #   | Phase                                                               | Status                                                                                                                                  |
| --- | ------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | Architecture and contracts                                          | Done                                                                                                                                    |
| 2   | Rust foundations: contracts, storage, security, mail, mock provider | Done                                                                                                                                    |
| 3   | Engine, server, IMAP/SMTP and Gmail adapters                        | Done against fakes; live-provider tests open                                                                                            |
| 4   | Desktop app, setup and bring-your-own-hosting onboarding            | Done as local development builds; signed builds blocked on a Developer ID                                                               |
| 5   | Integration, packaging, footprint measurement                       | Done on macOS (real-server suite, desktop with the real server, footprint)                                                              |
| 6   | Security and reliability review                                     | Review done; fixes verified by the reviewer in two passes; one later Low fix not re-verified                                            |
| 7   | Public release of the source                                        | Public since 2026-12-01, after the secret and personal-data audit, the license review and the documentation pass; CI has run since then |

Still open: live-provider tests, running on Linux outside CI, signed
binaries, the PWA and push notifications on real iPhones and iPads, deploying
the public website, and live checks of every provider and of local AI against
a real Ollama.

## Decisions made by the owner

- Name: Offtray. No trademark clearance is implied.
- Stack: Rust + Axum + Tokio, Rustls + AWS-LC, Tauri, SQLite + SQLCipher,
  FTS5, AES-256-GCM attachments, Argon2id, X25519 + ML-KEM-768, hybrid ML-DSA,
  passkeys, OS keychain, Tailscale for remote access, React + TypeScript.
- The backend is one standalone executable with minimal dependencies and a
  low idle footprint.
- Post-quantum cryptography wherever possible.
- The source is public (2026-12-01), with CI on GitHub Actions.

## Decisions made without owner input

- License: Apache-2.0.
- Bundle identifier `app.offtray.Offtray` (placeholder until the owner
  confirms a domain).

## Open prerequisites (owner)

- Apple Developer ID for signed, notarized public binaries. Until then only
  local development builds are produced and they are labelled as such.
- Dedicated test accounts for live provider verification.
