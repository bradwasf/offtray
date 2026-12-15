# offtray-storage

The encrypted local store under the sync engine and the HTTP server: a
SQLCipher database (WAL, per-page HMAC, raw 256-bit key), numbered
forward-only migrations, typed repositories that return the
`offtray-contracts` types, an FTS5 search index, and a blob store for raw
messages and attachments sealed with AES-256-GCM (chunked, streaming) under a
**separate** key.

Depends on `offtray-contracts` only among workspace crates. Third-party:
`rusqlite` (bundled SQLCipher), `aws-lc-rs` (AES-256-GCM, HKDF-SHA-512,
CSPRNG), `tokio` (`rt`, `sync`), `serde`, `serde_json`, `thiserror`,
`zeroize`, `async-trait`, `rustix` (`fs`: `O_NOFOLLOW`/`O_NONBLOCK` for
backup files; Apache-2.0 WITH LLVM-exception / MIT). All MIT / Apache-2.0 /
ISC; see "Build matrix" for
the SQLCipher sources' licenses.

```rust
use offtray_storage::{OpenOptions, Store, StoreKeys, Key256};

let keys = StoreKeys::new(Key256::from_bytes(&db_key)?, Key256::from_bytes(&blob_key)?)?;
let store = Store::open(OpenOptions::new(data_dir, keys)).await?; // verifies encryption, migrates
store.storage_status();                                           // -> ServerStatus.storage
let page = store.list_conversations(query).await?;                // ConversationListQuery -> ConversationPage
store.transaction(|tx| tx.conversations().set_pinned(&id, true, Some(&account))).await?;
store.commit_sync_batch(account, batch.cursor, batch.progress, move |tx| {
    for change in &batch.changes { tx.sync().apply(&account2, change)?; } // changes + cursor: one transaction
    Ok::<_, StorageError>(())
}).await?;
```

## Concurrency model (rules for callers)

rusqlite is synchronous; `Store` never runs SQLite on a Tokio worker thread.

- **One writer connection** behind a fair async semaphore (one permit). A
  write waits for the permit as a future (FIFO), then runs its closure on the
  blocking pool. At most one blocking thread works on writes at a time;
  queued writers are futures, not parked threads.
- **A pool of reader connections** (default 3, `OpenOptions::read_connections`),
  opened lazily and bounded by a semaphore. Each `read` is one deferred read
  transaction: a consistent WAL snapshot. Readers and the writer never block
  each other (measured below).
- **Closures, never futures, run inside transactions.** `transaction`,
  `commit_sync_batch` and `read` take synchronous closures (`Send + 'static`)
  that run entirely on the blocking side, so **no transaction can be held
  across an `.await`**. Do no network I/O and no long CPU work in them; read
  provider data first, then commit.
- `transaction(f)` is one `BEGIN IMMEDIATE`. If `f` returns `Err`, everything
  rolls back. `Tx::savepoint(f)` nests (used by `run_once`). Conversation
  aggregates are recomputed just before COMMIT (reads inside the same
  transaction may see stale aggregates); blob files released inside are
  deleted only after COMMIT.
- **Dropping the returned future does not cancel the work**: the closure runs
  to completion and commits or rolls back as a unit. A panicking closure rolls
  back and is reported as `StorageError::Task`; the store stays usable.
- Closures may return any error type `E: From<StorageError> + Send`.
- **Idle costs nothing**: no background threads, no timers. Blocking-pool
  threads exit after Tokio's keep-alive; WAL checkpoints happen at commit
  time when the WAL exceeds 1000 pages (SQLite auto-checkpoint), never on a
  timer; `journal_size_limit` caps the WAL file at 32 MiB after a checkpoint.
  The schedulers that need wake-ups ask (`snoozes().next_wake_at()`,
  `outbox` send times) and arm one timer.
- Other processes may open the same directory (WAL, busy timeout 5 s,
  `BEGIN IMMEDIATE` for every write).

## Public API

All types are re-exported at the crate root or under `repos::*`.

### `Store` (async, `Clone`)

```rust
Store::open(OpenOptions) -> Result<Store>
OpenOptions::new(data_dir, StoreKeys).clock(Arc<dyn Clock>).read_connections(n)
    .cache_kib(writer, reader).busy_timeout(d)
store.info() -> &StorageInfo { encrypted, cipher: "sqlcipher", schema_version, encryption: EncryptionInfo }
store.storage_status() -> StorageStatus            // contracts, for ServerStatus.storage
store.migration() -> &MigrationReport { from, to, applied }
store.transaction(|tx: &Tx| -> Result<T, E>) -> Result<T, E>
store.commit_sync_batch(AccountId, cursor: String, Option<SyncProgress>, |tx| -> Result<T, E>) -> Result<T, E>
store.read(|rx: &Rx| -> Result<T, E>) -> Result<T, E>
store.list_conversations(ConversationListQuery) -> ConversationPage
store.view_counts() -> ViewCounts
// blobs
store.put_blob(Option<AccountId>, BlobKind, Vec<u8>) -> BlobInfo          // write + register (own commit)
store.seal_blob(Option<AccountId>, BlobKind, Vec<u8>) -> SealedBlob       // write only; register in your tx
store.blob_writer(Option<AccountId>, BlobKind) -> BlobWriter              // write(&[u8]).await, finish() | seal() | abort()
store.open_blob(&BlobId) -> BlobReader                                    // next_chunk().await -> Option<Vec<u8>> (<= 64 KiB, authenticated)
store.read_blob(&BlobId, max_bytes) -> Vec<u8>                            // bounded; BlobTooLarge above the bound
store.add_draft_attachment(DraftId, scope, filename, mime_type, Vec<u8>) -> DraftAttachment
store.sweep_orphan_blobs(older_than: Duration) -> SweepReport
// maintenance
store.checkpoint(CheckpointMode) / vacuum() / integrity_check() -> Vec<String>
store.rebuild_search_index(batch) -> u64
store.backup(dir) -> BackupReport          // consistent encrypted snapshot + referenced blob files + manifest
// backup module (restore side; blocking, call off the runtime)
backup::read_manifest(dir, &db_key) -> BackupManifest         // HMAC-SHA-512 checked
backup::copy_verified(from, to, &manifest) -> CopyReport       // copies listed files, hashing as it goes
backup::check_in_place(dir, &manifest, strict) / verify_in_place(dir, &manifest)
backup::pack(dir, &manifest, &mut W)                           // the OTBA archive inside encrypted backups
backup::unpack(&mut R, dir, &db_key) -> (BackupManifest, CopyReport) // manifest first, MAC checked before any data
backup::snapshot_info(db_path, &db_key) -> SnapshotInfo        // counts for a restore preview
backup::tighten_tree(dir)                                      // 0700 directories, 0600 files
store.release_memory()                     // return page caches (call when idle)
store.disk_usage() -> DiskUsage
store.close()
StoreAdapterState::new(store, account)     // implements contracts' AdapterStateStore
```

### Repositories

`rx.X()` gives the read half, `tx.X()` the write half (which also has every
read method and sees uncommitted changes). Lookups by id take a
`Scope = Option<&AccountId>`: an id of another account behaves exactly like a
missing one. Timestamps come from the injected `Clock` (`rx.now()`).

| Repo              | Read (`rx` and `tx`)                                                                                                                                                               | Write (`tx` only)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `accounts`        | `get`, `list`, `exists`, `identities`, `identity_key`, `to_account` (contracts `Account` incl. `SyncState`), `list_accounts`                                                       | `create(NewAccount)` (refuses credential-like config keys), `update(AccountPatch)`, `delete` (full purge, see below), `set_identities`, `set_signature`                                                                                                                                                                                                                                                                                                                                                               |
| `mailboxes`       | `get`, `list`, `id_by_key`, `key_of`, `by_role`                                                                                                                                    | `upsert(ProviderMailbox)` (role change re-places members), `remove` (folder: copies; label: memberships), `drop_all_locations` (UIDVALIDITY reset, keeps app-local data)                                                                                                                                                                                                                                                                                                                                              |
| `messages`        | `get` -> `MessageSummary`, `id_by_key`, `key_of`, `mailbox_ids`, `body` -> `StoredBody { text, unsafe_html, raw_headers, truncated }`, `raw_blob_id`, `attachment`                 | `upsert(&ProviderMessage, &UpsertOptions)` -> `UpsertResult`, `set_flags`, `set_local_flags`, `apply_mailbox_delta`, `remove`, `rekey`, `update_derived`, `set_raw_blob`, `put_body(BodyInput)` (ORIGINAL HTML; FTS updated in the same tx), `delete_body`, `set_attachments`                                                                                                                                                                                                                                         |
| `conversations`   | `list(&ConversationListQuery)`, `counts()` -> `ViewCounts`, `get`, `detail` -> `ConversationDetail`, `find_by_thread_key`, `find_by_message_ids`, `account_of`, `require_in_scope` | `create`, `merge`, `set_pinned`, `set_priority`                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `sync`            | `cursor`, `state` -> contracts `SyncState`                                                                                                                                         | `apply(&SyncChange)` -> `AppliedChange`, `set_cursor`, `update(&SyncStatePatch)`                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `search`          | `search(&SearchFilter, account, cursor, limit)` -> `ConversationPage`, `coverage` -> `CoverageInfo` (`Into<SearchCoverage>`)                                                       | `clear_index`, `reindex_batch`, `optimize`                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `correspondents`  | `suggest(prefix, account, limit)` -> `Vec<EmailAddress>`, `ranked` (with counters)                                                                                                 | (maintained by `messages.upsert`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `drafts`          | `get`, `list`, `threading`, `attachment_blobs`                                                                                                                                     | `create(NewDraft)`, `update(id, expected_revision, &DraftContent)` -> `DraftUpdate::{Updated, Conflict(current), NotFound}`, `set_sync_state`, `delete`, `add_attachment`, `remove_attachment`                                                                                                                                                                                                                                                                                                                        |
| `mutations`       | `get`, `by_operation`, `list_failed`, `counts`                                                                                                                                     | `enqueue(&NewMutation)`, `claim_next(account)` (FIFO, single-flight per account), `complete`, `fail(id, category, message, retry_at)`, `retry`, `discard`, `recover_in_flight`, `prune_applied`                                                                                                                                                                                                                                                                                                                       |
| `operations`      | `get`                                                                                                                                                                              | `run_once(op, kind, fingerprint, \|tx\| ...) -> (T, replayed)` (savepoint; `IdempotencyConflict` on a different kind/fingerprint), `update_result`, `prune`                                                                                                                                                                                                                                                                                                                                                           |
| `outbox`          | `get`, `list`, `pending_count`                                                                                                                                                     | `create(&NewSendJob)` (idempotent by key), `claim_due()` (atomic across connections and processes; returns a `claim_token`), `mark_sent` / `mark_failed` / `mark_unknown(id, token, ...)`, `cancel`, `retry_failed` (owner), `resolve_unknown` (owner), `restore` (owner: an `unknown` or held `failed` job ends `cancelled`), `release_raw_blob` (drops the sealed source of a job that can no longer be sent), `recover_interrupted(stale_after)` (**call at startup**: `sending` -> `unknown`, never auto-retried) |
| `snoozes`         | `active`, `list_due`, `next_wake_at`, `list_active`                                                                                                                                | `snooze(conv, wake_at, timezone)`, `cancel`, `mark_woken`                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `blobs`           | `info`, `usage`                                                                                                                                                                    | `register_sealed`, `delete`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `preferences`     | `get` (defaults merged, validated)                                                                                                                                                 | `patch(PreferencesPatch)` (validated as a whole)                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `security_events` | `list(limit, before_seq)`                                                                                                                                                          | `append(kind, session_id, account_id, detail)` (scalar detail values, capped)                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `host_config`     | `get` -> `UpdateHostConfig { origins, relying_party_id }`                                                                                                                          | `set` (contracts validation)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `adapter_state`   | `get`                                                                                                                                                                              | `set` (<= 1 Mi chars), `clear`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `sessions`        | `find_by_token_hash`, `get`, `list_active`                                                                                                                                         | `insert(&NewSession)` -> `SessionRecord` (the caller's id, `created_at` and `authenticated_at`; duplicate id or token hash refused), `touch`, `revoke`, `revoke_all(except)`, `delete_inactive`                                                                                                                                                                                                                                                                                                                       |
| `passkeys`        | `get(id)`, `by_credential_id`, `list`, `count`                                                                                                                                     | `insert(&NewPasskey)` (the caller's id), `replace_credential_if(id, expected, new)` (compare-and-set on the stored credential, for the signature counter), `record_use(credential_id, credential)`, `rename`, `delete`, `delete_all`                                                                                                                                                                                                                                                                                  |
| `recovery_codes`  | `status` -> `RecoveryStatus`                                                                                                                                                       | `replace(&[hash])` -> generation, `consume(hash)` (true exactly once)                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `one_time_codes`  | `active_count(purpose)`                                                                                                                                                            | `insert(&NewOneTimeCode)` (the caller's id; duplicate id or hash refused), `take(hash, purposes)` -> `Option<OneTimeCodeRecord>` (atomically consumes an unused code, expired ones included: the caller reports them), `delete_purpose(purpose)` (cancel / replace), `delete_inactive`. Wrong guesses change nothing: redemption logic and policies are `offtray-security`'s `CodeManager`                                                                                                                            |
| `owner`           | `enrolled()`, `enrolled_at()` (set once any session or passkey is created; never reset)                                                                                            |                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |

Web Push tables (migration 7):

- `push_subscriptions`: read `list`, `get`, `for_session`, `count`; write
  `register(&NewPushSubscription, max_total)` ->
  `Registered::{Stored { record, replaced }, Full}` (the session must be
  active; one subscription per session; a known endpoint moves to the
  registering session), `delete`, `delete_all`, `move_session(old, new)`
  (session rotation), `record_delivery(id, ok)`.
- `push_settings`: read `preferences` (defaults merged), `vapid_public_key`;
  write `patch_preferences(PushPreferencesPatch)` (validated as a whole),
  `set_vapid_public_key` (the public key only; the private key lives in the
  secret store).

Folders (ADR 0025, migration 9): `folders()` reads `list` (by position,
with rules and counts), `get`, `exists`, `count`, `membership(conv)` ->
`Option<Membership::{Folder(id), OptedOut}>`, `skips_inbox(conv)`; writes
`create(name, colour, skip_inbox)` (trimmed; `Conflict` for a name taken
ignoring case or the 100-folder limit), `update(id, &FolderPatch)` (moves and
renumbers on `position`), `delete(id)` -> the conversations it held,
`create_rule(folder, &NewFolderRule)` -> `CreatedRule { rule, filed }`
(`NotFound` for an unknown folder or account, `Conflict` for a duplicate or
the 1,000-rule limit; `apply_to_existing` files at most 5,000 inbox
conversations, newest first), `delete_rule(folder, rule)`,
`set_folder(conv, Option<&FolderId>, scope)` (`None` records an opt-out),
`restore_membership` (undo), and `route_new_message(message)` ->
`Option<Routed>`, which the engine calls in the sync batch transaction for
each newly created message. Rule values must already be normalized
(`offtray_mail::folders::normalize_rule_value`). `StorageError::Conflict`
carries a display-safe sentence (API code `conflict`).

Draft sync (ADR 0023) adds to `drafts`: reads `sync_info(s)`, `due_pushes`,
`next_push_at`, `provider_draft_messages`, `due_provider_deletes`,
`next_provider_delete_at`, `provider_delete_marks`; writes `discard`,
`schedule_push`, `begin_push`, `finish_push`, `fail_push`, `stop_push`,
`link_copy`, `confirm_synced`, `detach_provider`, `adopt_provider`, `import`,
`enqueue_provider_delete`, `finish_provider_delete`, `retry_provider_delete`,
`prune_provider_deletes`.

**Authentication tables.** Session tokens, recovery codes and one-time codes
arrive as hashes computed by the security layer (32-64 bytes; anything else is
refused, so a raw token cannot be stored by mistake). CSRF secrets and passkey
credentials are opaque bytes in the encrypted database. Every row type's
`Debug` redacts them. A failed one-time-code verification counts one attempt
against **every** active code of that purpose, so guessing burns the codes.
**WebAuthn challenges are not stored here** on purpose: they live for a minute
or two in one process, and persisting them would put an fsynced write on every
unauthenticated sign-in attempt. Keep them in a bounded in-memory map in the
server; a restart only means the user retries.

## Encryption and file safety

| Item        | Setting (verified at open, not assumed)                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Cipher      | SQLCipher 4.20.0 (SQLite 3.54.1) defaults: AES-256-CBC per page, HMAC-SHA512 per page (`cipher_use_hmac = 1`), 4096-byte pages, random 16-byte salt per file, no plaintext header                                                                                                                                                                                                                                                                                          |
| Key         | `PRAGMA key = "x'<64 hex>'"`: the 32 random bytes are the raw key, the PBKDF2 passphrase KDF is bypassed. The literal is built in a zeroizing buffer from the key bytes only                                                                                                                                                                                                                                                                                               |
| Files       | `<data>/mail.db` (+ `-wal`, `-shm`), `<data>/blobs/<shard>/<id>.otb`, `<data>/blobs/tmp/`                                                                                                                                                                                                                                                                                                                                                                                  |
| Permissions | data and blob directories 0700 (tightened if they exist); database pre-created 0600 so SQLite gives `-wal`/`-shm` the same mode; blob files created 0600                                                                                                                                                                                                                                                                                                                   |
| Pragmas     | `journal_mode=WAL`, `synchronous=FULL` + `fullfsync=ON` + `checkpoint_fullfsync=ON` (F_FULLFSYNC on Apple platforms: a committed `sending` outbox state reaches stable storage before the commit returns), `foreign_keys=ON`, `temp_store=MEMORY` (SQLite temp files are not encrypted), `secure_delete=ON`, `trusted_schema=OFF`, `cell_size_check=ON`, busy timeout 5 s, `journal_size_limit` 32 MiB; readers `query_only=ON`; no URI filenames; no `SQLITE_OPEN_CREATE` |

At open the store **verifies** encryption: an existing file starting with the
plaintext SQLite magic is refused before anything touches it
(`PlaintextDatabase`); a key that does not decrypt page 1 is `WrongKey` (file
left byte-identical, tested); after migrating and a `TRUNCATE` checkpoint it
checks `cipher_version`, `cipher_provider`, `cipher_use_hmac = 1`,
`cipher_hmac_algorithm = HMAC_SHA512`, `cipher_page_size = 4096`,
`cipher_plaintext_header_size = 0`, that the file header is not the SQLite
magic, and that an unkeyed connection cannot read `sqlite_master`; otherwise
`EncryptionNotActive`. A flipped byte in any page fails its HMAC:
`integrity_check()` (`PRAGMA cipher_integrity_check` + `quick_check`) reports
it and reads of that page fail with `Corrupt` (tested).

IPC mapping: `StorageError::is_key_rejected()` (`WrongKey`,
`PlaintextDatabase`) -> `database_key_rejected`;
`is_migration_failure()` (`Migration`, `SchemaTooNew`) -> `migration_failed`.

### Blob store format

Construction: Tink's AES-GCM-HKDF streaming AEAD (Hoang and Shen, "Security
of Streaming Encryption in Google's Tink Library", 2020), an instance of
STREAM (Hoang, Reyhanitabar, Rogaway, Vizár, CRYPTO 2015), with HKDF-SHA-512
and the header plus blob id as GCM associated data. Primitives from AWS-LC
(`aws-lc-rs`); nothing hand-rolled beyond the nonce layout of the published
construction.

- Per-blob key: `HKDF-SHA-512(salt = header.salt, ikm = blob key,
info = "offtray-blob-v1" || 0x00 || blob_id)` -> AES-256-GCM key. A fresh
  random 256-bit salt per blob gives every blob its own key, so nonces never
  repeat under one key.
- Segment `i`: `nonce = nonce_prefix(7) || BE32(i) || last(1)`,
  `aad = header(48) || blob_id`; output `ciphertext || tag(16)`. Every segment
  but the last carries exactly 64 KiB of plaintext; the last carries
  0..64 KiB-1 (an empty final segment is appended when the length is a
  multiple of 64 KiB) and is sealed with `last = 1`.
- File: `"OTBL" | version 1 | log2(segment) = 16 | 0x0000 | salt(32) |
nonce_prefix(7) | 0x00` (48 bytes), then the segments.
- Detected (each tested): modified byte, truncation at or inside a segment,
  appended bytes, reordered segments, a segment or a whole file moved from
  another blob, modified header (salt, nonce prefix, magic, reserved), wrong
  blob key. Readers return only authenticated segments; memory is bounded by
  one segment (reader) or a 256 KiB buffer (writer).
- Writes: temp file in `blobs/tmp/` (0600, `create_new`) -> fsync (F_FULLFSYNC)
  -> rename to `blobs/<last two id chars>/<id>.otb` -> fsync the directory ->
  then the `blobs` registry row commits. A blob is always durable before
  anything can reference it. Files are immutable; a replaced blob gets a new
  id. Released blobs are deleted after the releasing transaction commits.
- Orphans (crash between file and row, aborted writers, unreferenced rows)
  are removed by `sweep_orphan_blobs(older_than)`.

### Backup

`backup(dir)` writes into a new or empty directory (0700): the database via
`VACUUM INTO` on a dedicated keyed connection, which is SQLite's online,
transactional snapshot (writers continue under WAL; never a raw copy of the
live WAL database); the snapshot is encrypted with the same key and cipher
(header verified), compact, and carries no stale free pages. Then every blob
file **the snapshot references** is copied; blob deletions are held back for
the duration so they all still exist. The directory opens as a store with the
same keys (tested; the canary scan covers it). The online backup API also
works with SQLCipher when the destination is keyed with the same key (tested),
but it copies free pages as they are, so the store uses `VACUUM INTO`.

Every backup also gets `manifest.json` (each file's path, size and SHA-512,
the schema version, the time, the producer) and `manifest.hmac`, an
HMAC-SHA-512 under `HKDF-SHA-512(salt "offtray-backup-manifest-v1", IKM
database key, info "manifest hmac-sha512", L 64)`. `read_manifest` refuses a
manifest that does not verify (another installation's keys, any modified
byte) or that lists anything outside `mail.db` and `blobs/`;
`copy_verified` and `check_in_place` refuse a missing, truncated, oversize or
modified file and a plaintext database; they open files with `O_NOFOLLOW |
O_NONBLOCK`, refuse anything but a regular file (a link, FIFO or device) and
read at most the listed size plus one byte, so an oversize file is never
copied whole. The manifest read is capped at 16 MiB. Encrypted backups carry
the same files in a flat archive (`"OTBA" || 0x01 || 000 || (0x01 || BE16 len
|| path || BE64 size || data)* || 0x00 || BE64 count`). Anyone with the
recipient public key can build a well-formed archive, so `unpack` takes the
database key: `manifest.json` and `manifest.hmac` must come first and the MAC
is checked before any data is written; then it accepts exactly the listed
files, in the manifest's order, each with its listed size and SHA-512, and
refuses unlisted, reordered, missing or resized entries and trailing data. `tests/backup_restore.rs`
restores into a fresh directory (data equal, canary scan of every restored
file, modes) and covers other keys, a modified manifest, modified, truncated
and missing files, archive round trips and malformed archives (unlisted,
oversize, undersize and reordered entries, data before the manifest), links
to `/dev/zero`, FIFOs and oversize files in a backup directory, and that a
backup records a newer schema (read from the migrations' `schema_version`
table) that this build then refuses to open.

## SQLCipher build matrix

`rusqlite` `bundled-sqlcipher` compiles SQLCipher 4.20.0 (crate
`sqlcipher-src`) with FTS5, JSON1, `SQLITE_TEMP_STORE=2` and
`SQLITE_DEFAULT_FOREIGN_KEYS=1`; FTS5 and `contentless_delete` are confirmed
by the tests (`compile_options` lists `ENABLE_FTS5`).

| Target          | Build                                                     | Crypto provider                                                                                                                                 | OpenSSL?                                                                                                                                               |
| --------------- | --------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| macOS (default) | `cargo build`                                             | CommonCrypto (`SQLCIPHER_CRYPTO_CC`; links Security.framework and CoreFoundation)                                                               | **None.** Verified: `otool -L` of a release binary shows only libSystem, libiconv, Security, CoreFoundation; `PRAGMA cipher_provider` = `commoncrypto` |
| Linux (default) | `cargo build`                                             | system `libcrypto` (dynamic, `-lcrypto`)                                                                                                        | System libcrypto at link and run time (needs OpenSSL dev headers/libs on the build host). No `openssl-sys` crate in the graph                          |
| Linux static    | `cargo build --features offtray-storage/vendored-openssl` | OpenSSL built from source by `openssl-src`, statically linked through `openssl-sys` (only for SQLCipher's page cipher; TLS stays Rustls/AWS-LC) | Static libcrypto inside the binary                                                                                                                     |

Notes and findings:

- `vendored-openssl` is refused at compile time on Apple targets
  (`compile_error!`), so the macOS build can never link OpenSSL.
- On Apple hosts, setting `OPENSSL_DIR` / `OPENSSL_LIB_DIR` makes
  libsqlite3-sys use that OpenSSL instead of CommonCrypto: do not set them
  when building the server; `info().encryption.provider` reports the provider
  actually compiled in.
- `cargo deny` exceptions (root `deny.toml`, commented): a license exception
  for `sqlcipher-src` (`blessing` for SQLite's public-domain dedication,
  `WTFPL` for the bundled libtomcrypt, which is compiled only for wasm) and
  `openssl-sys` allowed only with `wrappers = ["libsqlite3-sys"]` (present
  only with `vendored-openssl`). The deny.toml note asks for an ADR for the
  latter; it is not written yet (requested in the handoff).
- What was verified here: macOS default build, tests and benchmark. The
  vendored-OpenSSL SQLCipher path (rusqlite `bundled-sqlcipher-vendored-openssl`,
  the dependency the feature enables) was built and run in a scratch crate on
  macOS: `cipher_provider = openssl`, OpenSSL 3.6.3 statically linked (the
  binary links only libSystem and libiconv), FTS5 working, header encrypted.
  **No Linux build was run** (no Linux toolchain on the development machine).
- A possible later improvement for fully static Linux builds without a second
  crypto library: point SQLCipher's OpenSSL provider at AWS-LC's libcrypto
  (OpenSSL-compatible API; `aws-lc-sys` prefixes its symbols, so this needs
  build plumbing). Not attempted.

## Migrations

`MIGRATIONS` is a numbered, forward-only list; `SCHEMA_VERSION` = 10. Each
migration runs in one `BEGIN IMMEDIATE` transaction with its `schema_version`
row (mirrored to `PRAGMA user_version`); a failure rolls back completely
(`StorageError::Migration`, tested by sabotaging migration 2); preflight
refuses a database newer than the code (`SchemaTooNew`). Never edit a released
migration: append one.

- 1: the legacy TypeScript store's mail model (accounts, identities,
  mailboxes, conversations, messages, memberships with counter triggers,
  bodies, attachments, tombstones, app metadata, snoozes, drafts, mutation
  outbox, operations, send jobs, sync cursors, preferences, security events,
  contentless FTS5).
- 2: the port's additions with backfills: `blobs` registry, `message_refs`
  (full References index, backfilled from stored messages), `correspondents`
  (backfilled), `adapter_state`, `sessions` (new shape), `passkeys`,
  `recovery_codes`, `one_time_codes`, `host_config`, `server_meta`, and two
  indexes. The split makes the migration test real: a version-1 database with
  synthetic data is migrated to head and its backfills are checked.
- 3: the engine's additions (reconciliation generations, folder copies,
  drafts in the outbox; see the engine README).
- 4: authentication: `sessions.authenticated_at` (the sign-in time the
  re-authentication rule uses; `NULL` reads as `created_at`) and
  `one_time_codes.authenticated_at` (the sign-in time a session created with
  the code inherits). The `attempts`/`max_attempts` columns stay but are no
  longer used (codes are not burned by wrong guesses).
- 5: `render_blocks`: messages whose body exceeded the engine's work budget,
  per sanitizer version, with the time recorded (`messages().render_block(id)`
  returns a `RenderBlock`; `set_render_block(id, version, stage)` records or
  restarts it, `clear_render_block(id)` removes it; removed with the message).
- 6: `ai_settings`: one row holding the local AI settings as validated JSON
  (`ai_settings().get()` returns the off-by-default settings when the row is
  missing or unreadable; `ai_settings().set(&AiSettings)`). Nothing the
  model produces is stored.
- 7: Web Push: `push_subscriptions` (endpoint, receiver keys, delivery
  bookkeeping; tied to a device session: `ON DELETE CASCADE`, and a trigger
  deletes them when the session is revoked) and `push_settings` (one row:
  push preferences and the VAPID public key).

- 8: provider draft synchronization (ADR 0023): `drafts` gains the copy's
  token, sequence and Message-ID, the linked provider key, the pushed
  revision, the push schedule and attempts, and `sync_conflict`;
  `draft_provider_deletes` is the once-per-key delete queue (pending, done,
  failed; finished rows are suppression marks, pruned after 30 days).
- 9: app-only folders and routing rules (ADR 0025): `folders` (unique by a
  lowercased name key), `folder_rules` (unique by kind, value and account;
  `ON DELETE CASCADE` from folders and accounts), `conversation_folders`
  (one row per conversation: a folder, or `NULL` for an owner's opt-out;
  cascades with the conversation and the folder), and on `messages` the
  detected `topic` plus the lowercased first From address and domain used
  for matching. The address columns are backfilled for stored messages;
  topics are not (older mail is never routed by a topic rule).

- 10 adds one `account_stats` row per account. The migration fills it from
  existing messages and conversations. SQLite triggers update message and
  indexed-body counts and unread conversation counts in the same transaction
  as each change. The read path adjusts only the affected conversations for
  pins, high priority, future snoozes and folders that skip the inbox.
  The oldest timestamp comes from the existing received-time indexes.
  **Back up before upgrading.** Earlier builds cannot open a version 10 store.

## Model, placement, views

Ported from the TypeScript store that preceded this crate.

- Each message has exactly one placement from its mailboxes' roles,
  precedence `trash > junk > drafts > inbox > sent > archive`; no special
  mailbox is `archive`; `all`, `starred`, `important` do not count
  (`placement_for_roles`, and the same rule in SQL).
- Views (`conversations().list`): `inbox` (inbox-placed message, not
  snoozed), `unread`, `priority` (high), `pinned` (not only trash/junk),
  `snoozed` (active snooze in the future; an overdue snooze stops hiding the
  conversation before the waker runs), `done` (archive-placed, nothing in the
  inbox, not snoozed), `sent`/`drafts`/`trash`/`junk`, `all` (outside
  trash/junk); `scheduled` is always an empty page (serve it from `outbox`);
  `mailbox_id` lists one mailbox (`NotFound` outside the account scope);
  `folder_id` lists one app-only folder (in the folder, not snoozed, not only
  in trash or junk; `NotFound` for an unknown folder). Conversations in a
  `skipInbox` folder are left out of `inbox`, `unread` and `priority` and
  their counts. `ConversationSummary.folder_id` and `MessageSummary.topic`
  are filled from the folder tables.
  Keyset pagination only on `(last_message_at DESC, id DESC)`, limit 1..=200;
  tampered cursors are `InvalidCursor`.
- `ViewCounts.unified[view]`: conversations with unread mail in each view
  (`unread` = `inbox`; `scheduled` = outbox items in `undo_window` or
  `scheduled`). `accounts[id]`: unread inbox conversations, every account
  listed. `folders[id]`: unread conversations in each folder by the folder
  view's own predicate, every folder listed. `totals`: `drafts` = drafts-view conversations + local drafts not
  queued for sending, where a provider draft held by a local draft (linked,
  keyed, carrying its token, or queued for deletion) is not counted again
  (ADR 0023), `snoozed`, `pinned`, `scheduled`.
- Folder membership follows merges (the survivor's folder wins, else the
  other's, else an opt-out of either) and does not keep an empty
  conversation alive.
- Aggregates are recomputed for every touched conversation before COMMIT.
  Conversations that become empty are deleted unless they hold app-local data
  (pin, non-normal priority, active snooze, a draft, an unapplied mutation).
  Removed messages leave a tombstone so a re-synced copy rejoins.
- Threading for new messages: explicit conversation, else provider thread
  key, else header threading: Message-ID, In-Reply-To and the **full
  References list** are matched against stored Message-IDs, the stored
  In-Reply-To/References of every message (`message_refs`), and tombstones;
  conversations the message bridges are merged (oldest survives). The fixture
  packs' generator threads are reproduced exactly (69/69 and 70/70 threads).
- Account deletion purges every row (messages, bodies, FTS entries,
  attachments, references, tombstones, conversations, metadata, snoozes,
  mailboxes, identities, drafts and their attachments, outbox jobs,
  mutations, cursors, correspondents, adapter state, blob rows), deletes the
  blob files after commit, and runs FTS `optimize` so purged terms leave the
  index segments. Security events keep their opaque account id (audit log).

## Search

`search(&SearchFilter, account, cursor, limit)`: contentless FTS5
(`unicode61 remove_diacritics 2`) over subject, sender, recipients (to/cc/bcc)
and body (first 200 000 characters, or `search_text`). Every term is a
double-quoted FTS5 string with quotes doubled, so `OR`, `NOT`, `NEAR(`, `*`,
`:`, `^` and column filters are inert; the MATCH expression is a bound
parameter. Control characters become spaces; terms are capped at 200
characters and 32 per field. Punctuation-only free text is ignored; a
punctuation-only from/to/subject term matches nothing. Filters apply to the
matching message; `placement: None` excludes trash and junk; `after`
inclusive, `before` exclusive. Limit 1..=100. Search covers local mail only.
The engine returns `coverage()` with each page.

Below 2 000 full-text matches, search collects matching conversations first.
For common terms it tries the next two pages of conversations in cursor order,
including the lookahead row. It bounds the FTS query using the actual message
rowids in those conversations, even if arrivals were out of order. The
shortcut requires a full page and one more match to prove there is another
page. With too few hits, more than 1 024 messages in the window or a rowid
difference of 8 192 or more, search falls back to the full ordered walk. Filter-only
searches go straight to the ordered walk.

## Tests

`cargo test -p offtray-storage`: integration tests plus one doctest, all
against real encrypted files in temp directories (no SQLite mocks):

- `encryption`: canaries in subjects, bodies, HTML, raw headers, FTS, raw
  blobs, drafts, draft attachments, session device names, token hashes, CSRF
  secrets, passkey credentials, preferences, addresses, display names,
  mutation payloads, security events, adapter state and host config are
  searched as UTF-8 and UTF-16 in every file of the data directory with the
  WAL populated, after a passive checkpoint, in the backup snapshot and after
  a truncating checkpoint; wrong key, plaintext refusal, modes, page HMAC
  tamper, encryption report, backup API, key validation.
- `blobs`: every size shape, streaming, abort, bounds, tamper / truncation /
  reorder / cross-blob swap / header / wrong-key detection, after-commit
  deletion and rollback, cross-account refusal, sealed registration, sweep.
- `migrations`, `views`, `pagination`, `sync` (threading incl. late
  ancestors, merges, atomic batches, `SyncChange` application, UIDVALIDITY
  reset, re-keying), `search` (incl. hostile input), `queues` (drafts,
  idempotent operations, mutation outbox, send jobs incl. **4 OS processes
  racing for 60 jobs** and **a process that aborts right after claiming**),
  `draft_sync` (push schedule, revision-guarded save records, the provider
  delete queue and its marks, drafts counted once), `auth`,
  `correspondents`, `accounts` (purge), `fixtures` (fixture packs),
  `concurrency` (long write vs. readers and the runtime, dropped futures,
  panics, closed store).
- `folders`: unique, ordered and bounded folders and rules, routing
  precedence by specificity, membership, opt-out and placement conditions,
  topics, `skipInbox` views and counts, merges and cascades, the
  apply-to-existing bound.
- `push`: one subscription per session, the total limit, endpoint moves,
  removal on revocation, revoke-all, pruning and rotation, refused inactive
  sessions and malformed keys, delivery bookkeeping, `Debug` redaction,
  push preferences and the VAPID public key.

The multi-process tests re-execute the test binary; the role is named by an
environment variable and the keys travel on stdin, never in argv or the
environment.

## Benchmark

```sh
cargo run --release -p offtray-storage --example bench            # 100 000 messages
BENCH_MESSAGES=20000 cargo run --release -p offtray-storage --example bench
```

On 2026-12-14, two release builds ran the same benchmark on an Apple M5 Pro
(macOS 27.2.1, default caches). The baseline used the storage code from
`24f572d` with the updated benchmark harness. Both loaded 100 000 synthetic
messages in 33 387 conversations across two accounts (seed 42, bodies of
60–200 words). Both reported 4 365 unread inbox conversations. This sample
has no pins, snoozes, high-priority overrides or app folders.

Times below include the async storage call and blocking pool hop. They
exclude HTTP, rendering and provider latency. Each operation ran five times
to warm the statement cache, then 50 times for counts, coverage, sync state,
search with coverage and the unread filter, or 200 times otherwise. Search
pages include the coverage check that the engine requests on every page.
The individual search queries below them omit that check.

| Operation                                   | Before p50 ms | Before p95 ms | After p50 ms | After p95 ms |
| ------------------------------------------- | ------------: | ------------: | -----------: | -----------: |
| Inbox, first page (50)                      |          0.17 |          0.19 |         0.17 |         0.18 |
| Inbox, page 11                              |          0.17 |          0.19 |         0.17 |         0.18 |
| Inbox, one account                          |          0.17 |          0.18 |         0.16 |         0.18 |
| Done, first page                            |          0.13 |          0.14 |         0.12 |         0.14 |
| View counts including totals                |         21.05 |         21.26 |         0.02 |         0.03 |
| Index coverage                              |         55.58 |         56.83 |         0.01 |         0.01 |
| Sync state, one account                     |          3.71 |          3.78 |         0.03 |         0.03 |
| Search page with coverage, common word (30) |         62.61 |         66.36 |         0.42 |         0.48 |
| Search page with coverage, unique old token |         56.19 |         57.43 |         0.10 |         0.13 |
| Common word alone                           |          5.47 |          5.68 |         0.41 |         0.44 |
| Long-tail word alone                        |          2.72 |          2.85 |         2.70 |         2.76 |
| Unique old token alone                      |          0.09 |          0.10 |         0.09 |         0.10 |
| Two words alone                             |          6.50 |          7.65 |         0.51 |         0.54 |
| `from:` filter alone                        |          6.48 |          6.57 |         6.46 |         6.53 |
| Unread filter alone                         |          0.14 |          0.16 |         0.14 |         0.17 |
| Recipient suggestions (8)                   |          0.45 |          0.47 |         0.45 |         0.47 |

- The new build loaded 100 000 messages with bodies through
  `commit_sync_batch` in 12.4 s (100 fsynced transactions). Other tests
  overlapped part of the baseline load, so the load times are not comparable.
- The new database occupied 293.1 MiB plus 1.9 MiB for the WAL. The process
  used 12.3 MiB of resident memory with the store open and idle, peaking at
  31.3 MiB during load and queries.
- The new build sealed and registered 2 000 raw messages of 4–64 KiB in 20
  transactions at 8.29 ms per blob, including durable file and directory
  flushes. It streamed 20 attachments of 2 MiB at 169 MiB/s and read them
  back at 2 362 MiB/s.

Earlier concurrency measurement (2026-11-30)

- During a 576 ms write transaction (debug build, `concurrency` test) 577
  read rounds (list + counts + search) completed with p50 0.77 ms and the
  worst lateness of a 5 ms Tokio timer was 4 ms.

The legacy TypeScript store recorded no numbers ("rerun rather than
quoting") and has since been removed, so no side-by-side run was made.

## Deviations from the legacy store

- One database file. Blobs are sealed files under a separate key (AES-256-GCM
  STREAM) instead of chunks in an attached SQLCipher database under the same
  key; blob integrity is the AEAD (no separate SHA-256).
- Header threading indexes the full References list (`message_refs`); the
  legacy store matched only Message-ID and In-Reply-To.
- Sessions store binary hashes (32-64 bytes), a CSRF secret and `revoked_at`;
  `revoke`/`revoke_all` replace deletion. New tables: passkeys, recovery
  codes, one-time codes, host config, owner enrolment, correspondents,
  adapter state.
- `ViewCounts.totals` added (see definition above).
- Search limit is 1..=100 (the contract's `SearchQuery`), not 200.
- Cursors are `1.<t>.<id>` strings (opaque to clients, strictly validated),
  not base64 JSON.
- `operations.run_once` runs its closure in a savepoint, so a failing
  operation leaves no side effects even if the caller continues the
  transaction.
- `outbox.cancel` returns `NotFound` for a missing job and `None` when too late
  (as legacy); `claim_due` takes its time from the store clock.
- Unicode NFC normalization of search terms is not applied (no normalization
  crate); FTS5's tokenizer folds diacritics in both composed and decomposed
  input.

## Limits and known limitations

- One writer at a time (SQLite). Long write closures delay other writers,
  never readers.
- Mailbox counts are local counts, not provider STATUS values.
- `rebuild_search_index` runs in batches; search is incomplete until it ends.
- Index caps: 200 References ids per message (first and most recent), 32
  terms per search field, 200 characters per term, 200 000 body characters.
- Small blobs cost two F_FULLFSYNCs each on macOS (~8 ms here): store raw
  messages with `seal_blob` and register them with the batch that references
  them; very high message rates should store raw sources lazily.
- `release_memory` frees SQLite caches but macOS RSS may not drop.
- `view_counts` still visits pinned, high-priority, snoozed and folder
  conversations. Counts cost more in mailboxes with many such entries.
- No Linux build was run here; the Linux rows of the build matrix are from
  the libsqlite3-sys build script and the scratch-crate build described above.
