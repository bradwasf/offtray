# offtray-mail

The pure, storage-free, I/O-free core of Offtray's mail handling: MIME
parsing, hostile-HTML sanitization, conversation threading, search-query
parsing, snooze and schedule time rules, MIME construction and retry policy.

Every message, header, link, image and attachment handled here is hostile
input ("Mail content is hostile" in
[`docs/architecture/ARCHITECTURE.md`](../../docs/architecture/ARCHITECTURE.md)).
Nothing here touches the network, the disk, the clock or a random source:
time and randomness are injected. Among workspace crates it depends only on
`offtray-contracts` and uses its types (`EmailAddress`, `AttachmentPreview`,
`SearchFilter`, `ErrorCategory`, `ProviderMessage(Headers)`,
`SnoozePreferences`, `Instant`, the id newtypes).

Errors are typed (`MailParseError`, `ComposeError`, `InvalidTimeZone`,
`LocalTimeError`, `CustomTimeError`); their messages never contain mail
content, addresses, subjects or filenames. `Debug` of types that carry
attachment bytes prints sizes only, but headers and bodies are not redacted:
never log `Debug` output of mail-bearing values.

The behaviour, limits and tests are ported from the retired TypeScript mail
core, which was removed from the tree in `0e3a44c` and remains in git history
(see "Differences from the legacy implementation" below).

## Public API

### `mime`

| Item                                                                                                                                                                       | Purpose                                                                                                                                                                                                                                                                         |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `parse_message(raw: &'a [u8], limits: &MimeLimits) -> Result<ParsedMessage<'a>, MailParseError>`                                                                           | Parses raw RFC 5322 bytes with `mail-parser`.                                                                                                                                                                                                                                   |
| `parse_message_with_clock(raw, limits, elapsed: &mut dyn FnMut() -> Duration)`                                                                                             | Same, with an injected clock for the time budget.                                                                                                                                                                                                                               |
| `ParsedMessage<'a> { headers, raw_headers, text, text_from_html, html, attachments, size_bytes, truncated }`                                                               | `html` is the ORIGINAL unsanitized HTML. `text` is the text parts (CRLF normalized to LF, NUL replaced) or text derived from the HTML. `raw_headers` is the top-level header block as lossy UTF-8. `truncated: Truncation { text, html, attachments, raw_headers, addresses }`. |
| `ParsedHeaders { from, sender, to, cc, bcc, reply_to, subject, date, message_id, message_id_conflict, in_reply_to, references, delivered_to, x_original_to, envelope_to }` | Addresses as contract `EmailAddress` (groups flattened, names cleaned of controls and bidi overrides, entries without an address dropped; every `From` field kept). Message-IDs in `<left@right>` form. `date` only when plausible (years 1900-3000).                           |
| `ParsedAttachment<'a> { part_ref, filename, original_filename, mime_type, size_bytes, content_id, inline, preview, content: Cow<'a, [u8]> }`                               | `content` borrows the raw buffer when the part needed no transfer decoding. `part_ref` is `p<part id>`: stable for the same bytes and library version.                                                                                                                          |
| `MailParseError::{TooLarge, NestingTooDeep, TooManyParts, HeadersTooLarge, TimeBudgetExceeded, Malformed}` (`code()`)                                                      | Structural limit errors.                                                                                                                                                                                                                                                        |
| `sanitize_filename(name: Option<&str>) -> String`, `sanitize_filename_with(name, fallback, max_bytes)`, `fallback_filename(mime_type)`                                     | NFC; controls, bidi and invisible characters removed; path separators and Windows-invalid characters become `_`; no leading dots, no trailing dots or spaces; Windows device names prefixed with `_`; byte cap keeping the extension; never empty.                              |
| `classify_attachment(mime_type: &str, content: &[u8]) -> AttachmentPreview`                                                                                                | `Image` (PNG/JPEG/GIF/WebP), `Pdf`, `Text` (UTF-8, no NUL, not markup or a known binary) only when declared type AND magic bytes agree; else `None`. Also `sniff_inert_image_type`, `declared_inert_image_type`, `normalize_mime_type`, `InertImageType`.                       |
| `html_to_text(html: &str, options: HtmlToTextOptions) -> String`                                                                                                           | Readable text through the WHATWG parser; `skip_quotes` leaves out quoted history.                                                                                                                                                                                               |
| `make_snippet(text: Option<&str>, html: Option<&str>, max_graphemes: usize) -> String`                                                                                     | One line; quoted history and preheader padding removed; capped by grapheme clusters.                                                                                                                                                                                            |
| `extract_provider_headers(raw, limits) -> Result<ProviderMessageHeaders, _>`                                                                                               | Header block only (no MIME walk): the header part of `ProviderMessage`, Message-IDs keeping their angle brackets.                                                                                                                                                               |
| `provider_headers_from_parsed(&ParsedMessage)`, `extract_provider_message(raw, ProviderMessageEnvelope, limits)`                                                           | The contract `ProviderMessage` (snippet, `has_attachments` = any non-inline attachment).                                                                                                                                                                                        |
| `normalize_message_id(&str) -> Option<String>`, `parse_message_id_list(&str)`, `parse_message_id_list_bounded(&str, max_scan)`, `bound_references(&[String], max)`         | msg-id helpers: `<left@right>`, case kept, junk (`<>`, `<null@x>`, spaces, over 250 characters) rejected; lists de-duplicated, huge values scanned head and tail; root plus most recent ancestors kept.                                                                         |

### `sanitize`

| Item                                                                                                                                                                                                                                                                                               | Purpose                                                                                                                                                                                                                                                                                                   |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `sanitize_email_html(html: &str, options: &SanitizeEmailOptions) -> SanitizedHtml`                                                                                                                                                                                                                 | `SanitizeEmailOptions { allow_remote_images, inline_images: InlineImages, limits: SanitizeLimits }`. Returns `SanitizedHtml { html, blocked_remote_images, has_quoted_history, truncated, degraded_to_text }`: a body fragment for the sandboxed reader frame. Idempotent apart from the private markers. |
| `InlineImages::from_attachments(&[ParsedAttachment])`, `InlineImages::insert(cid, InlineImage { mime_type, content })`                                                                                                                                                                             | Parts that `cid:` sources may resolve to.                                                                                                                                                                                                                                                                 |
| `sanitize_compose_html(html: &str) -> String`, `sanitize_compose_html_with(html, SanitizeLimits)`                                                                                                                                                                                                  | Owner-authored rich text: `a b strong i em u s strike del sub sup p br div span ul ol li blockquote pre code hr h1-h3`, `href` on links, `dir`, `start` on `ol`, text styles only. No images, tables, classes or private attributes.                                                                      |
| `quote_for_reply(source: &QuoteSource, kind: QuoteKind, timezone: &str, max_quoted_chars) -> QuotedContent { text, html }`                                                                                                                                                                         | `> ` quoting with an "On ..., ... wrote:" attribution (English, owner's timezone), or a forward header block. The source HTML goes through the reader sanitizer (no remote or inline images) and then the compose allowlist.                                                                              |
| `filter_style(style, StyleProfile)`, `sanitize_link_href(&str)`, `decide_image_src(&str, &ImageSrcContext)`, `validate_attribute(tag, name, value, profile)`, `content_id_key`, `inert_image_data_uri`, `EMAIL_POLICY`, `COMPOSE_POLICY`, `DROP_SUBTREE`, `LINK_REL`, `QUOTE_ATTR`, `BLOCKED_ATTR` | Building blocks, exported for tests and for the UI's link preview.                                                                                                                                                                                                                                        |

### `threading`

| Item                                                                                                                                                               | Purpose                                                                                                                                                                                                                                                        |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `trait ThreadLookup { type Error; fn find_conversations_by_message_ids(&self, account: &AccountId, ids: &[String]) -> Result<Vec<ConversationId>, Self::Error>; }` | Injected storage lookup; must only return conversations of that account.                                                                                                                                                                                       |
| `assign_conversation(input: &ThreadingInput, lookup: &L, options: ThreadingOptions) -> Result<ThreadingResult, L::Error>`                                          | `ThreadingInput { account_id, message_id, in_reply_to, references, message_id_collision }`. Decision `Create`, `Join` or `Merge` (surviving id = smallest, deterministic) with the `thread_keys` the caller must index, plus content-free `ThreadingWarning`s. |
| `native_thread_key(&AccountId, provider_key) -> Option<String>`, `thread_key_belongs_to(&AccountId, key)`                                                          | Account-scoped keys for providers with native threads (`<account>:native:<percent-encoded key>`).                                                                                                                                                              |

Rules: never by subject; never across accounts (every lookup carries the
account); own Message-ID, In-Reply-To and bounded References are looked up
together, so out-of-order arrival merges. A Message-ID the caller knows is
reused by a different message (`message_id_collision`) is neither looked up
nor indexed. Self references are removed; References are bounded to the root
plus the most recent ancestors (default 50) and hostile lists are windowed
before parsing. A message that would merge more than `max_merge` (8)
conversations is treated as touching a hub id: it joins only its direct
parent's conversation or starts a new one.

### `search`

`parse_search_query(q: &str, timezone: &str) -> ParsedSearchQuery { filter: SearchFilter, interpreted: InterpretedQuery { text, filters }, warnings }`
and `parse_search_query_with(q, timezone, SearchLimits)`. Grammar: free text,
`"phrases"`, `from:`, `to:`, `subject:` (values may be quoted),
`has:attachment`, `is:unread|read|starred`,
`in:inbox|archive|done|sent|drafts|trash|junk|spam`, `after:YYYY-MM-DD`
(inclusive, local midnight) and `before:YYYY-MM-DD` (exclusive) in the owner's
IANA timezone (UTC plus a warning when unknown). Unknown `key:value` terms are
searched as text with a warning; malformed values of known filters and `-term`
negation are ignored with a warning; conflicting `is:read`/`is:unread` or
several `in:` use the last one. Defaults: 512 characters, 32 terms, 128
characters per term. Never panics; builds no SQL or FTS syntax.

### `time`

| Item                                                                                                                                                                            | Purpose                                                                                                                                                                                                                                                                                                                       |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `snooze_presets(now: Instant, timezone: &str, prefs: &SnoozePreferences) -> Result<Vec<SnoozePreset>, InvalidTimeZone>` (`snooze_presets_with` for options)                     | `LaterToday` (now + 3 h rounded up to the next full local hour; omitted past midnight), `Tonight` (`evening_hour`; omitted when under 30 min away), `Tomorrow` (`morning_hour`), `ThisWeekend` (next `weekend_day` morning still ahead), `NextWeek` (next `week_start_day` strictly after today). Exact UTC instants, sorted. |
| `resolve_local(LocalDateTime, timezone, Disambiguation) -> Result<(Instant, Adjustment), LocalTimeError>` (`resolve_local_in` with a `jiff::tz::TimeZone`)                      | Temporal semantics: `Compatible` moves a gap time forward by the gap and takes the first of a repeated time; `Earlier`, `Later`, `Reject`.                                                                                                                                                                                    |
| `validate_custom_time(at, now, CustomTimeLimits)`, `parse_custom_time(iso_with_offset, now, limits)`, `resolve_custom_local_time("YYYY-MM-DDTHH:mm", timezone, Disambiguation)` | `InPast`, `TooSoon` (< 60 s), `TooFar` (> 5 x 365 days), `Invalid`; DST adjustments reported for the UI.                                                                                                                                                                                                                      |
| `plan_missed_wakes(&[DueSnooze<Id>], now) -> MissedWakePlan { wake_now, pending }`                                                                                              | After a restart every overdue snooze wakes now, in the order it would have woken (wake time, creation time, input order); none is dropped or moved.                                                                                                                                                                           |
| `decide_scheduled_send(send_at, now, grace) -> ScheduledSendDecision::{Wait, Send, HoldForConfirmation}`                                                                        | `DEFAULT_SCHEDULED_SEND_GRACE` is 15 min. An `unknown` send is never retried; that is the outbox's rule.                                                                                                                                                                                                                      |
| `time_zone(name) -> Result<jiff::tz::TimeZone, InvalidTimeZone>`, `is_valid_time_zone`, `zoned_parts`, `parse_iso_date`                                                         | Helpers.                                                                                                                                                                                                                                                                                                                      |

The IANA database is compiled into the binary (`jiff` with
`tzdb-bundle-always`; the host's zoneinfo is never read, so the standalone
server behaves the same on every machine). Cost: the `jiff-tzdb` crate embeds
207,040 bytes of TZif data (IANA release 2026f) plus a name table of about
600 entries. Updating the zone rules means updating `jiff-tzdb`.

### `folders`

Pure helpers for app-only folders (ADR 0025); no I/O.

- `classify_topic(&ProviderMessageHeaders) -> Option<Topic>`: first match
  wins: `mailing_list` (a postable `List-Post`), `notification`
  (`Auto-Submitted` other than `no`, or a first `From` local part in
  `AUTOMATED_LOCAL_PARTS`, compared exactly ignoring ASCII case),
  `newsletter` (`List-Unsubscribe`, or `Precedence: bulk`). The inputs are
  untrusted and already bounded by the adapters (`apply_signal`).
- `normalize_rule_value(FolderRuleKind, raw) -> Result<String,
RuleValueError>`: trimmed, at most 320 UTF-16 units, lowercased; `sender`
  must be a plausible address, `domain` a hostname of at least two labels
  without `@` (letters, digits and `-` only, so `*`, `%` and `_` are
  refused), `topic` one of the enum values. A trailing dot is dropped.
  `RuleValueError` names the problem, never the value.

`extract_provider_headers` and `provider_headers_from_parsed` also fill the
topic signal fields of `ProviderMessageHeaders` from the top-level header
block (folded lines joined, first field wins, values bounded).

### `compose`

| Item                                                                                                                                                                                              | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `build_mime_message(&BuildMimeInput) -> Result<BuiltMessage { raw, message_id, envelope }, ComposeError>`                                                                                         | `mail-builder`. `BuildPurpose::Transmit` never writes a Bcc header while `envelope.to` lists the Bcc recipients; `BuildPurpose::Archive` keeps Bcc for the Drafts/Sent copy. CRLF; RFC 2047 headers and RFC 2231 filenames for non-ASCII values; `multipart/alternative` when HTML is present (HTML passes `sanitize_compose_html`, text is derived when absent), `multipart/related` for inline parts with a Content-ID, `multipart/mixed` for attachments; In-Reply-To/References validated; `MessageIdChoice::Explicit` or `Generate { unique }` (the caller's random token on the identity's punycoded domain); no `X-Mailer`, `User-Agent` or library name anywhere; deterministic for an explicit Message-ID and date (boundaries hash from them). |
| `validate_recipients(to, cc, bcc, RecipientLimits) -> RecipientValidation`, `check_address`, `normalize_domain`, `clean_outgoing_name`, `parse_address_input(text) -> (Vec<EmailAddress>, usize)` | CR/LF/NUL anywhere is `HeaderInjection`; other controls, invalid or overlong addresses, non-ASCII local parts (no SMTPUTF8), dotless domains and address literals rejected; 300 recipients in total, 500 per field; case-insensitive de-duplication (To over Cc over Bcc); a warning when a display name contains a different address. Free-form input is parsed with `mail-parser`'s address-list grammar (`;` accepted as a separator).                                                                                                                                                                                                                                                                                                                |
| `build_reply_draft(&ReplySource, ReplyKind, &[ReplyIdentity], &ReplyOptions) -> ReplyDraft` (`ReplySource::from_parsed`, `reply_attachment_refs`, `choose_reply_identity`)                        | Reply-To honoured; replying to own sent mail targets its recipients; reply-all never includes an owner identity; `Re:`/`Fwd:` without stacking localized prefixes; identity from Delivered-To/X-Original-To/Envelope-To/To/Cc, else the default; forwards carry no thread headers and list non-inline attachments to carry over.                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `compose_warnings(&ComposeWarningInput, ComposeWarningOptions) -> Vec<ComposeWarning>`                                                                                                            | Non-blocking: `MissingAttachment` (multilingual keywords in the owner's own text, quotes ignored), `BlankSubject`, `ManyRecipients` (>= 25), `Oversize` (>= 20 MiB).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `reply_subject`, `forward_subject`, `base_subject`                                                                                                                                                | Subject prefix helpers.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `ComposeError` (`code()`, `field()`)                                                                                                                                                              | `field` names the rejected input (`subject`, `to[3]`, `references[1]` ...), never its value.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |

### `retry`

`next_retry_delay(attempt: u32, category: ErrorCategory, retry_after: Option<Duration>, rng: &mut dyn FnMut() -> f64) -> RetryDecision`
(`next_retry_delay_with` takes a `RetryPolicy`). `Retry { delay }`,
`Reconcile { delay }` (`invalid_cursor`, `conflict`, `not_found`; immediate on
the first failure without Retry-After) or `Stop { reason }` (`auth` ->
`NeedsReauth`, `permanent`, `unsupported`, `ambiguous`, `tls`, or
`AttemptsExhausted`). Equal-jitter exponential backoff `min(cap, base * 2^attempt)`;
a Retry-After is a lower bound clamped to `max_retry_after`. Defaults: base
1 s, cap 5 min, Retry-After clamp 1 h, 12 attempts. A broken RNG sample (NaN,
infinite, out of range) is clamped.

### Crate root

`QUOTE_ATTR`, `is_attribution_line`, `strip_quoted_text`, and `text`
(control/bidi/invisible character classes, truncation by characters, bytes
and grapheme clusters, HTML escaping).

## Limits and defaults

| Limit                                                             | Default                                                                                   | On exceed                                                                                                                                                |
| ----------------------------------------------------------------- | ----------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `MimeLimits::max_raw_bytes`                                       | 64 MiB                                                                                    | `MailParseError::TooLarge`                                                                                                                               |
| `max_nesting_depth` (containers below the root)                   | 32                                                                                        | `NestingTooDeep`                                                                                                                                         |
| `max_parts` (all parts, nested messages included)                 | 1,000                                                                                     | `TooManyParts`                                                                                                                                           |
| `max_header_bytes` (all parts)                                    | 1 MiB                                                                                     | `HeadersTooLarge`; also caps `raw_headers`                                                                                                               |
| `max_encoded_nesting` (base64/QP-encoded `message/rfc822` parsed) | 3                                                                                         | deeper ones stay opaque attachments                                                                                                                      |
| `max_attachments`                                                 | 250                                                                                       | dropped, `truncated.attachments`                                                                                                                         |
| `max_text_chars` / `max_html_chars`                               | 2,000,000 / 4,000,000                                                                     | cut, `truncated.text` / `.html`                                                                                                                          |
| `max_addresses_per_field`                                         | 1,000                                                                                     | dropped, `truncated.addresses`                                                                                                                           |
| `max_references`                                                  | 100 (parse), 50 (threading)                                                               | root + most recent kept                                                                                                                                  |
| `time_budget`                                                     | 15 s, checked between phases (also before deriving text from HTML)                        | `TimeBudgetExceeded`                                                                                                                                     |
| Subject                                                           | 2,000 characters                                                                          | cut                                                                                                                                                      |
| `SanitizeLimits::max_input_chars`                                 | 4,000,000                                                                                 | input cut, `truncated`                                                                                                                                   |
| `max_output_bytes`                                                | 8 MiB                                                                                     | rebuilt without embedded images (only if some were embedded), then the input's text, escaped (built without a parse); `truncated`, `degraded_to_text`    |
| `max_depth` (clamped 4-512)                                       | 128                                                                                       | deeper content flattened to text, `truncated`                                                                                                            |
| `max_elements`                                                    | 50,000                                                                                    | the rest dropped, `truncated`                                                                                                                            |
| `SanitizeLimits::time_budget`                                     | 5 s, checked before every parse and between stages                                        | empty `html`, `truncated` and `degraded_to_text`                                                                                                         |
| Attributes per tag, before any HTML parse                         | 256                                                                                       | later attributes dropped (each dropped run becomes one space); if the bound cannot be established for every interpretation, the input is escaped to text |
| Attribute bytes per tag, before any HTML parse                    | 3 MiB (fits a 2 MiB `data:` image)                                                        | attributes past the budget dropped                                                                                                                       |
| HTML parser nesting cap                                           | `max_depth + 8` (sanitizer), 256 (text extraction)                                        | deeper start tags dropped before tree building (text kept)                                                                                               |
| Elements created per HTML parse                                   | `2 x max_elements` (sanitizer), 200,000 (text extraction), 1,000,000 (canonical re-parse) | rest of the input ignored, `truncated`                                                                                                                   |
| Inline image / all inline images                                  | 2 MiB / 6 MiB                                                                             | image source dropped                                                                                                                                     |
| Attribute escape cost per document (`ammonia` stage)              | 64 MiB, cost of a value = (`&` + U+0080-U+00BF characters) x value bytes                  | the attribute is dropped before `ammonia` sees it, `truncated`                                                                                           |
| Reserved code points U+100026 and U+100080-U+1000BF (65)          | never kept in sanitized HTML (internal escape placeholders)                               | replaced by U+FFFD, however written (literal, character reference, MIME-decoded)                                                                         |
| Inline style                                                      | 4,096 characters, 64 declarations, 16 tokens per value                                    | attribute or declaration dropped                                                                                                                         |
| Link / remote image URL                                           | 4,096 bytes                                                                               | dropped / blocked                                                                                                                                        |
| Search query                                                      | 512 characters, 32 terms, 128 per term                                                    | ignored with a warning                                                                                                                                   |
| Outgoing message                                                  | 25 MiB, subject 998 characters, 100 attachments                                           | `ComposeError::TooLarge`                                                                                                                                 |

### Measured performance

Release build, Apple silicon development machine, `cargo test --release -p
offtray-mail --test perf -- --nocapture`:

| Input                                                                                 | Time                    |
| ------------------------------------------------------------------------------------- | ----------------------- |
| Sanitize 800,000 nested `<div>` (4 MB)                                                | 173 ms                  |
| Sanitize misnested formatting (4 MB)                                                  | 116 ms                  |
| Sanitize 90,000 styled siblings (5.5 MB, cut to 4 M characters)                       | 385 ms (worst sanitize) |
| Sanitize entity flood (5.3 MB)                                                        | 306 ms                  |
| Sanitize 200,000 nested tables (3 MB)                                                 | 130 ms                  |
| Sanitize 400,000 nested anchors (12 MB, cut to 4 M characters)                        | 187 ms                  |
| Slowest of the 167 corpus samples (`many anchors`)                                    | 15 ms                   |
| Parse a 34 MB message with a 24 MiB base64 attachment                                 | 3 ms                    |
| Parse a message whose 4 MB HTML body is 800,000 nested `<div>` (text derived from it) | 258 ms                  |
| Parse a 3.6 MB HTML body / 990 parts / 20,000 header fields                           | 97 ms / 0.3 ms / 0.6 ms |

These include the `ammonia` stage (one more parse and serialization of the
stage-2a output).

**Single-construct amplifiers** (`single_construct_amplifiers_finish_in_bounded_time`,
release only; each step must finish within 2 s). Each input is run through
`parse_message` (HTML-only message, text derived from the HTML), the
snippet, the reader sanitizer and the compose sanitizer. Before = the crate
as committed (one combined run per input), after = with the guard and the
parser bounds:

| Input (2-7 MB unless noted)                              | Before: parse / sanitize | After: parse / snippet / sanitize / compose |
| -------------------------------------------------------- | ------------------------ | ------------------------------------------- |
| 400,000 attributes on one tag (review F-04)              | 25.7 s / 28.3 s          | 5 ms / 0.1 ms / 4 ms / 4 ms                 |
| 400,000 attributes on an end tag; unterminated tag       | (same class)             | 5 ms / 2 ms / 5 ms / 4 ms                   |
| 300,000 attributes with quoted `>`                       | (same class)             | 6 ms / 0 / 5 ms / 6 ms                      |
| 400,000 attributes hidden in `<style>` (escaped to text) | (same class)             | 13 ms / 0.3 ms / 7 ms / 6 ms                |
| 256 attributes on each of 4,000 tags                     |                          | 90 ms / 0.1 ms / 104 ms / 98 ms             |
| 400,000 duplicate attributes                             | 10 ms / 10 ms            | 2 ms / 0 / 1 ms / 1 ms                      |
| one 4 MB attribute value                                 | 5 ms / 3 ms              | 22 ms / 5 ms / 22 ms / 21 ms                |
| one 3 MB attribute name                                  | 22 ms / 22 ms            | 37 ms / 0 / 36 ms / 35 ms                   |
| 300,000 declarations in one `style`                      | 2 ms / 2 ms              | 16 ms / 0 / 15 ms / 16 ms                   |
| 500,000 entities in one attribute                        | 58 ms / 58 ms            | 70 ms / 0 / 71 ms / 70 ms                   |
| 3.7 MB `srcset`; 3 MB `class`                            | 3 ms / 25 ms             | 21 ms / 5 ms / 38 ms / 19 ms                |
| adoption agency `<b>x<p>y</b>`                           | 192 ms / 185 ms          | 108 ms / 1 ms / 113 ms / 110 ms             |
| nested `<a><b><a>`                                       | 123 ms / 82 ms           | 147 ms / 37 ms / 106 ms / 107 ms            |
| 400,000 unclosed `<a>`                                   | 61 ms / 153 ms           | 84 ms / 0.3 ms / 205 ms / 202 ms            |
| 800,000 unclosed `<b>`                                   | 244 ms / 179 ms          | 266 ms / 0.3 ms / 175 ms / 170 ms           |
| 400,000 unclosed `<table>` (foster parenting)            | **69.4 s / 41.2 s**      | 101 ms / 1 ms / 119 ms / 76 ms              |
| 150,000 distinct `<b>` reconstructed                     | 117 ms / 86 ms           | 137 ms / 0.3 ms / 108 ms / 107 ms           |
| 120 formatting elements reconstructed 450,000 times      |                          | 82 ms / 0.1 ms / 104 ms / 99 ms             |
| 700,000 table cells                                      | 185 ms / 185 ms          | 96 ms / 0.2 ms / 110 ms / 71 ms             |
| 3,000 `<body>` tags with 250 attributes each             | **9.2 s / 14.6 s**       | 87 ms / 21 ms / 84 ms / 86 ms               |
| formatting elements with 250 varying attributes (16 MB)  | 428 ms / 158 ms          | 427 ms (worst parse) / 0 / 175 ms / 176 ms  |
| formatting-element churn                                 | 210 ms / 135 ms          | 226 ms / 65 ms / 155 ms / 155 ms            |

The review's reproduction at 100,000 / 200,000 / 400,000 attributes
(`the_attribute_flood_of_finding_f04_is_bounded`, run in every build) now
takes 1.3 / 2.6 / 5.1 ms for parse + snippet and 1.0 / 2.1 / 4.3 ms to
sanitize (before: 1.5 s / 6.2 s / 25.7 s and 1.5 s / 6.2 s / 27.4 s).

Without the parser nesting cap, html5ever's scope checks make deep nesting
quadratic: 40,000 nested `<div>` took 1.5 s and 80,000 took 6.3 s.

**Text-heavy amplifiers** (security review F-10;
`text_heavy_amplifiers_finish_in_bounded_time`, release only, 2 s per step).
html5ever's serializer (`write_escaped`) searches the rest of a text node for
the next `<`/`>` (and `"` in attributes), then searches that span for `&` or
byte 0xC2 and, at each hit, starts both searches again from there. Every `&`,
U+00A0 and every other U+0080-U+00BF character (all start with 0xC2) re-scans
up to the next `<`/`>`, so a text node full of them is quadratic. `ammonia`
serializes with the same code. Before, measured by the review on the crate
as committed: 3.9 million `&` 211.7 s to sanitize, a message of 1.5 million
U+00A0 63 s; `&` 0.5 M / 1 M / 2 M took 6.8 / 13.5 / 53.8 s and U+00A0 12.3 /
34.0 / 112.3 s. Reproduced here (release, 250,000 characters, serializer
only): `&` 2.6 s, U+00A0 5.1 s, U+00A9 5.0 s, `x` 0.4 ms; at 500,000 each run
exceeded the 5 s budget, which could not interrupt a serialization. After
(each input through `parse_message`, the snippet, the reader and compose
sanitizers and `quote_for_reply`):

| Input (2-6 MB)                                | Before (sanitize)  | After: parse / snippet / sanitize / compose / quote |
| --------------------------------------------- | ------------------ | --------------------------------------------------- |
| 3.9 million `&` (review F-10)                 | **211.7 s**        | 150 ms / 0.3 ms / 300 ms / 299 ms / 763 ms          |
| 1.5 million U+00A0 in a message (review F-10) | **63 s**           | 11 ms / 6 ms / 17 ms / 17 ms / 17 ms                |
| 800,000 `&nbsp;`                              | quadratic, > 5 s   | 114 ms / 1 ms / 221 ms / 223 ms / 662 ms            |
| 1.5 million `< `                              | linear             | 163 ms / 0.2 ms / 596 ms / 600 ms / 1.31 s (worst)  |
| 3 million `>`                                 | linear             | 12 ms / 0 / 21 ms / 20 ms / 743 ms                  |
| 3 million `"`                                 | linear             | 12 ms / 0.3 ms / 18 ms / 19 ms / 53 ms              |
| mixed entities (3.8 MB)                       | quadratic          | 116 ms / 0.5 ms / 222 ms / 222 ms / 598 ms          |
| 1.5 million U+0080-U+00BF                     | quadratic, > 5 s   | 7 ms / 0.4 ms / 23 ms / 22 ms / 79 ms               |
| one 4 MB text node, `a&` alternating          | quadratic, > 5 s   | 215 ms / 0.3 ms / 431 ms / 459 ms / 987 ms          |
| 800,000 tiny text nodes `&<br>`               | linear             | 117 ms / 1 ms / 126 ms / 124 ms / 228 ms            |
| 4,000 `alt` of 1,024 `&`                      | quadratic per node | 94 ms / 23 ms / 124 ms / 123 ms / 147 ms            |
| 3,000 `title` of 1,024 U+00A0                 | quadratic per node | 36 ms / 0.1 ms / 64 ms / 38 ms / 78 ms              |
| 1,000 links with 2,000 `&` in the query       | quadratic per node | 162 ms / 0 / 192 ms / 184 ms / 213 ms               |
| 20,000 styles with `&` in font names          | quadratic per node | 59 ms / 1 ms / 403 ms / 375 ms / 1.23 s             |
| plain text: 3.9 million `&`                   | quadratic, > 5 s   | 1 ms / 0.3 ms / 307 ms / 310 ms / 147 ms            |
| plain text: 1.5 million U+00A0                | quadratic, > 5 s   | 3 ms / 1 ms / 17 ms / 16 ms / 88 ms                 |
| plain text: 1.5 million U+0080-U+00BF         | quadratic, > 5 s   | 1 ms / 0.3 ms / 24 ms / 23 ms / 10 ms               |
| plain text: 2 million `<>` lines              | linear             | 1 ms / 1 ms / 286 ms / 284 ms / 132 ms              |

(Plain-text rows: a `text/plain` message; the snippet and `quote_for_reply`
use its text, and both sanitizers get the raw body as HTML.) "> 5 s": at
that size the review's or this reproduction's measurements are already
above the 5 s budget, which could not stop a running serialization. The review's two cases also
run in every build (`the_serializer_cases_of_finding_f10_are_bounded`): 306
ms and 25 ms in release. Where the escaped output exceeds the 8 MiB cap
(3.9 M `&` is 19.5 MB as `&amp;`), the result is the escaped text cut to the
cap; 1.5 M U+00A0 is 9 MB as `&nbsp;`, so its text fallback (white space
only) is empty, while 1 M U+00A0 (6 MB) passes the full pipeline unchanged in
173 ms.

How it is fixed (`src/html.rs`, `src/sanitize/pipeline.rs`):

- **Own serializer.** Every serialization in the crate (stage 2a, the
  canonical fixed-point loop, the compose sanitizer and `quote_for_reply`,
  which run through the same stages) uses a linear, iterative serializer that is byte-for-byte the
  HTML fragment serialization algorithm as html5ever implements it (same
  escapes, void and raw-text elements, attribute namespace prefixes,
  comments, doctypes, processing instructions). A unit test compares it with
  html5ever on every corpus sample, every hostile message and edge strings.
- **`ammonia`'s own serialization** cannot be replaced (its DOM accessor is
  behind `cfg(ammonia_unstable)`), so its input contains nothing it escapes
  slowly: in text nodes, `&` and U+0080-U+00BF are written as placeholders
  (U+100000 + the code point, plane-16 private use) that are restored to
  `&amp;`, `&nbsp;` or the character after ammonia. A sender cannot drive
  this: the reserved code points become U+FFFD in every text node and
  attribute value of the parsed tree (`neutralize_tree`, right after the
  stage-1 parse, before any validator or serializer reads it), so they are
  caught however they were written: literally, as decimal or hex character
  references (`&#x100026;`; no named reference maps there), or decoded from
  quoted-printable, base64, a charset or an RFC 2047 header by
  `parse_message`. The raw input is cleaned the same way, and the
  placeholder serializer also writes U+FFFD for any reserved code point it
  meets, so the only placeholders restored are the ones it wrote itself
  (review note I-11; `tests/sanitize_standins.rs`). Attribute values are serialized by ammonia as is; their
  cost is bounded per document by the attribute escape budget above (the
  corpus uses a tiny fraction of it), which bounds that work to about 64 M
  byte comparisons.
- **The budget is real by construction.** Every step between two deadline
  checks is now linear in its input (parses: guard and parser bounds;
  serializations: above; text fallback: one pass without a parse), and the
  output size is checked right after stage 2a, so an over-sized result goes
  straight to the text fallback instead of through ammonia, the fixed-point
  loop and a second run (the second run, without embedded images, happens
  only when images were embedded).

**Guarantee.** Every input within the size limits finishes `parse_message`,
each sanitizer call and `quote_for_reply` in bounded time: each html5ever
parse is linear in its input thanks to the guard and the parser bounds below,
every serialization is linear (own serializer; placeholders and the attribute
escape budget for ammonia's), and the time budgets are checked before every
parse and between stages. The tests above assert it for each known
amplifier.

## Crate choices

All verified on crates.io (license, release cadence, downloads, RustSec) and
read at the installed versions. `cargo deny check` passes with the workspace
`deny.toml`, which has crate-scoped MPL-2.0 exceptions for the two crates
`ammonia` pulls in: `cssparser` 0.38 and `dtoa-short` 0.3 (lead decision;
`cssparser-macros` is not in the graph).

| Crate                                           | Version                                     | License                                                     | Use and reason                                                                                                                                                                                                       |
| ----------------------------------------------- | ------------------------------------------- | ----------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `mail-parser` (Stalwart)                        | 1.0 (`full_encoding`)                       | Apache-2.0 OR MIT                                           | MIME parsing: iterative builder with depth and part limits, lazy decoding, RFC 2047/2231, 41 charsets (multi-byte through `encoding_rs`), fuzzed and Miri-tested; also the address-list grammar for free-form input. |
| `mail-builder` (Stalwart)                       | 2.0 (no default features: no `gethostname`) | Apache-2.0 OR MIT                                           | MIME construction: RFC 2047 headers, RFC 2231 parameters, explicit boundaries, no client header. Chosen over `lettre`'s builder because it is pure (no transport stack) and lets every boundary be set.              |
| `ammonia`                                       | 4.2.5                                       | MIT OR Apache-2.0 (deps: `cssparser`, `dtoa-short` MPL-2.0) | The widely reviewed allowlist sanitizer, run as stage 2b (below). 4.2.5 carries the RUSTSEC-2026-0533 fix; no advisory flags it. Uses the same html5ever 0.40.                                                       |
| `html5ever` + `markup5ever_rcdom` (Servo)       | 0.40                                        | MIT OR Apache-2.0                                           | WHATWG HTML tokenizer, tree builder and serializer (current: supports customizable `<select>`); the reference DOM for the sanitizer passes and the test oracle.                                                      |
| `raffia`                                        | 0.13                                        | MIT                                                         | CSS parser with a typed value AST (tested against WPT); inline style values are checked on it and re-serialized from it.                                                                                             |
| `jiff` + `jiff-tzdb`                            | 1.0 (`std`, `tzdb-bundle-always`)           | Unlicense OR MIT                                            | IANA time zones, DST disambiguation, bundled database.                                                                                                                                                               |
| `url` / `idna`                                  | 2.5 / 1.1                                   | MIT OR Apache-2.0                                           | WHATWG URL parsing and normalization of links; IDNA/punycode for identity and recipient domains.                                                                                                                     |
| `unicode-normalization`, `unicode-segmentation` | 0.1 / 1.13                                  | (MIT OR Apache-2.0) AND Unicode-3.0 / MIT OR Apache-2.0     | NFC for filenames and search values; grapheme-cluster snippet caps.                                                                                                                                                  |
| `regex`                                         | 1.13                                        | MIT OR Apache-2.0                                           | Attribution lines, subject prefixes, attachment hints, attribute grammars; linear time, compiled once (`LazyLock`).                                                                                                  |
| `base64`, `percent-encoding`, `thiserror`       | 0.22 / 2.3 / 2.0                            | MIT OR Apache-2.0                                           | `data:` URIs, native thread keys, errors.                                                                                                                                                                            |

Dev-only: `serde_json` (fixtures), `proptest`.

**Not used, and why.** `lightningcss` (MPL-2.0, large) for inline styles:
`raffia` gives a typed value AST without it. `ammonia`'s own
`filter_style_properties` is not enabled: it keeps `url()` for allowed schemes
and cannot express the negative-value, keyword and function rules, so styles
go through this crate's filter (inside ammonia's `attribute_filter`).
`lettre`: see `mail-builder`.

## Sanitizer design and rationale

Defence in depth inside the sanitizer (the reader frame's sandbox and CSP are
separate, independent layers):

0. **Bound the parse** (every HTML parse in this crate, the ammonia stage's
   and the re-parses included, goes through `src/html.rs`):
   - **Attribute guard** (`src/html/guard.rs`). html5ever checks each new
     attribute against all earlier attributes of the tag, so one tag with
     400,000 attributes cost 26 s (security review F-04). A linear pre-scan
     starts the tokenizer's tag automaton at every `<`, whatever context the
     parser will be in there (text, raw text, comment, quoted value, CDATA),
     merges runs that reach the same state at the same byte and so computes
     an upper bound of the attributes of every tag in every interpretation.
     Almost every input passes unchanged (every fixture and corpus sample
     does; a test checks it). Otherwise a tokenizer-shaped filter (quotes,
     comments, bogus comments, raw-text and RCDATA elements, unterminated
     tags) drops the attributes after the 256th of each tag and those past
     3 MiB of attributes; a dropped run becomes a single space, so no kept
     bytes are joined into new syntax and tag boundaries do not move. The
     result is checked again; if the bound still does not hold in some
     interpretation (the filter's idea of the context was wrong, e.g. foreign
     content or script-data escapes), the whole input is escaped to plain
     text.
   - **Tree-building bounds** (a `TokenSink` and a `TreeSink` wrapped around
     html5ever's tree builder and rcdom): the nesting cap (below); an element
     cap after which the rest of the input is ignored (reconstruction of
     active formatting elements can create many elements per text token);
     insertion before a sibling and removal search the parent's children from
     the end (rcdom searches from the start, which made foster parenting
     quadratic: 400,000 unclosed `<table>` took 69 s); attributes of repeated
     `<html>`/`<body>` tags are not merged (quadratic in rcdom: 9-15 s for
     3,000 such tags; the sanitizer never reads them).
   - **Linear serialization** (security review F-10): own serializer,
     escape placeholders around ammonia and an attribute escape budget
     (see "Text-heavy amplifiers").
   - **Time budget** (`SanitizeLimits::time_budget`, 5 s), checked before
     every parse and between stages; every step between two checks is
     linear. The MIME `time_budget` is also checked before text is derived
     from HTML.
1. **Parse like the browser.** html5ever parses the input as the content of
   `<body>` in a document with an empty head, with scripting disabled (the
   reader frame runs no scripts), exactly as the frame will. Start tags that
   would nest deeper than `max_depth + 8` are dropped before tree building
   (their text stays): html5ever, like every spec parser, scans the stack of
   open elements for scope checks, so without a cap hostile nesting is
   quadratic. Comments, doctypes, processing instructions, foreign content
   (SVG, MathML) and dangerous elements (`script`, `style`, `template`,
   frames, `object`/`embed`/`applet`, media, form controls, `meta`/`link`/
   `base`, `noscript`/`noembed`/`noframes`/`xmp`/`plaintext`/`listing`/
   `title`, `select`, `dialog`, `portal`, `selectedcontent` ...) are removed
   **with their contents**, so namespace-confusion and raw-text-breakout
   payloads never reach the allowlist. Nesting beyond `max_depth` is flattened
   to its visible text, the element count is capped, quoted history is
   marked.
2. **Allowlist, twice, by independent implementations.**
   (a) This crate's walk over the tree: other unknown elements are unwrapped
   (text kept); every attribute is checked against the profile and its value
   validated (enumerations, numeric lengths, colours, fonts, `lang`, styles,
   links, image sources: `cid:` resolution, `data:` validation, remote-image
   counting and marking). `id`, `class`, `name`, `data-*`, `srcset`,
   `background`, `ping`, `target`, event handlers and everything else are
   dropped. The tree is serialized with this crate's linear serializer
   (identical output to html5ever's, see "Text-heavy amplifiers").
   (b) `ammonia` 4.2.5 cleans that string with the same allowlist
   (`src/sanitize/allowlist.rs`): the same tags (others unwrapped),
   `DROP_SUBTREE` as `clean_content_tags`, the same generic and per-tag
   attributes, no attribute prefixes or classes, no `id` prefixing, comments
   stripped, URL schemes `http`/`https`/`mailto` (plus `data`, see below),
   relative URLs denied, `link_rel` = `noopener noreferrer nofollow`. Its
   `attribute_filter` re-runs this crate's validators on every attribute it
   keeps (the same fixed-point checks as stage 4), so either layer alone is
   enough to drop a value the policy refuses. The three builders (reader
   with remote images blocked, reader with remote images allowed, compose)
   are built once. `sanitize_compose_html` runs through the same stages with
   the compose builder.
3. **Canonicalize.** The result is re-parsed exactly as the reader frame
   will and re-serialized until it is a fixed point, so the string that was
   checked is the tree the browser builds (closes parser-differential / mXSS
   gaps). This re-parse uses a nesting cap (2,048) far above anything stage 2
   can emit, so it is the specification's parse.
4. **Verify.** An independent walk of the final tree re-checks elements,
   attributes, URLs and styles; every attribute value must be a fixed point
   of its validator. Any violation replaces the output with escaped plain
   text (`degraded_to_text`). The fixture corpus, the extra vectors and the
   fuzz runs never trigger it.

**Links** keep only `http:`, `https:` and `mailto:` after WHATWG URL parsing
and normalization; values with control characters or line/paragraph
separators are rejected (entity, tab and newline obfuscations are decoded by
the HTML parser first and then fail the scheme check). Relative and
protocol-relative URLs are rejected: in an `srcdoc` frame they would resolve
against the application's origin. Credentials stay visible in the normalized
href. `target` is dropped and `rel="noopener noreferrer nofollow"` is set.

**Images.** `cid:` becomes a `data:` URI only for a supplied inline part whose
declared type is PNG/JPEG/GIF/WebP **and** whose magic bytes match, within
the size caps. A sender-supplied `data:` image is kept under the same
validation and re-encoded canonically (what keeps the output idempotent; it
carries no network request). Unknown CIDs are dropped, never fetched. Remote
sources (`http:`, `https:`, `//`) are removed, counted in
`blocked_remote_images` and marked `data-offtray-blocked="remote"`; with
`allow_remote_images` only credential-free `https:` survives (`http:` is
still blocked and counted). `width`, `height`, `alt` are kept so layout
holds. The frame's CSP therefore needs `img-src data:` (plus `https:` only
for a message whose remote images the owner chose to load).

**CSS.** `<style>` blocks and stylesheets are dropped entirely; only inline
`style` attributes survive, through a property allowlist with values checked
on the `raffia` AST and regenerated from it (comments, escapes and unparsed
tokens never reach the output; a declaration the parser rejects is dropped
without taking the others with it). The whole attribute is rejected if it
contains a backslash, `<`, `>`, `{`, `}`, `@`, a comment, `url(`
(whitespace and case insensitive), `expression(`, `javascript:`, `image-set`
or `-moz-binding`, or nests parentheses deeper than 2. Allowed values are
identifiers, numbers, lengths in known units, percentages, hex colours,
`rgb/rgba/hsl/hsla()`, and quoted strings only in `font-family`/`font`.
Positioning is removed completely (`position`, `top/left/right/bottom`,
`inset`, `z-index`, `transform`, `filter`, `clip*`, `mask`, `content`,
`opacity`, `visibility`, `cursor`, `pointer-events`, animations, transitions
and custom properties are not on the allowlist), **negative values are
rejected everywhere**, and keyword properties (`display`, `overflow`,
`float`, ...) accept only listed keywords. `calc()`, `var()`, `attr()` and
every other function except the colour functions are rejected.

**Hidden content** (`display:none`, `max-height:0;overflow:hidden`,
`font-size:0`) is kept: newsletters rely on it for preheaders, and deceptive
hiding cannot be told from legitimate hiding. It cannot overlay or escape the
frame.

**Quoted history** (`blockquote`, `gmail_quote`, `yahoo_quoted`,
`protonmail_quote`, `moz-cite-prefix`, Outlook `divRplyFwdMsg`/`appendonsend`
and every following sibling, an "On ... wrote:" attribution line in several
languages followed by a quote) is marked `data-offtray-quote="1"`.

**Private markers.** `data-offtray-quote` and `data-offtray-blocked` drive the
reader UI (collapsed quoted history, blocked-image placeholders). Every
`data-offtray-*` attribute in the input is removed in stage 1, before quoted
history is detected, so only the pipeline sets them: a sender can neither
fold its own text away behind "show quoted text" nor show fake "image
blocked" placeholders (review note I-1). Quote detection and
`html_to_text`'s `skip_quotes` never read the marker on input. Because input
markers are not trusted, sanitizing the output again drops the markers that
cannot be derived from the output alone (client classes and ids are gone, a
blocked image has no source left); the result is otherwise identical and a
fixed point.

### Where `ammonia` needed help

Each requirement ammonia cannot express is handled around it:

- **Per-tag URL schemes.** ammonia's `url_schemes` apply to every URL
  attribute, so allowing `data:` images means allowing the `data` scheme
  everywhere. The `attribute_filter` refuses `data:` except a canonical
  PNG/JPEG/GIF/WebP `data:` URI on `img src` (and only in the reader profile),
  and refuses every `href` that `sanitize_link_href` does not accept as is.
- **`cid:` images, remote-image counting and `data-offtray-blocked`.** Not
  expressible in ammonia (it cannot resolve parts, count, or add an attribute
  conditionally); done in stage 2a before ammonia runs.
- **`https:` images only when the owner allows remote images.** ammonia has
  one scheme set; the filter decides per call, which is why there are
  separate builders for the two modes.
- **Inline CSS.** ammonia's style filter is not used (see "Crate choices");
  `style` is an allowed attribute whose value goes through this crate's CSS
  filter in `attribute_filter`.
- **Parse context.** ammonia parses as a fragment in a `div` context with
  scripting enabled; the reader frame parses as `<body>` content with
  scripting disabled. Stage 3 re-parses the way the frame does until the
  string is a fixed point, and stage 4 verifies that tree, so a context
  difference cannot reach the output unchecked. No such difference showed
  up in the corpus, the extra vectors or the fuzz runs.
- **No nesting cap in ammonia's parser.** It only ever sees stage-2a output,
  whose depth is already bounded by `max_depth`, so its parse stays linear.
- **Configuration asserts.** ammonia `assert!`s that `rel` is not an allowed
  attribute when `link_rel` is set and that no `clean_content_tags` entry is
  an allowed tag; the builders satisfy both (`rel` is never in the attribute
  tables; `clean_content_tags` is `DROP_SUBTREE` minus the allowed tags), and
  they are built in `LazyLock`s exercised by every test.
- **Idempotence.** No ammonia rewrite broke it (it writes `rel` after `href`,
  as stage 2a does); stage 3's fixed point would absorb one anyway.

### Tests

- `tests/sanitize_corpus.rs`: all 167 `sanitizerCorpus` samples and the 18
  hostile messages (HTML and full MIME): the output is re-parsed with
  html5ever by an independent oracle (`tests/common`) that asserts the
  `sanitizerInvariants` checklist loaded from the fixture (with this crate's
  marker names), parse stability, idempotence, `keepsText`/`dropsText`,
  `blockedRemote`, and that no `urls`/`sentinels` entry sits in a loadable
  position; in blocked mode, remote-allowed mode and the compose profile.
- `tests/sanitize.rs`: links, images, CSS, quotes, limits, compose profile,
  quoting, and 47 extra vectors the corpus lacks (current mXSS shapes
  including the 2025-2026 ammonia advisories, `<selectedcontent>`, CSS
  `URL(`, `ping`, `<base>`, duplicate attributes, sender-supplied markers,
  entity/tab/NUL scheme obfuscation, frameset ...).
- `tests/sanitize_fuzz.rs`: 3,000 seeded mutations of the corpus and hostile
  messages (oracle, parse stability, idempotence, compose profile, 5 s bound
  per input) and generated 400 kB tag soup.
- `tests/sanitize_standins.rs`: the 65 reserved code points as literals and
  as decimal and hex references (with and without leading zeros), in text,
  `pre`, table cells, `alt`, `title` (quoted and unquoted), `href` (query
  and path), `face` and `style`, through the reader (both image modes),
  compose and reply/forward quote paths, and decoded from quoted-printable,
  base64 and RFC 2047: each output is identical to that of a literal U+FFFD
  and contains no reserved code point, no stray `&amp;`/`&nbsp;` and no
  U+0080-U+00BF. A proptest (256 cases) checks the same equivalence for
  arbitrary tag soup mixing them with `&`, entities, U+00A0 and quotes.
- `tests/perf.rs`: the timings above.
- `src/sanitize/allowlist.rs` (unit test): the ammonia stage on its own
  (tags, `id`/`class`, comments, `rel`, relative and `data:` hrefs, remote
  images per mode, styles, SVG, the compose profile).

## Differences from the legacy implementation

- **Two allowlist layers.** Stage 2 is this crate's own walk over html5ever's
  DOM followed by `ammonia` with the same allowlist (legacy: `sanitize-html`
  on a re-serialized string, with value validation in its transform).
  Stages 1, 3 and 4 match the legacy design.
- **Parse bounds** (new): the attribute guard, the nesting and element caps,
  the end-first sibling search and the sanitizer time budget. Legacy relied
  on parse5 and accepted these quadratic costs.
- Marker attributes are `data-offtray-quote` and `data-offtray-blocked`
  (legacy `data-shm-*`).
- CSS is checked on `raffia`'s AST (legacy `css-tree`); a declaration the
  parser rejects no longer drops the whole attribute; `{`, `}`, `<`, `>` and
  comments reject the attribute; hex colours are lower-cased.
- MIME uses `mail-parser` (legacy `postal-mime`): limits map to typed errors
  as before, but the part and depth counts follow `mail-parser`'s definitions;
  `max_forwarded_addresses` and the `maxRfc822Depth` knob are replaced by
  `max_encoded_nesting` (non-encoded nested messages count towards the depth
  limit). `part_ref` is `p<part id>` (legacy: position in the attachment
  list). Text bodies are returned with LF line endings. Parsing is
  synchronous.
- Attachments are every non-container part of the root message that is not
  its text/HTML body (inline images included, nested messages as opaque
  `message/rfc822` attachments with their raw bytes).
- `build_mime_message` takes the random part of a generated Message-ID from
  the caller (`MessageIdChoice::Generate`) instead of drawing it; dates are
  written in UTC; boundaries are `=_<hash>` (no library or product name).
- Threading's lookup is a synchronous trait with an associated error type
  (storage work happens behind the engine's blocking boundary).
- Retry takes `Duration`s and a `u32` attempt (no negative/fractional
  attempts to clamp); time APIs take contract `Instant`s, so "invalid wake
  time" cannot occur.
- `quote_for_reply` formats the attribution date in English only
  (`Jan 6, 2026, 10:30 AM`); legacy accepted an ICU locale.
- The search parser takes the timezone as a required argument (an unknown
  name still falls back to UTC with a warning).

## Known limitations

- `mail-parser` has no cancellation hook and html5ever none either: the time
  budgets are checked between phases and before every parse, and the work
  inside a parse is bounded by the size limits, the attribute guard and the
  parser caps (measured above), not by the clock; every serialization is
  linear (own serializer, placeholders and the attribute escape budget
  around ammonia's). A hard wall-clock stop needs the caller to run parsing
  on a worker it can abandon.
- When the attribute guard cannot establish its bound (attribute floods
  hidden in a context the filter reads differently from some parser
  interpretation), the whole message HTML is shown as escaped text. No
  fixture or corpus sample triggers this.
- A message whose escaped HTML exceeds `max_output_bytes` (e.g. millions of
  `&` or U+00A0) is shown as its escaped text cut to the cap; text that is
  only white space then yields an empty body.
- Attribute values over the per-document escape budget (64 MiB of
  (`&` + U+0080-U+00BF count) x length) are dropped; no fixture comes close.
- The 65 reserved code points (U+100026, U+100080-U+1000BF, plane-16
  private use) are shown as U+FFFD in sanitized HTML, whether written
  literally, as character references or MIME-encoded. Plain-text outputs
  (snippets, `QuotedContent::text`, the text part) keep them as they are:
  no stand-in mechanism runs there.
- `format=flowed` text is not unwrapped (`mail-parser` does not implement RFC
  3676 and this crate does not hand-roll it).
- A `multipart/*` part without a boundary is reported as an opaque
  attachment of that type.
- Deceptive CSS hiding is not detected.
- Bidi controls inside body text are left as text (filenames, display names
  and subjects are cleaned).
- Non-ASCII local parts (SMTPUTF8) are rejected when composing.
- The public `time` helpers expose `jiff` types (`TimeZone`, `civil::Date`).

## Requested changes

- **Contracts**: none required. `SanitizedHtml` maps onto `MessageBody`
  (`html`, `blocked_remote_images`, `truncated`); `degraded_to_text` and
  `has_quoted_history` have no contract field yet, should the UI want them.
