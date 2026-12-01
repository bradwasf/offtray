# Changing the HTTP contract

`packages/contracts` (TypeScript, Zod) is the single source of truth for the
HTTP API and for the desktop IPC messages. The Rust types are written by hand
and proven compatible by tests ([ADR 0016](../architecture/adr/0016-contract-source-of-truth.md)).
A contract change is complete only when every place below agrees and every
check passes.

## Steps

1. **TypeScript source of truth.** Edit the schemas and the route table in
   `packages/contracts/src` (`api.ts` holds the routes; `domain.ts`,
   `events.ts`, `capabilities.ts`, `provider.ts`, `search.ts`, `errors.ts`,
   `ids.ts` the types; `desktop-ipc.ts` the desktop stdio protocol). Do not
   invent fields elsewhere.
2. **Examples.** Add or update golden values in
   `packages/contracts/scripts/examples.ts`.
3. **Export** the OpenAPI document and the examples:

   ```sh
   corepack pnpm --filter @offtray/contracts openapi        # writes openapi.json and examples.json
   corepack pnpm --filter @offtray/contracts test
   corepack pnpm --filter @offtray/contracts openapi:check  # must report no drift
   ```

4. **Rust mirror** (`crates/offtray-contracts`): update the types, `validate()`
   rules and `ROUTES` until

   ```sh
   cargo test -p offtray-contracts
   ```

   passes (golden examples, schema values, negative cases, routes). For IPC
   changes, update `crates/offtray-ipc` until
   `cargo test -p offtray-ipc --all-features` passes (it reads
   `desktop-ipc.ts` and fails on drift).

5. **Server** (`crates/offtray-server`): handler, route registration, auth
   class, body limit, rate limit and timeout for new routes; then

   ```sh
   cargo test -p offtray-server
   ```

   `tests/routes.rs` fails until the registered set equals the table;
   `tests/contract.rs` validates real responses against `openapi.json`;
   `tests/security_matrix.rs` exercises every route against the guards.

6. **Engine**, if the route needs new behaviour: extend the `MailEngine` trait
   (`crates/offtray-engine/src/api.rs`) and its implementation, and the
   server's `UnavailableEngine` stand-in.
7. **Web UI**: the client (`apps/web/src/api`), queries and screens, and the
   **fake API** (`apps/web/src/dev`), which must implement every route with
   the contract's schemas.
8. **Desktop app**, for IPC changes: `apps/desktop/src-tauri/core` (bridge and
   supervisor).
9. **Docs**: crate READMEs and anything under `docs/` that describes the
   behaviour.

## Rules

- Rust wire types reject unknown fields; Zod would strip them. Optional
  (`.optional()`) and nullable (`.nullable()`) are different on the wire; the
  negative tests check both.
- String lengths are counted in UTF-16 code units, as Zod counts them.
- Validate every request with `validate()` after deserializing; validation
  errors carry field paths, never values.
- Breaking changes need an API version decision (`apiVersion` in
  `project.config.json` is `v1`); the desktop app refuses servers with a
  different API version.
