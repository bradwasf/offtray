# 0006. Owner setup, pairing codes, passkeys, recovery codes, re-authentication

**Status:** accepted

## Context

A freshly started server must not belong to whoever reaches it first, must
not ship a default password, and must let the owner add devices and get back
in after losing one.

## Decision

- **Owner setup code.** While nobody owns the server, it prints a single-use
  setup code to its own console only (20 characters, 100 bits, valid 24 h,
  burned after 10 wrong attempts). The first successful enrolment makes the
  server owned; setup codes are never accepted again.
- **Pairing codes.** A signed-in device, or `offtray-server setup-code` on the
  console after setup, mints a pairing code that signs in one more device
  (12 characters, 60 bits, 10 min, one active at a time, burned after 5 wrong
  attempts).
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
- **Desktop bootstrap.** The per-launch secret from `init` is single use and
  locks after 5 wrong attempts.
- **Sessions** are 256-bit opaque tokens stored as hashes, 30-day absolute
  lifetime, 7-day idle timeout, revocable; every sign-in creates a new token
  (no fixation).
- **Re-authentication rule.** Changing the host configuration, regenerating
  recovery codes, deleting a passkey and removing an account also require a
  recent sign-in (a browser session younger than 60 minutes) or a desktop
  session.
- **Last-passkey rule.** On a headless server, deleting the last passkey is
  refused when no unused recovery code exists.

## Consequences

- Whoever controls the server's console can always get back in (`setup-code`
  prints a pairing code after setup). That is deliberate: console access
  already implies access to the keys.
- Wrong guesses burn the active code, so an attacker within the rate limits
  can force the owner to mint a new one (a denial of service, not a bypass).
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
