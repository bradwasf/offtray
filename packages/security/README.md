# @shm/security

Small, dependency-free security helpers for the server: sessions, CSRF,
bootstrap-secret exchange, Host/Origin guards, cookies, rate limiting, the
secret-store interface, and the project's cryptographic helpers. Depends only
on `@shm/contracts` and `node:crypto` (Node 24 with an OpenSSL that provides
ML-KEM and ML-DSA; developed against OpenSSL 4.1). Nothing here invents a
primitive.

```ts
import {
  SessionManager,
  BootstrapSecret,
  resolveOriginPolicy,
  checkHost,
  checkOrigin,
} from '@shm/security';
```

## Tokens

| Export                      | Purpose                                                                               |
| --------------------------- | ------------------------------------------------------------------------------------- |
| `randomToken(bytes = 32)`   | CSPRNG token, base64url, default 256 bits                                             |
| `constantTimeEqual(a, b)`   | Constant-time comparison (both sides hashed to SHA-384 first, so lengths do not leak) |
| `hashToken(token)`          | SHA-384, base64url. The only form of a session token that is ever stored              |
| `hmacSha512(key, ...parts)` | HMAC-SHA-512 over length-prefixed parts                                               |
| `Clock`, `systemClock`      | `() => epoch ms`, injected everywhere for tests                                       |

## Sessions

`SessionStore` is a synchronous persistence port. `@shm/storage` implements it
structurally as `store.sessions`; `MemorySessionStore` is for tests and demo
mode.

```ts
const sessions = new SessionManager({
  store: store.sessions,            // SessionStore
  csrfSecret,                       // >= 32 random bytes, keep in the secret store
  absoluteTtlMs: 30 * 86_400_000,   // default 30 days
  idleTimeoutMs: 7 * 86_400_000,    // default 7 days
  touchIntervalMs: 60_000,          // last-seen write throttle, default 60 s
  clock,
});
const { token, session, csrfToken } = sessions.create({ kind: 'desktop', deviceName: 'Mac' });
sessions.validate(cookieValue);     // { ok: true, session } | { ok: false, reason: 'malformed'|'unknown'|'expired'|'idle' }
sessions.rotate(token);             // new token + new id, old one invalid (fixation defence); null if invalid
sessions.revoke(id); sessions.revokeAll(exceptId?); sessions.list(); sessions.pruneExpired();
sessions.csrfTokenFor(session.id);  // HMAC-SHA-512(csrfSecret, "shm-csrf-v1", sessionId)
sessions.verifyCsrf(session.id, req.headers['x-csrf-token']); // constant time
```

- Tokens are 256-bit random values; the store sees only `hashToken(token)`.
- `validate` enforces absolute expiry and idle timeout and deletes such
  sessions on sight. Last-seen is written at most once per `touchIntervalMs`.
- CSRF tokens are derived, not stored. If `csrfSecret` is per-launch they
  change on every restart (clients refetch `GET /auth/session`).

## Desktop bootstrap

```ts
const bootstrap = new BootstrapSecret(init.bootstrapSecret, { maxFailures: 5 });
bootstrap.verify(body.bootstrapSecret); // 'ok' | 'invalid' | 'locked' | 'consumed'
```

Holds only a SHA-384 digest; constant-time; single use (a replay of the
correct secret after success returns `consumed`); locks permanently after
`maxFailures` wrong attempts (the shell restarts the server with a new secret).

## Request guards (pure functions)

```ts
const policy = resolveOriginPolicy({ port, canonicalOrigin: null }); // throws on a malformed canonical origin
checkHost(req.headers.host, policy); // { ok: true } | { ok: false, reason }
checkOrigin(
  { method, origin: req.headers.origin, secFetchSite: req.headers['sec-fetch-site'] },
  policy,
);
decideForwarded({ remoteAddress, headers, trustedProxies: [] });
```

**Host** (DNS-rebinding defence): the header is lowercased (hostnames are
case-insensitive) and must then equal one of `127.0.0.1:<port>`,
`localhost:<port>` (plus the bare names when the port is 80), or the
canonical origin's host (with or without its default port). Rejected:
missing or repeated headers, trailing dots, userinfo, IPv6 literals
(`[::1]`, `[::ffff:127.0.0.1]`), alternative IPv4 spellings (`127.1`,
`0x7f.0.0.1`, `2130706433`), other ports, other hosts, whitespace, lists, and
any character outside `[a-z0-9.:-]`.

**Origin:**

| Request                                           | Rule                                                                                                                                                                                                                                                                                                                    |
| ------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| State-changing (every method except GET and HEAD) | `Origin` must be present, not `null`, and byte-for-byte equal to an allowed origin (`http://127.0.0.1:<port>`, `http://localhost:<port>`, the canonical origin). If `Sec-Fetch-Site` is sent it must be `same-origin`. Non-GET requests additionally need the CSRF token (checked by the HTTP layer with `verifyCsrf`). |
| GET / HEAD                                        | `Origin` may be absent (navigations and same-origin GETs usually omit it). If present it must be allowed; `null` is rejected. If `Sec-Fetch-Site` is sent it must be `same-origin` or `none` (typed URL, bookmark). `same-site` is rejected because every other port on 127.0.0.1 is "same site".                       |

Origins are compared exactly, not lowercased: browsers always serialize them
in lowercase, so a non-canonical spelling is not a browser and is rejected.

**Forwarded headers** are ignored unless the socket peer is listed in
`trustedProxies`. Even then they only yield a client address (right-most
`X-Forwarded-For` hop that is not a trusted proxy), protocol and host for
logging and rate limiting. They are never authentication.

**Cookies:** `buildSessionCookie({ value, secure, maxAgeSeconds? })` produces
`shm_session=<v>; Path=/; HttpOnly; SameSite=Strict` on loopback HTTP and
`__Host-shm_session=<v>; Path=/; HttpOnly; SameSite=Strict; Secure` on HTTPS
(`policy.secure`). Never a `Domain`. `buildClearedSessionCookie(secure)`,
`readSessionCookie(cookieHeader, secure)` (returns null on duplicates, which
defeats cookie tossing).

## Rate limiting

`new TokenBucketLimiter({ capacity, refillPerSecond, maxKeys = 10_000, clock })`,
`take(key, cost = 1)` returns `{ allowed, remaining, retryAfterMs }`. Memory is
bounded by `maxKeys` with LRU eviction.

## Secret store

```ts
interface SecretStore {
  get(key): Promise<string | null>;
  set(key, value): Promise<void>;
  delete(key): Promise<void>;
}
```

Keys must match `SecretKey` from contracts. Implementations: `MemorySecretStore`
and `FileSecretStore` (headless/dev). The macOS Keychain store lives in the
shell and is reached over the desktop IPC pipe.

`await FileSecretStore.open({ path, keyFilePath })`:

- The wrapping key file is owner-supplied: exactly 32 raw bytes, or 64 hex
  characters, or 43 base64/base64url characters. It must be a regular file
  owned by the current user with no group/other permission bits, and it must
  not live in the same directory as the store. Otherwise `open` refuses.
- File format: `{"v":1,"entries":{"<key name>":"<base64url AEAD frame>"}}`.
  Key names are visible; values are sealed separately with `aeadSeal` under
  the wrapping key with AAD `"shm-secret-store-v1\0" || key name`, so sealed
  values cannot be swapped between names.
- Writes are atomic: temp file in the same directory created `O_EXCL` with
  mode 0600, write, `fsync`, `rename`, `fsync` of the directory. Operations
  are serialized per instance. An existing store file with group/other
  permissions is refused.

## Cryptography

All constructions below are compositions of standard primitives provided by
OpenSSL through `node:crypto`. The combiners follow published patterns; they
are not new primitives.

### AEAD: `aeadSeal(key, plaintext, aad?)` / `aeadOpen(key, frame, aad?)`

AES-256-GCM, 32-byte key, random 96-bit nonce, 128-bit tag.

```
frame = 0x01 (version) || nonce (12) || ciphertext || tag (16)
GCM AAD = "shm-aead-v1" || 0x00 || 0x01 || caller AAD
```

`aeadOpen` throws `AeadError` on any tampering, truncation, unknown version,
wrong key or wrong AAD. Random nonces are safe for up to 2^32 messages per key.

### Hybrid KEM: ML-KEM-768 + X25519

`generateHybridKemKeyPair()`, `hybridEncapsulate(publicKey)`,
`hybridDecapsulate(privateKey, ciphertext)`, `hybridKemPublicKeyFromPrivate`.

```
public key  (1217) = 0x01 || ML-KEM-768 encapsulation key (1184) || X25519 public key (32)
private key   (97) = 0x01 || ML-KEM-768 seed d||z (64, FIPS 203)  || X25519 private key (32)
ciphertext  (1121) = 0x01 || ML-KEM-768 ciphertext (1088)         || X25519 ephemeral public key (32)

ss_M = ML-KEM-768.Decaps / Encaps            (32 bytes)
ss_X = X25519(ephemeral, recipient)          (32 bytes; all-zero output rejected, RFC 7748 6.1)
shared secret (32) = HKDF-SHA-512(
    salt = "shm-hybrid-kem-v1/ML-KEM-768+X25519/HKDF-SHA-512",
    IKM  = ss_M || ss_X || ct_X || pk_X || ct_M || pk_M,
    info = "shm-hybrid-kem-v1 shared secret", L = 32)
```

This follows the X-Wing combiner (draft-connolly-cfrg-xwing-kem: hash both
shared secrets together with the X25519 ciphertext and public key under a
domain-separation label) and the generic dual-PRF "concatenate then KDF"
combiner used by TLS 1.3 hybrid key exchange (draft-ietf-tls-hybrid-design)
and HPKE-style key schedules. It additionally binds the ML-KEM ciphertext and
public key, which X-Wing omits as an optimization. All inputs have fixed
lengths, so concatenation is unambiguous. The secret is secure if either
ML-KEM-768 or X25519 is.

A tampered ML-KEM ciphertext does not raise an error (ML-KEM uses implicit
rejection); it yields a different secret, so always use the secret with an
AEAD, as `sealToRecipient` does.

### Sealed envelopes: `sealToRecipient(publicKey, plaintext, aad?)` / `openFromRecipient(privateKey, envelope, aad?)`

```
envelope = 0x01 || hybrid KEM ciphertext (1121) || AEAD frame
AEAD key = hybrid shared secret (fresh per envelope)
AEAD AAD = "shm-sealed-v1" || 0x00 || 0x01 || hybrid KEM ciphertext || caller AAD
```

### Hybrid signatures: Ed25519 AND ML-DSA-65

`generateHybridSigningKeyPair()`, `hybridSign(privateKey, message, context)`,
`hybridVerify(publicKey, message, signature, context)`,
`hybridSigningPublicKeyFromPrivate`.

```
public key  (1985) = 0x01 || Ed25519 public key (32) || ML-DSA-65 public key (1952)
private key   (65) = 0x01 || Ed25519 private key (32) || ML-DSA-65 seed xi (32, FIPS 204)
signature   (3374) = 0x01 || Ed25519 signature (64)  || ML-DSA-65 signature (3309)
signed message M'  = "shm-hybrid-sig-v1/Ed25519+ML-DSA-65" || 0x00 || len(context) (1 byte) || context || message
```

Both algorithms sign the same `M'` (pure Ed25519, pure ML-DSA with an empty
FIPS 204 context). `hybridVerify` returns true only if the encoding is exact
and BOTH signatures verify; it never throws on bad input. The domain prefix
prevents either half from being reused as a plain signature over `message`.
This is the AND-composition used by composite signature drafts
(draft-ietf-lamps-pq-composite-sigs).

### Passphrase KDF: `deriveKeyFromPassphrase(passphrase, salt, params = ARGON2ID_DEFAULTS)`

Argon2id via `crypto.argon2`. Defaults are RFC 9106 section 4, second
recommended option: `memoryKiB = 65536` (64 MiB), `passes = 3`,
`parallelism = 4`, `tagLength = 32`. Salt: 16 random bytes (`generateKdfSalt`).
Parameters below 19 MiB / 2 passes are refused (OWASP minimum). Store the
parameters next to the salt so they can be raised later. Passphrases are NFC-normalized.

## Redaction

- `PINO_REDACT_PATHS`: paths for pino's `redact` option (cookies, authorization,
  `x-csrf-token`, `set-cookie`, passwords, tokens, secrets, keys).
- `redact(value)`: deep copy that replaces values of sensitive keys
  (`SENSITIVE_KEYS`, case- and separator-insensitive) with `[REDACTED]` and
  scrubs `Bearer`/`Basic` credentials inside strings. Handles cycles and errors.
- `SecurityEventType`: names for the security event log
  (`store.securityEvents.append(type, ...)` in `@shm/storage`).

## Tests

`corepack pnpm --filter @shm/security test`: session lifecycle (expiry, idle,
throttled touch, rotation/fixation, revocation), CSRF, bootstrap replay and
lockout, rate limiter bounds, Host/Origin matrices including DNS-rebinding
hosts, forwarded headers, cookies, AEAD tampering, hybrid KEM per-half
tampering, hybrid signatures failing when either half is tampered or swapped,
Argon2id, redaction, and `FileSecretStore` permission refusal, atomicity and
plaintext-canary absence.
