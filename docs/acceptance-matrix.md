# Acceptance matrix

Release gates for the first public release of the source, and their state on
2026-12-01. Statuses:

- `PASS`: the evidence exists in the repository and a recorded run passed.
- `FAIL`: a recorded run failed.
- `NOT RUN`: the check exists or is defined but has not been run for this
  state of the tree (or the thing it checks is not built).
- `BLOCKED`: cannot run until a prerequisite is met (named in the row).

A mocked or emulated check is never recorded as a live or hardware `PASS`.
Environment "M5/macOS 27" means an Apple M5 Pro running macOS 27, the only
machine anything has been run on.

## Build and code quality

| Gate                       | Criterion                                                                                     | Status    | Evidence                                                                           | Environment |
| -------------------------- | --------------------------------------------------------------------------------------------- | --------- | ---------------------------------------------------------------------------------- | ----------- |
| Rust formatting            | `cargo fmt --all --check` clean                                                               | `PASS`    | command, run 2026-11-30 by the documentation lead (exit 0)                         | M5/macOS 27 |
| Rust lints                 | `cargo clippy --workspace --all-targets -- -D warnings`                                       | `NOT RUN` | command in `AGENTS.md`; no recorded run                                            |             |
| Rust tests                 | `cargo test --workspace`: 0 failures                                                          | `PASS`    | 1003 passed, 0 failed, 54 ignored on 2026-12-01 (reported by the lead)             | M5/macOS 27 |
| TypeScript checks          | `pnpm typecheck && pnpm lint && pnpm format:check`                                            | `NOT RUN` | commands in `AGENTS.md`; no recorded run                                           |             |
| TypeScript tests           | `pnpm test`                                                                                   | `NOT RUN` | suites in `packages/*/test`, `apps/web/test`; no recorded run                      |             |
| Web end-to-end             | Playwright in Chromium and WebKit (`apps/web/e2e`, incl. `isolation.spec.ts`, `a11y.spec.ts`) | `NOT RUN` | `pnpm --filter @offtray/web test:e2e`; no recorded run                             |             |
| Contract drift             | `openapi.json` and `examples.json` match the Zod source                                       | `PASS`    | `corepack pnpm --filter @offtray/contracts openapi:check`, run 2026-11-30 (exit 0) | M5/macOS 27 |
| Rust mirror of contract    | golden, schema, negative and route tests                                                      | `PASS`    | `crates/offtray-contracts/tests`, part of the workspace run                        | M5/macOS 27 |
| Fixtures reproducible      | `SHA256SUMS` matches the packs                                                                | `PASS`    | `shasum -a 256 -c SHA256SUMS` in `fixtures/`, run 2026-11-30 (5 OK)                | M5/macOS 27 |
| Dependency policy          | `cargo deny check` clean                                                                      | `NOT RUN` | `deny.toml`; `cargo-deny` not installed on the machine used                        |             |
| Secret audit, working tree | `bash scripts/secret-audit.sh --no-history` exits 0                                           | `PASS`    | run 2026-11-30: 789 files, gitleaks ok, no findings                                | M5/macOS 27 |
| Secret audit, git history  | `bash scripts/secret-audit.sh` (all refs) exits 0                                             | `NOT RUN` | no recorded run of the history scan                                                |             |
| Documentation links        | `node scripts/check-links.mjs` exits 0                                                        | `PASS`    | run 2026-11-30 after this documentation pass                                       | M5/macOS 27 |
| Third-party notices        | `THIRD_PARTY_NOTICES.md` exists (referenced by `NOTICE`)                                      | `FAIL`    | file is missing                                                                    |             |
| CI                         | Checks run automatically on every change                                                      | `NOT RUN` | no CI workflows in the repository (`.github/` holds only a gitleaks config)        |             |

## Security

| Gate                              | Criterion                                                                                           | Status    | Evidence                                                                        | Environment |
| --------------------------------- | --------------------------------------------------------------------------------------------------- | --------- | ------------------------------------------------------------------------------- | ----------- |
| Request guards                    | Every route refuses bad sessions, CSRF, Origin, Host, forwarded headers, CORS                       | `PASS`    | `crates/offtray-server/tests/security_matrix.rs` (workspace run)                | M5/macOS 27 |
| Auth flows                        | Setup, pairing, recovery, bootstrap, fixation, re-authentication, passkeys (software authenticator) | `PASS`    | `crates/offtray-server/tests/auth_flows.rs`, `crates/offtray-security/tests`    | M5/macOS 27 |
| Sanitizer                         | Corpus, hostile messages, extra vectors, fuzz                                                       | `PASS`    | `crates/offtray-mail/tests` (workspace run)                                     | M5/macOS 27 |
| Reader frame isolation            | Hostile corpus served unsanitized makes zero sentinel requests in Chromium and WebKit               | `NOT RUN` | `apps/web/e2e/isolation.spec.ts`; no recorded run                               |             |
| Encryption at rest                | Canaries absent from every file incl. WAL and backups                                               | `PASS`    | `crates/offtray-storage/tests` (workspace run)                                  | M5/macOS 27 |
| No secrets in logs                | Canary tests at the most verbose level                                                              | `PASS`    | `tests/logs.rs` in server, IMAP and Gmail crates (workspace run)                | M5/macOS 27 |
| TLS policy                        | Hybrid negotiated; bad certificates and old protocols refused                                       | `PASS`    | `crates/offtray-tls/tests`, adapter `connect`/`transport` tests (workspace run) | M5/macOS 27 |
| Passkeys with real authenticators | Registration and sign-in in real browsers on an HTTPS origin                                        | `NOT RUN` | only a software authenticator and a CDP virtual authenticator have been used    |             |
| Passkeys in the desktop webview   | Works or is documented as not working                                                               | `NOT RUN` | documented as untested and not expected to work for self-hosted domains         |             |
| Independent security review       | Report published, findings resolved or accepted                                                     | `NOT RUN` | in progress; report will be `docs/security/review-2026-12.md`                   |             |

## Providers

| Gate                                               | Criterion                                       | Status    | Evidence                                                                        | Environment |
| -------------------------------------------------- | ----------------------------------------------- | --------- | ------------------------------------------------------------------------------- | ----------- |
| IMAP/SMTP conformance (fakes)                      | 41-case suite, full and minimal server profiles | `PASS`    | `crates/offtray-provider-imap/tests/conformance.rs` (workspace run)             | M5/macOS 27 |
| Gmail conformance (fake)                           | Shared suite against `offtray-testkit-gmail`    | `PASS`    | `crates/offtray-provider-gmail/tests/conformance.rs` (workspace run)            | M5/macOS 27 |
| Gmail available in the server                      | Gmail factory composed into `offtray-server`    | `FAIL`    | `crates/offtray-server/src/engine.rs` composes mock and IMAP only               |             |
| Live: iCloud, Fastmail, Yahoo, Zoho, GMX, mail.com | Sync, actions and send against the real service | `BLOCKED` | needs dedicated test accounts (owner prerequisite)                              |             |
| Live: Gmail                                        | OAuth, sync, actions and send against Google    | `BLOCKED` | needs a test account and OAuth client, and the adapter composed into the server |             |
| Real-server end-to-end suite                       | Real binary against real protocol servers       | `NOT RUN` | being built (integration work in progress)                                      |             |

## Platforms and distribution

| Gate                                         | Criterion                                                                  | Status    | Evidence                                                                                                                                                  | Environment                     |
| -------------------------------------------- | -------------------------------------------------------------------------- | --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------- |
| macOS server build                           | Release binary with the UI embedded                                        | `PASS`    | binary of 19.8 MB built and run (`offtray-server version`, `init`, `run`, `doctor`, `backup`, `setup-code` exercised 2026-11-30 in a temporary directory) | M5/macOS 27                     |
| Server process tests                         | Real binary: desktop-host, headless, doctor, backup, demo smoke            | `PASS`    | `crates/offtray-server/tests/process.rs` (workspace run)                                                                                                  | M5/macOS 27                     |
| Idle footprint recorded                      | Idle CPU, wakeups, memory measured and published                           | `PASS`    | 0.0 % CPU, 0 idle wakeups, about 12 MB footprint, 2 threads; `crates/offtray-server/README.md`                                                            | M5/macOS 27, release, demo data |
| Storage benchmark recorded                   | 100k-message benchmark published                                           | `PASS`    | `crates/offtray-storage/README.md` (inbox p95 about 0.15 ms)                                                                                              | M5/macOS 27, release            |
| Desktop smoke test (stub)                    | `--smoke-test` passes on the built app                                     | `NOT RUN` | `apps/desktop/README.md` records an earlier passing run with the stub server; not re-run for this tree                                                    |                                 |
| Desktop with real server                     | Host mode with the real `offtray-server`                                   | `NOT RUN` | integration in progress                                                                                                                                   |                                 |
| Signed, notarized desktop app                | Developer ID signature, notarization, `spctl` accepts                      | `BLOCKED` | no Apple Developer ID (owner prerequisite)                                                                                                                |                                 |
| Linux build and tests                        | Workspace builds and tests pass on Linux                                   | `NOT RUN` | no Linux toolchain or host used                                                                                                                           |                                 |
| Real hardware other than the development Mac | Footprint and behaviour on an always-on host (Mac mini, NAS, Linux server) | `NOT RUN` | none                                                                                                                                                      |                                 |
| Container image                              | Image builds and runs                                                      | `NOT RUN` | not built (planned)                                                                                                                                       |                                 |
| Public website                               | Website exists and links releases                                          | `NOT RUN` | not built (planned); `project.config.json` `websiteUrl` is empty                                                                                          |                                 |
| Public source                                | Repository public                                                          | `BLOCKED` | private until the gates above that the owner designates pass                                                                                              |                                 |
