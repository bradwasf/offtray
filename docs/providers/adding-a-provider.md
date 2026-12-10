# Adding a provider

This is contributor documentation. A new provider is either a **preset** for
the existing IMAP/SMTP adapter (small) or a new **adapter** crate (large). Read
[ADR 0011](../architecture/adr/0011-provider-adapter-contract.md) first.

## Option A: a new IMAP/SMTP preset

1. Find the provider's **own** help page that states the IMAP and SMTP hosts,
   ports, security mode and sign-in requirements. Third-party guides are not
   enough (this is why there is no AOL preset; see
   [not supported](not-supported.md)).
2. Add an entry in `crates/offtray-provider-imap/src/presets.rs` with status
   `implemented`, the help URL, domains, `auth_methods` and short notes. Keep
   `automatic_sent_copy: false` unless the provider documents that SMTP
   submissions are saved to Sent.
3. Notes must never suggest disabling two-factor authentication, iCloud
   Advanced Data Protection or any other protection.
4. Extend the preset table in `crates/offtray-provider-imap/README.md` with the
   source and the verification date, and add a page under `docs/providers/`.
5. `cargo test -p offtray-provider-imap` (the policy tests cover presets).

## Option B: a new adapter

### The trait

Implement `ProviderAdapter` and `ProviderFactory` (and `ProviderOAuthFlow` if
the provider uses OAuth) from `offtray-contracts` (`src/provider/mod.rs`).
The essentials:

- `connect` / `disconnect`, idempotent; capabilities are reported only after
  `connect`.
- `sync(SyncRequest { cursor, since, batch_size }, cancel)`: pull-based and
  resumable. Record a
  baseline before listing, never exceed `batch_size`, return an opaque cursor
  after every batch, and answer `invalid_cursor` when a cursor cannot be used.
- `fetch_raw` returns the exact message bytes and never changes flags.
- `mutate` reports a per-item outcome (`applied`, `noop`, `not_found`,
  `failed`) in request order; a missing capability is `unsupported` for the
  whole request and changes nothing. Never substitute a destructive operation.
- `send` returns `accepted`, `rejected` or `unknown`. If you cannot tell
  whether the provider took the message, it is `unknown`. Never retry a send
  inside the adapter.
- `wait_for_changes` blocks for push, or answers `Unsupported`.
- Every network operation has a timeout and honours the
  `CancellationToken`; `ProviderError::cancelled()` is distinguishable from
  failure. Errors carry an accurate `ErrorCategory` and short display-safe
  diagnostics, never library text, addresses, subjects or tokens.
- Credentials arrive as `SecretJson` from the secret store and go back through
  `CredentialSink` when they rotate. Nothing secret goes in the config that is
  stored in the database.
- TLS goes through `offtray-tls`. Adapters never touch storage, HTTP or the UI.

### The factory and the server

The factory provides presets, validates the add-account request in `setup`,
and builds adapters from a stored config and credentials. To make the
provider available, the server must compose the factory in
`crates/offtray-server/src/engine.rs` (`provider_factories`), and the contract
must have a request variant for it (see
[contracts](../development/contracts.md)).

### Tests and the conformance suite

1. Write a fake of the provider's protocol for tests: in-process, on loopback,
   with run-time certificates and synthetic data only (examples:
   `crates/offtray-testkit-gmail`, `packages/testing-protocols`).
2. Add a `tests/conformance.rs` with `harness = false`, implement
   `ConformanceHarness` and `ConformanceControl`, and call
   `offtray_testkit::conformance_main!`. The steps are in
   [`crates/offtray-testkit/README.md`](../../crates/offtray-testkit/README.md).
3. All 41 cases must pass or be reported `ignored` with a reason that follows
   from your declared capabilities.
4. Add tests that no secret or content reaches the logs at TRACE level, for
   TLS failures (expired, wrong host, untrusted CA, self-signed) failing
   closed before credentials are sent, and for prompt cancellation.
5. Write the crate README: purpose, public API, capabilities and why, known
   limitations, dependencies with licenses.

### Status, honestly

- New adapters start at `implemented`; after the conformance suite and the
  adapter's own tests pass against fakes, `fixture-tested`.
- `live-tested` requires a run against the real service with a dedicated test
  account, recorded without content. No adapter has this today.

The Microsoft Graph adapter (`offtray-provider-graph`, with its fake in
`offtray-testkit-graph`) is a second worked example of an API adapter with a
folders model, next to the Gmail one.
