# 0009. Cryptography and post-quantum policy

**Status:** accepted, implementation in progress. TLS, storage and the
hybrid helpers are implemented, and so are backups encrypted to an offline
X-Wing recipient key ([0020](0020-backups-to-an-offline-recipient-key.md))
and dual-signed release manifests
([0021](0021-signed-release-manifests.md)). No release has been signed yet:
the release workflow has never run and no project key exists.

## Context

Mail is long-lived. Traffic recorded today could be decrypted later by an
attacker with a large quantum computer ("harvest now, decrypt later").
Offtray cannot change the providers or Apple's platform, but it can choose
what it controls.

## Decision

- **No new primitives.** AWS-LC (through `aws-lc-rs` and Rustls), SQLCipher
  and audited RustCrypto crates only. Constructions that combine primitives
  follow published designs and their wire formats are documented in
  `crates/offtray-security/README.md`. Contributors use the helpers in
  `offtray-security`.
- **TLS** (`offtray-tls`): key-exchange preference `X25519MLKEM768`, then
  `X25519`, then `P-256`. Outbound: TLS 1.2 minimum, 1.3 preferred. Built-in
  HTTPS listener: TLS 1.3 only. Verification always on, no switch to relax it,
  no plaintext fallback. The negotiated group is recorded per account and the
  UI reports whether each connection is hybrid post-quantum. Hybrid applies
  only when the peer supports it; otherwise the connection is classical.
- **At rest**: 256-bit symmetric keys everywhere (SQLCipher AES-256, blob
  store AES-256-GCM, secret store AES-256-GCM). Grover's algorithm leaves
  about 128-bit strength.
- **Hashing and integrity**: SHA-384, SHA-512, HMAC-SHA-512, HKDF-SHA-512.
  Passphrase-derived keys: Argon2id.
- **Hybrid helpers** in `offtray-security::crypto`: X-Wing
  (draft-connolly-cfrg-xwing-kem-10, ML-KEM-768 + X25519) with a streaming
  recipient format for backups; an earlier hybrid KEM that combines
  ML-KEM-768 and X25519 with HKDF-SHA-512, kept for existing callers; and
  hybrid signatures (Ed25519 **and** ML-DSA-65, both must verify) for
  project-signed manifests.
- **Keys are separated by purpose**: database key, blob key, server secret
  (and the secret-store wrapping key on key-file installs) are independent
  random values; nothing is derived from or stored beside the data it
  protects.

## Consequences

Not post-quantum, and outside the project's control: Apple code signing and
notarization, WebAuthn passkeys (platform authenticator algorithms: ES256,
ES384, RS256), Tailscale/WireGuard transport, and any provider that does not
offer a hybrid TLS group. The loopback HTTP connection between the desktop
app and its server is not encrypted (it never leaves the machine).

AWS-LC does not expose deterministic ML-KEM encapsulation, so there is no
ML-KEM known-answer test; it is covered by round trips, tamper tests and the
FIPS 203 key-structure check.

## Alternatives considered

- **Post-quantum only (no classical component).** Rejected: hybrid keeps
  classical security if a new scheme is broken.
- **Prefer classical groups and wait.** Rejected: harvest-now-decrypt-later
  applies to mail today.
