# offtray-security

Authentication, request guards, secret storage and the cryptographic helpers
of the Offtray server: sessions and CSRF, the desktop bootstrap secret,
one-time enrolment codes, recovery codes, passkeys (WebAuthn relying party),
Host/Origin guards and cookies, host-configuration validation, rate limiting,
secret stores and root key material, AEAD, hybrid post-quantum KEM and
signatures, Argon2id, and log redaction.

The crate is framework-agnostic. The HTTP server feeds it header values and
request bodies (already checked with the contract's `Validate`) and maps the
outcomes to responses. Persistence sits behind async traits with in-memory
implementations for tests and demo mode; the server adapts the storage
crate's tables to them. Among workspace crates it depends only on
`offtray-contracts`.

Ported from the TypeScript backend that preceded it (removed from the
repository), whose tests were the specification for sessions, bootstrap,
guards, cookies, rate limiting, the file secret store, AEAD, hybrid
KEM/signatures, Argon2id and redaction. Domain labels changed from `shm-*` to
`offtray-*`; nothing is wire-compatible with that server, and nothing needs
to be.

The traits and managers most users need are re-exported at the crate root:
`SecretStore`, `SessionStore`/`SessionManager`, `CodeStore`/`CodeManager`,
`RecoveryStore`/`RecoveryCodeManager`, `PasskeyStore`/`PasskeyManager`
(feature `passkeys`), `StoreError`, `SecretString`, `SecretBytes`, `Key32`.

## Modules

| Module         | Contents                                                                                                  |
| -------------- | --------------------------------------------------------------------------------------------------------- |
| `tokens`       | CSPRNG tokens and ids, constant-time comparison, SHA-384 token hashing, HMAC-SHA-512                      |
| `secret`       | `SecretString`, `SecretBytes`, `Key32`: redacted `Debug`, wiped on drop                                   |
| `clock`        | the contract's `Clock`/`SystemClock` re-exported, `ManualClock` for tests                                 |
| `sessions`     | `SessionManager`, `SessionStore`, `MemorySessionStore`, CSRF                                              |
| `bootstrap`    | `BootstrapSecret` (desktop sidecar)                                                                       |
| `codes`        | one-time codes (`owner_setup`, `pairing`): `CodeManager`, `CodeStore`, `MemoryCodeStore`                  |
| `recovery`     | `RecoveryCodeManager`, `RecoveryStore`, `MemoryRecoveryStore`                                             |
| `enrollment`   | `enroll_with_code`, `sign_in_with_recovery_code` (code/recovery + new session)                            |
| `passkeys`     | `PasskeyManager`, `PasskeyStore`, `MemoryPasskeyStore`, `ChallengeStore` (feature `passkeys`, default on) |
| `guards`       | `HostPolicy` (Host and Origin checks), `OriginRule`, `HeaderInput`, `decide_forwarded`, `TrustedProxies`  |
| `cookies`      | session cookie builder/parser                                                                             |
| `host_config`  | `validate_host_config`, `ValidatedHostConfig`, `rp_id_change_invalidates_passkeys`                        |
| `rate_limit`   | `TokenBucketLimiter`, `AuthRateLimiter` presets for the public routes                                     |
| `secret_store` | `SecretStore`, `MemorySecretStore`, `FileSecretStore`, `KeychainSecretStore` (macOS)                      |
| `keys`         | `KeyMaterial`: database key, blob key, server secret                                                      |
| `crypto`       | `aead`, `hkdf`, `hybrid_kem`, `hybrid_sig`, `kdf`, `xwing`, `recipient_stream`, `key_file`, `armor`       |
| `passphrase`   | passphrases from the terminal (echo off) or an inherited descriptor, never argv or the environment        |
| `redact`       | sensitive header/field lists, `redact_json`, `scrub_credentials`, `SecurityEvent`                         |
| `error`        | `StoreError`, shared by every persistence trait                                                           |

## Traits the server implements over storage

Every trait is `Send + Sync + Debug`, object safe (`#[async_trait]`, used as
`Arc<dyn Trait>`), and must be atomic where noted (one transaction).
`StoreError::Conflict` reports a uniqueness violation;
`StoreError::backend(e)` wraps anything else (its message never includes
stored values). The in-memory implementations define the reference
behaviour and are exercised by the tests.

```rust
#[async_trait]
pub trait SessionStore {                       // table `sessions`
    async fn insert(&self, record: SessionRecord) -> Result<(), StoreError>;          // unique id and token_hash
    async fn find_by_token_hash(&self, token_hash: &TokenHash) -> Result<Option<SessionRecord>, StoreError>;
    async fn find_by_id(&self, id: &SessionId) -> Result<Option<SessionRecord>, StoreError>;
    async fn touch(&self, id: &SessionId, last_seen_at: Instant) -> Result<(), StoreError>;
    /// Atomic: delete `old`, insert `new`; false (no change) if `old` is gone.
    async fn replace(&self, old: &SessionId, new: SessionRecord) -> Result<bool, StoreError>;
    async fn delete(&self, id: &SessionId) -> Result<bool, StoreError>;
    async fn delete_all_except(&self, keep: Option<&SessionId>) -> Result<u64, StoreError>;
    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError>;
    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError>;          // expires_at <= now
}
// SessionRecord { id: SessionId, token_hash: TokenHash /* 48 bytes */, csrf_secret: Key32,
//                 kind: DeviceKind, device_name: String, created_at, authenticated_at,
//                 last_seen_at, expires_at: Instant }
// authenticated_at: when the owner last signed in for this session (a pairing
// code passes on its minter's; rotation keeps it): the re-authentication rule.

#[async_trait]
pub trait CodeStore {                          // table `one_time_codes`
    async fn insert(&self, record: CodeRecord) -> Result<(), StoreError>;             // unique id and hash
    /// Atomic consume (delete or mark used) of the unused code with this hash
    /// whose purpose is in `purposes`; expired codes are consumed and returned too.
    async fn take(&self, hash: &CodeHash, purposes: &[CodePurpose]) -> Result<Option<CodeRecord>, StoreError>;
    async fn delete_purpose(&self, purpose: CodePurpose) -> Result<u64, StoreError>;
    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError>;
}
// CodeRecord { id: String, purpose: CodePurpose /* "owner_setup" | "pairing" */, hash: CodeHash /* 48 bytes */,
//              created_at, expires_at: Instant, created_by: Option<SessionId>,
//              authenticated_at: Option<Instant> /* inherited by a session created with it */ }

#[async_trait]
pub trait RecoveryStore {                      // table `recovery_codes`
    /// Atomic: replace every code with a new generation.
    async fn replace(&self, generated_at: Instant, hashes: Vec<CodeHash>) -> Result<(), StoreError>;
    /// Atomic consume of an unused code of the current generation.
    async fn consume(&self, hash: &CodeHash, now: Instant) -> Result<bool, StoreError>;
    async fn status(&self) -> Result<RecoveryStatus, StoreError>;                    // contract type
}

#[async_trait]
pub trait PasskeyStore {                       // table `passkeys` (feature `passkeys`)
    async fn insert(&self, record: PasskeyRecord) -> Result<(), StoreError>;          // unique id and credential_id
    async fn find_by_credential_id(&self, credential_id: &[u8]) -> Result<Option<PasskeyRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<PasskeyRecord>, StoreError>;
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
    /// Atomic compare-and-set: if the stored `credential.counter` equals
    /// `expected_counter`, replace `credential` and set `last_used_at`.
    async fn record_use(&self, id: &str, expected_counter: u32, update: CredentialUse) -> Result<bool, StoreError>;
}
// PasskeyRecord { id: String, credential_id: Vec<u8>, name: String, created_at: Instant,
//                 last_used_at: Option<Instant>, credential: StoredCredential }
// CredentialUse { credential: StoredCredential, used_at: Instant }
// StoredCredential::to_bytes()/from_bytes() is the `passkeys.credential` blob (JSON, see below).

#[async_trait]
pub trait SecretStore {                        // provider credentials; never the database
    async fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretStoreError>;
    async fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretStoreError>;
    async fn delete(&self, key: &SecretKey) -> Result<(), SecretStoreError>;          // missing is fine
}
```

In desktop host mode the server implements `SecretStore` over the IPC pipe
(`offtray-ipc` `secret.*`); headless servers use `FileSecretStore` or, on
macOS, `KeychainSecretStore`.

## Public API

Sessions (`sessions`):

```rust
SessionManager::new(store: Arc<dyn SessionStore>, config: SessionConfig, clock: Arc<dyn Clock>) -> Result<Self, SessionError>
async fn create(&self, kind: DeviceKind, device_name: &str) -> Result<CreatedSession, SessionError>   // { token, record, csrf_token }
async fn validate(&self, token: &str) -> Result<SessionValidation, SessionError>   // Valid(record) | Rejected(Malformed|Unknown|Expired|Idle)
async fn rotate(&self, token: &str) -> Result<Option<CreatedSession>, SessionError> // privilege change; keeps created_at/expires_at
async fn revoke(&self, id: &SessionId) -> Result<bool, SessionError>
async fn revoke_all_others(&self, keep: &SessionId) -> Result<u64, SessionError>
async fn revoke_all(&self) -> Result<u64, SessionError>
async fn list(&self) -> Result<Vec<SessionRecord>, SessionError>
async fn list_devices(&self, current: Option<&SessionId>) -> Result<Vec<DeviceSession>, SessionError>
fn device_session(&self, record: &SessionRecord, current: Option<&SessionId>) -> DeviceSession
fn effective_expiry(&self, record: &SessionRecord) -> Instant   // min(absolute, last_seen + idle)
async fn prune_expired(&self) -> Result<u64, SessionError>
fn csrf_token_for(&self, record: &SessionRecord) -> SecretString
fn verify_csrf(&self, record: &SessionRecord, presented: Option<&str>) -> bool
```

Bootstrap: `BootstrapSecret::new(secret: &str)`,
`verify(&self, candidate: &str) -> BootstrapResult` (`Ok | Invalid |
Consumed`), `state()`, `failures()` (diagnostics only: wrong attempts never
lock it). Thread safe; exactly one caller wins.

One-time codes (`codes`), recovery (`recovery`) and enrolment (`enrollment`):

```rust
CodeManager::new(store: Arc<dyn CodeStore>, clock: Arc<dyn Clock>)   // or with_policies(..)
async fn mint_owner_setup(&self) -> Result<IssuedCode, CodeError>          // print issued.code on the server console only
async fn mint_pairing(&self, minted_by: Option<(&SessionId, Instant /* its authenticated_at */)>) -> Result<IssuedCode, CodeError>
async fn redeem(&self, input: &str, accept: &[CodePurpose]) -> Result<CodeRedemption, CodeError>
    // Redeemed(record) | Rejected(Malformed | Invalid | Expired); a wrong guess changes nothing
async fn cancel(&self, purpose: CodePurpose) -> Result<u64, CodeError>      // deletes unused codes
// The one redemption implementation: the server runs it over the storage table.
generate_code(format) / normalize_code(input) / CodeHash::of_code(canonical)

RecoveryCodeManager::new(store: Arc<dyn RecoveryStore>, clock: Arc<dyn Clock>)
async fn generate(&self) -> Result<GeneratedRecoveryCodes, RecoveryError>   // .to_contract() -> RecoveryCodes
async fn redeem(&self, input: &str) -> Result<bool, RecoveryError>
async fn status(&self) -> Result<RecoveryStatus, RecoveryError>

async fn enroll_with_code(codes, sessions, request: &EnrollRequest, accept: &[CodePurpose], kind: DeviceKind)
    -> Result<EnrollOutcome, EnrollError>   // Enrolled { session: Box<CreatedSession>, purpose } | Rejected(..)
async fn sign_in_with_recovery_code(recovery, sessions, request: &RecoverySignIn, kind: DeviceKind)
    -> Result<Option<CreatedSession>, EnrollError>
```

The server accepts `[CodePurpose::OwnerSetup]` while no owner exists
(`SetupState::NeedsOwner`) and `[CodePurpose::Pairing]` afterwards, records
the owner's enrolment when `purpose == OwnerSetup`, and stops minting setup
codes from then on.

Passkeys (`passkeys`, feature `passkeys`):

```rust
PasskeyManager::new(store: Arc<dyn PasskeyStore>, config: PasskeyConfig, clock: Arc<dyn Clock>)
async fn start_registration(&self, host: &ValidatedHostConfig, session: &SessionId) -> Result<PasskeyChallenge, PasskeyError>
async fn finish_registration(&self, host, session: &SessionId, request: &PasskeyRegisterVerify) -> Result<PasskeyRecord, PasskeyError>
fn start_authentication(&self, host: &ValidatedHostConfig) -> Result<PasskeyChallenge, PasskeyError>
async fn finish_authentication(&self, host, request: &PasskeyLoginVerify) -> Result<PasskeyRecord, PasskeyError>
async fn list(&self) -> Result<Vec<Passkey>, PasskeyError>
async fn delete(&self, id: &str) -> Result<bool, PasskeyError>
async fn usable(&self, host) -> Result<bool, PasskeyError>                    // ServerAuthMethods.passkeys
async fn count_invalidated_by(&self, new_rp_id: Option<&str>) -> Result<u64, PasskeyError>
async fn delete_invalidated_by(&self, new_rp_id: Option<&str>) -> Result<u64, PasskeyError>
PasskeyConfig::new(user_handle: [u8; 16])  // a UUID's bytes; derive once, e.g. first 16 bytes of KeyMaterial::derive("webauthn-user-handle")
PasskeyError::reason() -> &'static str     // log-safe; is_client_error()
```

After `finish_registration` the server rotates the session; after
`finish_authentication` it creates a session for `request.device_name`.

How state travels (what the server must know):

- The `webauthn-rs` ceremony state (`PasskeyRegistration`,
  `DiscoverableAuthentication`, which hold the challenge) stays **in process**,
  in the `PasskeyManager`'s `ChallengeStore`, keyed by `challengeId`. It is
  never serialized (the `danger-allow-state-serialisation` feature is not
  enabled), so options and verify calls must reach the same server process,
  and a restart in between makes the client start over (`UnknownChallenge`).
  The client only sends back `challengeId` and the credential JSON.
- Options are the `publicKey` member of `webauthn-rs`'s
  `CreationChallengeResponse` / `RequestChallengeResponse`, with `null`
  members removed, `authenticatorSelection` set to `residentKey: "required"`,
  `requireResidentKey: true`, `userVerification: "required"`, `timeout` set
  to the challenge TTL, and an empty `allowCredentials` omitted. The
  library's `mediation: "conditional"` hint for discoverable sign-in is not
  sent; the client chooses (modal or conditional UI both work).
- Credentials are stored as `StoredCredential` (format v2, below), whose
  `passkey` member is `webauthn-rs`'s own serde form of its `Passkey`
  (public key, counter, flags, policy). That form is defined by
  `webauthn-rs`; treat it as opaque and expect a migration if a future major
  version changes it.
- `webauthn-rs` logs with `tracing` (some at `error`/`debug` level, e.g. on a
  counter or backup-flag mismatch). Configure the server's subscriber to keep
  `webauthn_rs*` at `warn` or above; it does not log challenges or keys at
  those levels, but nothing from it needs to reach production logs.

Guards, cookies, host configuration:

```rust
validate_host_config(origins: &[String], relying_party_id: Option<&str>) -> Result<ValidatedHostConfig, HostConfigError>
ValidatedHostConfig::{loopback_only, origins, relying_party_id, passkeys_available, to_contract, from_contract}
HostConfigError::field() -> String          // JSON path for validation_failed
rp_id_change_invalidates_passkeys(current: Option<&str>, proposed: Option<&str>) -> bool
HostPolicy::new(port: u16, config: &ValidatedHostConfig) -> Result<HostPolicy, InvalidPort>
fn check_host(&self, host: HeaderInput<'_>) -> Result<HostMatch, GuardRejection>   // HostMatch::{Loopback, Registered}.secure()
fn check_origin(&self, rule: OriginRule, origin: HeaderInput<'_>, sec_fetch_site: HeaderInput<'_>) -> Result<(), GuardRejection>
OriginRule::for_request(method: &str, is_event_stream: bool) -> OriginRule
HeaderInput::from_values(iter of Option<&str>) / from_option(Option<&str>)
decide_forwarded(peer: IpAddr, headers: &ForwardedHeaders<'_>, trusted: &TrustedProxies) -> ForwardedDecision
build_session_cookie(value: &str, secure: bool, max_age: Option<Duration>) -> Result<SecretString, InvalidCookieValue>
build_cleared_session_cookie(secure: bool) -> String
read_session_cookie(cookie_headers: &[&str], secure: bool) -> Option<SecretString>
session_cookie_name(secure: bool) -> &'static str
```

Rate limiting: `TokenBucketLimiter::new(RateLimit { capacity, refill_every
}, max_keys, clock)`, `take(key) / take_n(key, cost) -> RateDecision {
allowed, remaining, retry_after }`, `reset(key)`, `size()`;
`AuthRateLimiter::with_defaults(&clock)`, `check(PublicAuthRoute, client_key)`;
`retry_after_secs(&decision)` for `Retry-After`.

Secret stores and keys:

```rust
FileSecretStore::open(path, key_file).await -> Result<FileSecretStore, SecretStoreError>
KeychainSecretStore::new(service)            // macOS; delete_all() for test cleanup; NoInteractionGuard::new()
MemorySecretStore::new()
SecretStoreError::would_prompt()             // Keychain would have shown a prompt
KeyMaterial::generate() / from_parts(db, blob, server) / derive(purpose) -> Result<Key32, CryptoError>
KeyMaterial::load_or_create_in_dir(key_dir: &Path, data_dir: &Path) -> Result<(KeyMaterial, KeyMaterialOrigin), KeyMaterialError>
KeyMaterial::load_or_create_in_keychain(service: &str) -> Result<(KeyMaterial, KeyMaterialOrigin), KeyMaterialError>   // macOS
```

Cryptography (`crypto`): `aead_seal(key, plaintext, aad) -> Vec<u8>`,
`aead_open(key, frame, aad) -> SecretBytes`; `hkdf_sha512(salt, ikm, info,
out)`; `HybridKemKeyPair::generate()`, `hybrid_encapsulate(pk) -> (Key32,
ct)`, `hybrid_decapsulate(sk, ct) -> Key32`,
`hybrid_kem_public_key_from_private(sk)`, `seal_to_recipient(pk, pt, aad)`,
`open_from_recipient(sk, env, aad) -> SecretBytes`;
`HybridSigningKeyPair::generate()`, `hybrid_sign(sk, msg, context)`,
`hybrid_verify(pk, msg, sig, context) -> bool`,
`hybrid_signing_public_key_from_private(sk)`; X-Wing:
`XWingKeyPair::generate()`, `XWingPrivateKey::from_expanded(sk)`,
`xwing_encapsulate(pk) -> (Key32, ct)`, `xwing_decapsulate(sk, ct)`,
`xwing_public_key_from_private(sk)`; recipient streams:
`RecipientStreamWriter::new(out, pk)` (`Write`, `finish() -> W`),
`StreamHeader::read_from(r)`, `header.fingerprint()`,
`RecipientStreamReader::new(r, &header, &XWingPrivateKey)` (`Read`),
`recipient_fingerprint(pk)`; sealed key files: `seal_private_key(kind, pk,
sk, passphrase, &params)`, `open_private_key(kind, sealed, passphrase)`,
`sealed_public_key(kind, sealed)`, `seal_private_key_armored`,
`dearmor_private_key` (`SealedKeyKind::{BackupRecipient, ReleaseSigning}`,
`KeyFileError`); `armor(label, bytes)`, `dearmor(label, text)` and the
`armor::labels`; `passphrase::{prompt_passphrase, read_passphrase_from_fd,
read_passphrase_from, open_fd}`; `Argon2idParams`,
`generate_kdf_salt()`, `derive_key_from_passphrase(passphrase, salt,
&params)`, `derive_key_from_passphrase_async(..)`. Errors are
`CryptoError::{Decrypt, Format, KeyLength, Random, Internal}`; opening never
says which check failed.

Redaction: `SENSITIVE_HEADERS`, `SENSITIVE_KEYS`, `is_sensitive_key`,
`is_sensitive_header`, `redact_header_value`, `scrub_credentials`,
`redact_json(&Value, max_depth)`, `SecurityEvent` (`kind()`, `session_id()`,
`account_id()`, `detail()` map to the `security_events` columns).
Request bodies of the authentication routes are never logged at all.

## Defaults

| Setting                           | Default                                                                                                                                                                                                     |
| --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Session absolute lifetime         | 30 days (rotation does not extend it)                                                                                                                                                                       |
| Session idle timeout              | 7 days                                                                                                                                                                                                      |
| Last-seen write throttle          | at most once per 60 s per session                                                                                                                                                                           |
| Session token                     | 256 bits, base64url (43 chars); stored as SHA-384                                                                                                                                                           |
| Session id                        | 128 bits, base64url (22 chars)                                                                                                                                                                              |
| CSRF token                        | HMAC-SHA-512, base64url (86 chars), per-session 256-bit key                                                                                                                                                 |
| Bootstrap secret                  | at least 43 chars; single use; never locked (rate limited by the server)                                                                                                                                    |
| Owner setup code                  | 20 chars (5x4) = 100 bits; 24 h; single use; never burned by guesses                                                                                                                                        |
| Pairing code                      | 12 chars (3x4) = 60 bits; 10 min; single use; one active at a time; never burned by guesses                                                                                                                 |
| Recovery codes                    | 10 codes, 28 chars (7x4) = 140 bits each; SHA-384; no lockout                                                                                                                                               |
| Passkey challenge                 | 256 bits (generated by `webauthn-rs`); valid 120 s; single use; 64 pending at most                                                                                                                          |
| Passkey policy                    | UV required; discoverable credential required; any attachment; attestation `none`; ES256, ES384, RS256 (`webauthn-rs` `secure_algs`; no EdDSA)                                                              |
| Rate limits (per client / global) | enroll 5 then 1/min / 20 then 1 per 15 s; passkey options 20, 1 per 3 s / 120, 1 per 0.5 s; passkey verify 10, 1 per 6 s / 60, 1/s; recovery 5, 1/min / 10, 1/min; bootstrap 5, 1 per 10 s / 10, 1 per 10 s |
| Limiter memory                    | 10 000 keys per route (LRU), keys truncated to 128 bytes                                                                                                                                                    |
| Argon2id                          | 64 MiB, 3 passes, 4 lanes, 32-byte output, 16-byte salt; refuses < 19 MiB or < 2 passes, > 1 GiB, > 64 passes, > 16 lanes                                                                                   |
| Secret value limit                | 65 536 UTF-16 code units                                                                                                                                                                                    |

Code entropy: the alphabet is Crockford base32 without `I L O U`
(`0123456789ABCDEFGHJKMNPQRSTVWXYZ`), 32 symbols, so each character is
exactly 5 bits (`byte & 31` of a uniform byte is uniform). Input is
upper-cased, `-`/space/tab are ignored, `O`→`0` and `I`/`L`→`1`. Wrong
attempts are not charged to codes (security review F-06: burning codes on
wrong guesses let anyone deny the owner sign-in). Guessing is bounded by the
server's rate limits: the global enrolment bucket (20, then one per 15 s)
allows about 60 attempts during a pairing code's 10 minutes against 2^60
values (below 1e-16), and about 5 780 during a setup code's 24 hours against
2^100.

## Request guards

Host (DNS-rebinding defence): the header is lower-cased and must equal
`127.0.0.1:<port>`, `localhost:<port>` (plus the bare names on port 80), or a
registered origin's host (`host` / `host:443` for the default port,
`host:<port>` otherwise). Rejected: missing or repeated headers, trailing
dots, userinfo, IPv6 literals, alternative IPv4 spellings (`127.1`,
`0x7f.0.0.1`, `2130706433`), other ports or hosts, whitespace, lists and any
character outside `[a-z0-9.:-]`.

Origin (compared byte for byte; allowed: `http://127.0.0.1:<port>`,
`http://localhost:<port>`, every registered `https://` origin):

| `OriginRule`    | Requests                                        | `Sec-Fetch-Site` if sent | `Origin`                                                      |
| --------------- | ----------------------------------------------- | ------------------------ | ------------------------------------------------------------- |
| `StateChanging` | every method except GET/HEAD (plus CSRF header) | `same-origin`            | required, not `null`, allowed                                 |
| `EventStream`   | `GET /api/v1/events`                            | `same-origin`            | if sent: allowed, not `null`; one of the two headers required |
| `SafeRead`      | other GET/HEAD, including navigations           | `same-origin` or `none`  | may be absent; if sent: allowed, not `null`                   |

A same-origin GET (navigation, fetch, `EventSource`) carries no `Origin`
(fetch "basic" tainting); a typed URL or bookmark sends `Sec-Fetch-Site:
none`. `same-site` is always refused because every port on 127.0.0.1 is the
same site. The desktop app must send `Origin: http://127.0.0.1:<port>` on its
bootstrap exchange (a POST). Map Host rejections to `forbidden` and Origin
rejections to `origin_rejected`; CORS is never enabled.

Forwarded headers (`X-Forwarded-For/-Proto/-Host`) are ignored unless the
socket peer is in `TrustedProxies` (empty by default). With a trusted peer
they yield the right-most `X-Forwarded-For` hop that is not itself trusted,
the protocol and the host, for rate limiting and logs only; never for
authentication and never for the Host/Origin checks.

Cookies: `offtray_session=<token>; Path=/; HttpOnly; SameSite=Strict` on
loopback HTTP, `__Host-offtray_session=<token>; Path=/; HttpOnly;
SameSite=Strict; Secure` when `check_host` returned `HostMatch::Registered`;
never `Domain`. A cookie present more than once (cookie tossing), malformed,
or over 8 KiB of `Cookie` header is ignored.

Host configuration: at most 8 origins, each `https://host[:port]` with
nothing else (normalised to lower case, no `:443`, no trailing slash); hosts
are ASCII LDH DNS names (IDNs in `xn--` form) or canonical dotted-quad IPv4;
IPv6 literals, userinfo, paths, queries, fragments, `%`, `\`, whitespace and
loopback hosts are refused; duplicates are refused. The relying-party ID is a
lower-case DNS name of at least two labels (not an address) that equals or
is a dot-suffix of **every** origin's host, and requires at least one origin.
Passkeys are available only with an origin and an RP ID.

## Wire formats

All binary encodings carry a version byte `0x01`; all domain labels end the
label with `0x00` where a separator is needed. Every construction combines
standard primitives; none is a new primitive.

Tokens and hashes:

```text
session token     = base64url(32 random bytes)                       (43 chars)
stored token hash = SHA-384(token as UTF-8)                          (48 bytes; base64url 64 chars)
CSRF token        = base64url(HMAC-SHA-512(csrf_secret, u32be(15) || "offtray-csrf-v1" || u32be(len) || session id))
bootstrap digest  = SHA-384("offtray-bootstrap-v1" || 0x00 || secret)
code hash         = SHA-384("offtray-code-v1" || 0x00 || u32be(len) || canonical code)
recovery hash     = SHA-384("offtray-recovery-v1" || 0x00 || u32be(len) || canonical code)
derived key       = HKDF-SHA-512(salt = "offtray-server-secret-v1", IKM = server secret, info = purpose, L = 32)
```

AEAD (`crypto::aead`), AES-256-GCM (NIST SP 800-38D), random 96-bit nonce:

```text
frame   = 0x01 || nonce (12) || ciphertext || tag (16)
GCM AAD = "offtray-aead-v1" || 0x00 || 0x01 || caller AAD
```

Random nonces are safe up to 2^32 messages per key.

Hybrid KEM (`crypto::hybrid_kem`), ML-KEM-768 (FIPS 203) + X25519 (RFC 7748):

```text
public key  (1217) = 0x01 || ML-KEM-768 ek (1184) || X25519 public key pk_X (32)
private key (2433) = 0x01 || ML-KEM-768 dk (2400, FIPS 203 dk_PKE || ek || H(ek) || z) || X25519 private key (32)
ciphertext  (1121) = 0x01 || ML-KEM-768 ct_M (1088) || X25519 ephemeral public key ct_X (32)

shared secret (32) = HKDF-SHA-512(
    salt = "offtray-hybrid-kem-v1/ML-KEM-768+X25519/HKDF-SHA-512",
    IKM  = ss_M || ss_X || ct_X || pk_X || ct_M || ek,
    info = "offtray-hybrid-kem-v1 shared secret", L = 32)
```

Construction: the X-Wing combiner (draft-connolly-cfrg-xwing-kem: both
shared secrets hashed together with the X25519 ciphertext and public key
under a domain label), with HKDF-SHA-512 as the KDF as in the TLS 1.3 hybrid
design (draft-ietf-tls-hybrid-design, "concatenate then KDF") and HPKE-style
key schedules (RFC 9180); it also binds `ct_M` and `ek`, which X-Wing omits
as an optimisation. All inputs have fixed lengths. An all-zero X25519 output
is rejected (RFC 7748 6.1). Loading a private key checks the embedded
`H(ek) = SHA3-256(ek)` (FIPS 203 7.3). A tampered ML-KEM ciphertext yields a
different secret (implicit rejection), so the secret is only ever used with
an AEAD. AWS-LC exposes the 2400-byte expanded decapsulation key, not the
64-byte seed, so that is what is stored (the legacy format stored the seed).

Sealed envelope (backup recipients):

```text
envelope = 0x01 || hybrid ciphertext (1121) || AEAD frame
AEAD key = hybrid shared secret (fresh per envelope)
AEAD AAD = "offtray-sealed-v1" || 0x00 || 0x01 || hybrid ciphertext || caller AAD
```

Hybrid signatures (`crypto::hybrid_sig`), Ed25519 (RFC 8032) AND ML-DSA-65
(FIPS 204):

```text
public key  (1985) = 0x01 || Ed25519 public key (32) || ML-DSA-65 public key (1952)
private key   (65) = 0x01 || Ed25519 seed (32)       || ML-DSA-65 seed xi (32)
signature   (3374) = 0x01 || Ed25519 signature (64)  || ML-DSA-65 signature (3309)
M' = "offtray-hybrid-sig-v1/Ed25519+ML-DSA-65" || 0x00 || len(context) (1 byte) || context || message
```

Both sign `M'` (pure Ed25519; pure ML-DSA with an empty FIPS 204 context).
Verification requires the exact encoding and both signatures; it never
errors. This is the AND-composition of the composite-signature drafts
(draft-ietf-lamps-pq-composite-sigs) with a project domain separator.

X-Wing (`crypto::xwing`), draft-connolly-cfrg-xwing-kem-10, ML-KEM-768
(FIPS 203) + X25519 (RFC 7748), on AWS-LC. Public keys, ciphertexts and
shared secrets are exactly the draft's:

```text
public key    (1216) = pk_M (ML-KEM-768 ek, 1184) || pk_X (32)
ciphertext    (1120) = ct_M (ML-KEM-768 ct, 1088) || ct_X (X25519 ephemeral public key, 32)
shared secret   (32) = SHA3-256(ss_M || ss_X || ct_X || pk_X || 5c 2e 2f 2f 5e 5c)
private key   (2432) = sk_M (ML-KEM-768 dk, FIPS 203 encoding, 2400) || sk_X (X25519 scalar, 32)
```

The private key is the draft's **expanded** form (section 5.5.1), not its
32-byte seed: aws-lc-rs 1.19 has neither seeded ML-KEM key generation nor
SHAKE256. It is generated with AWS-LC's randomized key generation (the same
distribution) and is only ever stored inside a sealed key file, never sent
to another implementation. Loading checks `H(ek)` inside `sk_M` and derives
`pk_X`. AWS-LC refuses an all-zero X25519 output, which the draft does not
require; honest ciphertexts are unaffected. The draft's three test vectors
check key derivation, decapsulation and the X25519 half of encapsulation
(`tests/xwing.rs`, with RustCrypto `ml-kem` and `shake` as test-only
dependencies to expand the vector seeds; production code uses AWS-LC only).
This supersedes `hybrid_kem` for new uses; `hybrid_kem` stays for existing
callers.

Recipient stream (`crypto::recipient_stream`, `.otbk` backup files): one
X-Wing encapsulation, then the STREAM construction of the blob store (Tink
AES-GCM-HKDF streaming) keyed from the X-Wing secret:

```text
offset  size  field
0       4     magic "OTBK"
4       1     format version = 1
5       1     KEM = 1 (X-Wing, draft 10)
6       1     log2(segment size) = 16
7       1     reserved, 0
8       32    recipient fingerprint = SHA3-256("offtray-backup-recipient-v1" || 0x00 || public key)
40      1120  X-Wing ciphertext
1160    32    HKDF salt (random)
1192    7     nonce prefix (random)
1199    1     reserved, 0
1200    ...   segments: AES-256-GCM ciphertext || tag (16)

stream key = HKDF-SHA-512(salt = bytes 1160..1192, IKM = X-Wing shared secret,
                          info = "offtray-backup-stream-v1", L = 32)
segment i  : nonce = prefix (7) || BE32(i) || last (1 byte: 1 on the final segment, else 0)
             AAD   = header bytes 0..1200
```

Every segment but the last carries 65536 plaintext bytes; the last 0..65535
(an empty final segment follows an exact multiple). Modification,
reordering, truncation, appended data and the wrong key all fail a tag. The
fingerprint lets a tool say "made for another key" before asking for a
passphrase; it is not relied on for security.

Sealed key file (`crypto::key_file`), the "password KDF then AEAD" pattern of
age's scrypt recipient and OpenSSH key files:

```text
offset  size  field
0       4     magic "OTSK"
4       1     format version = 1
5       1     kind: 1 = X-Wing backup recipient key, 2 = Ed25519 + ML-DSA-65 signing key
6       2     reserved, 0
8       4     Argon2id memory, KiB (BE32)
12      4     Argon2id passes (BE32)
16      4     Argon2id lanes (BE32)
20      16    Argon2id salt (random)
36      2     public key length n (BE16)
38      n     public key
38+n    ...   AEAD frame (above) of the private key

AEAD key = Argon2id(NFC(passphrase), salt, memory, passes, lanes, 32), version 0x13
AEAD AAD = bytes 0 .. 38+n
```

Opening enforces the Argon2id bounds and checks that the decrypted private
key yields the stored public key. New keys use the default parameters
below. A wrong passphrase and a modified byte are the same error.

Armour (`crypto::armor`), RFC 7468 style, standard padded base64 in lines of
64: `-----BEGIN <LABEL>-----` ... `-----END <LABEL>-----`, nothing before or
after, at most 64 KiB. Labels: `OFFTRAY BACKUP RECIPIENT PUBLIC KEY`,
`OFFTRAY BACKUP RECIPIENT PRIVATE KEY` (a sealed key file),
`OFFTRAY RELEASE SIGNING PUBLIC KEY`, `OFFTRAY RELEASE SIGNING PRIVATE KEY`
(a sealed key file), `OFFTRAY RELEASE MANIFEST SIGNATURE`.

Passphrases (`passphrase`): from `/dev/tty` with echo off, or from an
inherited descriptor opened as `/dev/fd/N`; first line, at most 1024 bytes,
UTF-8, not empty. Never from argv or the environment.

Argon2id parameters (store next to the salt), JSON:
`{"memoryKib":65536,"passes":3,"parallelism":4,"outputLen":32}`; RFC 9106
section 4, second recommended option; Argon2id version 0x13; passphrases
NFC-normalised.

File secret store: `{"v":1,"entries":{"<key name>":"<base64url AEAD frame>"}}`
with AEAD AAD `"offtray-secret-store-v1" || 0x00 || key name`; atomic 0600
writes (temporary file `O_EXCL`, fsync, rename, directory fsync); the store
directory is created 0700. The wrapping key file holds 32 raw bytes, 64 hex
characters, 43 base64url or 44 padded base64 characters; it must be a regular
file (not a symlink) owned by the current user with no group/other bits, and
must not be in the store's directory or below it.

Key material: three independent 32-byte values. Key files `database.key`,
`blob.key`, `server-secret.key` (raw 32 bytes, 0600, created `O_EXCL`) in a
0700 directory that must not be, contain or lie inside the data directory.
Keychain: generic passwords `database-key`, `blob-key`, `server-secret` (raw
32 bytes) under one service, the same format as the desktop app's
`<bundleId>.database` service. If exactly one of the database/blob keys
exists, loading refuses (`Incomplete`).

Stored passkey credential (`passkeys.credential` blob), JSON, format v2:
`{"v":2,"rpId":..,"userHandle":b64url,"counter":u32,"transports":[..],"backupEligible":bool|null,"backupState":bool|null,"passkey":{..webauthn-rs Passkey..}}`.
`passkey` is authoritative for verification; `counter` and the backup flags
mirror it (the counter is the compare-and-set key of `record_use`). v1
(passkey-auth era) blobs are refused by `from_bytes`; none exist outside
tests.

## Library choices

| Crate                                                                               | Version | License                                     | Use                                                                                                   |
| ----------------------------------------------------------------------------------- | ------- | ------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `aws-lc-rs`                                                                         | 1.19.0  | ISC AND (Apache-2.0 OR ISC)                 | every primitive: AES-256-GCM, HKDF, HMAC, SHA-2/SHA-3, X25519, Ed25519, ML-KEM-768, ML-DSA-65, CSPRNG |
| `argon2` (RustCrypto)                                                               | 0.6.0   | MIT OR Apache-2.0                           | Argon2id (`alloc`, `zeroize`)                                                                         |
| `webauthn-rs`                                                                       | 0.6.2   | **MPL-2.0** (deny.toml exception)           | WebAuthn relying party, feature `conditional-ui` only (see below)                                     |
| `security-framework`                                                                | 3.7.0   | MIT OR Apache-2.0                           | macOS Keychain (macOS targets only)                                                                   |
| `rustix`                                                                            | 1.1.6   | Apache-2.0 (LLVM exc.) OR Apache-2.0 OR MIT | safe `getuid()` for file ownership checks (Unix only)                                                 |
| `zeroize`                                                                           | 1.9.2   | Apache-2.0 OR MIT                           | wiping secrets                                                                                        |
| `unicode-normalization`                                                             | 0.1.26  | (MIT OR Apache-2.0) AND Unicode-3.0         | NFC for passphrases                                                                                   |
| `base64`, `serde`, `serde_json`, `thiserror`, `async-trait`, `tokio` (`sync`, `rt`) |         | MIT/Apache-2.0                              | plumbing                                                                                              |
| dev: `ml-dsa` 0.1.2, `ciborium` 0.2.2                                               |         | Apache-2.0 OR MIT / Apache-2.0              | cross-check ML-DSA-65; CBOR for the test authenticator                                                |

**ML-DSA source.** ML-DSA-44/65/87 are **stable** in `aws-lc-rs` since
1.18.0 (`aws_lc_rs::signature::{ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair}`;
the old `unstable` module is now only deprecated aliases), so no `unstable`
feature and no RustCrypto `ml-dsa` in the shipped graph. The RustCrypto
`ml-dsa` crate is a dev-dependency only, to cross-check AWS-LC's key
generation and signatures against an independent implementation.

**WebAuthn library decision.** `webauthn-rs` 0.6.2 (kanidm), feature
`passkeys` (default on), with `default-features = false` and only
`conditional-ui`, which gates the discoverable / usernameless sign-in API
(`start_discoverable_authentication`, `identify_discoverable_authentication`,
`finish_discoverable_authentication_v2`). Not enabled: `attestation` (no
attested passkeys), `resident-key-support`, `danger-allow-state-serialisation`
(state stays in memory), `danger-credential-internals` (the stored form is
the public serde form of `Passkey`).

Since 0.6 it runs on RustCrypto through `crypto-glue`: `cargo tree -p
offtray-security -e normal` contains no `openssl`, `native-tls` or `ring`.
Its MPL-2.0 license is admitted by per-crate `[[licenses.exceptions]]` in the
root `deny.toml` for exactly `webauthn-rs`, `webauthn-rs-core`,
`webauthn-rs-proto`, `webauthn-attestation-ca` and `crypto-glue`; MPL-2.0 is
not on the global allow list. MPL-2.0 is file-level copyleft: the files are
used unmodified, and any change to them would have to be published under
MPL-2.0.

Lead decision (replacing the earlier `passkey-auth` choice): authentication is
the most security-critical path in the server, and a single-maintainer crate
whose release line is days old is a larger supply-chain risk than a
file-level weak-copyleft license on a mature, widely deployed library.

Candidates evaluated against `deny.toml` in throwaway projects (November
2026):

| Library                     | Crypto backend                                      | `cargo deny` (before the exception)                                                            | Maturity                                          |
| --------------------------- | --------------------------------------------------- | ---------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| `webauthn-rs` 0.6.2         | RustCrypto via `crypto-glue` (no OpenSSL since 0.6) | licenses: MPL-2.0 (now excepted per crate)                                                     | the reference Rust RP (kanidm), ~10M downloads    |
| `webauthn_rp` 0.3.0         | RustCrypto (`rsa` 0.9, `p256` 0.13)                 | advisories FAILED: RUSTSEC-2023-0071 (Marvin, `rsa` 0.9), RUSTSEC-2026-0620, RUSTSEC-2026-0387 | single maintainer, last release April 2025        |
| `structured-webauthn` 0.1.1 | RustCrypto                                          | ok                                                                                             | fork of `webauthn_rp`, first release October 2026 |
| `passkey-auth` 0.3.2        | RustCrypto                                          | ok                                                                                             | since May 2026, single maintainer, 0.3.x days old |

What this crate adds on top of `webauthn-rs`, and why:

- An exact, byte-for-byte check of the `clientDataJSON` origin against the
  registered origins before the library runs (the library compares parsed
  URLs, so `https://host:443` would equal `https://host`).
- Refusal of `crossOrigin: true` **and** `topOrigin` in both ceremonies: the
  library checks `crossOrigin` only during registration and never
  `topOrigin`.
- The user-handle check at sign-in: `finish_discoverable_authentication_v2`
  verifies one given credential and does not compare `userHandle`.
- Credential-id uniqueness before verification: the library reports an
  excluded (already registered) credential with
  `CredentialAlteredAlgFromRequest`, the same error as an unexpected
  algorithm.
- Our own counter-regression check (in addition to the library's
  `CredentialPossibleCompromise`) and compare-and-set on the stored counter.
- Expiry and single use of ceremonies with an injected clock: the library's
  state carries no timestamp.
- EdDSA is not offered: `webauthn-rs` limits itself to ES256, ES384 and
  RS256, and rejects Ed25519 keys at registration. Platform passkeys (Apple,
  Google, Windows Hello) use ES256 or RS256.

Tests use this crate's own software authenticator (AWS-LC + `ciborium`), not
`webauthn-authenticator-rs`: that crate is MPL-2.0 too, its soft token pulls
in Tokio and CTAP machinery, and the negative tests need byte-level control
(UV flag, RP ID hash, counter, signature, `crossOrigin`).

Dependency cost: this crate's normal dependency tree is 184 packages with
`passkeys` and 46 without (`cargo tree -e normal`, unique packages). The
`webauthn-rs` stack brings its own RustCrypto P-256/P-384/RSA, X.509 and CBOR
parsing beside AWS-LC.

## Known limitations

- **ThisDeviceOnly in the Keychain.** `KeychainSecretStore` uses the login
  keychain with `kSecAttrSynchronizable = false`; such items never sync. The
  `kSecAttrAccessible...ThisDeviceOnly` classes exist only in the data
  protection keychain, which an unsigned command-line binary cannot use:
  probing it from an unsigned binary returned `errSecMissingEntitlement`
  (-34018). A signed server with a keychain-access-groups entitlement could
  switch to it.
- **Public suffixes.** The RP ID check does not embed the Public Suffix
  List; an RP ID that is a public suffix (e.g. `ts.net`) passes here and
  then fails in the browser. It cannot weaken anything.
- **Rate-limit exhaustion as denial of service.** Codes are no longer burned
  by guesses, but an attacker within reach of the sign-in routes can keep
  the global buckets empty for a while (the per-client buckets and a trusted
  proxy setting limit this). Passkey challenges are evicted oldest-first
  beyond 64 pending, so a flood within the rate limit can evict a legitimate
  ceremony.
- **Rate limiter state is per process** and resets on restart; with no
  per-code attempt limit, the entropy plus the limits are the bound.
- **Forwarded headers** support `X-Forwarded-*` only, not RFC 7239
  `Forwarded`.
- **ML-KEM KATs.** AWS-LC does not expose deterministic encapsulation, so
  there is no ML-KEM known-answer test; ML-KEM is covered by round trips,
  per-half tamper tests, the FIPS 203 key-structure check and AWS-LC's own
  validation. AES-256-GCM, SHA-384, HMAC-SHA-512, X25519, Ed25519 and
  Argon2id have known-answer tests; HKDF-SHA-512 is cross-checked against
  its RFC 5869 definition; ML-DSA-65 is cross-checked against RustCrypto.
- **X-Wing private keys are stored expanded** (2432 bytes) rather than as
  the draft's 32-byte seed, because aws-lc-rs has no seeded ML-KEM key
  generation or SHAKE256. Interoperable for public keys and ciphertexts;
  a seed-form key from another implementation cannot be imported. The
  ML-KEM half of encapsulation has no known-answer test (randomized in
  AWS-LC); decapsulation and the X25519 half are checked against the
  draft's vectors.
- **Windows** is not supported for the file-based stores (no ownership and
  permission checks); they refuse to open there.

## Tests

```sh
export CARGO_TARGET_DIR="$PWD/target/security"
cargo test -p offtray-security
cargo test -p offtray-security --no-default-features   # without passkeys
```

`tests/sessions.rs` (lifecycle, expiry, idle, throttled touch, rotation and
fixation, revocation, CSRF, bootstrap replay/lockout/race), `tests/codes.rs`
(one-time codes, recovery codes, enrolment), `tests/guards.rs` (Host/Origin
matrices incl. DNS-rebinding names, forwarded headers, cookies, host
configuration), `tests/rate_limit.rs`, `tests/crypto.rs` (AEAD tampering of
every byte, KEM per-half tampering and every envelope component, signature
half tampering and swapping, KATs, ML-DSA cross-check, Argon2id),
`tests/xwing.rs` (draft-10 vectors: key derivation, decapsulation, the
X25519 half of encapsulation, round trips, recipient stream to a vector key),
unit tests of `recipient_stream` (round trips at segment boundaries, wrong
key, header fields and segments tampered, truncation, reordering,
appended data), `key_file` (wrong passphrase, every byte tampered, weak
parameters, both key kinds) and `armor`, `tests/secret_store.rs` (permission refusal, symlinks, co-location, name
binding, atomicity, plaintext canary, key material), `tests/passkeys.rs`
(software authenticator: ES256 happy paths on both origins, EdDSA refused, wrong origin, wrong RP ID,
replayed and expired challenges, missing UV, tampered signature/data,
unknown credential, counter regression, duplicate ids, session binding, RP
change), `tests/redact.rs`, and `tests/keychain.rs` (macOS: real Keychain
round trip under a unique `app.offtray.Offtray.tests.security.*` service,
interaction disabled, skipped with a note if it would prompt, everything it
creates deleted).
