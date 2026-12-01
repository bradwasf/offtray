# Development

Read [`AGENTS.md`](../../AGENTS.md) (rules for every contributor, human or
agent) and [`ARCHITECTURE.md`](../architecture/ARCHITECTURE.md) first. The
security invariants there are binding.

## Prerequisites

- macOS on Apple Silicon for everything; the server crates are also meant to
  build on Linux, which has not been tried ([Linux](../self-hosting/linux.md)).
- Rust via [rustup](https://rustup.rs); `rust-toolchain.toml` pins the
  version (with `rustfmt` and `clippy`).
- Node.js 24 (`.node-version`; `package.json` requires `>=24.11 <25`) with
  Corepack. pnpm is pinned in `package.json` (`packageManager`).
- Xcode command line tools (desktop app and the macOS Keychain tests).
- Optional: `cargo-deny` (`cargo install cargo-deny --locked`), Playwright
  browsers (`corepack pnpm --filter @offtray/web exec playwright install webkit chromium`).

## Build

```sh
corepack enable                    # once
pnpm install
corepack pnpm --filter @offtray/web build   # web UI -> apps/web/dist
cargo build --release -p offtray-server     # embeds apps/web/dist
```

`cargo build` works without Node: the server then embeds a placeholder page.
The desktop app has its own Cargo workspace (`apps/desktop/src-tauri`) and its
own instructions in [`apps/desktop/README.md`](../../apps/desktop/README.md).

## Checks (from `AGENTS.md`)

```sh
# Rust (server and libraries)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p offtray-<crate>      # one crate

# TypeScript (web UI, contracts, fixture tooling)
pnpm typecheck && pnpm lint && pnpm format:check
pnpm test
pnpm --filter @offtray/<pkg> test  # one package

# Repository
node scripts/check-links.mjs       # relative links in every Markdown file
bash scripts/secret-audit.sh       # secrets and personal data (see the script header)
cargo deny check                   # licenses, advisories, sources (needs cargo-deny)
```

When several people or agents share one checkout, use
`scripts/pnpm-locked.sh <pnpm args>` for anything that changes `node_modules`
or the lockfile, and give each Rust build its own `CARGO_TARGET_DIR`, as the
crate READMEs do:

```sh
CARGO_TARGET_DIR="$PWD/target/server" cargo test -p offtray-server
```

The IMAP adapter's tests start the TypeScript protocol fakes, so they need
Node 24 and `pnpm install`. `OFFTRAY_SKIP_PROTOCOL_TESTS=1` skips them
visibly instead of failing.

## UI development loop

The Vite dev server's proxy cannot talk to a real server: it keeps
`Host: localhost:5173` and the page's `Origin`, which the server's Host and
Origin guards reject by design. Two loops work:

```sh
# 1. Against the real server (all guards intact): rebuild on change, serve from a directory
corepack pnpm --filter @offtray/web exec vite build --watch --outDir /tmp/offtray-web &
offtray-server run --data-dir /tmp/offtray-demo --web-root /tmp/offtray-web

# 2. Against the in-memory fake API (no server at all)
corepack pnpm --filter @offtray/web dev:fake
```

The fake API (`apps/web/src/dev`) implements every route of the contract with
its schemas and CSRF enforcement, and is compiled only into fake builds. URL
parameters such as `fake.scenario=hostile` or `fake.auth=needs-owner` select
scenarios; see [`apps/web/README.md`](../../apps/web/README.md).

## Fixtures and fakes

- **Synthetic mail** comes from `packages/testing` (seeded, deterministic,
  reserved domains only). The JSON packs in `fixtures/` are generated from it:

  ```sh
  corepack pnpm --filter @offtray/testing fixtures:export
  (cd fixtures && shasum -a 256 -c SHA256SUMS)
  ```

  Never edit `fixtures/*.json` by hand; `pnpm --filter @offtray/testing test`
  fails if they are stale or contain an unreserved domain. Format:
  [`fixtures/README.md`](../../fixtures/README.md).

- **Mock provider** (`crates/offtray-provider-mock`): a deterministic
  in-memory provider in both mailbox models with failure injection, used by
  demo mode and most engine and server tests.
- **IMAP and SMTP fakes** (`packages/testing-protocols`): real protocol
  servers on loopback with run-time certificates and fault injection, driven
  from Rust through `crates/offtray-testkit-protocols` (a child process
  speaking JSON lines).
- **Gmail fake** (`crates/offtray-testkit-gmail`): the parts of the Gmail API
  and Google OAuth the adapter uses, in process, over HTTP or HTTPS.
- **Conformance suite** (`crates/offtray-testkit`): 41 cases every adapter
  must pass.

## Where to start reading

| To change                | Start at                                                                                |
| ------------------------ | --------------------------------------------------------------------------------------- |
| The HTTP API             | [`contracts.md`](contracts.md)                                                          |
| A provider               | [`../providers/adding-a-provider.md`](../providers/adding-a-provider.md)                |
| The sanitizer            | `crates/offtray-mail/README.md` (sanitizer design and rationale)                        |
| Authentication or guards | `crates/offtray-security/README.md`, `crates/offtray-server/README.md` (security model) |
| Storage or migrations    | `crates/offtray-storage/README.md` (never edit a released migration; append one)        |
| Tests                    | [`testing.md`](testing.md)                                                              |
