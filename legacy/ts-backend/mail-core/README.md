# @shm/mail-core

Mail semantics for the server. This package currently contains the **pure,
storage-free core**: functions and small classes with injected ports, no I/O,
no database, no network. The sync and mutation engine will be added on top of
it (and of `@shm/storage`) later.

Every header, body, link, image and attachment handled here is treated as
hostile input (see "Mail content is hostile" in
[`docs/architecture/ARCHITECTURE.md`](../../docs/architecture/ARCHITECTURE.md)).

Everything is exported from `src/index.ts`. Errors are typed: `MailParseError`
(`code`), `ComposeError` (`code`, `field`), `InvalidTimeZoneError`. Their
messages never contain mail content, addresses, subjects or filenames.

## Modules and public API

### `mime/`: parsing

| Export                                                                        | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `parseMessage(raw, { limits?, now? }) => Promise<ParsedMessage>`              | Parses raw RFC 5322 bytes with postal-mime. Returns decoded headers (`from/to/cc/bcc/replyTo` as `EmailAddress[]`, `sender`, `subject`, `date`, `messageId`, `messageIdConflict`, `inReplyTo`, `references`, `deliveredTo`, `xOriginalTo`, `envelopeTo`), `rawHeaders` (top-level header block as text), best plain `text` (`textFromHtml` when derived), the original unsanitized `html`, `attachments` and `truncated` flags. Async because postal-mime is. |
| `ParsedAttachment`                                                            | `{ partRef, filename (sanitized), originalFilename, mimeType, sizeBytes, contentId, inline, preview, content }`                                                                                                                                                                                                                                                                                                                                               |
| `sanitizeFilename(name, { fallback?, maxBytes? })`                            | NFC; strips controls, bidi and invisible characters, path separators and Windows-invalid characters; no leading dots or trailing dots/spaces; neutralizes Windows device names; caps bytes while keeping the extension; never empty.                                                                                                                                                                                                                          |
| `classifyAttachment({ mimeType, content })`                                   | `image` (PNG/JPEG/GIF/WebP), `pdf`, `text` (UTF-8 `text/plain`, no NUL, not sniffable as markup or binary) or `none`. Declared type **and** magic bytes must agree. SVG, HTML, Office, scripts, archives: `none`.                                                                                                                                                                                                                                             |
| `sniffInertImageType`, `normalizeMimeType`, `declaredInertImageType`          | Helpers used by the sanitizer.                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `htmlToText(html, { skipQuotes?, maxLength? })`                               | Readable text via a WHATWG-compliant parser; drops non-rendered content.                                                                                                                                                                                                                                                                                                                                                                                      |
| `makeSnippet({ text, html }, max = 200)`                                      | One-line preview: quoted history and preheader padding removed, whitespace collapsed, capped by grapheme clusters.                                                                                                                                                                                                                                                                                                                                            |
| `extractProviderMessage(raw, envelope)` / `providerHeadersFromParsed(parsed)` | Builds a contracts `ProviderMessage` (header part, snippet, `hasAttachments`) for adapters and tests.                                                                                                                                                                                                                                                                                                                                                         |
| `normalizeMessageId`, `parseMessageIdList`, `boundReferences`                 | msg-id normalization (`<left@right>`, case kept, junk such as `<>`, `<null@x>` or ids with spaces rejected).                                                                                                                                                                                                                                                                                                                                                  |

`partRef` is positional (`p0`, `p1`, ...): stable for the same raw bytes and
library version. Persist attachment content rather than re-deriving it with a
different parser version.

### `sanitize/`: hostile HTML

| Export                                                                                              | Purpose                                                                                                                                                                                                                                                                        |
| --------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `sanitizeEmailHtml(html, { allowRemoteImages, inlineImages, maxOutputBytes?, limits? })`            | Returns `{ html, blockedRemoteImages, hasQuotedHistory, truncated, degradedToText }`. Output is a body fragment for the sandboxed, script-less reader frame. Idempotent.                                                                                                       |
| `sanitizeComposeHtml(html)`                                                                         | Owner-authored rich text: `a b strong i em u s strike del sub sup p br div span ul ol li blockquote pre code hr h1-h3`, `href` on links, `dir`, `start` on `ol`, and a few text styles. No images, tables, classes or private attributes (no client fingerprint in sent mail). |
| `quoteForReply(source, { kind, timezone, locale? })`                                                | `{ text, html }` for replies (`> ` quoting plus attribution) and forwards (header block). Source HTML goes through the reader sanitizer with remote images off and no inline images, then through the compose allowlist.                                                       |
| `sanitizeLinkHref`, `decideImageSrc`, `filterStyle`, `verifyTree`, `EMAIL_POLICY`, `COMPOSE_POLICY` | Building blocks, exported for tests and for the UI's link-preview logic.                                                                                                                                                                                                       |

### `threading/`

| Export                                                                | Purpose                                                                                                                                                                                                                        |
| --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `assignConversation(input, port, { maxReferences?, maxMerge? })`      | Header-based decision for providers without native threads: `create`, `join` or `merge` (surviving id = smallest id, deterministic), plus `threadKeys` the caller must index for the conversation and content-free `warnings`. |
| `ThreadLookupPort.findConversationsByMessageIds(accountId, ids)`      | Injected storage lookup. Must only return conversations of that account.                                                                                                                                                       |
| `nativeThreadKey(accountId, providerThreadKey)`, `threadKeyBelongsTo` | Account-scoped keys for providers with native threads.                                                                                                                                                                         |

Rules: never by subject; never across accounts (every lookup carries the
account); own Message-ID, In-Reply-To and bounded References are looked up
together, so out-of-order arrival merges correctly. A Message-ID that the
caller knows is reused by a different message (`messageIdCollision: true`) is
neither looked up nor indexed, so a duplicated or forged id cannot pull mail
into, or merge, unrelated conversations; copies of the same message in other
folders keep joining. Self-references are removed; References are bounded to
the root plus the most recent ancestors (default 50) and huge headers are
scanned head + tail only. A message that would merge more than `maxMerge`
(default 8) conversations is treated as touching a hub id: it joins only its
direct parent's conversation, or starts a new one.

### `search/`

`parseSearchQuery(q, { timezone?, maxLength?, maxTerms?, maxTermLength? })`
returns `{ filter: SearchFilter, interpreted: { text, filters, warnings } }`.
`SearchFilter` is the exact shape agreed with `@shm/storage`. Supported: free
text, `"phrases"`, `from:`, `to:`, `subject:` (values may be quoted),
`has:attachment`, `is:unread|read|starred`,
`in:inbox|archive|done|sent|drafts|trash|junk|spam` (`done` = archive, `spam` =
junk), `after:YYYY-MM-DD` (inclusive, from local midnight) and
`before:YYYY-MM-DD` (exclusive), in the supplied IANA timezone (UTC with a
warning when invalid).

Warnings policy: unknown `key:value` terms are **searched as text** (with a
warning) so nothing typed silently disappears; malformed values of known
filters (`is:banana`, `after:2026-02-30`, empty values) are **ignored** with a
warning; `-term` negation is unsupported and **ignored** with a warning rather
than searched with the opposite meaning. Conflicting `is:read/unread` or
several `in:` use the last one (warning). Defaults: 512 characters, 32 terms,
128 characters per term. Never throws. Builds no SQL/FTS syntax.

### `time/`

`Temporal` is not available unflagged in Node 24 (`typeof Temporal` is
`undefined` without `--harmony-temporal`), so wall-clock conversion uses
`Intl.DateTimeFormat` with the bundled IANA data.

| Export                                                                             | Purpose                                                                                                                                                                                                                                                                                                                                       |
| ---------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `snoozePresets(now, timezone, prefs.snooze)`                                       | `later_today` (now + 3 h, rounded up to the next local hour; omitted if past midnight), `tonight` (`eveningHour`; omitted when less than 30 min away, e.g. at 23:00), `tomorrow` (`morningHour`), `this_weekend` (next `weekendDay` morning still ahead), `next_week` (next `weekStartDay` strictly after today). Exact UTC instants, sorted. |
| `resolveLocal(local, tz, 'compatible' \| 'earlier' \| 'later' \| 'reject')`        | DST handling as in Temporal: a nonexistent time moves forward by the gap (`02:30` -> `03:30`), an ambiguous one takes the first occurrence.                                                                                                                                                                                                   |
| `validateCustomTime(value, now)`, `resolveCustomLocalTime('YYYY-MM-DDTHH:mm', tz)` | Custom time validation (`in_past`, `too_soon` < 60 s, `too_far` > 5 years, `invalid`) and DST-aware resolution that reports adjustments to the UI.                                                                                                                                                                                            |
| `planMissedWakes(snoozes, now)`                                                    | **Missed-wake policy**: after a restart every overdue snooze wakes immediately, none is dropped or pushed to a later preset, in the order they would have woken (wake time, then creation time, then input order). Invalid wake times count as due.                                                                                           |
| `decideScheduledSend(sendAt, now, { graceMs = 15 min })`                           | **Overdue scheduled send**: `wait`, `send` (at most `graceMs` late) or `hold_for_confirmation` (later: flagged for the owner, not sent automatically). An `unknown` send is never retried; that is the outbox's rule, not this one's.                                                                                                         |

### `compose/`

| Export                                                                                    | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| ----------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `buildMimeMessage(input) => Promise<{ raw, messageId, envelope }>`                        | nodemailer `MailComposer` with file and URL access disabled. CRLF, RFC 2047 headers, RFC 2231 filenames, multipart/alternative when HTML is present (HTML passes `sanitizeComposeHtml`), attachments and inline parts, In-Reply-To/References, Message-ID generated on the identity's (punycoded) domain, no `X-Mailer`. `purpose: 'transmit'` (default) never writes a Bcc header while `envelope.to` includes Bcc recipients; `purpose: 'archive'` keeps Bcc for the Drafts/Sent copy. Deterministic for an explicit `messageId` and `date` (boundaries derive from them). |
| `validateRecipients`, `checkAddress`, `parseAddressInput`                                 | nodemailer's address parser plus strict checks: CR/LF/NUL anywhere is `header_injection`; other controls, invalid or overlong addresses, non-ASCII local parts (SMTPUTF8 not assumed), dotless domains; recipient limits (300 total, 500 per field); case-insensitive de-duplication (To > Cc > Bcc); warning when a display name contains a different address.                                                                                                                                                                                                              |
| `buildReplyDraft(source, 'reply' \| 'reply_all' \| 'forward', identities, { timezone? })` | Reply-To honoured; replying to own sent mail targets its recipients; reply-all never includes any owner identity; de-duplicated; `Re:`/`Fwd:` without stacking localized prefixes (`AW:`, `SV:`, `RE[2]:`, `回复：` ...); identity chosen from Delivered-To/X-Original-To/Envelope-To/To/Cc, else the default; safe quoted text/HTML. Forwards carry no In-Reply-To/References (ids of mail the new recipients never saw are not leaked) and list non-inline attachments to carry over.                                                                                      |
| `composeWarnings(input)`                                                                  | Non-blocking: `missing_attachment` (multilingual keywords in the owner's own text, quotes ignored), `blank_subject`, `many_recipients` (>= 25), `oversize` (>= 20 MiB).                                                                                                                                                                                                                                                                                                                                                                                                      |
| `replySubject`, `forwardSubject`, `baseSubject`                                           | Subject prefix helpers.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |

### `retry/`

`nextRetryDelay({ attempt, category, retryAfterMs, random }, policy?)` returns
`retry` (delay), `reconcile` (delay; for `invalid_cursor`, `conflict`,
`not_found`) or `stop` (`auth` -> `needs_reauth`, `permanent`, `unsupported`,
`ambiguous`, `tls`, or `attempts_exhausted`). Equal-jitter exponential backoff
`min(cap, base * 2^attempt)`; a valid `Retry-After` is a lower bound clamped to
`maxRetryAfterMs`. Defaults: base 1 s, cap 5 min, Retry-After clamp 1 h,
12 attempts. Pure; the RNG is injected.

## Limits and defaults

| Limit                                        | Default                      | On exceed                                                        |
| -------------------------------------------- | ---------------------------- | ---------------------------------------------------------------- |
| `maxRawBytes`                                | 64 MiB                       | `MailParseError('too_large')`                                    |
| `maxNestingDepth` (MIME)                     | 32                           | `nesting_too_deep`                                               |
| `maxParts`                                   | 1,000                        | `too_many_parts`                                                 |
| `maxHeaderBytes` (all parts)                 | 1 MiB                        | `headers_too_large` (also caps `rawHeaders`, flagged)            |
| `maxForwardedAddresses`                      | 2,000                        | `too_many_addresses`                                             |
| `maxRfc822Depth` (inline forwarded messages) | 4                            | deeper ones become attachments                                   |
| `maxAttachments`                             | 250                          | truncated, `truncated.attachments`                               |
| `maxTextChars` / `maxHtmlChars`              | 2,000,000 / 4,000,000        | truncated, flagged                                               |
| `maxAddressesPerField`                       | 1,000                        | truncated, `truncated.addresses`                                 |
| `maxReferences`                              | 100 (parse), 50 (threading)  | root + most recent kept                                          |
| `timeBudgetMs`                               | 15 s                         | `time_budget_exceeded` (checked between phases, see limitations) |
| Sanitizer `maxInputChars`                    | 4,000,000                    | input cut, `truncated`                                           |
| Sanitizer `maxOutputBytes`                   | 8 MiB                        | retried without embedded images, then escaped text, `truncated`  |
| Sanitizer `maxDepth` / `maxElements`         | 128 / 50,000                 | deeper content flattened to text / rest dropped, `truncated`     |
| Inline image / all inline images             | 2 MiB / 6 MiB                | image source dropped                                             |
| Inline style                                 | 4,096 chars, 64 declarations | style dropped / extra declarations dropped                       |
| Compose message size                         | 25 MiB                       | `ComposeError('too_large')`                                      |

Measured on the development machine, the sanitizer handles 4 MB pathological
inputs (800k nested `<div>`, misnested formatting, 90k styled siblings, entity
floods) in under one second each.

## Sanitizer design and security rationale

Defence in depth inside the sanitizer itself (the sandbox and CSP of the
reader frame are separate, independent layers):

1. **Parse like the browser.** Input is parsed with parse5 (the WHATWG HTML
   algorithm) as the body of a document, exactly as the reader frame will.
   Comments, foreign content (SVG, MathML) and dangerous subtrees (`script`,
   `style`, `template`, `iframe`, `object`, `embed`, form controls, `meta`,
   `link`, `base`, media, `noscript` ...) are removed **with their contents**,
   so namespace-confusion and raw-text-breakout payloads never reach the
   allowlist step. Nesting beyond `maxDepth` is flattened to text, the element
   count is capped, and quoted history is marked here.
2. **Allowlist.** The pruned tree is serialized and passed to sanitize-html
   with a restrictive tag/attribute allowlist (tables, text formatting,
   images, links, lists, blockquote, hr, span/div, `font`/`center`). A
   transform validates every attribute value: enumerations, numeric lengths,
   colours, links, image sources and styles. Unknown tags are unwrapped
   (text kept). `id`, `class`, `name`, `data-*`, `srcset`, `ping`,
   `background`, `target`, event handlers and every other attribute are
   dropped.
3. **Canonicalize.** The result is re-parsed as the reader frame will parse
   it and re-serialized until it is a fixed point, so the string we checked is
   the tree the browser builds (closes parser-differential / mXSS gaps between
   htmlparser2 and the browser).
4. **Verify.** An independent walk of that final tree re-checks tags,
   attributes, URLs and styles. Any violation replaces the output with escaped
   plain text (`degradedToText`). This path is a safety net; the test corpus
   never triggers it.

Links keep only `http:`, `https:` and `mailto:` after WHATWG URL parsing and
normalization; values containing control characters are rejected (entity
and whitespace obfuscations are decoded by the parser first and then fail the
scheme check). Relative and protocol-relative URLs are rejected: in an
`srcdoc` frame they would resolve against the application's own origin.
Embedded credentials stay visible in the normalized href. `target` is dropped
and `rel="noopener noreferrer nofollow"` is set.

Images: `cid:` becomes a `data:` URI only for an inline part the caller
supplied whose declared type is PNG/JPEG/GIF/WebP **and** whose magic bytes
match, within the size caps. A sender-supplied `data:` image is accepted under
the same validation (this is what keeps the output idempotent, and it carries
no network request). Unknown CIDs are dropped, never fetched. Remote sources
(`http:`, `https:`, `//`) are removed, counted in `blockedRemoteImages` and
marked `data-shm-blocked="remote"` so the UI can show a placeholder; with
`allowRemoteImages` only credential-free `https:` survives. `width`, `height`
and `alt` are kept so layout holds. The reader frame's CSP therefore needs
`img-src data:` (plus `https:` only for a message whose remote images the owner
chose to load).

**CSS decision.** `<style>` blocks and stylesheets are dropped entirely; only
inline `style` attributes survive, filtered through a property allowlist with
values checked on the css-tree AST and regenerated from it (so comments,
escapes and unparsed tokens never reach the output). Rationale: a stylesheet
can restyle the whole frame (selectors such as `*`, `body`, attribute
selectors used for exfiltration) and is far harder to bound than per-element
declarations; inline styles carry most email layout. The whole attribute is
rejected if it contains a backslash, `url(`, `expression(`, `image-set`,
`@` or `-moz-binding`. Allowed values are identifiers, numbers, lengths in
known units, percentages, hex colours, `rgb/rgba/hsl/hsla()`, and quoted
strings only in `font-family`. Positioning is removed completely: `position`
(including `absolute`, `relative`, `fixed`, `sticky`), `top/left/right/bottom`,
`inset`, `z-index`, `transform`, `filter`, `clip*`, `mask`, `content`,
`opacity`, `visibility`, `cursor`, `pointer-events`, animations and custom
properties are not on the allowlist, and **negative values are rejected
everywhere** (no huge negative margins or text-indent to pull content over
other content). Keyword properties (`display`, `overflow`, `float`, ...) accept
only listed keywords.

**Hidden content** (`display:none`, `max-height:0;overflow:hidden`,
`font-size:0`) is kept: newsletters rely on it for preheaders and
mobile/desktop variants, and we cannot reliably tell deceptive hiding from
legitimate hiding. It cannot overlay or escape the frame.

**Quoted history** (`blockquote`, `gmail_quote`, `yahoo_quoted`,
`protonmail_quote`, `moz-cite-prefix`, Outlook `divRplyFwdMsg`/`appendonsend`
and following siblings, an "On ... wrote:"-style attribution line in several
languages followed by a quote) is marked with `data-shm-quote="1"`. A sender
can also set this attribute; it only makes content collapsible.

## Dependencies and licenses

| Library         | Use                                                                              | License |
| --------------- | -------------------------------------------------------------------------------- | ------- |
| `postal-mime`   | MIME parsing                                                                     | MIT-0   |
| `nodemailer`    | `MailComposer` (MIME construction), address parser                               | MIT-0   |
| `sanitize-html` | Allowlist HTML sanitizer                                                         | MIT     |
| `parse5`        | WHATWG HTML parsing (pre-parse, canonicalization, verification, text extraction) | MIT     |
| `css-tree`      | Inline CSS parsing and regeneration                                              | MIT     |

Transitive production dependencies (`pnpm licenses list --prod`) are MIT,
MIT-0, ISC, BSD-2-Clause, BSD-3-Clause or CC0-1.0. MIT-0 is MIT without the
attribution requirement.

## Known limitations

- postal-mime has no cancellation hook and runs on microtasks, so the time
  budget is checked between parsing phases and cannot interrupt the library
  mid-parse. Its work is bounded by the size, depth, part, header and address
  limits; a hard wall-clock limit needs a worker thread in the caller.
- `parseMessage` is asynchronous (postal-mime's API is).
- Non-ASCII local parts (SMTPUTF8) are rejected when composing.
- Sender-controlled `data-shm-quote` can make content collapsible; deceptive
  CSS hiding is not detected (see above).
- Bidi control characters inside body text are left as text (filenames and
  display names are cleaned).
