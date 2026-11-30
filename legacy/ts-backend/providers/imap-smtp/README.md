# @shm/provider-imap-smtp

Generic IMAP + SMTP provider adapter (implements `ProviderAdapter` from
`@shm/contracts`), the outbound TLS policy, the endpoint/SSRF policy, a
step-by-step connection test and provider presets. Depends only on
`@shm/contracts` and npm libraries.

Status: **fixture-tested** against the in-process fakes in
`@shm/testing-protocols` with the real `imapflow` and `nodemailer` code paths.
Nothing here has been tested against a live provider.

## Public API

```ts
createImapSmtpAdapter(context: AdapterContext<ImapSmtpConfig, ImapSmtpCredentials>, runtime?: ImapSmtpRuntimeOptions): ImapSmtpAdapter
testImapSmtpConnection(settings: ImapSmtpSettings, options?): Promise<AccountTestResult>
IMAP_SMTP_PRESETS, presetById, presetBehaviour, isPublicPreset, CUSTOM_PRESET_ID
providerTlsOptions({ expectedName, extraCaPem }), describeTlsSocket(socket): TlsInfo
TLS_MIN_VERSION, TLS_MAX_VERSION, TLS_KEY_EXCHANGE_GROUPS, TLS_CIPHERS
resolveEndpoint(endpoint, role, policy), classifyAddress, normalizeHost, checkPort
mailboxKey, mailboxPath, messageKey, parseMessageKey
ImapSmtpConfig (zod), mapCapabilities, assignRoles, FALLBACK_NAMES
```

- `ImapSmtpConfig`: `{ imap, smtp, allowPrivateNetwork, presetId, emailAddress,
displayName, extraCaPem }`. Credentials are `PasswordAuth` from the secret
  store (password or app-specific password).
- `ImapSmtpRuntimeOptions` (composition root / tests only, never user input):
  `resolver`, `allowNonStandardPorts`, `timeouts`, `idleKeepaliveMs`,
  `reconnectBackoffMs`, `flagPollLimit`, `automaticSentCopy` (override until
  the preset contract carries it).

## Security rules

**Transport.** Implicit TLS or mandatory STARTTLS only; there is no plaintext
mode and no option to accept an invalid certificate. Chain and hostname
verification are always on (`rejectUnauthorized: true` and an identity check
pinned to the configured name). The only trust customization is an
owner-supplied extra CA bundle (`extraCaPem`), added to the system roots.
Policy: TLS 1.2 minimum, TLS 1.3 preferred, key exchange
`X25519MLKEM768:X25519:P-256`, forward-secret AEAD ciphers for TLS 1.2. The
adapter opens the sockets itself (an `imapflow` transport and a pre-connected
socket for `nodemailer`), so the policy cannot be bypassed by library
defaults; tests show both clients negotiate `X25519MLKEM768` when offered,
fall back to a classical group on a TLS 1.2 / P-256 server (reported as
`postQuantum: false`), and fail on a server offering only groups outside the
list or only TLS 1.0/1.1. `tlsInfo()` reports protocol, cipher and group of
the primary connection; `testImapSmtpConnection` reports it per step.

**Endpoints (SSRF).** Before any connection:

- Ports: IMAP 993 (implicit TLS) or 143 (STARTTLS), SMTP 465 (implicit TLS) or
  587 (STARTTLS). Port 25 never, even with `allowNonStandardPorts`.
- Hosts: DNS names only by default. IP literals are rejected; decimal, hex,
  octal and shorthand IPv4 spellings are rejected always; zone ids and
  `localhost` names are rejected.
- The name is resolved once; **every** returned address must be public
  (loopback, RFC 1918, CGNAT, link-local, unique-local, site-local, multicast,
  unspecified, broadcast, documentation, reserved ranges, IPv4-mapped /
  compatible / NAT64 / 6to4 embeddings of those, and cloud metadata addresses
  are refused). The connection goes to that validated address while TLS is
  verified against the original name, which defeats DNS rebinding.
- `allowPrivateNetwork` (explicit owner approval) lifts only the private
  address rule; metadata, unspecified, multicast and broadcast stay blocked,
  and TLS rules are unchanged. It is ignored for public presets.
- Credentials go only to the configured hosts. No redirects, no autodiscovery.

**Logging.** imapflow and nodemailer logging is off. Adapter log events carry
the opaque account alias and categories only: never credentials, addresses,
subjects, folder names or protocol transcripts. `ProviderError`s carry a fixed
safe message and a short diagnostic code (`imap:NO:LIMIT`, `smtp:550`,
`tls:CERT_HAS_EXPIRED`, `policy:address-private`); the library error is not
attached as `cause` because its text can echo server responses. The SMTP EHLO
name is `[127.0.0.1]`, so the local host name is not disclosed.

## Behaviour

- **Capabilities** are derived from the server after `connect`: `move` = MOVE
  or UIDPLUS; `archive`/`trash`/`spam` need that and the folder;
  `serverDrafts` needs a drafts folder and UIDPLUS (or MOVE + trash); `push` =
  IDLE; `incrementalSync` = `condstore` or `uid-poll`. Before `connect`
  nothing is promised.
- **Mailboxes:** LIST with SPECIAL-USE attributes. Without SPECIAL-USE (or
  XLIST) a conservative English name map (`FALLBACK_NAMES`) applies to
  top-level folders (or `INBOX.<name>`), exact case-insensitive matches, each
  role at most once. Names are decoded from modified UTF-7. Key =
  base64url(path).
- **Message identity:** `<mailboxKey>:<UIDVALIDITY>:<UID>`; never Message-ID.
- **Sync:** per folder, inbox first, junk and trash last; mailbox opened with
  EXAMINE; metadata only (`UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE
BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (REFERENCES IN-REPLY-TO)]`), newest
  first within the `since` window, in batches of at most `batchSize`. Cursor
  JSON per folder: UIDVALIDITY, UIDNEXT baseline, HIGHESTMODSEQ, reported UID
  set (compact ranges), initial-progress marker, flag-poll offset. Each batch
  carries a cursor matching exactly what it emitted, so a crash resumes
  mid-folder. Incremental: new UIDs at or above the baseline (so mail arriving
  during the initial sync is picked up), flags via CONDSTORE `CHANGEDSINCE` or
  a bounded re-poll (newest half plus a rotating window), removals by UID set
  comparison, folder add/remove/rename (rename = remove + upsert, keys are
  path-based). UIDVALIDITY change emits `mailbox_reset` and re-syncs the
  folder.
- **fetchRaw:** EXAMINE + `BODY.PEEK[]`; `not_found` when the folder, the UID
  or the UIDVALIDITY is gone.
- **Mutations:** `set_flags` via silent UID STORE (noop when already set);
  moves via UID MOVE, else UID COPY + `\Deleted` + UID EXPUNGE of exactly
  those UIDs (UIDPLUS); with neither, items fail as `unsupported`. A plain
  EXPUNGE or CLOSE is never issued (tests assert it via the fake's command
  log). `newKey` comes from COPYUID; without it only `newMailboxKey` is
  returned. Trash and spam are moves. Label operations are `unsupported`.
- **Drafts:** APPEND with `\Draft \Seen`; replace = append new, then remove the
  old one by UID; without APPENDUID the draft is found by Message-ID;
  `deleteDraft` only removes a message in the drafts folder or flagged
  `\Draft`, by UID EXPUNGE (or a move to Trash without UIDPLUS).
- **Send:** one SMTP submission with the explicit envelope (Bcc only there),
  no retries. A definite server reply before or after DATA => `rejected`
  (4xx `transient`, 5xx `permanent`, 530/535 `auth`); TLS/auth/policy failures
  before any data => `rejected`; connection loss or timeout after the message
  data was handed over and before the final reply => `unknown`
  (`ambiguous`). On acceptance the Sent copy is appended once (`appended`),
  unless the provider saves it (`provider`); a failed append yields `none`
  and never fails the send. The draft is removed after acceptance
  (best-effort).
- **waitForChanges:** IDLE on a dedicated INBOX connection (EXAMINE),
  re-issued every 25 minutes, reconnect with jittered exponential backoff,
  abortable; rejects with `unsupported` when the server lacks IDLE so the
  engine polls.
- **Connections:** at most two IMAP connections (primary, serialized by a
  mutex; IDLE) and one short-lived SMTP connection per send. Every operation
  has a timeout; abort and timeout drop the connection. Read-only operations
  are retried once on a fresh connection if the server had closed the old
  one; writes never are.

## Presets

Verified on 2026-11-30 against the provider's own help pages. Status is
`implemented` for all provider presets (not exercised against the real
service) and `fixture-tested` for Custom.

| id         | IMAP                        | SMTP                          | auth                    | official source                                                                                                |
| ---------- | --------------------------- | ----------------------------- | ----------------------- | -------------------------------------------------------------------------------------------------------------- |
| `icloud`   | imap.mail.me.com:993 TLS    | smtp.mail.me.com:587 STARTTLS | app password            | https://support.apple.com/en-us/102525                                                                         |
| `fastmail` | imap.fastmail.com:993 TLS   | smtp.fastmail.com:465 TLS     | app password            | https://www.fastmail.help/hc/en-us/articles/1500000278342-Server-names-and-ports                               |
| `yahoo`    | imap.mail.yahoo.com:993 TLS | smtp.mail.yahoo.com:465 TLS   | app password            | https://help.yahoo.com/kb/SLN4075.html                                                                         |
| `aol`      | imap.aol.com:993 TLS        | smtp.aol.com:465 TLS          | app password            | https://help.aol.com/articles/how-do-i-use-other-email-applications-to-send-and-receive-my-aol-mail (see note) |
| `zoho`     | imap.zoho.com:993 TLS       | smtp.zoho.com:465 TLS         | app password / password | https://www.zoho.com/mail/help/imap-access.html                                                                |
| `zoho-pro` | imappro.zoho.com:993 TLS    | smtppro.zoho.com:465 TLS      | app password / password | https://www.zoho.com/mail/help/imap-access.html                                                                |
| `gmx`      | imap.gmx.com:993 TLS        | mail.gmx.com:465 TLS          | password                | https://support.gmx.com/pop-imap/imap/server.html                                                              |
| `mail-com` | imap.mail.com:993 TLS       | smtp.mail.com:465 TLS         | password                | https://support.mail.com/pop-imap/imap/server.html                                                             |
| `custom`   | user supplied               | user supplied                 | password / app password |                                                                                                                |

Notes:

- AOL: the help page renders client-side and could not be read directly; the
  values come from that official page's indexed content. Re-check before
  promoting the preset.
- Zoho: only the zoho.com data center hosts are listed. Zoho's page says
  servers depend on the account's data center and are shown under "Server
  Configuration Details"; regional hosts (EU, IN, AU, ...) could not be
  verified from an official page and are therefore left to the Custom entry.
- GMX: only gmx.com accounts (support.gmx.com). gmx.net/.de were not verified.
- No consulted page states that SMTP submissions are saved to Sent
  automatically, so `automaticSentCopy` is false for every preset (a duplicate
  is recoverable, a missing Sent copy is not).
- Gmail and Microsoft accounts use their API adapters and have no preset here.
- Presets never suggest disabling two-factor authentication or Advanced Data
  Protection, and never ask for a primary password where an app-specific
  password is required.

## Supported server features

Required: IMAP4rev1, LOGIN or AUTHENTICATE PLAIN over TLS. Used when present:
MOVE, UIDPLUS (COPYUID, APPENDUID, UID EXPUNGE), CONDSTORE (HIGHESTMODSEQ,
CHANGEDSINCE), IDLE, SPECIAL-USE / XLIST, ENABLE, ID, NAMESPACE, LITERAL+,
SASL-IR. Not used: QRESYNC, ESEARCH, COMPRESS, BINARY, server-side search,
OAuth2 (XOAUTH2), multiple namespaces, IMAP4rev2-only servers that do not
also advertise MOVE/UIDPLUS explicitly (treated as lacking them).

## Licenses

| package      | license |
| ------------ | ------- |
| `imapflow`   | MIT     |
| `nodemailer` | MIT-0   |
| `zod`        | MIT     |
