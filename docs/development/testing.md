# Testing strategy

Tests are deterministic and need no network and no credentials. Time and
randomness are injected. Code under test is exercised against real
implementations (real encrypted storage, the mock provider, protocol fakes),
not mocked away.

Latest recorded run: `cargo test --workspace` on 2026-12-01: 1003 passed,
0 failed, 54 ignored (reported by the project lead). Ignored tests include
conformance cases that do not apply to an adapter's capabilities (each
reported with its reason) and opt-in measurements such as the IMAP idle
footprint test; the full breakdown was not recorded. See the
[acceptance matrix](../acceptance-matrix.md) for what has and has not been run.

## Layers

| Layer                          | What                                                                                                                                             | Where                                                                                                  |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------ |
| Unit and integration (Rust)    | Each crate against real dependencies: encrypted files in temp directories, real TLS handshakes with run-time certificates, real processes        | `crates/*/tests`, `crates/*/src` unit tests                                                            |
| Contract                       | The Rust mirror against the TypeScript source of truth; every real server response against `openapi.json`                                        | `crates/offtray-contracts/tests`, `crates/offtray-server/tests/contract.rs`, `packages/contracts/test` |
| Adapter conformance            | 41 shared cases on fresh accounts per case                                                                                                       | `crates/offtray-testkit` (suite); `tests/conformance.rs` in each provider crate                        |
| Protocol fakes                 | IMAP server, SMTP sink, Gmail API and OAuth fakes with fault injection                                                                           | `packages/testing-protocols`, `crates/offtray-testkit-protocols`, `crates/offtray-testkit-gmail`       |
| Engine                         | Sync, actions, send, bodies, threading and accounts on real storage and the mock provider, virtual time                                          | `crates/offtray-engine/tests`                                                                          |
| Server end to end (in process) | Real binary: `desktop-host` protocol, headless `init` + `run`, `setup-code`, `doctor`, `backup`, SIGTERM, a demo-mode smoke with the real engine | `crates/offtray-server/tests/process.rs`                                                               |
| Web UI                         | Vitest unit tests; Playwright in Chromium and WebKit against the fake API, including accessibility and mail isolation                            | `apps/web/test`, `apps/web/e2e`                                                                        |
| Desktop                        | Policy unit tests; the built app's `--smoke-test` (against the stub server)                                                                      | `apps/desktop/scripts/test-rust.sh`, `apps/desktop/README.md` (smoke test)                             |
| Fixtures                       | Determinism, staleness, reserved domains only                                                                                                    | `packages/testing/test`, `crates/offtray-testkit/tests/fixtures.rs`                                    |

## Security tests

- **Request guards**: `crates/offtray-server/tests/security_matrix.rs` sends
  every route anonymous, expired, idle and revoked sessions; missing, wrong,
  foreign and repeated CSRF tokens; hostile `Origin` and 17 hostile `Host`
  forms; forged forwarded headers; CORS preflights; oversized bodies; wrong
  content types; foreign ids; rate limits.
- **Authentication flows**: `tests/auth_flows.rs` (setup, pairing, recovery,
  bootstrap, fixation, revocation, re-authentication, passkeys with a software
  authenticator on a simulated HTTPS origin); `crates/offtray-security/tests`.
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

There is **no** test against live providers. An end-to-end suite that runs
the real server against real protocol servers is being built (integration
work in progress); live-provider tests need dedicated test accounts and are
blocked on that owner prerequisite. Track both in
[`../implementation-status.md`](../implementation-status.md).

## Writing tests

- Synthetic data only; reserved domains (`example.com`, `*.test`,
  `*.invalid`). Never real mail, addresses, hostnames or logs with content.
- No network, no credentials, no wall clock: inject `Clock` and randomness.
- Do not mock the code under test; drive it through the mock provider or the
  fakes.
- New adapters run the conformance suite. Inapplicable cases must be ignored
  with a reason, not deleted.
- A mocked or emulated check is never recorded as a live or hardware pass.
