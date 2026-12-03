# 0020. Backups to an offline recipient key (X-Wing), authenticated manifests and verified restore

**Status:** accepted

## Context

Backups (ADR 0003, 0004) were snapshots under the installation's own keys:
whoever had the server's keys could read every backup, and a backup copied
off the machine was only as safe as those keys. There was no restore
command; the manual procedure did not check that a backup was complete or
unmodified beyond SQLCipher's page HMACs and the blob AEAD, which do not
notice a missing, extra or swapped file. Backups stored elsewhere are
long-lived, so "harvest now, decrypt later" applies (ADR 0009).

## Decision

**Manifest.** Every backup directory carries `manifest.json` (each file's
relative path, size and SHA-512, the schema version, the time and the
producing build) and `manifest.hmac`, HMAC-SHA-512 of the manifest under
`HKDF-SHA-512(salt "offtray-backup-manifest-v1", IKM database key, info
"manifest hmac-sha512", L 64)`. Only a holder of the installation keys can
make or check it. Restoring refuses a manifest that does not verify and any
listed file that is missing or differs. It copies only listed files: an
unlisted file in a backup directory is left behind and counted, one inside
an encrypted archive is refused. Anyone with the recipient public key can
build a well-formed archive, so an archive must start with `manifest.json`
and `manifest.hmac`; the MAC is checked before any data is written, and
then only the listed files are accepted, in the manifest's order and at
their listed sizes. Files of a backup directory must be regular files (no
links, FIFOs or devices) and are read only up to their listed size plus one
byte.

**Recipient encryption.** `backup --recipient PUBLIC_KEY` packs the backup
directory into one archive (a flat record format, `OTBA`) and encrypts it to
an X-Wing public key:

- KEM: X-Wing, draft-connolly-cfrg-xwing-kem-10 (ML-KEM-768 + X25519 with
  the SHA3-256 combiner). Public keys, ciphertexts and shared secrets are the
  draft's, checked against its test vectors.
- Data: the blob store's STREAM construction (Tink AES-GCM-HKDF streaming,
  64 KiB segments, ADR 0004) keyed by `HKDF-SHA-512(random salt, X-Wing
shared secret, "offtray-backup-stream-v1")`; the 1200-byte header (magic,
  version, KEM id, recipient fingerprint, X-Wing ciphertext, salt, nonce
  prefix) is the AAD of every segment.
- The inner data stays encrypted with the installation keys: restoring
  needs the recipient private key, its passphrase **and** the installation
  keys.

**Keys.** `backup-key` generates the X-Wing key pair. The private key file
is sealed with a passphrase: Argon2id (64 MiB, 3 passes, 4 lanes) then
AES-256-GCM, with the public key and parameters in clear and authenticated
(the `OTSK` format). Passphrases come from the terminal (echo off) or an
inherited descriptor, never argv or the environment. The private key is
never printed and is meant to live off the server.

**Private-key encoding.** aws-lc-rs 1.19 has no seeded ML-KEM key generation
and no SHAKE256, so the X-Wing private key is stored in the draft's expanded
form (ML-KEM-768 decapsulation key || X25519 scalar, 2432 bytes), which the
draft permits an implementation to keep (section 5.5.1). It is generated
with AWS-LC's randomized key generation and never exchanged with other
implementations. RustCrypto `ml-kem` and `shake` are test-only dependencies
that expand the draft's vector seeds; production code uses AWS-LC only.

**Restore.** `restore` verifies before it changes anything (manifest,
then every file; for `.otbk`, the fingerprint before the passphrase, then
every segment), previews the contents, refuses a newer schema, opens a
staged copy with the current build (migrations and integrity check), refuses
a non-empty target without `--replace`, and with it renames the current data
directory aside instead of deleting it. It refuses while a server holds
`server.lock` (an advisory `flock`). Restored files are 0600 in 0700
directories. Credentials are never restored; the owner re-authorises.

**Scheduled backups.** `[backup]` in `offtray.toml`: one timer armed for the
next due time (no polling), work on the low-priority blocking pool, retention
that only ever removes entries the schedule itself named.

## Consequences

- A backup copied off the machine can be made unreadable to someone who
  takes the server with its keys, and stays confidential unless both
  ML-KEM-768 and X25519 are broken.
- Losing the recipient private key or its passphrase makes those backups
  unreadable; the documentation and the command's output say so.
- An X-Wing key in seed form from another implementation cannot be
  imported; Offtray's public keys and ciphertexts interoperate.
- The ML-KEM half of encapsulation has no known-answer test (AWS-LC's
  encapsulation is randomized); decapsulation and the X25519 half are
  checked against the draft's vectors.
- `hybrid_kem` (the earlier HKDF-combined construction, ADR 0009) stays for
  existing callers; new recipient encryption uses X-Wing.

## Alternatives considered

- **age with a post-quantum plugin.** Rejected: a new dependency tree and a
  plugin protocol outside AWS-LC, for one construction we can express with
  the primitives already used.
- **HPKE (RFC 9180) with an X-Wing KEM.** Close to this design; the HPKE
  single-shot AEAD does not stream, and aws-lc-rs does not expose HPKE.
  Streaming over a KEM secret through the existing STREAM code is simpler
  and already tested.
- **The earlier `hybrid_kem` envelope.** Its combiner predates X-Wing and is
  not interoperable; X-Wing is the construction the IETF is standardising.
- **Seed-form private keys via RustCrypto in production.** Rejected: it
  would put a second ML-KEM implementation in the server's dependency tree
  for an encoding detail.
