# 0015. No telemetry; a closed list of network destinations

**Status:** accepted

## Context

A private mail client that phones home is not private. Owners and auditors
must be able to list every place the software connects to.

## Decision

- No analytics, telemetry, crash upload, phone-home, remote fonts, CDNs or
  runtime requests to third parties, in the server, the web UI or the desktop
  app.
- The server connects only to the mail providers the owner configured
  (IMAP/SMTP hosts) and, for Gmail accounts, Google's fixed OAuth and Gmail
  API endpoints (`oauth2.googleapis.com`, `gmail.googleapis.com`; the consent
  page at `accounts.google.com` is opened in the owner's browser).
- Update checks are off by default; no update-check code exists today.
- Remote images in mail load only after an explicit per-message request, from
  the owner's browser or webview.
- Logs contain operation categories, durations, results and an opaque account
  alias; never subjects, bodies, addresses, filenames, cookies, tokens, OAuth
  codes or secret-bearing URLs. Tests feed canaries through every path and
  assert none reaches the logs.

The full list is in
[`docs/security/network-destinations.md`](../../security/network-destinations.md).

## Consequences

- No usage data exists to guide development; issues and discussions are the
  only feedback channel.
- There is no automatic update notification; owners follow releases
  themselves.

## Alternatives considered

- **Opt-in crash reporting.** Rejected for now: even opt-in reports risk
  carrying mail content in stack data.
