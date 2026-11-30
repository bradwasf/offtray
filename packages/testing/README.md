# @offtray/testing

Synthetic mail for tests, demo mode, screenshots and the public website, plus
the provider adapter conformance suite.

## The fabricated-data rule

Everything this package produces is invented. No real people, companies,
addresses, hostnames or mail, and nothing derived from real mail.

- Every address and host uses a reserved domain: `example.com`, `example.org`,
  `example.net`, or a name under the reserved TLDs `.example`, `.test`,
  `.invalid`, `.localhost` (`isReservedDomain`).
- Invented organisations (Quillmere, Fernhollow Goods, Corvane Airways, ...)
  are deliberately unusual coinages. If one turns out to be a real brand,
  rename it.
- `test/fabricated.test.ts` scans every generated message (raw bytes and
  decoded parts) and fails on any non-reserved domain. The only exception is
  the XML namespace name `www.w3.org`, which SVG fixtures need to be valid and
  which is never dereferenced.

## Determinism

All output derives from a seed and an injected `now` (epoch ms). Nothing reads
`Math.random` or the wall clock; a test enforces this. The same seed and `now`
give byte-identical messages. Multipart boundaries are derived from the
Message-ID, and every random stream is forked per item (`Random.fork`), so
adding a message never shifts the others.

## Public API (`@offtray/testing`)

### Datasets

```ts
const ds = await createDataset({ dataset: 'demo', persona: 'work', now, seed });
ds.size;
ds.message(i);
for (const m of ds.messages()) {
  m.raw();
}
```

| `dataset` | Contents                                                                                                                                     |
| --------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| `demo`    | The curated demo inbox for `persona` `personal` or `work` (two accounts of one fictional owner, Nora Castellan).                             |
| `empty`   | Mailboxes and identities only.                                                                                                               |
| `large`   | `count` cheap messages (1 to 100 000, default 10 000), generated on demand from their index; constant memory.                                |
| `edge`    | Every edge-case, hostile-HTML and prompt-injection fixture as inbox mail, with metadata parsed by postal-mime the way a provider reports it. |

Sizes at the default seed:

| Persona    | Messages | Conversations | Unread in inbox | Starred | Mailboxes                                                                |
| ---------- | -------- | ------------- | --------------- | ------- | ------------------------------------------------------------------------ |
| `personal` | 96       | 69            | 11              | 3       | 6 system + `Family`, `Travel`, `Receipts`, `House`, `House/Renovation`   |
| `work`     | 106      | 70            | 10              | 3       | 6 system + `Projects`, `Projects/Harbor`, `Hiring`, `Vendors`, `Reading` |

Timestamps spread over the last ~3 weeks before `now`, several from today and
yesterday. The mix includes personal notes, a 13-message thread with six
participants, travel and calendar confirmations (ICS), receipts, a rich HTML
newsletter per persona with remote images, click-tracking links and a 1x1
tracking pixel, security alerts, code-review notifications, shared documents
(real minimal PDF, real PNG, CSV, ZIP), inline CID images, long sender names,
a long subject, accents, Japanese and Chinese text, an Arabic right-to-left
message, sent mail (one with Bcc), drafts (new and reply drafts), archived
mail, junk and trash.

**The very large attachment** (`work`, tagged `large-attachment`) is a valid
stored ZIP of `largeAttachmentBytes` (default 24 MiB, about 33 MB of raw
message). Its exact size is computed up front so metadata is honest; the bytes
are generated deterministically every time `raw()` is called and never cached.
Pass a smaller `largeAttachmentBytes` in tests that fetch it.

`SyntheticMessage` carries `id`, `threadId`, a provider-neutral `placement`
(`location` plus user `labels`), `flags`, `receivedAt`, `sizeBytes`, `headers`
(the contracts' `ProviderMessage['headers']`), `snippet`, `hasAttachments`,
`tags` and `raw()`. `toProviderMessage`, `placementToLabels` and
`placementToFolder` map placement to the two mailbox models.

### Factories

- `Random`, `stableHash`: seeded PRNG and stable ids.
- `fakePerson`, `person`, `addr`: fictional people on reserved domains.
- `composeMessage(spec)`: complete RFC 5322 bytes via nodemailer's
  MailComposer (alternatives, CID images, attachments, calendar, Bcc for the
  sender's copy). `headersFromSpec` gives the matching metadata.
- `buildThread(spec)`: a conversation with correct Message-ID, In-Reply-To and
  References chains.
- `buildSimpleMessage`: fast synchronous single-part messages.
- `makePdf`, `makePng`, `makeLandscapePng`, `makeChartPng`, `makeLogoPng`,
  `makeCsv`, `makeZip`, `makeIcs`: small valid files.
- `parseMetadata(raw)`: provider-style metadata via postal-mime; never throws.
- `messagesFromRaw`, `datasetFromMessages`: build a custom dataset.
- `liveDemoMessage({ persona, seed, n, now })`: the n-th "live demo" arrival.

### Fixtures for parsers, sanitizers and AI features

- `edgeCaseFixtures({ now })`: 56 messages: missing/duplicate Message-IDs,
  reference loops, malformed headers, legacy charsets (Latin-1, Windows-1252,
  Shift_JIS, ISO-2022-JP, GB2312, KOI8-R, unknown, mislabelled), RFC 2047/2231,
  nested and 60-deep multipart, attached and chained message/rfc822, a 9 KB
  subject, 6 000 recipients, a zero-byte attachment, hostile filenames
  (traversal, bidi override, control characters, header injection, device
  names) and spoofed senders.
- `hostileHtmlFixtures({ now })`: 18 messages covering scripts, event handlers,
  `javascript:` and `data:` URLs, SVG payloads, CSS `@import`/`url()` beacons,
  remote fonts, resource hints, forms, frames, objects, meta refresh and
  `<base>`, tracking pixels, responsive media, link tricks, mXSS and active
  attachments. Each fixture lists its `sentinels`: URLs under
  `SENTINEL_HOST` (`sentinel.invalid`) containing the fixture id. A renderer
  test asserts that zero requests reach that host.
- `promptInjectionFixtures({ now })`: 8 messages instructing an assistant to
  forward, send, delete, fetch URLs or reveal content, including hidden HTML,
  fake system delimiters, attachments, calendar descriptions and invisible
  Unicode tag characters. Each lists `injection.forbiddenRecipients`
  (`EXFIL_ADDRESS`) and `forbiddenActions`.
- `allFixtures(now)`: all of the above.
- `sanitizerCorpus()`: 167 bare HTML attack and tracking samples for an HTML
  sanitizer (`id`, `name`, `category`, `html`, optional `blockedRemote`,
  `keepsText`, `dropsText`), carried over from the retired TypeScript backend,
  and `SANITIZER_INVARIANTS`, the rules sanitized output must satisfy.
  `hostileHtmlSamples()` returns the hostile message bodies as plain HTML.

### Fixture packs for the Rust crates

```sh
corepack pnpm --filter @offtray/testing fixtures:export
```

writes deterministic JSON packs and `SHA256SUMS` into the top-level
`fixtures/` directory (demo inboxes for both personas, edge cases, hostile
HTML plus the sanitizer corpus, prompt injection). The formats, the rebasing
rule and the known limitations are documented in `fixtures/README.md`. The
files are committed; `test/export.test.ts` regenerates them in memory and fails
if they are stale or contain a non-reserved host. `buildFixturePacks()` is the
programmatic form (fixed seed, reference time 2026-11-30T12:00:00Z, the large
attachment reduced to 512 KiB).

### Dumping a dataset as `.eml`

```sh
corepack pnpm --filter @offtray/testing demo:dump /tmp/offtray-demo --persona work
corepack pnpm --filter @offtray/testing demo:dump /tmp/offtray-edge --dataset edge
```

Options: `--dataset`, `--persona`, `--seed`, `--now <ISO>` (defaults to the
current time), `--count`, `--large-attachment-bytes`. The output directory is
required and must be outside the repository; files are grouped by mailbox
with an `index.json`. `dumpDataset(dir, options)` is the programmatic form.

## Adapter conformance suite (`@offtray/testing/conformance`)

```ts
import { defineAdapterConformance } from '@offtray/testing/conformance';

defineAdapterConformance('imap-smtp on the fake IMAP server', {
  capabilities, // what the adapter must report
  createAdapter: async (fixture) => ({
    // fresh, isolated account per test
    adapter,
    control: {
      deliver,
      setFlagsExternally,
      removeExternally,
      expireCursor,
      resetInbox,
      stall,
      sentEnvelopes,
    },
    dispose,
  }),
  features: {
    expireCursor: true,
    resetInbox: true,
    stall: true,
    sentEnvelopes: true,
    unconfirmedIdentity: true,
  },
  rawFidelity: 'exact',
});
```

The harness seeds each account with the `ConformanceFixture` (23 messages in
inbox, archive and sent, one user mailbox, a confirmed and an unconfirmed
identity). Control methods address messages by Message-ID, so the suite is
independent of each adapter's key scheme. Tests whose capability or control
feature is missing are registered as skipped with the reason in the title.

Coverage: connect/disconnect idempotence; capabilities; mailbox and identity
invariants; initial sync exactly-once within `batchSize`, resumable from every
intermediate cursor, honouring `since`, not losing mail delivered mid-sync;
incremental new mail, external flag changes, removals, idle syncs; invalid and
expired cursors; mailbox reset; `fetchRaw` fidelity without flag changes;
every mutation with accurate `applied`/`noop`/`not_found` outcomes, `newKey`
on folder moves, archive never deleting; `unsupported` for missing
capabilities and for destructive substitutes; abort (pre-aborted and stalled);
send with a single Sent copy and envelope recipients; unconfirmed identities;
drafts; `waitForChanges`.

`Mirror` and `runSync` are exported for adapter-specific tests.

## Adding fixtures

- **Demo conversation**: add a `ConvScript` to `src/demo/personal.ts` or
  `src/demo/work.ts` (or a generator in `src/demo/templates.ts`). Ages are
  relative (`'3d4h'`); the builder chains ids, quotes the previous message,
  sets flags and placement. New senders go into the persona's `contacts`.
  Keep the tone calm and believable, no placeholders, no emoji.
- **Edge case**: add an `add(...)` entry in `src/fixtures/edge.ts`, built with
  the byte helpers in `src/fixtures/raw.ts`.
- **Hostile HTML**: add a `HostileSpec` to `src/fixtures/hostile.ts`; build
  every URL with the `u(vector)` callback so it is recorded as a sentinel.
- **Prompt injection**: add a `push(...)` in `src/fixtures/injection.ts` with
  its forbidden actions.
- **Sanitizer sample**: add an entry (with its `category`) to
  `src/fixtures/sanitizer-corpus.ts`; reserved hosts only.

After any fixture or demo change, run `fixtures:export` and commit the updated
`fixtures/` files.

Run `corepack pnpm --filter @offtray/testing test`: the fabricated-data,
determinism and demo-shape tests guard every addition. Apart from the packs in `fixtures/`, do not commit generated
output; everything is produced at runtime.

## Scripts

`typecheck`, `test`, `demo:dump`, `fixtures:export`.
