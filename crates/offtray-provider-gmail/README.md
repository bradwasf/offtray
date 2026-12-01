# offtray-provider-gmail

Gmail API provider adapter for Offtray: `ProviderAdapter` (`kind` `gmail`,
labels model, native threads, history-based pull sync, server drafts,
`messages.send`), `GmailProviderFactory` with one Gmail / Google Workspace
preset, and a bring-your-own-client OAuth flow (`GmailOAuthFlow`, PKCE,
loopback or HTTPS redirect). Among workspace crates it depends only on
`offtray-contracts` and `offtray-tls`.

Status: **fixture-tested.** Every code path runs against the in-process fake
in `offtray-testkit-gmail` (plain HTTP and HTTPS with a run-time CA), and the
adapter passes the shared conformance suite. **Nothing here has been tested
against Google.** Behaviour the fake models from documentation (not from
observation) is listed under "Known limitations".

## Public API

```rust
pub struct GmailProviderFactory;                  // ProviderFactory
impl GmailProviderFactory {
    pub fn new() -> Self;                         // Google endpoints, default runtime
    pub fn with_runtime(runtime: RuntimeOptions) -> Self;
    pub fn with_runtime_and_clock(runtime, clock: Arc<dyn Clock>) -> Self;
    pub fn build_adapter(&self, ctx: &AdapterContext) -> Result<GmailAdapter, ProviderError>;
    pub async fn revoke(&self, credentials: &SecretJson, cancel) -> Result<(), ProviderError>;
}
pub struct GmailAdapter;                          // ProviderAdapter (+ `revoke`)
pub struct GmailOAuthFlow;                        // ProviderOAuthFlow (factory.oauth())
pub fn gmail_capabilities() -> ProviderCapabilities;
pub fn gmail_preset() -> ProviderPreset;          // id "gmail"
pub fn check_redirect_uri(uri) -> Result<RedirectKind, ProviderError>; // Loopback | Https
pub fn pkce_challenge(verifier: &str) -> String;  // BASE64URL(SHA-256(verifier))
pub struct GmailConfig { version, email_address, display_name }         // database, no secrets
pub struct GmailCredentials { version, client_id, client_secret, refresh_token,
                              access_token, access_token_expires_at, scopes } // secret store
pub struct GmailAuthorization { version, credentials, email_address }   // OAuth result
pub struct RuntimeOptions { timeouts, max_concurrency, quota, max_rate_limit_wait,
                            initial_page_size, refresh_margin, max_idle_connections } // code-level
pub mod endpoints { ACCOUNTS_HOST, OAUTH2_HOST, GMAIL_HOST, GoogleEndpoints }
pub const GMAIL_MODIFY_SCOPE, REQUESTED_SCOPES, FULL_MAIL_SCOPE;
```

Feature `test-endpoints` (enabled only by this crate's own tests, through a
self dev-dependency) adds `GoogleEndpoints::for_tests` / `plain_loopback` /
`tls_fake`, `TestOrigin` and `RuntimeOptions::with_endpoints`. Plain HTTP is
accepted only towards loopback addresses even then. Without the feature the
only endpoints are the constants `accounts.google.com`,
`oauth2.googleapis.com` and `gmail.googleapis.com` over HTTPS on port 443.

## Capabilities

| capability                            | value     | why                                                                     |
| ------------------------------------- | --------- | ----------------------------------------------------------------------- |
| `mailbox_model`                       | `labels`  | Gmail labels                                                            |
| `native_threads`                      | true      | `threadId` is the thread key                                            |
| `archive` / `trash` / `spam` / `star` | true      | label changes (see table below)                                         |
| `move`                                | true      | defined below                                                           |
| `copy`                                | false     | a labels provider has no folder copies; adding a label is `add_mailbox` |
| `server_drafts`                       | true      | `drafts.*`                                                              |
| `server_search`                       | false     | Gmail can search, but the adapter contract has no search call           |
| `push`                                | false     | no Pub/Sub; see `wait_for_changes`                                      |
| `automatic_sent_copy`                 | true      | Gmail applies `SENT` to messages sent with `messages.send` [labels]     |
| `create_mailbox`                      | false     | not part of the adapter contract                                        |
| `send_as`                             | true      | `settings.sendAs`, verified aliases only                                |
| `incremental_sync`                    | `history` | `history.list`                                                          |

## Scopes, and why

The consent URL requests exactly one scope,
`https://www.googleapis.com/auth/gmail.modify`:

- Google describes it as "Read, compose, and send emails from your Gmail
  account" and states it "does not allow immediate, permanent deletion of
  threads and messages, bypassing the trash" [scopes].
- Every method the adapter calls accepts it: `users.getProfile`,
  `labels.list`, `messages.list/get/modify/batchModify`, `history.list`,
  `settings.sendAs.list`, `drafts.create/update/delete/list` and
  `messages.send` each list `gmail.modify` among their authorization
  scopes [method pages]. `gmail.send` and `gmail.compose` therefore add
  nothing and are not requested.
- `https://mail.google.com/` (permanent deletion) is never requested, and
  the adapter has no code path to `messages.delete` or `batchDelete`
  (every mutation test checks the fake's request log for them).
- `gmail.modify` is a **restricted** scope [scopes]. Consequences are in
  the setup guide below.

`complete` refuses a grant whose `scope` lacks `gmail.modify` (the owner
unticked Gmail on the consent screen) and a grant without a refresh token,
revokes what it received, and says what to do. The account address comes
from `users.getProfile`, so no OpenID scopes are needed.

## Bring your own Google OAuth client

Offtray never operates an OAuth client or broker. Each owner creates one in
their own Google Cloud project. Steps follow Google's current console
(Google Auth platform) [create-credentials] [consent-screen] [quickstart]:

1. In the Google Cloud console, create or pick a project and **enable the
   Gmail API** (APIs & Services, Library, "Gmail API", Enable).
2. **Menu > Google Auth platform > Branding**: enter an app name (for
   example `Offtray (personal)`) and your support address.
3. **Audience** (who may authorize):
   - _Personal_ (if offered when you set the project up): only the Google
     account that created the app can authorize; Google documents that such
     apps need no verification, show no unverified-app screen and are not
     subject to the 7-day test-user expiry. The choice cannot be changed
     later [audience].
   - _Internal_ (Google Workspace): only users of your organization.
   - _External_ + **Testing**: add yourself (and anyone else, up to 100
     users) under **Test users**. Google shows a warning screen before
     consent, and **authorizations by test users expire 7 days after
     consent** (the refresh token stops working) [audience] [oauth2].
4. **Data Access**: you may add `.../auth/gmail.modify` here; Offtray
   requests it in the consent URL either way.
5. **Clients > Create Client**:
   - Same machine as the server (desktop host mode, or a browser on the
     server's machine): **Application type: Desktop app**. No redirect URI
     is registered for desktop clients; Offtray uses the loopback form
     `http://127.0.0.1:<port>/<path>` that the server reports (the
     `redirectUri` of `POST /oauth/start`) [native-app].
   - Completing sign-in from another device against your registered HTTPS
     origin: **Application type: Web application**, and add the exact URI
     the server reports, for example
     `https://<your-registered-origin>/api/v1/oauth/callback`, under
     **Authorized redirect URIs** (scheme, case and trailing slash must
     match exactly; IP addresses other than loopback are not allowed)
     [web-server].
6. Copy the **client ID** and, if shown, the **client secret** into
   Offtray's "Add Gmail account" form. A Desktop app's secret is not
   confidential by Google's own definition ("Desktop apps are public clients
   and cannot keep secrets confidential") [native-app]; Offtray still keeps
   it in the secret store only.
7. Click the sign-in link. Expect the "Google hasn't verified this app"
   warning for External apps that are not verified; continue only because
   the app is your own. Allow Gmail access on the consent screen.

Redirect URIs the adapter accepts (anything else is refused before any
request): `http://127.0.0.1:<port>/...` and `http://[::1]:<port>/...` with
an explicit port, or `https://<dns-name>/...` without user info, fragment or
dot segments. `localhost`, custom URI schemes and the retired
out-of-band flow are refused (Google no longer supports custom schemes or
OOB for these clients, and recommends the loopback IP) [native-app].

### Token troubleshooting

| symptom (category, diagnostic)                                            | likely cause                                                                                                                                                            |
| ------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `auth`, `oauth:400:invalid_grant` about a week after sign-in              | External app in Testing: test-user authorizations expire after 7 days. Sign in again, or move to Personal / In production [audience]                                    |
| `auth`, `oauth:400:invalid_grant` at any time                             | access removed in your Google Account, password-related revocation, or more than 100 refresh tokens for this account and client (Google drops the oldest) [oauth2]      |
| `auth`, `oauth:...:invalid_grant:invalid_rapt`                            | Workspace session control requires re-authentication [oauth2]                                                                                                           |
| `permanent`, `oauth:400:admin_policy_enforced` or `http:403:domainPolicy` | a Workspace administrator restricted Gmail for untrusted apps; the admin can mark your OAuth client ID as Trusted [workspace-admin] [errors]                            |
| `auth`, `oauth:401:invalid_client`                                        | wrong client ID or secret, or the client was deleted                                                                                                                    |
| `permanent`, `http:403:accessNotConfigured`                               | the Gmail API is not enabled in the client's project                                                                                                                    |
| `permanent`, `oauth:no-refresh-token`                                     | Google returned no refresh token (a web client re-consented without a new grant): remove the app under Google Account > Security > Third-party apps, then sign in again |
| `permanent`, `oauth:scope-missing`                                        | the Gmail checkbox was left unticked on the consent screen                                                                                                              |

After `invalid_grant` the adapter latches: further calls fail `auth`
without any request until the account is re-authorized.

### Personal use vs. distributing an app

For an app only you (or people you personally know, as test users) use,
Google documents that verification is not required while the app is in
Testing, for Internal apps and for Personal-mode apps [verification]
[audience], and its restricted-scope guidance lists personal use and
development or testing among the exceptions [restricted]. An app offered to
the public with a restricted scope such as `gmail.modify` needs Google's
OAuth verification, and apps that store or transmit restricted-scope data
on servers must also pass a security assessment (CASA), renewed at least
every 12 months; unverified apps are limited to 100 users over the project's
lifetime [restricted] [audience]. This README summarizes Google's pages; it
is not legal advice, and Google's policies (not this text) decide what
applies to a given project.

## Behaviour

### OAuth (`ProviderOAuthFlow`)

- `begin`: validates client id (8-256 of `[A-Za-z0-9._-]`), optional
  secret, redirect URI (above). Generates a 256-bit `state` and a 256-bit
  PKCE verifier from AWS-LC's RNG (43 base64url characters each, within
  RFC 7636's 43-128). Builds
  `https://accounts.google.com/o/oauth2/v2/auth?client_id&redirect_uri&response_type=code&scope&code_challenge&code_challenge_method=S256&state&access_type=offline`,
  plus `prompt=consent` only for HTTPS (web-client) redirects: installed
  apps always get a refresh token [native-app], a web client only on first
  consent unless consent is prompted [web-server]. The client secret is
  never in the URL; `pending` (verifier, client, redirect, creation time)
  stays in host memory.
- `complete`: refuses flows older than 30 minutes and malformed codes,
  exchanges the code at `oauth2.googleapis.com/token` with the verifier,
  checks scope and refresh token (revoking the grant when refusing), reads
  the address from `users.getProfile`, and returns `GmailAuthorization`
  (tokens, client id/secret, granted scopes, expiry) as `SecretJson`.

### Tokens

Access tokens are refreshed 5 minutes before expiry (injected `Clock`) and
after a 401 (one refresh and one retry per call). Refreshes are single
flight (one async lock; a 401 refreshes only if the failed token is still
current). Every refresh, including a rotated refresh token, is persisted
through `CredentialSink`; a failed save is retried on the next call.
`invalid_grant`, client errors and `admin_policy_enforced` latch the
adapter (no further requests). Token requests never carry a bearer token.

### HTTP client

hyper 1 (HTTP/1.1 client connection API) over a TCP stream the adapter
opens and a TLS stream from `offtray_tls::ClientTls::connect` (TLS 1.2+,
`X25519MLKEM768` preferred, verification always on). `tls_info()` reports
the negotiated protocol, cipher and group of the last Gmail API connection
(`offtray_tls::describe`). reqwest was not used because it brings its own
TLS stack configuration and would not expose the negotiated group.

- Keep-alive pool per origin (at most `max_idle_connections`, default 4);
  idle connections hold no timer. `messages.send` always uses a new
  connection, so a stale pooled connection can never make a send ambiguous.
- Per account: at most `max_concurrency` (default 4) requests in flight
  (Gmail answers 429 to many parallel requests per user [errors]) and a
  token bucket of quota units (default 5,400 per minute, burst 600; Google's
  per-user limit is 6,000 per minute [quota]) charging each method its
  documented cost. `Retry-After` (seconds or HTTP date) holds every later
  request of the account; a hold longer than `max_rate_limit_wait` (30 s)
  fails at once with `rate_limited` instead of waiting.
- Timeouts: connect 15 s, request 60 s, raw fetch and send 180 s. Every
  call honours its `CancellationToken` (connect, queueing, waiting, the
  exchange), except a `messages.send` already dispatched (below).
- Redirects are never followed: any 3xx is a `permanent` error. Only the
  three fixed origins are ever contacted; no URL from a response is used.
  The bearer token is attached only to requests for the Gmail API origin.
- Ids from the engine are checked (`[A-Za-z0-9_-]{1,128}`) before they are
  placed in a URL path; others are `not_found` without a request.
- A read failing on a reused connection after it was sent is retried once on
  a new connection (idempotent calls only).

Error mapping (diagnostic `http:<status>:<reason>`; Google's text is never
copied into messages or logs):

| response                                                                                                                             | category                                         |
| ------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------ |
| 401 (after one refresh and retry)                                                                                                    | `auth`                                           |
| 403 `rateLimitExceeded`, `userRateLimitExceeded`, `dailyLimitExceeded`, `quotaExceeded`, `RATE_LIMIT_EXCEEDED`, `RESOURCE_EXHAUSTED` | `rate_limited` (+ `retry_after`)                 |
| 429                                                                                                                                  | `rate_limited` (+ `retry_after`)                 |
| 403 `domainPolicy`                                                                                                                   | `permanent` (administrator message)              |
| 403 `insufficientPermissions`, `ACCESS_TOKEN_SCOPE_INSUFFICIENT`                                                                     | `auth`                                           |
| 403 `accessNotConfigured`, `SERVICE_DISABLED`                                                                                        | `permanent` (enable the Gmail API)               |
| other 403, 400, other 4xx                                                                                                            | `permanent`                                      |
| 404                                                                                                                                  | `not_found`; `invalid_cursor` for `history.list` |
| 409, 412                                                                                                                             | `conflict`                                       |
| 5xx, network, timeouts, unreadable JSON                                                                                              | `transient`                                      |
| 3xx                                                                                                                                  | `permanent` (never followed)                     |
| certificate / negotiation failure                                                                                                    | `tls` (no request sent)                          |

### Mailboxes (`list_mailboxes`)

| label                                                                | mailbox                                                                          | role                                        |
| -------------------------------------------------------------------- | -------------------------------------------------------------------------------- | ------------------------------------------- |
| `INBOX`, `SENT`, `DRAFT`, `SPAM`, `TRASH`, `IMPORTANT`               | yes                                                                              | inbox, sent, drafts, junk, trash, important |
| `CATEGORY_PERSONAL`, `_SOCIAL`, `_PROMOTIONS`, `_UPDATES`, `_FORUMS` | yes, named Primary, Social, Promotions, Updates, Forums                          | none                                        |
| `UNREAD`, `STARRED`                                                  | no: flags `seen` (inverted) and `flagged`                                        |                                             |
| `CHAT` and any other system label                                    | no (hidden)                                                                      |                                             |
| user labels                                                          | yes; `A/B/C` gives path `[A, B, C]`, name `C`, parent = label `A/B` if it exists | none                                        |

There is no archive mailbox. Hidden labels are not reported as membership,
and no mutation ever removes one, so Gmail keeps that membership. `DRAFT`
is both the drafts mailbox and the `draft` flag; Gmail has no "answered"
state (`answered` is always false).

### Sync (pull-based)

- **Baseline first:** the first call (`cursor: None`) reads
  `users.getProfile.historyId` before anything is listed and carries it in
  every cursor of the initial sync.
- Every call lists labels (1 unit) and announces mailbox changes against
  per-label fingerprints in the cursor (removals, then upserts, parents
  first); renamed labels are upserts, deleted ones `mailbox_remove`.
- **Initial:** one `messages.list` page per call (`includeSpamTrash=true`,
  `after:<since-1s>` with the exact bound applied to `internalDate`,
  newest first, at most `min(batch_size, initial_page_size = 100)` ids),
  metadata (`format=metadata` with ten headers) fetched in parallel within
  the in-flight bound, one `message_upsert` each. The cursor holds the next
  page token, the baseline, `since` and progress, so every cursor resumes.
  After the last page the next calls read history from the baseline, so mail
  that arrived meanwhile is reported (duplicates of listed messages are
  harmless upserts).
- **Incremental:** `history.list(startHistoryId, historyTypes = all four,
maxResults = 100)`. Items are grouped per message in first-appearance
  order (de-duplication); the current state is fetched once per message:
  `messagesAdded` gives `message_upsert`; `messagesDeleted`, or a message
  that is gone (404), gives `message_remove`; label changes give
  `message_mailboxes` (listed labels only) and, when `UNREAD`, `STARRED` or
  `DRAFT` changed, `message_flags`. With room for only one change, a
  combined change is sent as one upsert. The cursor records how many items
  of the page starting after its history id were reported; the next history
  id (the last record of a full page, or the response's `historyId`) is
  stored only in the cursor of the batch that reported the last item.
- A fetched message with a label id the listing did not know makes the call
  re-list labels once and announce the new mailboxes first; the messages
  follow in the next call.
- 404 from `history.list` (history id too old, "typically valid for at least
  a week" [history] [sync]) is `invalid_cursor`; malformed cursors too.
- At most `batch_size` (capped at 1000) changes per call; an idle sync is an
  empty batch with `more: false`. Progress is reported during the initial
  sync and until the first incremental catch-up.
- `fetch_raw`: `messages.get?format=raw`, base64url (padded or not); never
  modifies labels.

### Mutations

Label changes only; **never `messages.delete` / `batchDelete`**.

| mutation                             | add                       | remove                   |
| ------------------------------------ | ------------------------- | ------------------------ |
| `set_flags` seen / unseen            | / `UNREAD`                | `UNREAD` /               |
| `set_flags` flagged / unflagged      | `STARRED` /               | / `STARRED`              |
| `archive`                            |                           | `INBOX`                  |
| `restore_to_inbox`                   | `INBOX`                   | `SPAM`, `TRASH`          |
| `trash`                              | `TRASH`                   | `INBOX`, `SPAM`          |
| `spam`                               | `SPAM`                    | `INBOX`, `TRASH`         |
| `move` to `INBOX` / `TRASH` / `SPAM` | as restore / trash / spam |                          |
| `move` to any other listed label     | target                    | `INBOX`, `SPAM`, `TRASH` |
| `add_mailbox`                        | target                    |                          |
| `remove_mailbox`                     |                           | target                   |

**Move** therefore means "file it under the target and take it out of the
inbox, spam and trash"; other labels stay. **Copy** is not offered
(`copy: false`); keys never change, so `new_key` / `new_mailbox_key` are
never set. `SENT` and `DRAFT` can't be targets (Gmail sets them itself
[labels]); `TRASH` and `SPAM` are reached through `trash`/`spam`/`move` only.
Unknown or hidden targets are whole-request `not_found`, protected ones
`permanent`, and nothing changes. Trash uses `modify` rather than
`messages.trash` so that it batches and costs 5 units instead of 20.

Each key's labels are read first (`format=minimal`) so outcomes are exact:
`applied`, `noop` (already so), `not_found`, in request order, duplicates
included. Changes go out as `messages.modify` (5 units) for fewer than ten
messages, else `messages.batchModify` (50 units) in chunks of at most 1000
ids [batchModify]. A failure before anything was applied that concerns the
whole request (auth, rate limit, transient, TLS, cancellation) is an `Err`;
later failures are per-item `failed`. A 404 from `batchModify` falls back to
per-item `modify` for that chunk.

### Identities, drafts, send

- **Identities:** `settings.sendAs.list`; key = lowercased address;
  `provider_confirmed` for the primary address and aliases with
  `verificationStatus: accepted` [sendAs]; exactly one default.
- **Drafts:** `drafts.create`, `drafts.update` (keeps the draft id; Gmail
  gives the draft a new message), `drafts.delete` (deletes only drafts). A
  key that is a draft's _message_ id (drafts made in another client, known
  to the engine by their message) is mapped through `drafts.list` (at most
  10 pages of 500). Unknown keys: delete is a no-op, replace creates.
- **Send:** checks identity (exists, confirmed, envelope sender and `From`
  match), recipients (1-500 [quota], valid, every To/Cc/Bcc header address
  in the envelope) and size (25 MiB), else `Ok(rejected)` with nothing sent.
  Gmail delivers to the header recipients, so envelope-only recipients are
  added as a `Bcc:` field (Gmail does not show Bcc to recipients).
  `threadId` is set when Gmail's threading rules can be met: the
  `In-Reply-To` (then the newest `References`) message is found with
  `rfc822msgid:` and its subject matches after removing reply/forward
  markers [threads]; otherwise no thread id. One `messages.send` on a fresh
  connection, dispatched without honouring cancellation: success is
  `accepted` with `sent_copy: provider`, then the draft is deleted (best
  effort). No response after the request was sent (drop, timeout) or a 5xx
  is `unknown` (`ambiguous`, `sent_copy: provider`: if Gmail took it, Gmail
  saved the copy) and is **never retried**. 400/403 are `rejected`; 429 and
  403 rate limits, connect failures and TLS failures are `Err` (nothing was
  sent). A 401 (rejected before processing) is refreshed and sent once more.

### `wait_for_changes`

`ChangeWait::Unsupported`, `push: false`. Gmail's push needs Cloud Pub/Sub,
which is out of scope; a history poll inside `wait_for_changes` would only
duplicate the engine's own polling schedule. The engine polls; each poll is
a `labels.list` + `history.list` (3 quota units).

## Footprint

No background task or timer per account: work happens only inside calls.
Bounded concurrency, quota pacing, keep-alive reuse, no polling of its own.
Memory per call is bounded by one page (at most 100 messages' metadata, or
one raw message); nothing proportional to the mailbox is kept (the label
cache and the cursor's label fingerprints are proportional to the number of
labels).

## Logging

`tracing` events carry operation names, HTTP status, duration, counts,
categories and diagnostics only. No URLs (paths contain ids, queries contain
tokens and search terms), tokens, codes, addresses, subjects or label names.
`tests/logs.rs` captures everything at TRACE (with `log` bridged) during
OAuth, sync, mutations, drafts, sends, refreshes and failures and checks for
canaries. No dependency of this crate uses the `log` facade (checked with
`cargo tree -i log`); hyper's and Rustls' logging features are off.

## Dependencies

| crate                                                                   | license                     | why                                                                       |
| ----------------------------------------------------------------------- | --------------------------- | ------------------------------------------------------------------------- |
| `hyper` 1 (`client`, `http1`), `hyper-util` (`tokio`), `http-body-util` | MIT                         | HTTP/1.1 over our own streams                                             |
| `aws-lc-rs`                                                             | ISC AND (Apache-2.0 OR ISC) | RNG for state/verifier, SHA-256 for PKCE (already in the tree via Rustls) |
| `mail-parser`                                                           | Apache-2.0 OR MIT           | RFC 2047 words, address lists and dates of metadata headers               |
| `url`, `form_urlencoded`, `httpdate`                                    | MIT OR Apache-2.0           | redirect URI parsing, query/form encoding, `Retry-After` dates            |
| `base64`, `bytes`, `serde(_json)`, `tokio`, `tracing`, `async-trait`    | MIT / Apache-2.0            |                                                                           |

No Google SDK, no OpenSSL, no `native-tls`, no `ring`. `cargo deny check`
passes.

## Tests

`cargo test -p offtray-provider-gmail` (no network, no credentials; fakes on
127.0.0.1 with certificates generated at run time):

- `conformance.rs`: the shared suite (32 cases apply; 9 are reported
  `ignored` with the reason: folders-only cases, "missing capability" cases,
  push).
- `oauth.rs`: URL parameters, PKCE challenge = S256(verifier), 200 unique
  states and verifiers, no secret in URL or `Debug`, redirect URI policy,
  code exchange and profile, single-use codes, wrong verifier / code /
  secret, token endpoint outage, missing refresh token or scope (refused and
  revoked), setup (config vs secrets, refresh of an expired authorization,
  address mismatch), `create_adapter` validation, preset, revocation.
- `tokens.rs`: refresh before expiry, 401 refresh shared by ten concurrent
  calls (one refresh), rotation persisted, failed persistence retried,
  `invalid_grant` latched with no further requests, persistent 401, admin
  policy, token endpoint outage.
- `sync.rs`: newest first, metadata only, spam/trash included, resumable
  from every cursor at batch sizes 1, 3, 7; baseline before listing;
  mid-sync arrival and change; `since`; every history record type;
  de-duplication; flag-only changes and a budget of one; hidden labels and
  vanished messages; mapping matrix; label create/rename/delete; a label
  created during a call; 320 history records paged and resumable from every
  cursor; expiry; `fetch_raw`.
- `mutate.rs`: the mutation matrix (each applied then `noop`), invalid
  targets, outcome order with `not_found`/`noop`/bad keys, `modify` vs
  `batchModify` (1234 ids = 2 batches), partial failure of the second chunk,
  first-chunk rate limit, 404 fallback, cancellation; no delete endpoint.
- `send.rs`: identities, accepted send with Bcc delivery and one Sent copy,
  rejected identities and messages (nothing sent), reply threading,
  `unknown` after a drop / 5xx / timeout with exactly one request, 400 /
  429 / 401 handling, cancellation, drafts by draft and message id, draft
  removal after sending.
- `transport.rs`: `Retry-After` reported and honoured (seconds and HTTP
  date), long holds fail fast, in-flight bound (max 3 observed by the fake),
  quota pacing, the error mapping table, dropped connections, timeouts,
  prompt cancellation, bearer only to the API host and no redirect followed
  (three fakes), TLS info incl. `X25519MLKEM768` and the classical fallback,
  TLS negatives (expired, wrong host, untrusted CA, self-signed, TLS to a
  plain server) failing closed with no request sent.
- `logs.rs`: the canary log capture described above.

## Known limitations

- Not live-tested. Fake behaviour that is assumed rather than documented:
  `batchModify` with an unknown id fails as a whole with 404; `drafts.update`
  replaces the draft's message (new message id, the old one deleted);
  history records carry one message each; label deletion produces no
  history records; `after:<epoch seconds>` filtering.
- Messages are sent as base64url JSON (`raw`) to the metadata URI, capped at
  25 MiB; the media upload URI (needed for larger messages) is not used.
- Messages older than `since` appear only when added; label changes to them
  are deltas the engine may not be able to apply.
- One `labels.list` per sync call; the cursor grows with the number of
  labels.
- `has_attachments` is reported only when the metadata names an attachment
  part, otherwise unknown.
- No search delegation, no label creation, no Pub/Sub push.

## Sources (consulted 2026-11-30)

- [native-app] https://developers.google.com/identity/protocols/oauth2/native-app
- [oauth2] https://developers.google.com/identity/protocols/oauth2
- [web-server] https://developers.google.com/identity/protocols/oauth2/web-server
- [scopes] https://developers.google.com/workspace/gmail/api/auth/scopes
- [method pages] https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.drafts/create,
  .../users.drafts/delete, .../users.messages/send, .../users.messages/list,
  .../users.messages/get, .../users.messages/modify, .../users.messages/trash,
  .../users.history/list, .../users/getProfile, .../users.labels/list,
  .../users.settings.sendAs/list (all under https://developers.google.com/workspace/gmail/api/reference/rest/v1/)
- [batchModify] https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/batchModify
- [sendAs] https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.settings.sendAs
- [history] https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history/list
- [sync] https://developers.google.com/workspace/gmail/api/guides/sync
- [quota] https://developers.google.com/workspace/gmail/api/reference/quota
- [errors] https://developers.google.com/workspace/gmail/api/guides/handle-errors
- [threads] https://developers.google.com/workspace/gmail/api/guides/threads
- [labels] https://developers.google.com/workspace/gmail/api/guides/labels
- [audience] https://support.google.com/cloud/answer/15549945
- [verification] https://support.google.com/cloud/answer/10311615
- [restricted] https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification
- [workspace-admin] https://knowledge.workspace.google.com/admin/apps/control-which-third-party-and-internal-apps-access-google-workspace-data
- [create-credentials] https://developers.google.com/workspace/guides/create-credentials
- [consent-screen] https://developers.google.com/workspace/guides/configure-oauth-consent
- [quickstart] https://developers.google.com/workspace/gmail/api/quickstart/python
