# offtray-provider-imap

Generic IMAP + SMTP provider adapter for Offtray: `ProviderAdapter`
(`kind` `imap-smtp`, folders model, no native threads), the
`ImapSmtpProviderFactory`, the endpoint/SSRF policy, a step-by-step
connection test and verified provider presets. Among workspace crates it
depends only on `offtray-contracts` and `offtray-tls`.

Status: **fixture-tested** against the fake IMAP server and SMTP sink of
`packages/testing-protocols` (driven through `offtray-testkit-protocols`)
with the real client code paths, and passing the shared adapter conformance
suite for a full-featured and a minimal server profile. **Nothing here has
been tested against a live provider.**

## Crate choices

| crate                                                                       | license           | why                                                                                                                                                                                                                                                                    |
| --------------------------------------------------------------------------- | ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `async-imap` 0.12                                                           | MIT OR Apache-2.0 | Maintained (Delta Chat, release 2026-09), Tokio, **bring-your-own stream** (`Client::new(stream)`), UID commands, IDLE with timeout, raw `run_command` + `read_response`.                                                                                              |
| `imap-proto` 0.17                                                           | MIT OR Apache-2.0 | async-imap's parser; used directly to read responses (COPYUID, APPENDUID, HIGHESTMODSEQ, ENVELOPE, BODYSTRUCTURE).                                                                                                                                                     |
| `async-smtp` 0.10                                                           | MIT OR Apache-2.0 | Delta Chat's SMTP client: BYO stream, `starttls()` hands the plaintext stream back for **our** TLS upgrade, typed MAIL/RCPT/DATA/AUTH commands and reply parsing, one command at a time (so "rejected before the data" and "lost after the data" are distinguishable). |
| `mail-parser` 1.0                                                           | Apache-2.0 OR MIT | Decodes RFC 2047 encoded words and RFC 5322 dates in ENVELOPE fields.                                                                                                                                                                                                  |
| `async-channel` 2                                                           | Apache-2.0 OR MIT | Only to collect the pre-auth CAPABILITY response from async-imap.                                                                                                                                                                                                      |
| `base64`, `bytes`, `serde(_json)`, `tokio`, `tracing`, `async-trait`, `log` | MIT/Apache-2.0    |                                                                                                                                                                                                                                                                        |

Rejected: **`imap-next`/`imap-client`** (imap-client pins `tokio-rustls`
with `ring` and its own `rustls-platform-verifier` setup; both sit on the
`imap-codec 2.0.0-alpha` pre-release); **`mail-send`** (the best SMTP API,
but it unconditionally depends on `rustls-platform-verifier`, which pulls
`webpki-root-certs` (CDLA-Permissive-2.0) for wasm32, so `cargo deny` fails);
**`lettre`** (no way to give STARTTLS our own `ClientConfig`: its TLS
parameters are built from its own provider and root store, and the stream
cannot be taken back after `STARTTLS`).

### Library gaps found, and the guards

- **async-imap's streaming helpers ignore the tagged status and EOF.**
  `uid_search`, `uid_fetch`, `list`, `uid_store`, `uid_expunge` end at the
  tagged response without checking `OK`/`NO`/`BAD`, and treat a closed
  connection as the end of the results: a refused LIST would look like "no
  folders" (and sync would remove every mailbox), a dropped FETCH like a
  short result. `ImapSession` therefore runs every command through
  `run_command` and its own `read_response` loop that checks the tagged
  status and treats EOF as a lost connection (`src/imap.rs`, `command`).
  SELECT/EXAMINE are handled the same way.
- **No plain EXPUNGE or CLOSE.** async-imap never issues commands on its
  own (checked in 0.12.0: `uid_mv` sends only `UID MOVE`, nothing falls back
  to `EXPUNGE`). `ImapSession` has no method that issues them, and the raw
  command path refuses both verbs (`imap:guard`). Every adapter test asserts
  via the fake's log that no flag-setting FETCH, no plain EXPUNGE and no
  CLOSE was issued.
- **Transcript logging.** async-imap logs every protocol line at `log`
  `trace` (including `LOGIN` arguments); async-smtp logs every command and
  reply at `log` `debug` (including `AUTH` responses, addresses and message
  data). This crate enables `log`'s `max_level_info` and
  `release_max_level_info` features, which compile `log` debug/trace calls
  out of the **whole binary**. `tracing` is unaffected (the server logs with
  `tracing`); only `log`-based debug output of other crates is lost. A test
  (`tests/logs.rs`) bridges `log` into `tracing` at TRACE level and checks
  that password, address, subject and folder name never appear.
- **Unbounded reply lines.** Neither library bounds a single response line;
  a hostile server could grow memory until the operation timeout (300 s
  default) fires. Accepted for now (see limitations).

## Public API

```rust
pub struct ImapSmtpProviderFactory;                 // ProviderFactory
impl ImapSmtpProviderFactory {
    pub fn new() -> Self;
    pub fn with_runtime(runtime: RuntimeOptions) -> Self;   // resolver, timeouts, keepalive, ...
    pub fn build_adapter(&self, ctx: &AdapterContext) -> Result<ImapSmtpAdapter, ProviderError>;
    pub async fn run_test(&self, settings: &ImapSmtpSettings, preset_id: Option<&str>,
                          cancel: &CancellationToken) -> AccountTestResult;
}
pub struct ImapSmtpAdapter;                         // ProviderAdapter
pub struct ImapSmtpConfig { version, imap, smtp, username, smtp_username, imap_username_form,
                            email_address, display_name, preset_id, allow_private_network,
                            extra_ca_pem }                       // persisted, no secrets
pub struct ImapSmtpCredentials { password }         // secret store: {"password": "..."}
pub struct RuntimeOptions { resolver, timeouts, idle_keepalive, reconnect_backoff,
                            flag_poll_limit, assume_automatic_sent_copy }      // code-level only
pub struct Timeouts { connect, operation, smtp_command, smtp_data }
pub mod endpoint { Resolver, SystemResolver, ResolveError, resolve_endpoint, classify,
                   normalize_host, check_port, AddressClass, EndpointRole, ValidatedEndpoint }
pub mod keys { mailbox_key, mailbox_path, message_key, parse_message_key, MessageLocation }
pub mod presets { presets, preset_by_id, is_public_preset, CUSTOM_PRESET_ID,
                  username_guidance, UsernameGuidance, UsernameForm, DerivedUsernames }
pub const PRIMARY_IDENTITY_KEY: &str = "primary";
pub fn unknown_capabilities(automatic_sent_copy: bool) -> ProviderCapabilities;
```

## Security rules

**Transport.** Implicit TLS or mandatory STARTTLS only, through
`offtray-tls` (TLS 1.2+, `X25519MLKEM768` > `X25519` > `secp256r1`,
verification always on, extra PEM CAs the only customization). No plaintext
mode, no credentials before TLS: STARTTLS is sent before any CAPABILITY or
AUTH; a server that refuses it, or does not offer it (SMTP), is a `tls`
failure. Bytes that arrive after the STARTTLS reply are discarded (IMAP) or
make the connection fail (SMTP, `tls:starttls-injection`). A plaintext
`PREAUTH` greeting is refused. The TCP connection goes to the validated
address; the certificate is verified against the configured host name.

**Endpoint policy (before any connection).**

- Ports: IMAP 993 (TLS) / 143 (STARTTLS), SMTP 465 (TLS) / 587 (STARTTLS),
  security must match the port. Port 25 never.
- Hosts: DNS names only by default (ASCII; IDN must be entered as
  punycode). IP literals need private-network approval; decimal, hex, octal
  and shorthand IPv4 spellings and IPv6 zone ids are always refused;
  `localhost` names refused.
- The name is resolved once (injectable `Resolver`, default
  `tokio::net::lookup_host`); **every** address must be public: loopback,
  RFC 1918, CGNAT, link-local, unique-local, site-local, multicast,
  unspecified, broadcast, documentation, reserved ranges, IPv4-mapped /
  compatible / NAT64 / 6to4 embeddings and cloud metadata addresses
  (169.254.169.254, 100.100.100.200, 168.63.129.16, 192.0.0.192,
  fd00:ec2::254) are refused. IPv4 is preferred among valid addresses.
- `allow_private_network` (explicit owner approval) lifts the private-address
  rule and the port restriction only. Metadata, unspecified, multicast,
  broadcast, documentation and reserved addresses and port 25 stay blocked;
  TLS is unchanged. Public presets never get it (nor extra CAs), and their
  own servers are used even if a stored config says otherwise.
- Failures are `permanent` with `policy:<rule>` diagnostics (DNS failures
  `transient`, unknown names `permanent`).

**Logging.** Operation categories, counts and codes only. Errors carry fixed
display-safe messages and short code diagnostics (`imap:NO:LIMIT`,
`smtp:550`, `tls:cert-expired`, `policy:address-loopback`); library error
text is never formatted into them. EHLO is `[127.0.0.1]`.

## Behaviour

- **Capabilities** (after `connect`; nothing promised before):
  `move` = MOVE or UIDPLUS; `archive`/`trash`/`spam` need that and the
  folder; `copy` = UIDPLUS (a copy is offered only when COPYUID reports its
  key); `server_drafts` = drafts folder and UIDPLUS (ADR 0019);
  `push` = IDLE; `incremental_sync` = `condstore` or `uid-poll`;
  `automatic_sent_copy` from the preset; no native threads, server search,
  folder creation or send-as.
- **Authentication:** `AUTHENTICATE PLAIN` when advertised, else `LOGIN`
  (refused under `LOGINDISABLED`); SMTP `AUTH PLAIN`, then `LOGIN`. IMAP
  signs in as `username`, SMTP as `smtpUsername` when given, else
  `username`. After login, `ENABLE CONDSTORE` when CONDSTORE and ENABLE are
  advertised.
- **User names** (`setup` and the connection test): a request may carry
  `imapUsernameFallback` only when the client derived `username` from a
  preset's guidance (the owner typed nothing); it must be the full address
  whose name part is `username` (at setup, equal to `emailAddress`), else
  `setup:username-fallback` before any connection. If the first IMAP sign-in
  fails with category `auth`, the fallback is tried **once** on a fresh
  connection; nothing else is retried, and never more than two attempts.
  Both rejected => one `auth` error (`imap:auth:both-forms`). The name that
  worked is stored as `username`, with `imapUsernameForm` = `local-part` or
  `email-address` (absent for a typed name), and
  the test's `imap_auth` step message names the form, never the address. A
  typed user name is never altered or retried. `smtpUsername` is stored only
  when it differs from the stored `username`. Configs written before these
  fields existed load unchanged (`tests/usernames.rs`). The runtime adapter
  never retries sign-in with another name.
- **Mailboxes:** `LIST "" "*"` with SPECIAL-USE attributes. Without
  SPECIAL-USE (or XLIST) a short English name map (`FALLBACK_NAMES`) applies
  to top-level folders or `INBOX<delim><name>`, exact case-insensitive, each
  role once. Display names are decoded from modified UTF-7.
- **Keys:** mailbox key = base64url of the server's wire name (stable,
  round-trips without re-encoding); message key =
  `<mailboxKey>:<UIDVALIDITY>:<UID>`, never Message-ID.
- **Pull-based sync** (`sync.rs`): the cursor (JSON) holds per folder
  `{UIDVALIDITY, baseline UIDNEXT, HIGHESTMODSEQ, reported UID set (ranges),
initial-window marker, re-poll offset, remembered flags (no CONDSTORE)}`
  plus the pass in progress (folder queue, stage, resume points), so each
  call resumes exactly where the previous batch ended, mid-folder included.
  A pass reports mailbox structure first (removals, upserts, resets of
  folders that became unselectable; rename = remove + upsert), then walks
  folders inbox first, junk and trash last. Per folder: EXAMINE (never
  SELECT); a new folder state records its baseline before listing mail, so
  mail arriving mid-sync is caught by the "new" stage. Stages: initial
  window newest first within `since` (searched in adaptive UID windows; SEARCH
  SINCE is day-granular, so the exact bound is applied to INTERNALDATE),
  metadata only (`UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE
BODY.PEEK[HEADER.FIELDS (REFERENCES IN-REPLY-TO)]`), at most 100 UIDs per
  FETCH; new UIDs at or above the baseline; flags via
  `CHANGEDSINCE` (CONDSTORE) or a bounded re-poll (newest half plus a
  rotating window, `flag_poll_limit`, reporting only changes against the
  remembered flags); removals by UID-set comparison. UIDVALIDITY change =>
  `mailbox_reset`, fresh start. Unparseable cursor => `invalid_cursor`.
  Batches never exceed `batch_size` (capped at 1000).
- **fetch_raw:** EXAMINE + `UID FETCH n (UID BODY.PEEK[])`; `not_found` when
  the folder, UID or UIDVALIDITY is gone.
- **Mutations** (per-item outcomes; never retried): `set_flags` via
  `UID STORE +/-FLAGS.SILENT` (noop when already set); archive / restore /
  trash / spam / move via `UID MOVE`, else `UID COPY` + `\Deleted` +
  `UID EXPUNGE` of exactly those UIDs; `new_key` from COPYUID (none without
  it); `add_mailbox` = `UID COPY` (needs UIDPLUS); a missing capability or
  folder, and `remove_mailbox`, are whole-request `unsupported` errors that
  change nothing. Repeating a move with the old keys yields `not_found`, in
  the target folder `noop`.
- **Drafts:** `APPEND (\Draft \Seen)` with APPENDUID, else located by
  Message-ID; replace = append, then delete the old one; delete only a
  message in Drafts or flagged `\Draft`, by `UID EXPUNGE` of that UID, never
  a plain EXPUNGE or a move. Without UIDPLUS `server_drafts` is false and
  save and delete are refused as `unsupported`; drafts then stay local.
- **Send:** identity `primary` and the account's address only (else
  `rejected`, nothing connected); one submission, explicit envelope (Bcc
  only there), never retried. Refusal or loss before the end-of-data marker
  => `rejected` (4xx `transient`, 5xx `permanent`, 530/534/535 `auth`,
  TLS failures `tls`); loss or timeout after it => `unknown` (`ambiguous`;
  cancellation is not honoured past that point, the data timeout is);
  partially refused recipients => `accepted` with `rejected_recipients`.
  Sent copy appended once (`appended`) unless the provider saves it
  (`provider`); a failed append gives `none` and never fails the send; the
  draft is removed after acceptance (best effort). Message data must be
  7-bit or UTF-8.
- **wait_for_changes:** IDLE on a dedicated INBOX connection (EXAMINE).
  Returns `Changed` on any untagged update, `Quiet` after `idle_keepalive`
  (default 25 min; the connection stays and the next call re-issues IDLE),
  `Unsupported` without IDLE. A connection that was just opened, the first
  one or a replacement for a lost one (jittered exponential backoff,
  1 s .. 60 s), is reported as `Changed` once: mail that arrived before it
  selected the mailbox is never announced on it, so one sync catches up.
  Cancellation drops the IDLE connection at once.
- **Connections:** one primary IMAP connection used serially (folder
  selection never interleaves), one IDLE connection, one short-lived SMTP
  connection per send. Every operation has a timeout and honours
  cancellation (both drop the connection); read-only operations are retried
  once on a fresh connection when the server had closed the old one;
  mutations, appends and sends never are. `disconnect` logs out both
  connections.
- **Identity:** one identity, `primary`, the account address;
  `provider_confirmed` is true when the SMTP login name is that address (the
  closest confirmation IMAP/SMTP offers).

## Idle footprint

`tests/idle_footprint.rs` (ignored by default) parks a connected adapter in
IDLE and measures the test process' CPU time with `ps`. Measured on
2026-11-30 on the development Mac (Apple silicon, debug build, Tokio
multi-thread runtime with two workers): **0.00 s CPU over 300 s parked**
(below `ps`' 10 ms resolution, i.e. < 0.004 % of one core); the fake server
saw exactly one IDLE and no other command in that time. While parked the only
timer is the IDLE keepalive (25 min). The Node fake's own CPU is not counted.

```sh
OFFTRAY_IDLE_SECS=300 cargo test -p offtray-provider-imap --test idle_footprint -- --ignored --nocapture
```

## Presets

Verified on 2026-11-30 against the provider's own help pages (carried over
from the legacy adapter's verification on that date). Status `implemented`
for provider presets (never exercised against the real service),
`fixture-tested` for Custom; `automatic_sent_copy: false` everywhere (no
consulted page says SMTP submissions are saved to Sent; a duplicate is
recoverable, a missing copy is not).

| id         | IMAP                        | SMTP                          | auth                    | source                                                                           |
| ---------- | --------------------------- | ----------------------------- | ----------------------- | -------------------------------------------------------------------------------- |
| `icloud`   | imap.mail.me.com:993 TLS    | smtp.mail.me.com:587 STARTTLS | app password            | https://support.apple.com/en-us/102525                                           |
| `fastmail` | imap.fastmail.com:993 TLS   | smtp.fastmail.com:465 TLS     | app password            | https://www.fastmail.help/hc/en-us/articles/1500000278342-Server-names-and-ports |
| `yahoo`    | imap.mail.yahoo.com:993 TLS | smtp.mail.yahoo.com:465 TLS   | app password            | https://help.yahoo.com/kb/SLN4075.html                                           |
| `zoho`     | imap.zoho.com:993 TLS       | smtp.zoho.com:465 TLS         | app password / password | https://www.zoho.com/mail/help/imap-access.html                                  |
| `zoho-pro` | imappro.zoho.com:993 TLS    | smtppro.zoho.com:465 TLS      | app password / password | https://www.zoho.com/mail/help/imap-access.html                                  |
| `gmx`      | imap.gmx.com:993 TLS        | mail.gmx.com:465 TLS          | password                | https://support.gmx.com/pop-imap/imap/server.html                                |
| `mail-com` | imap.mail.com:993 TLS       | smtp.mail.com:465 TLS         | password                | https://support.mail.com/pop-imap/imap/server.html                               |
| `custom`   | user supplied               | user supplied                 | password / app password |                                                                                  |

- **AOL is not listed.** Its official help pages
  (help.aol.com, including the IMAP and third-party-app articles) render
  client-side and returned no content when fetched on 2026-11-30; the only
  readable sources were third-party guides, and one official page title
  points at a different host (`export.imap.aol.com`). Without an official
  readable source the preset stays out (use Custom).
- Zoho: zoho.com data center hosts only; other regions use Custom.
- GMX: gmx.com only (gmx.net/.de not verified).
- **User-name guidance** (`presets::username_guidance`): only `icloud`
  has one: IMAP the name part, then the full address once; SMTP the full
  address, as Apple's page (read 2026-11-30) documents. The web UI mirrors
  this table (`apps/web/src/features/settings/usernames.ts`) and derives the
  names; the guidance is not part of the HTTP preset object. Not live-tested.
- No Gmail or Microsoft presets (they use their API adapters). Notes never
  suggest disabling two-factor authentication or iCloud Advanced Data
  Protection.

## Supported server features

Required: IMAP4rev1, AUTHENTICATE PLAIN or LOGIN over TLS, UIDVALIDITY.
Used when present: MOVE, UIDPLUS (COPYUID, APPENDUID, UID EXPUNGE),
CONDSTORE (HIGHESTMODSEQ, CHANGEDSINCE, ENABLE), IDLE, SPECIAL-USE/XLIST
attributes. Not used: QRESYNC/VANISHED, ESEARCH, COMPRESS, BINARY,
LITERAL+, NAMESPACE (LIST from the root only), server-side search, OAuth2 /
XOAUTH2, UTF8=ACCEPT, folder creation, NOTIFY, METADATA, keywords beyond the
four system flags reported.

## Tests

`cargo test -p offtray-provider-imap` (Node 24 and `pnpm install` needed for
the fakes; `OFFTRAY_SKIP_PROTOCOL_TESTS=1` skips them visibly):

- `connect.rs`: TLS info incl. `X25519MLKEM768`, STARTTLS before AUTH,
  capability matrix (full, no MOVE, no MOVE+UIDPLUS, no CONDSTORE, no IDLE,
  no SPECIAL-USE, minimal), fallback role names, modified UTF-7 and
  hierarchy, auth/throttle/UNAVAILABLE mapping, TLS negatives (expired,
  wrong host name, untrusted CA, self-signed, STARTTLS not offered,
  plaintext-only, P-384-only, TLS 1.0/1.1-only) fail closed with `tls` and no
  credentials sent, private CA only with `extra_ca_pem`, classical fallback,
  connection test steps.
- `sync.rs`: completeness, order, metadata only, `since`, resumability from
  every cursor and with batch size 1, mid-sync arrivals, incremental
  new/flags/removals with and without CONDSTORE, bounded re-poll,
  UIDVALIDITY reset, folder rename/delete, invalid cursors, not-connected,
  retry of one dropped read, dropped connection mid-sync => `transient` and
  resumable, prompt cancellation, `fetch_raw`.
- `mutate_send.rs`: every mutation incl. the no-MOVE fallback and the
  `unsupported` refusal, idempotence, copies, drafts (`\Draft \Seen`, only
  the replaced UID expunged, a failed removal finished by a retry, no
  UIDPLUS => refused), send (Bcc only in the
  envelope, dot-stuffing, Sent copy once / `provider`), SMTP rejection
  classes, `unknown` after data without retry, partial recipients, SMTP auth
  failure, timeouts, IDLE (signal, cancel, unsupported, keepalive, reconnect).
- `policy.rs`: endpoint matrix, presets, factory `setup` and
  `create_adapter`.
- `usernames.rs`: iCloud guidance; old configs still load; name-part-only
  and full-address-only servers (one retry, form recorded and reported);
  both rejected (exactly two IMAP attempts in the fake's auth log); wrong
  password (two attempts, no more); SMTP signing in with the separate user
  name (the sink's auth log); typed user names never altered or retried;
  malformed fallbacks refused before connecting.
- `logs.rs`: no secrets or content in logs at TRACE.
- `conformance.rs`: the shared conformance suite for `imap_full` and
  `imap_minimal`.
- `idle_footprint.rs` (ignored): idle CPU measurement.

Every test that talks to the fake asserts at the end that no flag-setting
FETCH, plain EXPUNGE or CLOSE was issued and that no message got `\Seen`
from a fetch.

## Known limitations

- Single namespace; folders are listed from the root.
- Non-ASCII host names must be entered as punycode.
- `add_mailbox` (copy) is not idempotent: a retried copy makes a second copy.
- Without CONDSTORE, flag changes outside the re-poll window are found only
  as the window rotates (bounded by `flag_poll_limit` per pass).
- Message data for SMTP must be 7-bit or UTF-8 (no 8BITMIME parameter is
  sent; servers generally accept 8-bit UTF-8).
- Reply lines are not length-bounded by the protocol libraries.
- The DNS resolver cannot tell "no such name" from "try again"; both are
  `transient` with the system resolver.
