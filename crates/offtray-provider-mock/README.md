# offtray-provider-mock

A faithful, deterministic, in-memory mail provider. Demo mode and nearly all
engine and API tests run against it, so it behaves like a real provider
rather than a stub. It never touches the network. All mail is fabricated;
every address and host is on a reserved domain (tested).

Depends only on `offtray-contracts` among workspace crates (plus `serde`,
`serde_json`, `tokio`, `tokio-util`, `bytes`, `base64`, `async-trait`,
`tracing` and the pure-Rust `miniz_oxide`). `offtray-testkit` is a
dev-dependency only.

## Quick start

```rust
use offtray_contracts::capabilities::MailboxModel;
use offtray_provider_mock::{DatasetSpec, MockMailServer, MockProvider, MockTime, Persona};

let server = MockMailServer::builder()
    .dataset(DatasetSpec::Demo(Persona::Personal)) // Demo | Empty | Large { persona, count } | Custom(..)
    .model(MailboxModel::Labels)                   // or Folders
    .time(MockTime::virtual_at(now))               // or MockTime::Host(clock)
    .build()?;                                     // -> Arc<MockMailServer>
let adapter = MockProvider::new(server.clone());   // impl ProviderAdapter
adapter.connect(&cancel).await?;
```

## Two mailbox models

|                  | `labels` (Gmail-like)                                | `folders` (IMAP-like)                                        |
| ---------------- | ---------------------------------------------------- | ------------------------------------------------------------ |
| Mailbox keys     | `INBOX`, `SENT`, `DRAFT`, `SPAM`, `TRASH`, `Label_n` | `F1`, `F2`, ...                                              |
| Message key      | stable (`m0000002a`)                                 | `folder/UIDVALIDITY/UID`; a move or copy re-keys (`new_key`) |
| Archive          | drop `INBOX` (no archive mailbox)                    | move to the Archive folder; capability off without one       |
| Threads, snippet | native `thread_key`, provider snippet                | none                                                         |
| Sent copy        | saved by the provider (`SentCopy::Provider`)         | appended by the adapter (`SentCopy::Appended`)               |
| `AddMailbox`     | add a label                                          | COPY (new key)                                               |
| `RemoveMailbox`  | remove a label                                       | `unsupported` (it would be an expunge)                       |
| Incremental sync | `history`                                            | `uid-poll`, plus `mailbox_reset` on a UIDVALIDITY change     |

`MockProvider::capabilities()` reports exactly this and reflects missing
folders: `.omit_mailboxes(&[SystemFolder::Archive, SystemFolder::Junk])`
turns `archive` and `spam` off (`SystemFolder::Drafts` turns
`server_drafts` off). `move` and `star` are always on,
`server_search` and `create_mailbox` off, `push` and `send_as` on.
`tls_info()` is `None` (there is no connection).

## Data

- **Demo personas** (`personal`, `work`) are the packs `fixtures/demo-*.json`,
  embedded at compile time by `build.rs`: each pack is split into compact
  metadata JSON and one blob of decoded raw messages, both deflated
  (level 9). They are inflated only when an account first needs a persona,
  into their final buffers, and shared by every account of that persona in
  the process (a `Weak` cache frees them with the last account).
  `embedded_pack_sizes()` reports the numbers.
- **Rebasing** happens on read: the server anchors the dataset at the
  clock's "now" when it is built, shifted by whole weeks rounded **down**
  (`floor((now - referenceNow) / 1 week)`), so no message is in the future
  and weekday names in bodies stay right. Receive times and `Date` metadata
  move by the shift; in raw bytes only the `Date:` header line is rewritten
  (same zone, two-digit day); everything else is byte for byte the pack. A
  server anchored at `DEMO_REFERENCE_NOW` serves the packs unchanged.
- **`large`**: 1 to 100 000 (`LARGE_MAX`) cheap messages derived on demand
  from the seed and the index (threads in blocks of four, ~10 % inbox).
  Deterministic; nothing is stored per message.
- **`empty`**: the persona's mailboxes and identities, no mail.
- **`Custom(Arc<CustomDataset>)`**: caller-supplied raw messages with a
  location, user labels, flags and receive time; served byte for byte (used
  by the conformance harness).

Only touched or added rows are held in memory; a full sync of 100 000
messages materialises no rows.

## Sync

Pull-based, per the contract. Cursors are opaque (`mock1.` + base64url
JSON), validated, bounded in length, and carry the server generation (the
dataset anchor) and the cursor epoch. The first call records the baseline
(change-log head) **before** listing, and every initial-sync cursor carries
it; when the initial pass ends the sync continues with the log from the
baseline, so mail delivered during an initial sync is reported once and
never lost. Every cursor is resumable. At most `batch_size` changes per call
(also with chaos duplication); `more` is true while changes are known to be
waiting; an idle sync returns an empty batch with `more: false`. `since`
filters the initial sync and later changes of older mail. Progress is
reported during the initial sync (`total` fixed at its start).

`invalid_cursor` for: a malformed cursor, a cursor of another server
generation, after `expire_cursors()`, and for a position older than the
retained log (`max_log_entries`, default 50 000).

## Adapter (`MockProvider`)

```rust
MockProvider::new(server: Arc<MockMailServer>) -> MockProvider
MockProvider::with_options(server, AdapterOptions, state: Option<Arc<dyn AdapterStateStore>>) -> MockProvider
fn server(&self) -> &Arc<MockMailServer>
pub struct AdapterOptions { wait_window: Option<Duration>, persist_debounce: Duration, live_demo: Option<LiveDemoOptions> }
```

Every `ProviderAdapter` method: calls before `connect` fail `transient`;
a cancelled token yields `ProviderError::cancelled()` (checked first, and
while waiting on injected latency or a stall); revoked credentials fail
`auth`. `fetch_raw` never changes flags. `mutate` checks capabilities first
(`unsupported`, nothing changes), then reports per item, in request order:
`applied`, `noop` (already in that state), `not_found`, or `failed` (with an
injected category); folder moves and copies carry `new_key` and
`new_mailbox_key`. Unknown, unselectable or protected targets (`SENT`,
`DRAFT` in the labels model) fail the whole request (`not_found` /
`permanent`). `save_draft` replaces `replace_key`; `delete_draft` of an
unknown key is a no-op, of a non-draft `permanent`. `send` returns
`Ok(Rejected)` for an unknown or unconfirmed identity, a mismatched envelope
sender, no or invalid recipients and empty bytes; otherwise the message is
recorded in the sent log (envelope recipients including Bcc; whether a
`Bcc:` header leaked), the Sent copy follows the model, the draft is removed.
`wait_for_changes` returns `Changed` as soon as the server has a change this
adapter has not reported (or the cursor epoch changed), sleeps on a watch
channel otherwise (no polling), returns `Quiet` after `wait_window`, fails
`transient` on `disconnect`, `auth` on revocation, `cancelled()` on cancel.

## Control API (`MockMailServer`)

| Area         | Methods                                                                                                                                                                                                                                                                                                                                                                     |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Mail         | `deliver(raw: Bytes, &DeliverOptions { mailbox_key, flags, received_at, labels }) -> Result<String>`, `deliver_text(from, subject, text)`, `append(raw, mailbox_key, flags)`                                                                                                                                                                                                |
| Inspect      | `all_messages()`, `message(key)`, `raw(key)`, `find_keys_by_message_id(id)`, `sent_log() -> Vec<SentRecord>`, `list_mailboxes()`, `list_identities()`, `role_key(role)`, `mailbox_key_by_name(name)`, `head()`, `version()`, `subscribe()`, `materialized_rows()`, `anchor()`, `rebase_shift_ms()`                                                                          |
| Other client | `set_flags_externally(keys, add: &[Flag], remove: &[Flag]) -> MutationOutcome`, `mutate_externally(&ProviderMutation)`, `expunge(keys) -> usize`                                                                                                                                                                                                                            |
| Mailboxes    | `create_mailbox(name, parent) -> Result<String>`, `rename_mailbox(key, name)`, `delete_mailbox(key)` (labels: `mailbox_remove` only; folders: every copy removed), `reset_mailbox(key)` (folders: UIDVALIDITY change)                                                                                                                                                       |
| Sync state   | `expire_cursors()`                                                                                                                                                                                                                                                                                                                                                          |
| Credentials  | `revoke_credentials()`, `restore_credentials()`, `credentials_revoked()`                                                                                                                                                                                                                                                                                                    |
| Failures     | `failures() -> &FailureInjector`: `inject(FailureRule::new(op, category).retry_after(d).after_calls(n).times(m) / .always()) -> RuleId`, `FailureRule::any(category)`, `remove(id)`, `clear()`, `set_latency(Some(op) / None, d)`, `stall(op) -> StallGuard`, `fail_mutation_items(PartialFailure { keys, every, category, times })`, `ambiguous_next_send(n)`, `calls(op)` |
| Chaos        | `set_chaos(Chaos { duplicate, reorder })` (incremental batches, deterministic per batch)                                                                                                                                                                                                                                                                                    |
| Clock        | `time() -> &MockTime`; `MockTime::virtual_at(instant)` with `VirtualClock::advance(d)`, `pending_timers()`; or `MockTime::Host(Arc<dyn Clock>)` (Tokio timers)                                                                                                                                                                                                              |
| Live demo    | `start_live_demo(LiveDemoOptions { mean_interval, max_messages })`, `stop_live_demo()`, `live_demo_running()`, `live_demo_idle().await`                                                                                                                                                                                                                                     |
| Durability   | `snapshot() -> String`, `restore(&str) -> Result<(), SnapshotError>`                                                                                                                                                                                                                                                                                                        |

`Operation` is one of `Connect`, `ListMailboxes`, `ListIdentities`, `Sync`,
`FetchRaw`, `Mutate`, `SaveDraft`, `DeleteDraft`, `Send`, `WaitForChanges`.
An ambiguous send is accepted by the provider (it is in the sent log, a
labels provider saved its Sent copy) but reported as `Unknown` with
category `ambiguous`. Likewise `ambiguous_next_draft_save(n)` stores the next
`n` drafts but reports each save as an `ambiguous` error (ADR 0019 tests).

**Live demo.** Off by default: no task, no timer. When on, one task parks
on a timer of the server's clock (a Tokio timer, or a virtual sleeper that
only `advance` wakes) and never polls. Arrival `n` is planned from arrival
`n-1` (gap 0.5x to 1.5x of the mean, from the seed) and its content depends
only on the seed and `n`, so a virtual clock gives identical arrivals every
run. The arrival counter is part of the snapshot.

## Durability

`snapshot()` is `mocksnap1.` + base64(deflate(JSON)) of everything not
re-derivable from the seed: touched rows and tombstones, delivered, sent,
appended and draft mail (deduplicated blobs), mailbox changes, the change
log, epoch, counters and the dataset **anchor**. A fresh demo server
snapshots to well under 5 KB. `restore()` validates shape and consistency,
refuses a snapshot of another dataset, persona, seed, size, model or folder
layout, and re-anchors the dataset at the snapshot's anchor, so receive
times and previously issued cursors stay valid after a restart.

Through `AdapterContext.state` (factory-built adapters): the first `connect`
loads the stored snapshot and restores it (an unreadable one is logged by
category and replaced, so old cursors fail `invalid_cursor` and the engine
resyncs); with nothing stored it saves at once, persisting the anchor.
While connected, a task waits on the change channel and saves once after
`persist_debounce` of quiet; `disconnect` stops it and saves if anything
changed.

## Factory (`MockProviderFactory`, kind `mock`)

```rust
MockProviderFactory::new(MockFactoryOptions {
    profiles: vec![AccountProfile { persona: Persona::Personal, model: MailboxModel::Labels },
                   AccountProfile { persona: Persona::Work, model: MailboxModel::Folders }], // default
    seed: "offtray-demo-v1".into(),
    large_count: 10_000,
    live_demo: None,                       // Some(LiveDemoOptions { .. }) for a lively demo
    persist_debounce: Duration::from_secs(2),
    wait_window: None,
    time: None,                            // default: MockTime::Host(ctx.clock)
});
factory.set_next_profile_index(existing_mock_accounts);
factory.create_mock(&ctx) -> Result<Arc<MockProvider>, ProviderError>  // keeps the concrete type
```

- `presets()`: one preset, `mock-demo`, "Demo mailbox (synthetic mail)",
  status `fixture-tested`.
- `setup(CreateAccountRequest::Mock { dataset, display_name })`: validates
  the request, takes the next profile, and returns config
  `{ "dataset", "persona", "model", "seed" }` (plus `"count"` for `large`),
  empty credentials `{}`, the display name (default `Demo (Personal)`), the
  persona's fabricated owner address (`nora.castellan@example.com`,
  `nora@quillmere.example`) and preset `mock-demo`.
- `create_adapter(ctx)`: parses the config strictly (`MockAccountConfig`,
  unknown fields refused, `count` only and always for `large`, 1-100 000),
  requires empty credentials, builds the server and an adapter persisting
  through `ctx.state`. No I/O.

## Footprint (measured 2026-11-30, macOS arm64, release, `examples/footprint.rs`)

| What                                                      | Result                                                 |
| --------------------------------------------------------- | ------------------------------------------------------ |
| Embedded packs in the binary                              | 666 904 bytes compressed (source JSON 1 613 698 bytes) |
| Release binary with vs without the packs                  | 1 901 808 vs 1 224 816 bytes: +676 992 bytes           |
| Peak RSS, runtime only (`baseline`)                       | 2.4 MiB                                                |
| Peak RSS, both personas synced and every raw message read | 5.5 MiB                                                |
| Peak RSS, 100 000-message `large` sync (batches of 1 000) | 4.5 MiB, 0.25 s                                        |

## Tests

| Target                 | Covers                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tests/conformance.rs` | The `offtray-testkit` conformance suite against `mock_labels`, `mock_folders`, `mock_folders_no_archive_junk` (custom harness, one test per case, inapplicable cases `ignored, <reason>`)                                                                                                                                                                                                                                                                                                                             |
| `tests/demo.rs`        | Both personas in both models synced completely and checked against the packs; exact bytes without rebasing; whole-week rebasing rewrites only `Date:`; same seed and now give identical state; every served message (demo, large, live demo, deliveries) uses reserved domains only                                                                                                                                                                                                                                   |
| `tests/control.rs`     | Every `SyncChange` kind; mirror equals provider truth after 300 random operations; mutation semantics per model; threads; mailbox create/rename/delete/reset; failure-injection matrix (10 operations x 10 categories, `retry_after`, `after_calls`, `times`, `any`); latency and cancellation on the virtual clock; stall; partial bulk failure; ambiguous send; send validation and Bcc leak; drafts; credentials; truncated, expired and foreign cursors; chaos within `batch_size`; `wait_for_changes`; live demo |
| `tests/durability.rs`  | Snapshot round trip with cursor continuity in both models; re-anchoring; refused snapshots; restart through `AdapterStateStore`; debounced save                                                                                                                                                                                                                                                                                                                                                                       |
| `tests/factory.rs`     | Preset, setup, profiles, config and credential validation, end to end                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `tests/large.rs`       | 100 000 messages in batches of 1 000, no rows materialised, RSS growth bounded                                                                                                                                                                                                                                                                                                                                                                                                                                        |

`examples/footprint.rs` measures resident memory (see its header).

## Known limitations

- Header metadata of delivered, sent and appended mail comes from a small
  provider-side parser (`src/mime.rs`: unfolding, RFC 2047 in UTF-8 and
  Latin-1, address lists with groups, first `text/plain` part for the
  snippet). The engine's authoritative parser is `offtray-mail`.
- Searching is not modelled (`server_search: false`); `create_mailbox` is
  off (mailboxes change only through the control API).
- Sending to the owner's own address does not deliver into the inbox.
- `uid-poll` is emulated with the same change log as `history`; only the
  change shapes (re-keying, resets) differ.
- With the host clock, the demo anchor is "now" at the first connect of a
  new account; dates inside some bodies (flagged `absoluteDatesInContent` in
  the packs) are not rebased.
