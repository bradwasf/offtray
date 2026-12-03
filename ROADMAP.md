# Roadmap

Honest phases, not dates. Status is tracked in
[`docs/implementation-status.md`](docs/implementation-status.md) and
[`docs/acceptance-matrix.md`](docs/acceptance-matrix.md); this page says what
comes next and why.

## Done in the first slice

The real-server end-to-end suite, the desktop app with the real server, the
Gmail adapter inside the server (and in the desktop app up to Google's consent
page), the Microsoft Graph adapter inside the server (against a fake), the `Makefile` front door with path-clean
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
  never run. The CI and security workflows are turned off on GitHub during
  development; `make check`, `make check-desktop` and the browser suites run
  locally before each merge.

## Next: earn the statuses

- **Live provider verification** with dedicated test accounts (owner
  prerequisite): move presets from `implemented` and adapters from
  `fixture-tested` to `live-tested` one by one, recording results without
  content. For Gmail this includes a real consent and token exchange from
  the sandboxed desktop app; its side up to Google is covered by the smoke
  test. For Microsoft, the owner steps are in
  [`docs/providers/microsoft.md`](docs/providers/microsoft.md).
- **Local AI against a real Ollama**: the optional local AI is built and
  tested against a fake model server and the prompt-injection fixtures; run
  the owner steps in
  [`docs/features/local-ai.md`](docs/features/local-ai.md#verifying-with-a-real-model).
- **Linux**: measure the server on Linux and run the systemd unit on a
  real host, following
  [`docs/self-hosting/linux.md`](docs/self-hosting/linux.md).
- **Container image**: implemented, never built. Build it and run
  `deploy/container/smoke-test.sh` on a Linux host
  ([`docs/self-hosting/container.md`](docs/self-hosting/container.md)), then
  publish the first image from a release tag.
- **Signed, notarized macOS builds** once an Apple Developer ID exists (owner
  prerequisite). Until then, local development builds only.
- **Desktop checks that need a person**: client mode over HTTPS in the
  webview, real window drags, native menus, notifications, launch at login.
- **Provider drafts, live**: drafts sync with the provider (ADR 0023) and are
  fixture-tested; the owner steps in ADR 0023 against real Gmail and IMAP
  accounts have not been run.
- **The installable web app on real devices**: built and browser-tested;
  the iPhone and iPad checks in `docs/getting-started/pwa.md` need a person.

## Later: planned, not started

- Push notifications on real devices: the server side and Settings ›
  Notifications are built and tested against fakes
  ([`docs/features/notifications.md`](docs/features/notifications.md)); they
  need the PWA's service worker and the owner's device checklist.
- Deploying the public project website (built and tested in `apps/website`;
  documentation and releases only, it never hosts anyone's server): the
  owner enables GitHub Pages, see
  [`docs/development/website.md`](docs/development/website.md).

## Not planned

POP3, an AOL preset without an official readable source, Proton and other
encrypted-only ecosystems, on-premises Exchange
([why](docs/providers/not-supported.md)); any hosted service, relay, OAuth
broker or telemetry.

## Good first issues

Small, real tasks found while writing the documentation. Each is
self-contained; open an issue to claim one.

1. Re-authorise an account in place (new credentials for an existing
   account, keeping its local data). Today, after a restore, an account
   without credentials has to be removed and added again.

The earlier items (a README for `packages/contracts`, the stale `legacy/...`
paths, the `setup-code.txt` case on the claim screen and in the CLI help,
Outlook on the desktop welcome screen, and a `restore` command) are done.
