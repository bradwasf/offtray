//! Verifier for the per-launch desktop bootstrap secret.
//!
//! - Holds only `SHA-384("offtray-bootstrap-v1" || 0x00 || secret)`, never
//!   the secret itself.
//! - Constant-time comparison of equal-length digests.
//! - Single use: after one successful exchange every later attempt, including
//!   a replay of the correct secret, returns [`BootstrapResult::Consumed`].
//! - Locks permanently after `max_failures` wrong attempts (the desktop app
//!   restarts the server with a new secret if that ever happens).

use std::fmt;
use std::sync::Mutex;

use aws_lc_rs::{constant_time, digest};
use zeroize::Zeroize;

/// Failed attempts allowed before the verifier locks, by default.
pub const DEFAULT_MAX_FAILURES: u32 = 5;
/// Shortest accepted secret: 43 characters (256 bits in base64url).
pub const MIN_SECRET_CHARS: usize = 43;
/// Candidates longer than this are treated as wrong without hashing them.
const MAX_CANDIDATE_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BootstrapResult {
    Ok,
    Invalid,
    Locked,
    Consumed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BootstrapState {
    Armed,
    Consumed,
    Locked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BootstrapError {
    #[error("bootstrap secret must be at least 43 characters (256 bits)")]
    TooShort,
    #[error("max_failures must be at least 1")]
    InvalidMaxFailures,
}

struct Inner {
    digest: Option<[u8; 48]>,
    failures: u32,
    consumed: bool,
}

pub struct BootstrapSecret {
    inner: Mutex<Inner>,
    max_failures: u32,
}

impl fmt::Debug for BootstrapSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BootstrapSecret")
            .field("state", &self.state())
            .field("failures", &self.failures())
            .finish_non_exhaustive()
    }
}

impl BootstrapSecret {
    pub fn new(secret: &str, max_failures: u32) -> Result<Self, BootstrapError> {
        if secret.len() < MIN_SECRET_CHARS {
            return Err(BootstrapError::TooShort);
        }
        if max_failures == 0 {
            return Err(BootstrapError::InvalidMaxFailures);
        }
        Ok(Self {
            inner: Mutex::new(Inner {
                digest: Some(bootstrap_digest(secret.as_bytes())),
                failures: 0,
                consumed: false,
            }),
            max_failures,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // The critical sections cannot panic; recover the data if they ever did.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn state(&self) -> BootstrapState {
        let inner = self.lock();
        if inner.consumed {
            BootstrapState::Consumed
        } else if inner.digest.is_none() {
            BootstrapState::Locked
        } else {
            BootstrapState::Armed
        }
    }

    pub fn failures(&self) -> u32 {
        self.lock().failures
    }

    /// Checks a presented secret. Thread safe; exactly one caller can win.
    pub fn verify(&self, candidate: &str) -> BootstrapResult {
        let mut inner = self.lock();
        if inner.consumed {
            return BootstrapResult::Consumed;
        }
        let Some(mut expected) = inner.digest else {
            return BootstrapResult::Locked;
        };
        let presented = if candidate.len() <= MAX_CANDIDATE_BYTES {
            candidate.as_bytes()
        } else {
            b""
        };
        let mut got = bootstrap_digest(presented);
        let matched = constant_time::verify_slices_are_equal(&got, &expected).is_ok();
        got.zeroize();
        expected.zeroize();
        if matched {
            inner.consumed = true;
            wipe(&mut inner.digest);
            return BootstrapResult::Ok;
        }
        inner.failures = inner.failures.saturating_add(1);
        if inner.failures >= self.max_failures {
            wipe(&mut inner.digest);
            return BootstrapResult::Locked;
        }
        BootstrapResult::Invalid
    }
}

fn wipe(digest: &mut Option<[u8; 48]>) {
    if let Some(d) = digest.as_mut() {
        d.zeroize();
    }
    *digest = None;
}

fn bootstrap_digest(value: &[u8]) -> [u8; 48] {
    let mut ctx = digest::Context::new(&digest::SHA384);
    ctx.update(b"offtray-bootstrap-v1\0");
    ctx.update(value);
    let mut out = [0u8; 48];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}
