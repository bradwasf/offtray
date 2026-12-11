# Gmail and Google Workspace

**Status:** the Gmail API adapter (`crates/offtray-provider-gmail`) is
`fixture-tested`: every code path runs against an in-process fake of the Gmail
API and Google's OAuth endpoints, and it passes the shared conformance suite.
**It has never been tested against Google.**

The adapter is part of `offtray-server` (the default-on `gmail` feature):
the server offers the OAuth start, the redirect URI and the callback, creates
the account, and revokes the token at Google (best effort) when you remove
the account. That path is tested end to end at the Rust level, with the real
engine against the fake Gmail API (`crates/offtray-server/tests/gmail.rs`). It
is **not** covered by the browser test suites. In the desktop app, the smoke
test covers the flow up to Google: the real UI's add-account form, the
consent link handed to the app through the bridge, and Google's redirect
(a declined consent) from outside the app to the sandboxed server's loopback
callback. A real consent and the token exchange have not been tested.

The authoritative reference, with sources, is
[`crates/offtray-provider-gmail/README.md`](../../crates/offtray-provider-gmail/README.md).

## Bring your own Google OAuth client

Offtray never operates an OAuth client or broker. Each owner creates one in
their own Google Cloud project, so the consent you give is to your own app.
Summary of the steps in the crate README (Google's current console, "Google
Auth platform"):

1. Create or pick a Google Cloud project and **enable the Gmail API**.
2. **Branding**: an app name (for example "Offtray (personal)") and your
   support address.
3. **Audience**:
   - _Personal_ (if offered when you set the project up): only the Google
     account that created the app can authorize; Google documents that such
     apps need no verification and are not subject to the 7-day test-user
     expiry. The choice cannot be changed later.
   - _Internal_ (Google Workspace): only users of your organization.
   - _External_ in **Testing**: add yourself as a test user (up to 100). Google
     shows a warning before consent, and **authorizations by test users
     expire 7 days after consent**: the refresh token stops working and you
     must sign in again.
4. **Clients > Create Client**:
   - **Desktop app** when you complete sign-in on the server's own machine,
     including the Offtray desktop app. No redirect URI is registered;
     Offtray uses the loopback form
     `http://127.0.0.1:<port>/api/v1/oauth/callback` that the server reports,
     and Google accepts any port for it, so a port that changes between
     launches does not matter.
   - **Web application** when you complete sign-in from another device through
     your registered HTTPS origin; add the exact URI the server reports, for
     example `https://<your-registered-origin>/api/v1/oauth/callback`, under
     Authorized redirect URIs.
5. Copy the client ID (and secret, if shown) into Offtray's add-account form.
   Offtray keeps them only in the secret store.
6. Expect Google's "hasn't verified this app" warning for an unverified
   External app; continue only because the app is your own.

## Scope: `gmail.modify` only

The consent URL requests exactly one scope,
`https://www.googleapis.com/auth/gmail.modify`: read, compose, send and
organize mail, without permanent deletion. `https://mail.google.com/` is never
requested, and the adapter has no code path to permanent deletion; trash and
archive are label changes. A grant without `gmail.modify`, or without a
refresh token, is refused and revoked, with an explanation.

PKCE (S256) and a 256-bit `state` protect the flow; the client secret is never
put in a URL; pending authorizations live in memory and expire.

## Restricted scope: personal use versus distribution

`gmail.modify` is a **restricted** scope. For an app only you (or people you
know, as test users) use, Google documents that verification is not required
in Testing, for Internal apps and for Personal-mode apps. An app offered to
the public with a restricted scope needs Google's OAuth verification, and apps
that store restricted-scope data on servers must also pass a security
assessment, renewed at least every 12 months. This is why Offtray does not
ship a shared client: every owner uses their own. This is a summary of
Google's pages, not legal advice; Google's policies decide what applies to
your project.

## How the adapter behaves

- Labels model with native threads; Done removes the `INBOX` label. Copy is not
  offered; adding a label is the equivalent.
- Incremental sync through Gmail history; no push (Gmail push needs Cloud
  Pub/Sub, which is out of scope), so the engine polls every 5 minutes.
- Sending uses `messages.send` on a fresh connection and is never retried when
  the outcome is unknown. Gmail saves the Sent copy itself.
- "Send as" aliases that Gmail reports as verified can be used.
- The adapter talks only to `oauth2.googleapis.com` and `gmail.googleapis.com`
  over HTTPS; the consent page at `accounts.google.com` opens in your browser.
  Redirects are never followed.

## Token problems

| Symptom                                  | Likely cause                                                                                                                      |
| ---------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| Sign-in fails about a week after consent | External app in Testing: test-user authorizations expire after 7 days. Sign in again, or use Personal / In production             |
| `invalid_grant` at any time              | Access removed in your Google Account, a password-related revocation, or more than 100 refresh tokens for this account and client |
| `admin_policy_enforced`                  | A Workspace administrator restricted Gmail for untrusted apps; they can mark your client ID as trusted                            |
| `accessNotConfigured`                    | The Gmail API is not enabled in the client's project                                                                              |
| No refresh token                         | Remove the app under Google Account > Security > Third-party apps, then sign in again                                             |

After `invalid_grant` the adapter stops sending requests for that account
until you sign in again: **Re-authorise** in Settings > Accounts runs the
sign-in again (with the same or a new OAuth client) and keeps the account's
local data. Google must authorise the same address; a sign-in to another
Google account is refused and changes nothing.

## Known limits

Not live-tested; some fake behaviour is assumed from documentation (listed in
the crate README). Messages over 25 MiB cannot be sent (the media upload
endpoint is not used). No server-side search, label creation or push.
