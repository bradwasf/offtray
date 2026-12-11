# Mail providers

Offtray does not store your mail for you; it syncs with your existing
providers. Each provider is reached through an **adapter**: a generic IMAP +
SMTP adapter with presets, a Gmail API adapter, a Microsoft Graph adapter,
and a mock adapter for demo mode.

> [!IMPORTANT]
> **Nothing has been tested against a live provider.** Hosts, ports and sign-in
> requirements in the presets were checked against each provider's own help
> pages on 2026-11-30, and the adapters pass a shared conformance suite against
> in-process fakes. That is all. Expect surprises with real servers and report
> them.

## What the statuses mean

| Status           | Meaning                                                                                               |
| ---------------- | ----------------------------------------------------------------------------------------------------- |
| `implemented`    | The code and settings exist. Never exercised against the real service.                                |
| `fixture-tested` | The adapter passes the shared conformance suite and its own tests against in-process protocol fakes.  |
| `live-tested`    | Verified against the real service with a dedicated test account. **No provider has this status yet.** |
| planned          | Not built.                                                                                            |

A provider is listed at the status it has actually reached. The status of
each preset is part of the code (`ProviderPreset.status`) and is shown in the
add-account screen.

## Providers

| Provider                                            | Adapter, preset id            | Sign-in                                                                                                   | Status                                                                | Guide                                        |
| --------------------------------------------------- | ----------------------------- | --------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | -------------------------------------------- |
| iCloud Mail                                         | IMAP/SMTP, `icloud`           | app-specific password; user names derived from your address (IMAP: name part, then the full address once) | `implemented`                                                         | [icloud.md](icloud.md)                       |
| Fastmail                                            | IMAP/SMTP, `fastmail`         | app password                                                                                              | `implemented`                                                         | [fastmail.md](fastmail.md)                   |
| Yahoo Mail                                          | IMAP/SMTP, `yahoo`            | app password                                                                                              | `implemented`                                                         | [yahoo.md](yahoo.md)                         |
| Zoho Mail                                           | IMAP/SMTP, `zoho`, `zoho-pro` | app password or password                                                                                  | `implemented`                                                         | [zoho.md](zoho.md)                           |
| GMX (gmx.com), mail.com                             | IMAP/SMTP, `gmx`, `mail-com`  | password                                                                                                  | `implemented`                                                         | [gmx-mailcom.md](gmx-mailcom.md)             |
| Any other IMAP + SMTP server                        | IMAP/SMTP, `custom`           | password or app password; optional separate SMTP user name                                                | `fixture-tested`                                                      | [custom-imap-smtp.md](custom-imap-smtp.md)   |
| Gmail / Google Workspace                            | Gmail API, `gmail`            | OAuth with your own Google client                                                                         | `fixture-tested` (part of the server; never tested against Google)    | [gmail.md](gmail.md)                         |
| Demo mailbox                                        | mock, `mock-demo`             | none                                                                                                      | `fixture-tested`                                                      | [demo mode](../getting-started/demo-mode.md) |
| Outlook.com, Microsoft 365                          | Microsoft Graph, `microsoft`  | OAuth with your own Microsoft Entra app (public client, no secret)                                        | `fixture-tested` (part of the server; never tested against Microsoft) | [microsoft.md](microsoft.md)                 |
| POP3-only, AOL preset, Proton, on-premises Exchange | none                          |                                                                                                           | not supported                                                         | [not-supported.md](not-supported.md)         |

Gmail and Microsoft accounts deliberately have no IMAP preset: they are meant
to use their API adapters.

## Capability matrix

Adapters report capabilities honestly, and a missing capability makes the
action unavailable instead of being replaced by something destructive. For
IMAP the values come from what the server advertises after connecting.

| Capability              | IMAP/SMTP                                                       | Gmail API                   | Microsoft Graph                           | Mock (demo)                            |
| ----------------------- | --------------------------------------------------------------- | --------------------------- | ----------------------------------------- | -------------------------------------- |
| Mailbox model           | folders                                                         | labels                      | folders                                   | labels or folders                      |
| Native threads          | no (threads from headers)                                       | yes                         | yes                                       | labels model only                      |
| Done (archive)          | with MOVE or UIDPLUS and an Archive folder                      | yes (removes INBOX)         | yes, with an Archive folder (moves there) | yes (folders: needs an Archive folder) |
| Trash, spam, move       | with MOVE or UIDPLUS and the folder                             | yes                         | yes (trash moves to Deleted Items)        | yes                                    |
| Copy to another folder  | with UIDPLUS                                                    | no (adding a label instead) | yes                                       | folders model                          |
| Labels add/remove       | no (folders model)                                              | yes                         | no (folders model)                        | labels model                           |
| Server drafts           | with UIDPLUS and a Drafts folder (synced both ways)             | yes (synced both ways)      | yes (synced both ways, MIME drafts)       | yes                                    |
| Push (instant new mail) | with IDLE                                                       | no (polled every 5 minutes) | no (polled)                               | yes                                    |
| Incremental sync        | CONDSTORE, else UID polling                                     | Gmail history               | per-folder delta                          | emulated                               |
| Sent copy after sending | appended by Offtray (presets never assume the server saves one) | saved by Gmail              | saved by Microsoft                        | per model                              |
| Send as another address | no (one identity: the account address)                          | verified "send as" aliases  | no (the mailbox address)                  | yes                                    |
| Permanent deletion      | never                                                           | never (no scope for it)     | never (never calls it)                    | never                                  |
| Server-side search      | no (local search)                                               | no (local search)           | no (local search)                         | no                                     |

Search always runs over the local, encrypted index and covers the mail synced
so far; the UI reports how complete that coverage is. By default the first
sync covers the last 90 days, then a second pass fetches older mail.

## Credentials

- App passwords and OAuth tokens are stored only in the secret store (the
  macOS Keychain, or an encrypted `secrets.json` on key-file installs), never
  in the database.
- When a provider refuses the saved credentials (a revoked app password, an
  expired grant, or after a restore), **Re-authorise** in Settings > Accounts
  replaces them in place for the same mailbox and keeps the account's local
  data.
- Use app-specific passwords where the provider offers them. Never use your
  main account password where an app password exists, never turn off
  two-factor authentication, and never turn off iCloud Advanced Data
  Protection to use Offtray.

## More

- [Adding a provider](adding-a-provider.md) (for contributors)
- [Not supported, and why](not-supported.md)
