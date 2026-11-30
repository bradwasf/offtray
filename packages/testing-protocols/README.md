# @offtray/testing-protocols

Test-only protocol fakes: a fake IMAP server, an SMTP sink and a
throwaway test PKI, usable in-process from TypeScript or as a child process
controlled over JSON lines from any language (see "Control CLI"). Everything listens on `127.0.0.1` with an ephemeral port
and is generated at runtime; no keys, certificates, real hostnames, real mail
or credentials are stored in the repository. Not for production use.

## Public API

```ts
import {
  createTestPki, // throwaway CA + server certificate (and defective variants)
  startFakeImapServer,
  FakeImapServer,
  DEFAULT_IMAP_CAPABILITIES,
  THROTTLE_LIMIT,
  throttleBackoff, // ready-made fault actions
  startFakeSmtpServer,
  FakeSmtpServer,
  syntheticMessage, // tiny RFC 5322 builder using reserved domains
  encodeMailboxName,
  decodeMailboxName, // modified UTF-7
} from '@offtray/testing-protocols';
```

### Test PKI

`createTestPki({ hostnames, variant })` returns `{ caCertPem, serverKeyPem,
serverCertPem }`. Clients trust `caCertPem` explicitly; the system trust store
is never touched. Variants for negative tests:

| variant          | what is wrong                              | Node error code                   |
| ---------------- | ------------------------------------------ | --------------------------------- |
| `valid`          | nothing                                    |                                   |
| `expired`        | expired yesterday                          | `CERT_HAS_EXPIRED`                |
| `wrong-hostname` | issued for `unrelated.example.invalid`     | `ERR_TLS_CERT_ALTNAME_INVALID`    |
| `untrusted-ca`   | signed by a CA other than the returned one | `UNABLE_TO_VERIFY_LEAF_SIGNATURE` |
| `self-signed`    | self-signed leaf                           | `DEPTH_ZERO_SELF_SIGNED_CERT`     |

Keys are ECDSA P-256 generated with the `selfsigned` package (MIT).

### Fake IMAP server

```ts
const imap = await startFakeImapServer({
  tls: { mode: 'implicit' | 'starttls', key, cert, maxVersion?, minVersion?, ecdhCurve? } | { mode: 'plaintext' },
  users: [{ username, password }],
  capabilities: [...], // default DEFAULT_IMAP_CAPABILITIES
  loginDisabledBeforeTls: true, // default for starttls: LOGINDISABLED before STARTTLS
  delimiter: '/',
});
```

Default folders: `INBOX`, `Sent`, `Drafts`, `Archive`, `Trash`, `Junk` (with
SPECIAL-USE attributes).

**Control API** (acts as "another client" and notifies selected sessions):
`addMessage`, `removeMessage`, `setFlags`, `createFolder`, `renameFolder`,
`deleteFolder`, `bumpUidValidity` (renumbers UIDs; sessions with that folder
selected get `BYE`), `setCapabilities` / `disableCapability` /
`enableCapability`, `setPassword`, `dropConnections`, `responseDelayMs`,
`messages(folder)`, and the underlying `store`.

**Fault injection:** `injectFault({ command, match?, times?, action })` where
`action` is one of:

- `{ type: 'respond', status: 'NO' | 'BAD', code?, text? }` (auth failures,
  `[LIMIT]`, `[UNAVAILABLE]`, ...; `THROTTLE_LIMIT` and `throttleBackoff(ms)`
  are ready-made throttling responses),
- `{ type: 'bye' }`,
- `{ type: 'drop', afterUntagged? }` (cut the connection immediately or after
  N untagged responses, i.e. mid-command),
- `{ type: 'delay', ms }`.

**Assertions:** `commandLog` / `commands(name)` (LOGIN and AUTHENTICATE
arguments are redacted, literals logged as `{size}`), `authLog`,
`flagSettingFetches()` (FETCH of `BODY[...]`, `BINARY[...]`, `RFC822`,
`RFC822.TEXT`), `seenByFetch` (ground truth: messages whose `\Seen` was set by
a fetch), `globalExpunges()` (plain `EXPUNGE` and `CLOSE`), `connectionCount`.

**Implemented subset** (enough for `imapflow` to work unmodified):

- Greeting with CAPABILITY; CAPABILITY, NOOP, CHECK, LOGOUT, ID, NAMESPACE,
  ENABLE (CONDSTORE only).
- Implicit TLS, STARTTLS (buffered pre-handshake input is discarded),
  plaintext mode for negative tests; LOGINDISABLED before TLS.
- LOGIN, AUTHENTICATE PLAIN with and without SASL-IR.
- LIST / LSUB with `%`/`*` patterns, `\HasChildren`/`\HasNoChildren`,
  `\Noselect`, SPECIAL-USE attributes; modified UTF-7 names; STATUS
  (MESSAGES, RECENT, UIDNEXT, UIDVALIDITY, UNSEEN, HIGHESTMODSEQ).
- SELECT / EXAMINE (FLAGS, PERMANENTFLAGS, EXISTS, UIDVALIDITY, UIDNEXT,
  HIGHESTMODSEQ, READ-WRITE/READ-ONLY), `(CONDSTORE)` select parameter.
- FETCH / UID FETCH: UID, FLAGS, INTERNALDATE, RFC822.SIZE, ENVELOPE,
  BODYSTRUCTURE, BODY, MODSEQ, `BODY[...]` and `BODY.PEEK[...]` with sections
  `''`, `HEADER`, `HEADER.FIELDS (..)`, `HEADER.FIELDS.NOT (..)`, `TEXT`,
  `MIME`, numeric part paths and partial `<o.n>`; RFC822, RFC822.HEADER,
  RFC822.TEXT; ALL/FAST/FULL macros; `(CHANGEDSINCE n)`. Non-PEEK body
  fetches set `\Seen` on read-write selections, as a real server does.
- SEARCH / UID SEARCH: ALL, flag keys, KEYWORD, BEFORE/ON/SINCE,
  SENT*, LARGER/SMALLER, FROM/TO/CC/BCC/SUBJECT/HEADER/BODY/TEXT, UID sets,
  sequence sets, NOT, OR, parenthesized groups, MODSEQ. `n:*` with `n` above
  the highest UID matches the highest UID (RFC 3501 behaviour clients must
  handle).
- STORE / UID STORE: FLAGS, +FLAGS, -FLAGS, `.SILENT`, `(UNCHANGEDSINCE n)`
  with `[MODIFIED ...]`.
- COPY / UID COPY and MOVE / UID MOVE with `COPYUID` (UIDPLUS), `TRYCREATE`.
- APPEND with flags and date, `APPENDUID`; synchronizing literals and
  LITERAL+.
- EXPUNGE, UID EXPUNGE (UIDPLUS), CLOSE (expunges), UNSELECT.
- CREATE, DELETE, RENAME (not INBOX), SUBSCRIBE, UNSUBSCRIBE.
- IDLE with untagged EXISTS / EXPUNGE / FETCH pushes; the same updates are
  delivered to non-idle sessions at the next command (flag updates are
  deferred out of FETCH/STORE/SEARCH responses).
- Every command checks the advertised capabilities, so disabling MOVE,
  UIDPLUS, CONDSTORE, IDLE, SPECIAL-USE, NAMESPACE, ENABLE or UNSELECT makes
  the server behave as one without it.

**Not implemented:** QRESYNC and VANISHED, ESEARCH / SEARCH RETURN,
LIST-EXTENDED / LIST-STATUS selection and return options (ignored), BINARY,
COMPRESS, UTF8=ACCEPT, OBJECTID, keywords beyond storing them, quota, ACL,
METADATA, NOTIFY, SORT/THREAD, CONDSTORE on SEARCH entry names (accepted but
ignored), multiple namespaces, RENAME of INBOX, `\Recent` semantics (always
0), charset-aware search (substring on raw bytes), MIME parsing beyond what
ENVELOPE / BODYSTRUCTURE need for synthetic messages.

### SMTP sink

Built on `smtp-server` (MIT-0). `startFakeSmtpServer({ tls, users })` with
implicit TLS, STARTTLS or plaintext (STARTTLS hidden, for negative tests). AUTH
(PLAIN, LOGIN) is required; it is refused before TLS except in plaintext mode,
where it is accepted so a test can prove the client never sends it.

- `messages`: `{ mailFrom, rcptTo, raw, user, secure, finalReplySent }`.
- `authLog` (never the password), `connectionCount`, `dropConnections()`.
- `faults`: `mailFrom`, `rcptTo` (optionally per recipient), `data` replies
  (`{ code: 4xx | 5xx }`), `dropAfterData` (accept the full message, then cut
  the connection before the final reply: the ambiguous case),
  `dropDuringData`, `delayMs` (every MAIL/RCPT/DATA reply), `dataReplyDelayMs`.
- `tls` accepts `minVersion` / `maxVersion` / `ecdhCurve` constraints.

## Control CLI for other languages (Rust adapter tests)

`src/cli.ts` runs the fakes in one process and exposes every control surface
of the in-process API over **newline-delimited JSON on stdin and stdout**, so a
test in any language can use the fakes as a child process without
re-implementing them.

```sh
# from the repository root
node --import tsx packages/testing-protocols/src/cli.ts
# or
corepack pnpm --filter @offtray/testing-protocols cli
```

The process needs only Node 24 and an installed workspace. It listens on
`127.0.0.1` with ephemeral ports (the ports are returned by the start methods),
keeps everything in memory, and writes nothing to disk. Spawn it with piped
stdin, stdout and stderr; read stderr or discard it, but never let its pipe
fill up.

### Framing

- One JSON object per line, UTF-8, terminated by `\n`. A line never contains a
  raw newline (JSON escapes it). Blank lines are ignored.
- **stdout carries only reply lines.** Diagnostics (`[fakes] ready`, shutdown
  notes, swallowed socket errors) go to stderr and are free-form.
- Request: `{ "id": <number|string>, "method": "<name>", "params": { ... } }`.
  `params` may be omitted (same as `{}`). `id` is echoed back unchanged.
- Success: `{ "id": 1, "ok": true, "result": { ... } }`. `result` is always an
  object.
- Failure: `{ "id": 1, "ok": false, "error": { "code": "...", "message": "..." } }`.
  `id` is `null` when the request line was not parseable or had no valid `id`.
- Requests are executed **strictly in order** and replies are written in the
  same order, one per non-blank request line, so a simple client may send a
  request and wait for the next line. A client may also pipeline.
- The process starts accepting immediately (stdin is buffered by the OS); there
  is no hello line. Send `ping` if you want a readiness check.
- **Shutdown:** closing stdin (or SIGINT/SIGTERM) stops every server, releases
  every port and exits with code 0. A request still running is finished first.
- A malformed line never crashes the process: it gets an error reply and the
  next line is processed normally.

Error `code` values: `parse_error` (not JSON), `invalid_request` (not an
object, bad or missing `id`, bad or missing `method`), `unknown_method`,
`invalid_params`, `not_found` (unknown server or PKI handle), `failed` (the
operation itself failed, for example "no folder" or a listen error; `message`
says why).

### Conventions

- **Handles.** `pki.create` returns a `pki` handle (`pki-N`), `imap.start` and
  `smtp.start` return a `server` handle (`imap-N` / `smtp-N`), and
  `imap.injectFault` returns a `faultId` (`fault-N`). The counter is shared and
  never reused, even after `reset`. Methods other than the start methods take
  `server` (required). Several servers can run at once.
- **Binary data is standard base64** with padding and no line breaks, in
  fields named `rawBase64`. Messages must be complete RFC 5322 text; bare LF is
  not converted for base64 input.
- **TLS object** (`tls`, required by both start methods):
  `{ "mode": "implicit" | "starttls" | "plaintext", "pki": "pki-1", "minVersion"?, "maxVersion"?, "ecdhCurve"? }`.
  `pki` is required unless the mode is `plaintext`. `minVersion` and
  `maxVersion` are `TLSv1`, `TLSv1.1`, `TLSv1.2` or `TLSv1.3`; `ecdhCurve` is
  an OpenSSL group list such as `P-384`. Private keys never leave the process;
  clients trust only the CA PEM returned by `pki.create`. Verify against a
  host name that is in the PKI's `hostnames` (default `imap.example.test` and
  `smtp.example.test`, so pass that as the TLS server name; the connection
  address is `127.0.0.1`).
- **Credentials.** `users` is `[{ "username", "password" }]`. The default, when
  omitted, is `user@example.test` / `app-password-1` for both servers.
- **Special-use** values are `\All`, `\Archive`, `\Drafts`, `\Flagged`,
  `\Junk`, `\Sent`, `\Trash`; the backslash is optional on input and
  case-insensitive (`"sent"` works). `null` means none.
- Times: `internalDate` is an ISO 8601 string or epoch milliseconds in
  requests, an ISO 8601 UTC string in replies. Default is the current time.
- Folder paths are the server's paths (`INBOX`, `Sent`, `Projects/Harbor`, with
  the server's delimiter, default `/`). `INBOX` is case-insensitive.
- UIDs and `times` are integers; `times: null` means "every time" for faults
  (JSON has no infinity).

### Methods

| Method                    | Params                                                                                                                                                                                                                                                                                                                                                                | Result                                                                                                                  |
| ------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `ping`                    | none                                                                                                                                                                                                                                                                                                                                                                  | `{ pong: true }`                                                                                                        |
| `version`                 | none                                                                                                                                                                                                                                                                                                                                                                  | `{ name, version, protocolVersion, node }` (`protocolVersion` is `1`)                                                   |
| `methods`                 | none                                                                                                                                                                                                                                                                                                                                                                  | `{ methods: [string] }` (sorted)                                                                                        |
| `reset`                   | none                                                                                                                                                                                                                                                                                                                                                                  | `{ stopped: { imap, smtp } }`; stops every server, forgets every PKI                                                    |
| `pki.create`              | `hostnames?: [string]`, `variant?: valid / expired / wrong-hostname / untrusted-ca / self-signed` (default `valid`)                                                                                                                                                                                                                                                   | `{ pki, variant, hostnames, caCertPem, serverCertPem }`                                                                 |
| `imap.start`              | `tls`, `users?`, `capabilities?: [string]` (replaces the defaults), `enableCapabilities?`, `disableCapabilities?`, `loginDisabledBeforeTls?: bool` (default true for `starttls`), `delimiter?` (default `/`), `defaultFolders?: bool` (default true: `Sent`, `Drafts`, `Archive`, `Trash`, `Junk` with special-use), `folders?: [{ path, specialUse?, selectable? }]` | `{ server, host, port, tlsMode, capabilities, delimiter }`                                                              |
| `imap.stop`               | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`; closes the listener and every connection                                                                          |
| `imap.addMessage`         | `server`, `folder`, `rawBase64`, `flags?: [string]`, `internalDate?`                                                                                                                                                                                                                                                                                                  | `{ uid, modseq, uidValidity, uidNext }`; delivery as another client                                                     |
| `imap.removeMessage`      | `server`, `folder`, `uid`                                                                                                                                                                                                                                                                                                                                             | `{ removed: bool }`; expunge by another client                                                                          |
| `imap.setFlags`           | `server`, `folder`, `uid`, `flags: [string]`, `mode?: set / add / remove` (default `set`)                                                                                                                                                                                                                                                                             | `{ changed: bool }`                                                                                                     |
| `imap.createFolder`       | `server`, `path`, `specialUse?`, `selectable?`                                                                                                                                                                                                                                                                                                                        | `{}` (no-op if it exists)                                                                                               |
| `imap.renameFolder`       | `server`, `from`, `to`                                                                                                                                                                                                                                                                                                                                                | `{}`; children move too, UIDVALIDITY is kept                                                                            |
| `imap.deleteFolder`       | `server`, `path`                                                                                                                                                                                                                                                                                                                                                      | `{}`                                                                                                                    |
| `imap.bumpUidValidity`    | `server`, `path`                                                                                                                                                                                                                                                                                                                                                      | `{ uidValidity }`; renumbers UIDs, sessions with it selected get `BYE`                                                  |
| `imap.setCapabilities`    | `server`, `capabilities: [string]`                                                                                                                                                                                                                                                                                                                                    | `{ capabilities }` (the full list now advertised)                                                                       |
| `imap.enableCapability`   | `server`, `names: [string]`                                                                                                                                                                                                                                                                                                                                           | `{ capabilities }`                                                                                                      |
| `imap.disableCapability`  | `server`, `names: [string]` (case-insensitive, e.g. `MOVE`, `UIDPLUS`, `CONDSTORE`, `IDLE`, `SPECIAL-USE`)                                                                                                                                                                                                                                                            | `{ capabilities }`                                                                                                      |
| `imap.setPassword`        | `server`, `username`, `password`                                                                                                                                                                                                                                                                                                                                      | `{}`; adds or changes a user (existing sessions stay logged in)                                                         |
| `imap.dropConnections`    | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`; cuts every open connection                                                                                        |
| `imap.setResponseDelay`   | `server`, `ms`                                                                                                                                                                                                                                                                                                                                                        | `{}`; delay before every command (0 turns it off)                                                                       |
| `imap.injectFault`        | `server`, `command` (e.g. `UID FETCH`, `LOGIN`, `SELECT`), `action`, `argsContains?: string`, `argsRegex?: string`, `times?: int ≥ 1 / null` (default 1)                                                                                                                                                                                                              | `{ faultId }`; see "IMAP fault actions"                                                                                 |
| `imap.failAuth`           | `server`, `times?` (default 1, `null` = always), `text?`                                                                                                                                                                                                                                                                                                              | `{ faultIds: [..] }`; `NO [AUTHENTICATIONFAILED]` for `LOGIN` and `AUTHENTICATE`                                        |
| `imap.removeFault`        | `server`, `faultId`                                                                                                                                                                                                                                                                                                                                                   | `{ removed: bool }`                                                                                                     |
| `imap.clearFaults`        | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`                                                                                                                    |
| `imap.commandLog`         | `server`, `command?: string` (exact, upper-case, `UID ` prefix for UID commands), `clear?: bool`                                                                                                                                                                                                                                                                      | `{ entries: [{ session, tag, command, args, tls, selected }] }`                                                         |
| `imap.flagSettingFetches` | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ entries }`; FETCHes of `BODY[...]`, `BINARY[...]`, `RFC822`, `RFC822.TEXT` (these set `\Seen`; `BODY.PEEK` does not) |
| `imap.globalExpunges`     | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ entries }`; plain `EXPUNGE` and `CLOSE` (not `UID EXPUNGE`)                                                          |
| `imap.seenByFetch`        | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ entries: [{ session, folder, uid }] }`; messages whose `\Seen` a fetch set                                           |
| `imap.authLog`            | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ entries: [{ session, mechanism, tls, success }] }` (never passwords)                                                 |
| `imap.clearLogs`          | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`; clears command log, auth log and `seenByFetch`                                                                    |
| `imap.stats`              | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ port, tlsMode, connectionCount, openSessions, responseDelayMs, capabilities }`                                       |
| `imap.folders`            | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ folders: [{ path, specialUse, selectable, subscribed, uidValidity, uidNext, highestModseq, messageCount }] }`        |
| `imap.messages`           | `server`, `folder`, `includeRaw?: bool`                                                                                                                                                                                                                                                                                                                               | the folder object above plus `messages: [{ uid, flags (sorted), internalDate, size, modseq, rawBase64? }]`              |
| `smtp.start`              | `tls`, `users?`                                                                                                                                                                                                                                                                                                                                                       | `{ server, host, port, tlsMode }`                                                                                       |
| `smtp.stop`               | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`                                                                                                                    |
| `smtp.setFaults`          | `server`, `faults` (see below); **replaces** all faults                                                                                                                                                                                                                                                                                                               | `{}`                                                                                                                    |
| `smtp.clearFaults`        | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`                                                                                                                    |
| `smtp.dropConnections`    | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`                                                                                                                    |
| `smtp.messages`           | `server`, `clear?: bool` (clear after reading)                                                                                                                                                                                                                                                                                                                        | `{ messages: [{ index, mailFrom, rcptTo: [..], user, secure, finalReplySent, rawBase64 }] }`                            |
| `smtp.authLog`            | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ entries: [{ method, username, success, secure }] }` (never passwords)                                                |
| `smtp.clearLogs`          | `server`                                                                                                                                                                                                                                                                                                                                                              | `{}`; clears messages and the auth log                                                                                  |
| `smtp.stats`              | `server`                                                                                                                                                                                                                                                                                                                                                              | `{ port, tlsMode, connectionCount, messageCount }`                                                                      |

`reset` is for reusing one process across tests: it invalidates every handle.

**IMAP fault actions** (`action`, applied when a command matches `command`
and the optional argument filters; `argsContains` is a case-insensitive
substring and `argsRegex` a case-insensitive regular expression on the logged
argument text, both must match when both are given):

| `action`                                                        | Effect                                                                   |
| --------------------------------------------------------------- | ------------------------------------------------------------------------ |
| `{ "type": "respond", "status": "NO"/"BAD", "code"?, "text"? }` | tagged `NO`/`BAD` with an optional `[CODE]`, e.g. `LIMIT`, `UNAVAILABLE` |
| `{ "type": "bye", "text"? }`                                    | untagged `BYE`, then the connection closes                               |
| `{ "type": "drop", "afterUntagged"? }`                          | cut the connection at once, or after N untagged responses (mid-command)  |
| `{ "type": "delay", "ms" }`                                     | wait, then run the command normally                                      |
| `{ "type": "throttle" }`                                        | `NO [LIMIT] Too many requests`                                           |
| `{ "type": "throttleBackoff", "ms" }`                           | `BAD Request is throttled. Suggested Backoff Time: <ms> milliseconds`    |

A fault answers before the command runs, so for example a failed `LOGIN` does
not reach `imap.authLog` (it still appears in `imap.commandLog`).

**SMTP faults** (`faults`; every key optional; a reply is
`{ "code": 400-599, "message"? }`):

| Key                                                              | Effect                                                                                                               |
| ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `mailFrom: reply`                                                | reject `MAIL FROM`                                                                                                   |
| `rcptTo: reply + addresses?: [string], addressContains?: string` | reject `RCPT TO`; all recipients unless `addresses` (exact, case-insensitive) or `addressContains` narrow it         |
| `data: reply`                                                    | reject the message after the data was received (nothing is recorded)                                                 |
| `dropAfterData: bool`                                            | record the message, then cut the connection before the final reply (the ambiguous case; `finalReplySent` is `false`) |
| `dropDuringData: bool`                                           | cut the connection while the data is arriving                                                                        |
| `delayMs: int`                                                   | delay every `MAIL`/`RCPT`/`DATA` reply                                                                               |
| `dataReplyDelayMs: int`                                          | additionally delay the final reply after the data                                                                    |

### Worked transcript

`>` is a line the client writes, `<` a line it reads (long values shortened
with `...`; ports vary). The base64 string is `Subject: hi\r\n\r\nbody\r\n`.

```text
> {"id":1,"method":"version"}
< {"id":1,"ok":true,"result":{"name":"@offtray/testing-protocols","version":"0.1.0","protocolVersion":1,"node":"v24.22.2"}}
> {"id":2,"method":"pki.create","params":{"hostnames":["imap.example.test","smtp.example.test"]}}
< {"id":2,"ok":true,"result":{"pki":"pki-1","variant":"valid","hostnames":["imap.example.test","smtp.example.test"],"caCertPem":"-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----","serverCertPem":"-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----"}}
> {"id":3,"method":"imap.start","params":{"tls":{"mode":"implicit","pki":"pki-1"},"disableCapabilities":["MOVE"]}}
< {"id":3,"ok":true,"result":{"server":"imap-2","host":"127.0.0.1","port":62007,"tlsMode":"implicit","capabilities":["IMAP4rev1","LITERAL+","SASL-IR","AUTH=PLAIN","ID","NAMESPACE","ENABLE","UIDPLUS","CONDSTORE","IDLE","SPECIAL-USE","UNSELECT","CHILDREN"],"delimiter":"/"}}
> {"id":4,"method":"imap.addMessage","params":{"server":"imap-2","folder":"INBOX","rawBase64":"U3ViamVjdDogaGkNCg0KYm9keQ0K","flags":["\\Seen"]}}
< {"id":4,"ok":true,"result":{"uid":1,"modseq":2,"uidValidity":1001,"uidNext":2}}
> {"id":5,"method":"imap.messages","params":{"server":"imap-2","folder":"INBOX"}}
< {"id":5,"ok":true,"result":{"path":"INBOX","specialUse":null,"selectable":true,"subscribed":true,"uidValidity":1001,"uidNext":2,"highestModseq":2,"messageCount":1,"messages":[{"uid":1,"flags":["\\Seen"],"internalDate":"2026-11-30T22:13:32.763Z","size":21,"modseq":2}]}}
> {"id":6,"method":"imap.injectFault","params":{"server":"imap-2","command":"UID FETCH","action":{"type":"throttleBackoff","ms":2000}}}
< {"id":6,"ok":true,"result":{"faultId":"fault-3"}}
> {"id":7,"method":"smtp.start","params":{"tls":{"mode":"starttls","pki":"pki-1"}}}
< {"id":7,"ok":true,"result":{"server":"smtp-4","host":"127.0.0.1","port":62008,"tlsMode":"starttls"}}
> {"id":8,"method":"imap.nope"}
< {"id":8,"ok":false,"error":{"code":"unknown_method","message":"unknown method \"imap.nope\""}}
> (client closes stdin)
  (process stops both servers and exits with code 0)
```

A Rust client needs only `serde_json`, a child process with piped stdio and a
reader thread or task that matches replies to requests by `id`. Pass
`caCertPem` to Rustls as the only trust root and connect to `host:port` with
TLS server name `imap.example.test` (or `smtp.example.test`).

## Dependencies and licenses

| package       | license | use                        |
| ------------- | ------- | -------------------------- |
| `smtp-server` | MIT-0   | SMTP sink                  |
| `selfsigned`  | MIT     | runtime test certificates  |
| `imapflow`    | MIT     | dev: proves the fake works |
| `nodemailer`  | MIT-0   | dev: proves the sink works |
