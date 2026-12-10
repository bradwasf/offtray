# offtray-provider-graph

Microsoft Graph provider adapter for Offtray: `ProviderAdapter` (`kind`
`microsoft-graph`, folders model, native threads through `conversationId`,
per-folder delta sync, folder moves, server drafts, `sendMail`),
`GraphProviderFactory` with one Outlook.com / Microsoft 365 preset, and a
bring-your-own public-client OAuth flow (`GraphOAuthFlow`: authorization
code + PKCE, no client secret, loopback or HTTPS redirect, configurable
tenant). Among workspace crates it depends only on `offtray-contracts` and
`offtray-tls`.

Status: **fixture-tested.** Every code path runs against the in-process fake
in `offtray-testkit-graph` (plain HTTP and HTTPS with a run-time CA), and the
adapter passes the shared conformance suite. **Nothing here has been tested
against Microsoft.** Behaviour the fake models from documentation (not from
observation) is listed under "Known limitations". Owner steps for the live
check are in [`docs/providers/microsoft.md`](../../docs/providers/microsoft.md).

## Public API

```rust
pub struct GraphProviderFactory;                  // ProviderFactory
impl GraphProviderFactory {
    pub fn new() -> Self;                         // Microsoft endpoints, default runtime
    pub fn with_runtime(runtime: RuntimeOptions) -> Self;
    pub fn with_runtime_and_clock(runtime, clock: Arc<dyn Clock>) -> Self;
    pub fn build_adapter(&self, ctx: &AdapterContext) -> Result<GraphAdapter, ProviderError>;
}
pub struct GraphAdapter;                          // ProviderAdapter
pub struct GraphOAuthFlow;                        // ProviderOAuthFlow (factory.oauth())
pub fn graph_capabilities(archive: bool) -> ProviderCapabilities;
pub fn microsoft_preset() -> ProviderPreset;      // id "microsoft"
pub fn check_redirect_uri(uri) -> Result<RedirectKind, ProviderError>; // Loopback | Https
pub fn registered_redirect_uri(uri) -> String;    // loopback URI without its port
pub fn pkce_challenge(verifier: &str) -> String;  // BASE64URL(SHA-256(verifier))
pub struct GraphConfig { version, email_address, display_name, tenant } // database, no secrets
pub struct GraphCredentials { version, client_id, tenant, refresh_token,
                              access_token, access_token_expires_at, scopes } // secret store
pub struct GraphAuthorization { version, credentials, email_address, display_name } // OAuth result
pub struct RuntimeOptions { timeouts, max_concurrency, quota, max_rate_limit_wait,
                            max_page_size, max_requests_per_sync, filtered_round_cap,
                            refresh_margin, max_idle_connections } // code-level
pub mod endpoints { LOGIN_HOST, GRAPH_HOST, MicrosoftEndpoints }
pub const MAIL_READ_WRITE_SCOPE, MAIL_SEND_SCOPE, USER_READ_SCOPE, OFFLINE_ACCESS_SCOPE,
          REQUESTED_SCOPES, DEFAULT_TENANT;
```

Feature `test-endpoints` (enabled only by this crate's own tests and the
server's tests, through dev-dependencies) adds `MicrosoftEndpoints::for_tests`
/ `plain_loopback` / `tls_fake`, `TestOrigin` and
`RuntimeOptions::with_endpoints`. Plain HTTP is accepted only towards
loopback addresses even then. Without the feature the only endpoints are the
constants `login.microsoftonline.com` and `graph.microsoft.com` over HTTPS on
port 443 (the global cloud; national clouds are not supported).

## Capabilities

| capability              | value                                       | why                                                              |
| ----------------------- | ------------------------------------------- | ---------------------------------------------------------------- |
| `mailbox_model`         | `folders`                                   | a message lives in one folder; a copy is another message         |
| `native_threads`        | true                                        | `conversationId`                                                 |
| `archive`               | true when the mailbox has an Archive folder | archive = move to Archive                                        |
| `trash`, `spam`, `move` | true                                        | moves to Deleted Items, Junk Email, any folder                   |
| `copy`                  | true                                        | `add_mailbox` = `POST /messages/{id}/copy`                       |
| `star`                  | true                                        | `flag.flagStatus`                                                |
| `server_drafts`         | true                                        | MIME drafts in Drafts                                            |
| `server_search`         | false                                       | the adapter contract has no search call yet                      |
| `push`                  | false                                       | change notifications need a public HTTPS webhook [notifications] |
| `automatic_sent_copy`   | true                                        | `sendMail` saves to Sent Items [sendMail]                        |
| `create_mailbox`        | false                                       | not in the adapter contract yet                                  |
| `send_as`               | false                                       | needs `Mail.Send.Shared` and Exchange permissions, not requested |
| `incremental_sync`      | `delta`                                     | per-folder message delta [delta]                                 |

`remove_mailbox` is `unsupported`: removing a message from its only folder
would delete it.

## Scopes, and why

`offline_access https://graph.microsoft.com/Mail.ReadWrite
https://graph.microsoft.com/Mail.Send https://graph.microsoft.com/User.Read`
(delegated) [permissions]:

| scope            | why                                                              |
| ---------------- | ---------------------------------------------------------------- |
| `Mail.ReadWrite` | read mail and folders, delta sync, flags, moves, copies, drafts  |
| `Mail.Send`      | `sendMail`                                                       |
| `User.Read`      | `GET /me`: the mailbox address the account is keyed by           |
| `offline_access` | a refresh token, so sync runs without the owner present [scopes] |

Not requested: `openid`/`profile`/`email` (the address comes from `/me`),
`.Shared` variants (other people's mailboxes), `MailboxSettings.*`,
`Mail.ReadBasic`, `.default`. `Mail.ReadWrite` would allow
`permanentDelete`; the adapter never calls it, and the tests assert that the
fake never sees it. Granted scopes are compared by short name, case
insensitively (Microsoft returns `Mail.ReadWrite` or the full URI).

## Bring your own app registration

See [`docs/providers/microsoft.md`](../../docs/providers/microsoft.md) for
the owner's steps. In short: register an app in the Microsoft Entra admin
center [register]; choose the supported account types; add the redirect URI
Offtray shows under **Mobile and desktop applications** (a public client,
not "Web" and not "Single-page application") [redirect]; for a loopback
redirect register `http://127.0.0.1/api/v1/oauth/callback` without a port,
which Microsoft matches against any port, and add it through the manifest
editor because the portal refuses `http://127.0.0.1` in the form; paste the
Application (client) ID and choose the tenant in Offtray. No secret.

## Behaviour

### OAuth (`ProviderOAuthFlow`)

`begin` checks the client ID (a GUID), refuses a client secret, normalises
the tenant (`common` by default; `consumers`, `organizations`, a tenant GUID
or a tenant domain; lowercased), checks the redirect URI (below) and builds
`https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize` with
`client_id`, `response_type=code`, `redirect_uri`, `response_mode=query`,
`scope`, a 256-bit `state`, `code_challenge` (S256 of a 256-bit verifier)
and `prompt=select_account` [auth-code]. The pending state (client ID,
tenant, redirect URI, verifier, creation time) stays in host memory for 30
minutes.

Redirect URIs: `http://127.0.0.1:<port>/...` (explicit port; `localhost`
and `[::1]` are refused, Microsoft does not support IPv6 loopback for this)
or `https://<dns name>/...`; no user info, fragment or dot segments.

`complete` posts the code with the verifier to the tenant's token endpoint
(no secret: public client), requires `Mail.ReadWrite` and `Mail.Send` among
the granted scopes and a refresh token, then reads `GET /me` with the new
access token: the mailbox address is `mail`, else a `userPrincipalName` that
is an address (guest `#EXT#` names are refused). The owner's password is
only ever typed into Microsoft's page in the browser.

Token endpoint errors map by AADSTS code [aadsts]: `invalid_grant` and
consent errors are `auth` (sign in again), `65001`/`65004` consent missing,
`90094`/`90095` admin consent required, `700016` unknown app or tenant,
`700025`/`7000218` not a public client (secret or "Web" platform),
`9002327` registered as a SPA, `9002331` consumers-only app, `50020` wrong
tenant, `50011` redirect not registered, `53003` Conditional Access
(`permanent`), `50076`/`50079` MFA (`auth`), 5xx and `temporarily_unavailable`
`transient`. Only the error code and AADSTS number reach the diagnostic;
`error_description` is never copied.

### Tokens

Refreshed `refresh_margin` (5 min) before expiry and once after a 401,
single flight per account. Microsoft rotates refresh tokens on refresh; the
new one is persisted through the `CredentialSink` (a failed save is retried
on the next call). `invalid_grant` (revoked, expired after 90 days of
inactivity, password change) or a refresh without the mail scopes latches
the account: every later call fails with `auth` without a request until
the owner signs in again [refresh].

Revocation: the Microsoft identity platform has no endpoint that revokes a
public client's refresh token, so `ProviderFactory::revoke` sends nothing;
the server deletes the stored tokens, and the owner removes the app's
consent at <https://account.live.com/consent/Manage> (personal accounts) or
<https://myapps.microsoft.com> (work or school accounts).

### HTTP client

Same design as the Gmail adapter: hyper 1 over TCP plus
`offtray_tls::ClientTls` (TLS 1.2+, `X25519MLKEM768` preferred,
verification always on); `tls_info()` reports the last Graph connection.

- Every Graph request carries `Prefer: IdType="ImmutableId"`, so message
  ids survive moves [immutable-id]; delta requests add
  `Prefer: odata.maxpagesize=<n>`.
- Per account: at most `max_concurrency` (4: Outlook allows 4 concurrent
  requests per app and mailbox [limits]) in flight, and a token bucket of
  900 requests per minute, burst 100 (Outlook allows 10,000 per 10 minutes
  per app and mailbox [limits]). `Retry-After` on 429 and on 503 holds every
  later request of the account; a hold longer than `max_rate_limit_wait`
  (30 s) fails at once with `rate_limited` [throttling].
- Timeouts: connect 15 s, request 60 s, raw fetch and send 180 s. Every
  call honours its `CancellationToken`, except a `sendMail` already
  dispatched (below).
- Redirects are never followed (3xx is `permanent`). Only the two fixed
  origins are contacted. `@odata.nextLink` and `@odata.deltaLink` are opaque,
  but are followed only after checking that they use the configured Graph
  scheme, host and port, have no user info or fragment, address
  `/v1.0/me/mailFolders.../messages/delta` (or `mailFolders/delta`) and
  carry a `$skiptoken` or `$deltatoken`; anything else fails without a
  request (`transient` from Graph, `invalid_cursor` from a stored cursor).
- The bearer token is attached only to Graph requests; the token endpoint
  gets none.
- Ids are checked (`[A-Za-z0-9+/=_-]{1,512}`) and percent-encoded before
  they enter a path.
- An idempotent read failing on a reused connection after it was sent is
  retried once on a new connection.

Error mapping (diagnostic `http:<status>:<code>`; Graph's text is never
copied) [errors]:

| response                                                                             | category                         |
| ------------------------------------------------------------------------------------ | -------------------------------- |
| 401 (after one refresh and retry)                                                    | `auth`                           |
| 403 `ErrorAccessDenied`, `AccessDenied`, `ErrorInsufficientPermissionsInAccessToken` | `auth`                           |
| 403 `ErrorSendAsDenied`                                                              | `permanent`                      |
| `MailboxNotEnabledForRESTAPI` (on-premises or unlicensed mailbox)                    | `permanent`                      |
| 404, 410, 400 `ErrorInvalidIdMalformed`                                              | `not_found`                      |
| delta: 410, or 400 `SyncStateNotFound`/`SyncStateInvalid`/`resyncRequired`           | `invalid_cursor`                 |
| 409, 412                                                                             | `conflict`                       |
| 413                                                                                  | `permanent`                      |
| 429; 503 with `Retry-After`                                                          | `rate_limited` (+ `retry_after`) |
| 507                                                                                  | `permanent` (mailbox full)       |
| other 5xx, network, timeouts, unreadable JSON                                        | `transient`                      |
| 3xx                                                                                  | `permanent` (never followed)     |
| certificate / negotiation failure                                                    | `tls` (no request sent)          |

### Mailboxes (`list_mailboxes`)

Folders come from `GET /me/mailFolders/delta` (every folder, nested ones
included, one fresh listing per call) [mailFolder-delta]. Roles come from
the ids of the well-known folders, looked up once per connection
(`GET /me/mailFolders/{name}`) [mailFolder]:

| well-known name                                                      | role      |
| -------------------------------------------------------------------- | --------- |
| `inbox`                                                              | inbox     |
| `archive`                                                            | archive   |
| `sentitems`                                                          | sent      |
| `drafts`                                                             | drafts    |
| `deleteditems`                                                       | trash     |
| `junkemail`                                                          | junk      |
| `outbox`, `syncissues` and their subfolders, folders with `isHidden` | not shown |

Every other folder (Conversation History, user folders) has no role.
`path` is the folder names from the top; `parent_key` is the parent folder
when it is shown.

### Sync (pull-based)

The cursor (`m1.` + base64url JSON, validated strictly on decode) holds per
folder the link to continue from, whether a round is pending, how many items
of the current page were already reported (and the page size it was
requested with), and the announced mailboxes' fingerprints. Each call:

1. lists the folders and announces mailbox removals, then upserts (parents
   first) whose fingerprint (name, path, parent, role) changed;
2. starts a new round for every folder when none is pending;
3. works through pending folders in order (Inbox, Sent, Drafts, Archive,
   user folders, Junk, Deleted Items) within the batch budget and at most
   `max_requests_per_sync` (32) requests: the first request of a folder is
   `GET /me/mailFolders/{id}/messages/delta?$select=...` (with
   `$filter=receivedDateTime ge <since>` during a bounded initial sync, the
   only filter delta supports [delta]), later ones follow the stored link;
   `@removed` items become `message_remove`, others `message_upsert`; a
   `nextLink` continues the round, the `deltaLink` that ends it is stored;
4. returns `more: true` while any folder has a round pending.

The `deltaLink` lives in the cursor, which the engine persists atomically
with the batch, so a link is never stored ahead of the changes it covers.
Keys are `<folder id>~<message id>`; a move by another client is a removal
in the old folder and an upsert in the new one. A filtered round that
returns `filtered_round_cap` (5,000) messages may have been cut short, so
the folder restarts without the filter. A `410` or sync-state error is
`invalid_cursor`; the engine then runs a full sync, which reconciles. A 429
or transient failure after some changes were collected returns those changes
with `more: true`.

`fetch_raw` is `GET /me/messages/{id}/$value` (the MIME message) [get-mime];
it does not mark the message read.

### Mutations

| mutation                   | Graph call                                                       |
| -------------------------- | ---------------------------------------------------------------- |
| `set_flags` seen / flagged | `PATCH /me/messages/{id}` `isRead` / `flag.flagStatus` [update]  |
| `archive`                  | `POST .../move` to Archive (`unsupported` without one) [move]    |
| `restore_to_inbox`         | move to Inbox                                                    |
| `trash`                    | move to Deleted Items (never `DELETE`, never `permanentDelete`)  |
| `spam`                     | move to Junk Email                                               |
| `move`                     | move to the target folder (unknown target: per-item `not_found`) |
| `add_mailbox`              | `POST .../copy` to the target folder [copy]                      |
| `remove_mailbox`           | `unsupported`                                                    |

Each message is read first (`$select=id,parentFolderId,isRead,isDraft,flag`):
`not_found` when it is gone, `noop` when nothing would change, otherwise
`applied` with `new_key` / `new_mailbox_key` for moves and copies. A
whole-request failure (auth, throttling, network) before anything was
applied fails the call; after that, the remaining items fail individually.
Items are processed one at a time (JSON batching is not used).

### Identities, drafts, send

One identity: the mailbox address, confirmed and default (no send-as).

- `save_draft`: `POST /me/messages` with the MIME message base64-encoded as
  `text/plain` [create-mime] (a new draft in Drafts); a replaced draft is
  deleted afterwards, only if Graph says it is a draft.
- `delete_draft`: `DELETE /me/messages/{id}` only after reading `isDraft`;
  a non-draft is refused, an unknown key is a no-op. (`DELETE` moves the
  item to Recoverable Items [delete].)
- `send`: identity, envelope sender, `From`, recipients and size are checked
  first (nothing is sent on a mismatch). Envelope recipients missing from
  To/Cc/Bcc are added as a `Bcc` field. `POST /me/sendMail` with the MIME
  message [send-mime] on a fresh connection, detached from cancellation once
  dispatched. `202` is `accepted` (Graph saves the Sent Items copy). A lost
  response or a 5xx is `unknown`/`ambiguous` and never retried; 429,
  auth and network failures before sending are errors the engine may retry;
  other refusals are `rejected`. The draft the message came from is removed
  after an accepted send.

MIME requests are limited to 4 MB [send-mime], so messages above 3,000,000
bytes are refused locally.

### `wait_for_changes`

`Unsupported`: Graph change notifications need a publicly reachable HTTPS
webhook, which a private server does not have. The engine polls with
jitter.

## Footprint

No background task or timer per account. Bounded concurrency, pacing,
keep-alive reuse. Memory per call is bounded by one page or one raw message;
the cursor grows with the number of folders (one link each).

## Logging

`tracing` events carry operation names, HTTP status, duration, counts,
categories and diagnostics only: no URLs, links, ids, tokens, codes, client
IDs, addresses, subjects or folder names. `tests/logs.rs` captures
everything at TRACE (with `log` bridged) and checks for canaries.

## Dependencies

| crate                                                                   | license                     | why                                                                                        |
| ----------------------------------------------------------------------- | --------------------------- | ------------------------------------------------------------------------------------------ |
| `hyper` 1 (`client`, `http1`), `hyper-util` (`tokio`), `http-body-util` | MIT                         | HTTP/1.1 over our own streams                                                              |
| `aws-lc-rs`                                                             | ISC AND (Apache-2.0 OR ISC) | RNG for state/verifier, SHA-256 for PKCE and fingerprints (already in the tree via Rustls) |
| `mail-parser`                                                           | Apache-2.0 OR MIT           | headers of messages being sent                                                             |
| `url`, `form_urlencoded`, `httpdate`                                    | MIT OR Apache-2.0           | URL checks, query/form encoding, `Retry-After` dates                                       |
| `base64`, `bytes`, `serde(_json)`, `tokio`, `tracing`, `async-trait`    | MIT / Apache-2.0            |                                                                                            |

No Microsoft SDK or MSAL, no OpenSSL, no `native-tls`, no `ring`.

## Tests

`cargo test -p offtray-provider-graph` (no network, no credentials):

- `conformance.rs`: the shared suite (32 cases apply; 9 are `ignored` with
  the reason: labels-only and reset cases, "missing capability" cases,
  push, a second identity). Disposal asserts that `permanentDelete` was
  never called, that every `DELETE` removed a draft, and that every Graph
  request asked for immutable ids.
- `oauth.rs`: URL parameters and scopes, tenants, unique state and
  verifier, secrets and bad client IDs refused, redirect policy, the
  loopback URI registered without a port, exchange and `/me`,
  `userPrincipalName` fallback, missing scopes, AADSTS classification (web
  platform, admin consent), outage, setup, preset, revocation without a
  request.
- `tokens.rs`: refresh before expiry with rotation, tenant and scopes of
  token requests, single-flight 401 refresh, failed persistence,
  `invalid_grant` and revoked consent latched, persistent 401, outage,
  scope loss, a different mailbox.
- `sync.rs`: paging within the budget, roles and hidden folders, progress,
  page-size preference, idle sync; `since` filter; the 5,000 cap restart;
  oversized pages resumed from every cursor; foreign links never followed;
  a forged cursor; folder create/rename/delete; moves by another client;
  expiry; throttling mid-sync; the per-call request bound.
- `mutate.rs`: flags, every move (applied then `noop`, immutable id kept),
  copy, `remove_mailbox`, outcome order, unknown target, no Archive folder,
  throttling before and after the first item, cancellation.
- `send.rs`: the identity, MIME send with hidden recipients and the
  provider's Sent copy, draft removal after send, local rejections, lost
  response and 5xx as `unknown` with one request, 429 / 413 / send-as
  refusal, drafts saved, replaced and deleted only when drafts.
- `transport.rs`: 429 and 503 with `Retry-After`, long holds, at most four
  requests in flight, pacing, the error table, dropped connections,
  timeouts, cancellation, bearer only to Graph, no redirects, TLS info and
  TLS failures.
- `logs.rs`: the canary log capture.

## Known limitations

- Not live-tested. Assumed from documentation, not observed: the exact
  shape of delta pages and links, that `$value` returns the stored MIME
  bytes, that a MIME draft keeps its `Message-ID`, that `parentFolderId` and
  folder listings use the same id form, and the 5,000-message cap of a
  filtered delta round.
- Messages above about 3 MB cannot be sent or saved as drafts (no upload
  sessions).
- Mutations go one request per message (no JSON batching).
- No search delegation, folder creation, send-as or push.
- `DELETE` is documented to move an item to Recoverable Items; that this
  also holds for consumer (Outlook.com) mailboxes is not verified.
- Next and delta links are bound to the Graph origin and path shape, not to
  the folder that started the round.
- A `Bcc` added for envelope-only recipients is not yet checked against a
  live mailbox (whether Graph keeps it out of the delivered copies).
- National clouds (`login.microsoftonline.us`, `graph.microsoft.us`, ...)
  are not supported.

## Sources (consulted 2026-12-02)

- [auth-code] https://learn.microsoft.com/entra/identity-platform/v2-oauth2-auth-code-flow
- [redirect] https://learn.microsoft.com/entra/identity-platform/reply-url
- [register] https://learn.microsoft.com/entra/identity-platform/quickstart-register-app
- [scopes] https://learn.microsoft.com/entra/identity-platform/scopes-oidc
- [refresh] https://learn.microsoft.com/entra/identity-platform/refresh-tokens
- [aadsts] https://learn.microsoft.com/entra/identity-platform/reference-error-codes
- [admin-consent] https://learn.microsoft.com/entra/identity/enterprise-apps/grant-admin-consent
- [permissions] https://learn.microsoft.com/graph/permissions-reference
- [delta] https://learn.microsoft.com/graph/delta-query-messages, https://learn.microsoft.com/graph/api/message-delta
- [mailFolder-delta] https://learn.microsoft.com/graph/api/mailfolder-delta
- [mailFolder] https://learn.microsoft.com/graph/api/resources/mailfolder
- [immutable-id] https://learn.microsoft.com/graph/outlook-immutable-id
- [get-mime] https://learn.microsoft.com/graph/outlook-get-mime-message
- [create-mime] https://learn.microsoft.com/graph/api/user-post-messages
- [send-mime] https://learn.microsoft.com/graph/outlook-send-mime-message, https://learn.microsoft.com/graph/api/user-sendmail
- [update] https://learn.microsoft.com/graph/api/message-update
- [move] https://learn.microsoft.com/graph/api/message-move
- [copy] https://learn.microsoft.com/graph/api/message-copy
- [delete] https://learn.microsoft.com/graph/api/message-delete (never `message-permanentdelete`)
- [sendMail] https://learn.microsoft.com/graph/api/user-sendmail
- [throttling] https://learn.microsoft.com/graph/throttling
- [limits] https://learn.microsoft.com/graph/throttling-limits (Outlook service limits)
- [errors] https://learn.microsoft.com/graph/errors
- [notifications] https://learn.microsoft.com/graph/change-notifications-overview
