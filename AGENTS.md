# Guidance for coding agents and contributors

Read [`docs/architecture/ARCHITECTURE.md`](docs/architecture/ARCHITECTURE.md)
first. Its security invariants are binding.

## Commands

```sh
# Rust (server and libraries)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p offtray-<crate>      # one crate

# TypeScript (web UI, contracts, fixture tooling)
corepack enable                    # once; pnpm is pinned in package.json
pnpm install
pnpm typecheck && pnpm lint && pnpm format:check
pnpm test
pnpm --filter @offtray/<pkg> test  # one package
```

When several people or agents share one checkout: use
`scripts/pnpm-locked.sh <pnpm args>` for anything that changes `node_modules`
or the lockfile, and give each Rust build its own `CARGO_TARGET_DIR`.

## Rust conventions

- Stable Rust pinned in `rust-toolchain.toml`, edition 2024. Every crate
  inherits `[workspace.lints]`; `unsafe` is forbidden unless a crate has a
  written, reviewed reason to opt out for one small FFI module.
- No `unwrap`, `expect` on fallible runtime paths, `panic!`, `todo!`,
  `dbg!` or printing in library code. Errors are typed (`thiserror`);
  provider failures carry an accurate `ErrorCategory`.
- Async is Tokio. Never block the runtime: database work goes through the
  storage crate's blocking boundary. Every network operation has a timeout and
  honours cancellation.
- Validate every external input (HTTP, IPC, provider responses, files) into
  typed values at the boundary. API shapes mirror `packages/contracts` and are
  checked by contract tests; do not invent fields.
- Database access uses bound parameters only. Never build SQL from input.
- TLS is Rustls with the AWS-LC provider. Do not add OpenSSL, `native-tls` or
  `ring`-only stacks to the server's dependency tree without an ADR.
- Prefer few, mature, permissively licensed dependencies. Check maintenance
  and license (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode) before adding one.
- Tests are deterministic and need no network and no credentials. Do not mock
  away the code under test: exercise real logic against the mock provider or
  the protocol fakes. Time and randomness are injected.
- Each crate has a README describing its purpose and public API.

## TypeScript conventions

- Strict, ESM, extensionless relative imports. No `any`, no `@ts-ignore`.
- Packages export source from `src/index.ts`.
- `packages/contracts` is the source of truth for the HTTP contract.

## Hard rules

- **No real mail, addresses, credentials, tokens or hostnames of real private
  infrastructure anywhere in the repository**: not in code, fixtures, tests,
  snapshots, screenshots, logs or documentation. Synthetic data only. Use
  reserved domains (`example.com`, `example.org`, `*.test`, `*.invalid`).
- Never log subjects, bodies, addresses, filenames, cookies, tokens or
  secret-bearing URLs.
- Never weaken TLS verification, add a plaintext fallback, or add an
  "accept invalid certificate" switch.
- Never render mail HTML outside the sandboxed reader frame.
- Never replace a missing provider capability with a destructive operation.
- No telemetry, analytics, remote fonts or runtime requests to third parties.
- No new cryptographic primitives. Use the helpers in `offtray-security`,
  and prefer post-quantum or hybrid algorithms as the architecture describes.
- No secrets in argv, environment variables or files beside the data they
  protect.
- The server must stay cheap to run: no busy loops, no unbounded buffers, no
  polling faster than necessary.
- Identity strings come from `project.config.json`.

## Provider adapters

Implement the adapter trait from `offtray-contracts`, declare honest
capabilities and pass the adapter conformance suite. A provider is listed at
the status it has actually reached: `implemented`, `fixture-tested` or
`live-tested`.
