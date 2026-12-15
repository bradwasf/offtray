# Testing strategy

Tests are deterministic and need no network and no credentials. Time and
randomness are injected. Code under test is exercised against real
implementations (real encrypted storage, the mock provider, protocol fakes),
not mocked away.

## Test results

The [acceptance matrix](../acceptance-matrix.md) records the latest local
results, including the Homebrew upgrade and cross-platform restore.

### Historical baseline

All on 2026-12-01. "Mac" is the development Mac, reported by the project
lead; "CI" is GitHub Actions on the commit that introduced this table
revision (`macos-latest` and `ubuntu-latest` runners).

| Suite                                           | Command                                               | Result                                                                       |
| ----------------------------------------------- | ----------------------------------------------------- | ---------------------------------------------------------------------------- |
| Rust workspace                                  | `cargo test --workspace`                              | Mac and CI macOS: 1069 passed, 57 ignored; CI Linux: 1068 passed, 57 ignored |
| TypeScript unit tests                           | `pnpm test`                                           | 351 passed (Mac and CI Linux)                                                |
| Web UI against the fake API (Chromium + WebKit) | `make e2e` (`pnpm --filter @offtray/web test:e2e`)    | 159 passed, 1 skipped (Mac and CI Linux)                                     |
| Real server, end to end (Chromium + WebKit)     | `make e2e-server` (`pnpm --filter @offtray/e2e test`) | 88 passed (Mac and CI Linux)                                                 |
| Secret and personal-data audit                  | `bash scripts/secret-audit.sh`                        | no findings (Mac and CI Linux)                                               |
| Dependency policy, both Cargo workspaces        | `cargo deny check`                                    | ok (Mac and CI Linux)                                                        |

Ignored Rust tests include conformance cases that do not apply to an
adapter's capabilities (each reported with its reason) and opt-in
measurements such as the idle-footprint tests; the full breakdown was not
recorded. The Linux count is one lower because the Keychain test only exists
on macOS.

**Continuous integration.** CI and Security are defined for pull requests and
pushes to main. The first runs in December found issues in Mark unread and
IMAP push, tests sensitive to host speed, and a Linux-only lint. After a pause
the workflows have been restored, with a Homebrew install and smoke test and
website browser tests. Same-repository pull requests and manual runs also
test Compose on Linux arm64 and amd64 and the systemd unit on Ubuntu.
The Rust jobs check IMAP IDLE for 15 seconds. For the full three-minute
measurement, run `cargo test -p offtray-provider-imap --test idle_footprint -- --ignored --nocapture`.

## Layers

| Layer                            | What                                                                                                                                                                                                                                                                                                                | Where                                                                                                  |
| -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| Unit and integration (Rust)      | Each crate against real dependencies: encrypted files in temp directories, real TLS handshakes with run-time certificates, real processes                                                                                                                                                                           | `crates/*/tests`, `crates/*/src` unit tests                                                            |
| Contract                         | The Rust mirror against the TypeScript source of truth; every real server response against `openapi.json`                                                                                                                                                                                                           | `crates/offtray-contracts/tests`, `crates/offtray-server/tests/contract.rs`, `packages/contracts/test` |
| Adapter conformance              | 41 shared cases on fresh accounts per case                                                                                                                                                                                                                                                                          | `crates/offtray-testkit` (suite); `tests/conformance.rs` in each provider crate                        |
| Protocol fakes                   | IMAP server, SMTP sink, Gmail API and OAuth fakes with fault injection                                                                                                                                                                                                                                              | `packages/testing-protocols`, `crates/offtray-testkit-protocols`, `crates/offtray-testkit-gmail`       |
| Engine                           | Sync, actions, send, bodies, threading and accounts on real storage and the mock provider, virtual time                                                                                                                                                                                                             | `crates/offtray-engine/tests`                                                                          |
| Server process tests             | Real binary: `desktop-host` protocol, headless `init` + `run`, `setup-code`, `doctor`, `backup`, SIGTERM, a demo-mode smoke with the real engine; Gmail end to end with the real engine against the fake Gmail API                                                                                                  | `crates/offtray-server/tests/process.rs`, `tests/gmail.rs`                                             |
| Real-server end to end (browser) | The real `offtray-server` binary with its embedded UI in Chromium and WebKit: first run, inbox, reader, triage, compose (incl. "delivery uncertain"), settings and devices, live updates and search, hostile HTML and accessibility; every JSON response validated against the contract; nothing leaves the machine | `tests/e2e` ([README](../../tests/e2e/README.md))                                                      |
| Web UI                           | Vitest unit tests; Playwright in Chromium and WebKit against the fake API, including accessibility and mail isolation                                                                                                                                                                                               | `apps/web/test`, `apps/web/e2e`                                                                        |
| Desktop                          | Policy unit tests; the built, sandboxed app's `--smoke-test` with the real server and UI (46 checks), a stub profile for the policy matrix, client mode against a real headless server, a normal-mode launch check                                                                                                  | `apps/desktop/scripts/`, `apps/desktop/README.md` (smoke test)                                         |
| Fixtures                         | Determinism, staleness, reserved domains only                                                                                                                                                                                                                                                                       | `packages/testing/test`, `crates/offtray-testkit/tests/fixtures.rs`                                    |

## Security tests

- **Request guards**: `crates/offtray-server/tests/security_matrix.rs` sends
  every route anonymous, expired, idle and revoked sessions; missing, wrong,
  foreign and repeated session tokens (the cookie alone is refused on every
  session route, reads and the event stream included); hostile `Origin` and 17 hostile `Host`
  forms; forged forwarded headers; CORS preflights; oversized bodies; wrong
  content types; foreign ids; rate limits.
- **Authentication flows**: `tests/auth_flows.rs` (setup, pairing, recovery,
  bootstrap, fixation, revocation, re-authentication, passkeys with a software
  authenticator on a simulated HTTPS origin); `crates/offtray-security/tests`.
- **Review fixes**: wrong guesses never burning a code, the recent sign-in
  rule for pairing and passkey registration and pairing never renewing it
  (`tests/auth_flows.rs`); idle and slow anonymous connections never locking
  out new clients (`tests/http_rules.rs`); a trusted proxy keying rate limits
  by the forwarded client while an untrusted one cannot
  (`tests/security_matrix.rs`); the attribute flood of F-04 bounded in every
  build (`crates/offtray-mail`).
- **Sanitizer**: 167 corpus samples and 18 hostile messages checked by an
  independent oracle, 47 extra vectors, 3,000 seeded fuzz mutations
  (`crates/offtray-mail/tests`). The web UI's `e2e/isolation.spec.ts` serves a
  hostile corpus **unsanitized** to prove the frame sandbox and CSP hold on
  their own.
- **Encryption at rest**: canary strings searched in every file of the data
  directory, WAL and backups (`crates/offtray-storage/tests`).
- **Logs**: canaries (secrets, codes, cookies, addresses, subjects, filenames)
  never reach logs at the most verbose level (`tests/logs.rs` in the server
  and both adapters).
- **TLS**: hybrid group negotiated; classical fallback reported; expired,
  wrong-name, untrusted, self-signed and old-protocol peers refused before any
  credential is sent (`crates/offtray-tls`, both adapters).
- **SSRF**: endpoint policy matrix (`crates/offtray-provider-imap/tests/policy.rs`).
- **Cryptography**: tamper tests on every byte and component, known-answer
  tests where AWS-LC allows them, ML-DSA cross-checked against RustCrypto.

## Real-server end-to-end status

The real-server browser suite (`tests/e2e`) runs the real binary in demo
mode: a fresh temporary installation per test (`init --key-files --demo`,
never the Keychain), the setup code read from `setup-code.txt`, a free
loopback port, every off-machine request recorded and aborted. It exercises
the real engine against the **mock** provider; Gmail is not part of it.

There is **no** test against live providers. Live-provider tests need
dedicated test accounts and are blocked on that owner prerequisite. Track it
in [`../implementation-status.md`](../implementation-status.md).

## Writing tests

- Synthetic data only; reserved domains (`example.com`, `*.test`,
  `*.invalid`). Never real mail, addresses, hostnames or logs with content.
- No network, no credentials, no wall clock: inject `Clock` and randomness.
- Do not mock the code under test; drive it through the mock provider or the
  fakes.
- New adapters run the conformance suite. Inapplicable cases must be ignored
  with a reason, not deleted.
- A mocked or emulated check is never recorded as a live or hardware pass.
