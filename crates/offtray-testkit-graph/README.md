# offtray-testkit-graph

An in-process fake of the parts of Microsoft Graph (mail) and the Microsoft
identity platform's v2.0 token endpoint that `offtray-provider-graph` uses.
**Tests only** (it is a dev-dependency; nothing here belongs in a production
binary). Every account, token, id and message is synthetic: tokens look like
`fake-ms-access-00000001`, message ids like `AAMkMsg-fake_000001AAA=`, and
addresses use reserved domains chosen by the test.

Among workspace crates it depends only on `offtray-tls` (server side of the
HTTPS mode).

The fake models Microsoft's documented behaviour; it was not built from
recorded traffic, and nothing in it has been compared with the real service.

## Starting a fake

```rust
use offtray_testkit_graph::*;

let fake = FakeGraph::start(FakeOptions::plain("owner@mailbox.example")).await?; // plain HTTP
let tls = FakeGraph::start(FakeOptions {
    tls: Some(TlsOptions::valid("graph.fake.test")),                              // HTTPS
    ..FakeOptions::plain("owner@mailbox.example")
}).await?;
fake.addr();          // 127.0.0.1:<ephemeral port>
tls.ca_pem();         // the run-time CA to trust; tls.tls_host() is the certificate name
```

`FakeOptions { email, tls, with_archive, concurrency_limit }`: `with_archive`
(default true) creates the well-known Archive folder; `concurrency_limit`
answers `429 ApplicationThrottled` with `Retry-After: 1` beyond that many
Graph requests in flight (Outlook allows 4 per app and mailbox).

One fake serves one mailbox on `127.0.0.1` with an ephemeral port, until it
is dropped. HTTP/1.1 with keep-alive (hyper). The HTTPS mode generates a CA
and a server certificate with `rcgen` at start (nothing is committed) and
serves them with `offtray_tls::server_config`. `CertKind::{Valid, Expired,
WrongHost, UntrustedCa, SelfSigned}` and `KxGroups::{Policy,
ClassicalX25519}` produce the negative and classical-fallback cases. Both
the login and the Graph routes are served from the same address.

## Endpoints (the subset)

| route                                                   | behaviour                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| ------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `POST /{tenant}/oauth2/v2.0/token` `authorization_code` | public client only (a `client_secret` or `client_assertion` is `invalid_client`, `AADSTS700025`; `web_platform_redirect` gives `AADSTS7000218`); code single use and bound to client, tenant and `redirect_uri` (loopback ports ignored, as Microsoft does); PKCE `S256(code_verifier)` must equal the challenge; returns `access_token`, `expires_in`, `refresh_token`, `scope` (long form), `token_type`. AADSTS errors in Microsoft's body shape. |
| `POST /{tenant}/oauth2/v2.0/token` `refresh_token`      | revoked or unknown => `invalid_grant` (`AADSTS70000`); tenant and scope recorded; optional rotation.                                                                                                                                                                                                                                                                                                                                                 |
| bearer check (all `/v1.0` routes)                       | missing, unknown, expired or revoked => 401 `InvalidAuthenticationToken`.                                                                                                                                                                                                                                                                                                                                                                            |
| `Prefer: IdType="ImmutableId"`                          | required on every Graph request; without it => 400, so tests notice.                                                                                                                                                                                                                                                                                                                                                                                 |
| `GET /v1.0/me`                                          | `mail`, `userPrincipalName`, `displayName`, `id` (`mail` can be cleared).                                                                                                                                                                                                                                                                                                                                                                            |
| `GET /v1.0/me/mailFolders/{id or well-known name}`      | `inbox`, `archive` (optional), `sentitems`, `drafts`, `deleteditems`, `junkemail`, `outbox`, `conversationhistory`, plus a hidden `syncissues`; unknown => 404 `ErrorItemNotFound`.                                                                                                                                                                                                                                                                  |
| `GET /v1.0/me/mailFolders/delta`                        | every folder (nested included), paged by `odata.maxpagesize`; `nextLink` / `deltaLink`.                                                                                                                                                                                                                                                                                                                                                              |
| `GET /v1.0/me/mailFolders/{id}/messages/delta`          | per-folder rounds with replayable `$skiptoken` pages (a link returns the same page again until the next is followed) and a `$deltatoken` that reports changes since it; `@removed` for messages that left the folder or were deleted; `$select`; `$filter=receivedDateTime ge <iso>` (the only filter; anything else 400); `Prefer: odata.maxpagesize` (1-1000, default 10, or the page override); an expired token => 410 `SyncStateNotFound`.      |
| `GET /v1.0/me/messages/{id}`                            | `$select` of `id`, `parentFolderId`, `isRead`, `isDraft`, `flag`, ...; 404 when gone.                                                                                                                                                                                                                                                                                                                                                                |
| `GET /v1.0/me/messages/{id}/$value`                     | the stored MIME bytes.                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `PATCH /v1.0/me/messages/{id}`                          | `isRead`, `flag.flagStatus`.                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `POST /v1.0/me/messages/{id}/move`, `/copy`             | `destinationId` (id or well-known name); move keeps the immutable id, copy creates a new message.                                                                                                                                                                                                                                                                                                                                                    |
| `POST /v1.0/me/messages`                                | `text/plain` base64 MIME (at most 4 MB) => a draft in Drafts.                                                                                                                                                                                                                                                                                                                                                                                        |
| `DELETE /v1.0/me/messages/{id}`                         | allowed (204) and recorded with whether the target was a draft (`deletes()`), so tests can assert that no received mail was ever deleted.                                                                                                                                                                                                                                                                                                            |
| `POST /v1.0/me/messages/{id}/permanentDelete`           | always 403 and counted (`permanent_delete_attempts()`).                                                                                                                                                                                                                                                                                                                                                                                              |
| `POST /v1.0/me/sendMail`                                | `text/plain` base64 MIME (at most 4 MB); recipients are the To, Cc and Bcc addresses; a copy is saved in Sent Items (Bcc removed); 202; recorded in `sent()`.                                                                                                                                                                                                                                                                                        |

## Control API

| area        | methods                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| ----------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| OAuth       | `register_client(id)`, `register_redirect(id, uri)`, `issue_tokens(client_id) -> TokenPair`, `consent(authorization_url) -> Consent { code, state, redirect_uri }` (simulates the browser: validates tenant, `client_id`, `response_type=code`, `S256`, scope, state, `response_mode=query`), `set_token_behaviour(TokenBehaviour { access_ttl, granted_scope, rotate_refresh_token, token_type, web_platform_redirect })`, `revoke_all_tokens()`, `expire_access_tokens()`, `refresh_requests()`, `refresh_token_live(t)`, `token_tenants()`, `token_scopes()` |
| mail        | `deliver(raw, &DeliverOptions { folder, received_ms, is_read, flagged }) -> id`, `set_flags`, `move_message`, `delete_message` (another client), `message(id) -> StoredMessage`, `find_by_message_id(header)`, `well_known_id(name)`, `create_folder`, `create_child_folder`, `rename_folder`, `delete_folder`, `expire_delta_tokens()`, `sent()`, `deletes()`, `permanent_delete_attempts()`, `set_profile_mail`, `mailbox(\|m\| ...)` for anything else                                                                                                       |
| links       | `set_message_page_override(Some(n))` (pages of `n` whatever the client asks), `set_link_origin(Some(origin))` (links point elsewhere, to test that the client refuses them)                                                                                                                                                                                                                                                                                                                                                                                     |
| faults      | `inject(Fault::new(FaultMatch, FaultAction).times(n).after(k)) -> FaultId`, `.once()`, `remove_fault(id)` (also releases stalls), `clear_faults()`                                                                                                                                                                                                                                                                                                                                                                                                              |
| observation | `requests() -> Vec<RequestRecord { method, route, path, query, bearer_present, host, prefer, content_type, at }>`, `clear_requests()`, `max_in_flight()`, `reset_max_in_flight()`                                                                                                                                                                                                                                                                                                                                                                               |

`FaultMatch` selects a `Route`. `FaultAction`:

- `GraphError { status, code, message, retry_after }` (Graph error body,
  optional `Retry-After`); helpers `throttled(retry_after)` (429
  `ApplicationThrottled`), `server_error(status)`;
- `Json { status, body, retry_after }` (any body); helper
  `oauth_error(status, error, aadsts)` for token endpoint errors;
- `Delay(d)` (slow response), `Stall` (until released);
- `DropAfterBody { process }` (read the whole request, optionally carry it
  out, then close the connection without a response);
- `MalformedJson` (200 with a truncated body);
- `Redirect { location }` (302 to anywhere).

## Tests

`cargo test -p offtray-testkit-graph` covers the RFC 7636 PKCE vector,
loopback redirect matching, granted scope form, the MIME header helpers,
link segment encoding, the `$filter` parser, page sizes, ISO dates and delta
rounds that report each change once. The fake is exercised end to end by
every test of `offtray-provider-graph` and by the server's `tests/graph.rs`.

## Not modelled

Attachments, `$expand`, JSON batching, change notifications, search,
`createUploadSession`, folder creation through the API, shared mailboxes,
throttling accounting (use faults and `concurrency_limit` instead), national
clouds, the authorize page itself (`consent` stands in for the browser).
