# Outlook.com, Hotmail, Live and Microsoft 365

Connect Outlook.com or Microsoft 365 with your own Microsoft Entra app registration.

## Bring your own Microsoft Entra app

Offtray never operates an app registration or broker. Each owner registers
one in Microsoft Entra, so the consent you give is to your own app. It is a
**public client**: there is no client secret to create, store or leak.
Offtray **never asks for your Microsoft password**; you sign in on
Microsoft's page in your browser.

1. Sign in to the [Microsoft Entra admin center](https://entra.microsoft.com)
   and open **Identity > Applications > App registrations > New
   registration** ([Microsoft's guide](https://learn.microsoft.com/entra/identity-platform/quickstart-register-app)).
   A personal Microsoft account can register apps too.
2. **Name**: anything, for example "Offtray (personal)".
3. **Supported account types**, and the matching choice in Offtray:

   | In Entra                                                       | In Offtray ("Supported account types")                           | Tenant sent      |
   | -------------------------------------------------------------- | ---------------------------------------------------------------- | ---------------- |
   | Personal Microsoft accounts only                               | Personal Microsoft accounts (Outlook.com...)                     | `consumers`      |
   | Accounts in any organizational directory                       | Work or school accounts                                          | `organizations`  |
   | Accounts in any organizational directory and personal accounts | Both                                                             | `common`         |
   | Accounts in this organizational directory only (single tenant) | Only my organization: Directory (tenant) ID or a verified domain | the ID or domain |

4. **Redirect URI**: platform **Mobile and desktop applications** (public
   client). Not "Web" (Microsoft would then expect a secret, error
   `AADSTS7000218`) and not "Single-page application" (`AADSTS9002327`).
   Offtray shows the URI to register before you start:
   - Signing in on the server's own machine, including the desktop app: the
     server reports `http://127.0.0.1:<port>/api/v1/oauth/callback`.
     Microsoft ignores the port of a `127.0.0.1` redirect URI when matching,
     so register **`http://127.0.0.1/api/v1/oauth/callback`** without a port
     and a port that changes between launches does not matter
     ([redirect URI rules](https://learn.microsoft.com/entra/identity-platform/reply-url)).
     The admin center's form does not accept `http://127.0.0.1`: open the
     app's **Manifest** and add the URI to `publicClient.redirectUris`, then
     save. Use `127.0.0.1`, not `localhost`.
   - Signing in from another device through your registered HTTPS origin:
     add the exact URI the server reports, for example
     `https://<your-registered-origin>/api/v1/oauth/callback`, under the same
     platform.
5. **API permissions** (optional for personal accounts, which consent at
   sign-in): add the delegated Microsoft Graph permissions `Mail.ReadWrite`,
   `Mail.Send`, `User.Read` and `offline_access`. In an organization that
   does not let users consent to apps, an administrator must **grant admin
   consent** for them
   ([admin consent](https://learn.microsoft.com/entra/identity/enterprise-apps/grant-admin-consent)).
6. Copy the **Application (client) ID** from the app's Overview into
   Offtray's add-account form, choose the same account types, and continue.
   Do not create a client secret; Offtray refuses one.

## Permissions, and why

| Permission (delegated) | Why                                                       |
| ---------------------- | --------------------------------------------------------- |
| `Mail.ReadWrite`       | read mail and folders, sync, flags, moves, copies, drafts |
| `Mail.Send`            | send mail                                                 |
| `User.Read`            | read the mailbox address the account is keyed by          |
| `offline_access`       | a refresh token, so sync works without you present        |

Nothing else is requested: no `openid`/`profile`, no shared-mailbox or
mailbox-settings permissions. `Mail.ReadWrite` would technically allow
permanent deletion; the adapter never calls it, and the tests check that.

PKCE (S256) and a 256-bit `state` protect the flow; pending authorizations
live in memory and expire after 30 minutes. Tokens stay on the server, in
the secret store.

## How the adapter behaves

- Folders model with native threads (`conversationId`). Message ids are
  immutable (`Prefer: IdType="ImmutableId"`), so moves keep them.
- **Done** moves to the Archive folder (unavailable when the mailbox has
  none), **trash** moves to Deleted Items (never a permanent delete),
  **spam** moves to Junk Email, restore moves to the Inbox.
- Per-folder delta sync. The delta link is stored only together with the
  changes it covers. An expired delta token makes the engine resync safely.
  No push: Graph change notifications need a public HTTPS webhook, so the
  engine polls.
- Sending uses `sendMail` with the MIME message on a fresh connection and is
  never retried when the outcome is unknown. Microsoft saves the Sent Items
  copy. Messages above about 3 MB cannot be sent yet.
- Throttling: at most four requests in flight per mailbox, a request budget
  per minute, and `Retry-After` on 429 and 503 is honoured.
- The adapter talks only to `login.microsoftonline.com` and
  `graph.microsoft.com` over HTTPS; the sign-in page opens in your browser.
  Graph's paging links are followed only after checking they point at
  `graph.microsoft.com`. Redirects are never followed. National clouds are
  not supported.

## Removing an account and revoking access

Microsoft has no endpoint that revokes a public client's refresh token, so
removing the account in Offtray deletes its tokens from the secret store and
contacts nothing. To remove the app's access at Microsoft as well:

- personal accounts: <https://account.live.com/consent/Manage>;
- work or school accounts: <https://myapps.microsoft.com> (or an
  administrator removes the enterprise application).

## Sign-in and token problems

| Symptom                                      | Likely cause                                                                                      |
| -------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `AADSTS50011` (redirect URI mismatch)        | The URI is not registered, or registered under another platform; register it as shown in step 4   |
| `AADSTS7000218` / `AADSTS700025`             | Registered as "Web" (a confidential client); use "Mobile and desktop applications"                |
| `AADSTS9002327`                              | Registered as "Single-page application"; use "Mobile and desktop applications"                    |
| `AADSTS700016`                               | Wrong Application (client) ID, or the app does not exist in the chosen tenant                     |
| `AADSTS50020` / `AADSTS9002331`              | The account type does not match the app's supported account types or the tenant chosen in Offtray |
| `AADSTS65001`, `AADSTS90094`, consent denied | Consent missing; in an organization, an administrator may have to grant admin consent             |
| `AADSTS53003`                                | Blocked by a Conditional Access policy                                                            |
| `invalid_grant` later on                     | Consent removed, password changed, or the refresh token unused for 90 days; sign in again         |
| `MailboxNotEnabledForRESTAPI`                | An on-premises Exchange mailbox or one without an Exchange Online licence: not supported          |

After `invalid_grant` the adapter stops sending requests for that account
until you sign in again: **Re-authorise** in Settings > Accounts runs the
sign-in again (with the same or a new app registration) and keeps the
account's local data. Microsoft must authorise the same mailbox; a sign-in to
another Microsoft account is refused and changes nothing.

## Known limits

Messages above about 3 MB cannot be sent or saved as drafts. No
server-side search, folder creation, send-as, shared mailboxes or push.
National clouds are not supported.
