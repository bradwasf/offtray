# Implementation status

Public-safe record of what exists, the evidence for it, and what is next.
Statuses: `PASS` (evidence exists), `FAIL`, `NOT RUN`, `BLOCKED`.
A mocked or emulated check is never recorded as a live or hardware `PASS`.

## Scope of the current increment

The macOS application in host mode, on synthetic data first. Later phases:
remote access and passkeys, installable PWA, public website, Linux container,
Microsoft Graph, local AI, push notifications.

## Phases

| #   | Phase                                  | Status      | Evidence                                   |
| --- | -------------------------------------- | ----------- | ------------------------------------------ |
| 1   | Discovery, architecture, contracts     | In progress | `docs/architecture/`, `packages/contracts` |
| 2   | First vertical slice on synthetic data | Not started |                                            |
| 3   | Gmail and iCloud adapters              | Not started |                                            |
| 4   | Microsoft Graph, generic IMAP presets  | Not started |                                            |
| 5   | Workflow completion and polish         | Not started |                                            |
| 6   | Desktop bundle and host lifecycle      | Not started |                                            |
| 7   | Security and reliability review        | Not started |                                            |
| 8   | Open-source publication                | Not started |                                            |

## Decisions made without owner input

- Provisional identifiers: slug `self-hosted-mail`, display label "Mail".
- License: Apache-2.0.
- Stack as recorded in `docs/architecture/ARCHITECTURE.md`.

## Open prerequisites (owner)

- Permanent product name.
- Apple Developer ID for signed, notarized public binaries. Until then only
  local development builds are produced and they are labelled as such.
- Dedicated test accounts for live provider verification.
