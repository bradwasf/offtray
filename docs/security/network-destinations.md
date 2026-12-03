# Network destinations

Every network connection Offtray's software makes, and why. If you observe a
connection that is not on this list, that is a bug: please report it
([`SECURITY.md`](../../SECURITY.md)).

## `offtray-server`

| Destination                                   | When                                                              | Why                                                          |
| --------------------------------------------- | ----------------------------------------------------------------- | ------------------------------------------------------------ |
| The IMAP and SMTP hosts of accounts you added | While syncing, on actions, when sending, during "test connection" | Your mail. Hosts come from a preset or from what you entered |
| Your system's DNS resolver                    | Before connecting to a configured mail host                       | Name resolution (the system resolver)                        |
| `oauth2.googleapis.com` (HTTPS)               | Gmail accounts only: token exchange, refresh, revocation          | OAuth with your own Google client                            |
| `gmail.googleapis.com` (HTTPS)                | Gmail accounts only: sync, actions, sending                       | The Gmail API                                                |
| Your local model server (loopback HTTP only)  | Local AI only, off by default: on "Test connection" and AI clicks | [Local AI](../features/local-ai.md): the address in Settings |
| Push services (HTTPS), see the note below     | Only after you turn notifications on for a device; on new mail    | "New email" Web Push to that device (opt-in)                 |
| `login.microsoftonline.com` (HTTPS)           | Microsoft accounts only: token exchange and refresh               | OAuth with your own Microsoft Entra app                      |
| `graph.microsoft.com` (HTTPS)                 | Microsoft accounts only: sync, actions, sending                   | Microsoft Graph                                              |

Notes:

- Google endpoints are contacted only when a Gmail account exists or is being
  added. Removing a Gmail account revokes its token at
  `oauth2.googleapis.com` (best effort). A build cannot point the adapter
  anywhere else: test endpoints exist only in test builds
  (`crates/offtray-server/tests/gmail.rs` checks this).
- Microsoft endpoints are contacted only when a Microsoft account exists or
  is being added. Removing a Microsoft account contacts nothing: Microsoft
  has no revocation endpoint for a public client, so the tokens are deleted
  locally and you remove the app's consent yourself (see
  [the Microsoft guide](../providers/microsoft.md)). A build cannot point the
  adapter anywhere else (`crates/offtray-server/tests/graph.rs` checks this).
  Graph's `nextLink`/`deltaLink` URLs are followed only after checking they
  point at `graph.microsoft.com`; redirects are never followed.
- `accounts.google.com` is the consent page. Offtray builds the link; **your
  browser** opens it, the server does not connect to it.
- Gmail endpoints are constants in the code; no URL from a response is ever
  used and redirects are never followed.
- Demo mode makes no outbound connections.
- **Local AI is off by default.** When the owner turns it on, the server
  connects only to the model server address in Settings, which must be a
  loopback address (`127.x.y.z`, `[::1]`, or `localhost` without a DNS
  lookup); the connected peer is checked to be loopback, redirects are not
  followed and there is no fallback. Nothing is sent without a click.
- **Push services** (opt-in, Settings › Notifications): `*.push.apple.com`,
  `fcm.googleapis.com`, `updates.push.services.mozilla.com` and
  `*.notify.windows.com`, and only the one a subscribed browser chose. The
  allowlist is `ALLOWED_PUSH_HOSTS` in `crates/offtray-push/src/endpoint.rs`;
  any other address, an IP literal or a name resolving to a non-public
  address is refused. They see when a notification is sent, its (fixed)
  size, the subscription address and the server's IP address, never mail
  content. See [`docs/features/notifications.md`](../features/notifications.md).
- **Update checks are off** (`updateChecks: false` by default) and there is no
  update-check code. No telemetry, analytics, crash reports or phone-home.
- Inbound: the server only listens (loopback by default, or the address you
  configure).

## The web UI (in your browser or the desktop app's webview)

| Destination                         | When                                                                                 |
| ----------------------------------- | ------------------------------------------------------------------------------------ |
| Your Offtray server's origin        | Always: same-origin `/api/v1` and the event stream                                   |
| Hosts of remote images in a message | Only after you choose "Load images" for that message                                 |
| A link's destination                | Only after you click it and confirm the destination dialog; it opens in your browser |
| `accounts.google.com`               | Only when you click the sign-in link while adding a Gmail account                    |
| `login.microsoftonline.com`         | Only when you click the sign-in link while adding a Microsoft account                |

The UI uses system fonts and bundled assets: no CDN, no remote fonts, no
analytics. The desktop app enforces this with a content rule list that blocks
every request except its server's origin (plus `https:` images while "Load
images" is on).

## The desktop app

| Destination                     | When                                                                 |
| ------------------------------- | -------------------------------------------------------------------- |
| `127.0.0.1:<port>`              | Host mode: the local server                                          |
| The server address you entered  | Client mode: `GET /api/v1/meta` to check it, then the UI             |
| Your default browser / mail app | Only through an explicit click on a link (`http`, `https`, `mailto`) |

No auto-update. Notarization (when signed builds exist) happens at build
time, not in the app.

## Mail content that would trigger requests

Hostile mail tries to make clients fetch tracking URLs (images, CSS, fonts,
prefetch hints, forms). The sanitizer removes them, the reader frame's CSP
blocks them, and the test fixtures include sentinel URLs under
`sentinel.invalid` that must never be requested. Previews, search results,
notifications and quoted text never cause network requests.
