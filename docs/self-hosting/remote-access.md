# Remote access: reaching your server from other devices

By default `offtray-server` listens on `127.0.0.1:8484` and is reachable only
from the machine it runs on. Reaching it from your phone or another computer
is opt-in and should always stay on a private network.

## The security model

- **Loopback is not a trust boundary, and neither is a private network or a
  reverse proxy.** Every request on every listener passes the same checks:
  Host allowlist (DNS-rebinding defence), exact `Origin` on every write and on
  the event stream, rate limits and connection limits. CORS is never enabled.
- **A session is two credentials.** Every session request, reads, attachment
  downloads and the event stream included, needs the `HttpOnly` session
  cookie **and** the session token (sent as `X-CSRF-Token`) that only a
  sign-in returns. The cookie alone never authenticates. This matters on
  loopback: browsers do not isolate cookies by port, so any other service on
  `127.0.0.1` that your browser visits can see Offtray's loopback cookie. On a
  registered HTTPS origin the cookie is a `__Host-` cookie shared with nothing
  else, which is one more reason to use one for other devices.
- **Other devices must use an origin you registered.** The server accepts
  `Host` and `Origin` only for its loopback address and for the exact HTTPS
  origins you registered (at most 8, `https://host[:port]`, no paths). A
  request with any other `Host` is refused with `403`.
- **HTTPS is required for other devices.** Registered origins are always
  `https://`. Session cookies on them carry the `__Host-` prefix and `Secure`,
  and the server sends HSTS for them.
- **Forwarded headers never authenticate.** `X-Forwarded-*`, `Forwarded`,
  `X-Real-IP`, `Remote-User` and similar proxy identity headers are ignored,
  with one exception: for requests from an address you list in
  `access.trusted_proxies`, the client address in `X-Forwarded-For` is used
  as the **rate-limit key**, and for nothing else (see
  [trusted proxies](#trusted-proxies)). Identity headers that Tailscale Serve
  adds are ignored too: being on your tailnet does not sign anyone in.
- **Passkeys need a relying-party ID** registered together with the origins.

## Option 1: Tailscale Serve (recommended)

[Tailscale](https://tailscale.com) connects your devices in a private network
(a tailnet). [Tailscale Serve](https://tailscale.com/kb/1312/serve) publishes a
local service to that tailnet only, over HTTPS with an automatically
provisioned certificate. Nothing is opened to the internet.

1. Install Tailscale on the server machine and on every device that should
   reach Offtray, signed in to the same tailnet.
2. Enable HTTPS certificates for your tailnet in the admin console's DNS page
   (this needs MagicDNS)
   ([Enabling HTTPS](https://tailscale.com/kb/1153/enabling-https)). Tailscale
   documents that certificate names, which include your machine names and
   tailnet name, are published in the public Certificate Transparency logs;
   do not use machine names that reveal anything sensitive.
3. On the server machine, with Offtray running on its default port:

   ```sh
   tailscale serve --bg http://127.0.0.1:8484
   ```

   `--bg` keeps serving after the command returns; HTTPS on port 443 is
   Serve's default; the reference notes that only `http://127.0.0.1` is
   supported as a proxy target
   ([`tailscale serve` command reference](https://tailscale.com/kb/1242/tailscale-serve),
   consulted 2026-11-30). Check it with `tailscale serve status`.

4. Note the address Tailscale shows, of the form
   `https://<machine-name>.<your-tailnet>.ts.net`.
5. Register it with Offtray (next section).

Use **Serve, never Funnel**. Funnel publishes a service on the public
internet. Tailscale notes that a port configured last with `funnel` becomes
public, so do not run `tailscale funnel` on the port you use for Offtray.

To stop sharing: `tailscale serve reset` removes all Serve configuration on
that machine (or repeat the serve command with `off`).

What Tailscale does and does not do for you: it provides the private network
and the certificate. Its WireGuard transport is not post-quantum; the HTTPS
session inside it is terminated by Tailscale on the server machine and
forwarded to Offtray over loopback.

Rate limits: Tailscale Serve connects to Offtray from `127.0.0.1`, so unless
you list it as a trusted proxy, all remote clients share one rate-limit
bucket, and someone on your tailnet who guesses codes can make the sign-in
rate limit apply to you as well (a nuisance, not a bypass: wrong guesses do
not burn codes). Whether Serve sets `X-Forwarded-For` is not stated in
Tailscale's Serve documentation (checked 2026-11-30) and has not been
verified; if it does not, listing `127.0.0.1` changes nothing. See
[trusted proxies](#trusted-proxies).

## Option 2: your own HTTPS reverse proxy

If you already run a reverse proxy on a network only you can reach (a home
network behind its router, or a VPN):

1. Serve HTTPS with a certificate your devices trust.
2. Forward to `http://127.0.0.1:8484` on the server machine. Keep the `Host`
   header and paths unchanged (or let the proxy send the loopback `Host`;
   both are accepted). The browser's `Origin` must arrive unchanged.
3. Do not buffer responses: live updates stream from `/api/v1/events` (the
   server sends a keep-alive every 50 seconds).
4. Register the exact address, for example `https://mail.example.com`.

Without further configuration every client appears to come from the proxy's
address, so per-client rate limits become one shared limit. If your proxy sets
`X-Forwarded-For`, list the proxy's address in `access.trusted_proxies` (next
section). Do not put an authentication scheme in the proxy and expect Offtray
to trust it; Offtray always requires its own session.

## Trusted proxies

`access.trusted_proxies` in `offtray.toml` is a list of exact IP addresses,
for example `["127.0.0.1"]` for a proxy on the same machine:

```toml
[access]
trusted_proxies = ["127.0.0.1"]
```

What it does: for a request whose TCP peer is one of these addresses, the
server takes the client address from `X-Forwarded-For` (the right-most entry
that is not itself a trusted proxy) and uses it as the key for **rate
limiting**, so each client behind the proxy gets its own limits.

What it does not do: it never affects sign-in or sessions, the scheme, the
Host and Origin checks, or which origins are allowed. A forged
`X-Forwarded-For` from an untrusted address is ignored. Only `X-Forwarded-*`
is read, not RFC 7239 `Forwarded`.

List a proxy only if it is the sole path to the server and it overwrites or
appends `X-Forwarded-For` itself; otherwise a client could choose its own
rate-limit key. Leave the list empty when nothing sits in front of the
server.

## Option 3: the built-in HTTPS listener

`offtray-server` can terminate TLS itself with your certificate and key
(PEM): TLS 1.3 only, hybrid `X25519MLKEM768` preferred with clients that
support it.

```sh
offtray-server run \
  --listen <private-interface-address>:8443 --allow-non-loopback \
  --tls-cert /path/to/fullchain.pem --tls-key /path/to/privkey.pem \
  --origin https://mail.example.com:8443 --relying-party-id mail.example.com
```

or the same in `offtray.toml` (`listen.address`, `listen.allow_non_loopback`,
`listen.tls_cert`, `listen.tls_key`, `access.origins`,
`access.relying_party_id`).

- The certificate must be for the name your devices use, and that name must
  resolve on your private network. `https://127.0.0.1:<port>` is never an
  allowed origin; register the name.
- Bind to the address of a private interface, not to every interface, and make
  sure no router or firewall forwards the port from the internet.
- A non-loopback listener prints a warning at start. It does not relax any
  check.
- The server reads the certificate at start; restart it after renewing.

## Registering origins and the relying-party ID

Two ways:

- **In the web UI**: Settings > Hosting (also offered during first-run setup).
  Changing it requires a recent sign-in, and you cannot remove the origin you
  are currently using. The new list applies at once.
- **At first start**: `--origin URL` (repeatable) and `--relying-party-id NAME`
  on `run`, or `access.origins` / `access.relying_party_id` in `offtray.toml`.
  These are used only until origins are set in the web UI; this is how the
  very first enrolment can happen through Tailscale Serve or a proxy.

![Settings > Hosting: the listening address, registered addresses and the passkey domain, dark theme](../assets/screenshots/settings-hosting-dark.png)

Rules (enforced by `validate_host_config` in `offtray-security`):

- Up to 8 origins, each exactly `https://host` or `https://host:port`:
  lower case, no path, no trailing slash, no user info, no IPv6 literals, no
  loopback hosts.
- The relying-party ID is a DNS name with at least two labels that equals, or
  is a parent domain of, **every** registered origin's host. It enables
  passkeys for those origins. Simplest choice: the exact host name, for
  example `offtray.<your-tailnet>.ts.net` or `mail.example.com`.
- Do not use a public suffix such as `ts.net` as the relying-party ID:
  Offtray cannot detect that and browsers will refuse it.
- **Changing the relying-party ID deletes every passkey registered under the
  old one.** Make sure you have a recovery code or another signed-in device
  first.

## Never do this

- Never expose the server to the public internet: no port forwarding, no
  Tailscale Funnel, no public reverse proxy, no "temporary" tunnel service.
- Never put plain HTTP between another device and the server.
- Never configure a proxy to inject identity headers and expect them to sign
  anyone in.
- Never disable certificate verification on a client to "make it work"; get a
  certificate the client trusts instead.
- Never register an origin you do not control.

## If it does not work

See [troubleshooting](../troubleshooting/README.md): most problems are a `403`
from an unregistered origin, a typo in the registered address (it must match
exactly), or a proxy that buffers the event stream.
