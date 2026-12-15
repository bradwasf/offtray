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

## The front door: `make`

```text
$ make help
Offtray make targets:

  help             List the targets
  setup            Install the pinned pnpm (via corepack) and all JavaScript dependencies
  check            Everything CI checks: Rust fmt, clippy, tests, cargo-deny; TypeScript typecheck, lint, format, tests
  check-rust       Rust: fmt, clippy -D warnings, tests, cargo-deny
  check-ts         TypeScript: typecheck, eslint, prettier check, unit tests
  check-desktop    Desktop app: Rust fmt, clippy, tests and setup-UI tests (macOS)
  test             Run all Rust and TypeScript tests
  fmt              Format Rust and TypeScript sources
  e2e              Playwright end-to-end tests of the web UI (Chromium and WebKit)
  contracts        Verify the generated API contract files are up to date
  web              Build the web UI into apps/web/dist
  website          Build and check the static product website into apps/website/dist (WEBSITE_BASE=/repo/ for a project site)
  website-e2e      Playwright smoke test of the website (Chromium and WebKit, phone and desktop, both themes)
  server           Build the web UI, then offtray-server (release, build paths remapped and verified)
  demo             Run the server on synthetic demo data in a throwaway directory (Ctrl-C stops it)
  clean-demo       Delete the demo directory
  desktop          Build the macOS app and DMG around the freshly built server (Apple Silicon)
  desktop-dev      Run the desktop app in development (tauri dev) around a debug real server with the web UI
  audit            Secret and personal-data audit, cargo-deny, pnpm audit (runs all, fails if any fails)
  secrets          Secret and personal-data audit only
  deny             cargo-deny: advisories, licenses, bans, sources
  pnpm-audit       pnpm audit of production dependencies (fails on high or critical)
  notices          Regenerate THIRD_PARTY_NOTICES.md (fails on a license outside deny.toml)
  notices-check    Fail if THIRD_PARTY_NOTICES.md is out of date
  links            Check relative links and anchors in all Markdown files
```

The usual sequence: `make setup` once, then `make check` before you push,
`make server` or `make demo` to try the result. `make server` writes
`target/release-dist/release/offtray-server` through
`scripts/build-release.sh`, which remaps build-machine paths (home directory,
user name, repository path) and fails if any remain in the binary;
`make desktop` does the same for the app bundle. `make desktop-dev` runs the
desktop app in development (`tauri dev`, debug, not sandboxed) around a debug
real server with the web UI embedded; its data and Keychain items use the
`app.offtray.Offtray.dev` namespace, never a release install's. `make e2e` runs the web UI's
Playwright suite against the in-memory fake API; the suite against the real
server binary is `corepack pnpm --filter @offtray/e2e test` (see
[testing](testing.md)).

## Homebrew packaging

[Formula/offtray.rb](../../Formula/offtray.rb) pins a public source commit
and its SHA-256. The tap and source share this repository. To update the
formula, first publish the reviewed **source** commit. Then update the
archive URL and digest and increase the formula version (or `revision` for
a packaging-only change). Hash the downloaded GitHub archive itself.
The formula uses `--app-only` to skip DMG creation and runs its tests after installation.
Never attach or bottle a locally signed app for redistribution.

On the upstream repository, CI installs from the public tap when its
formula matches the checkout byte for byte. A change to the recipe uses a
local tap on the pull request. The push to main verifies the published tap.

Before publication, test from the checkout using a fresh local tap. This
installs the **pinned snapshot**, independent of edits in the checkout.

```sh
brew tap-new --no-git offtray/local &&
  cp Formula/offtray.rb "$(brew --repository offtray/local)/Formula/" &&
  { if brew help trust >/dev/null 2>&1; then brew trust --formula offtray/local/offtray; fi; } &&
  brew install offtray/local/offtray
```

This tap has no remote. To test an upgrade, copy the newer reviewed formula
into the same directory and run `brew upgrade offtray/local/offtray`.
Before switching to the public tap, quit the app, run
`brew uninstall offtray/local/offtray` and `brew untap offtray/local`.
Leave the encrypted data and Keychain items in place.

After [installing](../getting-started/desktop-app.md#install-with-homebrew),
substitute `offtray/local/offtray` below if using the local tap. Run these
checks in a logged-in desktop session. The last command runs the installed
app with synthetic data and an isolated test Keychain service.

```sh
brew style bradwasf/offtray/offtray
brew audit bradwasf/offtray/offtray
brew test bradwasf/offtray/offtray
"$(brew --prefix offtray)/Offtray.app/Contents/MacOS/Offtray" --smoke-test --smoke-profile real
```

The formula tests check the installed code signature, sandbox entitlements,
server, build label and shortcut behavior. A packaging upgrade can verify
that the shortcut follows Homebrew's stable path. Check actual account
access across different application versions [by hand](../live-testing.md).

## The commands underneath

The raw commands, for one crate or package at a time:

```sh
corepack enable                    # once (or let `make setup` install a shim)
pnpm install
corepack pnpm --filter @offtray/web build   # web UI -> apps/web/dist
cargo build --release -p offtray-server     # embeds apps/web/dist (paths not remapped)
```

`cargo build` works without Node: the server then embeds a placeholder page.
The desktop app has its own Cargo workspace (`apps/desktop/src-tauri`) and its
own instructions in [`apps/desktop/README.md`](../../apps/desktop/README.md).

Checks (from `AGENTS.md`):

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
node scripts/check-links.mjs       # relative links in every Markdown file (make links)
bash scripts/secret-audit.sh       # secrets and personal data (make secrets)
cargo deny check                   # licenses, advisories, sources (make deny; needs cargo-deny)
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
offtray-server init --data-dir /tmp/offtray-demo --key-files --demo   # once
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
