//! Authentication tables for the security layer. Plain repositories with
//! clear row types; the server adapts them to the traits of
//! `offtray-security`.
//!
//! Secrets never reach this crate in usable form: session tokens, recovery
//! codes and one-time codes are stored only as hashes computed by the
//! security layer (32-64 bytes, e.g. SHA-384/SHA-512 or HMAC-SHA-512). The
//! CSRF secret and passkey credentials are stored as opaque bytes inside the
//! encrypted database. `Debug` output of every row type redacts them.
//!
//! WebAuthn challenges are deliberately NOT stored here: they live for a
//! minute or two, belong to one server process, and making them durable
//! would add an fsynced write to every unauthenticated sign-in attempt. Keep
//! them in a bounded in-memory map in the server; a restart only means the
//! user retries the ceremony.

use std::fmt;

use offtray_contracts::api::{DeviceKind, DeviceSession, Passkey, RecoveryStatus};
use offtray_contracts::ids::{Instant, SessionId};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{query_named, repo};
use crate::error::{Result, StorageError};
use crate::util::{self, enum_str, id_col};

/// Accepted hash sizes (bytes).
const HASH_MIN: usize = 32;
const HASH_MAX: usize = 64;

fn check_hash(h: &[u8]) -> Result<()> {
    if (HASH_MIN..=HASH_MAX).contains(&h.len()) {
        Ok(())
    } else {
        Err(StorageError::Validation(
            "expected a 32-64 byte hash, never a raw secret",
        ))
    }
}

fn check_name(name: &str) -> Result<()> {
    let n = name.chars().count();
    if (1..=64).contains(&n) {
        Ok(())
    } else {
        Err(StorageError::Validation("name must be 1-64 characters"))
    }
}

fn mark_owner_enrolled(tx: &crate::Tx<'_>) -> Result<()> {
    tx.conn.execute(
        "INSERT OR IGNORE INTO server_meta (k, v) VALUES ('owner_enrolled_at', ?1)",
        [tx.now.to_string()],
    )?;
    Ok(())
}

/* ----------------------------------------------------------------- sessions */

repo!(
    /// Device sessions (token hashes only).
    Sessions,
    SessionsMut
);

/// Input of [`SessionsMut::insert`]. The caller (the security layer)
/// chooses the id and the times, so the stored record is exactly the one it
/// handed out.
#[derive(Clone, PartialEq, Eq)]
pub struct NewSession {
    pub id: SessionId,
    pub created_at: Instant,
    /// When the owner last signed in for this session (re-authentication rule).
    pub authenticated_at: Instant,
    /// Hash of the 256-bit bearer token.
    pub token_hash: Vec<u8>,
    /// Per-session CSRF secret (opaque bytes, at most 64).
    pub csrf_secret: Vec<u8>,
    pub kind: DeviceKind,
    /// 1-64 characters.
    pub device_name: String,
    pub expires_at: Instant,
}

impl fmt::Debug for NewSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewSession")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("device_name", &self.device_name)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: SessionId,
    pub token_hash: Vec<u8>,
    pub csrf_secret: Vec<u8>,
    pub kind: DeviceKind,
    pub device_name: String,
    pub created_at: Instant,
    pub authenticated_at: Instant,
    pub last_seen_at: Instant,
    pub expires_at: Instant,
    pub revoked_at: Option<Instant>,
}

impl fmt::Debug for SessionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionRecord")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("device_name", &self.device_name)
            .field("created_at", &self.created_at)
            .field("authenticated_at", &self.authenticated_at)
            .field("last_seen_at", &self.last_seen_at)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .finish_non_exhaustive()
    }
}

impl SessionRecord {
    /// Not revoked and not expired at `now`. Idle timeouts are the security
    /// layer's policy (compare `last_seen_at`).
    pub fn is_active(&self, now: Instant) -> bool {
        self.revoked_at.is_none() && self.expires_at > now
    }

    /// The API view of this session.
    pub fn to_device_session(&self, current: Option<&SessionId>) -> DeviceSession {
        DeviceSession {
            id: self.id.clone(),
            device_name: self.device_name.clone(),
            kind: self.kind,
            created_at: self.created_at,
            last_seen_at: self.last_seen_at,
            expires_at: self.expires_at,
            current: current == Some(&self.id),
        }
    }
}

const SESSION_COLS: &str = "id, token_hash, csrf_secret, kind, device_name, created_at, last_seen_at, expires_at, revoked_at, coalesce(authenticated_at, created_at)";

fn session_row(r: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        id: id_col(r, 0)?,
        token_hash: r.get(1)?,
        csrf_secret: r.get(2)?,
        kind: util::enum_col(r, 3)?,
        device_name: r.get(4)?,
        created_at: util::instant(r.get(5)?),
        last_seen_at: util::instant(r.get(6)?),
        expires_at: util::instant(r.get(7)?),
        revoked_at: util::opt_instant(r.get(8)?),
        authenticated_at: util::instant(r.get(9)?),
    })
}

impl Sessions<'_> {
    /// The session with this token hash (revoked and expired ones included:
    /// check [`SessionRecord::is_active`]).
    pub fn find_by_token_hash(&self, token_hash: &[u8]) -> Result<Option<SessionRecord>> {
        check_hash(token_hash)?;
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "SELECT {SESSION_COLS} FROM sessions WHERE token_hash = ?1"
            ))?
            .query_row([token_hash], session_row)
            .optional()?)
    }

    pub fn get(&self, id: &SessionId) -> Result<Option<SessionRecord>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "SELECT {SESSION_COLS} FROM sessions WHERE id = ?1"
            ))?
            .query_row([id.as_str()], session_row)
            .optional()?)
    }

    /// Active sessions (not revoked, not expired), oldest first.
    pub fn list_active(&self) -> Result<Vec<SessionRecord>> {
        query_named(
            self.rx.conn,
            &format!(
                "SELECT {SESSION_COLS} FROM sessions WHERE revoked_at IS NULL AND expires_at > :now
                 ORDER BY created_at, id"
            ),
            &[(":now", &self.rx.now)],
            session_row,
        )
    }
}

impl SessionsMut<'_> {
    /// Store a new session with the caller's id and times (marks the owner
    /// as enrolled). A duplicate id or token hash is refused.
    pub fn insert(&self, s: &NewSession) -> Result<SessionRecord> {
        check_hash(&s.token_hash)?;
        if s.csrf_secret.is_empty() || s.csrf_secret.len() > HASH_MAX {
            return Err(StorageError::Validation("CSRF secret must be 1-64 bytes"));
        }
        check_name(&s.device_name)?;
        if s.authenticated_at > s.created_at {
            return Err(StorageError::Validation(
                "a session cannot be signed in after it was created",
            ));
        }
        if self.get(&s.id)?.is_some() || self.find_by_token_hash(&s.token_hash)?.is_some() {
            return Err(StorageError::Validation("session already exists"));
        }
        self.tx.conn.execute(
            "INSERT INTO sessions (id, token_hash, csrf_secret, kind, device_name, created_at, last_seen_at, expires_at, authenticated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8)",
            params![
                s.id.as_str(),
                s.token_hash,
                s.csrf_secret,
                enum_str(&s.kind),
                s.device_name,
                s.created_at.as_millis(),
                s.expires_at.as_millis(),
                s.authenticated_at.as_millis()
            ],
        )?;
        mark_owner_enrolled(self.tx)?;
        self.get(&s.id)?.ok_or(StorageError::NotFound("session"))
    }

    /// Record activity (and optionally slide the expiry). False when the
    /// session is missing or revoked.
    pub fn touch(&self, id: &SessionId, expires_at: Option<Instant>) -> Result<bool> {
        let n = self.tx.conn.execute(
            "UPDATE sessions SET last_seen_at = ?1, expires_at = coalesce(?2, expires_at)
             WHERE id = ?3 AND revoked_at IS NULL",
            params![self.tx.now, expires_at.map(Instant::as_millis), id.as_str()],
        )?;
        Ok(n == 1)
    }

    pub fn revoke(&self, id: &SessionId) -> Result<bool> {
        let n = self.tx.conn.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![self.tx.now, id.as_str()],
        )?;
        Ok(n == 1)
    }

    /// Revoke every session except `except`. Returns the count.
    pub fn revoke_all(&self, except: Option<&SessionId>) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE revoked_at IS NULL AND id IS NOT ?2",
            params![self.tx.now, except.map(SessionId::as_str)],
        )? as u64)
    }

    /// Delete expired and revoked sessions. Returns the count.
    pub fn delete_inactive(&self) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "DELETE FROM sessions WHERE expires_at <= ?1 OR revoked_at IS NOT NULL",
            [self.tx.now],
        )? as u64)
    }
}

/* ----------------------------------------------------------------- passkeys */

repo!(
    /// Registered WebAuthn credentials (opaque serialized credential bytes).
    Passkeys,
    PasskeysMut
);

#[derive(Clone, PartialEq, Eq)]
pub struct NewPasskey {
    /// The caller's opaque id (`Passkey.id` in the API), 1-64 URL-safe characters.
    pub id: String,
    /// WebAuthn credential id (raw bytes, at most 1023 per the spec).
    pub credential_id: Vec<u8>,
    /// The security layer's serialized credential (public key, counters).
    pub credential: Vec<u8>,
    /// 1-64 characters.
    pub name: String,
}

impl fmt::Debug for NewPasskey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewPasskey")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PasskeyRecord {
    /// Opaque id used by the API (`Passkey.id`).
    pub id: String,
    pub credential_id: Vec<u8>,
    pub credential: Vec<u8>,
    pub name: String,
    pub created_at: Instant,
    pub last_used_at: Option<Instant>,
}

impl fmt::Debug for PasskeyRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasskeyRecord")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("created_at", &self.created_at)
            .field("last_used_at", &self.last_used_at)
            .finish_non_exhaustive()
    }
}

impl PasskeyRecord {
    pub fn to_api(&self) -> Passkey {
        Passkey {
            id: self.id.clone(),
            name: self.name.clone(),
            created_at: self.created_at,
            last_used_at: self.last_used_at,
        }
    }
}

const PASSKEY_COLS: &str = "id, credential_id, credential, name, created_at, last_used_at";

fn passkey_row(r: &Row<'_>) -> rusqlite::Result<PasskeyRecord> {
    Ok(PasskeyRecord {
        id: r.get(0)?,
        credential_id: r.get(1)?,
        credential: r.get(2)?,
        name: r.get(3)?,
        created_at: util::instant(r.get(4)?),
        last_used_at: util::opt_instant(r.get(5)?),
    })
}

impl Passkeys<'_> {
    pub fn get(&self, id: &str) -> Result<Option<PasskeyRecord>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "SELECT {PASSKEY_COLS} FROM passkeys WHERE id = ?1"
            ))?
            .query_row([id], passkey_row)
            .optional()?)
    }

    pub fn by_credential_id(&self, credential_id: &[u8]) -> Result<Option<PasskeyRecord>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "SELECT {PASSKEY_COLS} FROM passkeys WHERE credential_id = ?1"
            ))?
            .query_row([credential_id], passkey_row)
            .optional()?)
    }

    pub fn list(&self) -> Result<Vec<PasskeyRecord>> {
        query_named(
            self.rx.conn,
            &format!("SELECT {PASSKEY_COLS} FROM passkeys ORDER BY created_at, id"),
            &[],
            passkey_row,
        )
    }

    pub fn count(&self) -> Result<u64> {
        let n: i64 = self
            .rx
            .conn
            .query_row("SELECT count(*) FROM passkeys", [], |r| r.get(0))?;
        Ok(util::count(n))
    }
}

impl PasskeysMut<'_> {
    /// Register a credential (marks the owner as enrolled). A duplicate
    /// credential id is refused.
    pub fn insert(&self, p: &NewPasskey) -> Result<PasskeyRecord> {
        if p.credential_id.is_empty() || p.credential_id.len() > 1023 {
            return Err(StorageError::Validation(
                "credential id must be 1-1023 bytes",
            ));
        }
        if p.credential.is_empty() || p.credential.len() > 64 * 1024 {
            return Err(StorageError::Validation("credential must be 1-65536 bytes"));
        }
        check_name(&p.name)?;
        if !offtray_contracts::ids::is_opaque_id(&p.id) {
            return Err(StorageError::Validation("passkey id must be an opaque id"));
        }
        if self.by_credential_id(&p.credential_id)?.is_some() {
            return Err(StorageError::Validation("credential already registered"));
        }
        if self.get(&p.id)?.is_some() {
            return Err(StorageError::Validation("passkey id already used"));
        }
        self.tx.conn.execute(
            "INSERT INTO passkeys (id, credential_id, credential, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![p.id, p.credential_id, p.credential, p.name, self.tx.now],
        )?;
        mark_owner_enrolled(self.tx)?;
        self.by_credential_id(&p.credential_id)?
            .ok_or(StorageError::NotFound("passkey"))
    }

    /// After a successful assertion: store the updated credential (e.g. its
    /// signature counter) and the use time. False when unknown.
    pub fn record_use(&self, credential_id: &[u8], credential: &[u8]) -> Result<bool> {
        if credential.is_empty() || credential.len() > 64 * 1024 {
            return Err(StorageError::Validation("credential must be 1-65536 bytes"));
        }
        let n = self.tx.conn.execute(
            "UPDATE passkeys SET credential = ?1, last_used_at = ?2 WHERE credential_id = ?3",
            params![credential, self.tx.now, credential_id],
        )?;
        Ok(n == 1)
    }

    /// Compare-and-set after a successful assertion: replaces the stored
    /// credential (its signature counter) and stamps the use time only when
    /// the stored bytes still equal `expected`. False when the passkey is
    /// gone or another sign-in updated it first.
    pub fn replace_credential_if(&self, id: &str, expected: &[u8], new: &[u8]) -> Result<bool> {
        if new.is_empty() || new.len() > 64 * 1024 {
            return Err(StorageError::Validation("credential must be 1-65536 bytes"));
        }
        let n = self.tx.conn.execute(
            "UPDATE passkeys SET credential = ?1, last_used_at = ?2 WHERE id = ?3 AND credential = ?4",
            params![new, self.tx.now, id, expected],
        )?;
        Ok(n == 1)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<bool> {
        check_name(name)?;
        Ok(self.tx.conn.execute(
            "UPDATE passkeys SET name = ?1 WHERE id = ?2",
            params![name, id],
        )? == 1)
    }

    pub fn delete(&self, id: &str) -> Result<bool> {
        Ok(self
            .tx
            .conn
            .execute("DELETE FROM passkeys WHERE id = ?1", [id])?
            == 1)
    }

    /// Remove every passkey (e.g. after the relying-party id changed).
    pub fn delete_all(&self) -> Result<u64> {
        Ok(self.tx.conn.execute("DELETE FROM passkeys", [])? as u64)
    }
}

/* ----------------------------------------------------------- recovery codes */

repo!(
    /// Recovery code hashes. Each code works once; generating a new set
    /// replaces the old one.
    RecoveryCodes,
    RecoveryCodesMut
);

impl RecoveryCodes<'_> {
    pub fn status(&self) -> Result<RecoveryStatus> {
        let (remaining, generated): (i64, Option<i64>) = self.rx.conn.query_row(
            "SELECT coalesce(sum(used_at IS NULL), 0), max(created_at) FROM recovery_codes",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(RecoveryStatus {
            remaining: util::count(remaining),
            generated_at: util::opt_instant(generated),
        })
    }
}

impl RecoveryCodesMut<'_> {
    /// Replace every code with this set of hashes. Returns the new generation.
    pub fn replace(&self, hashes: &[Vec<u8>]) -> Result<u64> {
        if hashes.is_empty() || hashes.len() > 32 {
            return Err(StorageError::Validation("expected 1-32 recovery codes"));
        }
        for h in hashes {
            check_hash(h)?;
        }
        let c = self.tx.conn;
        let prev: Option<String> = c
            .prepare_cached("SELECT v FROM server_meta WHERE k = 'recovery_generation'")?
            .query_row([], |r| r.get(0))
            .optional()?;
        let generation = prev.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) + 1;
        c.execute(
            "INSERT INTO server_meta (k, v) VALUES ('recovery_generation', ?1)
             ON CONFLICT (k) DO UPDATE SET v = excluded.v",
            [generation.to_string()],
        )?;
        c.execute("DELETE FROM recovery_codes", [])?;
        let mut ins = c.prepare_cached(
            "INSERT INTO recovery_codes (code_hash, generation, created_at) VALUES (?1, ?2, ?3)",
        )?;
        for h in hashes {
            ins.execute(params![h, util::sql_u64(generation), self.tx.now])?;
        }
        Ok(generation)
    }

    /// Use a code: true exactly once per stored, unused hash.
    pub fn consume(&self, hash: &[u8]) -> Result<bool> {
        check_hash(hash)?;
        Ok(self.tx.conn.execute(
            "UPDATE recovery_codes SET used_at = ?1 WHERE code_hash = ?2 AND used_at IS NULL",
            params![self.tx.now, hash],
        )? == 1)
    }
}

/* ----------------------------------------------------------- one-time codes */

repo!(
    /// Single-use codes: the console owner-setup code and pairing codes.
    OneTimeCodes,
    OneTimeCodesMut
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodePurpose {
    OwnerSetup,
    Pairing,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NewOneTimeCode {
    /// The caller's opaque id.
    pub id: String,
    pub purpose: CodePurpose,
    pub code_hash: Vec<u8>,
    pub created_at: Instant,
    pub expires_at: Instant,
    /// The signed-in session that generated a pairing code.
    pub created_by_session: Option<SessionId>,
    /// The sign-in time a session created with this code inherits.
    pub authenticated_at: Option<Instant>,
}

impl fmt::Debug for NewOneTimeCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewOneTimeCode")
            .field("id", &self.id)
            .field("purpose", &self.purpose)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// A stored code, as [`OneTimeCodesMut::take`] returns it (the hash only).
#[derive(Clone, PartialEq, Eq)]
pub struct OneTimeCodeRecord {
    pub id: String,
    pub purpose: CodePurpose,
    pub code_hash: Vec<u8>,
    pub created_at: Instant,
    pub expires_at: Instant,
    pub created_by_session: Option<SessionId>,
    pub authenticated_at: Option<Instant>,
}

impl fmt::Debug for OneTimeCodeRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OneTimeCodeRecord")
            .field("id", &self.id)
            .field("purpose", &self.purpose)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl OneTimeCodes<'_> {
    /// Unused, unexpired codes of a purpose.
    pub fn active_count(&self, purpose: CodePurpose) -> Result<u64> {
        let n: i64 = self.rx.conn.query_row(
            "SELECT count(*) FROM one_time_codes WHERE purpose = ?1 AND used_at IS NULL
             AND expires_at > ?2",
            params![enum_str(&purpose), self.rx.now],
            |r| r.get(0),
        )?;
        Ok(util::count(n))
    }
}

impl OneTimeCodesMut<'_> {
    /// Store a code hash. A duplicate id or hash is refused. Wrong guesses
    /// are never counted against codes (no lockout; the HTTP layer rate
    /// limits redemption).
    pub fn insert(&self, code: &NewOneTimeCode) -> Result<()> {
        check_hash(&code.code_hash)?;
        if !offtray_contracts::ids::is_opaque_id(&code.id) {
            return Err(StorageError::Validation("code id must be an opaque id"));
        }
        let dup: i64 = self.tx.conn.query_row(
            "SELECT count(*) FROM one_time_codes WHERE id = ?1 OR code_hash = ?2",
            params![code.id, code.code_hash],
            |r| r.get(0),
        )?;
        if dup > 0 {
            return Err(StorageError::Validation("code already exists"));
        }
        self.tx.conn.execute(
            "INSERT INTO one_time_codes (id, code_hash, purpose, created_at, expires_at, max_attempts, created_by_session, authenticated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7)",
            params![
                code.id,
                code.code_hash,
                enum_str(&code.purpose),
                code.created_at.as_millis(),
                code.expires_at.as_millis(),
                code.created_by_session.as_ref().map(SessionId::as_str),
                code.authenticated_at.map(Instant::as_millis)
            ],
        )?;
        Ok(())
    }

    /// Atomically consumes the unused code with this hash if its purpose is
    /// one of `purposes`, and returns it. Expired codes are consumed and
    /// returned too: the caller reports them expired. `None` when no unused
    /// code matches (wrong, used or deleted).
    pub fn take(
        &self,
        code_hash: &[u8],
        purposes: &[CodePurpose],
    ) -> Result<Option<OneTimeCodeRecord>> {
        check_hash(code_hash)?;
        let row: Option<OneTimeCodeRecord> = self
            .tx
            .conn
            .prepare_cached(
                "SELECT id, purpose, code_hash, created_at, expires_at, created_by_session, authenticated_at
                 FROM one_time_codes WHERE code_hash = ?1 AND used_at IS NULL",
            )?
            .query_row([code_hash], |r| {
                Ok(OneTimeCodeRecord {
                    id: r.get(0)?,
                    purpose: util::enum_col(r, 1)?,
                    code_hash: r.get(2)?,
                    created_at: util::instant(r.get(3)?),
                    expires_at: util::instant(r.get(4)?),
                    created_by_session: r
                        .get::<_, Option<String>>(5)?
                        .and_then(|s| SessionId::new(s).ok()),
                    authenticated_at: util::opt_instant(r.get(6)?),
                })
            })
            .optional()?;
        let Some(row) = row.filter(|r| purposes.contains(&r.purpose)) else {
            return Ok(None);
        };
        let n = self.tx.conn.execute(
            "UPDATE one_time_codes SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL",
            params![self.tx.now, row.id],
        )?;
        Ok((n == 1).then_some(row))
    }

    /// Deletes every unused code of `purpose` (cancelling pairing codes,
    /// replacing the setup code). Returns the count.
    pub fn delete_purpose(&self, purpose: CodePurpose) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "DELETE FROM one_time_codes WHERE purpose = ?1 AND used_at IS NULL",
            [enum_str(&purpose)],
        )? as u64)
    }

    /// Delete used and expired codes. Returns the count.
    pub fn delete_inactive(&self) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "DELETE FROM one_time_codes WHERE used_at IS NOT NULL OR expires_at <= ?1",
            [self.tx.now],
        )? as u64)
    }
}

/* -------------------------------------------------------------------- owner */

repo!(
    /// Whether anyone ever enrolled (`ServerMeta.setup`).
    Owner
);

impl Owner<'_> {
    /// True once any session or passkey has ever been created. Revoking
    /// everything does not reset it.
    pub fn enrolled(&self) -> Result<bool> {
        Ok(self.enrolled_at()?.is_some())
    }

    pub fn enrolled_at(&self) -> Result<Option<Instant>> {
        let v: Option<String> = self
            .rx
            .conn
            .prepare_cached("SELECT v FROM server_meta WHERE k = 'owner_enrolled_at'")?
            .query_row([], |r| r.get(0))
            .optional()?;
        Ok(v.and_then(|v| v.parse::<i64>().ok()).map(util::instant))
    }
}
