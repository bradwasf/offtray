# Guidance for coding agents and contributors

Read [`docs/architecture/ARCHITECTURE.md`](docs/architecture/ARCHITECTURE.md)
first. Its security invariants are binding.

## Commands

```sh
corepack enable                 # once; pnpm is pinned in package.json
pnpm install
pnpm typecheck                  # all packages
pnpm lint
pnpm format:check
pnpm test                       # all packages
pnpm --filter @offtray/<pkg> test   # one package
```

Use `scripts/pnpm-locked.sh <pnpm args>` for anything that changes
`node_modules` or the lockfile when several people or agents share a checkout.

## Conventions

- TypeScript strict, ESM, extensionless relative imports. No `any`, no
  `// @ts-ignore`, no `eslint-disable` without a written reason.
- Packages export source from `src/index.ts`. Respect the dependency
  directions in the architecture document; never import across them.
- Validate every external input (HTTP, IPC, provider responses, files) with a
  schema. API shapes live in `@offtray/contracts`; do not duplicate them.
- Database access uses parameterized statements only. Never build SQL from
  user input.
- Explicit error types. Provider failures are `ProviderError` with an accurate
  category.
- Tests sit in `test/` beside `src/`, run with Vitest, are deterministic and
  need no network and no credentials. Do not mock away the code under test:
  exercise real logic against the mock provider or the in-process protocol
  fakes.
- Keep files focused and public interfaces small. Each package has a README
  describing its purpose and public API.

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
- No new cryptographic constructions. Use the helpers in `@offtray/security`,
  prefer post-quantum or hybrid algorithms as described in the architecture
  document.
- No secrets in argv, environment variables or files beside the data they
  protect.
- The product name is provisional. Identity strings come from
  `project.config.json`; do not hardcode a brand.

## Provider adapters

Implement `ProviderAdapter` from `@offtray/contracts`, declare honest capabilities
and pass the adapter conformance suite in `@offtray/testing`. A provider is listed
as supported only at the status it has actually reached: `implemented`,
`fixture-tested` or `live-tested`.
