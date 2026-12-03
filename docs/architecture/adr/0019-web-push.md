# 0019. Web Push notifications with standard encryption and minimal content

**Status:** accepted. Implemented and tested against a local fake push
service; delivery to real devices not yet verified.

## Context

The owner wants a "New email" notification on phones, tablets and browsers
(the PWA and desktop browsers) while Offtray isn't open. Browsers offer one
way to wake a closed web app: Web Push (RFC 8030), through the push service
the browser vendor runs (Apple, Google, Mozilla, Microsoft). The server must
send to that service; it can't choose another. The push service is a third
party that sees every message's metadata, and the cryptography is fixed by
the standards (RFC 8291 message encryption, RFC 8188 `aes128gcm`
content coding, RFC 8292 VAPID). None of it is post-quantum, which
[ADR 0009](0009-cryptography-and-post-quantum-policy.md) prefers wherever
Offtray has the choice.

## Decision

- **Content is minimal and fixed.** The payload is one of
  `{"v":1,"kind":"new_mail"}`, `{"v":1,"kind":"new_mail","count":n}` (only
  with the owner's "include count" choice, off by default) or
  `{"v":1,"kind":"test"}`. Never a subject, sender, account, address or body.
  The service worker shows a generic notification.
- **Fixed size.** Every plaintext is padded to 128 octets (RFC 8188 padding
  delimiter `0x02` and zeros), so every encrypted body is exactly 230 octets
  (16 salt, 4 record size, 1 key-id length, 65 sender key, 128 + 16 AEAD).
  Size reveals nothing about kind or count.
- **Standard cryptography, implemented with AWS-LC only** (`aws-lc-rs`):
  ECDH P-256, HKDF-SHA-256 and AES-128-GCM exactly as RFC 8291 and RFC 8188
  define them, one record, a fresh sender key and salt per message; VAPID
  JWTs signed with ECDSA P-256 / SHA-256 (ES256, fixed-length signatures).
  No new primitives and no new constructions: the wire format is the RFCs'
  and is documented in `crates/offtray-push/README.md`. Tests reproduce the
  RFC 8291 Appendix A body byte for byte and decrypt the RFC 8188 examples.
- **Accepting non-post-quantum encryption here.** An attacker who records
  push traffic and later breaks P-256 learns "a notification (maybe with a
  count) at time T", which the push service already sees in clear. Mail
  content never enters this channel. The transport underneath is the
  project's TLS policy (hybrid `X25519MLKEM768` preferred), so the
  classical layer is the RFC 8291 one only.
- **VAPID subject**: `mailto:push@offtray.invalid`, the same for every
  installation. RFC 8292 asks for a contact; a real one would tell every push
  service who runs the server. A reserved `.invalid` address identifies no
  one; push services accept it (they validate the form, not the mailbox).
- **VAPID key**: generated on the server the first time push is enabled;
  the private key (PKCS#8, base64url, versioned prefix) is kept in the
  server's secret store, never beside the database; only the public key is
  stored in the database and served to signed-in clients. A lost or replaced
  private key removes all subscriptions (they are bound to the old key).
  JWTs live 12 hours (RFC 8292 allows at most 24).
- **Destinations are a closed allowlist** (`*.push.apple.com`,
  `fcm.googleapis.com`, `updates.push.services.mozilla.com`,
  `*.notify.windows.com`) in one constant. Endpoints from browsers are
  untrusted input: HTTPS, port 443, no IP literal, no user information, at
  most 2048 characters; every resolved address must be public (the same
  rules as the IMAP endpoint policy, including IPv4-mapped, NAT64 and 6to4
  forms); the connection goes to an address that was checked; no redirects,
  no proxies.
- **Subscriptions belong to device sessions.** One per session, 20 in
  total; revoking or signing out a session deletes its subscription in the
  same transaction (database trigger), rotation moves it, and delivery drops
  any whose session is no longer live.
- **Delivery is cheap and bounded**: triggered only by the engine's
  `new_mail` event (incremental sync), coalesced to one push per
  subscription per three minutes, a fixed number of concurrent requests, one
  fresh connection per push (nothing idles), retries with exponential
  backoff that give up after four attempts, `Retry-After` honoured and
  capped, 404/410 delete the subscription. `TTL` 12 hours, `Urgency: normal`,
  `Topic: mail` so a newer notice replaces a queued one.

## Consequences

- The push services learn when the owner gets mail (to a three-minute
  granularity), the server's IP address and a stable per-browser
  subscription identifier. The owner opts in per device and the Settings
  page says so. `docs/security/network-destinations.md` lists the hosts.
- Notifications need the PWA's service worker; iPhone and iPad need the web
  app on the Home Screen (iOS 16.4 or later).
- An unused device (session idle for 7 days) stops receiving notifications.
- Delivery to real devices is unverified until the owner's checklist in
  `docs/features/notifications.md` is run.

## Alternatives considered

- **No push.** Rejected: the owner asked for notifications on mobile, and
  polling from a closed web app is impossible.
- **Include sender or subject** (encrypted end to end, so the push service
  can't read them). Rejected: the text would be on a locked screen and in the
  operating system's notification history, and a future break of P-256
  would expose it.
- **An Offtray relay service** between servers and push services. Rejected:
  it would be infrastructure the project runs and sees, contradicting
  bring-your-own hosting and the closed list of destinations.
- **A Web Push library crate.** Rejected: the ones available pull in
  OpenSSL or `ring` and an HTTP client stack outside the project's TLS
  policy; the needed code is small and fully covered by the RFC vectors.
- **Declarative Web Push** (Safari's notification JSON shown without a
  service worker). Not used: it is Safari-only and would put the notification
  text in the payload format; the generic service-worker path works
  everywhere.
