# Roadmap

Honest phases, not dates. Status is tracked in
[`docs/implementation-status.md`](docs/implementation-status.md) and
[`docs/acceptance-matrix.md`](docs/acceptance-matrix.md); this page says what
comes next and why.

## Done

The real-server end-to-end suite, the desktop app with the real server, the
Gmail and Microsoft Graph adapters inside the server (against fakes), provider
draft sync, the installable web app with phone, foldable and tablet layouts,
Web Push notifications, optional local AI through a loopback Ollama,
encrypted backups to an offline recipient key with scheduled backups and
`restore`, signed release manifests (Ed25519 + ML-DSA-65), a container image
definition and systemd unit, the public website, the `Makefile` front door
with path-clean release builds, audits and `THIRD_PARTY_NOTICES.md`, and
three independent security reviews with every Medium and Low finding
fixed. Details in
[`docs/implementation-status.md`](docs/implementation-status.md).

## Now

- **Re-verification of the latest review fixes**: the fixes for the
  build-out and Microsoft Graph reviews (F-13 to F-15, G-01 to G-05, I-13 to
  I-15, see
  [`docs/security/review-2026-12.md`](docs/security/review-2026-12.md)), and
  the earlier F-12 and I-11, still need an independent look.
- **First release build**: the release workflow in `.github/workflows/` has
  never run, and no project signing key exists yet. The CI and security
  workflows are turned off on GitHub during development; `make check`,
  `make check-desktop` and the browser suites run locally before each merge.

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
- **Push notifications on real devices**: built and tested against a fake
  push service; run the device checklist in
  [`docs/features/notifications.md`](docs/features/notifications.md).
- **Deploy the public website**: built and tested in `apps/website`; the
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
