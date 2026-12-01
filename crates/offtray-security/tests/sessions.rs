//! Sessions, CSRF and the desktop bootstrap secret (port of the legacy
//! `sessions.test.ts` plus the Rust additions).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::api::DeviceKind;
use offtray_contracts::{Instant, SessionId};
use offtray_security::StoreError;
use offtray_security::bootstrap::{BootstrapResult, BootstrapSecret, BootstrapState};
use offtray_security::sessions::{
    MemorySessionStore, SessionConfig, SessionManager, SessionRecord, SessionRejection,
    SessionStore, csrf_token, verify_csrf,
};
use offtray_security::tokens::{TokenHash, hash_token, random_token};

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_hours(24);

/// Wraps the memory store and counts last-seen writes.
#[derive(Debug, Default)]
struct CountingStore {
    inner: MemorySessionStore,
    touches: AtomicUsize,
}

#[async_trait]
impl SessionStore for CountingStore {
    async fn insert(&self, r: SessionRecord) -> Result<(), StoreError> {
        self.inner.insert(r).await
    }
    async fn find_by_token_hash(&self, h: &TokenHash) -> Result<Option<SessionRecord>, StoreError> {
        self.inner.find_by_token_hash(h).await
    }
    async fn find_by_id(&self, id: &SessionId) -> Result<Option<SessionRecord>, StoreError> {
        self.inner.find_by_id(id).await
    }
    async fn touch(&self, id: &SessionId, at: Instant) -> Result<(), StoreError> {
        self.touches.fetch_add(1, Ordering::SeqCst);
        self.inner.touch(id, at).await
    }
    async fn replace(&self, old: &SessionId, new: SessionRecord) -> Result<bool, StoreError> {
        self.inner.replace(old, new).await
    }
    async fn delete(&self, id: &SessionId) -> Result<bool, StoreError> {
        self.inner.delete(id).await
    }
    async fn delete_all_except(&self, keep: Option<&SessionId>) -> Result<u64, StoreError> {
        self.inner.delete_all_except(keep).await
    }
    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError> {
        self.inner.list().await
    }
    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError> {
        self.inner.delete_expired(now).await
    }
}

struct Setup {
    store: Arc<CountingStore>,
    manager: SessionManager,
    clock: Arc<offtray_security::clock::ManualClock>,
}

fn setup(touch_interval: Duration) -> Setup {
    let (clock, dyn_clock) = support::clock();
    let store = Arc::new(CountingStore::default());
    let manager = SessionManager::new(
        store.clone(),
        SessionConfig {
            absolute_ttl: 30 * DAY,
            idle_timeout: 7 * DAY,
            touch_interval,
        },
        dyn_clock,
    )
    .unwrap();
    Setup {
        store,
        manager,
        clock,
    }
}

#[test]
fn defaults_match_the_legacy_server() {
    let c = SessionConfig::default();
    assert_eq!(c.absolute_ttl, 30 * DAY);
    assert_eq!(c.idle_timeout, 7 * DAY);
    assert_eq!(c.touch_interval, Duration::from_secs(60));
    let (_, clock) = support::clock();
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let bad = SessionConfig {
        touch_interval: 8 * DAY,
        ..c
    };
    assert!(SessionManager::new(store.clone(), bad, clock.clone()).is_err());
    let zero = SessionConfig {
        absolute_ttl: Duration::ZERO,
        ..c
    };
    assert!(SessionManager::new(store, zero, clock).is_err());
}

#[tokio::test]
async fn stores_only_the_token_hash() {
    let s = setup(Duration::from_secs(60));
    let created = s
        .manager
        .create(DeviceKind::Desktop, "Test Mac")
        .await
        .unwrap();
    let token = created.token.expose().to_owned();
    assert_eq!(token.len(), 43);
    let stored = s.store.list().await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].token_hash, hash_token(&token));
    let dump = format!("{stored:?} {:?}", stored[0].token_hash.to_base64url());
    assert!(!dump.contains(&token));
    assert!(
        !format!("{created:?}").contains(&token),
        "CreatedSession Debug leaks the token"
    );
    assert!(!format!("{created:?}").contains(created.csrf_token.expose()));
    assert!(
        created
            .record
            .id
            .as_str()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    );
}

#[tokio::test]
async fn validates_then_rejects_after_absolute_expiry() {
    let s = setup(Duration::ZERO);
    let token = s
        .manager
        .create(DeviceKind::Browser, "b")
        .await
        .unwrap()
        .token;
    assert!(s.manager.validate(token.expose()).await.unwrap().is_valid());
    for _ in 0..7 {
        s.clock.advance(4 * DAY); // keep it from going idle
        assert!(s.manager.validate(token.expose()).await.unwrap().is_valid());
    }
    s.clock
        .advance((2 * DAY).checked_sub(Duration::from_millis(1)).unwrap()); // just under 30 days
    assert!(s.manager.validate(token.expose()).await.unwrap().is_valid());
    s.clock.advance(Duration::from_millis(1)); // exactly 30 days
    let v = s.manager.validate(token.expose()).await.unwrap();
    assert_eq!(v.rejection(), Some(SessionRejection::Expired));
    let v = s.manager.validate(token.expose()).await.unwrap();
    assert_eq!(
        v.rejection(),
        Some(SessionRejection::Unknown),
        "deleted on sight"
    );
}

#[tokio::test]
async fn expires_idle_sessions() {
    let s = setup(Duration::from_secs(60));
    let token = s
        .manager
        .create(DeviceKind::Browser, "b")
        .await
        .unwrap()
        .token;
    s.clock
        .advance((7 * DAY).checked_sub(Duration::from_millis(1)).unwrap());
    assert!(s.manager.validate(token.expose()).await.unwrap().is_valid());
    s.clock.advance(7 * DAY);
    let v = s.manager.validate(token.expose()).await.unwrap();
    assert_eq!(v.rejection(), Some(SessionRejection::Idle));
    assert!(s.store.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn throttles_last_seen_writes() {
    let s = setup(Duration::from_secs(60));
    let created = s.manager.create(DeviceKind::Browser, "b").await.unwrap();
    for _ in 0..10 {
        s.clock.advance(Duration::from_secs(1));
        s.manager.validate(created.token.expose()).await.unwrap();
    }
    assert_eq!(s.store.touches.load(Ordering::SeqCst), 0);
    s.clock.advance(Duration::from_secs(60));
    s.manager.validate(created.token.expose()).await.unwrap();
    assert_eq!(s.store.touches.load(Ordering::SeqCst), 1);
    let stored = s
        .store
        .find_by_id(&created.record.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.last_seen_at.as_millis() - created.record.created_at.as_millis(),
        70_000
    );
    // Many requests within the interval: still one write.
    for _ in 0..100 {
        s.manager.validate(created.token.expose()).await.unwrap();
    }
    assert_eq!(s.store.touches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rejects_malformed_and_unknown_tokens() {
    let s = setup(Duration::from_secs(60));
    for bad in [
        "",
        "short",
        &"a".repeat(5000),
        "x'; DROP TABLE sessions;--",
        "aaaaaaaaaaaaaaaaaaaaaaaa==",
    ] {
        let v = s.manager.validate(bad).await.unwrap();
        assert_eq!(v.rejection(), Some(SessionRejection::Malformed), "{bad:?}");
    }
    let v = s
        .manager
        .validate(random_token().unwrap().expose())
        .await
        .unwrap();
    assert_eq!(v.rejection(), Some(SessionRejection::Unknown));
}

#[tokio::test]
async fn rotation_invalidates_the_old_token_and_changes_csrf() {
    let s = setup(Duration::from_secs(60));
    let first = s.manager.create(DeviceKind::Desktop, "d").await.unwrap();
    s.clock.advance(HOUR);
    let rotated = s
        .manager
        .rotate(first.token.expose())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(rotated.token.expose(), first.token.expose());
    assert_ne!(rotated.record.id, first.record.id);
    assert_ne!(rotated.csrf_token.expose(), first.csrf_token.expose());
    assert!(
        !s.manager
            .validate(first.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    assert!(
        s.manager
            .validate(rotated.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    assert!(
        s.manager
            .rotate(first.token.expose())
            .await
            .unwrap()
            .is_none()
    );
    // Rotation never extends the absolute lifetime.
    assert_eq!(rotated.record.expires_at, first.record.expires_at);
    assert_eq!(rotated.record.created_at, first.record.created_at);
    assert_eq!(s.store.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn revokes_one_all_others_and_all_and_lists_live_sessions() {
    let s = setup(Duration::from_secs(60));
    let a = s.manager.create(DeviceKind::Desktop, "a").await.unwrap();
    s.clock.advance(Duration::from_millis(1));
    let b = s.manager.create(DeviceKind::Browser, "b").await.unwrap();
    s.clock.advance(Duration::from_millis(1));
    let c = s.manager.create(DeviceKind::Browser, "c").await.unwrap();
    let names: Vec<String> = s
        .manager
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.device_name)
        .collect();
    assert_eq!(names, ["a", "b", "c"]);

    let devices = s.manager.list_devices(Some(&a.record.id)).await.unwrap();
    assert_eq!(devices.iter().filter(|d| d.current).count(), 1);
    assert!(devices[0].current);
    assert_eq!(devices[0].kind, DeviceKind::Desktop);

    assert!(s.manager.revoke(&b.record.id).await.unwrap());
    assert!(!s.manager.revoke(&b.record.id).await.unwrap());
    assert!(
        !s.manager
            .validate(b.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    assert_eq!(s.manager.revoke_all_others(&a.record.id).await.unwrap(), 1);
    assert!(
        !s.manager
            .validate(c.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    assert!(
        s.manager
            .validate(a.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
    assert_eq!(s.manager.revoke_all().await.unwrap(), 1);
    assert!(
        !s.manager
            .validate(a.token.expose())
            .await
            .unwrap()
            .is_valid()
    );
}

#[tokio::test]
async fn list_hides_idle_and_prunes_expired_sessions() {
    let s = setup(Duration::from_secs(60));
    s.manager.create(DeviceKind::Desktop, "old").await.unwrap();
    s.clock.advance(8 * DAY);
    let fresh = s
        .manager
        .create(DeviceKind::Desktop, "fresh")
        .await
        .unwrap();
    let live = s.manager.list().await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, fresh.record.id);
    // Effective expiry is the earlier of absolute and idle expiry.
    let d = s.manager.device_session(&fresh.record, None);
    assert_eq!(
        d.expires_at.as_millis() - fresh.record.last_seen_at.as_millis(),
        i64::try_from((7 * DAY).as_millis()).unwrap()
    );
    s.clock.advance(31 * DAY);
    assert_eq!(s.manager.prune_expired().await.unwrap(), 2);
    assert!(s.manager.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn csrf_tokens_are_per_session_and_verified_exactly() {
    let s = setup(Duration::from_secs(60));
    let a = s.manager.create(DeviceKind::Desktop, "a").await.unwrap();
    let b = s.manager.create(DeviceKind::Desktop, "b").await.unwrap();
    assert_ne!(a.csrf_token.expose(), b.csrf_token.expose());
    assert_eq!(a.csrf_token.len(), 86, "HMAC-SHA-512 in base64url");
    assert_eq!(
        csrf_token(&a.record).expose(),
        a.csrf_token.expose(),
        "stable"
    );
    let tok = a.csrf_token.expose();
    assert!(s.manager.verify_csrf(&a.record, Some(tok)));
    assert!(
        !s.manager
            .verify_csrf(&a.record, Some(b.csrf_token.expose()))
    );
    assert!(!s.manager.verify_csrf(&a.record, Some(&tok[1..])));
    assert!(!s.manager.verify_csrf(&a.record, Some(&format!("{tok}x"))));
    assert!(!s.manager.verify_csrf(&a.record, None));
    assert!(!s.manager.verify_csrf(&a.record, Some("")));
    assert!(!verify_csrf(&a.record, Some(&"A".repeat(300))));
    // Survives a restart: derived from the stored per-session secret.
    let reloaded = s.store.find_by_id(&a.record.id).await.unwrap().unwrap();
    assert!(verify_csrf(&reloaded, Some(tok)));
}

#[tokio::test]
async fn refuses_bad_device_names() {
    let s = setup(Duration::from_secs(60));
    assert!(s.manager.create(DeviceKind::Browser, "   ").await.is_err());
    assert!(
        s.manager
            .create(DeviceKind::Browser, "a\u{0}b")
            .await
            .is_err()
    );
    let long = s
        .manager
        .create(DeviceKind::Browser, &"é".repeat(100))
        .await
        .unwrap();
    assert_eq!(long.record.device_name.chars().count(), 64);
}

#[tokio::test]
async fn concurrent_rotation_has_one_winner() {
    let s = setup(Duration::from_secs(60));
    let first = s.manager.create(DeviceKind::Desktop, "d").await.unwrap();
    let (r1, r2) = tokio::join!(
        s.manager.rotate(first.token.expose()),
        s.manager.rotate(first.token.expose())
    );
    let winners = [r1.unwrap(), r2.unwrap()].into_iter().flatten().count();
    assert_eq!(winners, 1);
    assert_eq!(s.store.list().await.unwrap().len(), 1);
}

/* ------------------------------------------------------------- bootstrap */

#[test]
fn bootstrap_accepts_the_right_secret_once_then_refuses_replay() {
    let secret = random_token().unwrap();
    let b = BootstrapSecret::new(secret.expose()).unwrap();
    assert_eq!(b.state(), BootstrapState::Armed);
    assert_eq!(b.verify(secret.expose()), BootstrapResult::Ok);
    assert_eq!(b.state(), BootstrapState::Consumed);
    assert_eq!(b.verify(secret.expose()), BootstrapResult::Consumed);
    assert_eq!(b.verify("anything"), BootstrapResult::Consumed);
}

/// Security review F-06: wrong guesses never lock the secret, so another
/// local process cannot deny the desktop app its sign-in.
#[test]
fn bootstrap_never_locks_on_wrong_guesses() {
    let secret = random_token().unwrap();
    let b = BootstrapSecret::new(secret.expose()).unwrap();
    for i in 0..1000 {
        assert_eq!(b.verify(&format!("wrong-{i}")), BootstrapResult::Invalid);
    }
    assert_eq!(b.verify(&secret.expose()[..42]), BootstrapResult::Invalid);
    assert_eq!(b.state(), BootstrapState::Armed);
    assert_eq!(b.verify(secret.expose()), BootstrapResult::Ok);
    assert_eq!(b.failures(), 1001);
}

#[test]
fn bootstrap_allows_success_after_fewer_than_n_failures() {
    let secret = random_token().unwrap();
    let b = BootstrapSecret::new(secret.expose()).unwrap();
    assert_eq!(b.verify(&"x".repeat(5000)), BootstrapResult::Invalid);
    assert_eq!(b.verify(secret.expose()), BootstrapResult::Ok);
    assert_eq!(b.failures(), 1);
    assert!(!format!("{b:?}").contains(secret.expose()));
}

#[test]
fn bootstrap_refuses_a_weak_secret() {
    assert!(BootstrapSecret::new("short").is_err());
}

#[test]
fn bootstrap_has_exactly_one_winner_across_threads() {
    let secret = random_token().unwrap();
    let b = Arc::new(BootstrapSecret::new(secret.expose()).unwrap());
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let b = b.clone();
            let s = secret.clone();
            std::thread::spawn(move || b.verify(s.expose()))
        })
        .collect();
    let results: Vec<BootstrapResult> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == BootstrapResult::Ok)
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == BootstrapResult::Consumed)
            .count(),
        7
    );
}
