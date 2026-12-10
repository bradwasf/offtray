# offtray-release-sign

Signed release manifests. A manifest lists every artifact of a release by
name, size and SHA-512; it is signed with Ed25519 (RFC 8032) **and**
ML-DSA-65 (FIPS 204) and verifies only if **both** signatures verify. One
small command-line tool, used by the release workflow to sign and by anyone
to check a download. Design: [ADR 0021](../../docs/architecture/adr/0021-signed-release-manifests.md).
How users verify: [docs/security/verifying-releases.md](../../docs/security/verifying-releases.md).

Depends on `offtray-security` (the hybrid signature, sealed key files,
armour, passphrase input; built without passkeys) and `aws-lc-rs`
(SHA-512), `lexopt`, `thiserror`. No new cryptography: the signature is
`offtray_security::crypto::hybrid_sig`, the key file is
`offtray_security::crypto::key_file`.

## Commands

```text
offtray-release-sign keygen --private-out FILE --public-out FILE [--passphrase-fd N]
offtray-release-sign manifest --release TAG --out FILE ARTIFACT...
offtray-release-sign sign --manifest FILE (--key-file FILE | --key-fd N) [--passphrase-fd N] --out FILE
offtray-release-sign verify --manifest FILE --signature FILE --public-key FILE --expect-release TAG [--artifacts DIR] [ARTIFACT...]
offtray-release-sign fingerprint --public-key FILE
```

- The private key is read from a file or an inherited descriptor, its
  passphrase from the terminal (echo off) or a descriptor. Neither is ever
  accepted on the command line or from the environment.
- `sign` refuses a manifest that does not parse, and checks the new
  signature under the key's public key before writing it.
- `verify` exits 0 only if both signatures verify, the manifest's release
  tag is exactly `--expect-release TAG`, and every named artifact (or, with
  `--artifacts DIR`, every listed artifact in `DIR`) has the listed size and
  SHA-512; 1 on any mismatch; 2 on a usage error. **Always pass
  `--expect-release`** with the tag you meant to download: every past
  release is validly signed too, so without it an older (or otherwise
  unintended) release with its genuine manifest passes the check. Without
  the flag `verify` still checks the signature and the files, and prints a
  warning naming the release it found.
- Library: `verify_manifest` checks both signatures and parses;
  `check_release(&manifest, tag)` is the exact tag comparison
  (`ReleaseError::WrongRelease`).

## Formats

**Manifest** (UTF-8, `\n`, ends with `\n`, strict: one canonical encoding):

```text
offtray-release-manifest v1
release v0.1.0
artifact 24 <128 lowercase hex> Offtray_0.1.0_aarch64.dmg
artifact 300000 <128 lowercase hex> offtray-server-0.1.0-aarch64-apple-darwin.tar.gz
```

Tag: 1-64 of `A-Z a-z 0-9 . _ + -`. Size: decimal, no leading zeros. Name:
1-200 of the same characters, not starting with `.`, unique, sorted
bytewise. At least one artifact. Anything else is rejected, before and
after signing.

**Signature**: `hybrid_sign(private key, manifest bytes, context
"offtray-release-manifest-v1")`. Both algorithms sign
`"offtray-hybrid-sig-v1/Ed25519+ML-DSA-65" || 0x00 || len(context) ||
context || manifest`. Encoding (3374 bytes): `0x01 || Ed25519 signature
(64) || ML-DSA-65 signature (3309)`, armoured as `OFFTRAY RELEASE MANIFEST
SIGNATURE`.

**Public key** (1985 bytes): `0x01 || Ed25519 public key (32) || ML-DSA-65
public key (1952)`, armoured as `OFFTRAY RELEASE SIGNING PUBLIC KEY`.
**Fingerprint**: first 16 bytes of SHA-512(public key) as four groups of 8
hex digits.

**Private key**: `0x01 || Ed25519 seed (32) || ML-DSA-65 seed (32)`, sealed
with a passphrase (Argon2id, then AES-256-GCM; the `OTSK` format of
`offtray_security::crypto::key_file`, kind 2) and armoured as
`OFFTRAY RELEASE SIGNING PRIVATE KEY`.

Armour: `-----BEGIN <label>-----`, standard base64 in lines of 64, `-----END
<label>-----`, nothing else (see `offtray_security::crypto::armor`).

## Tests

`cargo test -p offtray-release-sign`: canonical encoding and strict parsing;
sign and verify; a changed, truncated or unlisted artifact; a changed
manifest (digest, size, tag, added or removed line); a changed byte in the
version, Ed25519 or ML-DSA-65 part of the signature; an Ed25519 half and an
ML-DSA-65 half from different keys; another context; the wrong key; and the
binary end to end (passphrase over a pipe, wrong passphrase writes nothing,
exit codes). Keys are generated per test; none is a real key.
