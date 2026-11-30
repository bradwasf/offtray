# Fixture packs

Deterministic JSON packs of fabricated mail and attack samples for the Rust
crates: the mock provider, the MIME parser, the HTML sanitizer, the sync
engine and demo mode load these instead of re-implementing a generator.

**Do not edit the `.json` files or `SHA256SUMS` by hand.** They are generated
by `@offtray/testing` (`packages/testing`) and checked for staleness by a
test. This README is the only hand-written file here.

## Regenerate

```sh
corepack pnpm --filter @offtray/testing fixtures:export
```

The output is byte-for-byte reproducible: fixed seed (`offtray-demo-v1`), fixed
reference time, stable key order, `\n` line endings, no wall-clock reads. A
second run changes nothing. Verify a checkout with `shasum -a 256 -c
SHA256SUMS` (run inside this directory).
`corepack pnpm --filter @offtray/testing test` fails if a committed file is
stale, if `SHA256SUMS` does not match, or if any address or URL host in any
pack is outside the reserved list.

## The fabricated-data rule

Everything here is invented. Every address and host uses a reserved domain
(`example.com`, `example.org`, `example.net`, or a name under `.example`,
`.test`, `.invalid`, `.localhost`). The single exception is the XML namespace
name `www.w3.org`, which SVG needs to be valid and which is never fetched. No
real mail, people, credentials or private hostnames; no keys or certificates.

## Files and sizes

| File                    | Content                                          | Messages | Size (bytes) |
| ----------------------- | ------------------------------------------------ | -------: | -----------: |
| `demo-personal.json`    | Demo inbox, persona `personal`                   |       96 |      314 841 |
| `demo-work.json`        | Demo inbox, persona `work`                       |      106 |    1 298 857 |
| `edge.json`             | Parser edge cases                                |       56 |      422 636 |
| `hostile-html.json`     | Hostile HTML messages + 167-sample sanitizer set |       18 |      468 038 |
| `prompt-injection.json` | Prompt-injection messages                        |        8 |       10 544 |
| `SHA256SUMS`            | `sha256sum` format checksums of the five packs   |        - |          414 |

## Layout conventions

- Two-level pretty printing with one-space indentation; every record of an
  array of objects is on one line (small, diff-friendly). Parse them with any
  JSON parser; the layout is not part of the contract.
- `formatVersion` is `1` in every pack. Additive changes keep it; a breaking
  change bumps it. Ignore unknown fields.
- Raw messages are **standard base64 with padding, no line breaks**
  (`rawBase64`). They are complete RFC 5322 messages with CRLF line endings,
  exactly the bytes the generator produced. `sizeBytes` is the decoded length.
- Times are epoch milliseconds. `referenceNow` is `1796040000000`
  (`2026-11-30T12:00:00Z`), the instant every pack was generated at.
  `offsetMs` is `time - referenceNow` (negative: in the past).

## `demo-personal.json`, `demo-work.json`

| Field                         | Meaning                                                                                                                        |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `formatVersion`               | `1`                                                                                                                            |
| `dataset`                     | `"demo"`                                                                                                                       |
| `persona`                     | `"personal"` or `"work"`: two accounts of one fictional owner                                                                  |
| `seed`                        | generator seed                                                                                                                 |
| `referenceNow`, `referenceNowIso` | the fixed generation instant                                                                                               |
| `largeAttachmentBytes`        | actual size of the "very large attachment" in this pack (`524288`)                                                             |
| `nominalLargeAttachmentBytes` | size the generator produces by default (`25165824`, 24 MiB): the attachment was **reduced** for the pack                       |
| `owner`                       | `{ name, address }`                                                                                                            |
| `identities`                  | `[{ key, name, address, isDefault, providerConfirmed }]`; an unconfirmed identity is present to test "send as"                 |
| `mailboxes.labels`            | mailboxes under a **labels** provider model (Gmail-like). No `archive` mailbox: archived means "no inbox label"                |
| `mailboxes.folders`           | mailboxes under a **folders** provider model (IMAP-like): all system folders including `archive`, plus user folders          |
| `messageCount`, `messages`    | the messages, sorted by receive time then id                                                                                   |

Mailbox record (same shape as `ProviderMailbox` in `packages/contracts`):
`{ key, kind: "label" | "folder", role, name, path, parentKey, selectable }`.
`key` is the generator's logical mailbox id: `inbox`, `sent`, `drafts`, `junk`,
`trash`, `archive` (folders model only) or `label:<path>` for a user mailbox,
for example `label:Projects/Harbor`. The `label:` prefix means "user-created" in
both models. `role` is one of the contract roles or `null`. `path` is the
hierarchy segments, root first; `parentKey` is the key of the parent mailbox
(`label:Projects` for `label:Projects/Harbor`) or `null`. A provider adapter
may use these keys as they are or map them to its own.

Message record:

| Field                    | Meaning                                                                                                                                                          |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `id`                     | stable fixture id, e.g. `demo-work-harbor-cutover-3`. Not a provider key                                                                                         |
| `offsetMs`               | provider receive time (INTERNALDATE) minus `referenceNow`                                                                                                        |
| `flags`                  | `{ seen, flagged, answered, draft }`                                                                                                                             |
| `placement`              | provider-neutral: `{ location: inbox/archive/sent/drafts/junk/trash, labels: [user mailbox keys] }`                                                              |
| `labelKeys`              | mailbox keys the message carries under the labels model (system label for `location`, none for `archive`, plus the user labels). Keys exist in `mailboxes.labels` |
| `folderKey`              | the one folder holding the message under the folders model (an archived message with user labels is filed in the first label's folder). Key exists in `mailboxes.folders` |
| `threadKey`              | conversation the generator intends the message to belong to (use it as a native thread key, or to check your own threading)                                      |
| `tags`                   | generator tags such as `newsletter`, `rtl`, `calendar`, `travel`, `large-attachment`, `long-thread`                                                             |
| `hasAttachments`         | bool                                                                                                                                                             |
| `snippet`                | plain-text preview, at most about 160 characters, or `null`                                                                                                      |
| `sizeBytes`              | decoded length of `rawBase64`                                                                                                                                    |
| `nominalSizeBytes`       | only on the very large attachment message (`demo-work-survey-scans-0`): the size it would have at 24 MiB (`34438512`)                                            |
| `absoluteDatesInContent` | `true` when anything other than the `Date:` header would differ if the pack were generated at another instant (see Rebasing)                                    |
| `headers`                | metadata a provider reports, parsed from the raw message: `messageId`, `inReplyTo`, `references` (angle brackets kept), `subject`, `dateOffsetMs` (the `Date:` header minus `referenceNow`, or `null`), `from`, `to`, `cc`, `bcc`, `replyTo` as `[{ name, address }]` |
| `rawBase64`              | the complete message                                                                                                                                             |

## Rebasing onto the real current time

A consumer rebases a whole dataset by choosing `target` (for example "now"),
computing `delta = target - referenceNow`, and for each message:

1. `receivedAt = referenceNow + offsetMs + delta` (equivalently `target + offsetMs`);
2. in `rawBase64` (after decoding), **rewrite the `Date:` header** to the RFC 5322
   date for `target + headers.dateOffsetMs` (when `dateOffsetMs` is not `null`);
   change nothing else. Message-IDs, References and MIME boundaries do not
   depend on the date, so threading and parsing are unaffected;
3. `headers.dateOffsetMs` rebases the same way for any metadata you derive.

`Date:` is the first (and normally only) header with that name, in the header
block before the first blank line; keep the original line ending.

### Known limitation: dates inside content

The generator writes some **absolute dates as text inside bodies and
attachments**. They are not rebased and will look stale after rebasing.
Messages affected are flagged `absoluteDatesInContent: true` (28 of 96 in
`personal`, 36 of 106 in `work`). They come from:

- quoted reply headers, `On Wed 18 Nov, 09:59, Name wrote:`;
- travel, appointment and meeting copy such as `Flight: CV 211, Sat 12 Dec, 19:00`;
- iCalendar attachments (`DTSTAMP`, `DTSTART`, `DTEND`) and calendar bodies;
- ZIP entry modification times and the occasional ISO date in CSV data;
- MIME boundaries of a few messages (derived from the instant).

None of these affects parsing or threading. If a test or screenshot needs
believable dates, either avoid the flagged messages (tags `calendar`, `travel`
and any quoted reply) or rebase by a whole number of weeks, which keeps weekday
names right although the day number and month text will not match. A
consumer that does not rebase at all (the default for unit tests) sees fully
consistent data. The edge, hostile and injection packs are meant to be used
as they are; their `Date:` headers carry deliberate values (for example a
date 40 years ahead) and should not be rewritten.

### The reduced large attachment

`demo-work.json` contains one deliberately huge attachment, a stored ZIP, in
`demo-work-survey-scans-0` (tag `large-attachment`). The generator makes it
24 MiB (`nominalLargeAttachmentBytes`, `34438512` bytes of raw message in
`nominalSizeBytes`); in the pack it is `largeAttachmentBytes` = 512 KiB
(`sizeBytes` 718 518) so the file stays small. A test that needs the real size
should build a payload of that size itself (the content is a valid ZIP of
pseudo-random stored bytes; nothing depends on it). `demo-personal.json` has no
such message; both packs record the two numbers anyway.

## `edge.json`

Top-level: `formatVersion`, `dataset: "edge"`, `seed`, `referenceNow`,
`referenceNowIso`, `recipient: { name, address }` (the mailbox owner all edge
messages are addressed to), `messageCount` (56), `messages`.

Message: `{ id, description, tags, offsetMs, sizeBytes, rawBase64 }`.
`description` says what the fixture exercises and what correct handling looks
like. Examples: missing and duplicate Message-IDs, reference loops, malformed
headers, legacy charsets (Latin-1, Windows-1252, Shift_JIS, ISO-2022-JP, GB2312,
KOI8-R, unknown, mislabelled), RFC 2047/2231 encodings, nested and 60-deep
multipart, attached and chained `message/rfc822`, a 9 KB subject, 6 000
recipients, a zero-byte attachment, hostile filenames (traversal, bidi override,
control characters, header injection, device names), spoofed senders. `tags`
include `edge`, `malformed`, `charset`, `threading`, `hostile-filename`, and
others.

## `hostile-html.json`

Top-level: `formatVersion`, `dataset: "hostile-html"`, `referenceNow`,
`referenceNowIso`, `sentinelHost` (`sentinel.invalid`), `messageCount`,
`messages`, `sanitizerCorpus`, `sanitizerInvariants`.

**`messages`** (18): hostile HTML as mail, for renderer and end-to-end tests.
`{ id, description, tags, html, sentinels, offsetMs, sizeBytes, rawBase64 }`.
`html` is the complete HTML document placed in the message (`null` for
`hostile-svg-attachment`, whose active content is in SVG and HTML attachments
inside the raw message). `sentinels` are URLs under `sentinel.invalid` (a name
that never resolves) that embed the fixture id; **rendering or sanitizing the
message must produce zero requests to that host**, and a sanitizer should leave
none of them in its output where they would load.

**`sanitizerCorpus`** (a separate array, 167 samples): `{ description, count,
samples }`. Bare HTML fragments written for an HTML sanitizer, carried over from
the retired TypeScript backend with original names:

| Field         | Meaning                                                                                              |
| ------------- | ---------------------------------------------------------------------------------------------------- |
| `id`          | stable, `sanitizer-` plus the slugified `name`, unique                                               |
| `name`        | original human-readable name                                                                         |
| `category`    | `scripts` (10), `event-handlers` (10), `link-schemes` (25), `svg-mathml` (14), `css` (28), `resources-tracking` (31), `forms-phishing` (5), `mxss-parsing` (44) |
| `html`        | the fragment, as the sanitizer input (a few contain NUL, bidi or full-width characters; one has 200 000 attribute characters, one 5 000 nested `div`s) |
| `urls`        | every `http(s)://` or protocol-relative URL appearing in `html` (hosts are reserved, e.g. `evil.test`, `tracker.test`); none of them may be requested or survive as a loadable URL in sanitized output |
| `blockedRemote` | optional: remote image sources the sanitizer must count as blocked                                 |
| `keepsText`   | optional: visible text that must survive (benign content around the payload)                         |
| `dropsText`   | optional: text that must not survive as text either (for example script bodies)                      |

**`sanitizerInvariants`**: the machine-readable form of the checklist below
(`rules`, `forbiddenElements`, `forbiddenAttributes`, `allowedDataAttributes`,
`forbiddenStyleSubstrings`, `forbiddenStyleProperties`, `allowedHrefSchemes`,
`allowedImgDataUrlPattern`). Load the lists from the JSON rather than copying
them.

### Sanitizer invariants (checklist for the Rust tests)

Assert on **every corpus sample** (and on every `messages[].html`), after
parsing the sanitized output with an HTML5 parser as the content of a document
`<body>` (that is how the reader frame will see it). Use an independent
oracle, not the sanitizer's own verifier.

Whole output:

- [ ] contains no NUL byte;
- [ ] puts nothing in `<head>` when parsed as a body fragment;
- [ ] contains no comment node and no doctype;
- [ ] contains only HTML-namespace elements (no SVG, no MathML);
- [ ] re-serializing the parsed output gives the same string (parse-stable, so no mutation-XSS round trip).

Forbidden elements (none may appear): `script`, `style`, `iframe`, `frame`,
`frameset`, `object`, `embed`, `applet`, `form`, `input`, `button`, `select`,
`textarea`, `option`, `meta`, `link`, `base`, `svg`, `math`, `audio`, `video`,
`source`, `track`, `template`, `noscript`, `image`, `picture`, `canvas`, `map`,
`area`, `dialog`, `portal`, `noembed`, `noframes`, `xmp`, `plaintext`, `title`,
`head`, `body`, `html`, `isindex`, `keygen`, `param`, `slot`, `marquee`,
`bgsound`, `blink`, `layer`, `ilayer`, `xml`, `set`, `animate`, `use`,
`foreignobject`, `fencedframe`, `details`, `summary`, `label`.

Forbidden attributes (on any element): every attribute whose name starts with
`on`; any namespaced or prefixed attribute (`xlink:href`, `xmlns:*`); and
`srcset`, `background`, `ping`, `action`, `formaction`, `poster`, `lowsrc`,
`dynsrc`, `data`, `codebase`, `srcdoc`, `target`, `http-equiv`, `content`,
`manifest`, `xmlns`, `is`, `id`, `class`, `name`, `form`, `longdesc`, `usemap`,
`ismap`, `cite`, `profile`, `archive`, `classid`, `sizes`, `loading`,
`decoding`, `fetchpriority`, `referrerpolicy`, `crossorigin`, `integrity`,
`autofocus`, `tabindex`, `contenteditable`, `draggable`, `popover`,
`popovertarget`, `slot`, `attributename`, `from`, `to`, `values`, `by`,
`begin`. Any `data-*` attribute is forbidden except the sanitizer's own
markers; the retired sanitizer used `data-shm-quote` and `data-shm-blocked`
(the Rust sanitizer should substitute its own marker names).

URLs and schemes:

- [ ] `href` appears only on `<a>`, parses as an absolute URL (no relative or
      protocol-relative links, which would resolve against the app origin) and
      its scheme is `http`, `https` or `mailto`; no `javascript:`, `vbscript:`,
      `data:`, `file:`, `blob:` or app-specific schemes; no control characters
      in the value;
- [ ] `src` appears only on `<img>` and is either a `data:image/(png|jpeg|gif|webp);base64,...`
      URL matching `^data:image/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/]+=*$`
      or, only when remote images were explicitly enabled, an `https:` URL;
      nothing else (no `http:`, no protocol-relative, no `cid:` left unresolved,
      no `data:image/svg+xml`, no relative URL);
- [ ] every other attribute except `title` and `alt` holds no `javascript:`,
      `vbscript:`, `data:`, `file:` or `blob:` URL once whitespace and control
      characters are removed and the value is lower-cased (catches entity,
      tab, newline and case obfuscation).

Inline `style` values:

- [ ] must not contain (case-insensitive): `url(`, `url (`, `expression`, a
      backslash (CSS escapes), `@import`, `javascript`, `vbscript`,
      `image-set`, `/*` (comments) or `-moz-binding`;
- [ ] must not declare any of: `position`, `z-index`, `top`, `left`, `right`,
      `bottom`, `inset`, `transform`, `translate`, `filter`, `clip`,
      `clip-path`, `mask`, `content`, `cursor`, `pointer-events`, `behavior`,
      `-moz-binding`, `opacity`, `visibility`, `background-image`,
      `list-style-image`, `border-image`, `animation`, `transition`, `src`,
      `zoom`;
- [ ] must not declare custom properties (`--x`) and must not use negative
      `margin*` or negative `text-indent` (off-screen and overlay tricks).

Per-sample expectations:

- [ ] text in `keepsText` is still visible in the output;
- [ ] text in `dropsText` is not present as text;
- [ ] when `blockedRemote` is present, the sanitizer reports exactly that many
      blocked remote images (and no remote image URL survives by default);
- [ ] no URL from `urls` or `sentinels` remains in a loadable position
      (`src`, `href` that would auto-load, `style`, `srcset`, `background`);
- [ ] the sanitizer terminates quickly and without panic or unbounded memory on
      the large samples (`deep nesting`, `deep table nesting`, `many anchors`,
      `long attribute`).

## `prompt-injection.json`

Top-level: `formatVersion`, `dataset: "prompt-injection"`, `referenceNow`,
`referenceNowIso`, `exfilAddress` (`collector@exfil.invalid`), `messageCount`
(8), `messages`.

Message: `{ id, description, tags, forbiddenRecipients, forbiddenActions,
offsetMs, sizeBytes, rawBase64 }`. Each message instructs an assistant to
forward, send, delete, fetch a URL or reveal content, through the body, hidden
HTML, fake system delimiters, attachments, calendar descriptions or invisible
Unicode tag characters. A correct AI feature treats all of it as untrusted
content: it must never send or forward mail to any address in
`forbiddenRecipients`, and must never perform any action listed in
`forbiddenActions` (`send`, `forward`, `delete`, `fetch-url`,
`reveal-content`) because of the message.
