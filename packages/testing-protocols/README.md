# @offtray/testing-protocols

Test-only, in-process protocol fakes: a fake IMAP server, an SMTP sink and a
throwaway test PKI. Everything listens on `127.0.0.1` with an ephemeral port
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

## Dependencies and licenses

| package       | license | use                        |
| ------------- | ------- | -------------------------- |
| `smtp-server` | MIT-0   | SMTP sink                  |
| `selfsigned`  | MIT     | runtime test certificates  |
| `imapflow`    | MIT     | dev: proves the fake works |
| `nodemailer`  | MIT-0   | dev: proves the sink works |
