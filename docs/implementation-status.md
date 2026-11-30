# Implementation status

Public-safe record of what exists, the evidence for it, and what is next.
Statuses: `PASS` (evidence exists), `FAIL`, `NOT RUN`, `BLOCKED`.
A mocked or emulated check is never recorded as a live or hardware `PASS`.

## Current direction

The backend is being rewritten as a standalone Rust executable
(`offtray-server`: Axum, Tokio, Rustls with AWS-LC, SQLCipher) with a Tauri
desktop app. An earlier TypeScript backend and Swift shell reached a tested
first slice and are kept under `legacy/` only as porting reference.

## What exists

| Area                                          | State                                                          | Evidence                                                      |
| --------------------------------------------- | -------------------------------------------------------------- | ------------------------------------------------------------- |
| HTTP contract (`packages/contracts`)          | Defined, incl. setup, passkeys, pairing and host configuration | `pnpm --filter @offtray/contracts test`                       |
| Web UI (`apps/web`, `packages/ui`)            | Working against an in-memory fake API                          | unit, Playwright (Chromium + WebKit) and accessibility suites |
| Synthetic fixtures (`packages/testing`)       | Working                                                        | `pnpm --filter @offtray/testing test`                         |
| Protocol fakes (`packages/testing-protocols`) | IMAP and SMTP fakes working                                    | `pnpm --filter @offtray/testing-protocols test`               |
| Rust server and libraries (`crates/`)         | In progress                                                    |                                                               |
| Desktop app (`apps/desktop`)                  | In progress                                                    |                                                               |

## Phases

| #   | Phase                                                               | Status                                                         |
| --- | ------------------------------------------------------------------- | -------------------------------------------------------------- |
| 1   | Architecture and contracts                                          | Done for the Rust direction                                    |
| 2   | Rust foundations: contracts, storage, security, mail, mock provider | In progress                                                    |
| 3   | Engine, server, IMAP/SMTP and Gmail adapters                        | Not started                                                    |
| 4   | Desktop app, setup and bring-your-own-hosting onboarding            | In progress                                                    |
| 5   | Integration, packaging, footprint measurement                       | Not started                                                    |
| 6   | Security and reliability review                                     | Not started                                                    |
| 7   | Public release of the source                                        | Repository exists, private until the public-source gate passes |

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
