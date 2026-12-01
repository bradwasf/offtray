# @offtray/contracts

The source of truth for Offtray's HTTP contract: Zod schemas for every request
and response, the route table, the server-event shapes, and the protocol
between the desktop app and the server.

- `src/api.ts`: schemas and `routes`, the complete `/api/v1` surface. The
  server registers exactly these routes and the web UI calls them through this
  table.
- `src/domain.ts`, `src/capabilities.ts`, `src/events.ts`, `src/errors.ts`,
  `src/ids.ts`, `src/search.ts`: the shared types.
- `src/desktop-ipc.ts`: the stdio protocol and the webview bridge messages.
- `src/provider.ts`: the original statement of the provider adapter rules. The
  adapters are written in Rust against `crates/offtray-contracts`.
- `openapi.json`, `examples.json`: generated; never edit by hand.

The Rust crate `crates/offtray-contracts` mirrors these types by hand and is
proven compatible by tests against the generated files.

## Changing the contract

Change every place together, in this order (see
[`docs/development/contracts.md`](../../docs/development/contracts.md)):

1. Edit the schema in `src/`.
2. Add or update an example in `scripts/examples.ts`.
3. Regenerate: `pnpm --filter @offtray/contracts openapi`.
4. Mirror the change in `crates/offtray-contracts` until
   `cargo test -p offtray-contracts` passes.
5. Update the web fake API in `apps/web/src/dev/` and the server.

```sh
pnpm --filter @offtray/contracts typecheck
pnpm --filter @offtray/contracts test          # includes a staleness check
pnpm --filter @offtray/contracts openapi:check
```
