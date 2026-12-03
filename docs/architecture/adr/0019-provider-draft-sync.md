# 0019. Provider draft synchronization

**Status:** accepted

## Context

Until now drafts lived only in Offtray's store (`syncState: local`). Owners
expect a draft started in Offtray to be visible in their other mail clients,
and a draft started elsewhere to be editable in Offtray. Three things make
that hard: providers have no compare-and-swap for drafts, IMAP has no "update
in place" (a new version is a new message), and several writers (Offtray's
own devices, other clients, a crashed Offtray process retrying) can touch the
same draft.

The adapter trait already had `save_draft { raw, replace_key }` and
`delete_draft(key)`, and capabilities already carried `server_drafts`. This
record keeps that trait unchanged.

## Decision

**Offtray's store stays the source of truth for drafts it holds; the
provider copy is a replica that the engine pushes and watches.**

- **Two layers of concurrency.** Offtray devices edit through the HTTP API
  with the draft `revision` (unchanged: a stale revision is `409 conflict`
  with the current draft, never an overwrite). The provider copy records the
  revision it holds (`provider_revision`); it is behind whenever
  `revision > provider_revision`.
- **Push (debounced, coalesced).** An edit to a draft of an account with
  `server_drafts` schedules a push 5 s after the last edit, never later than
  30 s after the first unpushed edit. A per-account drafts worker builds the
  message (`BuildPurpose::Archive`, Bcc kept) and calls
  `save_draft(raw, replace_key = previous key)`.
- **Every stored copy has its own Message-ID**, `<token.seq@domain>`: a
  per-draft random token and a sequence number that is incremented and
  committed **before** the provider call. Offtray therefore recognises its
  own copies exactly, and a copy with an older sequence number is always a
  superseded copy of ours.
- **Crash-safe replacement.** Order: commit the new sequence number, store
  the new copy (the adapter appends or updates first and only then removes
  the previous copy), commit the new key, then queue the previous key for
  deletion. A crash or an ambiguous failure at any point leaves at worst an
  extra copy with an older sequence number; the reconciler deletes it.
  Retries are idempotent: deletes of unknown keys are no-ops and a retry
  carries a new sequence number.
- **Durable delete queue** (`draft_provider_deletes`): replaced copies,
  discarded drafts and the provider draft of a sent message are deleted by
  key through this queue, once each key (unique per account), with backoff.
  Rows are kept for 30 days after completion so a copy still visible in the
  local mirror is never imported again. Sending never passes `draft_key` to
  the adapter: the queue is the only path that deletes a sent draft, so it
  happens exactly once, after the outbox reports `sent` (directly, by
  reconciliation, or by the owner's "It was sent"). An `unknown` send keeps
  its provider draft until it is resolved.
- **Pull (reconciliation after each caught-up sync).** Provider drafts are
  the account's messages placed in Drafts. Each is matched to a local draft
  by key, by the Message-ID of the last copy, or by the token prefix.
  - Unmatched: imported as a new local draft (recipients, subject, text,
    sanitized HTML, threading headers, attachments within the draft caps).
  - Our copy disappeared after sync had seen it, and nothing is waiting to
    be pushed: the draft was deleted elsewhere and is deleted locally. With
    unpushed local edits it is kept and pushed again (never lost).
  - The same Message-ID under a new key without a push of ours (another
    client re-saved it): with no unpushed local edits the local draft takes
    the provider's content (new revision, so an open composer gets the usual
    409 and the choice). With unpushed local edits, **both versions are
    kept**: the provider version becomes a separate local draft tied to the
    provider copy, the local version gets a new token and is pushed as a new
    provider draft, and both carry `syncConflict: true` until next edited.
- **Capabilities stay honest.** IMAP reports `server_drafts` only with a
  Drafts folder and UIDPLUS: a replaced copy is removed with `\Deleted` and
  `UID EXPUNGE` of exactly its UID, never a plain `EXPUNGE`, never a move of
  other mail. Without UIDPLUS drafts stay local and provider drafts remain
  visible read-only as messages. Gmail uses `drafts.create`,
  `drafts.update` and `drafts.delete` with the existing `gmail.modify` scope.
- **Status for the owner**: `syncState` `local` (saved on this server only),
  `syncing` (a provider save is pending or running), `synced`, `error`
  (retrying with backoff; after the retry policy stops, until the next edit),
  plus the additive `syncConflict` flag.
- Logs carry operation, category and counts only: never subjects, bodies,
  recipients, attachment names or Message-IDs.

## Consequences

- Each push of an IMAP draft is an APPEND plus a UID EXPUNGE; the debounce
  keeps that to at most one every few seconds while typing.
- Other clients that edit a draft by deleting it and saving a new message
  with a new Message-ID (common for IMAP clients) look like "deleted, and a
  new draft appeared": the edited draft arrives as a new local draft. If the
  owner had unpushed edits to the old one, both are kept.
- A provider that rewrites Message-IDs of stored drafts would make every
  pushed copy look foreign; this is a live-verification item, not assumed.

## Verification

Fixture-tested: the engine against the mock provider
(`crates/offtray-engine/tests/drafts.rs`), the store
(`crates/offtray-storage/tests/draft_sync.rs`), the IMAP adapter against the
protocol fakes with and without UIDPLUS
(`crates/offtray-provider-imap/tests/mutate_send.rs`), the Gmail adapter
against `offtray-testkit-gmail` (`crates/offtray-provider-gmail/tests/send.rs`)
and the composer statuses (`apps/web/e2e/compose.spec.ts`).

Live checks are `NOT RUN`. Owner steps, with a dedicated test account for
each of Gmail and one IMAP service that advertises UIDPLUS:

1. Write a draft in Offtray, wait for "Saved to …", and confirm exactly one
   copy appears in the provider's web mail Drafts; edit it twice more and
   confirm there is still exactly one, with the latest text.
2. Edit that draft in the web mail, then confirm Offtray shows the new text
   after the next sync with no duplicate.
3. Edit it in Offtray and in the web mail before Offtray syncs: confirm both
   versions are kept and the composer says "Conflict: kept both versions".
4. Create a draft in the web mail; confirm it appears in Offtray's Drafts and
   opens in the composer. Delete one in the web mail; confirm it disappears.
5. Send a synced draft and discard another; confirm neither remains in the
   provider's Drafts and the sent message appears once.
6. Quit the server between typing and "Saved to …", restart it, and confirm
   one copy remains in the provider's Drafts.
7. On an IMAP account without UIDPLUS, confirm drafts say "Draft saved on
   this server" and nothing is written to the provider's Drafts or Trash.
8. Check that the provider keeps Offtray's Message-ID on stored drafts (see
   Consequences).

## Alternatives considered

- **Provider as source of truth** (fetch the provider draft before every
  edit). Rejected: needs the network to type, and IMAP cannot do
  compare-and-swap.
- **Stable Message-ID across versions.** Rejected: the sync engine treats a
  reused Message-ID as a collision and drops it from the index, and it makes
  a crash leftover indistinguishable from the current copy.
- **Moving replaced IMAP copies to Trash without UIDPLUS.** Rejected: every
  autosave would add a message to the owner's Trash.
