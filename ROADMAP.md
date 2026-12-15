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

## Offtray 1.0 for Mac

The supported release is the Apple Silicon Mac app, built locally by
[Homebrew](Formula/offtray.rb). The sync engine ships inside the app.
Standalone servers, container deployments and mobile clients remain developer
resources outside the Mac release.

## Next

- Check upgrades and Keychain continuity on a second Mac.
- Follow the [owner checklist](docs/live-testing.md) for account setup,
  draft synchronization, native notifications, login items and recovery.
- Publish Mac updates through the [Homebrew packaging process](docs/development/README.md#homebrew-packaging)
  and [Cloudflare deployment guide](docs/development/website.md#deploying-to-cloudflare).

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
