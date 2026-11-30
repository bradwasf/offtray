//! Real macOS Keychain round trip under a unique test service. Only items
//! this test creates are touched, and they are deleted at the end. User
//! interaction is disabled first: if the Keychain would show a prompt (for
//! example a locked keychain on a headless CI machine) the test is skipped
//! with a note instead of prompting.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write as _;

use offtray_contracts::provider::SecretKey;
use offtray_security::SecretString;
use offtray_security::keys::KeyMaterial;
use offtray_security::secret_store::{
    KeychainSecretStore, NoInteractionGuard, SecretStore, SecretStoreError,
};
use offtray_security::tokens::random_id;

fn skip(note: &str) {
    let _ = writeln!(std::io::stderr(), "SKIPPED keychain test: {note}");
}

#[tokio::test(flavor = "multi_thread")]
async fn keychain_round_trip_under_a_test_service() {
    let _guard = match NoInteractionGuard::new() {
        Ok(g) => g,
        Err(e) => return skip(&format!("cannot disable Keychain interaction ({e})")),
    };
    let run = random_id()
        .unwrap()
        .to_ascii_lowercase()
        .replace(['-', '_'], "x");
    let service = format!("app.offtray.Offtray.tests.security.{run}");
    let store = KeychainSecretStore::new(format!("{service}.secrets"));
    let key = SecretKey::new("account/test/password").unwrap();
    let canary = SecretString::from("CANARY-keychain-synthetic-value");

    let result = async {
        store.set(&key, &canary).await?;
        let got = store.get(&key).await?;
        assert_eq!(
            got.as_ref().map(SecretString::expose),
            Some(canary.expose())
        );
        store.set(&key, &SecretString::from("replaced")).await?;
        assert_eq!(store.get(&key).await?.unwrap().expose(), "replaced");
        store.delete(&key).await?;
        assert!(store.get(&key).await?.is_none());
        store.delete(&key).await?; // deleting a missing item succeeds
        Ok::<(), SecretStoreError>(())
    }
    .await;
    let cleanup = store.delete_all().await;
    match result {
        Ok(()) => {}
        Err(e) if e.would_prompt() => return skip(&format!("the Keychain would prompt ({e})")),
        Err(e) => panic!("keychain round trip failed: {e}"),
    }
    assert_eq!(cleanup.unwrap(), 0, "nothing left behind");

    // Key material in the Keychain: created once, then loaded unchanged.
    let db_service = format!("{service}.database");
    let loaded = tokio::task::spawn_blocking(move || {
        let first = KeyMaterial::load_or_create_in_keychain(&db_service);
        let second = KeyMaterial::load_or_create_in_keychain(&db_service);
        (first, second, db_service)
    })
    .await
    .unwrap();
    let (first, second, db_service) = loaded;
    let removed = KeychainSecretStore::new(db_service).delete_all().await;
    match (first, second) {
        (Ok((a, _)), Ok((b, origin))) => {
            assert_eq!(origin, offtray_security::keys::KeyMaterialOrigin::Loaded);
            assert_eq!(a.database_key.expose(), b.database_key.expose());
            assert_eq!(a.server_secret.expose(), b.server_secret.expose());
            assert_ne!(a.database_key.expose(), a.blob_key.expose());
            assert_eq!(removed.unwrap(), 3);
        }
        (Err(e), _) | (_, Err(e)) => match e {
            offtray_security::keys::KeyMaterialError::Keychain(k) if k.would_prompt() => {
                skip(&format!("the Keychain would prompt ({k})"));
            }
            other => panic!("key material in the Keychain failed: {other}"),
        },
    }
}
