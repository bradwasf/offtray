# 0002. Apache-2.0 and the dependency license policy

**Status:** accepted

## Context

Offtray is meant to be audited, forked and self-hosted by anyone. Every
dependency is code that runs next to plaintext mail and credentials, so the
dependency policy is a security policy as much as a legal one.

## Decision

- The project is licensed under Apache-2.0 (`LICENSE`, `NOTICE`). Copyright
  holder: "The Offtray contributors" (`project.config.json`). Contributions
  are accepted under the same license (inbound = outbound), with no CLA.
- `deny.toml` (checked with `cargo deny check`) allows permissive licenses
  only: MIT, Apache-2.0 (also with the LLVM exception), BSD-2-Clause,
  BSD-3-Clause, ISC, Zlib, Unicode-3.0 and CC0-1.0. Every crate must come from
  crates.io; unknown registries and git sources are denied; yanked crates and
  known advisories fail the check, with no ignored advisories.
- `openssl` and `native-tls` are banned. `openssl-sys` is allowed only as the
  direct dependency of `libsqlite3-sys`, which appears only with
  `offtray-storage`'s opt-in `vendored-openssl` feature (see
  [0003](0003-encrypted-storage-sqlcipher.md)).
- Exceptions are scoped to named crates, never added to the global allow list:
  - **MPL-2.0 for the passkey relying party**: `webauthn-rs`,
    `webauthn-rs-core`, `webauthn-rs-proto`, `webauthn-attestation-ca`,
    `crypto-glue`. Reason: authentication is the most security-critical path,
    and a single-maintainer crate whose release line was days old was judged a
    larger supply-chain risk than file-level weak copyleft on a mature,
    widely deployed library (see [0006](0006-owner-setup-and-sign-in.md)).
  - **MPL-2.0 for the HTML sanitizer's CSS tokenizer**: `cssparser` and
    `dtoa-short`, pulled in by `ammonia`. Reason: sanitization goes through a
    maintained, widely reviewed library (see
    [0008](0008-hostile-mail-rendering.md)).
  - **`blessing` and `WTFPL` for `sqlcipher-src`**: SQLite's public-domain
    dedication and the bundled libtomcrypt (compiled only for wasm targets).

## Consequences

- MPL-2.0 files are used unmodified. Any change to them would have to be
  published under MPL-2.0.
- Adding a dependency means checking maintenance and license first
  (`AGENTS.md`); `cargo deny check` enforces the list.
- `webpki-roots` (CDLA-Permissive-2.0) cannot be used, which shaped the TLS
  root decision ([0010](0010-tls-trust-roots.md)) and ruled out `mail-send`.
- `NOTICE` refers to a `THIRD_PARTY_NOTICES.md` that does not exist yet; it
  must be generated before binaries are distributed.

## Alternatives considered

- **GPL/AGPL for the project.** Not chosen; the owner wanted the widest reuse.
- **Allow MPL-2.0 globally.** Rejected: every MPL crate should be a visible,
  justified decision.
- **`passkey-auth`, `webauthn_rp`, `structured-webauthn`** for passkeys:
  evaluated in November 2026 (see `crates/offtray-security/README.md`);
  rejected for maturity or for failing advisories.
