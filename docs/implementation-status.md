# Implementation status

Public-safe record of what exists, the evidence for it, and what is next.
Last updated 2026-12-01. Gate-by-gate evidence is in
[`acceptance-matrix.md`](acceptance-matrix.md). Statuses there:
`PASS` (evidence exists), `FAIL`, `NOT RUN`, `BLOCKED`. A mocked or emulated
check is never recorded as a live or hardware `PASS`.

## Current direction

The backend is a standalone Rust executable (`offtray-server`: Axum, Tokio,
Rustls with AWS-LC, SQLCipher) with a Tauri desktop app. An earlier
TypeScript backend and Swift shell reached a tested first slice and were used
as porting reference; they have been removed from the tree and remain in git
history.

## What exists

| Area                                                                                | State                                                                                                                  | Evidence                                                            |
| ----------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------- |
| HTTP contract (`packages/contracts`)                                                | Defined, incl. setup, passkeys, pairing and host configuration; OpenAPI exported                                       | `pnpm --filter @offtray/contracts openapi:check`; Rust mirror tests |
| Web UI (`apps/web`, `packages/ui`)                                                  | Working against an in-memory fake API; served by the real server                                                       | unit, Playwright (Chromium + WebKit) and accessibility suites       |
| Synthetic fixtures (`packages/testing`, `fixtures/`)                                | Working, reproducible                                                                                                  | `pnpm --filter @offtray/testing test`; `SHA256SUMS`                 |
| Protocol fakes (`packages/testing-protocols`)                                       | IMAP and SMTP fakes working                                                                                            | `pnpm --filter @offtray/testing-protocols test`                     |
| Storage (`offtray-storage`)                                                         | Implemented: SQLCipher, migrations (schema 3 with the engine's migration), FTS5, blob store, backup                    | `cargo test -p offtray-storage`; benchmark in its README            |
| Security (`offtray-security`)                                                       | Implemented: sessions, CSRF, guards, codes, recovery, passkeys, secret stores, crypto helpers                          | `cargo test -p offtray-security`                                    |
| Mail core (`offtray-mail`)                                                          | Implemented: MIME, sanitizer, threading, search parsing, compose, retry                                                | `cargo test -p offtray-mail`                                        |
| TLS policy (`offtray-tls`)                                                          | Implemented                                                                                                            | `cargo test -p offtray-tls`                                         |
| Mock provider (`offtray-provider-mock`)                                             | `fixture-tested`                                                                                                       | conformance suite                                                   |
| IMAP/SMTP adapter (`offtray-provider-imap`)                                         | `fixture-tested`; presets `implemented`; not live-tested                                                               | conformance suite against the protocol fakes                        |
| Gmail adapter (`offtray-provider-gmail`)                                            | `fixture-tested`; not live-tested; **not yet composed into `offtray-server`**                                          | conformance suite against `offtray-testkit-gmail`                   |
| Engine (`offtray-engine`)                                                           | Implemented: sync workers, outbox, send pipeline, snooze, bodies, events                                               | `cargo test -p offtray-engine`                                      |
| Server (`offtray-server`)                                                           | Implemented: CLI (`init`, `run`, `setup-code`, `doctor`, `backup`, `version`, `desktop-host`), HTTP API, embedded UI   | `cargo test -p offtray-server` incl. the real binary                |
| Desktop app (`apps/desktop`)                                                        | Implemented against a stub server; integration with the real server in progress; ad hoc signed development builds only | smoke test (stub); `apps/desktop/scripts/test-rust.sh`              |
| Real-server end-to-end suite                                                        | In progress                                                                                                            |                                                                     |
| Independent security review                                                         | In progress; report will be `docs/security/review-2026-12.md`                                                          |                                                                     |
| Linux                                                                               | Not built or tested                                                                                                    |                                                                     |
| PWA, public website, container image, Microsoft Graph, local AI, push notifications | Planned, not built                                                                                                     |                                                                     |

Latest recorded workspace run: `cargo test --workspace` on 2026-12-01,
1003 passed, 0 failed, 54 ignored.

## Measurements

Measured on an Apple M5 Pro, macOS 27, release builds, synthetic demo data,
2026-11-30 and 2026-12-01. Measurements on that machine, not guarantees.

| What                                                  | Result                                                                                  |
| ----------------------------------------------------- | --------------------------------------------------------------------------------------- |
| `offtray-server` binary, stripped, UI embedded        | about 19.8 MB                                                                           |
| Idle server, two demo accounts, one open event stream | 0.0 % CPU, 0 idle wakeups, about 12 MB memory footprint (about 26-29 MB RSS), 2 threads |
| Storage benchmark, 100 000 messages                   | inbox page about 0.15 ms p95; search 0.07-6.7 ms                                        |
| Desktop app bundle, before the real server is added   | about 12 MB                                                                             |

Method and raw numbers: `crates/offtray-server/README.md` (runtime and
footprint), `crates/offtray-storage/README.md` (benchmark),
`crates/offtray-engine/README.md` and `apps/desktop/README.md` (footprint).

## Phases

| #   | Phase                                                               | Status                                                                  |
| --- | ------------------------------------------------------------------- | ----------------------------------------------------------------------- |
| 1   | Architecture and contracts                                          | Done for the Rust direction                                             |
| 2   | Rust foundations: contracts, storage, security, mail, mock provider | Done                                                                    |
| 3   | Engine, server, IMAP/SMTP and Gmail adapters                        | Done against fakes; Gmail not yet composed into the server              |
| 4   | Desktop app, setup and bring-your-own-hosting onboarding            | In progress (desktop integration with the real server)                  |
| 5   | Integration, packaging, footprint measurement                       | In progress (real-server end-to-end suite; footprint measured on macOS) |
| 6   | Security and reliability review                                     | In progress (independent review)                                        |
| 7   | Public release of the source                                        | Repository exists, private until the public-source gate passes          |

## Decisions made by the owner

- Name: Offtray. No trademark clearance is implied.
- Stack: Rust + Axum + Tokio, Rustls + AWS-LC, Tauri, SQLite + SQLCipher,
  FTS5, AES-256-GCM attachments, Argon2id, X25519 + ML-KEM-768, hybrid ML-DSA,
  passkeys, OS keychain, Tailscale for remote access, React + TypeScript.
- The backend is one standalone executable with minimal dependencies and a
  low idle footprint.
- Post-quantum cryptography wherever possible.

## Decisions made without owner input

- License: Apache-2.0.
- Bundle identifier `app.offtray.Offtray` (placeholder until the owner
  confirms a domain).
- The GitHub repository is private until the public-source gate passes.

## Open prerequisites (owner)

- Apple Developer ID for signed, notarized public binaries. Until then only
  local development builds are produced and they are labelled as such.
- Dedicated test accounts for live provider verification.
