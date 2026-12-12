# offtray-contracts

The Rust mirror of Offtray's HTTP contract and the provider adapter traits.
Every other Rust crate depends on it; it depends on nothing heavier than
`serde`, `serde_json`, `thiserror`, `async-trait`, `bytes` and `tokio-util`
(for `CancellationToken`, no Tokio runtime features).

## The mirror rule

`packages/contracts` (TypeScript, Zod) is the **source of truth**. This crate
is written by hand and **proven compatible by tests**:

| Test (`tests/`)    | Proves                                                                                                                                                                                                                                                                           |
| ------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `golden.rs`        | Every example in `packages/contracts/examples.json` (written in TS and validated by Zod) deserializes into its Rust type, passes `validate()`, re-serializes to the identical canonical JSON and matches the schema. Every component of `openapi.json` is mapped to a Rust type. |
| `schema_values.rs` | Every Rust enum has exactly the variants of its schema; hand-built and proptest-generated values validate against `openapi.json` (JSON Schema 2020-12, formats on).                                                                                                              |
| `negative.rs`      | Unknown fields, `null` where Zod says `.optional()`, missing `.nullable()` keys, out-of-range and over-length values, malformed ids, non-UTC timestamps, empty actions and bad union tags are rejected.                                                                          |
| `instant.rs`       | `Instant` conversion against JavaScript `Date` reference values, leap years, boundaries, 0-9+ fractional digits.                                                                                                                                                                 |
| `routes.rs`        | `ROUTES` equals the operations of `openapi.json` (names, methods, paths, auth); the error status mapping.                                                                                                                                                                        |
| `provider.rs`      | The traits are object safe; a dummy adapter and factory run the pull-sync loop under Tokio; cancellation is distinguishable from failure.                                                                                                                                        |

To change the contract: edit `packages/contracts/src`, add examples in
`packages/contracts/scripts/examples.ts`, run
`pnpm --filter @offtray/contracts openapi`, then update this crate until
`cargo test -p offtray-contracts` passes.

## Public API

- `ids`: `AccountId`, `IdentityId`, `MailboxId`, `ConversationId`,
  `MessageId`, `AttachmentId`, `DraftId`, `OutboxId`, `OperationId`,
  `SessionId`, `FolderId`, `FolderRuleId` (validated newtypes: `new`, `FromStr`, `TryFrom`, `Display`,
  `AsRef<str>`, `Ord`, `Hash`), `Cursor`, and `Instant` (epoch milliseconds,
  RFC 3339 `...000Z` on the wire, `from_millis`/`as_millis`).
- `errors`: `ApiError`/`ApiErrorBody`/`ErrorDetail`, `ApiErrorCode` with
  `http_status()`, `ErrorCategory`.
- `capabilities`, `domain`, `api`, `events`, `search`: the wire types, one
  per Zod schema; `default_preferences()`; `ServerEvent` tagged by `type`,
  `CreateAccountRequest` tagged by `provider`.
- `folders` (ADR 0025): `Topic`, `FolderName`, `FolderRuleKind`,
  `FolderRule`, `Folder`, `FolderList`, the create/update requests and
  `CreateFolderRuleResult`, the path types, and the bounds `MAX_FOLDERS`,
  `MAX_FOLDER_RULES`, `MAX_APPLY_TO_EXISTING`.
- `routes`: `ROUTES`, `RouteName`, `Route { name, method, path, auth }`,
  `API_PREFIX`, `CSRF_HEADER`, `SESSION_COOKIE`, `SESSION_COOKIE_SECURE`.
- `validate`: `Validate` (one entry point, `validate()`, returning field-path
  errors), `parse_json`, `ValidationErrors`.
- `provider`: `ProviderAdapter`, `ProviderFactory`, `ProviderOAuthFlow`,
  `CredentialSink`, `AdapterStateStore`, `Clock`/`SystemClock`,
  `AdapterContext`, `ProviderError` (with a cancellation marker), the sync,
  mutation, draft and send types, `SecretJson`, `SecretKey`.
  `ProviderFactory::reauthorize` checks new credentials for an existing
  account against its stored config without persisting anything, and must
  refuse another mailbox's (category `conflict`; default `unsupported`).
  `ProviderMessageHeaders` carries the topic signals (`list_id`,
  `list_unsubscribe`, `list_post`, `precedence`, `auto_submitted`; additive,
  defaulted); adapters record them with `apply_signal` (first field wins,
  values cleaned and cut to `HEADER_SIGNAL_MAX`), requesting
  `SIGNAL_HEADERS`.

## Rules for users of this crate

- **Validate every request.** `serde` enforces shapes, identifiers and
  timestamps; lengths, sizes, ranges and cross-field rules are enforced only
  by `Validate::validate()`. Use `parse_json` for JSON bodies and call
  `validate()` after every query or path extractor. Map the error to
  `ApiError::validation(errors, request_id)` (status 400).
- **Status codes** come from `ApiErrorCode::http_status()`.
- **Cancellation:** a cancelled provider call returns
  `ProviderError::cancelled()`; check `is_cancelled()` before the category.
- **Never log** `Debug` output of mail-bearing types. Secret-bearing types
  redact themselves, but subjects and addresses are not redacted.

## Wire details worth knowing

- String lengths are counted in UTF-16 code units, like Zod.
- Every wire type rejects unknown fields (Zod would strip them).
- `Instant` serializes with exactly three fractional digits; extra input
  digits are truncated. That is the only normalisation, besides defaults
  being filled in (`ActionRequest` id lists, `limit`, `sendAt`,
  `allowPrivateNetwork`, `dataset`).
- Query strings: booleans are the strings `"true"`/`"false"`; numeric
  parameters accept decimal digit strings or JSON integers.
