# @shm/storage

The encrypted local store under the sync engine and the HTTP API: SQLCipher
database, forward-only migrations, typed repositories, an encrypted chunked
blob store, and an FTS5 search index. Depends only on `@shm/contracts`,
`better-sqlite3-multiple-ciphers` (MIT) and `ulid`.

```ts
import { Store } from '@shm/storage';

const store = Store.open({ dataDir, key }); // key: Buffer(32) from the Keychain / init message
store.info(); // { encrypted: true, cipher: 'sqlcipher', detail, schemaVersion } -> ServerStatus.storage
// ... repositories: store.accounts, store.messages, store.conversations, ...
store.close();
```

Everything is **synchronous** (better-sqlite3). One `Store` owns one SQLite
connection. Never hold a transaction across an `await`. Other processes (or
a second `Store` on the same directory) can share the files: WAL mode, busy
timeout 5 s, and every write transaction is `BEGIN IMMEDIATE`.

## Encryption and file safety

| Item        | Setting                                                                                                                                                                                                                                                                 |
| ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Cipher      | SQLite3MultipleCiphers `cipher='sqlcipher'`, `legacy=4`: SQLCipher v4 format, AES-256-CBC per page, HMAC-SHA512 per page, 4096-byte pages, random 16-byte salt per file                                                                                                 |
| Key         | `PRAGMA key = "x'<64 hex>'"`: the 32-byte key is used raw; the PBKDF2 passphrase KDF is bypassed (verified in the SQLite3MC sources, `sqlite3mcExtractRawKey`)                                                                                                          |
| Files       | `<dataDir>/mail.db` (main) and `<dataDir>/blobs.db` (attached as schema `blobs`, same key and cipher), plus their `-wal`/`-shm`                                                                                                                                         |
| Permissions | data directory 0700 (tightened if it exists), files pre-created 0600 so SQLite gives `-wal`/`-shm` the same mode                                                                                                                                                        |
| Pragmas     | `journal_mode=WAL` (both), `synchronous=FULL` (both; a committed `sending` state must survive power loss), `foreign_keys=ON`, `temp_store=MEMORY` (SQLite temp files are not encrypted), `secure_delete=ON` (main) / `FAST` (blobs), `trusted_schema=OFF`, busy timeout |

At open the store **verifies** that encryption is in effect rather than just
requested:

1. An existing file that starts with the plaintext SQLite magic is refused
   (`PlaintextDatabaseError`) before anything touches it.
2. A key that does not decrypt page 1 fails with `WrongKeyError` (SQLite
   `NOTADB`); the files are left untouched.
3. After the first write and a checkpoint, each file's first 16 bytes must
   not be the SQLite magic, `PRAGMA cipher` must report `sqlcipher` and
   `PRAGMA hmac_use` must be 1, and an unkeyed connection must fail to read
   the schema. Otherwise `EncryptionNotActiveError`.

Page integrity: SQLCipher's per-page HMAC is on by default and confirmed at
open; a flipped byte on disk surfaces as `SQLITE_CORRUPT` on read (tested).
Blobs additionally carry a SHA-256 checked on every full read.

Map errors to the desktop IPC `fatal` codes: `WrongKeyError` and
`PlaintextDatabaseError` -> `database_key_rejected`; `MigrationError`,
`SchemaTooNewError` -> `migration_failed`.

### Backup, checkpoint, vacuum

- `store.backup(dir)`: consistent encrypted snapshot into an empty/new
  directory (0700, files 0600) using `VACUUM main INTO ?` then
  `VACUUM blobs INTO ?`. The snapshot uses the same key and cipher; its
  headers are verified non-plaintext. Opens with `Store.open({ dataDir: dir, key })`.
  **Why not the online backup API:** better-sqlite3's `backup()` opens the
  destination without a key, and SQLite3MultipleCiphers refuses ("backup is
  not supported with incompatible source and target databases"). URI keys
  are disabled at compile time. `VACUUM INTO` is SQLite's transactional online
  snapshot (a read transaction; writers continue under WAL) and never a raw
  file copy. The two files are snapshotted one after the other, blobs
  second, so every blob referenced by the main snapshot is present.
- `store.checkpoint(mode = 'TRUNCATE')`, `store.vacuum()`.

## Migrations

`MIGRATIONS` is a numbered, forward-only list; migration 1 is the initial
schema (`src/schema.ts`). Each migration runs in one `BEGIN IMMEDIATE`
transaction with its row in `schema_version` (also mirrored to
`PRAGMA user_version`). Preflight refuses a database newer than the code
(`SchemaTooNewError`); a failing migration rolls back (`MigrationError`). DDL
for the attached blob file must be idempotent (`IF NOT EXISTS`) because the
two files commit separately. Never edit a released migration: append one.

## Model

- IDs are ULIDs (`newId`), valid for the contracts' opaque-id pattern.
  Provider identifiers are always scoped by `UNIQUE (account_id, provider_key)`.
  Child tables carry `account_id` with composite foreign keys, so a row can
  never link to another account's data.
- Timestamps are epoch milliseconds in the database; read models return ISO
  strings as the contracts require.
- **Placement**: each message has exactly one placement from the roles of its
  mailboxes, precedence `trash > junk > drafts > inbox > sent > archive`;
  no special mailbox (Gmail without INBOX, IMAP user folder, Archive) is
  `archive`. Roles `all`, `starred`, `important` do not count.
  `placementForRoles(roles)` is the same rule in TypeScript.
- **Conversation aggregates** (last_message_at, counts, unread, has
  attachments, starred, per-placement counts, draft count, participants,
  snippet, subject) are recomputed for every touched conversation inside the
  same transaction, just before COMMIT. Reads inside an open transaction may
  see stale aggregates.
- Conversations that become empty are deleted unless they hold app-local data
  (pin, non-normal priority, active snooze, a draft, an unapplied pending
  mutation); those are kept, invisible to views, until mail returns.
- Removed messages leave a tombstone (account, RFC Message-ID -> conversation)
  so a re-synced copy rejoins its conversation.
- Mailbox `unreadCount`/`totalCount` are maintained by triggers (local counts).

## Views (`store.conversations.list(query)`)

`query`: `{ view | mailboxId, accountId?, unread?, starred?, hasAttachment?, priority?, after?, before?, cursor?, limit? }`
(the `ConversationListQuery` shape; `after`/`before` accept ISO or epoch ms
and filter `last_message_at`). Exactly one of `view`/`mailboxId`. Returns a
`ConversationPage`. **Keyset pagination only** on
`(last_message_at DESC, id DESC)` with an opaque base64url cursor
(`InvalidCursorError` on tampering); limit 1..200, default 50.

"Snoozed" means an active snooze whose wake time is in the future: an overdue
snooze stops hiding the conversation even before the waker runs.

| View                                 | Definition                                                                           |
| ------------------------------------ | ------------------------------------------------------------------------------------ |
| `inbox`                              | has an inbox-placed message and not snoozed                                          |
| `unread`                             | `inbox` and unread_count > 0                                                         |
| `priority`                           | `inbox` and priority `high`                                                          |
| `pinned`                             | pinned and not only trash/junk                                                       |
| `snoozed`                            | snoozed                                                                              |
| `done`                               | has an archive-placed message, none in inbox, not snoozed                            |
| `sent` / `drafts` / `trash` / `junk` | has a message with that placement                                                    |
| `all`                                | has a message not in trash/junk                                                      |
| `scheduled`                          | always an empty page: serve it from `store.outbox`                                   |
| `mailboxId`                          | has a message in that mailbox (`NotFoundError` if the mailbox is not in `accountId`) |

`store.conversations.counts()` returns `ViewCounts`: `unified[view]` is the
number of conversations with unread mail in that view (`unread` equals
`inbox`), `unified.scheduled` is the number of outbox items not yet handed to
the provider, `accounts[id]` is unread inbox conversations per account (every
account listed, 0 included).

## Repositories

Every lookup by id accepts an optional `{ accountId }` scope; an id from
another account behaves exactly like a missing one (`null`, `false` or
`NotFoundError`).

**`store.accounts`**: `create(NewAccount)` (config must not contain
credential-like keys), `get`, `list`, `update`, `delete(id)` (purges
everything: messages, bodies, attachments, FTS rows, blobs, conversations,
mailboxes, identities, drafts, outbox jobs, mutations, snoozes, cursors; then
optimizes the FTS index), `setIdentities(id, ProviderIdentity[])`,
`identities`, `identityKey`, `setSignature`, `toAccount(id)` -> contracts
`Account`.

**`store.mailboxes`**: `upsert(accountId, ProviderMailbox)` (role change
re-places members), `remove(accountId, key)` (folder: removes its message
copies; label: memberships only), `dropAllLocations(accountId, key)` (IMAP
UIDVALIDITY reset; preserves drafts, pins, snoozes, pending mutations),
`get`, `list(accountId?)` -> `Mailbox[]`, `idByKey`, `keyOf`, `byRole`.

**`store.messages`**:

- `upsert(accountId, MessageInput, { conversationId? })` -> `{ messageId, conversationId, created, unknownMailboxKeys }`.
  `MessageInput` is the contracts' `ProviderMessage` plus optional
  `deliveredTo`/`bodyState`. Membership is replaced with exactly
  `mailboxKeys` (unknown keys are reported, not fatal). New messages are
  assigned to `conversationId` if given, else by provider thread key, else by
  RFC Message-ID/In-Reply-To/References (merging conversations it bridges),
  else a new conversation.
- `setFlags(accountId, key, flags)`, `applyMailboxDelta(accountId, key, add, remove)`,
  `remove(accountId, key)`, `rekey(accountId, oldKey, newKey, { mailboxKeys? })`
  (keeps row, id, body, attachments and app-local links; removes an already
  synced duplicate at `newKey`), `moveToConversation`, `setLocalFlags`
  (optimistic UI state), `updateDerived({ snippet, hasAttachments, bodyState, deliveredTo })`.
- Bodies: `putBody(id, { text, html, rawHeaders, searchText?, truncated?, bodyState? })`
  stores the ORIGINAL, UNSANITIZED HTML and updates FTS in the same
  transaction; `getBody(id)` returns `{ text, unsafeHtml, rawHeaders, truncated }`
  (sanitize `unsafeHtml` in mail-core before it goes anywhere near the UI);
  `deleteBody(id)`.
- Raw source: `setRawBlob(id, blobId)` (replaces and deletes the previous
  blob), `rawBlobId(id)`.
- Attachments (metadata only): `setAttachments(id, AttachmentInput[])`
  -> `AttachmentMeta[]` (`preview` is the caller's decision),
  `getAttachment(messageId, attachmentId, scope)` (both ids must match).
- Reads: `get(id)` -> `MessageSummary`, `idByKey`, `keyOf`, `keysOfConversation`, `mailboxIds`.

**`store.conversations`**: `list`, `counts`, `get(id)` -> `ConversationSummary`,
`getDetail(id)` -> `ConversationDetail` (messages oldest first),
`findByThreadKey(accountId, key)`, `findByMessageIds(accountId, rfcIds)`
(oldest first; matches Message-ID, replies via In-Reply-To, and tombstones),
`create(accountId, { threadKey? })`, `merge(accountId, keep, others)`,
`setPinned`, `setPriority`, `requireInScope`, `accountOf`.

**`store.sync`**: `getCursor`, `setCursor`, `commitBatch(accountId, cursor, apply, progress?)`
(**`apply` and the cursor commit atomically**; if `apply` throws nothing is
committed), `update(accountId, SyncStatePatch)`, `getState(accountId)` -> `SyncState`
(includes mutation counts and local coverage).

```ts
for await (const batch of adapter.sync(
  { cursor: store.sync.getCursor(id), since, batchSize },
  signal,
)) {
  store.sync.commitBatch(
    id,
    batch.cursor,
    () => {
      for (const change of batch.changes) applyChange(store, id, change); // repository calls join the transaction
    },
    batch.progress,
  );
}
```

**`store.drafts`**: `create(NewDraft)` (identity and source message must belong
to the account), `get`, `list(accountId?)`, `update(id, expectedRevision, DraftContent)`
-> `{ ok: true, draft } | { ok: false, reason: 'conflict', current } | { ok: false, reason: 'not_found' }`,
`setSyncState(id, state, providerDraftKey?)` (does not bump the revision),
`threading(id)` (In-Reply-To/References/provider key), `delete`,
`addAttachment(id, { filename, mimeType, data })` (stored as an encrypted
blob; does not bump the revision), `removeAttachment`, `attachmentBlobs`.
Local unsynced drafts count towards their conversation's `draftCount`.

**`store.mutations`** (durable outbox of provider mutations): `enqueue({ operationId, accountId, type, payload, undo?, conversationIds?, notBefore? })`,
`claimNext(accountId)` (per account strict FIFO and single-flight: only the
oldest queued mutation, only when due and nothing else of the account is in
flight), `complete`, `fail(id, { category, message }, retryAt | null)`
(re-queue with backoff, or `failed`), `retry`, `discard`, `listFailed`,
`counts`, `recoverInFlight()` (call at startup), `pruneApplied`, `byOperation`, `get`.
Conversation summaries show `pending`/`failed` from these.

**`store.operations`** (idempotency): `runOnce(operationId, kind, fingerprint, fn)`
-> `{ result, replayed }` (stores `fn`'s JSON result with its side effects in
one transaction; a replay returns the stored result; a different
kind/fingerprint throws `IdempotencyConflictError`), `get`, `updateResult`, `prune`.

**`store.outbox`** (send jobs, `OutboxStatus` from contracts):
`create({ idempotencyKey, accountId, draftId, sendAt, status: 'undo_window' | 'scheduled', subject, recipientCount, identityId?, rfcMessageId?, rawBlobId?, envelope? })`
(idempotent by key), `claimDue(now?)` (**atomic**: of concurrent claimers,
even across processes, exactly one wins each job; returns the job with its
`claimToken`), `markSent` / `markFailed` / `markUnknown(id, claimToken, ...)`,
`cancel(id)` (only in `undo_window`/`scheduled`; null when too late),
`retryFailed(id)` (owner action), `resolveUnknown(id, 'sent' | 'retry')`
(owner action), `recoverInterrupted(staleAfterMs = 0)` (**call at startup**:
`sending` jobs become `unknown`, never auto-retried), `list`, `get`,
`pendingCount`; `toOutboxItem(job)` strips internal fields for the API.

**`store.snoozes`**: `snooze(conversationId, wakeAtMs, timezone)`, `cancel`,
`listDue(now?)` (includes snoozes that came due while the server was down),
`markWoken(id)`, `active`, `listActive`.

**`store.sessions`**: implements `SessionStore` from `@shm/security`
structurally (`insert`, `findByTokenHash`, `findById`, `touch`, `delete`,
`deleteAll(exceptId?)`, `list`, `deleteExpired`). Refuses values that do not
look like token hashes.

**`store.preferences`**: `get()` (defaults merged, validated with `Preferences`),
`patch(Partial<Preferences>)` (shallow merge, validated as a whole).

**`store.securityEvents`**: `append(type, { sessionId?, accountId?, detail? })`
(scalar detail values only, strings capped), `list({ limit, beforeSeq })`, `prune`.

**`store.blobs`**: `put(data, { accountId?, kind })`, `createWriter(...)`
(`write`/`finish`/`abort` for streamed content), `get(id)` (SHA-256 checked),
`stream(id)` (async iterator, one read per 256 KiB chunk, integrity checked at
the end), `stat`, `delete`, `usage(accountId?)`, `sweepOrphans(olderThanMs)`.
Always pass `accountId` for account data so account deletion purges it.

**`store.transaction(fn)`**: one `BEGIN IMMEDIATE` transaction; nested calls
are savepoints; dirty conversation aggregates are recomputed before COMMIT.

## Search

```ts
store.search.search(filter: SearchFilter, { accountId?, cursor?, limit }): ConversationPage
store.search.coverage(accountId?): { messageCount, bodiesIndexed, oldestIndexedAt, complete }
store.search.rebuildIndex(batchSize?): number
```

`SearchFilter` is exactly the structural type produced by mail-core's query
parser (`text`, `from`, `to`, `subject`, `hasAttachment`, `unread`, `starred`,
`placement`, `after`, `before`). Semantics:

- FTS5 (contentless, `unicode61 remove_diacritics 2`) over subject, sender,
  recipients (to/cc/bcc names and addresses) and body text (first 200 000
  characters; `searchText` if given, e.g. text derived from HTML-only mail).
- Every term is passed as a double-quoted FTS5 string with embedded quotes
  doubled, so operators (`OR`, `NOT`, `NEAR(`, `*`, `:`, `^`, column filters)
  are inert text; the whole MATCH expression is a bound parameter. Control
  characters are stripped; terms are capped at 200 characters and 32 per field.
- All parts are ANDed. A quoted term is a phrase (adjacent tokens, in order).
  Free-text terms with no letter or digit are ignored; a from/to/subject term
  with no letter or digit matches nothing.
- Filters apply to the matching message: a conversation is returned when at
  least one of its messages satisfies everything. `placement: null` excludes
  trash and junk. `after` is inclusive, `before` exclusive, on received time.
- Results are conversation summaries, keyset-paginated like the lists.
- Two query plans with identical results: when the text matches fewer than
  2 000 messages, matching conversations are collected first; otherwise (and
  for filter-only searches) conversations are walked newest first with an
  `EXISTS` probe that stops after one page. A cheap capped count picks the plan.
- Search only covers mail held locally; report `coverage()` in `SearchPage`.

## Tests and benchmark

`corepack pnpm --filter @shm/storage test` runs against real encrypted files in
temp directories (no SQLite mocks): canary scans of every file (db, -wal,
-shm, blob db, backup snapshot) with the WAL populated and after
checkpoints, wrong key, plaintext refusal, permissions, page-HMAC tamper
detection, migrations, placement and every view across two accounts,
pagination stability under concurrent inserts/removals, mailbox reset,
re-keying, threading and merges, drafts conflicts, idempotent replays,
multi-process send-job claim contention, crash recovery, snoozes across a
restart, account purge, search with hostile input.

`corepack pnpm --filter @shm/storage bench` (`BENCH_MESSAGES`, default 100 000)
loads synthetic messages with bodies into a temp store and prints p50/p95 for
the hot paths. Numbers depend on the machine; rerun rather than quoting.

## Known limitations

- The main and blob files commit separately in WAL mode; a crash between them
  can leave unreferenced blobs (removed by `sweepOrphans`), never a reference to
  a half-written blob (blobs are written before they are referenced).
- `rebuildIndex` runs in batches; search is incomplete until it finishes.
- Mailbox counts are local counts, not provider STATUS values.
- Header threading matches Message-ID, In-Reply-To and References of the new
  message against stored Message-IDs and In-Reply-To values; it does not
  index every stored message's full References list.
