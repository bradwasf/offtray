# Roadmap

Honest phases, not dates. Status is tracked in
[`docs/implementation-status.md`](docs/implementation-status.md) and
[`docs/acceptance-matrix.md`](docs/acceptance-matrix.md); this page says what
comes next and why.

## Now: finish the first slice

- **Real-server end-to-end suite** (in progress): the real binary against real
  protocol servers, beyond the in-process fakes.
- **Desktop app with the real server** (in progress): host mode supervising
  `offtray-server desktop-host` instead of the stub.
- **Independent security review** (in progress): report to be published as
  `docs/security/review-2026-12.md`; findings fixed or explicitly accepted.
- **Compose the Gmail adapter into the server**: the adapter is
  fixture-tested but `offtray-server` does not offer it yet. In the desktop
  sandbox, opening the consent page also needs a shell-side flow that the
  contract does not have yet.
- **Release hygiene before the repository goes public**: CI running the
  checks in `AGENTS.md`, `cargo deny`, the secret audit and the link check;
  `THIRD_PARTY_NOTICES.md`.

## Next: earn the statuses

- **Live provider verification** with dedicated test accounts (owner
  prerequisite): move presets from `implemented` and adapters from
  `fixture-tested` to `live-tested` one by one, recording results without
  content.
- **Linux**: build, test and measure the server on Linux; correct
  [`docs/self-hosting/linux.md`](docs/self-hosting/linux.md).
- **Signed, notarized macOS builds** once an Apple Developer ID exists (owner
  prerequisite). Until then, local development builds only.
- **Trusted-proxy configuration**, so per-client rate limits work behind a
  reverse proxy.
- **Provider drafts**: drafts are local today.

## Later: planned, not started

- Mobile web app (PWA) on the owner's devices.
- Microsoft accounts through a Microsoft Graph adapter.
- Push notifications.
- Backups to a public-key recipient (hybrid ML-KEM-768 + X25519) and
  dual-signed (Ed25519 + ML-DSA-65) release manifests.
- A container image.
- A public project website (documentation and releases only; it never hosts
  anyone's server).
- Local AI features, designed against the prompt-injection fixtures: mail is
  untrusted data and never an instruction.

## Not planned

POP3, an AOL preset without an official readable source, Proton and other
encrypted-only ecosystems, on-premises Exchange
([why](docs/providers/not-supported.md)); any hosted service, relay, OAuth
broker or telemetry.

## Good first issues

Small, real tasks found while writing the documentation. Each is
self-contained; open an issue to claim one.

1. `offtray-server version --help` prints the top-level help instead of
   help for `version` (`crates/offtray-server/src/cli.rs`).
2. `offtray-server backup` reports "1 files"; pluralise the message
   (`crates/offtray-server/src/commands/backup.rs`).
3. `packages/contracts` has no README; write one (purpose, layout, the
   `openapi` and `openapi:check` scripts, the mirror rule).
4. `crates/offtray-storage/README.md` says `SCHEMA_VERSION` is 2; the engine
   adds migration 3 and `doctor` reports schema 3. Reconcile the README.
5. Several READMEs still point at `legacy/...` paths that were removed
   (`crates/offtray-security`, `crates/offtray-mail`, `apps/desktop`); reword
   them to refer to git history.
6. The add-account screen describes `fixture-tested` as "Tested against
   recorded protocol fixtures"; the fakes are live in-process servers, not
   recordings (`apps/web/src/features/settings/AddAccount.tsx`).
7. Add an automated test for the manual restore procedure in
   [`docs/self-hosting/server.md`](docs/self-hosting/server.md), or a
   `restore` command.
