# Contributing to Offtray

Thank you for helping. Offtray handles people's private mail, so the bar for
correctness and security is high and the rules below are strict. Small,
focused changes with tests are the easiest to review.

By participating you agree to follow the [code of conduct](CODE_OF_CONDUCT.md).
Security vulnerabilities go through [`SECURITY.md`](SECURITY.md), never through
public issues or pull requests.

## Before you start

- Read [`AGENTS.md`](AGENTS.md): the coding rules and hard rules for every
  contributor, human or agent.
- Read [`docs/architecture/ARCHITECTURE.md`](docs/architecture/ARCHITECTURE.md).
  Its security invariants are binding: a change that violates one needs a new
  [decision record](docs/architecture/adr/README.md) and a security review,
  not just a passing build.
- For anything larger than a bug fix, open an issue first and describe the
  change, so nobody spends time on something that cannot be merged.

## Prerequisites

macOS on Apple Silicon (Linux is untested), Rust through rustup (the toolchain
is pinned in `rust-toolchain.toml`), Node.js 24 with Corepack, and the Xcode
command line tools. Details: [`docs/development/README.md`](docs/development/README.md).

## Workflow

1. Fork the repository and create a branch from `main` with a descriptive
   name (for example `fix-setup-code-hint`).
2. Make the change, with tests.
3. Run the checks below.
4. Open a pull request against `main`. Describe what changed, why, how you
   tested it, and anything you could not verify. Link the issue.
5. Expect review comments; push follow-up commits to the same branch.

## Commands

```sh
make setup          # once: pinned pnpm and JavaScript dependencies
make check          # everything CI checks: Rust fmt, clippy, tests, cargo-deny; TypeScript typecheck, lint, format, tests
make e2e            # web UI in Chromium and WebKit against the fake API
make links          # relative links in all Markdown files
make audit          # secret and personal-data audit, cargo-deny, pnpm audit
make notices        # regenerate THIRD_PARTY_NOTICES.md after dependency changes
```

The end-to-end suite against the real server binary is
`make e2e-server` (`corepack pnpm --filter @offtray/e2e test`); desktop changes also need
`make check-desktop`. For one crate or package, use the commands underneath
(`cargo test -p offtray-<crate>`, `pnpm --filter @offtray/<pkg> test`); see
[`docs/development/README.md`](docs/development/README.md).

Run the checks locally and list the results in your pull request. The CI
and Security workflows also cover pull requests when Actions is enabled.
Same-repository pull requests and manual CI runs also exercise Linux containers and systemd.

## Conventions

Rust and TypeScript conventions are in [`AGENTS.md`](AGENTS.md). In short:

- Rust stable, edition 2024, workspace lints; no `unsafe`; no `unwrap`,
  `panic!`, `todo!`, `dbg!` or printing in library code; typed errors; never
  block the async runtime; bound SQL parameters only; TLS only through
  `offtray-tls`.
- TypeScript strict ESM, no `any`, no `@ts-ignore`.
- `packages/contracts` is the source of truth for the HTTP API; changing it
  follows [`docs/development/contracts.md`](docs/development/contracts.md).
- No new cryptographic primitives; use `offtray-security`'s helpers.
- Few, mature, permissively licensed dependencies. Check maintenance and
  license before adding one; `deny.toml` is the policy. A new license
  exception needs a reason in `deny.toml` and an ADR.
- Every crate has a README describing its purpose and public API. Update it
  with the code.

## Tests are required

- Every behaviour change comes with tests; every bug fix with a test that
  failed before the fix.
- Tests are deterministic, need no network and no credentials, and inject
  time and randomness.
- Do not mock the code under test: use the mock provider, the protocol fakes
  and real encrypted storage. See [`docs/development/testing.md`](docs/development/testing.md).
- Never record a mocked or emulated check as a live or hardware result.

## Fixtures and data: synthetic only

- **Never** commit real mail, real addresses, credentials, tokens, logs with
  content, screenshots of real mailboxes, or hostnames, IP addresses or paths
  of real private infrastructure. This applies to code, tests, fixtures,
  snapshots, issues and pull request descriptions.
- Use reserved domains: `example.com`, `example.org`, `example.net`, names
  under `.example`, `.test`, `.invalid`, `.localhost`.
- Fixture packs in `fixtures/` are generated: change the generator in
  `packages/testing`, run `corepack pnpm --filter @offtray/testing fixtures:export`,
  and commit the regenerated files. Never edit them by hand.
- Bug reports about mail parsing or rendering: reproduce with a synthetic
  message, not a forwarded real one.

## Commit messages

Follow the existing history: a short, imperative, sentence-case summary line
(for example "Add the Gmail API adapter with bring-your-own-client OAuth"),
a blank line, then a body that explains why when it is not obvious. One
logical change per commit where practical.

## Adding a provider

Presets and adapters have their own guide:
[`docs/providers/adding-a-provider.md`](docs/providers/adding-a-provider.md).
Status is earned: `implemented`, then `fixture-tested` after the conformance
suite passes, and `live-tested` only after a run against the real service.

## Accessibility and design

- The UI targets WCAG 2.2 AA. Token contrast is tested
  (`packages/ui/test/contrast.test.ts`); keep it passing for every theme and
  accent.
- Use the semantic tokens and primitives from `packages/ui`; no raw colours,
  no remote fonts, no runtime requests to third parties.
- Every action is reachable by keyboard and has an accessible name; the
  command registry (`apps/web/src/features/commands`) serves shortcuts, menus
  and the palette.
- Mail HTML is only ever rendered in the sandboxed reader frame.
- Screenshots in documentation use demo mode only.

## Review expectations

- Reviewers check correctness, the security invariants, tests, documentation
  and footprint (no busy loops, no unbounded buffers, no faster polling).
- Changes to authentication, request guards, the sanitizer, the reader frame,
  TLS, storage encryption, the desktop bridge or the dependency policy get an
  extra security-focused review and may take longer.
- Keep pull requests focused; large mixed changes will be asked to split.
- Documentation describes what the code does; label anything planned or
  unverified as such.

## License

Offtray is licensed under the [Apache License 2.0](LICENSE). Contributions are
accepted under the same license (inbound = outbound, as in section 5 of the
license). There is no contributor license agreement. By submitting a
contribution you confirm that you have the right to license it under
Apache-2.0.
