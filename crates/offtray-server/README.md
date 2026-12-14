# offtray-server

The single standalone `offtray-server` executable: the command line, the
composition root (storage, security, engine, providers), the HTTP API with its
event stream, the embedded web UI, and the stdio protocol with the desktop
app. This is what people self-host.

```text
offtray-server init        # data directory, keys, configuration
offtray-server run         # the server (loopback by default)
offtray-server setup-code  # a new one-time sign-in code on the console
offtray-server doctor      # check an installation, redacted report
offtray-server backup --out DIR
offtray-server healthcheck # is the local server answering? exit 0 or 1
offtray-server backup --out DIR [--recipient PUB]   # or one encrypted file with --recipient
offtray-server restore --from PATH [--dry-run] [--replace]
offtray-server backup-key --private-out FILE --public-out FILE
offtray-server version
offtray-server desktop-host  # started by the desktop app only
```

Every command has `--help`. Secrets are never read from arguments or the
environment.

## Quick start

```sh
offtray-server init                 # creates ~/Library/Application Support/app.offtray.server
                                    # (macOS) or ~/.local/share/offtray, keys and offtray.toml
offtray-server run                  # on a terminal, prints: Owner setup code: XXXX-XXXX-XXXX-XXXX-XXXX
open http://127.0.0.1:8484          # enter the code: you are the owner
```

A demo with two synthetic accounts (personal mail on a labels model, work
mail on a folders model), no real provider involved:

```sh
offtray-server init --data-dir /tmp/offtray-demo --key-files --demo
offtray-server run --data-dir /tmp/offtray-demo
```

## Commands

### `init [--data-dir DIR] [--key-files] [--key-dir DIR] [--keychain-service NAME] [--listen ADDR:PORT] [--allow-non-loopback] [--demo]`

Creates the data directory (0700), three independent 256-bit keys (database
key, blob key, server secret) through `offtray-security`'s `KeyMaterial`, and
a commented `offtray.toml` (0600) in the data directory. Never overwrites: an
existing configuration, a non-empty data directory, existing key files or
existing Keychain items stop it before anything is written.

- macOS default: the keys are generic passwords in the login keychain, service
  `app.offtray.server` for the default data directory (a per-directory suffix
  for others, so two installations never share keys).
- `--key-files` (and always on Linux): `database.key`, `blob.key`,
  `server-secret.key` and `secret-store.key` (32 raw bytes, 0600) in a 0700
  directory **outside** the data directory, by default the sibling
  `<data-dir>.keys`. The path is printed; back it up separately.

### `run [--config FILE] [--data-dir DIR] [--listen ADDR:PORT] [--allow-non-loopback] [--tls-cert FILE --tls-key FILE] [--origin URL]... [--relying-party-id NAME] [--demo] [--demo-fixture FILE] [--web-root DIR] [--log LEVEL]`

Headless mode. Listens on `127.0.0.1:8484` unless configured otherwise. A
non-loopback address needs `--allow-non-loopback` (or `allow_non_loopback =
true`) **and** prints a warning; it never relaxes any guard. With
`--tls-cert/--tls-key` the listener speaks HTTPS through `offtray-tls`'s
server configuration (TLS 1.3 only, `X25519MLKEM768` preferred).

While nobody owns the server, it mints an **owner setup code**. When stderr
is a terminal it is printed there with one sentence on what to do. When it is
not (a service manager, whose logs other accounts may read: security review
F-07), the code is **not printed**: it is written to `<data-dir>/setup-code.txt`
(0600, replaced at every start) and only that path is printed. The file is
deleted once the code was used (and at a start that finds the server owned). `--origin` (repeatable) and
`--relying-party-id` register HTTPS origins at first start, so the very
first enrolment can happen through a proxy such as Tailscale Serve; later
changes are made in the UI (Settings > Hosting). `--demo` creates the two mock
accounts when the database has none. SIGINT/SIGTERM stop it gracefully.

`--demo-fixture FILE` is **test data only** (the end-to-end suite uses it):
together with `--demo` it delivers the synthetic messages of a fixture pack
(`fixtures/*.json`, `messages[].rawBase64`, e.g. `hostile-html.json`) into the
personal demo account through the mock provider, once (idempotent by
Message-ID), and makes a demo send whose subject contains `[e2e:uncertain]`
report an uncertain outcome (to exercise "delivery uncertain"). It is refused
without `--demo`, is not a configuration key or an API option, and never
touches a real provider.

### `setup-code`

Before the owner enrolled: a new owner setup code (24 h; the previous one stops
working). Afterwards: a **pairing code** (10 min) that signs in one device.
That is the console's way back in for whoever controls the machine; it works
while the server runs (the store is shared between processes). Like `run`, it
prints the code only on a terminal; otherwise it writes `setup-code.txt` in
the data directory (0600) and prints where (the file is deleted once a code
was redeemed). A session signed in with a console pairing code counts as a
fresh sign-in (the console proves local presence).

### `doctor [--backup DIR]`

Checks modes of the configuration, data and key directories and files, that
the keys are available, that the database file has no plaintext header, opens
with the keys and passes an integrity check, that the secret store opens, the
listen address, the TLS files and the configured origins. With `--backup DIR`
it also checks a backup: directory mode, encryption, that it opens with this
installation's keys and passes an integrity check (on a private temporary
copy: the backup is not modified), and that its attachment files are there.
Prints a report with paths and outcomes, never key material; exits 1 when
something fails.

### `backup --out PATH [--recipient PUBLIC_KEY]`

A consistent, encrypted snapshot (storage's `VACUUM INTO` plus the encrypted
blob files it references, and an authenticated manifest) into a new or empty
directory outside the data directory, while the server runs. It opens only
with the same keys. With `--recipient`, `PATH` is a new file instead: the
same backup packed and encrypted to an X-Wing recipient key
(`offtray_security::crypto::recipient_stream`), staged in a private
directory beside `PATH`, written to a partial file and linked into place
without overwriting. The summary it prints says what is **not** included and
why: the keys (kept apart from the data on purpose; the backup is useless
without them) and the provider credentials (`secrets.json` and
`secret-store.key` for key-file installs, the Keychain otherwise): back both
up separately. `restore --dry-run` or `doctor --backup DIR` checks it.

Scheduled backups (`[backup]` in `offtray.toml`, `commands/scheduled.rs`):
one timer armed for the next due time, computed from the newest entry so
restarts neither skip nor repeat; the work on the utility-QoS blocking pool;
retention removes only entries named `offtray-backup-<UTC time>[.otbk]`
beyond `keep`; failures are logged without paths and retried after
`min(interval, 1 h)`.

### `backup-key`

Generates an X-Wing key pair; writes the private key sealed with a
passphrase (Argon2id + AES-256-GCM, 0600, `create_new`) and the public key
(0644). The passphrase (at least 12 characters) is asked twice on the
terminal or read from `--passphrase-fd N`. Prints the paths and the
fingerprint, never the key.

### `restore --from PATH`

Resolves the target (an existing installation, or on a new machine
`--data-dir` with `--key-dir` or `--keychain-service`), takes the
installation lock (`server.lock`, `flock`; refused while a server runs; the
desktop host takes the same lock), stages the backup beside the data
directory (0700), verifies it (manifest HMAC, every file; for `.otbk` the
recipient fingerprint before the passphrase, then every segment), prints a
preview, refuses a newer schema, opens the staged copy with `Store::open`
(migrations, encryption and integrity checks), stops there with `--dry-run`,
refuses an occupied data directory without `--replace`, renames it aside
with it, moves the staged files in, carries over `offtray.toml` and
`secrets.json`, tightens modes, and on a new machine writes a configuration.
Credentials are never restored; the summary says how to re-authorise.

### `healthcheck [--config FILE] [--data-dir DIR] [--port PORT] [--timeout SECONDS]`

For container health checks and service managers (the container image has
no shell and no `curl`). Sends one `GET /healthz` to the configured listener
over loopback (an unspecified bind address such as `0.0.0.0` or `::` is
probed on `127.0.0.1` or `::1`; `Host` is always `127.0.0.1:<port>`, which the
Host allowlist admits) and exits 0 on `200 {"status":"ok"}` or `429` (the
pipeline answered; only the probe was rate limited), 1 otherwise. `--port`
alone probes that port without reading any configuration. With the built-in
HTTPS listener it only opens a TCP connection: the certificate names the
owner's host, not loopback, and verification is never turned off. One
connection, a total deadline (3 s by default, 1 to 60), at most 4 KiB read.
Reads neither the keys nor the database; prints one line with the outcome
and the probed address (`src/commands/healthcheck.rs`).

### `desktop-host`

The desktop app's sidecar; see "Desktop host mode".

## Configuration (`<data-dir>/offtray.toml`)

| Key                                 | Default                     | Meaning                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------------------- | --------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `data_dir`                          |                             | Absolute path of the data directory                                                                                                                                                                                                                                                                                                                                                                                           |
| `keys.source`                       | `keychain` (macOS), `files` | Where the three keys live                                                                                                                                                                                                                                                                                                                                                                                                     |
| `keys.key_dir`                      | `<data_dir>.keys`           | Key files; must be outside `data_dir`                                                                                                                                                                                                                                                                                                                                                                                         |
| `keys.keychain_service`             | `app.offtray.server`        | Keychain service of the keys; provider credentials use `<service>.secrets`                                                                                                                                                                                                                                                                                                                                                    |
| `listen.address`                    | `127.0.0.1:8484`            | Listen address                                                                                                                                                                                                                                                                                                                                                                                                                |
| `listen.allow_non_loopback`         | `false`                     | Required for any other address                                                                                                                                                                                                                                                                                                                                                                                                |
| `listen.tls_cert`, `listen.tls_key` | unset                       | PEM chain and key for built-in HTTPS                                                                                                                                                                                                                                                                                                                                                                                          |
| `access.origins`                    | `[]`                        | HTTPS origins registered at first start (`https://host[:port]`)                                                                                                                                                                                                                                                                                                                                                               |
| `access.relying_party_id`           | unset                       | WebAuthn RP ID for those origins (enables passkeys)                                                                                                                                                                                                                                                                                                                                                                           |
| `access.trusted_proxies`            | `[]`                        | Exact addresses of reverse proxies in front of the server (e.g. `["127.0.0.1"]` for Tailscale Serve or a local proxy). Only for requests from these addresses is the client address taken from `X-Forwarded-For` (right-most untrusted entry), and only for **rate limiting**: never for authentication, the scheme, or the Host/Origin guards. Without it, every client behind a proxy shares the proxy's rate-limit buckets |
| `server.demo`                       | `false`                     | Demo accounts when there are none                                                                                                                                                                                                                                                                                                                                                                                             |
| `server.log`                        | `normal`                    | `quiet`, `normal` or `debug` (stderr)                                                                                                                                                                                                                                                                                                                                                                                         |
| `server.web_root`                   | embedded                    | Serve the UI from a directory (development)                                                                                                                                                                                                                                                                                                                                                                                   |

Unknown keys are refused. Command-line flags override the file.

## File layout and permissions

```text
<data-dir>/                0700
  offtray.toml             0600  configuration (no secrets)
  mail.db, -wal, -shm      0600  SQLCipher database (offtray-storage)
  blobs/                   0700  AES-256-GCM blob store
  secrets.json             0600  provider credentials, AES-256-GCM (key-file installs only)
  setup-code.txt           0600  the console code when stderr is not a terminal; deleted once used
<data-dir>.keys/           0700  (key-file installs)
  database.key blob.key server-secret.key secret-store.key   0600, 32 raw bytes each
```

Keychain installs keep the keys as `database-key`, `blob-key`, `server-secret`
under the service, and provider credentials under `<service>.secrets`.

## Security model

Loopback is not a trust boundary. Every request, on every listener, goes
through one pipeline (`src/http/mod.rs` `outer`, then `src/http/dispatch.rs`);
no route can skip a step:

1. **Host allowlist** (DNS-rebinding defence), on every path including
   `/healthz` and static files: `127.0.0.1:<port>` / `localhost:<port>` or a
   registered origin's host (`HostPolicy` from `offtray-security`, rebuilt
   when the host configuration changes). Anything else is `403 forbidden`.
   The request target must be in origin form (`/path?query`): an
   absolute-form (`GET http://other.example/ HTTP/1.1`) or authority-form
   target is `400 validation_failed`, so no URI authority can disagree with
   the checked `Host` (security review I-2).
2. **Forwarded and proxy identity headers are ignored** (`X-Forwarded-*`,
   `Forwarded`, `X-Real-IP`, `Remote-User`, ...) for everything but one
   thing: when the request comes from an address listed in
   `access.trusted_proxies`, the rate-limit key is the client address from
   `X-Forwarded-For` (`decide_forwarded`, right-most untrusted entry). Never
   authentication, never the Host/Origin guards (security review F-05).
   **Trade-off (I-8):** trusting `127.0.0.1` (the setting for Tailscale Serve
   or a local proxy) also lets any local process choose its own key with that
   header. A claimed key can only _split_ the limits per claimed client:
   every request still counts against the global buckets and the global
   anonymous ceiling, so guessing stays bounded (tested). The right-most-entry
   rule is only as good as the proxy's appending behaviour.
3. **Origin**: required and exact on every non-GET/HEAD request; on the event
   stream `Origin` or `Sec-Fetch-Site: same-origin` is required; on other GETs a
   foreign `Origin` or a cross-site `Sec-Fetch-Site` is refused. The OAuth
   callback alone is exempt (a top-level navigation from the provider,
   authenticated by its single-use state). `403 origin_rejected`.
4. **Rate limits**: every public route (auth presets of `offtray-security` per
   client and global; a general limiter for `/meta`, `/healthz` and the OAuth
   callback) and the expensive session routes per session (search, account
   test/create, OAuth start, actions with a bulk cost, uploads, pairing
   codes). `429 rate_limited` with `retryAfterSeconds` and `Retry-After`.
   Requests to public routes also need a slot of the anonymous in-flight
   budget (security review F-11, F-12). The slot is taken only once the
   request body has arrived and is held while the handler runs (milliseconds
   on every public route), so a slow body never holds one. 32 slots: 24
   shared, at most 4 per client network, and 8 reserved for networks holding
   no slot. **Guarantee:** a request from a network that holds no slot is
   refused only when all 24 shared slots are held (at least 6 networks at 4
   each) _and_ each of the 8 reserved slots is held by a different further
   network, all with handlers running at that moment; fewer than 14
   simultaneously active networks can never deny a fresh network, and a
   network can hold at most 4 of the 32 slots (an eighth). Whatever key a
   request claims, the total never exceeds 32.
   **Client network** (every per-client limit: rate limits, this budget,
   connection admission): an IPv4 address as it is, an IPv6 address by its
   /64 (one host can claim any address in its /64), IPv4-mapped IPv6
   addresses as IPv4; the peer's, or the forwarded client's behind a
   configured trusted proxy (normalised the same way).
   **Residual:** an attacker controlling a very large number of distinct
   IPv4 addresses or /64s on the owner's private network (or, with
   `trusted_proxies = ["127.0.0.1"]`, a local process forging keys) can still
   degrade anonymous routes (sign-in, setup, pairing, recovery, OAuth
   callback) while the global rate limits hold; signed-in sessions are
   unaffected.
5. **Session: two credentials** (security review F-02). The cookie
   (`offtray_session`, or `__Host-offtray_session` with `Secure` on a
   registered HTTPS origin; `HttpOnly`, `SameSite=Strict`, `Path=/`, never
   `Domain`) **and** the session token in `X-CSRF-Token` (the header keeps
   its name; exactly once) on **every** session route, GET, attachment
   downloads and the event stream included. Browser cookies are not
   isolated by port, so every other service on `127.0.0.1` that the owner's
   browser visits sees the loopback cookie; it is worthless alone. The token
   is issued only in the `SessionInfo` of a sign-in (`enroll`,
   `passkeyLoginVerify`, `recoverySignIn`, `desktopExchange`) and of a
   passkey registration (rotation); `GET /auth/session` needs it like every
   other route, so a cookie-only request cannot obtain it. Missing, wrong,
   foreign or repeated: `401 unauthenticated`. Absolute expiry (30 days),
   idle timeout (7 days) and revocation are checked on every request.
   Headless owners should still prefer the registered HTTPS origin
   (`__Host-` cookie, nothing shared with other loopback services).
6. **Body**: per-route size limits (declared length refused before reading;
   streamed bodies cut off as soon as they exceed), a total read deadline
   (5 s on public routes; 15 s; 60 s for large drafts; 120 s for uploads,
   which need a session),
   `application/json` required for JSON bodies. `413`, `400`.
7. **Handler** under a timeout (30 s; account test/create 90 s; bodies,
   attachments and uploads 120 s; a local AI task 180 s; the event stream
   none). Inputs are validated
   with the contract types and `validate()`; validation errors carry field
   paths, never values. Engine errors map to their code; unknown failures are
   `500 internal` with nothing leaked.

Connections (security review F-03, F-11, F-12, M-1 and the re-verification
follow-up): at most 256 (64 in desktop host mode), 64 per client network and
128 per wider network (an IPv4 /24, an IPv6 /48), so one site cannot fill the
table. The wider network's cap counts only connections that never carried a
signed-in request, so a household's signed-in devices do not use up its
share, and it is twice the per-network cap, so one address cannot fill its
/24 (or one /64 its /48) and keep the other devices of that network out. A
network at its own cap can only displace **its own** oldest
connection that never carried a signed-in request, never another network's
(otherwise the newcomer is refused). At a wider network's cap a newcomer can
only displace a connection of that wider network: an idle one older than
5 s if there is one; otherwise the busiest network of that wider network
pays with its newest idle young connection, but only if it holds at least
two more unauthenticated connections than the newcomer's network (so it is
still the busier one after the swap, and two networks never trade young
connections back and forth); otherwise the newcomer is refused. An attacker
on the owner's LAN or in its ISP's /24 or /48 with one or a few addresses
therefore pays for the owner's connections with its own. At the global cap, a
newcomer whose network already holds strictly more unauthenticated
connections than any other is refused; otherwise an idle connection that
never carried a signed-in request and is older than 5 s is closed (the
busiest wider network's and network's first, oldest first). Failing that, a
wider network other than the newcomer's that holds more than a quarter of the
table (64) gives up its newest idle connection, so two wider networks at
their cap cannot fill the table and refuse everyone else; one address never
holds more than a quarter, so this never makes an owner's network pay. When
there is none (every other connection is signed in, has an anonymous request
in flight, or was accepted in the last 5 s) the newcomer is refused rather
than closing a young connection: a connection that is admitted keeps 5 s to send
its first request, and an owner in the middle of signing in is not closed.
Under a churn from many networks faster than 256 connections per 5 s, some
new connections (the owner's too) are therefore refused, but connections
past 5 s keep freeing room, so a retry gets in and then stays. Signed-in
connections are never closed to make room. Behind a
reverse proxy (Tailscale Serve included) every client arrives from the
proxy's address, so these per-network rules see one client: **the proxy must
limit connections itself**. 10 s to send
request headers, which hyper also applies to the idle time between keep-alive
requests; 10 s for the TLS handshake; the body deadline above. The event
stream is a response, so these read timeouts do not end it; it stays bounded
per session (4) and in total (64). No CORS: no `OPTIONS` route, no
`Access-Control-*` header on any response. Unknown `/api/*` paths and wrong
methods on API paths are JSON `404 not_found`.

### Sign-in

- **Owner setup**: to the console only (terminal, or the 0600 file), 20
  characters (100 bits), 24 h, single use. The first successful enrolment
  makes the server owned; setup codes are never accepted again (a
  setup-format code after that answers `409 conflict`).
- **Pairing codes**: minted by a signed-in device with a recent sign-in (or
  `setup-code` on the console), 12 characters (60 bits), 10 min, one active
  at a time. Cancelling deletes them. Wrong, used or expired codes are `401`.
- **No lockout** (security review F-06): wrong guesses never burn a code or
  lock the bootstrap secret; that only gave an attacker a way to deny the
  owner sign-in. Guessing is bounded by the rate limits instead: the global
  enrolment bucket allows 20 attempts, then one per 15 s, so a pairing code's
  10 minutes allow at most about 60 guesses against 2^60 values (success
  probability below 1e-16), and a setup code's 24 hours about 5 780 against
  2^100. Codes stay single use, expire, and are compared in constant time.
  The UI's countdown follows `429 rate_limited` only.
- **Passkeys** (WebAuthn through `PasskeyManager`, `webauthn-rs`): only on a
  registered HTTPS origin with a relying-party ID; elsewhere the passkey routes
  answer `412 precondition_failed`. Registration rotates the session (new
  token, id and session token, returned in the response as
  `PasskeyRegistration.session`; the sign-in time is kept). Registration
  needs a recent sign-in. Ceremony state stays in memory (a restart means
  the user retries). Changing the RP ID deletes the passkeys registered under
  the old one, records how many in the security log and logs a warning.
- **Recovery codes**: 10 codes, shown once, stored as hashes, single use;
  regenerating invalidates the previous set.
- **Desktop bootstrap**: the per-launch secret from `init` (256 bits),
  single use, rate limited, never locked by wrong attempts; creates a
  `desktop` session and **revokes every earlier `desktop` session** (security
  review I-9). Desktop sessions come only from bootstrap exchanges; the app
  makes exactly one per server start (the secret is single use) and opens a
  new window for each session (`apps/desktop/README.md`, "a server restart
  means a new token, so a new webview"), so the earlier ones belong to dead
  app instances and no live window is signed out. Desktop sessions stay
  exempt from the re-authentication rule: they are renewed at every launch.
- **Fixation**: every sign-in creates a new token; a token the client brings is
  never adopted, and a valid session presented while signing in again is
  revoked.

Codes are case-insensitive and ignore `-` and whitespace.

### Sensitive changes (re-authentication rule)

Changing the host configuration, regenerating recovery codes, registering
or deleting a passkey, **minting a pairing code**, removing an account,
**pointing local AI at another endpoint or turning it on**
(`updateAiSettings` when the endpoint changes or `enabled` goes from false
to true: that decides where mail content is sent; security review I-14)
and **asking for the private-network exception** (`testAccount`, or
`createAccount` for IMAP/SMTP, with `allowPrivateNetwork: true`: it lets the
server connect to loopback and LAN addresses on any port but 25, a probe of
the owner's network; security review I-4) require, in addition to the
session, its token and the Origin check every write has, a **recent
sign-in**: a browser session whose owner signed in less
than **60 minutes** ago, or a **desktop** session (proved local presence
through the app's private pipe and is renewed at every launch). Otherwise
`403 forbidden`; the UI offers "Sign out and sign in again".

Session routes that do **not** need a recent sign-in, and why none is an
escalation (none creates a credential or renews freshness; security review
I-9): reading (`getSession`, `getStatus`, `listPasskeys`,
`getRecoveryStatus`, `getHostConfig`, `listDevices`, `getPreferences`,
`getProviderCatalog`, `listAccounts`, `listMailboxes`, `getOAuthRedirect`,
`getOAuthAuthorization`, `listConversations`, `getViewCounts`,
`getConversation`, `getMessageBody`, `getMessageHeaders`, `getAttachment`,
`getMessageSource`, `search`, `suggestRecipients`, `listDrafts`, `getDraft`,
`listOutbox`, `events`); everyday mail work (`performAction`, `undoAction`,
`createDraft`, `updateDraft`, `deleteDraft`, `addDraftAttachment`,
`removeDraftAttachment`, `sendDraft`, `cancelOutboxItem`,
`resolveOutboxItem`, `updatePreferences`, `syncAccount`, `updateAccount`,
and the app-only folders `listFolders`, `createFolder`, `updateFolder`,
`deleteFolder`, `createFolderRule`, `deleteFolderRule`: like pins, they
never reach a provider and delete no mail);
the optional local AI (`getAiSettings`, `listAiModels`, `runAiTask`,
`cancelAiTask`, and `updateAiSettings` when it only picks a model or turns
AI off: the endpoint can only be a loopback address the owner set with a
recent sign-in, the routes only read mail the session can already read, and
nothing they return acts on its own);
adding an account (`testAccount`, `createAccount`, `startOAuth` without the
private-network exception: it adds a mailbox, not a way into this server); and signing out or cancelling
(`logout`, `revokeDevice`, `cancelPairingCodes`: a stale session can sign
the owner's other devices out, which loses no data and grants nothing).

The sign-in time is the session's `authenticated_at` (security review
F-01), which nothing a session can mint for itself renews: a session signed
in with a pairing code inherits the **minting session's** sign-in time (a
console `setup-code` pairing code counts as a fresh sign-in, the console
proves local presence), and a rotation (passkey registration) keeps it.
Because pairing and passkey registration themselves need a recent sign-in,
an old or stolen session cannot turn itself into a fresh one. The owner's
first session (setup code) is fresh, so first-run setup (recovery codes,
a passkey, pairing a second device) works within the hour.

### Last-passkey rule

Deleting a passkey is refused (`409 conflict`) when it is the last one, the
server is headless, and no unused recovery code exists: no other sign-in path
would remain for a remote device. A desktop-host server is exempt (its app can
always sign in again through the bootstrap exchange). The console's
`setup-code` is the last resort for whoever controls the machine and is not
counted.

### Host configuration

`PUT /host` is validated by `offtray-security`'s `validate_host_config` (at most
8 exact `https://` origins, no loopback, no paths; an RP ID that equals or is a
dot-suffix of every origin host). Removing the origin the request came through
is refused (`409`). The new allowlist applies at once.

### Response headers

Every response: `X-Content-Type-Options: nosniff`, `Referrer-Policy:
no-referrer`, `X-Frame-Options: DENY`, `Cross-Origin-Opener-Policy:
same-origin`, `Cross-Origin-Resource-Policy: same-origin`, the
Permissions-Policy below, HSTS (`max-age=31536000`) only on registered HTTPS
origins, and no `Server` header. API responses: `Cache-Control: no-store` and
`Content-Security-Policy: default-src 'none'; frame-ancestors 'none';
base-uri 'none'; form-action 'none'`.

The app page (from `apps/web/README.md`):

```text
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline';
img-src 'self' data: blob: https:; connect-src 'self'; font-src 'self';
object-src 'none'; worker-src 'self'; manifest-src 'self'; base-uri 'none';
form-action 'none'; frame-ancestors 'none'
```

`worker-src` and `manifest-src` allow the installable web app's service worker
and manifest, from this origin only. The service worker script (`/sw.js`) has
its own policy, since a worker runs under the policy of its script:

```text
default-src 'none'; connect-src 'self'; img-src 'self'; frame-ancestors 'none';
base-uri 'none'; form-action 'none'
```

`style-src 'unsafe-inline'` and `img-src data: https:` exist because the
sandboxed `srcdoc` mail frame inherits this policy on top of its own
`default-src 'none'` policy: mail HTML is styled inline, embedded images are
`data:`, and remote images (`https:`) are still blocked by the frame's own
CSP until the owner chooses "Load images" for that message. `blob:` serves
attachment previews and downloads. No script is inline or evaluated.

```text
Permissions-Policy: accelerometer=(), autoplay=(), camera=(), display-capture=(),
encrypted-media=(), geolocation=(), gyroscope=(), hid=(), idle-detection=(),
magnetometer=(), microphone=(), midi=(), payment=(), picture-in-picture=(),
publickey-credentials-create=(self), publickey-credentials-get=(self),
screen-wake-lock=(), serial=(), usb=(), xr-spatial-tracking=()
```

### Attachments

`GET /messages/{m}/attachments/{a}` needs both ids to name one stored
attachment of that message. Always `nosniff`, `Cross-Origin-Resource-Policy:
same-origin`, `Content-Security-Policy: sandbox; default-src 'none'` and
`Cache-Control: no-store`. Default: `application/octet-stream` with
`Content-Disposition: attachment`. Only with `inline=true` **and** a preview
kind of image (PNG, JPEG, GIF, WebP, AVIF, BMP), PDF or text: the exact inert
type inline (`text/plain; charset=utf-8` for text). Never HTML or SVG inline.
Filenames are encoded per RFC 6266/5987 (ASCII fallback plus `filename*=UTF-8''`);
control and bidi characters, quotes, backslashes and slashes never reach the
header. Uploads (`POST /drafts/{d}/attachments`) take the raw body (25 MiB cap,
streamed, early abort) and the URI-encoded `X-Filename` header.

### Logs

stderr only, plain text. Request lines carry the method, the **route
template**, status, duration and request id; never the raw path, query,
cookies, tokens, codes, keys, addresses, subjects or filenames. `webauthn_rs*`
and third-party crates stay at `warn`. Auth events (sign-ins, failures,
lockouts, codes issued, passkeys added/removed, recovery codes, host changes,
revocations, accounts added/removed, backups) go to the `security_events`
table without secrets. Guard rejections (Host, Origin, session token, rate limits) are
logged only, so an attacker cannot turn them into database writes.

## HTTP API

Exactly the routes of `offtray_contracts::ROUTES` under `/api/v1`, plus `GET
/healthz` (`{"status":"ok"}` and nothing else, Host-checked). Reads of
mailboxes, conversations (keyset cursor), view counts (cached, invalidated by
every engine event), conversation detail, drafts and preferences come from
storage with ownership scoping: a well-formed id that is absent, or that
belongs to another account than the request names, is `404 not_found`.
Everything else goes through the `MailEngine` trait. `getOAuthRedirect` is
`http://127.0.0.1:<port>/api/v1/oauth/callback` on loopback and
`<origin>/api/v1/oauth/callback` on a registered origin. The OAuth callback
answers a static page (success or failure only, no scripts, no reflected
input).

### Folders (`/api/v1/folders...`, ADR 0025)

`src/http/handlers/folders.rs`, straight on storage (no provider is ever
contacted). Folder names are trimmed and must not contain control
characters; rule values go through
`offtray_mail::folders::normalize_rule_value` (trimmed, lowercased, a
plausible address for `sender`, a hostname without `@` for `domain`, an
enum value for `topic`), else `400 validation_failed` at `name` or `value`.
A name taken ignoring case, a duplicate rule (same kind, value and account,
in any folder) or a reached limit (100 folders, 1,000 rules) is
`409 conflict`; an unknown folder, rule or `accountId` is `404 not_found`.
`applyToExisting` files at most 5,000 conversations. Every change emits
`changed` with scope `folders` (and `conversations` when conversations
entered or left a folder) and drops the cached view counts. Filing one
conversation is the engine's app-only `set_folder` action.

### Event stream (`GET /api/v1/events`)

`hello` first, then the engine's and the server's events as `data:` frames
(the web client uses `onmessage`), a keep-alive comment every 50 s. The
session is re-validated before every send and at every keep-alive; logout and
revocation end the stream at once with `session_ended`. A connection that
falls behind the broadcast buffer gets one `changed` event per scope
("refetch everything") instead of the missed events. At most 4 streams per
session and 64 in total.

### Web Push (`/api/v1/push...`)

`src/push/` (delivery) and `src/http/handlers/push.rs` (routes), on top of
[`offtray-push`](../offtray-push/README.md). Installed after start by `run`
and `desktop-host` (`push::install_default`: Rustls with AWS-LC, system
roots); the routes answer `503 unavailable` until then. The VAPID private
key is in the secret store under `push/vapid`, created on the first
`POST /push/key`; only its public half is in the database. Subscriptions
belong to a device session (one each, 20 in total): revoking or signing out
removes them, rotation moves them, and delivery drops any whose session is no
longer live. New unread inbox mail from incremental sync (`new_mail`) is
pushed at most once per 3 minutes per subscription with the count added up;
muted accounts, the master switch and quiet hours (owner's timezone) are
checked on arrival and when due. 404/410 delete the subscription; 429 and
5xx/transport failures retry with backoff, four attempts at most. Payloads,
wire format and privacy: `docs/features/notifications.md`.

## Desktop host mode

The app (see `apps/desktop/README.md`) spawns `offtray-server desktop-host`
with only `PATH`, `HOME` and `TMPDIR`, writes one `init` line and reads
protocol lines (`offtray-ipc`). The server:

1. validates `init` within 10 s (`bad_init` for anything else: not JSON, not
   `init`, a relative data directory, equal or non-32-byte keys, a short
   bootstrap secret, a missing web root directory);
2. opens the store with `databaseKey`/`blobKey` (`database_key_rejected`,
   `migration_failed`, otherwise `internal`);
3. reads the server secret from the app's Keychain through the **secret
   broker** (`secret.get server/secret`; created with `secret.set` on first
   run). The broker proxies every secret-store call over the pipe: request
   ids, at most 16 in flight, 30 s per request, out-of-order answers, a
   closed pipe fails waiting requests;
4. binds `127.0.0.1` on `preferredPort`, or a free port when it is taken or 0
   (`port_unavailable` if neither works), and sends `ready` with
   `origin: http://127.0.0.1:<port>`;
5. sends `activity` (`idle` / `syncing` / `attention`) when it changes,
   `badge` (unread inbox conversations, debounced 1.5 s, only on change), and
   `notify` on `new_mail` only if `Preferences.notifications.enabled` (off by
   default) and outside the quiet hours (in the owner's timezone): title "New
   mail", body empty unless `showSender` (then the newest unread sender's
   name). At most one per 10 s;
6. on `shutdown`, stdin EOF, SIGINT or SIGTERM: stops accepting, ends event
   streams, lets requests drain (5 s), stops the engine, checkpoints and closes
   the store, exits 0.

stdout carries only protocol lines (one writer task owns it); logs go to
stderr.

**Packaging:** build the server with the UI embedded, then hand the binary to
the desktop build. Shipped binaries are built with `make server`
(`scripts/build-release.sh`), which remaps and verifies build paths; a plain
`cargo build --release` embeds the builder's home-directory paths (security
review I-10) and is for local use only:

```sh
corepack pnpm --filter @offtray/web build
cargo build --release -p offtray-server
apps/desktop/scripts/build.sh --server target/release/offtray-server
```

The packaging step signs the server with the `inherit` sandbox entitlement
(the app's `build.sh` does this); the server needs no other entitlement: it
writes only inside the data directory it is given and uses the loopback
listener (`network.server`) and outbound TLS (`network.client`).

## The embedded web UI

`build.rs` embeds `apps/web/dist` (regular files only; no dotfiles, links or
source maps). Without a build there, a small placeholder page says the UI was
not bundled, so `cargo build` works without Node. The one command that builds
both:

```sh
corepack pnpm --filter @offtray/web build && cargo build --release -p offtray-server
```

That is for local use: a plain `cargo build --release` embeds build paths
(the builder's home directory), so any binary you ship is built with `make
server` (`scripts/build-release.sh`, which remaps and verifies them).

Serving: only `GET`/`HEAD`; files are looked up by exact path in the embedded
table (path traversal impossible by construction); `assets/*` is cached
immutably (Vite content-hashes it), `index.html` and `sw.js` are `no-store`
(so a new worker is found at once), everything else `no-cache`
(`manifest.webmanifest` as `application/manifest+json`); no
`Service-Worker-Allowed` header is ever sent, so the worker's scope is `/`; navigations without a file extension (or accepting
`text/html`) fall back to `index.html`; missing assets are plain 404s.

### Development

`--web-root DIR` (and `init.webRoot` other than `"embedded"`) serves a
directory instead, with the same rules plus a canonical-path check (no symlink
escapes). The simplest loop keeps the server's origin and every guard intact:

```sh
corepack pnpm --filter @offtray/web exec vite build --watch --outDir /tmp/offtray-web &
offtray-server run --data-dir /tmp/offtray-demo --web-root /tmp/offtray-web
```

A Vite dev-server proxy cannot work against a real server: it keeps `Host:
localhost:5173` and the page's `Origin`, which the Host and Origin guards
reject by design (the web package no longer offers one). `pnpm --filter
@offtray/web dev:fake` runs the UI against its in-memory fake API.

## Runtime, footprint, QoS

- Tokio `current_thread` (one async thread for HTTP and the engine) with a
  blocking pool of at most 8 threads (SQLite, files) that exit after 10 idle
  seconds. On macOS the blocking threads run at **utility QoS**
  (`src/qos.rs`, the crate's only `unsafe`: one `pthread_set_qos_class_self_np`
  call; the crate sets `unsafe_code = "deny"` and allows it for that module
  alone). The HTTP thread keeps the default class for a responsive UI. Linux:
  no-op (use the service manager's `Nice=`).
- No timers of its own while idle except one keep-alive per open event stream
  every 50 s (which also re-validates the session).
- **Regression guard**: `tests/process.rs` `idle_footprint` (ignored by
  default) runs the real release binary in demo mode, waits for the sync,
  the backfill and the prefetch, holds one event stream open, and asserts
  that over 60 idle seconds CPU time grows by at most 20 ms (`ps`, 10 ms
  resolution) and that the engine and providers log nothing (debug level):
  `cargo test --release -p offtray-server --test process -- --ignored --nocapture idle_footprint`.
  Measured 2026-11-30 (macOS, Apple Silicon): `cpu 120 ms -> 120 ms (+0 ms
over 60 s); engine/provider log lines in the window: 0`.
- Measured 2026-11-30 (release build, demo data with both accounts synced,
  one open event stream, macOS 27 on Apple Silicon), after 5.5 minutes idle:
  `top -l 4 -s 30 -stats cpu,mem,idlew,th` showed 0.0 % CPU and 0 idle
  wakeups in every 30 s sample and 2 threads; `vmmap --summary` physical
  footprint 11.1 MB (peak 11.3 MB); `ps -o rss` 25.9 MB; total CPU time since
  start (including the demo sync) 0.15 s. `powermetrics` needs root and was
  not run.
- Release binary (stripped, UI embedded): 19.8 MB, linking only libSystem,
  libiconv, Security and CoreFoundation.

## Features

| Feature  | Default | Meaning                                                                                                                                                                                                                                                                                                                                                                                               |
| -------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `engine` | on      | Compose the real engine (`offtray_engine::build_engine`). Off: a stand-in answers `unavailable` for provider work (reads from storage still work)                                                                                                                                                                                                                                                     |
| `imap`   | on      | The generic IMAP + SMTP provider (`offtray-provider-imap`, `offtray-tls`)                                                                                                                                                                                                                                                                                                                             |
| `gmail`  | on      | The Gmail API provider with bring-your-own OAuth client (`offtray-provider-gmail`), always Google's endpoints. Its `test-endpoints` feature is enabled only in this crate's dev-dependencies (`tests/gmail.rs` proves a build cannot point it elsewhere). Removing an account revokes its token at Google (best effort)                                                                               |
| `graph`  | on      | The Microsoft Graph provider for Outlook.com and Microsoft 365 with a bring-your-own Entra public client (`offtray-provider-graph`), always Microsoft's endpoints. Its `test-endpoints` feature is enabled only in this crate's dev-dependencies (`tests/graph.rs` proves a build cannot point it elsewhere). Removal sends nothing to Microsoft: there is no revocation endpoint for a public client |

The mock provider is always composed (demo mode).

## Tests

```sh
export CARGO_TARGET_DIR="$PWD/target/server"
cargo test -p offtray-server
```

- `tests/security_matrix.rs`: every route of `ROUTES` against a real server
  on a loopback socket (real storage and security, an engine double):
  anonymous, expired, idle and revoked sessions (401); missing, wrong, foreign
  and repeated session tokens on every session route, GET and the event
  stream included (401: the cookie alone never authenticates); missing, `null`, foreign, other-port and
  repeated `Origin`, cross-site and same-site fetches (403); 17 hostile `Host`
  forms plus missing and duplicated `Host` and forwarded hosts on every route,
  `/healthz` and static paths (403); forged forwarded and proxy identity
  headers (no effect); CORS preflights (no allow headers); oversized declared
  and streamed bodies (413); wrong content types (400, no echo); malformed ids
  (400 with the parameter path); unknown and other-account ids (404);
  per-client rate limits with `retryAfterSeconds` on every public route.
- `tests/routes.rs`: the registered set equals the table; every table route
  reaches its handler and nothing else does.
- `tests/auth_flows.rs`: owner setup end to end, pairing codes (mint, second
  client, reuse, cancel, replacement, expiry, wrong guesses never burning a
  code), the re-authentication rule for pairing and passkeys and pairing
  never renewing it (F-01), enrolment rate limit, recovery codes, bootstrap
  single use / replay / never locked, fixation, devices
  and revocation, logout/revocation ending the event stream, stream caps, the
  re-authentication rule, passkeys with a software authenticator on a
  simulated HTTPS origin (registration, rotation, login, replay, last-passkey
  rule, RP ID change deleting passkeys), host configuration rules, auth events
  without secrets.
- `tests/http_rules.rs`: attachment header matrix, hostile filenames, uploads,
  draft conflict without leaks, embedded UI and SPA fallback, directory web
  root without escapes, security headers on every response class, `/healthz`,
  the OAuth callback page, event fan-out and lag, and connection exhaustion
  (F-03): idle and slow-body anonymous connections never lock out new
  clients, idle keep-alive connections close, slow bodies are cut off.
- `tests/security_matrix.rs` also: a trusted proxy keys rate limits by the
  forwarded client, an untrusted one cannot (F-05); cycling forwarded
  addresses still hits the global limit (I-8); one client flooding slow
  anonymous requests cannot block another client's `/meta`, enrolment or a
  signed-in request, and its slots free at the body deadline (F-11).
  Connection admission (own-network eviction only, the busiest network pays
  at the global cap, 128 to 1 000 single-connection networks never locking
  out an owner who is signing in, idle before busy, one IPv6 /64 one client,
  one /48 or /24 capped, a churn above 256 connections per 5 s never evicting
  an admitted connection within its grace period, attackers with one or two
  addresses in the owner's /24 or /48 never keeping the owner out, no
  back-and-forth eviction within a wider network, signed-in connections
  never displaced or counted against their network or wider network) is
  unit-tested in
  `src/http/server.rs`; the anonymous budget's reserve in `src/state.rs`;
  network keys in `src/http/mod.rs`. `security_matrix.rs` also re-creates the
  reviewer's eight forged networks (F-12) and checks that forwarded IPv6
  addresses within one /64 share a rate-limit bucket.
- `tests/auth_flows.rs` also: a new desktop exchange revokes earlier desktop
  sessions and leaves browser sessions alone (I-9).
- `tests/contract.rs`: real responses of every route validated against
  `packages/contracts/openapi.json` (`jsonschema`, formats on), error bodies
  against `ApiError`. The REAL engine's responses (demo mode) are validated
  against the same contract by the end-to-end suite (`tests/e2e`, every
  response through the route's Zod schema; `specs/contract.spec.ts`).
- `tests/gmail.rs`: Gmail end to end with the real engine against the fake
  Gmail API (redirect URI, OAuth start/consent/callback/status, account
  creation, revocation on removal) and that a build always uses Google.
- `tests/graph.rs`: Microsoft accounts end to end with the real engine
  against the fake Graph API (redirect URI, OAuth with a tenant, consent
  denied, account creation, sync, body, trash as a move, send, removal) and
  that a build always uses Microsoft.
- `tests/logs.rs`: canaries (bootstrap secret, cookies, CSRF tokens, codes,
  recovery codes, passwords, OAuth material, queries, filenames, hosts) never
  reach the logs at debug level.
- `tests/tls.rs`: the built-in HTTPS listener negotiates TLS 1.3 with
  `X25519MLKEM768`; `__Host-` cookies and HSTS there.
- `tests/broker.rs`, `tests/notifier.rs`: the secret broker; badge, activity
  and notifications.
- `tests/push.rs`, `tests/push_logs.rs`: Web Push with the real transport
  against the local fake push service: auth and session token header on
  every push route, endpoint and key validation (allowlist, IP literals,
  ports, user info, lengths), the device limit, cleanup on revocation and
  sign-out, rotation, delivery decrypted to the exact payload with headers
  and VAPID claims, coalescing, quiet hours in the owner's timezone, mute and
  the master switch, retry and give-up, 410 cleanup, the test push and its
  rate limit; no endpoint, key or payload in the logs at debug level.
- `tests/process.rs`: the real binary (the setup code is read from
  `setup-code.txt`, never from stderr, which is a pipe there: F-07): `desktop-host` (`init`/`ready`, secret
  round trips, `fatal` on malformed init and on a wrong key, exit on
  `shutdown` and stdin EOF with the port released, stdout only protocol
  lines, port fallback), headless `init` + `run` with the setup code,
  `setup-code`, `doctor`, `backup`, SIGTERM, help, and a **demo-mode end-to-end
  smoke with the real engine** (enrol, list, open a body, Done and undo, send
  through the mock provider, events).
- `tests/backup_restore.rs`: the real binary: restore onto a new machine
  with copied key files, data equal and modes private, `doctor` afterwards,
  refused over data without `--replace` and moved aside with it (credentials
  and configuration kept), another installation's keys refused; tampered,
  truncated and missing files and a modified manifest refused with nothing
  changed; refused while a server runs; recipient backups round trip, with
  a wrong passphrase, the wrong private key, a modified byte and a truncated
  file refused; scheduled backups written, pruned to `keep`, and a second
  server on the same data directory refused.

## Known limitations

- Built-in HTTPS serves registered origins only: `https://127.0.0.1:<port>` is
  not an allowed origin, so register the name you reach it by (`--origin`).
- Rate limiters are per process; behind a reverse proxy configure
  `access.trusted_proxies`, or every client shares the proxy's buckets.
- Dead event-stream connections are noticed at the next keep-alive (≤ 50 s).
- No Linux build was run here.
