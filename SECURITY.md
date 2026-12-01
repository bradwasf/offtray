# Security policy

## Supported versions

Offtray is pre-release. There are no released versions; only the `main`
branch is supported, and fixes land there.

## Reporting a vulnerability

Report vulnerabilities **privately** through GitHub's private vulnerability
reporting for this repository: on
<https://github.com/bradwasf/offtray>, open the **Security** tab and choose
**Report a vulnerability** (GitHub Security Advisories).

<!-- TODO(owner): confirm private vulnerability reporting is enabled in the repository settings before the repository becomes public. -->

- Do not open a public issue, pull request or discussion for a vulnerability.
- Do not publish proof-of-concept code or details until a fix is available
  and the advisory is published.
- Use synthetic data only in reports: no real mail, addresses, credentials,
  tokens, hostnames or logs with content.
- Include the commit you tested, the platform, how to reproduce, and the
  impact as you understand it.

### What to expect

This is a volunteer project without a security team or service-level
commitment. Maintainers aim to acknowledge reports, confirm or reject them,
agree on a disclosure date with the reporter and credit them in the advisory
unless they prefer otherwise. Timelines depend on maintainer availability.

## Scope

In scope:

- `offtray-server` and every crate under `crates/`.
- The web UI (`apps/web`) and the desktop app (`apps/desktop`).
- The build scripts and the documentation's security guidance (advice that
  would lead someone to an insecure setup is a vulnerability).

Out of scope:

- Mail providers, Tailscale, browsers, macOS and other third-party software,
  unless Offtray uses them incorrectly.
- Attacks that require code execution as the server's OS user or as root on
  the server host (documented as outside the protection model, see below).
- Deliberately insecure owner configurations that the documentation warns
  against (for example exposing the server to the internet).
- Denial of service through burning codes within the documented rate limits.

## Security model in one page

**What Offtray is.** A self-hosted mail client and sync engine. One server
per owner syncs that owner's accounts into an encrypted local store and serves
the UI to the owner's devices. It is not end-to-end encrypted: the server and
the providers handle plaintext mail.

**Sign-in.** No default password. A new server gives a one-time setup code to
its console only (a terminal, or a 0600 file in the data directory). Further
devices sign in with passkeys (registered HTTPS origins only), short-lived
pairing codes or single-use recovery codes. Wrong guesses never burn codes;
rate limits, expiry and code entropy bound guessing. A session is two
credentials: an opaque 256-bit token in an `HttpOnly`, `SameSite=Strict`
cookie (`__Host-`/`Secure` on HTTPS) **and** a session token sent as a header
on every session request, which only sign-in responses carry; the cookie
alone never authenticates. Sensitive changes, new pairing codes and new
passkeys need a sign-in from the last 60 minutes, which a session cannot
renew for itself.

**Every request is checked.** Loopback, private networks and proxies are not
trust boundaries. Host allowlist, exact Origin, the session (cookie and
token), rate limits and connection limits apply to every request on every
listener. No CORS. Forwarded and proxy identity headers never authenticate;
`X-Forwarded-For` from a configured trusted proxy is used for rate limiting
only.

**Mail is hostile.** HTML is sanitized on the server by two independent
allowlist stages and rendered only in a sandboxed frame without scripts under
a `default-src 'none'` policy. Remote content loads only on request.
Attachments are served as downloads; only inert types are previewed.

**Data at rest.** SQLCipher database and AES-256-GCM blob store with
independent random 256-bit keys held in the macOS Keychain or in key files
outside the data directory. Provider credentials live only in the Keychain or
an encrypted secret store. This protects copies, backups and stolen disks
without the keys. **It does not protect against code running as the same OS
user** (malware, compromised dependencies, unrestricted local agents) or
against root.

**Network.** Outbound TLS with verification always on, TLS 1.2 minimum, hybrid
`X25519MLKEM768` key exchange preferred when the provider supports it, no
plaintext fallback. Endpoints are checked against an SSRF policy. The only
destinations are your configured providers (and Google's OAuth and Gmail
endpoints for Gmail accounts). No telemetry.

**Remote access** is opt-in, over HTTPS to origins the owner registers, on a
private network (Tailscale Serve recommended). Never on the public internet.

**Not post-quantum:** Apple code signing, WebAuthn passkeys, Tailscale's
WireGuard transport and providers without hybrid TLS.

**Review status.** An independent review of commit `0e3a44c` found
0 Critical, 0 High, 4 Medium and 5 Low issues. They were fixed and the
reviewer verified the fixes in two further passes; at the last verified
commit nothing at Medium or above was open (see the
[report](docs/security/review-2026-12.md)). No formal audit or certification
has been done.

Full details: [`docs/security/`](docs/security/README.md).
