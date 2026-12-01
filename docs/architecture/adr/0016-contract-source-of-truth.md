# 0016. The HTTP contract has one source of truth; the Rust mirror is proven by tests

**Status:** accepted

## Context

The web UI is TypeScript; the server is Rust. Two hand-maintained
definitions of the same API drift; generated code in either direction adds
tooling and hides mistakes.

## Decision

- `packages/contracts` (Zod schemas and the route table) is the **source of
  truth** for the HTTP contract and the desktop IPC messages
  (`src/desktop-ipc.ts`).
- An OpenAPI document with JSON Schemas (`packages/contracts/openapi.json`)
  and examples (`examples.json`) are exported from it and committed;
  `pnpm --filter @offtray/contracts openapi:check` fails on drift.
- The Rust types (`offtray-contracts`, `offtray-ipc`) are **written by hand**
  and **proven compatible by tests**: golden examples round-trip byte for
  byte, every Rust enum has exactly its schema's variants, generated values
  validate against the schemas, negative cases are rejected, `ROUTES` equals
  the OpenAPI operations, and the server's real responses for every route are
  validated against `openapi.json`. `offtray-ipc` reads `desktop-ipc.ts` and
  fails on drift.
- Rust wire types reject unknown fields.

## Consequences

- Changing the API touches several places in a fixed order; see
  [`docs/development/contracts.md`](../../development/contracts.md).
- The UI never imports server code; the server never invents fields.

## Alternatives considered

- **Generate TypeScript from Rust** or **Rust from OpenAPI**. Rejected: code
  generators for either side produce types that are harder to read and
  review than the hand-written mirror, and still need tests.
