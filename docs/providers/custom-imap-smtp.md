# Custom IMAP and SMTP servers

**Status:** `fixture-tested`. The generic adapter
(`crates/offtray-provider-imap`) passes the conformance suite and its own tests
against the fake IMAP server and SMTP sink in `packages/testing-protocols`,
for a full-featured and a minimal server profile. It has not been tested
against a live server.

Use the **Custom** entry for any provider without a preset, for a regional
host of a provider with a preset (for example Zoho outside `zoho.com`), or for
a mail server you run yourself.

## What the server must support

Required: IMAP4rev1, `AUTHENTICATE PLAIN` or `LOGIN` over TLS, UIDVALIDITY,
and SMTP submission with `AUTH PLAIN` or `LOGIN`. Used when present: MOVE,
UIDPLUS, CONDSTORE, IDLE, SPECIAL-USE (or XLIST). Without SPECIAL-USE,
top-level folders with common English names (Sent, Drafts, Archive, Trash,
Junk and similar) are recognised. OAuth2/XOAUTH2 is not supported for IMAP.

## TLS rules

- **Implicit TLS or mandatory STARTTLS only.** IMAP: 993 (TLS) or 143
  (STARTTLS). SMTP: 465 (TLS) or 587 (STARTTLS). The security mode must match
  the port. Port 25 is never used.
- No plaintext mode and no credentials before TLS. A server that does not
  offer or refuses STARTTLS fails with a `tls` error; a plaintext `PREAUTH`
  greeting is refused; data injected around STARTTLS is discarded or fails the
  connection.
- TLS 1.2 minimum, 1.3 preferred, hybrid `X25519MLKEM768` key exchange
  preferred. The account's details in Settings show the negotiated protocol,
  cipher and key-exchange group, and whether the exchange is hybrid
  post-quantum.
- Certificates and host names are **always** verified. There is no option to
  skip verification, and no one should ask you to look for one.

## Host names and private networks

By default the host must be a DNS name (non-ASCII names entered as punycode)
whose addresses are **all public**. This blocks loopback, private (RFC 1918),
carrier-grade NAT, link-local, unique-local and similar ranges, IP-literal
tricks and cloud metadata addresses, so a configured endpoint cannot be used
to reach machines on the server's network (SSRF defence). The name is resolved
once and the connection goes to the validated address, while the certificate
is checked against the name you entered.

For a mail server on your own network, tick **allow private network** (the
contract field `allowPrivateNetwork`). It is your explicit approval and lifts
only two rules: private addresses and the standard-port restriction. Metadata,
multicast, broadcast, documentation and reserved addresses and port 25 stay
blocked, and TLS is unchanged. Public presets never get this exception.

## A private certificate authority

If your server's certificate is issued by your own CA, paste the CA
certificate (PEM) into the account's extra CA field (`extraCaPem`, at most
64 KiB). It is trusted **for that account only**, in addition to the
operating system's roots, and the host name is still verified. Public presets
never accept extra CAs.

## User names

The form has one **Username** (used for IMAP, and for SMTP too) and an
optional **Use a different user name for sending** for providers that give a
separate SMTP user name (contract field `smtpUsername`; when it is absent,
SMTP uses `username`). Both are used exactly as you type them: Offtray never
rewrites a typed user name and never retries sign-in with another form of it.
The SMTP user name is stored in the account's settings (it is not a secret);
only the password goes to the secret store. Separate user names are tested
against the protocol fakes only, not against a live server.

## Behaviour worth knowing

- Folders model: Done moves to the Archive folder; without an Archive folder
  (or without MOVE or UIDPLUS) Done is unavailable rather than replaced by
  anything destructive. Plain `EXPUNGE` and `CLOSE` are never sent.
- Push uses IDLE on a dedicated connection; without IDLE the engine polls.
- One sending identity: the account address.
- Offtray appends sent mail to Sent itself (exactly once) unless a preset says
  the server does.
- A send that loses the connection after the message data was handed over is
  marked `unknown` and never retried automatically.
- The connection test in the add-account screen runs each step (name
  resolution, IMAP connection, IMAP sign-in, IMAP capabilities, SMTP
  connection, SMTP sign-in), says in plain language which one failed (for
  example that the outgoing server did not accept the user name and
  password), shows the TLS details of each connection, and never sends mail.

Known limits: single namespace; reply lines are not length-bounded by the
protocol libraries; without CONDSTORE, flag changes made elsewhere are found
gradually. Details in
[`crates/offtray-provider-imap/README.md`](../../crates/offtray-provider-imap/README.md).
