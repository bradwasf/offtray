# Roadmap

Honest phases, not dates. Status is tracked in
[`docs/implementation-status.md`](docs/implementation-status.md) and
[`docs/acceptance-matrix.md`](docs/acceptance-matrix.md); this page says what
comes next and why.

## Done in the first slice

The real-server end-to-end suite, the desktop app with the real server, the
Gmail adapter inside the server (and in the desktop app up to Google's consent
page), the `Makefile` front door with path-clean
release builds, audits and `THIRD_PARTY_NOTICES.md`, and an independent
security review with all nine findings addressed. Details in
[`docs/implementation-status.md`](docs/implementation-status.md).

## Now

- **Re-verification of the last review fixes**: the reviewer verified the
  fixes twice (see
  [`docs/security/review-2026-12.md`](docs/security/review-2026-12.md)); the
  changes for F-12 and I-11 landed after its last pass and still need an
  independent look.
- **First release build**: the release workflow in `.github/workflows/` has
  never run; CI and the security checks run on every change.

## Next: earn the statuses

- **Live provider verification** with dedicated test accounts (owner
  prerequisite): move presets from `implemented` and adapters from
  `fixture-tested` to `live-tested` one by one, recording results without
  content. For Gmail this includes a real consent and token exchange from
  the sandboxed desktop app; its side up to Google is covered by the smoke
  test.
- **Linux**: build, test and measure the server on Linux; correct
  [`docs/self-hosting/linux.md`](docs/self-hosting/linux.md).
- **Signed, notarized macOS builds** once an Apple Developer ID exists (owner
  prerequisite). Until then, local development builds only.
- **Desktop checks that need a person**: client mode over HTTPS in the
  webview, real window drags, native menus, notifications, launch at login.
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

1. `packages/contracts` has no README; write one (purpose, layout, the
   `openapi` and `openapi:check` scripts, the mirror rule).
2. `crates/offtray-mail/README.md` and `apps/desktop/README.md` still point at
   `legacy/...` paths that were removed; reword them to refer to git history.
3. The first-run claim screen says the setup code is "printed in the terminal";
   without a terminal it is in `setup-code.txt` in the data directory. Mention
   the file (`apps/web/src/features/setup/Setup.tsx`).
4. `offtray-server run --help` and the "Next steps" text of `init` say the
   setup code is printed; add the `setup-code.txt` case
   (`crates/offtray-server/src/cli.rs`, `src/commands/init.rs`).
5. The desktop welcome screen lists Outlook among the providers; Microsoft
   accounts are planned, not built (`apps/desktop/ui/src/screens/Welcome.tsx`).
6. Add an automated test for the manual restore procedure in
   [`docs/self-hosting/server.md`](docs/self-hosting/server.md), or a
   `restore` command.
