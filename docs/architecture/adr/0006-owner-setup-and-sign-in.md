# 0006. Owner setup, pairing codes, passkeys, recovery codes, re-authentication

**Status:** accepted (revised after the security review: findings F-01, F-02,
F-06, F-07)

## Context

A freshly started server must not belong to whoever reaches it first, must
not ship a default password, and must let the owner add devices and get back
in after losing one.

## Decision

- **Owner setup code.** While nobody owns the server, it mints a single-use
  setup code (20 characters, 100 bits, valid 24 h) for its own console only:
  printed when stderr is a terminal, otherwise written to
  `<data-dir>/setup-code.txt` (0600) with only the path printed, because
  service logs may be readable by other accounts (F-07). The file is deleted
  once a code was used. The first successful enrolment makes the server
  owned; setup codes are never accepted again.
- **Pairing codes.** A signed-in device with a recent sign-in, or
  `offtray-server setup-code` on the console after setup, mints a pairing
  code that signs in one more device (12 characters, 60 bits, 10 min, single
  use, one active at a time).
- **No lockout** (F-06). Wrong guesses never burn a code or lock the desktop
  bootstrap secret: burning only gave an attacker a way to deny the owner
  sign-in. Guessing is bounded by rate limits, expiry and entropy instead:
  the global enrolment bucket allows 20 attempts, then one per 15 s, so a
  pairing code's 10 minutes allow at most about 60 guesses against 2^60 values
  (success probability below 1e-16), and a setup code's 24 hours about 5,780
  against 2^100. Codes are compared in constant time.
- **Passkeys** through `webauthn-rs` 0.6 (kanidm), only on a registered HTTPS
  origin with a relying-party ID; user verification and discoverable
  credentials required, attestation `none`. Ceremony state stays in memory.
  Offtray adds checks the library does not make: byte-exact origin
  comparison, refusal of `crossOrigin` and `topOrigin`, user-handle check at
  sign-in, credential-id uniqueness, its own counter-regression check with
  compare-and-set. Changing the RP ID deletes passkeys registered under the
  old one.
- **Recovery codes.** 10 codes, shown once, stored as SHA-384 hashes, single
  use; regenerating invalidates the old set.
- **Desktop bootstrap.** The per-launch secret from `init` (256 bits) is
  single use and rate limited; wrong attempts never lock it.
- **Sessions** are 256-bit opaque tokens stored as hashes, 30-day absolute
  lifetime, 7-day idle timeout, revocable; every sign-in creates a new token
  (no fixation). Each session also has a **session token** that sign-in
  responses return and every session request must send next to the cookie
  (F-02; see [0007](0007-request-origin-model.md)).
- **Re-authentication rule.** Changing the host configuration, regenerating
  recovery codes, registering or deleting a passkey, **minting a pairing
  code** and removing an account also require a recent sign-in: the owner
  signed in on that session less than 60 minutes ago, or it is a desktop
  session. The sign-in time (`authenticated_at`, schema version 4) is never
  renewed by anything a session can do for itself (F-01): a session created
  with a pairing code inherits the minting session's sign-in time, a rotation
  keeps it, and only a console pairing code (`setup-code`) counts as fresh,
  because the console proves local presence. Refused requests get `403`; the
  UI offers "Sign out and sign in again".
- **Last-passkey rule.** On a headless server, deleting the last passkey is
  refused when no unused recovery code exists.

## Consequences

- Whoever controls the server's console can always get back in (`setup-code`
  prints a pairing code after setup). That is deliberate: console access
  already implies access to the keys.
- An attacker within the rate limits can make the owner's own attempts wait
  for the shared global bucket, but can no longer burn the owner's code.
- The setup-code file is a plain-text secret protected by file permissions
  for up to 24 hours (or until used).
- Passkeys inside the desktop app's webview are not expected to work for
  self-hosted domains and are untested; pairing codes work everywhere.
- `webauthn-rs` is MPL-2.0 under a scoped exception
  ([0002](0002-license-and-dependency-policy.md)) and brings its own
  RustCrypto P-256/P-384/RSA stack beside AWS-LC.

## Alternatives considered

- **Passwords.** Rejected: a default or owner-chosen password is phishable and
  reusable; the setup code proves local presence instead.
- **`passkey-auth` 0.3** (the earlier choice), **`webauthn_rp`**,
  **`structured-webauthn`**: rejected for maturity or failing advisories.
- **Persisting WebAuthn challenges.** Rejected: an fsynced write on every
  unauthenticated attempt; a restart only means the user retries.
- **Burning codes after a few wrong guesses** (the original design). Replaced
  after review finding F-06: it let anyone who could reach the server deny the
  owner sign-in, while rate limits and entropy already bound guessing.
