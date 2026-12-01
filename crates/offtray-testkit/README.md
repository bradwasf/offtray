# offtray-testkit

Shared test support for Offtray's Rust crates: the **provider adapter
conformance suite** every adapter must pass, typed **loaders for the
synthetic fixture packs**, the reserved-domain rule, and tiny deterministic
mail helpers. Test-only: nothing here belongs in a production binary.
Depends only on `offtray-contracts` among workspace crates.

## Fixture packs (`fixtures`)

```rust
use offtray_testkit::fixtures::*;
let personal: DemoPack = load_demo("personal")?;      // or "work"
let edge: EdgePack = load_edge()?;
let hostile: HostileHtmlPack = load_hostile_html()?;  // messages + sanitizer_corpus + sanitizer_invariants
let injection: PromptInjectionPack = load_prompt_injection()?;
let raw: Vec<u8> = personal.messages[0].raw()?;       // RawMessage::raw() decodes rawBase64
```

Packs are read from the repository's `fixtures/` directory at test time
(`fixtures_dir()`, overridable with `OFFTRAY_FIXTURES_DIR`).
`formatVersion` is checked first (`FORMAT_VERSION` = 1, else
`FixtureError::FormatVersion`); unknown fields are ignored, as the pack
format is additive; `messageCount`, the sanitizer corpus `count` and every
`sizeBytes` are verified on load. Typed structs cover every documented
field (`DemoMessage`, `PackHeaders`, `PackMailbox`, `PackIdentity`,
`Placement`, `EdgeMessage`, `HostileMessage`, `SanitizerSample`,
`SanitizerInvariants`, `InjectionMessage`, ...). `REFERENCE_NOW_MS` is the
packs' generation instant.

## Reserved domains and mail helpers

- `reserved::is_reserved_domain(host)`, `reserved::find_unreserved_domains(text)`
  (address domains and URL hosts, `www.w3.org` allowed as the SVG namespace).
- `mail::decoded_texts(raw)`: every MIME part's headers and decoded body
  (base64 and quoted-printable undone, nested messages included), for
  content scans. `mail::compose(&Compose { .. })`, `mail::header(raw, name)`,
  `mail::rfc5322_date(ms)`.

## Conformance suite (`conformance`)

### Plugging a provider crate in

1. Add a test target with the custom runner:

   ```toml
   [dev-dependencies]
   offtray-testkit = { path = "../offtray-testkit" }

   [[test]]
   name = "conformance"
   path = "tests/conformance.rs"
   harness = false
   ```

2. Implement the harness and the control surface, then generate `main`:

   ```rust
   use offtray_testkit::conformance::*;

   struct ImapHarness;

   #[async_trait::async_trait]
   impl ConformanceHarness for ImapHarness {
       fn name(&self) -> &str { "imap_fake" }                      // test-name prefix
       fn capabilities(&self) -> ProviderCapabilities { /* what connect must report */ }
       fn features(&self) -> Features { Features { expire_cursor: true, reset_inbox: true, stall: true,
                                                   sent_envelopes: true, unconfirmed_identity: true,
                                                  push_reports_connect: false } }
       fn raw_fidelity(&self) -> RawFidelity { RawFidelity::Exact } // or Headers
       fn now(&self) -> Instant { DEFAULT_NOW }                    // 2026-01-15T12:00:00Z
       async fn create_adapter(&self, fixture: &ConformanceFixture)
           -> Result<ConformanceSubject, HarnessError> {
           // Fresh, isolated account seeded with `fixture`; adapter NOT connected.
           Ok(ConformanceSubject { adapter, control: Arc::new(MyControl { .. }) })
       }
   }

   offtray_testkit::conformance_main!(ImapHarness);
   ```

3. `cargo test -p <crate> --test conformance` prints one line per case,
   `test <harness>::<case> ... ok | FAILED | ignored, <reason>`, and the
   usual summary. Filters, `--exact`, `--skip`, `--list`, `--ignored` and
   `--include-ignored` work as with libtest.

### The harness contract

```rust
#[async_trait]
pub trait ConformanceHarness: Send + Sync {
    fn name(&self) -> &str;
    fn capabilities(&self) -> ProviderCapabilities;
    fn features(&self) -> Features { Features::default() }
    fn raw_fidelity(&self) -> RawFidelity { RawFidelity::Exact }
    fn now(&self) -> Instant { DEFAULT_NOW }
    async fn create_adapter(&self, fixture: &ConformanceFixture) -> Result<ConformanceSubject, HarnessError>;
}

pub struct ConformanceSubject { pub adapter: Arc<dyn ProviderAdapter>, pub control: Arc<dyn ConformanceControl> }

/// Provider-side control, addressed by RFC Message-ID (angle brackets kept).
#[async_trait]
pub trait ConformanceControl: Send + Sync {
    async fn deliver(&self, raw: Bytes) -> Result<(), HarnessError>;                     // into the inbox
    async fn set_flags_externally(&self, message_id: &str, add: &[MutableFlag], remove: &[MutableFlag]) -> Result<(), HarnessError>;
    async fn remove_externally(&self, message_id: &str) -> Result<(), HarnessError>;     // every copy
    async fn expire_cursor(&self) -> Result<(), HarnessError>;                           // optional (features.expire_cursor)
    async fn reset_inbox(&self) -> Result<(), HarnessError>;                             // optional (features.reset_inbox)
    async fn stall(&self, op: StallOperation) -> Result<Box<dyn StallRelease>, HarnessError>; // optional (features.stall)
    async fn sent_envelopes(&self) -> Result<Vec<SentEnvelope>, HarnessError>;           // optional (features.sent_envelopes)
    async fn dispose(&self) {}
}
```

The **fixture** (`build_fixture(now)`, deterministic): 23 messages with
unique Message-IDs: 14 in the inbox (a three-message thread at 9-11 with
correct `In-Reply-To`/`References`; 11, 12, 15, 18 and 21 unread; 15
flagged), 6 archived (2 flagged), 3 sent; one empty user mailbox
(`Conformance Projects`); a confirmed default identity (the owner) and an
unconfirmed one (`alias@unconfirmed.example`). The harness must place them
with these receive times (INTERNALDATE).

### Cases (41)

Each case runs on a fresh account (create, connect unless the case tests
the unconnected state, run, disconnect, dispose) with a per-case timeout.
Assertions return failures; nothing panics.

- Connection: connect/disconnect idempotent; calls before `connect` are
  `transient`.
- Capabilities equal the expected ones, validate and round-trip.
- Mailboxes: unique keys, at most one per role, an inbox, kinds match the
  model, parents exist, the user mailbox exists, no archive for labels.
  Identities: exactly one default, confirmed, unique keys.
- Initial sync: every fixture message exactly once, batches within
  `batch_size`, `more` honest, flags, receive times, Message-IDs with
  brackets, placement by role, announced mailboxes, native threads (or
  none), monotonic progress; resumable from every intermediate cursor;
  honours `since`; mail delivered mid-initial-sync is not lost, both when
  pulling on and when resuming later.
- Incremental: new mail (also split across batches of 2), external flag
  changes, removals, idle sync yields nothing with `more: false`;
  malformed cursors `invalid_cursor`; expired cursor `invalid_cursor` and a
  full resync recovers; folders mailbox reset re-keys and re-announces.
- `fetch_raw`: exact bytes (or Message-ID), no flag change (mirror and a
  fresh provider-side resync); `not_found` for a vanished message.
- Mutations: `set_flags` applied then `noop`; archive leaves the inbox,
  never deletes, `new_key`/`new_mailbox_key` on folders, then `noop`;
  restore, trash, spam, move (with `new_key`), labels add/remove, folder
  copy with a new key; per-item `not_found` in request order; missing
  archive/trash/spam/move are `unsupported` and change nothing; folders
  `remove_mailbox` is `unsupported`; `save_draft` without server drafts is
  `unsupported`.
- Cancellation: a cancelled token makes every operation (connect, list,
  fetch, mutate, sync, send, save_draft, wait) return
  `ProviderError::cancelled()` and change nothing; cancelling a stalled
  call returns `cancelled()` within one second.
- Send: accepted with `SentCopy::Provider` or `Appended` per
  `automatic_sent_copy` and exactly one Sent copy; every envelope
  recipient (including Bcc) handed to the provider; an unconfirmed identity
  is returned as `Ok(Rejected)` with an error, nothing sent.
- Drafts: save, replace (old gone), delete, delete again is a no-op.
- Push: `wait_for_changes` blocks, wakes `Changed` on new mail, honours
  cancellation; without `push` it returns `Unsupported`. With
  `features.push_reports_connect` the first call must return `Changed`
  (the channel has just opened) before the rest is checked.

Inapplicable cases are reported `ignored, <reason>` (missing capability,
the capability being present for "missing capability" cases, the other
mailbox model, or a missing control feature).

Lower-level API for adapter-specific tests: `Mirror` (applies
`SyncChange`s like the engine; `by_message_id`, `role_key`, `in_role`),
`pull_all`, `run_sync`, `run_sync_from`, `upsert_ids`, `cases()`,
`run_case(harness, &case)`, `run_case_by_id(harness, id)`.

## Tests

`tests/fixtures.rs` loads all five packs, checks their internal
consistency, scans every pack (decoded parts, HTML, sanitizer corpus) for
unreserved domains, and checks the conformance fixture.
