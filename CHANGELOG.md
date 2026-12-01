# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project will adhere to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
once it makes releases. There are no releases yet.

## [Unreleased]

### Added

- `offtray-server`, one standalone Rust executable with the web UI embedded:
  `init`, `run`, `setup-code`, `doctor`, `backup`, `version` and the
  `desktop-host` mode for the desktop app.
- Encrypted storage: SQLCipher database with FTS5 search and an AES-256-GCM
  streaming blob store under a separate key; forward-only migrations; online
  encrypted backups.
- Owner setup with a console-only setup code, pairing codes, passkeys on
  registered HTTPS origins, recovery codes, session management and a
  re-authentication rule for sensitive changes.
- One request guard pipeline for every listener (Host allowlist, Origin,
  CSRF, rate limits, body limits); no CORS.
- Hostile-mail handling: server-side HTML sanitizer with two independent
  allowlist stages, sandboxed reader frame, remote images on request only,
  inert-only attachment previews.
- TLS policy with Rustls and AWS-LC, preferring hybrid `X25519MLKEM768`.
- Sync and mutation engine: per-account workers, durable outbox with undo,
  send pipeline with Undo Send, scheduled send and an `unknown` state that is
  never retried automatically, snooze.
- Generic IMAP/SMTP adapter with presets for iCloud Mail, Fastmail, Yahoo
  Mail, Zoho Mail, GMX and mail.com (fixture-tested adapter, presets
  implemented, not live-tested).
- Gmail API adapter with bring-your-own OAuth client (fixture-tested, not
  live-tested, not yet composed into the server).
- Mock provider and synthetic demo mode.
- React web UI and a Tauri desktop app for macOS (local development builds
  only).
- Documentation: README, self-hosting, providers, security, architecture
  decision records, development guides, acceptance matrix.

### Removed

- The earlier TypeScript backend and Swift shell, replaced by the Rust server
  and the Tauri app (available in git history).
