# 0003. Encrypted storage with SQLCipher

**Status:** accepted

## Context

The server keeps a local copy of the owner's mail, search index, drafts,
sessions and passkey credentials. If the disk, a backup or a stolen machine is
read while the server is not running, none of that should be readable.

## Decision

- One SQLite database (`<data-dir>/mail.db`, WAL) encrypted with SQLCipher
  through `rusqlite`'s `bundled-sqlcipher` (SQLCipher 4.20.0, SQLite 3.54.1):
  AES-256-CBC per 4096-byte page with HMAC-SHA512 per page, a random salt per
  file and no plaintext header. FTS5 search lives in the same encrypted file.
- The key is a **raw 256-bit random key** (`PRAGMA key = "x'<64 hex>'"`), so
  SQLCipher's passphrase KDF is bypassed. The key never sits next to the data:
  it is in the macOS Keychain or in a key file in a separate directory
  ([0005](0005-process-and-trust-model.md)).
- Encryption is **verified at open**, not assumed: a file starting with the
  plaintext SQLite header is refused; the cipher settings, HMAC and absence of
  a plaintext header are checked; an unkeyed connection must fail to read the
  schema. Tests search every file of the data directory for canary strings.
- The crypto provider of the page cipher is the platform's: CommonCrypto on
  macOS (no OpenSSL in the binary), the system `libcrypto` on Linux by default.
  For static Linux builds the opt-in feature `offtray-storage/vendored-openssl`
  compiles OpenSSL statically for SQLCipher's page cipher only; it is refused
  at compile time on Apple targets. TLS never uses OpenSSL.
- `temp_store=MEMORY` (SQLite temp files are not encrypted), `secure_delete`,
  `synchronous=FULL` with `fullfsync` on Apple platforms.
- Backups use `VACUUM INTO` on a keyed connection: an online, transactional,
  compact snapshot encrypted with the same key, plus the encrypted blob files
  it references. The online backup API was rejected because it copies free
  pages as they are.

## Consequences

- Losing the keys means losing the local store. The mail itself stays at the
  provider and can be synced again; app-local data (drafts not yet sent, pins,
  snoozes, priorities) cannot be recovered.
- The `openssl-sys` exception in `deny.toml` exists only for the opt-in static
  Linux feature. This record is the ADR that the `deny.toml` comment asks for.
- No Linux build has been run; the Linux rows of the build matrix come from
  the build script and a scratch-crate build on macOS.
- A possible later improvement: point SQLCipher at AWS-LC's libcrypto so a
  static Linux build needs no second crypto library. Not attempted.

## Alternatives considered

- **Application-level encryption of individual columns.** Rejected: leaks
  structure, indexes and search terms.
- **Full-disk encryption only.** Necessary but not sufficient: it does not
  protect backups or a running machine's copied files.
- **SQLCipher with a passphrase.** Rejected: a server that runs unattended has
  no one to type it; a raw random key from the keychain or a key file is
  stronger and simpler.
