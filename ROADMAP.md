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

## Now: the first release (v0.1.0 beta)

The latest review fixes were re-verified on 2026-12-11 and the follow-ups
fixed ([report](docs/security/review-2026-12.md#re-verification-of-the-latest-fixes-2026-12-11)).
What stands between the code and a first public release:

- **Owner prerequisites**: an Apple Developer ID (signed, notarized macOS
  builds), the project release signing key, and dedicated test accounts.
- **Notarization with an App Store Connect API key** instead of an Apple ID
  password, so no password reaches `notarytool` as an argument.
- **Live checks** of at least Gmail, iCloud and Microsoft, passkeys with a
  real authenticator, and the web app on a real iPhone and iPad
  ([`docs/live-testing.md`](docs/live-testing.md)).
- **CI back on** (it is switched off on GitHub during development; `make
check`, `make check-desktop` and the browser suites run locally before each
  merge), then the **first run of the release workflow**, which has never
  run, and a download, install, upgrade and uninstall test on a clean Mac.
- **Website** deployed from GitHub Pages with links to the release.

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

None open right now.

The earlier items (re-authorising an account in place, a README for
`packages/contracts`, the stale `legacy/...` paths, the `setup-code.txt` case on the claim screen and in the CLI help,
Outlook on the desktop welcome screen, and a `restore` command) are done.
