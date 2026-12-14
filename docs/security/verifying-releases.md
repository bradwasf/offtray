# Verifying a download

**Status: there are no releases yet, and no project signing key exists.**
This page describes how releases will be checked once they exist. Until the
project publishes its signing public key and fingerprint (here and in the
repository at `docs/security/offtray-release-signing.pub`), no download can
be verified this way.

Each release comes with two extra files:

- `offtray-release-manifest.txt`: every artifact's name, size and SHA-512;
- `offtray-release-manifest.sig`: a signature over that file with
  Ed25519 **and** ML-DSA-65 (post-quantum). Both must verify.

## Check a download

1. Build the checker from the source (it is small and has no network
   access):

   ```sh
   cargo build --release -p offtray-release-sign
   ```

2. Get the project's public key, `offtray-release-signing.pub`, from the
   repository, and compare its fingerprint with the one published in at
   least one other place you trust (the project website or the release
   notes):

   ```sh
   target/release/offtray-release-sign fingerprint --public-key offtray-release-signing.pub
   ```

3. Put the downloads, the manifest and the signature in one directory and
   verify, **always** with `--expect-release` set to the tag of the release
   you meant to download (exactly as the release page writes it, e.g.
   `v0.1.0`):

   ```sh
   target/release/offtray-release-sign verify \
     --manifest offtray-release-manifest.txt \
     --signature offtray-release-manifest.sig \
     --public-key offtray-release-signing.pub \
     --expect-release v0.1.0 \
     Offtray_0.1.0_aarch64.dmg
   ```

   Every release the project ever made is validly signed, including old
   ones with known bugs. Without `--expect-release`, a mirror or an attacker
   could hand you an older release with its own genuine manifest and
   signature and the check would pass (the tool then prints a warning).
   With it, a manifest for any other release fails (exit 1).

   Name the files you downloaded, or use `--artifacts DIR` to check every
   listed artifact in `DIR`. The output (example with a synthetic key):

   ```text
   Signature OK: release v0.1.0 manifest (as expected), key a395c56e f2a8b40e f0211ebf f1a3d9cf (Ed25519 and ML-DSA-65 both verify).
     OK      Offtray_0.1.0_aarch64.dmg
   All 1 artifact(s) match.
   ```

Exit status 0 means the signature verified and every named file matched.
Anything else means **do not use the file**: exit 1 is a failed check (a
changed file, a changed manifest, a wrong or damaged signature, the wrong
key, or a manifest for another release than `--expect-release`), exit 2 a
usage error.

Without the tool, `shasum -a 512 FILE` gives the SHA-512 to compare with the
manifest by eye; that checks the file against the manifest but not the
manifest's signature.

## What it proves, and what it does not

It proves that the files are the ones listed in a manifest signed with the
project's key for the release you named with `--expect-release`, and that
both signatures hold, so breaking one algorithm
alone is not enough to forge it. It does not prove that the key was not
stolen, that the source was free of bugs, or anything about a file not
listed in the manifest. The macOS app is also signed and notarized by Apple
when a Developer ID is configured; that is separate and not post-quantum.

Formats and design: [`crates/offtray-release-sign/README.md`](../../crates/offtray-release-sign/README.md),
[ADR 0021](../architecture/adr/0021-signed-release-manifests.md).

## For the maintainer: setting up signing

1. On an offline machine, create the key (it asks for a passphrase of at
   least 12 characters):

   ```sh
   offtray-release-sign keygen --private-out offtray-release-signing.key \
     --public-out offtray-release-signing.pub
   ```

2. Commit `offtray-release-signing.pub` as
   `docs/security/offtray-release-signing.pub` and publish its fingerprint
   in a second place.
3. In the repository's `release` environment (with required reviewers), add
   the secrets `RELEASE_SIGNING_KEY` (the whole content of the `.key` file)
   and `RELEASE_SIGNING_PASSPHRASE`. Keep an offline copy of both, apart.
4. Run the release workflow on the release tag with kind `release` (the
   Developer ID signing and notarization secrets must be set too). Its
   "signed release manifest" job writes and signs the manifest, verifies it
   against the committed public key and uploads `offtray-release-manifest.txt` and `.sig` as workflow artifacts.
   Attach both to the release with the artifacts. Without the two secrets
   the job says in the run summary that nothing was signed.

You can also sign by hand, with the key on an offline machine:

```sh
offtray-release-sign manifest --release v0.1.0 --out offtray-release-manifest.txt dist/*
offtray-release-sign sign --manifest offtray-release-manifest.txt \
  --key-file offtray-release-signing.key --out offtray-release-manifest.sig
```
