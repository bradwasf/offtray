# 0011. Provider adapter contract, pull-based sync, capability honesty, placement-based views

**Status:** accepted

## Context

Providers differ: Gmail has labels and native threads, IMAP has folders and
UIDs, some servers lack MOVE or an archive folder. The engine and UI must
behave the same over all of them without ever destroying mail to paper over
a missing feature.

## Decision

- **One adapter trait** (`ProviderAdapter`, with `ProviderFactory` and
  `ProviderOAuthFlow`, in `offtray-contracts`). Adapters never touch storage,
  HTTP or the UI.
- **Pull-based, resumable sync.** `sync(cursor)` returns a bounded batch of
  changes and a new cursor; the first call records a baseline before listing
  so mail arriving during an initial sync is not lost; every intermediate
  cursor resumes exactly; an unusable cursor is `invalid_cursor` and the
  engine reconciles. `wait_for_changes` parks on push (IMAP IDLE) where it
  exists.
- **Capability honesty.** Adapters report capabilities only after
  `connect` (archive, trash, spam, move, copy, server drafts, push, automatic
  Sent copy, incremental sync kind, ...). A missing capability makes the
  operation `unsupported` and changes nothing; it is **never replaced by a
  destructive operation** (no expunge for "remove label", no delete for
  "archive").
- **Placement-based views.** Each message has exactly one placement derived
  from its mailboxes' roles (trash > junk > drafts > inbox > sent > archive).
  **Done** is the provider's archive operation (labels: drop INBOX; folders:
  move to Archive). It never deletes; without an archive capability Done is
  unavailable.
- **Support statuses** are earned: `implemented` (code exists),
  `fixture-tested` (passes the conformance suite against fakes),
  `live-tested` (verified against the real service).
- Every adapter must pass the shared **conformance suite**
  (`offtray-testkit`, 41 cases; inapplicable cases are reported as ignored
  with a reason).

## Consequences

- Adding a provider is bounded work: implement the trait, declare honest
  capabilities, pass the suite (see
  [`docs/providers/adding-a-provider.md`](../../providers/adding-a-provider.md)).
- No adapter is `live-tested` today.
- Gmail's adapter requests only `gmail.modify` and has no code path to
  permanent deletion.

## Alternatives considered

- **Push-based adapters that write into storage.** Rejected: harder to make
  crash-safe and to test; adapters would depend on storage.
- **Emulating missing capabilities** (copy + expunge for move on servers
  without UIDPLUS is used, because it targets exactly the copied UIDs; plain
  `EXPUNGE` or `CLOSE` never is).
