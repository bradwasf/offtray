//! Web Push in tests: the server's real push service and HTTPS transport,
//! pointed at the local fake push service (`offtray-push`'s
//! `test-support`). The fake's certificate is for the allowlisted push
//! hosts and every name resolves to it, so nothing leaves the machine.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use offtray_push::testing::{FakePushService, Subscriber};
use offtray_security::secret_store::MemorySecretStore;
use offtray_server::push::{PushConfig, install};
use serde_json::{Value, json};

use super::TestServer;

/// Hosts on the push-service allowlist the fake answers for.
pub const HOSTS: &[&str] = &["fcm.googleapis.com", "web.push.apple.com"];

/// Short timings so delivery tests run in well under a second per step.
pub fn fast_config() -> PushConfig {
    PushConfig {
        window: Duration::from_millis(600),
        retry_base: Duration::from_millis(100),
        retry_cap: Duration::from_millis(400),
        rate_limited_delay: Duration::from_millis(100),
        ..PushConfig::default()
    }
}

/// Starts the fake and installs push on `server` with `config`.
pub async fn install_fake(server: &TestServer, config: PushConfig) -> FakePushService {
    let fake = FakePushService::start(HOSTS).await.unwrap();
    let installed = install(
        &server.state,
        Arc::new(MemorySecretStore::new()),
        fake.transport(),
        config,
    )
    .unwrap();
    assert!(installed);
    fake
}

/// A `createPushSubscription` body for `sub` on the fake FCM host.
pub fn subscription(sub: &Subscriber, path: &str) -> Value {
    json!({
        "endpoint": format!("https://fcm.googleapis.com/fcm/send/{path}"),
        "keys": { "p256dh": sub.p256dh(), "auth": sub.auth() },
    })
}

/// A well-formed subscription body (route samples).
pub fn sample_subscription() -> Value {
    subscription(&Subscriber::generate(), "sample")
}
