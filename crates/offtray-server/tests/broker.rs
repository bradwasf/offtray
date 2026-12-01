//! The desktop secret broker: request ids, out-of-order replies,
//! concurrency, refusals, timeouts and a closed pipe.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::provider::SecretKey;
use offtray_ipc::{RedactedString, SecretResult, ServerToShell};
use offtray_security::SecretString;
use offtray_security::secret_store::SecretStore;
use offtray_server::desktop::broker::SecretBroker;
use tokio::sync::mpsc;

fn key(s: &str) -> SecretKey {
    SecretKey::new(s).unwrap()
}

#[tokio::test]
async fn concurrent_requests_get_their_own_answers() {
    let (tx, mut rx) = mpsc::channel(64);
    let broker = Arc::new(SecretBroker::new(tx));
    // The "app": collects a batch of requests, answers them in reverse order.
    let b = Arc::clone(&broker);
    let app = tokio::spawn(async move {
        let mut pending = Vec::new();
        while pending.len() < 10 {
            match rx.recv().await.unwrap() {
                ServerToShell::SecretGet(g) => pending.push((g.id, g.key.as_str().to_owned())),
                other => panic!("{other:?}"),
            }
        }
        for (id, k) in pending.into_iter().rev() {
            b.deliver(SecretResult {
                id,
                ok: true,
                value: Some(RedactedString::new(format!("value-of-{k}"))),
            });
        }
    });
    let mut tasks = Vec::new();
    for i in 0..10 {
        let b = Arc::clone(&broker);
        tasks.push(tokio::spawn(async move {
            let v = b
                .get(&key(&format!("account/{i}/imap")))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(v.expose(), format!("value-of-account/{i}/imap"));
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    app.await.unwrap();
}

#[tokio::test]
async fn set_delete_refusal_timeout_and_close() {
    let (tx, mut rx) = mpsc::channel(64);
    let broker = Arc::new(SecretBroker::with_timeout(tx, Duration::from_millis(200)));
    let b = Arc::clone(&broker);
    let app = tokio::spawn(async move {
        // set -> ok, delete -> refused, get -> never answered (timeout),
        // then a late answer for the timed-out id is ignored.
        let mut late = None;
        for _ in 0..3 {
            match rx.recv().await.unwrap() {
                ServerToShell::SecretSet(s) => {
                    assert_eq!(s.value.as_str(), "synthetic");
                    b.deliver(SecretResult {
                        id: s.id,
                        ok: true,
                        value: None,
                    });
                }
                ServerToShell::SecretDelete(d) => {
                    b.deliver(SecretResult {
                        id: d.id,
                        ok: false,
                        value: None,
                    });
                }
                ServerToShell::SecretGet(g) => late = Some(g.id),
                other => panic!("{other:?}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        b.deliver(SecretResult {
            id: late.unwrap(),
            ok: true,
            value: None,
        });
        rx
    });
    broker
        .set(&key("account/a/imap"), &SecretString::from("synthetic"))
        .await
        .unwrap();
    assert!(broker.delete(&key("account/a/imap")).await.is_err());
    let started = std::time::Instant::now();
    assert!(broker.get(&key("account/a/imap")).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    let mut rx = app.await.unwrap();

    // A closed pipe fails waiting requests at once.
    let b = Arc::clone(&broker);
    let waiting = tokio::spawn(async move { b.get(&key("x")).await });
    assert!(matches!(rx.recv().await, Some(ServerToShell::SecretGet(_))));
    broker.close();
    assert!(waiting.await.unwrap().is_err());
    // And once the channel is gone, requests fail instead of hanging.
    drop(rx);
    assert!(broker.get(&key("y")).await.is_err());
}
