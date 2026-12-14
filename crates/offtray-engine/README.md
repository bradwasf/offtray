# offtray-engine

The sync and mutation engine: one sync worker per account, the durable
mutation outbox, the send pipeline, the snooze waker, body fetching and
prefetch, and the event stream. The HTTP server codes against
[`MailEngine`](src/api.rs) only; plain reads (lists, counts, mailboxes,
drafts, preferences) go straight to `offtray-storage`.

The engine knows providers only through `ProviderFactory` / `ProviderAdapter`
(`offtray-contracts`). Dependencies: `offtray-contracts`, `offtray-storage`,
`offtray-mail`, `offtray-security` (no default features: secret stores and
CSPRNG helpers), `tokio`, `tokio-util`, `tracing`, `serde`, `serde_json`,
`bytes`, `async-trait`, `thiserror`. Dev: `offtray-provider-mock`,
`offtray-testkit`, `tempfile`.

## Construction

```rust
use offtray_engine::{build_engine, EngineDeps, EngineOptions};

let engine = build_engine(EngineDeps {
    store,                         // offtray_storage::Store (owned by the server; never closed by the engine)
    secrets,                       // Arc<dyn offtray_security::secret_store::SecretStore>
    providers: vec![mock, imap],   // Vec<Arc<dyn ProviderFactory>>, one per kind
    clock: Arc::new(SystemClock),  // Arc<dyn Clock>
    options: EngineOptions::default(),
});
engine.start().await?;             // recovery, then workers and schedulers
// ...
engine.stop().await;               // graceful, idempotent; a new engine can start on the same store
```

`SecretStore` is `offtray_security::SecretStore` (re-exported at the crate
root).

### `EngineOptions` (defaults)

| Field                                                                                 | Default                                                                                  | Meaning                                                                          |
| ------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| `timer`                                                                               | `None` (Tokio timers on `clock`)                                                         | Every wait goes through this `Timer`; tests pass a `ManualClock`                 |
| `initial_sync_window`                                                                 | 90 days                                                                                  | Initial sync covers recent mail first; `None` = everything at once               |
| `backfill_history`                                                                    | `true`                                                                                   | After the window, a second full pass fetches the rest; coverage becomes complete |
| `sync_batch_size`                                                                     | 500                                                                                      | Upper bound of changes per `adapter.sync` call                                   |
| `poll_interval`                                                                       | 5 min (+ up to 10 % jitter)                                                              | Incremental sync cadence for adapters without push                               |
| `provider_call_timeout`                                                               | 5 min                                                                                    | Every provider call except waiting and sending is cancelled after this           |
| `retry_policy`                                                                        | `offtray_mail::retry` defaults (1 s base, 5 min cap, 12 attempts, Retry-After clamp 1 h) | Sync, mutations, sends                                                           |
| `prefetch_window`                                                                     | 14 days                                                                                  | Background body prefetch covers mail received within this window                 |
| `prefetch_max_bytes`                                                                  | 2 MiB                                                                                    | Larger messages are opened on demand only                                        |
| `prefetch_concurrency` / `fetch_concurrency`                                          | 2 / 4                                                                                    | Concurrent background / on-demand body fetches (whole engine)                    |
| `max_message_bytes`                                                                   | 50 MiB                                                                                   | Larger messages are never downloaded (`too_large`)                               |
| `max_attachment_bytes` / `max_draft_attachments` / `max_draft_attachment_total_bytes` | 25 MiB / 50 / 25 MiB                                                                     | Draft attachment caps                                                            |
| `scheduled_send_grace`                                                                | 15 min                                                                                   | A scheduled send overdue by more is held (see below)                             |
| `send_concurrency`                                                                    | 2                                                                                        | Concurrent sends (whole engine)                                                  |
| `oauth_ttl` / `max_pending_oauth`                                                     | 10 min / 16                                                                              | Pending OAuth authorizations                                                     |
| `event_capacity`                                                                      | 256                                                                                      | Broadcast channel capacity                                                       |

## Architecture

```text
            MailEngine (engine.rs)
                 |
   +-------------+---------------+-------------------+------------------+
   |             |               |                   |                  |
 per account:  send scheduler  snooze waker     body prefetch      event flusher
 sync worker   (outbox.rs)     (schedulers.rs)  (bodies.rs)        (schedulers.rs)
 mutation worker
 (sync.rs, actions.rs)
```

Tasks (all stop on one root `CancellationToken`; `stop()` awaits every one):

- **Sync worker** (one per account, `sync.rs`). Connect (adapter built from
  the stored config and the credentials in the secret store), reconcile
  mailboxes and identities (on connect and after errors only), then pull
  `adapter.sync` batches; each batch and its cursor commit in one
  `commit_sync_batch` transaction, until `more` is false. Then it parks on
  `adapter.wait_for_changes` (a dedicated child token; a `request_sync`
  cancels it cleanly), or on one poll timer when the adapter answers
  `Unsupported`. `request_sync` is a `Notify` permit: requests coalesce and
  a sync never overlaps another.
- **Mutation worker** (one per account, `actions.rs`). Claims the account's
  next due mutation (storage: FIFO, single-flight), applies its steps through
  `adapter.mutate`, records the outcome. Parks on a `Notify`, plus one timer
  for the earliest retry time when something is waiting.
- **Drafts worker** (one per account, `drafts_sync.rs`, ADR 0023). Pushes
  due drafts, removes replaced or discarded provider copies from its delete
  queue, and reconciles provider drafts after each completed sync. Parks on
  a `Notify` plus one timer at the earliest due push or delete; holds the
  account's `provider_lock` while it calls the provider.
- **Send scheduler** (one, `outbox.rs`). One timer at the earliest `send_at`;
  claims due jobs atomically and hands them to at most `send_concurrency`
  sender tasks (a `JoinSet`).
- **Snooze waker** (one). One timer at the earliest active snooze.
- **Body prefetch** (one). Woken after sync batches that created messages;
  one timer only while an account is in prefetch backoff.
- **Event flusher** (one). Coalesces what producers recorded into events.

Per account a `provider_lock` serializes "apply a provider mutation and
commit its outcome" with "pull a sync batch and commit it", so a batch can
never interleave with a half-recorded mutation (this is what makes folder
re-keying reliable).

**Idle is idle.** With push adapters an idle account holds one pending
`wait_for_changes` call and no timer; the schedulers hold a timer only when
a snooze, a send or a retry is actually due later. Measured: zero adapter
calls and zero timer wake-ups over a virtual week (test
`idle_is_idle_and_persistent_failure_is_no_hot_loop`) and in real time (see
Footprint). Bounded everything: the broadcast channel, the pending OAuth map,
event coalescing (at most 50 conversation ids per event), prefetch batches
of 8 with bounded concurrency, removal in chunks of 500, provider calls with
a timeout. Nothing is held in memory per message: full reconciliation marks
seen messages in the database.

**Time.** All time comes from the injected `Clock`; all waiting from the
`Timer` (`TokioTimer` in production: Tokio sleeps measured against the
clock, re-checked at least every 15 minutes so a host that slept or a clock
jump delays a wake-up by at most one chunk; `ManualClock` in tests: virtual
time, counts wake-ups).

**Logging.** `tracing` events with names, counts, durations, categories and
an opaque account alias (`acct-` + 8 characters of a hash of the id). Never
subjects, bodies, addresses, filenames or credentials.

## Sync

- **Full passes.** A null cursor starts a full pass: the generation is
  incremented and every message upserted by the pass is stamped with it
  (`messages.seen_gen`). When the pass reports `more: false`, messages of
  the account not stamped (inside the pass's window) are removed in chunks;
  they leave tombstones, and conversations holding drafts, pins, priority,
  snoozes or pending mutations are kept (storage rule). This is the initial
  sync of a new account (window: `initial_sync_window`), the reconciliation
  after `invalid_cursor` (same window as before; drafts, pins, snoozes,
  priorities and pending mutations survive), and the history backfill
  (window: none). A crash mid-pass resumes from the committed cursor with
  the persisted generation.
- **Coverage** is honest: `coverage.complete` only after a pass without a
  window; `oldest_synced_at` is the oldest message held.
- **Batches** are robust against duplicated and reordered delivery: mailbox
  upserts are applied first, a key removed anywhere in a batch is not
  resurrected by an upsert or flag change of the same batch (provider keys
  are never reused), every other change is idempotent. Known limit: label
  deltas (`MessageMailboxes`) adding and removing the same label of the same
  message within one batch are order-sensitive; a provider that reorders
  must send full upserts for those.
- **Errors.** `is_cancelled()` first, then `next_retry_delay`:
  `Retry`/`Reconcile` wait (jittered, Retry-After honoured; phase `backoff`,
  `next_retry_at` set); `invalid_cursor` resets the cursor and reconciles at
  once; `auth` sets `auth_required` and parks until the credentials change
  (credential sink), the owner retries (`request_sync`) or resumes;
  `permanent`/`tls`/`unsupported` set `error` and park likewise; after the
  retry budget a long outage keeps retrying every 15 minutes in phase
  `error` (no hot loop: at most ~4 attempts an hour). One account failing
  never blocks another.
- **`SyncState`**: phase, last attempt/success, next retry, redacted error
  (category + display-safe message), pending/failed mutation counts,
  progress of the running pass, coverage, `tls` from `adapter.tls_info()`.

### Conversation assignment

- `nativeThreads`: the provider thread key, made account-scoped with
  `offtray_mail::threading::native_thread_key` (storage finds or creates the
  conversation).
- Otherwise `offtray_mail::threading::assign_conversation` with a lookup on
  the open transaction (`find_by_message_ids`: Message-IDs, the full
  References index and tombstones, of this account only); merges fold the
  bridged conversations into the smallest id.
- **Folder copies** (folders model; e.g. self-addressed mail in Inbox and
  Sent). Each copy stays its own message row: identity is the provider key
  (folder + UIDVALIDITY + UID), and actions address every copy. A new copy
  is recognised as the same message only when Message-ID **and** Date,
  From and Subject all agree with a stored message; it then joins that
  message's conversation and is marked `copy_of` it. Conversation details
  and counts show one logical message per copy group (the primary, with the
  mailboxes of every copy; unread/starred if any copy is). When the primary
  goes, the oldest copy is promoted. A Message-ID alone never decides
  identity.
- **Collisions.** A stored message with the same Message-ID that is not a
  copy means the id is reused or forged: the threading module gets
  `message_id_collision = true` (the id is neither looked up nor indexed),
  and the new row is stored without that Message-ID so later lookups are not
  pulled into, or merging, unrelated conversations.

### Side effects of new mail

- `new_mail` events for newly arrived unread inbox mail (one logical message
  per copy group), never during a full pass (initial sync, reconciliation,
  backfill), and never for mail whose conversation is in a `skipInbox`
  folder (ADR 0025). Web Push and native notifications follow `new_mail`.
- **Topics and routing (ADR 0025).** When a message is first stored its
  topic is classified from the header signals
  (`offtray_mail::folders::classify_topic`); re-syncs never change it. In
  the same transaction, `folders().route_new_message` applies the routing
  rules (sender, then the longest domain, then topic; account-specific
  before every-account) when the new message is inbox-placed and its
  conversation has no membership and no opt-out. A routed batch emits
  `changed` with scope `folders`. Nothing is written to the provider.
- A new message that lands in the inbox of a **snoozed** conversation
  cancels the snooze (the conversation returns to the inbox).
- **Done, then a reply.** Done archives only the conversation's inbox
  messages. A later reply lands in the inbox (the provider files it), so the
  conversation has an inbox message again and is back in the inbox view;
  the earlier messages stay archived. Mixed-label Gmail threads behave the
  same way: membership is per message, the inbox view shows a conversation
  while any of its messages carries INBOX.
- An `unknown` send whose Message-ID appears in Sent becomes `sent` (its
  hidden draft is deleted).

## Actions (durable outbox)

`perform_action` validates the request and every target (`not_found` for
unknown conversations/messages, a mailbox of another account is invalid),
checks capabilities for every account involved (a missing one refuses the
whole request with `unsupported`; nothing changes, nothing is recorded),
expands the targets into the exact message set below, records the operation
(`operations.run_once`, idempotent on `operation_id`: a replay returns the
stored result and does nothing else; the same id for another request is
`conflict`), applies the expected state locally (optimistic), enqueues one
provider mutation per account, and returns `queued` (or `applied` when
nothing needs the provider). The stored result is brought up to date as
mutations finish: `applied`, `partially_failed` or `failed` with per
conversation failures.

`message_ids` narrow an action to those messages. Otherwise:

| Action                                                               | Messages of each conversation                                            | Provider operation                                       | Capability                                                                 |
| -------------------------------------------------------------------- | ------------------------------------------------------------------------ | -------------------------------------------------------- | -------------------------------------------------------------------------- |
| `done`                                                               | inbox-placed                                                             | `Archive` (labels: drop INBOX; folders: move to Archive) | `archive`                                                                  |
| `restore`                                                            | placed in archive, trash or junk                                         | `RestoreToInbox`                                         | -                                                                          |
| `mark_read`                                                          | unread                                                                   | `SetFlags +seen`                                         | -                                                                          |
| `mark_unread`                                                        | the latest message that is not the owner's sent mail or a draft, if read | `SetFlags -seen`                                         | -                                                                          |
| `star`                                                               | the latest received message, only if none is starred                     | `SetFlags +flagged`                                      | `star`                                                                     |
| `unstar`                                                             | starred                                                                  | `SetFlags -flagged`                                      | `star`                                                                     |
| `trash`                                                              | not already in trash                                                     | `Trash`                                                  | `trash`                                                                    |
| `spam`                                                               | not in junk, sent or drafts                                              | `Spam`                                                   | `spam`                                                                     |
| `not_spam`                                                           | junk-placed                                                              | `RestoreToInbox`                                         | `spam`                                                                     |
| `move` (`mailboxId`)                                                 | not already there, not sent or drafts                                    | `Move`                                                   | `move`; target not Sent/Drafts                                             |
| `add_label` / `remove_label` (`mailboxId`)                           | lacking / carrying the label                                             | `AddMailbox` / `RemoveMailbox`                           | labels model and a label (folders: `unsupported`, never a copy or expunge) |
| `pin`, `unpin`, `set_priority`, `snooze` (`snoozeUntil`), `unsnooze` | conversation-level, app-only                                             | none, ever                                               | -                                                                          |
| `set_folder` (`folderId`, or `null` to take out and opt out)         | conversation-level, app-only; the folder must exist (`not_found`)        | none, ever                                               | -                                                                          |

`done`, `trash`, `spam` and `move` also cancel an active snooze of the
conversation (restored by undo).

**The mutation worker** resolves message ids to their current provider keys
at execution time, applies the steps in order, and per item: `applied` /
`noop` (with `new_key`: re-key the row, keeping its id, body, drafts and
app-local data), `not_found` (gone: the next sync reconciles), `failed`
(that item is rolled back and recorded as a failed mutation for its
conversation; the others stay applied: `partially_failed`). Whole-request
errors retry by category (`transient`, `rate_limited` with backoff and
Retry-After; past the retry budget transient failures keep retrying every
15 minutes for up to 72 hours so an outage never loses the owner's actions);
`auth` keeps the mutation queued until the credentials work again;
`conflict`/`not_found` reconcile; `permanent`, `unsupported`, `tls`,
`ambiguous` fail for good. A final failure rolls the local state of its
messages back (only fields that still hold what the mutation expected) and
marks the conversations `failed` with a redacted reason.

**Stale-state protection.** While a mutation is queued or in flight, sync
data for its messages is overlaid with the mutation's expected state (flags
and membership it changes; other fields flow through): a batch pulled before
the provider applied it cannot undo the optimistic state. Once the mutation
is applied (or failed) the overlay is gone and the provider is authoritative
again, so genuine later changes by other clients win.

**Undo** (`undo_action`, idempotent: its operation id is derived from the
original). Every action that changed something is undoable. The inverse is
computed at action time from each message's previous state: flags back,
labels re-added/removed, folder copies moved back to their previous folder;
app-only metadata (pin, priority, snooze, a snooze cancelled by the
action, and folder membership, including "none" and an opt-out) restored. If the original mutation is still queued it is cancelled
instead (no provider round trip); if it already failed there is nothing to
do; otherwise the inverse is queued behind it.

## Snooze

App-only. `snoozeUntil` is a UTC instant (validated: in the future, at
least a minute, at most five years); the owner's IANA timezone from the
preferences is stored with it. Snoozed conversations leave the inbox view
(storage views). One timer waits for the earliest snooze; due snoozes are
marked woken in the order they would have woken (`plan_missed_wakes`), also
right after a restart for overdue ones. When in doubt, wake: an overdue
snooze no longer hides its conversation even before the waker runs. New
inbox mail on the conversation, and `done`/`trash`/`spam`/`move`, cancel the
snooze. Waking does not touch the provider; the conversation is back in the
inbox if it still has inbox mail (a snoozed conversation that was archived
stays in Done).

## Drafts and sending

Drafts are kept on this server and synchronized with the provider when
the account has `server_drafts` (ADR 0023, see "Provider drafts" below).
Revisions are checked (`conflict` with `current_draft`); replies and forwards are
prefilled with `build_reply_draft` from the source message, which must
belong to the same account (`not_found` otherwise); forwards carry the
source's non-inline attachments (within the caps); identities must belong
to the account; HTML goes through `sanitize_compose_html`; recipients are
checked for header injection and limits (completeness is checked when
sending); attachments are sealed blobs with sanitized names and normalized
types, under the caps.

`send_draft` validates (revision, identity, recipients), builds the MIME
message **once** (`BuildPurpose::Transmit`: no Bcc header; the envelope
lists every To, Cc and Bcc recipient; a fresh random Message-ID), seals it,
and in one transaction registers the blob, creates the job (idempotent on
`idempotency_key`) and hides the draft (`drafts.send_job_id`: out of the
draft list and locked while queued).

```text
undo_window (now + undoSendSeconds) --+
                                      +--claim (durable, atomic)--> sending --> sent      (draft deleted)
scheduled (send_at) ------------------+                                     +-> failed    (draft restored)
     |                                                                      +-> unknown   (never retried)
     +--cancel--> cancelled (draft restored)            startup: sending --> unknown
```

- The job is marked `sending` durably (committed, fsynced) before
  `adapter.send`; a process that dies there leaves it `sending`, and
  `start()` turns it `unknown`.
- `Accepted` -> `sent`. `Rejected` -> `failed`, draft restored, redacted
  reason. `Unknown` (or an `ambiguous` error) -> `unknown`: **never retried
  automatically**; it becomes `sent` when sync finds its Message-ID in Sent
  (also checked immediately). An `Err` means nothing was submitted:
  `transient`/`rate_limited` retry with backoff, anything else fails and
  restores the draft; a send cut by shutdown is retried at its original time
  on the next start.
- Overdue scheduled sends follow `decide_scheduled_send`: at most
  `scheduled_send_grace` late they go out; later they are **held for the
  owner**: `failed` with a message saying why, the draft still attached
  (hidden), and `OutboxItem.actions = [send_now, restore_draft]`.
  Undo-window sends were explicitly sent and go out after a restart.
- **Owner decisions** (`resolve_outbox_item`, route `resolveOutboxItem`):
  nothing is decided automatically.
  - `unknown` ("delivery uncertain"): `actions = [mark_sent, restore_draft]`.
    `mark_sent` finalises it as `sent` and discards the draft;
    `restore_draft` ends it `cancelled` and returns the draft to Drafts (the
    owner may send it again, knowingly risking a duplicate).
  - held: `send_now` re-queues the same message (`scheduled`, due now);
    `restore_draft` as above.
  - A decision the item does not offer (any more) is `conflict`.
- **Raw messages are released** once a job no longer needs them: when it
  ends `sent` (also by reconciliation), `cancelled`, or `failed` with its
  draft restored, the sealed source is unreferenced and its blob deleted
  (storage `outbox().release_raw_blob`). Held and `unknown` jobs keep it
  (send now / decide), and reconciliation of `unknown` uses the Message-ID,
  not the bytes.
- The engine never appends a Sent copy itself: the adapter's outcome
  (`Provider` / `Appended` / `None`) is followed, and sync brings the copy.
- Outbox events blank the subject (mail content); clients refetch the list.

### Provider drafts (ADR 0023)

Only for accounts whose adapter reports `server_drafts` (Gmail; IMAP with
UIDPLUS and a Drafts folder; the mock). Otherwise drafts stay `local`.

- **Push.** Every edit (content or attachments) schedules a push 5 s after
  the last change, never later than 30 s after the first unsaved one
  (`drafts.push_after`/`push_deadline`). An empty new draft is not pushed.
  The worker commits a fresh sequence number and Message-ID
  (`<token.seq@domain>`, one 32-hex token per draft) **before** calling
  `save_draft(raw, replace_key)`, then records the new key, guarded by the
  revision it pushed. A replaced key goes to the delete queue (a no-op when
  the adapter already removed it). Up to 20 pushes per round.
- **Failures.** Transient and ambiguous failures retry with backoff
  (`syncState: error`); an `unsupported` answer stops pushing (`local`);
  cancellation reschedules. A retry after an ambiguous save is a new copy
  with the same token, and reconciliation removes whichever is not current.
- **Delete queue** (`draft_provider_deletes`). Once per (account, key):
  after a replace, on discard and after a send. Finished rows are kept 30
  days as suppression marks so a copy whose delete was already decided is
  never imported again. Conflicts, `unsupported` and permanent errors are
  not retried.
- **Pull.** After each completed sync the worker reads the provider drafts
  synced into the index (at most 2000) and plans: link (our current copy),
  adopt (edited elsewhere, no unsaved local edits: the content is replaced
  and the revision bumped), conflict (edited elsewhere while we had unsaved
  edits: the provider version becomes a new draft and both carry
  `syncConflict`), deleted elsewhere (removed locally if no unsaved edits,
  else detached and pushed again), import (a draft made elsewhere becomes a
  local draft, up to 25 per round) or delete (a stale copy of ours). Drafts
  whose Message-ID the index could not keep are fetched and parsed first;
  while any stays unknown, nothing is treated as deleted.
- **Counts.** A provider copy held by a local draft is not counted again in
  the Drafts view or the conversation's draft count.
- **Logs** carry the account alias, categories, counts and durations only.

## Bodies

`message_body` fetches the raw source on demand (`fetch_raw`, never marks
read), seals it into the blob store, parses it with `offtray-mail` (in a
blocking task), stores text, the ORIGINAL HTML, raw headers, attachment
metadata and the receiving alias (Delivered-To / X-Original-To / Envelope-To
only when it is one of the account's identities), updates the snippet when
the provider gave none, and indexes it. HTML is sanitized at read time
(`sanitize_email_html`) and the result cached in memory (`html_cache.rs`:
keyed by message, remote-images mode, `SANITIZER_VERSION` and a digest of the
stored HTML; at most 64 entries and 8 MiB, least recently used first; dropped
when a body is stored), so reopening a message does not run the sanitizer
again; all parse and sanitize work is bounded (see "Body work
budget" below); `cid:` images are resolved from the parsed parts of
the sealed source; remote images load only when asked and the preference is
not `never`. Messages above `max_message_bytes` are never downloaded
(`too_large`, `truncated: true`). `open_attachment` requires the attachment
to belong to the message (and so to its account), re-validates the filename
and type, and takes the bytes from the stored source. Background prefetch
fetches and parses recent mail without sealing the source (sealed when the
owner opens it), with bounded concurrency, one transaction per batch of 8,
per-account backoff, and `error` state for messages that cannot be fetched.

### Body work budget (security review F-10)

Parsing and sanitizing run on blocking threads that cannot be cancelled,
and a hostile message can make one run take minutes (`body_work.rs`):

- **Single flight:** opening a message runs one computation per (message,
  remote-images mode) in a task of its own; concurrent and repeated opens
  share it, a request that gives up neither cancels it nor starts another,
  and a failure is remembered for 30 s.
- **Pool:** `body_workers` (2) blocking workers (utility priority in the
  server) and a queue of `body_queue` (16); a full queue answers
  `unavailable` with `retryAfterSeconds` instead of piling up work. Prefetch
  may use one worker only.
- **Budget:** a request waits at most `body_budget` (10 s). A job that runs
  longer finishes once and the message is recorded as too expensive for
  this `SANITIZER_VERSION` (storage `render_blocks`, persistent, with the
  time recorded): every open within `OVERRUN_RETRY_AFTER` (1 hour) answers
  at once with `MessageBody.notice = too_expensive`, no HTML and the plain
  text when there is one (the UI offers the original via
  `getMessageSource`); prefetch marks it `error` and never retries it;
  replies refuse to quote it while the record exists. An overrunning job
  gives its worker back while an overrun slot is free, so one pathological
  message never starves the rest (at most 2 workers + 2 overruns run at
  once).
- **Retry after the cool-down** (review note I-12): the budget is wall-clock
  time, so a benign message on a loaded host can overrun too. After
  `OVERRUN_RETRY_AFTER` (on the injected clock) the next open runs the work
  again under the same budget and single flight: success removes the record
  (and quoting works again), another overrun restarts the cool-down. A
  hostile message costs at most one overrunning job per hour and
  remote-images mode, and only when the owner opens it. Thread CPU time is
  not used: the standard library does not expose it, and reading it needs
  `unsafe` or a new dependency.
- `body_hook` is a test seam (counts jobs, injects delays); `tests/body_work.rs`
  proves one computation for eight concurrent opens, no work from abandoned
  requests, a recorded overrun not recomputed within the cool-down (never by
  prefetch), recovery of a benign message and a restarted cool-down for a
  hostile one after it (sanitize and parse stages), other messages readable
  meanwhile, and `busy` when the queue is full.

## Accounts and OAuth

`create_account` picks the factory by request kind, runs `setup` (with a
completed OAuth authorization when referenced), refuses a duplicate (same
provider and address, case-insensitive), stores the config in the database
and the credentials **only** in the secret store under
`account/<accountId lower-cased>/credentials` (storage-minted ids are
upper-case ULIDs, for which lower-casing is injective; any id that contains
lower-case letters is named `account-h/<digest>/credentials` instead, so two
valid ids never share a secret: `credentials_key` in `shared.rs`, tested), builds and connects the
adapter as after a restart, stores capabilities, mailboxes and identities,
and starts the workers; any failure deletes the secret and every row.
`reauthorize_account` gives an existing account new credentials and keeps
every local row (messages, mailboxes, pins, snoozes, drafts, name, colour):
the request kind must match the account's provider, the factory's
`ProviderFactory::reauthorize` checks the credentials against the stored
config (a full IMAP and SMTP sign-in, or the profile behind a completed
OAuth grant) and the address it reports must be the account's own
(`conflict` otherwise; a grant for another mailbox is dropped). Only then is
the secret replaced (under the same key, as `create_account` writes it) and
the config updated, with the previous secret put back if that database
write fails; the error state is cleared, a paused account stays paused, and
the workers rebuild their adapter from the new secret and resume.
`remove_account` stops the workers, disconnects, asks the provider factory to
revoke the credentials (`ProviderFactory::revoke`, best effort, 20 s; Gmail
revokes the OAuth token, the default does nothing), deletes the secret and
purges all local data (blobs, FTS, adapter state); provider mail is never
touched. Rotated credentials from the adapter (`CredentialSink`) go back to
the secret store and wake a worker parked on `auth_required`. OAuth keeps
pending authorizations in memory keyed by the unguessable `state` (single
use, constant-time compared, 10-minute expiry, at most 16), and a client
secret travels inside the authorization into the account credentials, never
the database.

## Events

`sync` (per account, latest state), `changed` (per scope and account, with
conversation ids while at most 50, else `null`), `new_mail`, `outbox`. A
flusher task coalesces everything recorded since its last run, so a burst
(a sync batch, a bulk action) becomes one event per scope. Events never
carry subjects, bodies or addresses (outbox subjects are blanked).

## Storage changes (migration 3, additive)

- `messages.seen_gen`, `sync_cursors.reconcile_gen`, `reconciling`,
  `window_since`, `backfill`: full-pass bookkeeping (`messages().mark_seen`,
  `remove_unseen`, `sync().reconcile_state` / `set_reconcile_state`).
- `messages.copy_of` (+ index): folder copies; `set_copy_of`; conversation
  details fold copies into their primary and aggregates count logical
  messages; removing a primary promotes the oldest copy.
- `drafts.send_job_id` (+ index): drafts queued in the outbox are hidden
  from `drafts().list` and from the draft counts; `send_job`, `set_send_job`.
- Index `messages_body_pending` and `messages().pending_bodies` (prefetch).
- New queries: `messages().by_rfc_message_id`, `local_state`,
  `states_of_conversation`; `mutations().list_pending`, `next_attempt_at`,
  `requeue`, `record_failed`; `outbox().by_idempotency_key`, `next_due`,
  `next_send_at`.
- `tests/migrations.rs`: the applied-migration lists now include 3.

## Tests

`cargo test -p offtray-engine`: tests against a real encrypted `Store`
in temp directories, the real mock provider in both mailbox models (built on
the test's `ManualClock`), an in-memory secret store, virtual time. Nothing
of the engine or storage is mocked; a test factory hands out mock servers so
tests can drive the provider side, and one wrapper can poison sync batches
or rotate credentials.

- `sync.rs`: initial + incremental in both models (final state equals the
  provider: message sets, flags, membership), resumability with a restart
  after every committed batch, a failing batch commit rolls back data and
  cursor, mail delivered during the initial sync, duplicated + reordered
  delivery, `invalid_cursor` reconciliation keeping drafts/pins/snoozes/
  pending mutations and removing vanished mail, mailbox reset/rename/delete,
  `auth_required` isolating one account, Retry-After, a virtual week idle
  with zero adapter calls and zero timer wake-ups, bounded retries under a
  day of persistent failure, initial window and backfill coverage.
- `folders.rs`: topic detection and routing at ingest through the mock
  provider, no `new_mail` for a `skipInbox` folder, `set_folder` with its
  validation, `changed` event and undo (no provider calls).
- `actions.rs`: every action in both models asserting the mock server's
  state, capability refusal, idempotent replay, undo of every undoable
  action (labels and folders) and cancel-while-queued, stale-state
  protection both ways, partial failure, final failure, folder re-keying
  keeping app-local data, conflicting clients, snooze on time / after a
  restart / cancelled by new mail and by Done / across a DST change, Done
  then a reply.
- `send.rs`: draft revisions and validation, reply/forward prefill,
  cross-account source refused, Undo Send cancel restoring the draft,
  exactly-once delivery (sent log: Bcc in the envelope, no Bcc header) and
  one Sent copy in both models, idempotency, scheduled send, overdue policy,
  rejection, retries before submission, ambiguous sends (`unknown`, never
  retried; reconciled to `sent` when the copy appears), a crash while
  sending.
- `drafts.rs` (ADR 0023): debounce and deadline, push and replace without
  duplicates, a failed save retried, an ambiguous save retried without a
  duplicate, a save interrupted by shutdown, a crash between storing a copy
  and recording it, edits elsewhere adopted, concurrent edits kept as a
  conflict copy, drafts made and deleted elsewhere (also with unsaved
  edits), delete exactly once after send and on discard (also right after a
  save), an uncertain send keeping the provider draft until decided,
  accounts without server drafts staying local, empty new drafts not
  pushed.
- `bodies.rs`: every hostile-HTML fixture comes out of `message_body` clean
  with remote images blocked by default, attachment scoping, size cap
  without fetching, prefetch feeding search, snippets and suggestions.
- `threading.rs`: folder copies shown once, Message-ID collisions, out of
  order replies, account isolation.
- `accounts.rs`: failed creation leaves nothing, duplicates, pause/resume,
  removal purge (secret included) leaving the other account intact, OAuth
  with a fake factory, events without content, credential rotation,
  start/stop idempotence and restart on the same store.

## Footprint

`examples/footprint.rs` (release build, production settings; see its
header). Numbers in the section below were measured on the development
machine; rerun rather than quote.

Measured 2026-11-30 on the development machine (Apple M5 Pro, macOS 27.2.1),
release build, `/usr/bin/time -l` for the maximum RSS, `ps` for samples,
`top -l 2 -s 60` for the process's idle wake-ups during the last idle minute.
Sync time is account creation until every account is idle with complete
coverage (90-day window, then the history backfill); the body prefetch
(14-day window) runs alongside.

| Scenario                             | Messages | Sync time | Prefetch done | RSS idle |            Max RSS |                  Idle CPU | Engine timers fired idle | Process idle wake-ups |
| ------------------------------------ | -------: | --------: | ------------: | -------: | -----------------: | ------------------------: | -----------------------: | --------------------: |
| two demo accounts (labels + folders) |      202 |    0.22 s |        0.32 s | 22.8 MiB | 22.8 MiB (23.9 MB) | 0.010 s / 240 s (0.004 %) |                        0 |             0 in 60 s |
| same, 300 s idle                     |      202 |    0.21 s |        0.32 s | 22.9 MiB |            24.3 MB |           0.000 s / 300 s |                        0 |         (not sampled) |
| `large` 10 000                       |   10 000 |    1.27 s |        1.79 s | 25.5 MiB |            26.9 MB | 0.010 s / 120 s (0.008 %) |                        0 |         (not sampled) |
| `large` 100 000                      |  100 000 |    9.45 s |        9.45 s | 27.1 MiB |            28.6 MB | 0.010 s / 120 s (0.008 %) |                        0 |         (not sampled) |

Process start RSS is 7.1 MiB. Database on disk: 5.2 MiB (demo), 24.9 MiB
(10k), 185.1 MiB (100k). `ps` CPU time has a 10 ms resolution, so the idle
CPU figures are upper bounds. The 10k/100k runs used the earlier
single-sample `top` reading, which cannot report wake-ups; the engine timer
count (0) is from the counting `Timer`.

## Known limitations

- Provider drafts are fixture-tested only (live checks in ADR 0023 not
  run); an IMAP account without UIDPLUS keeps drafts local. A draft queued
  in the outbox is hidden from the draft list until the send is cancelled, fails, or the
  owner returns it (`restore_draft` of an `unknown` or held send).
- Label deltas adding and removing the same label of one message within one
  reordered batch are order-sensitive (see Sync).
- Snooze wake does not reorder the conversation in the inbox (lists sort by
  the last message).
- Prefetch stores bodies without the raw source: opening an attachment or
  an inline image of a prefetched message fetches the source once.
- With the Tokio timer a wake-up can be up to 15 minutes late after the host
  slept (monotonic time stops on some platforms); an overdue snooze is shown
  anyway.
