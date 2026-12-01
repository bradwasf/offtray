# offtray-testkit-gmail

An in-process fake of the parts of the Gmail API and Google's OAuth 2.0
endpoints that `offtray-provider-gmail` uses. **Tests only** (it is a
dev-dependency; nothing here belongs in a production binary). Every account,
token and message is synthetic: tokens look like `fake-access-00000001`,
addresses use reserved domains chosen by the test.

Among workspace crates it depends only on `offtray-tls` (server side of the
HTTPS mode).

## Starting a fake

```rust
use offtray_testkit_gmail::*;

let fake = FakeGmail::start(FakeOptions::plain("owner@mailbox.example")).await?;   // plain HTTP
let tls = FakeGmail::start(FakeOptions {
    email: "owner@mailbox.example".into(),
    tls: Some(TlsOptions::valid("gmail.fake.test")),                               // HTTPS
}).await?;
fake.addr();          // 127.0.0.1:<ephemeral port>
tls.ca_pem();         // the run-time CA to trust; tls.tls_host() is the certificate name
```

One fake serves one account on `127.0.0.1` with an ephemeral port, until it
is dropped. HTTP/1.1 with keep-alive (hyper). The HTTPS mode generates a CA
and a server certificate with `rcgen` at start (nothing is committed) and
serves them with `offtray_tls::server_config` (TLS 1.3, `X25519MLKEM768`
preferred). `CertKind::{Valid, Expired, WrongHost, UntrustedCa, SelfSigned}`
and `KxGroups::{Policy, ClassicalX25519}` produce the negative and
classical-fallback cases.

## Endpoints (the subset)

Paths mirror Google's; the user segment accepts `me` or the account address.

| route                                               | behaviour                                                                                                                                                                                                                                                                                                                                                                                                                |
| --------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `POST /token` `grant_type=authorization_code`       | client id (and secret, when the client has one) checked; code single use; `redirect_uri` must match; PKCE `S256(code_verifier)` must equal the challenge (verifier 43-128 unreserved characters); returns `access_token`, `expires_in`, `refresh_token` (unless omitted by `TokenBehaviour`), `scope`, `token_type`. Errors: `invalid_grant`, `redirect_uri_mismatch`, `invalid_client` (401), `unsupported_grant_type`. |
| `POST /token` `grant_type=refresh_token`            | revoked or unknown => `invalid_grant`; optional rotation (old refresh token revoked).                                                                                                                                                                                                                                                                                                                                    |
| `POST /revoke`                                      | access or refresh token; revokes the linked tokens; unknown => 400 `invalid_token`.                                                                                                                                                                                                                                                                                                                                      |
| bearer check (all `/gmail/v1` routes)               | missing, unknown, expired or revoked => 401 `UNAUTHENTICATED` with `reason: authError`.                                                                                                                                                                                                                                                                                                                                  |
| `GET users/me/profile`                              | `emailAddress`, `messagesTotal`, `threadsTotal`, `historyId`.                                                                                                                                                                                                                                                                                                                                                            |
| `GET labels`, `GET labels/{id}`                     | system labels (`INBOX`, `SENT`, `DRAFT`, `SPAM`, `TRASH`, `UNREAD`, `STARRED`, `IMPORTANT`, `CHAT` (hidden), `CATEGORY_*`) and user labels `Label_<n>`.                                                                                                                                                                                                                                                                  |
| `GET messages`                                      | newest first (internal date, then id); keyset page tokens (arrivals do not shift later pages); `maxResults` 1-500 (default 100); `labelIds` (all must match); `includeSpamTrash`; `q` supports only `after:<epoch s>`, `before:<epoch s>`, `rfc822msgid:<id>`, `in:anywhere` (anything else is 400, so unexpected queries fail loudly); `resultSizeEstimate`.                                                            |
| `GET messages/{id}`                                 | `format=minimal`, `metadata` (with `metadataHeaders`; raw header values, `payload.mimeType`), `raw` (base64url, padded); `full` is 400 in the fake.                                                                                                                                                                                                                                                                      |
| `POST messages/{id}/modify`                         | at most 100 labels each way; unknown labels 400; `SENT`/`DRAFT` 400; records `labelAdded`/`labelRemoved` history for actual changes.                                                                                                                                                                                                                                                                                     |
| `POST messages/batchModify`                         | 1-1000 ids; any unknown id => 404 and nothing applied (assumed, not documented); 204.                                                                                                                                                                                                                                                                                                                                    |
| `POST messages/{id}/trash`, `/untrash`              | adds `TRASH` (removes `SPAM`) / removes `TRASH`.                                                                                                                                                                                                                                                                                                                                                                         |
| `DELETE messages/{id}`, `POST messages/batchDelete` | always 403 `insufficientPermissions` (the permanent-delete scope is never granted) and logged, so tests can assert they were never called.                                                                                                                                                                                                                                                                               |
| `GET history`                                       | records after `startHistoryId` (one message per record), `historyTypes`, `labelId`, `maxResults`, page tokens; a `startHistoryId` older than the expiry floor => 404 `notFound`.                                                                                                                                                                                                                                         |
| `GET/POST drafts`, `GET/PUT/DELETE drafts/{id}`     | create (message with `DRAFT`), update (new message id, old one deleted, draft id kept), delete (204), get, list with pages.                                                                                                                                                                                                                                                                                              |
| `POST messages/send`                                | `raw` (base64url) and optional `threadId` (must exist, else 404); recipients are the To, Cc and Bcc header addresses (like Gmail); the Sent copy gets `SENT`; recorded in the sent log with the requested thread id.                                                                                                                                                                                                     |
| `GET settings/sendAs`                               | the primary address plus added entries (`verificationStatus` `accepted`/`pending`).                                                                                                                                                                                                                                                                                                                                      |

Threads: a delivered or sent message joins the thread of an existing
message named in its `In-Reply-To`/`References`, otherwise starts one.

## Control API

| area        | methods                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| OAuth       | `register_client(id, secret)`, `issue_tokens(client_id) -> TokenPair`, `consent(authorization_url) -> Consent { code, state, redirect_uri }` (simulates the browser: validates `client_id`, `response_type=code`, `S256`, challenge, scope, state), `set_token_behaviour(TokenBehaviour { access_ttl, omit_refresh_token, granted_scope, rotate_refresh_token, token_type })`, `revoke_all_tokens()`, `expire_access_tokens()`, `refresh_requests()`, `refresh_token_live(t)` |
| mail        | `deliver(raw, &DeliverOptions { labels, internal_date }) -> id` (default `INBOX` + `UNREAD`, now), `set_labels(id, add, remove)` (another client), `delete_message(id)` (permanent, another client), `message(id)`, `find_by_message_id(header)`, `create_label`, `rename_label`, `delete_label` (drops it from messages, no history), `expire_history()`, `history_id()`, `add_send_as(SendAsEntry)`, `sent() -> Vec<SentRecord>`, `mailbox(\|m\| ...)` for anything else    |
| faults      | `inject(Fault::new(FaultMatch, FaultAction).times(n).after(k)) -> FaultId`, `remove_fault(id)` (also releases stalls), `clear_faults()`                                                                                                                                                                                                                                                                                                                                       |
| observation | `requests() -> Vec<RequestRecord { method, route, path, query, bearer_present, host, at }>`, `clear_requests()`, `max_in_flight()`, `reset_max_in_flight()`                                                                                                                                                                                                                                                                                                                   |

`FaultMatch` selects a `Route` (and, for `messages.get`, a `format`).
`FaultAction`:

- `GoogleError { status, reason, message, retry_after }` (Google error body,
  optional `Retry-After`); helpers `too_many_requests(retry_after)` (429
  `rateLimitExceeded`), `forbidden(reason, retry_after)` (403 usage limits),
  `server_error(status)` (`backendError`);
- `Json { status, body, retry_after }` (any body, e.g. OAuth errors such as
  `admin_policy_enforced`);
- `Delay(d)` (slow response), `Stall` (until released);
- `DropAfterBody { process }` (read the whole request, optionally carry it
  out, then close the connection without a response);
- `MalformedJson` (200 with a truncated body);
- `Redirect { location }` (302 to anywhere, e.g. another fake).

## Tests

`cargo test -p offtray-testkit-gmail` covers the header helpers, keyset
pagination under arrivals, header-based threading, history expiry and the
RFC 7636 PKCE vector. The fake is exercised end to end by every test of
`offtray-provider-gmail`.

## Not modelled

`format=full`, attachments as separate parts, `messages.insert/import`,
threads endpoints, label creation through the API, Pub/Sub `watch`,
per-user quota accounting (use faults instead), search beyond the four
query terms, delegation.
