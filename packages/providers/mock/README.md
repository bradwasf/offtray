# @shm/provider-mock

A faithful, deterministic, in-memory mail provider. Demo mode and nearly all
engine, API and UI tests run against it, so it behaves like a real provider
rather than a stub. It never touches the network.

All mail comes from `@shm/testing` and is fabricated (see that package's
README for the rule).

## Quick start

```ts
import { createMockProvider } from '@shm/provider-mock';

const { server, provider, clock } = await createMockProvider({
  dataset: 'demo', // 'demo' | 'empty' | 'large' | 'edge'
  persona: 'personal', // or 'work'
  model: 'labels', // or 'folders'
  seed: 'shm-demo-v1',
  now: Date.UTC(2026, 10, 30, 14),
});
await provider.connect(signal);
for await (const batch of provider.sync({ cursor: null, since: null, batchSize: 200 }, signal)) {
  /* ... */
}
```

## Two mailbox models

|                  | `labels` (Gmail-like)                                                      | `folders` (IMAP-like)                                   |
| ---------------- | -------------------------------------------------------------------------- | ------------------------------------------------------- |
| Membership       | many-to-many labels (`INBOX`, `SENT`, `DRAFT`, `SPAM`, `TRASH`, `Label_n`) | exactly one folder per copy (`F1`, `F2`, ...)           |
| Message key      | stable (`m0000002a`)                                                       | `folder/UIDVALIDITY/UID`; a move or copy re-keys        |
| Archive          | remove `INBOX`                                                             | move to the Archive folder (capability off without one) |
| Threads          | native `threadKey`                                                         | none (`threadKey: null`)                                |
| Snippet          | provider snippet                                                           | none                                                    |
| Sent copy        | saved by the provider (`sentCopy: 'provider'`)                             | appended by the adapter (`sentCopy: 'appended'`)        |
| `add_mailbox`    | add a label                                                                | COPY (new key)                                          |
| `remove_mailbox` | remove a label                                                             | `unsupported` (it would be an expunge)                  |
| Incremental sync | `history`                                                                  | `uid-poll`; mailbox resets (`mailbox_reset`)            |

`MockProvider.capabilities()` reports exactly these, and reflects missing
folders (`omitMailboxes: ['archive', 'junk']` turns `archive`/`spam` off).
`tlsInfo()` is `null` because there is no connection.

## Sync

Cursors are opaque, validated, and resumable after any batch. An initial sync
records a baseline in the server's change log first, emits mailboxes and then
every message that existed at the baseline (filtered by `since`), and then
continues with the log from the baseline, so mail delivered during the
initial sync is never lost and never duplicated. Incremental changes cover
new mail, flag changes, label deltas, removals, mailbox upserts/removals and
folder resets. An idle sync yields no batches.

`invalid_cursor` is thrown for malformed cursors, after `expireCursors()`, and
for cursors older than the retained log window (`maxLogEntries`, default
50 000).

## Control API (on `MockMailServer`)

| Area           | Methods                                                                                                                                                                                                             |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Mail           | `deliver(raw \| SyntheticMessage \| {from, subject, text}, {mailboxKey, flags, receivedAt})`, `findKeysByMessageId`, `allMessages`, `sentLog`                                                                       |
| Other client   | `setFlagsExternally(keys, add, remove)`, `mutateExternally(mutation)`, `expunge(keys)`                                                                                                                              |
| Mailboxes      | `createMailbox`, `renameMailbox`, `deleteMailbox`, `resetMailbox` (folders: UIDVALIDITY change)                                                                                                                     |
| Sync state     | `expireCursors()`                                                                                                                                                                                                   |
| Credentials    | `revokeCredentials()`, `restoreCredentials()` (every call then fails with `auth`)                                                                                                                                   |
| Failures       | `failures.inject({ operation, category, retryAfterMs, afterCalls, times, afterBatches })`, `failures.setLatency(op, ms)`, `failures.failMutationItems({ keys \| every, category })`, `failures.ambiguousNextSend()` |
| Delivery chaos | `chaos.duplicate`, `chaos.reorder` (deterministic per batch)                                                                                                                                                        |
| Clock          | `clock` (`VirtualClock` by default: `advance`, `advanceAsync`; `systemClock` for a live app)                                                                                                                        |
| Live demo      | `startLiveDemo({ meanIntervalMs, maxMessages })`, `stopLiveDemo()`, `idle()`; or `createMockProvider({ liveDemo: {...} })`. Off by default, deterministic on a virtual clock                                        |
| Durability     | `snapshot()`, `restore(snapshot)`, `subscribe(listener)`, `onChange` option                                                                                                                                         |

**Sends** are recorded in `sentLog` with the envelope (so Bcc handling can be
checked) and a `rawHadBccHeader` flag. Unknown or unconfirmed identities, a
mismatched envelope sender and invalid recipients are `rejected`. An
ambiguous send is accepted by the provider (it is in `sentLog`, and a labels
provider has saved its Sent copy) but reported as `unknown` with category
`ambiguous`.

**Durability.** `snapshot()` returns compact JSON of everything that is not
re-derivable from the seed: touched rows and tombstones, delivered, sent,
appended and draft mail (bytes base64), mailbox changes, the change log, the
cursor epoch and counters. A fresh demo server snapshots to about 3 KB.
`restore()` validates the JSON with a schema and refuses a snapshot of a
different dataset, seed, `now`, size or model. After a restore, previously
issued cursors stay valid. Pass `onChange` to persist after each change.

## Scale

Seeded messages are derived from the dataset on demand; only touched or added
rows live in memory. The test suite syncs the 100 000-message `large` dataset
(in a few seconds) and checks that the snapshot stays small.

## Tests

`test/conformance.test.ts` runs the `@shm/testing/conformance` suite against
the `labels` model, the `folders` model, and a `folders` server without
Archive and Junk folders. `test/server.test.ts` covers the demo datasets in
both models, snapshot/restore with live cursors, failure injection, chaos,
credentials, mailbox changes, the live demo and the large dataset.

Scripts: `typecheck`, `test`.

## Known limitations

- Searching is not modelled (`serverSearch: false`).
- Sending to the owner's own address does not deliver into the inbox.
- Deleting a label (labels model) is announced only by `mailbox_remove`; the
  engine must drop that membership itself.
- `uid-poll` is emulated with the same change log as `history`; only the change
  shapes (re-keying, resets) differ, not the transport mechanics.
