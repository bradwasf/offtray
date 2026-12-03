# 0012. Sync engine, durable outbox and the send state machine

**Status:** accepted

## Context

Mail clients lose trust when an action silently fails, when a crash repeats
work, or when a message is sent twice. The engine must survive crashes,
network failures and other clients changing the same mailbox.

## Decision

- **One sync worker and one mutation worker per account**, isolated from
  other accounts, with bounded queues, cancellation, jittered exponential
  backoff and `Retry-After`. An account in `auth_required` or `error` parks
  without blocking others.
- **Batch and cursor commit in one transaction** (`commit_sync_batch`), so a
  crash never skips or repeats work. An invalid cursor triggers a full
  reconciliation that keeps drafts, pins, snoozes, priorities and pending
  mutations.
- **Durable outbox for actions.** Each action has an operation id
  (idempotency key), applies optimistic local state, is applied at the
  provider, then reconciled. Sync data for messages with a pending mutation
  is overlaid with the expected state, so a stale batch cannot undo it.
  Failures roll back only the fields the mutation changed and surface in the
  UI. Every action that changed something can be undone.
- **Send state machine.** A send is built once, sealed, and queued as a job
  with an Undo Send window or a scheduled time. The job is marked `sending`
  durably (committed and fsynced) before the provider call. Outcomes:
  `sent`; `failed` (draft restored); **`unknown`**, when the outcome cannot be
  known (connection lost after the data was handed over, or a crash while
  `sending`). **`unknown` is never retried automatically**; it becomes `sent`
  if sync finds its Message-ID in Sent. Scheduled sends more than 15 minutes
  overdue are held, not sent.
- **Owner decisions, never automatic.** A send in `unknown` ("delivery
  uncertain") offers **It was sent** (`mark_sent`: finalised as sent, draft
  discarded) and **Restore draft** (`restore_draft`: cancelled, the draft back
  in Drafts; sending it again knowingly risks a duplicate). A held scheduled
  send offers **Send now** (`send_now`: re-queued, due now) and **Restore
  draft**. The server lists the allowed actions per outbox item
  (`OutboxItem.actions`, route `resolveOutboxItem`); a decision the item does
  not offer is a `conflict`. The web UI shows these items in Drafts,
  Scheduled and Sent.
- **App-only metadata** (snooze, pin, priority) is labelled as such and never
  touches the provider. Snoozes are stored in UTC with the owner's timezone
  and wake after a restart if overdue.

## Consequences

- A duplicate send is impossible by retry; an `unknown` send needs the owner's
  decision if sync never finds it, and the UI makes that decision explicit.
- Held and `unknown` jobs keep their sealed message until decided; other
  finished jobs release it.
- Drafts were local in this version; ADR 0019 adds provider draft
  synchronization.
- Idle accounts hold no timers: measured zero adapter calls and zero timer
  wake-ups over a virtual week in tests.

## Alternatives considered

- **Fire-and-forget provider calls with retries.** Rejected: retries of
  ambiguous sends duplicate mail.
- **Pessimistic UI (wait for the provider).** Rejected: slow and unusable
  offline; the outbox gives the same safety with instant feedback.
