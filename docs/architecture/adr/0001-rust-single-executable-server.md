# 0001. Rust stack and one standalone server executable

**Status:** accepted

## Context

Offtray must run continuously on hardware the owner controls (a Mac, a home
server, a NAS) without the owner noticing it, and must be auditable by
strangers. An earlier prototype had a TypeScript backend and a Swift macOS
shell. It reached a tested first slice, but shipping it meant a Node runtime
next to the app, two languages on the security-critical path and a shell tied
to one platform. That prototype has been removed from the tree (it remains in
git history); several crate READMEs still describe what was ported from it.

## Decision

- The backend is one standalone Rust executable, `offtray-server` (Rust
  stable pinned in `rust-toolchain.toml`, edition 2024), built on Axum and
  Tokio, with Rustls on the AWS-LC provider for TLS and SQLite with SQLCipher
  for storage.
- The React web UI (`apps/web`) is embedded in the executable at build time
  (`crates/offtray-server/build.rs`); no separate web server is needed.
- The same binary serves every deployment: started by the desktop app
  (`desktop-host`), or run directly (`init`, `run`) on any machine the owner
  controls.
- Crates are layered: contracts, then security / storage / mail, then
  providers, then engine, then server. Provider adapters never touch storage,
  HTTP or the UI.
- The desktop app is Tauri 2 (see [0013](0013-desktop-app-on-tauri.md)).

## Consequences

- No runtime to install, no interpreter, no container required. The macOS
  release binary is about 20 MB stripped with the UI embedded (19.8 MB measured
  at first; 20,859,216 bytes for the `make server` build of 2026-11-30) and links only
  system libraries (libSystem, libiconv, Security, CoreFoundation).
- Every crate inherits strict workspace lints (`unsafe_code = "forbid"`
  except one reviewed module in the server, `src/qos.rs`).
- Contributors need a Rust toolchain and, to build the UI, Node 24 with
  `corepack pnpm`. A server built without the UI serves a placeholder page.
- The prototype's behaviour was ported crate by crate; the ports and their
  deviations are documented in each crate's README.

## Alternatives considered

- **Keep the TypeScript backend.** Rejected: runtime size and idle cost, and a
  larger dependency surface on the server.
- **Swift-only macOS app with an embedded engine.** Rejected: the server must
  also run headless on non-Apple hardware.
- **A container image as the primary distribution.** Not required by the
  design; a container image is planned, not built.
