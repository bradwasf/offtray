## What and why

<!-- One or two sentences. Link the issue if there is one. -->

## Checklist

- [ ] Tests: added or updated, deterministic, no network and no credentials; `make check` passes locally (or I say below which part could not run).
- [ ] No real data: no real email, addresses, credentials, tokens, hostnames of private infrastructure, screenshots or logs anywhere in the change. Synthetic data only (`example.com`, `*.test`, `*.invalid`).
- [ ] Documentation updated (README, `docs/`, crate README, ADR) where behaviour or commands changed.
- [ ] Security impact considered: the change does not weaken TLS, add telemetry or remote requests, log secrets or mail content, or widen what the sandboxed reader or the desktop shell allows. See `docs/architecture/ARCHITECTURE.md` (security invariants).
- [ ] Contract changes made in every place: `packages/contracts` (schemas, examples, generated OpenAPI via `make contracts`), the Rust types in `offtray-contracts`, the server routes, the web UI and the desktop app.
- [ ] New dependencies are justified, permissively licensed and pass `cargo deny check` / the license policy; `THIRD_PARTY_NOTICES.md` regenerated (`make notices`).

## Security impact

<!-- "None" with a reason, or describe what changes and how it is mitigated. -->

## Notes for the reviewer
