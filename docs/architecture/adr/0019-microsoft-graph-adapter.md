# 0019. Microsoft accounts through Microsoft Graph with a bring-your-own public client

**Status:** accepted (adapter `fixture-tested`; live check not run)

## Context

Outlook.com, Hotmail, Live and Microsoft 365 mailboxes are a large share of
personal and work mail. Microsoft offers IMAP with OAuth (XOAUTH2), Exchange
Web Services and Microsoft Graph. Basic authentication for IMAP and SMTP is
being retired at Microsoft, so password-based IMAP is not an option, and an
IMAP-with-OAuth route would still need an app registration, give no
immutable ids, and model trash, junk and archive through folder names.
Exchange Web Services is being retired for Exchange Online. Offtray has no
developer-controlled OAuth broker or shared client
([ARCHITECTURE.md](../ARCHITECTURE.md), as for Gmail), and secrets must not
live beside the data they protect.

Microsoft Graph's mail API provides per-folder delta queries [delta],
immutable message ids that survive moves [immutable-id], MIME read and send
[get-mime] [send-mime], folder moves [move] and documented throttling with
`Retry-After` [throttling]. The Microsoft identity platform supports the
authorization code flow with PKCE for public clients that hold no secret
[auth-code], and loopback redirect URIs whose port is ignored when matching
[redirect].

## Decision

1. **A dedicated Microsoft Graph adapter** (`offtray-provider-graph`) behind
   the default-on `graph` server feature, with an in-process fake
   (`offtray-testkit-graph`) for every test. No Microsoft SDK or MSAL; the
   HTTP client is hyper with `offtray-tls` (Rustls, AWS-LC, hybrid
   post-quantum key exchange preferred, verification always on). No IMAP
   preset for Microsoft.
2. **Bring-your-own public client.** The owner registers an app in Microsoft
   Entra under "Mobile and desktop applications" [register]. Offtray uses
   the authorization code flow with PKCE (S256) and a 256-bit `state`, sends
   no client secret and refuses one. The tenant (`common`, `consumers`,
   `organizations`, a tenant ID or domain) is configurable and validated in
   the contract. Loopback redirects use `http://127.0.0.1:<port>/...`, which
   the owner registers without a port; HTTPS redirects use the registered
   origin. Offtray never asks for a Microsoft password.
3. **Minimal delegated scopes:** `Mail.ReadWrite`, `Mail.Send`, `User.Read`,
   `offline_access` [permissions]. A grant without the mail scopes or a
   refresh token is refused. Tokens stay in the server's secret store;
   refresh tokens rotate and are persisted; `invalid_grant` is `auth` and
   latches the account without further requests.
4. **Revocation is local.** The identity platform has no endpoint that
   revokes a public client's refresh token, so removing an account sends
   nothing; the owner is told where to remove consent.
5. **Sync:** folders from `mailFolders/delta`, roles from well-known folder
   ids, per-folder message delta with `Prefer: IdType="ImmutableId"`. The
   delta link lives in the cursor and is persisted atomically with the batch
   it covers. `nextLink`/`deltaLink` are opaque but followed only when their
   scheme, host, port and path are Graph's. `410` or a sync-state error is
   `invalid_cursor` (the engine reconciles with a full sync). Bodies come
   from `$value`. No push: change notifications need a public webhook
   [notifications].
6. **Mutations are moves, never deletions.** Trash moves to Deleted Items,
   spam to Junk Email, Done to Archive (unsupported without one), restore to
   the Inbox. `permanentDelete` is never called; `DELETE` is used only on a
   message Graph reports as a draft.
7. **Send:** `sendMail` with the MIME message (Microsoft saves the Sent copy).
   A dropped response or a 5xx after dispatch is `unknown`/`ambiguous` and is
   never retried.
8. **Throttling:** at most four concurrent requests per mailbox (Outlook's
   limit [limits]), a per-minute token bucket, and `Retry-After` on 429 and
   503 honoured across the account.

## Consequences

- Owners do a one-time app registration, including a manifest edit for the
  loopback redirect. The add-account form and
  [`docs/providers/microsoft.md`](../../providers/microsoft.md) guide it.
- Two new network destinations, `login.microsoftonline.com` and
  `graph.microsoft.com`, listed in
  [`network-destinations.md`](../../security/network-destinations.md).
- Until someone runs the live check, behaviour that the fake models from
  documentation (listed in the crate README) is an assumption.
- MIME requests are limited to 4 MB, so larger messages cannot be sent until
  upload sessions are implemented. National clouds are not supported.
- On-premises Exchange stays unsupported.

## Alternatives considered

- **IMAP + SMTP with XOAUTH2.** One adapter less, but SMTP AUTH is often
  disabled in Microsoft 365 tenants, no immutable ids, and folder roles by
  name. Rejected.
- **A shared Offtray app registration.** Simpler for owners, but it would make
  the project a party to every mailbox and need publisher verification.
  Rejected (no developer-controlled broker).
- **A confidential client with a secret.** Needs a secret in the secret store
  and still a registration per owner; a public client with PKCE needs neither.
  Rejected.
- **MSAL or the Microsoft Graph SDK.** Large dependency trees, no Rust
  equivalent of the official SDKs, and features Offtray does not use. Rejected.
- **Change notifications (push).** Need an internet-reachable HTTPS endpoint,
  which a private server does not have. Deferred; polling with jitter.

## Sources (consulted 2026-12-02)

- [auth-code] https://learn.microsoft.com/entra/identity-platform/v2-oauth2-auth-code-flow
- [register] https://learn.microsoft.com/entra/identity-platform/quickstart-register-app
- [redirect] https://learn.microsoft.com/entra/identity-platform/reply-url
- [permissions] https://learn.microsoft.com/graph/permissions-reference
- [delta] https://learn.microsoft.com/graph/delta-query-messages
- [immutable-id] https://learn.microsoft.com/graph/outlook-immutable-id
- [get-mime] https://learn.microsoft.com/graph/outlook-get-mime-message
- [send-mime] https://learn.microsoft.com/graph/outlook-send-mime-message
- [move] https://learn.microsoft.com/graph/api/message-move
- [throttling] https://learn.microsoft.com/graph/throttling
- [limits] https://learn.microsoft.com/graph/throttling-limits
- [notifications] https://learn.microsoft.com/graph/change-notifications-overview
