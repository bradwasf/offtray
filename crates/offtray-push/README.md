# offtray-push

Web Push for Offtray: the cryptography and the delivery transport behind
"New email" notifications on the owner's browsers and Home Screen web apps.
It knows nothing about storage, sessions or mail; the server's `push` module
decides whom to notify and when (see
[`docs/features/notifications.md`](../../docs/features/notifications.md)).

Standards: RFC 8030 (Web Push delivery), RFC 8188 (`aes128gcm` content
coding), RFC 8291 (Web Push message encryption), RFC 8292 (VAPID).
Decision record: [ADR 0019](../../docs/architecture/adr/0019-web-push.md).

Dependencies: `offtray-tls` (Rustls with AWS-LC, the project's TLS policy),
`aws-lc-rs` (every primitive: ECDH P-256, HKDF-SHA-256, AES-128-GCM, ECDSA
P-256, CSPRNG), `hyper` (HTTP/1.1 client connection only), `base64`,
`serde`/`serde_json`, `thiserror`, `tokio`, `tokio-util`, `zeroize`. With the
`test-support` feature also `rcgen` and `tokio-rustls` (test certificates and
the fake service). No new cryptographic primitives; no OpenSSL; no `ring`.

## Public API

```rust
// Endpoints and keys (validated before anything is stored or contacted)
PushEndpoint::parse(url) -> Result<PushEndpoint, EndpointError>
    .service() -> PushService      // Apple | Google | Mozilla | Microsoft
    .host() / .target() / .origin() / .as_str()   // as_str is a capability URL: never log it
SubscriptionKeys::parse(p256dh_b64, auth_b64) -> Result<SubscriptionKeys, EndpointError>
ALLOWED_PUSH_HOSTS: &[AllowedHost] // the single allowlist of push services
addr::is_public(IpAddr) -> bool    // the SSRF rule applied to every resolved address

// VAPID (RFC 8292)
VapidKey::generate() / from_secret(&str) / to_secret() -> Zeroizing<String>
    .public_key() -> &str          // base64url point: the browser's applicationServerKey
    .authorization(audience, exp_unix) -> "vapid t=<JWT>, k=<key>"
VAPID_SUBJECT = "mailto:push@offtray.invalid"

// Messages
PushPayload::{NewMail { count: Option<u64> }, Test}.to_json()
build_request(&endpoint, &keys, &vapid, payload, now_unix) -> PushRequest
classify(status, retry_after) -> Delivery // Delivered | Gone | TooManyRequests | Retry | TooLarge | Rejected

// Delivery
trait PushTransport { async fn send(&self, PushRequest, &CancellationToken) -> Result<PushResponse, TransportError> }
HttpsTransport::new()                     // system roots + system resolver; public addresses only
HttpsTransport::with_resolver(resolver)   // same rules, injected resolver
HttpsTransport::for_tests(resolver, ca_pem, port)   // feature `test-support` only

// Receiving side, for tests and fakes
ece::decrypt_push(ua_private, ua_public, auth, body) / ece::decrypt(ikm, body)
vapid::verify_token(token, public_key) / vapid::parse_authorization(value)
testing::{FakePushService, Subscriber, Answer}   // feature `test-support`
```

## Wire format

Payload contract with the service worker (JSON, then encrypted):

```text
{"v":1,"kind":"new_mail"}            {"v":1,"kind":"new_mail","count":3}            {"v":1,"kind":"test"}
```

Never a subject, sender, account, address or body.

Encrypted body (one RFC 8188 record, RFC 8291 keys):

```text
salt (16) | rs = 4096 (4, BE) | idlen = 65 (1) | as_public (65) | AES-128-GCM(plaintext || 0x02 || 0x00...) || tag (16)

ecdh_secret = ECDH(as_private, ua_public)     # fresh sender key and salt per message
IKM   = HKDF-SHA-256(salt = auth, ikm = ecdh_secret, info = "WebPush: info\0" || ua_public || as_public, 32)
CEK   = HKDF-SHA-256(salt, IKM, "Content-Encoding: aes128gcm\0", 16)
NONCE = HKDF-SHA-256(salt, IKM, "Content-Encoding: nonce\0", 12)
```

Every plaintext is padded to 128 octets, so every Offtray push body is
exactly 231 octets: the push service cannot tell a test from a new-mail
notice or one count from another by size.

HTTP request: `POST <endpoint path>` over HTTPS/1.1 to the endpoint host,
headers `TTL` (43200 for new mail, 300 for a test), `Urgency: normal`,
`Topic: mail` (new mail only: a newer notice replaces a queued one),
`Content-Encoding: aes128gcm`, `Content-Type: application/octet-stream`,
`Authorization: vapid t=<ES256 JWT>, k=<public key>`. The JWT's `aud` is
`https://<endpoint host>`, `exp` 12 hours ahead, `sub`
`mailto:push@offtray.invalid`.

## Rules the transport enforces

- Endpoint: `https://` only, at most 2048 printable ASCII characters, no
  user information, no fragment, no IP literal, port 443 or none, host on
  the allowlist (`*.push.apple.com`, `fcm.googleapis.com`,
  `updates.push.services.mozilla.com`, `*.notify.windows.com`).
- Keys: `p256dh` a valid uncompressed P-256 point, `auth` 16 octets, both
  base64url and length-bounded before decoding.
- Every resolved address must be public (no loopback, private, CGNAT,
  link-local or metadata, multicast, documentation or reserved ranges; IPv6
  unique-local, link-local, and IPv4-mapped, -compatible, NAT64 and 6to4
  forms of private IPv4 addresses). One non-public answer refuses the host;
  the connection goes to an address that was checked.
- Timeouts: resolve 5 s, connect + TLS 10 s, whole exchange 20 s; the
  cancellation token is honoured first. No redirects (a 3xx is a rejection),
  no proxy, response bodies read up to 8 KiB and discarded, `Retry-After`
  capped at one hour. One fresh connection per message; nothing idles.

## Tests

```sh
cargo test -p offtray-push
```

- RFC 8291 section 5 / Appendix A: every intermediate value (ECDH secret,
  `PRK_key`, IKM, PRK, CEK, NONCE) and the exact 144-octet body; decryption
  of that body with the receiver's key.
- RFC 8188 section 3.1 and 3.2 examples (single record; 25-octet records
  with a key id and padding).
- Endpoint allowlist and SSRF cases, key validation, the public-address
  table (IPv4, IPv6, mapped forms), VAPID signing and verification.
- `tests/fake_service.rs`: the real transport against a local HTTPS fake
  (test CA from `rcgen`): the body decrypts to the exact payload, the VAPID
  token verifies with `aud`/`sub`/`exp`, headers, 404/410/413/429/5xx/3xx,
  cancellation of a hanging service, a certificate for another host.
