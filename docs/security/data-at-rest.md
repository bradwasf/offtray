# Data at rest

What Offtray stores on the server's disk, how it is encrypted, where the keys
are, and what that protects against.

## What is stored, and how

| Data                                                                                                                                              | File                                    | Protection                                                                                                                            |
| ------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| Message metadata, bodies, search index, drafts, outbox, sessions (hashed), passkeys, recovery and one-time code hashes, preferences, security log | `<data-dir>/mail.db` (+ `-wal`, `-shm`) | SQLCipher 4: AES-256-CBC per 4096-byte page with HMAC-SHA512, random per-file salt, no plaintext header; raw 256-bit **database key** |
| Raw messages and attachments                                                                                                                      | `<data-dir>/blobs/<shard>/<id>.otb`     | AES-256-GCM streaming AEAD (STREAM, 64 KiB segments), per-blob keys derived with HKDF-SHA-512 from the separate 256-bit **blob key**  |
| Provider credentials (key-file installs)                                                                                                          | `<data-dir>/secrets.json`               | AES-256-GCM per entry, bound to the entry name, under the **secret-store key**                                                        |
| Provider credentials (Keychain installs, desktop app)                                                                                             | macOS login Keychain                    | Keychain item encryption (protected by the user's login keychain)                                                                     |
| Configuration                                                                                                                                     | `<data-dir>/offtray.toml`               | No secrets; mode 0600                                                                                                                 |

Files are created 0600 and directories 0700. SQLite temporary data stays in
memory (`temp_store=MEMORY`), and `secure_delete` is on. The store verifies at
every open that the database is actually encrypted (it refuses a plaintext
file) and checks integrity in `doctor`. Tests search every file of the data
directory, including the WAL and backups, for canary strings in UTF-8 and
UTF-16.

### How long history is kept

The server prunes the database when it starts and once a day after that:

- Expired sessions and spent setup, pairing and one-time codes are removed.
- Results of actions you took (used to replay a retried request and to undo
  an action), and the record of the provider changes they made once those
  changes went through, are kept for **30 days**. After that, an action can
  no longer be undone. Changes still waiting to go to your provider, and
  ones that failed, are never pruned.
- The security log is kept for **365 days**.

## Where the keys are

The database key, blob key and server secret are three independent random
256-bit values (plus the secret-store key on key-file installs). Nothing is
derived from or stored beside the data it protects.

| Install                                         | Keys                                                                                                                      |
| ----------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| Headless on macOS (default)                     | Login Keychain, service `app.offtray.server`, not synchronizable                                                          |
| Headless with `--key-files`; every other system | Key files (32 raw bytes, 0600) in a 0700 directory outside the data directory, by default `<data-dir>.keys`               |
| Desktop app, host mode                          | Login Keychain, service `app.offtray.Offtray.database`; server secret and credentials under `app.offtray.Offtray.secrets` |

The Keychain items use the login keychain rather than the data-protection
keychain, because an unsigned or ad hoc signed binary cannot hold the
entitlement the data-protection keychain needs.

## What encryption at rest protects against

- Someone who copies the data directory, a backup or the disk **without the
  keys**: they get ciphertext only.
- A stolen machine or disk, **if** the keys are not readable from it. With the
  Keychain, items are protected by the login keychain (unlocked when the user
  logs in). With key files on the same disk, the protection depends on
  full-disk encryption (FileVault on macOS, LUKS or similar on Linux). Turn it
  on.
- Tampering with database pages or blob files: detected (HMAC per page, AEAD
  per segment) rather than silently accepted.

## What it does not protect against

- **Code running as the same OS user** as the server: malware, a compromised
  dependency, a browser extension with file access, or an unrestricted local
  coding agent. Such code can read key files, request the Keychain items,
  read the running server's memory or drive the running server through a
  stolen session. Neither the Keychain nor database encryption stops it.
- **Root or an administrator** on the server host.
- **A running server**: while it runs, the keys are in its memory and the data
  is readable through the API by anyone with a valid session.
- **Mail at your providers**, and mail in transit between other mail servers.
- It is **not end-to-end encryption**: the server, and your provider, handle
  plaintext mail.

Recommendations: full-disk encryption on the server host; a dedicated OS
account (or machine) for the server; keys backed up separately from data
backups; no untrusted software or unrestricted agents under the server's
account.

## On your devices

The server is the only place mail is stored. A signed-in browser keeps, for
the server's origin only:

- the `HttpOnly` session cookie (scripts cannot read it);
- the **session token** in `localStorage` (`offtray.session.v1`), the second
  credential every session request sends. It is useless without the cookie,
  other origins and ports cannot read it, and the UI removes it on sign-out,
  on any `401` and when the server ends the session;
- layout and appearance preferences.

Never mail content, addresses, codes or provider credentials. API responses
are sent with `Cache-Control: no-store`. In the desktop app's host mode the
app hands the token to the page's main frame and nothing is stored. A device
that is lost while signed in is handled by revoking its session
([incident response](incident-response.md)).

## Setup-code file

When the server runs without a terminal, the owner setup code (and a pairing
code from `offtray-server setup-code`) is written to `setup-code.txt` in the
data directory, mode 0600, and deleted once a code was used. It is a
short-lived sign-in secret in plain text, protected by file permissions only:
anyone who can read the server user's files can use it while it is valid.

## Backups

| Backup                                  | What it is                                                                                | Protection                                                                                                                                                                                                                                                                |
| --------------------------------------- | ----------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Local (`backup --out DIR`)              | `mail.db` snapshot (`VACUUM INTO`), referenced `blobs/`, `manifest.json`, `manifest.hmac` | Same as the data directory: the database key and blob key. The manifest (every path, size and SHA-512, schema, time) is authenticated with HMAC-SHA-512 under a key derived (HKDF-SHA-512) from the database key, so a changed, missing, added or swapped file is refused |
| To a recipient (`--recipient`, `.otbk`) | The same files packed in one archive, then encrypted to an X-Wing public key              | Both of the above **and** X-Wing (ML-KEM-768 + X25519) key encapsulation with AES-256-GCM in 64 KiB segments (STREAM). Reading it needs the recipient private key, its passphrase **and** the installation keys                                                           |
| Recipient private key (`backup-key`)    | `recipient.key`, meant to live off the server                                             | Sealed with a passphrase: Argon2id (64 MiB, 3 passes, 4 lanes by default) then AES-256-GCM, with the public key and parameters authenticated                                                                                                                              |

No backup contains the keys, `offtray.toml` or provider credentials; the
`backup` summary says so. `restore` verifies the manifest and every file
before it changes anything, opens a staged copy with the current build, and
never deletes the data it replaces (it renames it aside). Restored files are
0600 in 0700 directories. Tests restore into a fresh directory and search
every restored file for canary strings, as for the data directory.

What the recipient encryption adds: someone who obtains a backup **and** the
installation keys (for example from the server itself) still cannot read it
without the offline private key and its passphrase. It does not protect a
backup from someone who has all three, and it does not make the server's own
data directory any safer.

A backup is only as safe as the place its keys are kept: store key backups
apart from data backups, and the recipient private key apart from both. See
[`../self-hosting/server.md`](../self-hosting/server.md).

## Post-quantum note

All at-rest encryption uses 256-bit symmetric keys, which keep about 128-bit
strength against Grover's algorithm. Backups encrypted to a recipient use
X-Wing (draft-connolly-cfrg-xwing-kem-10), a hybrid of ML-KEM-768 (FIPS 203)
and X25519: a recorded `.otbk` file stays confidential unless both are
broken. Design and wire format:
[ADR 0020](../architecture/adr/0020-backups-to-an-offline-recipient-key.md)
and [`crates/offtray-security/README.md`](../../crates/offtray-security/README.md).
