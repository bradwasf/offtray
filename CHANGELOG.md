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
- Gmail API adapter with bring-your-own OAuth client, composed into the
  server (OAuth start, redirect and callback, account creation, token
  revocation on removal); fixture-tested, never tested against Google.
- Optional separate SMTP user name; for iCloud the add-account form derives
  the user names and setup tries the IMAP sign-in at most once more with the
  full address.
- `offtray-server restore`: verifies a backup against its authenticated
  manifest, previews it, opens a staged copy with the current build and only
  then puts it in place (an occupied data directory only with `--replace`,
  which renames it aside); works onto a new machine.
- Backups carry a manifest (every file's size and SHA-512) authenticated with
  HMAC-SHA-512; scheduled backups with retention (`[backup]` in
  `offtray.toml`).
- Backups encrypted to an offline recipient key with X-Wing (ML-KEM-768 +
  X25519): `backup --recipient`, `backup-key` (passphrase-sealed private key).
- `offtray-release-sign`: release manifests signed with Ed25519 and
  ML-DSA-65, and a release workflow job that signs when a key is configured.
- Microsoft accounts (Outlook.com and Microsoft 365) through Microsoft Graph
  with your own Entra app registration: OAuth with PKCE, delta sync,
  immutable ids, MIME send and drafts; composed into the server (default-on
  `graph` feature) with an add-account form (ADR 0024).
- Provider draft sync (ADR 0023): drafts are saved to the provider and
  changes made elsewhere come back, for Gmail and for IMAP servers with
  UIDPLUS; the composer shows the draft's sync state.
- Installable web app (PWA): manifest, a service worker that caches the app
  shell only (never `/api`), an offline page and an update prompt; layouts
  for phones, foldables and tablets with swipe actions and safe areas.
- Web Push "New email" notifications without mail content (RFC 8291, 8188
  and 8292 through AWS-LC), opt-in per device in Settings › Notifications
  (ADR 0022).
- Optional local AI through an Ollama server on the same machine
  (loopback only, off by default): summaries, action items, label
  suggestions and suggested replies, with prompt-injection fixtures
  (ADR 0019).
- App-only folders with routing rules (ADR 0025), server side: up to 100
  folders spanning every account; `sender`, `domain` and `topic` rules (up
  to 1,000), applied by specificity in the same transaction as the sync
  batch. `skipInbox` folders leave the Inbox, Unread and Priority views and
  counts and do not notify. The app-only, undoable `set_folder` action
  records opt-outs. Topics (`newsletter`, `notification`, `mailing_list`) are
  detected locally from the `List-*`, `Precedence` and `Auto-Submitted`
  headers, which the IMAP, Gmail and mock adapters now fetch (Graph reports
  `unsubscribeEnabled` only). A local AI `suggest_folder` task only
  suggests. Schema version 9. Nothing is written to any provider.
- Container image (distroless, non-root, no shell) with a hardened Compose
  example and smoke-test script, a sandboxed systemd unit, and
  `offtray-server healthcheck` and `backup-key`.
- The public project website (`apps/website`): documentation and releases
  only, strict CSP, no third-party requests.
- App and website icons.
- Outbox decisions: "delivery uncertain" sends offer It was sent / Restore
  draft, overdue scheduled sends offer Send now / Restore draft.
- `offtray-server doctor --backup DIR` verifies a backup; `backup` states what
  it does not contain.
- `access.trusted_proxies`: forwarded client addresses from listed proxies key
  the rate limits (rate limiting only).
- `Makefile` front door (`setup`, `server`, `demo`, `check`, `desktop`,
  `audit`, `notices`, `links`), release builds with build paths remapped and
  verified, `THIRD_PARTY_NOTICES.md`, GitHub Actions workflows for CI and security
  checks on macOS and Linux (the release workflow has not run yet).
- End-to-end suite against the real server binary in Chromium and WebKit
  (`tests/e2e`).
- The desktop app bundles the real server by default; client mode signs in
  with a pairing code.
- `make desktop-dev` (`corepack pnpm --filter @offtray/desktop dev`): the
  desktop app in development (`tauri dev`, debug, not sandboxed) around a
  debug real server with the web UI, instead of the protocol stub; the stub
  loop is `dev:stub`.
- Desktop smoke test: adding a Gmail account up to Google in the real UI
  (the consent link through the bridge, the browser's redirect to the
  sandboxed server's loopback callback, a declined consent). Opening the
  consent page needs no new contract message, as the documentation had
  assumed.
- Re-authorise an account in place (`POST /accounts/:accountId/reauthorize`):
  a new password or app password (optionally a changed SMTP user name) for
  IMAP/SMTP accounts, or the Gmail or Microsoft sign-in again. The provider
  checks the credentials first and they must be for the same mailbox, so a
  failure or another address changes nothing; it needs a recent sign-in. The
  account keeps its messages, folders, drafts, pins, snoozes and settings, and
  sync resumes. Settings > Accounts and the sidebar offer it on an account the
  provider refused, and after a restore it replaces removing and re-adding.
- Mock provider and synthetic demo mode.
- "Mark all done" in the inbox views: counts the whole list on the server,
  asks with that number, archives it in batches and offers one Undo for all
  of it. Nothing is deleted; accounts without an archive are left out.
- React web UI and a Tauri desktop app for macOS (local development builds
  only).
- Documentation: README, self-hosting, providers, security, architecture
  decision records, development guides, acceptance matrix.

### Changed

- Large mailboxes get faster search, sidebar counts and sync status reads.
  Schema 10 maintains counts per account and uses the existing time indexes
  for coverage. Back up before upgrading. Older builds cannot open the
  upgraded database.

- The release workflow takes a `kind` input (`development` or `release`)
  instead of signing whenever the secrets happen to be set. A release run
  needs the Developer ID and an App Store Connect API key
  (`APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`, `APPLE_API_KEY_P8_BASE64`);
  `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` are no longer used.
- Dependencies: `base64` 0.23, `miniz_oxide` 0.9, and in the desktop app
  `getrandom` 0.4 and `libproc` 0.15. Dependabot no longer proposes major
  `@types/node` updates ahead of the Node 24 pin.
- The server prunes its database at start and once a day: action history
  (replays and undo) after 30 days, the security log after 365 days, and
  expired sessions and spent codes. These tables previously grew without
  bound. Queued and failed provider changes are never pruned.

### Fixed

- New forwards focus the empty To field immediately. The composer no longer
  moves focus to the message body while someone is entering a recipient.
- Local AI request outcomes (`ai request done` / `ai request failed`) and
  the Gmail and Microsoft adapters' connect, send and sign-in outcomes are
  logged at the default verbosity; the filter used to drop them.
- Local AI again leaves quoted history out of the text it sends (Gmail and
  Thunderbird forwards, Outlook replies), and sends a forward with nothing
  added in full rather than as an empty body.
- The changelog's two Removed sections are one, so the website's release
  page has unique heading ids.

- The Gmail form no longer tells a desktop-app owner to register the loopback
  redirect URI under "Authorized redirect URIs": a "Desktop app" OAuth client
  has no such field and needs none. The form now suggests the client type
  that fits where sign-in happens.

- "Mark unread" on the open conversation stays unread: reading on screen no
  longer marks it read again after the dwell. Found by the first Linux CI
  run, where the timing differs.
- IMAP: mail that arrived between a sync and the IDLE connection being ready
  could go unnoticed until the next change or the keepalive. A newly opened
  IDLE connection now reports one change, so the engine syncs once more.
- Avatar initials no longer use a pattern that takes quadratic time on a
  hostile sender name (found by CodeQL).
- A server test of the local AI queue failed about one run in 30 depending on
  which task the server started first.
- Demo fixture packs are byte-identical on every platform (the PNG writer no
  longer depends on zlib's architecture-specific match finder).

### Security

Fixes for the independent review of December 2026
([report](docs/security/review-2026-12.md)):

- F-01: minting a pairing code and registering a passkey need a recent
  sign-in; a paired session inherits the minting session's sign-in time.
- F-02: the session cookie alone never authenticates; every session route
  also needs the per-session token.
- F-03: per-client connection cap, header, idle and body deadlines, anonymous
  in-flight cap, eviction of the oldest anonymous connection.
- F-04: per-tag attribute caps, per-parse element caps and a time budget in
  the HTML sanitizer.
- F-05: trusted proxies for rate limiting.
- F-06: wrong guesses no longer burn setup or pairing codes or lock the
  desktop bootstrap secret.
- F-07: without a terminal, the setup code goes to a 0600 file instead of the
  log.
- F-08: the mock provider's data module is tracked.
- F-09: release binaries and the desktop bundle carry no build-machine paths.

Fixes for the reviews of the build-out and of the Microsoft Graph adapter
(same report):

- F-13: a restore signs every device out and deletes unused one-time codes
  and push subscriptions.
- F-14: release manifests are signed only for release builds of a version
  tag; `offtray-release-sign verify --expect-release` pins the expected tag.
- F-15: a restore authenticates the backup manifest before writing anything
  and reads every entry with a size bound, without following links.
- G-01: a draft is deleted on Microsoft Graph only if it is unchanged since
  it was checked (`If-Match`).
- G-02: Graph next and delta links must match the exact Graph path shape and
  an allowlist of query parameters.
- G-03: `Retry-After` is capped at 15 minutes for Gmail and Microsoft.
- I-13, I-14, I-15, G-05: signing secrets stay out of child processes;
  changing where local AI connects needs a recent sign-in; the container
  needs Docker Engine 28; a tenant is passed only to Microsoft.

Follow-ups from the re-verification of those fixes (same report):

- N-1: many networks holding half-sent requests can no longer evict every new
  connection: a connection counts as busy only once its request has arrived,
  and a newly accepted one is spared for a few seconds.
- N-2, N-3: Developer ID signing and notarization run in a release job of
  their own that builds nothing: the build job has no secrets and hands over
  the app with a checksum; the certificate is imported non-extractable
  without its password on a command line; a release build is never signed
  without being notarized; the release signing key never shares a job with a
  build.
- G-01: a Microsoft draft whose version cannot be confirmed is kept rather
  than deleted without a precondition.

Remaining findings and the second re-verification, 2026-12-14 (same report):

- I-1: mail can no longer set Offtray's quote or blocked-image markers, so it
  cannot hide its own text or fake a blocked image. Sanitized bodies are
  recomputed once.
- I-2: absolute-form and authority-form request targets are refused.
- I-4: testing or adding an IMAP/SMTP account that may reach private network
  addresses needs a recent sign-in.
- I-7: a malformed `mailto:` link shows a message instead of failing.
- I-12: a message marked too expensive to display is tried again after an
  hour, so a slow moment on a busy host no longer degrades it for good.
- G-03: `Retry-After` dates are measured from the injected clock.
- R-1, M-1: at the connection cap the server refuses a newcomer rather than
  evict a connection younger than 5 s, caps each IPv4 /24 or IPv6 /48 at 128
  never-signed-in connections, and one address can no longer keep the other
  devices on its network out; two crowded wider networks cannot fill the
  table and refuse everyone else.
- R-4: a Microsoft draft is deleted only with a single entity tag as
  `If-Match`, never `*` or a list.
- M-2: the signed release app is smoke-tested in a job without secrets; the
  `sign` job runs nothing from the build.
- Notarization uses only an App Store Connect API key or a notarytool
  Keychain profile; the Apple ID password method is gone.
- The container image is published only from a release run.

### Removed

- The CI, Security and Pages GitHub Actions workflows (and the CodeQL
  config), until the first release. The same checks run locally
  (`make check`, `make audit`); restore them from commit `6c19321`.
- The earlier TypeScript backend and Swift shell, replaced by the Rust server
  and the Tauri app (available in git history).
- The TypeScript adapter conformance suite (`@offtray/testing/conformance`),
  superseded by the Rust suite in `offtray-testkit`, and unused dependencies
  and code found in a pre-release cleanup.
